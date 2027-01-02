//! Reverting, and what reverting leaves behind.

use super::{holds_repository, outermost, remove, remove_link};
use crate::backend::changes::origin;
use crate::cli::{args, target};
use crate::workspace::{BATCH, Rev, WorkingCopy};
use crate::xml::StatusEntry;
use ide_core::{IdeError, IdeResult};
use ide_vcs::Backend;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Files and folders that reverting added items leaves behind ([`WorkingCopy::added_leftovers`]).
#[derive(Default)]
pub(super) struct Leftovers {
    /// Files svn brought in: removed.
    files: Vec<PathBuf>,
    /// Folders svn added: removed when nothing is left in them.
    folders: Vec<PathBuf>,
    /// What svn never tracked in added folders: where it is, and where it goes (its own place,
    /// or for a moved folder, the same place in the folder it was moved from).
    pub(super) carry: Vec<(PathBuf, PathBuf)>,
    /// Links standing where versioned items were: out of the way while svn reverts, removed
    /// once it has.
    links: Vec<PathBuf>,
    /// Where `carry` and `links` wait while svn reverts (svn deletes a moved folder's whole tree).
    stash: Option<PathBuf>,
    /// Where each parked item of `carry` was before it was parked.
    origins: Vec<PathBuf>,
    /// The parked `links`, and where each was.
    parked_links: Vec<(PathBuf, PathBuf)>,
}

impl Leftovers {
    /// Moves what svn never tracked out of the way of the revert, into a hidden folder in the
    /// working copy root: the same file system (nothing is copied), and not `.svn/tmp`, which
    /// svn's Cleanup empties. If the IDE stops in between, the files show as unversioned there.
    pub(super) fn stash_away(&mut self, wc_root: &Path) -> IdeResult<()> {
        // Each item once, and not again inside one already moved (nested added folders list it twice).
        self.carry.sort_by(|a, b| a.0.cmp(&b.0));
        self.carry.dedup_by(|a, b| a.0 == b.0);
        let carried: Vec<PathBuf> = self.carry.iter().map(|(from, _)| from.clone()).collect();
        self.carry.retain(|(from, _)| !carried.iter().any(|c| from.starts_with(c) && c != from));
        if self.carry.is_empty() && self.links.is_empty() {
            return Ok(());
        }
        let stash = tempfile::Builder::new().prefix(".openidea-revert-").tempdir_in(wc_root)?.keep();
        self.stash = Some(stash.clone());
        for i in 0..self.carry.len() {
            let parked = stash.join(i.to_string());
            if let Err(e) = std::fs::rename(&self.carry[i].0, &parked) {
                self.put_back();
                return Err(e.into());
            }
            let origin = std::mem::replace(&mut self.carry[i].0, parked);
            self.origins.push(origin);
        }
        for (i, link) in std::mem::take(&mut self.links).into_iter().enumerate() {
            let parked = stash.join(format!("link-{i}"));
            if let Err(e) = std::fs::rename(&link, &parked) {
                self.put_back();
                return Err(e.into());
            }
            self.parked_links.push((parked, link));
        }
        Ok(())
    }

    /// The revert failed: what was parked goes back where it was, untouched.
    fn put_back(&mut self) {
        for ((parked, _), origin) in self.carry.iter().zip(&self.origins) {
            if let Some(parent) = origin.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::rename(parked, origin);
        }
        self.origins.clear();
        for (parked, origin) in self.parked_links.drain(..) {
            let _ = std::fs::rename(parked, origin);
        }
        if let Some(stash) = self.stash.take() {
            // Only when empty: anything that could not go back stays here, not deleted.
            let _ = std::fs::remove_dir(stash);
        }
    }

    /// Runs `revert`; when it fails, what was parked goes back first.
    pub(super) fn reverting(&mut self, revert: impl FnOnce() -> IdeResult<()>) -> IdeResult<()> {
        revert().inspect_err(|_| self.put_back())
    }

    pub(super) fn clean_up(self) {
        for (parked, to) in &self.carry {
            if to.symlink_metadata().is_err() {
                if let Some(parent) = to.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::rename(parked, to);
            }
        }
        for (parked, _) in &self.parked_links {
            let _ = remove_link(parked);
        }
        // Anything that found its place taken stays in the stash, not deleted.
        if let Some(stash) = &self.stash {
            let _ = std::fs::remove_dir(stash);
        }
        // Only under its own name: after a case-only rename is reverted on a case-insensitive
        // file system, `Name.txt` still opens the restored `name.txt`.
        let mut listed = Listings::default();
        for file in &self.files {
            if listed.has(file) && file.symlink_metadata().is_ok_and(|m| !m.is_dir()) {
                let _ = std::fs::remove_file(file);
            }
        }
        let mut folders = self.folders;
        // The deepest first; a folder with anything left in it stays.
        folders.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        for folder in folders {
            if listed.has(&folder) {
                let _ = std::fs::remove_dir(folder);
            }
        }
    }
}

