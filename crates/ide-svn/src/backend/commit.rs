//! Committing a selection.

use super::{MANY_TARGETS, MAX_TARGET_ARGUMENTS, change_kind, committable, outermost, remove};
use crate::backend::revert::Leftovers;
use crate::cli::{args, target};
use crate::unversioned;
use crate::workspace::{BATCH, WorkingCopy};
use crate::xml::StatusEntry;
use ide_core::error::ErrorKind;
use ide_core::{IdeError, IdeResult};
use ide_vcs::{Backend, CommitOptions};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Checks that a recursive commit of `targets` takes in nothing else: every
/// changed node below a target must be a target too, or lie in a deleted
/// folder among them (whose deletion it is part of).
///
/// Commits run with `--depth empty`, so only the listed nodes go in. Clients
/// older than 1.15 refuse to delete a folder with children that way (1.15
/// does it); only then does the commit run recursively, after this check.
pub(super) fn recursive_commit_check(targets: &[PathBuf], all: &[StatusEntry]) -> IdeResult<()> {
    let deleted: Vec<&PathBuf> = targets
        .iter()
        .filter(|t| all.iter().any(|e| Path::new(&e.path) == t.as_path() && e.item == "deleted"))
        .collect();
    let covered =
        |path: &Path| targets.iter().any(|t| t == path) || deleted.iter().any(|d| path.starts_with(d.as_path()));
    for t in targets {
        let extra = all.iter().find(|e| {
            let path = Path::new(&e.path);
            path.starts_with(t) && path != t.as_path() && committable(e) && !covered(path)
        });
        if let Some(extra) = extra {
            return Err(IdeError::invalid(format!(
                "this svn deletes a folder only in a recursive commit, which would also commit {}; \
                 select it too or commit the deleted folder on its own",
                extra.path
            )));
        }
    }
    Ok(())
}

impl WorkingCopy {
    /// The entries a commit of `options` covers: exactly the paths of
    /// `options.stage`, or every change the Changes view lists when it is
    /// empty; less `options.exclude`.
    /// The entries a commit takes: exactly the paths chosen (`stage`). Subversion has no
    /// staging area, so nothing chosen is nothing to commit, never "everything".
    pub(super) fn commit_selection(&self, options: &CommitOptions) -> IdeResult<Vec<StatusEntry>> {
        let wanted: Vec<PathBuf> = self.inside(&options.stage.iter().map(|p| p.0.clone()).collect::<Vec<_>>());
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let excluded: Vec<&PathBuf> = options.exclude.iter().map(|p| &p.0).collect();
        // Chosen paths as `stage` sees them (a file in an unversioned folder included).
        let named: HashSet<&Path> = wanted.iter().map(PathBuf::as_path).collect();
        // Thousands of targets take seconds to ask about: the whole working copy is read once,
        // and only what it does not list (a file in an unversioned folder) asked by name.
        let mut entries = if wanted.len() > MANY_TARGETS { self.entries(&[])? } else { Vec::new() };
        let listed: HashSet<&Path> = entries.iter().map(|e| Path::new(&e.path)).collect();
        let unlisted: Vec<PathBuf> = wanted.iter().filter(|w| !listed.contains(w.as_path())).cloned().collect();
        entries.extend(self.entries_selected(&unlisted)?);
        Ok(entries
            .into_iter()
            // A chosen folder is its own change (properties, a new folder), not everything below it.
            .filter(|e| change_kind(e).is_some() && named.contains(Path::new(&e.path)))
            .filter(|e| !excluded.iter().any(|x| Path::new(&e.path).starts_with(x)))
            .collect())
    }

