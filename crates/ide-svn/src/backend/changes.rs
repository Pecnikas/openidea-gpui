//! Changed files and their patches.

use super::{MANY_TARGETS, change_kind, is_checkout, only_checkouts, own_change, parents};
use crate::cli::{args, is_absent, not_committed, target};
use crate::workspace::{Rev, WorkingCopy, decode, normalize};
use crate::xml::StatusEntry;
use crate::{unversioned, xml};
use ide_core::{CancellationToken, IdeError, IdeResult};
use ide_vcs::changelists::DEFAULT_ID;
use ide_vcs::{ChangeKind, FileStatus, TextEncoding, build_partial_patch};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The id of svn changelist `name`: prefixed, so that a list named like the IDE's default
/// list (`default`) is still a list of its own.
pub(super) fn list_id(name: &str) -> String {
    format!("list:{name}")
}

/// The svn changelist an id names; `None` for the IDE's default list (in no svn list).
pub(super) fn list_name(id: &str) -> IdeResult<Option<&str>> {
    if id == DEFAULT_ID {
        return Ok(None);
    }
    id.strip_prefix("list:").map(Some).ok_or_else(|| IdeError::invalid(format!("no Subversion changelist {id}")))
}

/// Where `path` was before the moves among `added`: svn names the source of a folder moved
/// inside a moved folder by its place in the moved one (`renamed/inner`), so each enclosing
/// move is undone in turn (`lib/inner`).
pub(super) fn origin(added: &[&StatusEntry], mut path: PathBuf) -> PathBuf {
    for _ in 0..added.len() {
        let enclosing = added.iter().find_map(|e| {
            let rel = path.strip_prefix(&e.path).ok()?;
            Some(Path::new(e.moved_from.as_ref()?).join(rel))
        });
        match enclosing {
            Some(next) => path = next,
            None => break,
        }
    }
    path
}

/// Classic `svn diff` output in `git diff` form: `Index:` banners become
/// `diff --git` lines, the `(revision 3)` / `(working copy)` labels go, and
/// `(nonexistent)` is `/dev/null`. A file without hunks (an unchanged move, a
/// property change) is left out; a binary one is `Binary files … differ`.
///
/// `svn diff --git` is not used: it names files by repository path and fails on
/// copies in a working copy of a subfolder (E155010).
pub(crate) fn git_form(diff: &str) -> String {
    fn side(rest: &str, prefix: &str) -> String {
        let (path, labels) = rest.split_once('\t').unwrap_or((rest, ""));
        if labels.ends_with("(nonexistent)") { "/dev/null".to_owned() } else { format!("{prefix}{path}") }
    }
    let mut out = String::with_capacity(diff.len());
    // The file whose header is being read, and whether svn called it binary.
    let mut header: Option<(String, bool)> = None;
    let flush = |out: &mut String, header: &Option<(String, bool)>| {
        if let Some((name, true)) = header {
            out.push_str(&format!("diff --git a/{name} b/{name}\nBinary files a/{name} and b/{name} differ\n"));
        }
    };
    for line in diff.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        if let Some(name) = bare.strip_prefix("Index: ") {
            flush(&mut out, &header);
            header = Some((name.to_owned(), false));
            continue;
        }
        let Some((name, binary)) = &mut header else {
            out.push_str(line);
            continue;
        };
        if bare.starts_with("Cannot display: ") {
            *binary = true;
        } else if let Some(rest) = bare.strip_prefix("--- ") {
            out.push_str(&format!("diff --git a/{name} b/{name}\n--- {}\n", side(rest, "a/")));
        } else if let Some(rest) = bare.strip_prefix("+++ ") {
            out.push_str(&format!("+++ {}\n", side(rest, "b/")));
        } else if bare.starts_with("@@") {
            header = None;
            out.push_str(line);
        }
    }
    flush(&mut out, &header);
    out
}

pub(super) fn truncate(text: &mut String, max: usize) -> bool {
    if text.len() <= max {
        return false;
    }
    let mut cut = max;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    text.truncate(cut);
    true
}