/// The names in folders, each folder read once.
#[derive(Default)]
struct Listings(HashMap<PathBuf, HashSet<std::ffi::OsString>>);

impl Listings {
    /// Whether `path`'s folder holds an entry of exactly that name (case included). A name
    /// stored in another Unicode form than svn reports it (NFD on disk, NFC from svn) does not
    /// match: such a left-over stays as an unversioned file rather than being deleted.
    fn has(&mut self, path: &Path) -> bool {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { return false };
        let names = self.0.entry(parent.to_path_buf()).or_insert_with(|| {
            std::fs::read_dir(parent).map(|d| d.filter_map(|e| Some(e.ok()?.file_name())).collect()).unwrap_or_default()
        });
        names.contains(name)
    }
}

impl WorkingCopy {
    /// Restore the schedule of recreated tracked files. New paths are handled by VCS confirmation.
    pub fn restore_recreated_files(&self, paths: &[PathBuf]) -> IdeResult<()> {
        self.update_created_paths(paths, false)
    }

    pub(super) fn update_created_paths(&self, paths: &[PathBuf], add: bool) -> IdeResult<()> {
        // Its svn commands and the file steps between them run as one write.
        self.exclusively(|| {
            // A file deleted and created again (the IDE's overwrite: Delete, then a new file of that
            // name): the deletion is taken back, keeping the new content, instead of a replacement.
            let mut paths = outermost(self.inside(paths));
            let deleted: Vec<PathBuf> = self
                .entries_of(&paths)?
                .into_iter()
                .filter(|e| e.item == "deleted" && e.moved_to.is_none() && Path::new(&e.path).is_file())
                .map(|e| PathBuf::from(e.path))
                .collect();
            if !deleted.is_empty() {
                // The new files are parked on disk while svn reverts (put back if it fails), then
                // take the place of the base svn put back.
                let mut parked = Leftovers::default();
                parked.carry.extend(deleted.iter().map(|p| (p.clone(), p.clone())));
                parked.stash_away(self.wc_root())?;
                parked.reverting(|| {
                    for chunk in deleted.chunks(BATCH) {
                        self.run(
                            &[args(["revert", "--depth", "empty"]), chunk.iter().map(|p| target(p)).collect()].concat(),
                        )?;
                    }
                    Ok(())
                })?;
                for path in &deleted {
                    remove(path);
                }
                parked.clean_up();
            }
            if !add {
                return Ok(());
            }
            paths.retain(|p| !deleted.contains(p));
            // `svn add` of a named path adds it even where `svn:ignore` covers it (a build folder).
            let mut kept = Vec::with_capacity(paths.len());
            for path in paths.drain(..) {
                if !self.is_ignored(&path)? {
                    kept.push(path);
                }
            }
            self.add(&kept)?;
            Ok(())
        })
    }

    /// Added folders above `paths` with nothing scheduled left in them go back to
    /// unversioned too, as a Git folder is nothing without its files; svn would otherwise
    /// commit them empty. `remove_empty`: a discard also removes them when nothing is in them.
    pub(super) fn unschedule_emptied_folders(&self, paths: &[PathBuf], remove_empty: bool) -> IdeResult<()> {
        let mut dirs: Vec<PathBuf> = paths
            .iter()
            .flat_map(|p| p.ancestors().skip(1))
            .filter(|d| d.starts_with(self.root()) && *d != self.wc_root())
            .map(Path::to_path_buf)
            .collect();
        dirs.sort();
        dirs.dedup();
        if dirs.is_empty() {
            return Ok(());
        }
        let added: HashSet<String> = self
            .entries_at(&dirs, &["--depth", "empty"])?
            .into_iter()
            // A new folder, on disk or gone from it (missing, never committed).
            .filter(|e| (e.item == "added" && !e.copied) || (e.item == "missing" && e.revision.is_none()))
            .map(|e| e.path)
            .collect();
        dirs.retain(|d| added.contains(d.to_string_lossy().as_ref()));
        // The deepest first: a folder is empty of changes only once those below it are.
        dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        for dir in dirs {
            let scheduled = self
                .entries(std::slice::from_ref(&dir))?
                .iter()
                .any(|e| Path::new(&e.path) != dir && !matches!(e.item.as_str(), "unversioned" | "ignored"));
            if scheduled {
                continue;
            }
            self.run(&[args(["revert", "--depth", "infinity"]), vec![target(&dir)]].concat())?;
            if remove_empty && std::fs::read_dir(&dir).is_ok_and(|mut d| d.next().is_none()) {
                let _ = std::fs::remove_dir(&dir);
            }
        }
        Ok(())
    }