    /// Unstage: what `stage` scheduled goes back to unversioned (an added
    /// path) or missing (a deleted one whose file is gone); the files on disk
    /// stay as they are. Content changes, copies and moves have nothing to unstage.
    pub(super) fn unschedule(&self, paths: &[PathBuf]) -> IdeResult<()> {
        let entries = self.entries_selected(paths)?;
        let mut gone = Vec::new();
        let mut targets = Vec::new();
        // Scheduled for deletion but back on disk (the project tree's Undo of a Delete): the
        // deletion is taken back and what is on disk kept, not replaced by the base.
        let mut restored = Leftovers::default();
        for e in &entries {
            let path = PathBuf::from(&e.path);
            let exists = path.symlink_metadata().is_ok();
            match e.item.as_str() {
                "added" if !e.copied => targets.push(path),
                // A copy too (the Rollback of an added row that keeps the file), which `svn revert`
                // removes from disk: kept aside and put back. Not a move's destination, whose
                // source would stay deleted.
                "added" if e.moved_from.is_none() && exists => {
                    restored.carry.push((path.clone(), path.clone()));
                    targets.push(path);
                }
                "deleted" if e.moved_to.is_none() && !exists => {
                    gone.push(path.clone());
                    targets.push(path);
                }
                "deleted" if e.moved_to.is_none() => {
                    restored.carry.push((path.clone(), path.clone()));
                    targets.push(path);
                }
                _ => {}
            }
        }
        restored.stash_away(self.wc_root())?;
        let targets = outermost(targets);
        restored.reverting(|| {
            for chunk in targets.chunks(BATCH) {
                self.run(
                    &[args(["revert", "--depth", "infinity"]), chunk.iter().map(|p| target(p)).collect()].concat(),
                )?;
            }
            Ok(())
        })?;
        // The base svn put back gives way to what the user restored.
        for (_, path) in &restored.carry {
            remove(path);
        }
        restored.clean_up();
        // `svn revert` brought back the deleted files; the working tree keeps them deleted.
        for path in outermost(gone) {
            remove(&path);
        }
        self.unschedule_emptied_folders(&targets, false)
    }

    pub(super) fn submit(&self, message: &str, options: &CommitOptions) -> IdeResult<String> {
        if options.stage.is_empty() {
            return Err(IdeError::invalid("choose the changes to commit"));
        }
        let selection = self.commit_selection(options)?;
        if selection.is_empty() {
            return Err(IdeError::invalid("no changes to commit"));
        }
        // What svn must be told before it can commit them: new files, files deleted on disk.
        // A new folder with paths left out of the commit comes in with its other files only.
        let excluded: Vec<&Path> = options.exclude.iter().map(|p| p.0.as_path()).collect();
        let mut schedule: Vec<PathBuf> = Vec::new();
        for e in selection.iter().filter(|e| matches!(e.item.as_str(), "unversioned" | "missing")) {
            let path = PathBuf::from(&e.path);
            if e.item == "unversioned"
                && path.is_dir()
                && !path.is_symlink()
                && excluded.iter().any(|x| x.starts_with(&path))
            {
                let ignores = self.global_ignores(path.parent().unwrap_or(self.root()))?;
                let found = unversioned::walk(&path, &ignores, usize::MAX).unwrap_or_default();
                schedule
                    .extend(found.into_iter().map(|(f, _)| f).filter(|f| !excluded.iter().any(|x| f.starts_with(x))));
            } else {
                schedule.push(path);
            }
        }
        // What was scheduled before this commit stays so if it fails: only what it scheduled itself
        // (new files and the folders `--parents` added for them, deletions) goes back.
        let before = if schedule.is_empty() { HashSet::new() } else { self.scheduled()? };
        // svn may add some of them before refusing one (a name with a line break): those go back.
        self.stage(&schedule).inspect_err(|_| self.unschedule_since(&before))?;
        // A commit that fails takes back what it scheduled (not one cancelled or timed out,
        // which may have gone through on the server).
        self.submit_scheduled(message, options, &selection).inspect_err(|e| {
            if !matches!(e.kind, ErrorKind::Cancelled | ErrorKind::TimedOut) && !schedule.is_empty() {
                self.unschedule_since(&before);
            }
        })
    }

    /// The paths scheduled for addition or deletion.
    fn scheduled(&self) -> IdeResult<HashSet<String>> {
        Ok(self
            .entries(&[])?
            .into_iter()
            .filter(|e| matches!(e.item.as_str(), "added" | "deleted"))
            .map(|e| e.path)
            .collect())
    }

    /// Takes back the additions and deletions scheduled since `before` was read, each alone: a
    /// folder added earlier keeps its schedule. A file deleted because it was gone from disk is
    /// gone again afterwards. Best effort (the commit's own error is what is reported).
    fn unschedule_since(&self, before: &HashSet<String>) {
        let Ok(now) = self.entries(&[]) else { return };
        let fresh: Vec<&StatusEntry> = now
            .iter()
            .filter(|e| matches!(e.item.as_str(), "added" | "deleted") && !before.contains(&e.path))
            .collect();
        let gone: Vec<PathBuf> = fresh
            .iter()
            .filter(|e| e.item == "deleted")
            .map(|e| PathBuf::from(&e.path))
            .filter(|p| !p.exists())
            .collect();
        let mut targets: Vec<PathBuf> = fresh.iter().map(|e| PathBuf::from(&e.path)).collect();
        // The deepest first: a folder goes back once what is in it has.
        targets.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
        for chunk in targets.chunks(BATCH) {
            let _ =
                self.run(&[args(["revert", "--depth", "empty"]), chunk.iter().map(|p| target(p)).collect()].concat());
        }
        for path in gone {
            remove(&path);
        }
    }