impl WorkingCopy {
    /// Changes as the Changes view shows them. Folders are left out when
    /// their files are listed (an added, deleted or unversioned folder).
    pub(crate) fn status_of(&self, paths: &[PathBuf]) -> IdeResult<Vec<FileStatus>> {
        let mut entries = self.entries(paths)?;
        let mut link_cache = self.link_cache();
        // svn reads a versioned folder's files through a link that took its place: the link is
        // the change, shown by its own row.
        entries.retain(|e| link_cache.link_above(Path::new(&e.path)).is_none());
        let parents = parents(&entries);
        let artifacts = self.conflict_files(&entries)?;
        // A committed folder gone from disk is one deletion, as when the IDE deletes it.
        let gone: Vec<&Path> = entries
            .iter()
            .filter(|e| e.item == "missing" && e.revision.is_some() && parents.contains(Path::new(&e.path)))
            .map(|e| Path::new(&e.path))
            .collect();
        let rows: Vec<FileStatus> = entries
            .iter()
            .filter(|e| !artifacts.contains(&e.path))
            .filter(|e| !gone.iter().any(|g| Path::new(&e.path).starts_with(g) && Path::new(&e.path) != *g))
            // An unversioned folder holding nothing but other checkouts is theirs, not a new
            // folder of this working copy (they are roots of their own).
            .filter(|e| {
                let path = Path::new(&e.path);
                !(e.item == "unversioned" && !path.is_symlink() && only_checkouts(path, 4))
            })
            .filter_map(|e| {
                let kind = change_kind(e)?;
                // A folder is shown through the changes below it, unless it is a change of its
                // own, a copy or move (its unchanged files are not listed then), or gone.
                let path = Path::new(&e.path);
                if parents.contains(path) && !own_change(e) && !e.copied && !gone.contains(&path) {
                    return None;
                }
                let dir = path.is_dir() && !path.is_symlink() || gone.contains(&path) || parents.contains(path);
                let path = PathBuf::from(&e.path);
                Some(FileStatus {
                    rel_path: self.rel(&path),
                    path: path.into(),
                    staged: None,
                    unstaged: Some(kind),
                    renamed_from: e.moved_from.as_deref().map(|from| self.rel(Path::new(from))),
                    dir,
                })
            })
            .collect();
        self.list_unversioned(rows, paths, &entries, &mut link_cache)
    }

    /// `rows` with each unversioned folder replaced by what it holds, as IntelliJ lists them, and
    /// with those of the asked `paths` that lie in such a folder, which `svn status` does not name.
    fn list_unversioned(
        &self,
        rows: Vec<FileStatus>,
        paths: &[PathBuf],
        entries: &[StatusEntry],
        link_cache: &mut crate::workspace::LinkCache<'_>,
    ) -> IdeResult<Vec<FileStatus>> {
        let mut ignores = HashMap::new();
        let mut versioned = HashMap::new();
        let mut ignored = HashMap::new();
        let mut out = Vec::with_capacity(rows.len());
        for path in paths {
            if path.symlink_metadata().is_err()
                || link_cache.link_above(path).is_some()
                || entries.iter().any(|e| Path::new(&e.path) == path.as_path())
            {
                continue;
            }
            let Some(top) = self.unversioned_top(path, &mut versioned)? else { continue };
            let above = top.parent().unwrap_or(self.root());
            let ignores = match ignores.entry(above.to_path_buf()) {
                Entry::Occupied(found) => found.into_mut(),
                Entry::Vacant(empty) => empty.insert(self.global_ignores(above)?),
            };
            // Not in an ignored folder, and not itself ignored by name.
            let below = path.strip_prefix(&top).unwrap_or(path);
            let top_ignored = match ignored.entry(top.clone()) {
                Entry::Occupied(found) => *found.get(),
                Entry::Vacant(empty) => *empty.insert(self.is_ignored(&top)?),
            };
            if top_ignored || below.iter().any(|name| ignores.matches(name)) {
                continue;
            }
            let folder = path.is_dir() && !path.is_symlink();
            if folder
                && let Some(found) = unversioned::walk(path, ignores, unversioned::LISTED_LIMIT)
                && !found.is_empty()
            {
                out.extend(found.into_iter().map(|(p, dir)| self.untracked(p, dir)));
                continue;
            }
            out.push(self.untracked(path.clone(), folder));
        }
        for row in rows {
            let path = row.path.0.as_path();
            // `row.dir` is false for a link, so it is never walked.
            if row.dir && row.unstaged == Some(ChangeKind::Untracked) && !is_checkout(path) {
                let above = path.parent().unwrap_or(self.root());
                let ignores = match ignores.entry(above.to_path_buf()) {
                    Entry::Occupied(found) => found.into_mut(),
                    Entry::Vacant(empty) => empty.insert(self.global_ignores(above)?),
                };
                // An empty folder, one of ignored files only, or one too big to list stays a row.
                if let Some(found) = unversioned::walk(path, ignores, unversioned::LISTED_LIMIT)
                    && !found.is_empty()
                {
                    out.extend(found.into_iter().map(|(p, dir)| self.untracked(p, dir)));
                    continue;
                }
            }
            out.push(row);
        }
        out.sort_by(|a, b| a.path.0.cmp(&b.path.0));
        out.dedup_by(|a, b| a.path.0 == b.path.0);
        Ok(out)
    }

    fn untracked(&self, path: PathBuf, dir: bool) -> FileStatus {
        FileStatus {
            rel_path: self.rel(&path),
            path: path.into(),
            staged: None,
            unstaged: Some(ChangeKind::Untracked),
            renamed_from: None,
            dir,
        }
    }