    pub(crate) fn revert(&self, paths: &[PathBuf]) -> IdeResult<()> {
        let entries = self.entries_selected(paths)?;
        // Folders moved here: what svn never tracked in them goes back with the folder.
        let moved_here: Vec<PathBuf> = entries
            .iter()
            .filter(|e| e.item == "added" && e.moved_from.is_some())
            .map(|e| PathBuf::from(&e.path))
            .collect();
        // New, deleted and replaced items revert with what is in them; a changed file or a
        // folder's own change (properties, a conflict) reverts alone.
        let (mut whole, mut alone) = (Vec::new(), Vec::new());
        let mut added = Vec::new();
        // Removed once svn has reverted the rest: a refused revert leaves them all.
        let mut untracked = Vec::new();
        for e in &entries {
            let path = PathBuf::from(&e.path);
            match e.item.as_str() {
                "unversioned" if moved_here.iter().any(|m| path.starts_with(m)) => {}
                // Unversioned files go, as untracked ones do in Git, but never another
                // repository's checkout (as `git clean -fd` keeps nested repositories).
                "unversioned" if !holds_repository(&path) => untracked.push(path),
                "unversioned" => {}
                "normal" | "none" | "external" | "ignored"
                    if !e.tree_conflicted && matches!(e.props.as_str(), "none" | "normal") => {}
                item => {
                    let recursive = matches!(item, "added" | "deleted" | "missing" | "replaced");
                    if item == "added" {
                        added.push(e);
                    }
                    let targets = if recursive { &mut whole } else { &mut alone };
                    // Both halves of a move return together.
                    targets.extend(e.moved_from.iter().chain(&e.moved_to).map(PathBuf::from));
                    targets.push(path);
                }
            }
        }
        // A file of a copied or moved folder that is gone from disk cannot be reverted alone
        // (svn: "can't revert without reverting parent"), and reverting the folder would undo
        // every other change in it: the file is written back from its pristine copy instead.
        if entries.iter().any(|e| e.item == "missing") {
            let all = self.entries(&[])?;
            // Copies and move destinations (a destination gone from disk is only named by its
            // source's `moved-to`).
            let mut copies: Vec<PathBuf> = all
                .iter()
                .filter(|e| e.copied && matches!(e.item.as_str(), "added" | "missing" | "replaced"))
                .map(|e| PathBuf::from(&e.path))
                .collect();
            copies.extend(all.iter().filter_map(|e| Some(PathBuf::from(e.moved_to.as_ref()?))));
            let in_copy = |p: &Path| copies.iter().find(|c| p.starts_with(c) && p != c.as_path()).cloned();
            // A copy gone from disk as a whole has nothing else to lose: it reverts whole (its
            // source stays deleted, as when the folder's own row is discarded).
            for target in whole.iter_mut().chain(alone.iter_mut()) {
                if let Some(copy) = in_copy(target).filter(|c| c.symlink_metadata().is_err()) {
                    *target = copy;
                }
            }
            let mut restored = Vec::new();
            for e in entries.iter().filter(|e| e.item == "missing") {
                let path = PathBuf::from(&e.path);
                let Some(copy) = in_copy(&path).filter(|c| c.is_dir()) else { continue };
                let bytes = self.bytes_at(&path, &Rev::Base).ok().flatten().ok_or_else(|| {
                    IdeError::invalid(format!(
                        "{} is gone from the copied folder {}; roll back the folder instead",
                        self.rel(&path),
                        self.rel(&copy)
                    ))
                })?;
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                // As svn would put it there: a link (`svn:special`) as a link, `svn:executable`
                // executable.
                let mode = self.file_mode_at(&path, Some("BASE"))?;
                let link = String::from_utf8_lossy(&bytes).strip_prefix("link ").map(str::to_owned);
                match (mode.as_deref(), link) {
                    #[cfg(unix)]
                    (Some("120000"), Some(to)) => std::os::unix::fs::symlink(to, &path)?,
                    _ => std::fs::write(&path, bytes)?,
                }
                #[cfg(unix)]
                if mode.as_deref() == Some("100755") {
                    use std::os::unix::fs::PermissionsExt;
                    let mut permissions = std::fs::metadata(&path)?.permissions();
                    permissions.set_mode(permissions.mode() | 0o111);
                    std::fs::set_permissions(&path, permissions)?;
                }
                // `svn:needs-lock` without a lock held here: read-only, so an edit locks it first.
                let needs_lock = self.properties(&path).is_ok_and(|p| p.iter().any(|(n, _)| n == "svn:needs-lock"));
                if needs_lock && e.lock.is_none() && mode.as_deref() != Some("120000") {
                    let mut permissions = std::fs::metadata(&path)?.permissions();
                    permissions.set_readonly(true);
                    std::fs::set_permissions(&path, permissions)?;
                }
                restored.push(path);
            }
            whole.retain(|t| !restored.contains(t));
            alone.retain(|t| !restored.contains(t));
        }
        let mut versioned = HashMap::new();
        let mut new_folders = Vec::new();
        for path in &untracked {
            if let Some(top) = self.unversioned_top(path, &mut versioned)? {
                new_folders.push((path.clone(), top));
            }
        }
        // A link standing where a versioned item was: svn would write a folder's files into what
        // it points to. The link is moved aside first, then svn puts the item back.
        let links: Vec<PathBuf> = entries
            .iter()
            .filter(|e| e.item == "obstructed")
            .map(|e| PathBuf::from(&e.path))
            .filter(|p| p.is_symlink())
            .collect();
        alone.retain(|path| !links.contains(path));
        whole.extend(links.iter().cloned());
        // What the added items leave behind once reverted; read before svn forgets them.
        let mut leftovers = self.added_leftovers(&added)?;
        leftovers.links = links;
        leftovers.stash_away(self.wc_root())?;
        let reverted: Vec<PathBuf> = whole.iter().chain(&alone).cloned().collect();
        let whole = outermost(whole);
        alone.retain(|path| !whole.iter().any(|w| path.starts_with(w)));
        leftovers.reverting(|| {
            for (depth, targets) in [("infinity", whole), ("empty", alone)] {
                for chunk in targets.chunks(BATCH) {
                    self.run(
                        &[args(["revert", "--depth", depth]), chunk.iter().map(|p| target(p)).collect()].concat(),
                    )?;
                }
            }
            Ok(())
        })?;
        leftovers.clean_up();
        for path in &untracked {
            remove(path);
        }
        // A new folder whose files all went goes too (svn would list it as new and empty). Only
        // folders that were not under version control; `remove_dir` leaves one with content.
        for (path, top) in &new_folders {
            for dir in path.ancestors().skip(1).take_while(|d| d.starts_with(top)) {
                if std::fs::remove_dir(dir).is_err() {
                    break;
                }
            }
        }
        self.unschedule_emptied_folders(&reverted, true)
    }