    /// [`submit`](Self::submit) once svn knows the new files of `selection`.
    fn submit_scheduled(&self, message: &str, options: &CommitOptions, selection: &[StatusEntry]) -> IdeResult<String> {
        let all = self.entries(&[])?;
        let plan = || -> IdeResult<Vec<PathBuf>> {
            let by_path: HashMap<&str, &StatusEntry> = all.iter().map(|e| (e.path.as_str(), e)).collect();
            let chosen: HashSet<&str> = selection.iter().map(|e| e.path.as_str()).collect();
            let mut targets: Vec<PathBuf> = Vec::new();
            for e in selection {
                let path = PathBuf::from(&e.path);
                // A move commits with its other half.
                targets.extend(e.moved_from.iter().chain(&e.moved_to).map(PathBuf::from));
                for dir in path.ancestors().skip(1).take_while(|d| d.starts_with(self.root()) && *d != self.root()) {
                    let Some(above) = by_path.get(dir.to_string_lossy().as_ref()) else { continue };
                    match above.item.as_str() {
                        // A new folder comes in with the files chosen in it; a moved one with its source.
                        "added" | "replaced" => {
                            targets.push(dir.to_path_buf());
                            targets.extend(above.moved_from.iter().map(PathBuf::from));
                        }
                        // A deleted folder is one change: a file in it cannot be committed apart from it.
                        "deleted" if !chosen.contains(above.path.as_str()) => {
                            return Err(IdeError::invalid(format!(
                                "{} is in the deleted folder {}; commit the folder's deletion instead",
                                self.rel(&path),
                                self.rel(dir)
                            )));
                        }
                        _ => {}
                    }
                }
                // A folder that was unversioned is committed with everything `svn add` took from it.
                if e.item == "unversioned" && path.is_dir() {
                    targets.extend(
                        all.iter()
                            .filter(|a| a.item == "added" && Path::new(&a.path).starts_with(&path))
                            .map(|a| PathBuf::from(&a.path)),
                    );
                }
                // A deleted folder takes what was in it: nothing in it can be left out.
                if e.item == "deleted"
                    && let Some(excluded) = options.exclude.iter().find(|x| x.0.starts_with(&path) && x.0 != path)
                {
                    return Err(IdeError::invalid(format!(
                        "{} cannot be left out of the deletion of the folder {}",
                        self.rel(&excluded.0),
                        self.rel(&path)
                    )));
                }
                targets.push(path);
            }
            targets.sort();
            targets.dedup();
            Ok(targets)
        };
        let targets = plan()?;
        let mut text = tempfile::NamedTempFile::new()?;
        text.write_all(message.as_bytes())?;
        text.flush()?;
        // Targets go as arguments, which svn reads as Unicode on every platform; a list too
        // long for a command line goes in a file (read in the system's code page on Windows).
        let as_arguments: Vec<OsString> = targets.iter().map(|t| target(t)).collect();
        let list = if as_arguments.iter().map(|a| a.len() + 1).sum::<usize>() > MAX_TARGET_ARGUMENTS {
            let mut list = tempfile::NamedTempFile::new()?;
            // svn reads the file in its native encoding (the ANSI code page on Windows).
            for t in &as_arguments {
                list.write_all(&crate::cli::native_bytes(&t.to_string_lossy())?)?;
                list.write_all(b"\n")?;
            }
            list.flush()?;
            Some(list)
        } else {
            None
        };
        let commit = |depth: &str| {
            let mut argv = args(["commit", "--depth", depth, "--encoding", "UTF-8", "-F"]);
            argv.push(text.path().into());
            match &list {
                Some(list) => {
                    argv.push("--targets".into());
                    argv.push(list.path().into());
                }
                None => argv.extend(as_arguments.iter().cloned()),
            }
            self.remote(&argv, None)
        };
        let out = match commit("empty") {
            // E200007: "Cannot delete the directory '…' in a non-recursive commit because it has children".
            Err(e) if e.message.contains("non-recursive commit") => {
                recursive_commit_check(&targets, &all)?;
                commit("infinity")?
            }
            result => result?,
        };
        let out = String::from_utf8_lossy(&out).into_owned();
        let _ = self.refresh();
        crate::ops::committed_revision(&out)
            .map(|r| r.to_string())
            .ok_or_else(|| IdeError::invalid("nothing was committed"))
    }
}