    /// The files svn left next to text conflicts (`a.txt.mine`, `a.txt.r3`…):
    /// part of the conflict, not unversioned files of their own.
    fn conflict_files(&self, entries: &[StatusEntry]) -> IdeResult<HashSet<String>> {
        let conflicted: Vec<PathBuf> = entries
            .iter()
            .filter(|e| e.item == "conflicted" || e.props == "conflicted")
            .map(|e| PathBuf::from(&e.path))
            .collect();
        let mut files = HashSet::new();
        for out in self.each_batch(&["info", "--xml"], &conflicted)? {
            for info in xml::info(&out)? {
                // Spelled as the status entries are (`normalize`): svn writes `\` there on Windows
                // and the rows would not be recognised as the conflict's files.
                files
                    .extend(info.conflict_files.iter().map(|f| normalize(&self.abs(f)).to_string_lossy().into_owned()));
            }
        }
        Ok(files)
    }

    /// A path as a diff argument: relative to the root, so the patch names
    /// files as `git diff` does. `svn diff` reads a peg revision only when
    /// comparing with a repository revision; against the base it takes the path as written.
    pub(crate) fn diff_target(&self, path: &Path, pegged: bool) -> OsString {
        let rel = self.rel(path);
        // `./` keeps a name starting with `-` from being an option and one starting with `@`
        // from being a peg revision (E125001).
        let rel = match rel.as_str() {
            "" => ".".to_owned(),
            r => format!("./{r}"),
        };
        if pegged { target(Path::new(&rel)) } else { rel.into() }
    }

    /// `svn diff` in git form, with svn's own diff (a configured `diff-cmd`
    /// would print anything) and without property changes.
    pub(super) fn diff(
        &self,
        paths: &[PathBuf],
        against: &Rev,
        cancel: Option<&CancellationToken>,
    ) -> IdeResult<Vec<u8>> {
        let mut argv = args(["diff", "--internal-diff", "--ignore-properties"]);
        let pegged = match against {
            Rev::Base => false,
            Rev::Working => return Ok(Vec::new()),
            Rev::Other(rev) => {
                argv.extend(args(["-r", rev]));
                true
            }
        };
        let root = [self.root().to_path_buf()];
        let paths = if paths.is_empty() { &root[..] } else { paths };
        let options = argv.clone();
        argv.extend(paths.iter().map(|p| self.diff_target(p, pegged)));
        let result = if pegged { self.remote(&argv, cancel) } else { self.run(&argv) };
        match (result, against, paths) {
            // A path added here: compared with the repository's one at that revision, and as
            // all new when there is none.
            (Err(e), Rev::Other(rev), [path]) if not_committed(&e) => {
                let mut there = self.diff_target(path, false);
                there.push(format!("@{rev}"));
                match self.remote(&[options, vec![there]].concat(), cancel) {
                    Err(e) if is_absent(&e) => self.diff(paths, &Rev::Base, cancel),
                    result => result,
                }
            }
            (result, ..) => result,
        }
    }

    /// `svn diff` of `paths` against their base, cut into each path's part: a process per
    /// file takes minutes for thousands of them. Keys are the paths' bytes as svn writes them.
    pub(super) fn diffs_of(&self, paths: &[PathBuf]) -> IdeResult<HashMap<Vec<u8>, Vec<u8>>> {
        let mut parts: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
        if paths.is_empty() {
            return Ok(parts);
        }
        let mut wanted = HashSet::new();
        for path in paths {
            wanted.insert(crate::cli::native_bytes(&self.rel(path))?);
        }
        // Many targets are slow (and may not fit on a command line): the whole working copy
        // is compared once instead.
        let out = self.diff(if paths.len() > MANY_TARGETS { &[] } else { paths }, &Rev::Base, None)?;
        let mut seen = HashSet::new();
        let mut owner: Option<Vec<u8>> = None;
        for line in out.split_inclusive(|b| *b == b'\n') {
            if let Some(name) = line.strip_prefix(b"Index: ") {
                let name = name.trim_ascii_end();
                // What is in a deleted folder is listed under the folder's own row; a file
                // named along with its folder is listed twice.
                let mut key = name;
                while !wanted.contains(key)
                    && let Some(slash) = key.iter().rposition(|b| *b == b'/')
                {
                    key = &key[..slash];
                }
                owner = (wanted.contains(key) && seen.insert(name.to_vec())).then(|| key.to_vec());
            }
            if let Some(owner) = &owner {
                parts.entry(owner.clone()).or_default().extend_from_slice(line);
            }
        }
        Ok(parts)
    }

    /// The unified diff of one file's working change; an unversioned file is all new.
    pub(super) fn working_patch(
        &self,
        entry: Option<&StatusEntry>,
        path: &Path,
        encoding: TextEncoding,
    ) -> IdeResult<String> {
        if entry.is_some_and(|e| e.item == "unversioned") {
            let new = std::fs::read(path).map(|b| decode(&b, encoding)).unwrap_or_default();
            return Ok(build_partial_patch(&self.rel(path), "", &new, &[0]));
        }
        Ok(git_form(&decode(&self.diff(&[path.to_path_buf()], &Rev::Base, None)?, encoding)))
    }
}