    /// What reverting `added` items leaves on disk, and what to do with it. An added file has
    /// no base to return to: svn keeps it as an unversioned file, discard removes it. An added
    /// folder (new, copied or moved here) loses the files svn brought into it, but keeps what
    /// svn never tracked there (unversioned and ignored files, another repository's checkout);
    /// in a moved folder those go back to where the folder came from. Folders left empty go.
    fn added_leftovers(&self, added: &[&StatusEntry]) -> IdeResult<Leftovers> {
        let mut out = Leftovers::default();
        for e in added {
            let path = PathBuf::from(&e.path);
            if !path.is_dir() || path.is_symlink() {
                out.files.push(path);
                continue;
            }
            for inside in self.entries_at(std::slice::from_ref(&path), &["-v", "--no-ignore"])? {
                let item = PathBuf::from(&inside.path);
                // An added folder deeper down (a folder moved inside a moved folder) maps its own.
                let deeper = added.iter().any(|d| {
                    let d = Path::new(&d.path);
                    d != path && d.starts_with(&path) && item.starts_with(d) && item != d
                });
                if item == path || deeper {
                    continue;
                }
                match inside.item.as_str() {
                    "unversioned" | "ignored" => {
                        let to = match (&e.moved_from, item.strip_prefix(&path)) {
                            (Some(from), Ok(rel)) => origin(added, Path::new(from).join(rel)),
                            _ => item.clone(),
                        };
                        out.carry.push((item.clone(), to));
                    }
                    _ if item.is_dir() && !item.is_symlink() => out.folders.push(item),
                    _ => out.files.push(item),
                }
            }
            out.folders.push(path);
        }
        Ok(out)
    }
}
