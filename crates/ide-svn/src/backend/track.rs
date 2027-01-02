//! Adding files and recording moves.

use super::{holds_repository, svn_keeps_destination};
use crate::cli::{args, is_absent, target};
use crate::unversioned::REPOSITORY_DIRS;
use crate::workspace::{BATCH, WorkingCopy};
use ide_core::{IdeError, IdeResult};
use std::path::{Path, PathBuf};

impl WorkingCopy {
    /// `svn add --parents --force` of `paths`, with what is in them. Another repository's
    /// checkout inside (a folder with `.git`, `.svn` or `.hg`) is left out, as Git leaves out a
    /// nested repository: svn would add a `.git` folder as files of its own.
    pub(super) fn add(&self, paths: &[PathBuf]) -> IdeResult<()> {
        let (around, plain): (Vec<&PathBuf>, Vec<&PathBuf>) = paths.iter().partition(|p| holds_repository(p));
        for chunk in plain.chunks(BATCH) {
            self.run(&[args(["add", "--parents", "--force"]), chunk.iter().map(|p| target(p)).collect()].concat())?;
        }
        for dir in around {
            if REPOSITORY_DIRS.iter().any(|name| dir.join(name).exists()) {
                continue;
            }
            // The folder alone, then what svn lists in it (ignored files are not listed).
            self.run(&[args(["add", "--parents", "--force", "--depth", "empty"]), vec![target(dir)]].concat())?;
            let inside: Vec<PathBuf> = self
                .entries_at(std::slice::from_ref(dir), &["--depth", "immediates"])?
                .into_iter()
                .filter(|e| e.item == "unversioned" && Path::new(&e.path) != dir.as_path())
                .map(|e| PathBuf::from(e.path))
                .collect();
            self.add(&inside)?;
        }
        Ok(())
    }

    /// Records a move the IDE already made on disk. `svn mv` needs the source
    /// in place, so the file goes back, `svn mv` moves it, and when that fails it
    /// is recorded as a deletion and an addition (history does not follow then).
    /// While that runs the file is briefly at `from` again: a file watcher may
    /// report it there and then gone.
    ///
    /// A rename that only changes case on a case-insensitive file system
    /// (`a.txt` → `A.txt`) leaves `from` resolving to the renamed file: it is
    /// moved through a temporary name, and nothing is ever deleted from disk.
    pub(super) fn record_move(&self, from: &Path, to: &Path) -> IdeResult<()> {
        // The host asks the backend of the destination, so a move out never comes here (the
        // file shows as missing). Moved in from elsewhere: a new file, left unversioned.
        // Behind a link is outside too.
        if !from.starts_with(self.root())
            || !to.starts_with(self.root())
            || self.link_above(from).is_some()
            || self.link_above(to).is_some()
        {
            return Ok(());
        }
        let versioned = match self.run(&[args(["info", "--xml"]), vec![target(from)]].concat()) {
            Ok(_) => true,
            Err(e) if is_absent(&e) => false,
            Err(e) => return Err(e),
        };
        if !versioned {
            return Ok(());
        }
        let svn_move = |from: &Path, to: &Path| {
            // The destination of `svn move` cannot take a peg revision: a trailing `@` stays in
            // the name. svn still splits it at its last `@` and tidies the part before, so some
            // names would end up elsewhere: refused, and recorded below as delete and add.
            if !svn_keeps_destination(to) {
                return Err(IdeError::invalid(format!("svn cannot move a file to {}", to.display())));
            }
            self.run(&[args(["move", "--parents"]), vec![target(from), to.as_os_str().to_owned()]].concat())
        };
        if same_file(from, to) {
            let name = from.file_name().unwrap_or_default().to_string_lossy();
            // No `@` in it, which svn would split the destination at.
            let temp = from.with_file_name(format!(".{}.{}.svn-rename", name.replace('@', "_"), std::process::id()));
            // Back to the name svn knows, then to the new one by way of a third.
            std::fs::rename(to, from)?;
            if let Err(e) = svn_move(from, &temp) {
                let _ = std::fs::rename(from, to);
                return Err(e);
            }
            return match svn_move(&temp, to) {
                Ok(_) => Ok(()),
                Err(e) => {
                    // Undo the first half; the file ends where the IDE put it.
                    let _ = svn_move(&temp, from);
                    let _ = std::fs::rename(from, to);
                    Err(e)
                }
            };
        }
        let from_gone = from.symlink_metadata().is_err();
        if from_gone
            && to.symlink_metadata().is_ok()
            && let Some(parent) = from.parent()
        {
            let created = !parent.exists();
            if std::fs::create_dir_all(parent).is_ok() && std::fs::rename(to, from).is_ok() {
                if svn_move(from, to).is_ok() {
                    return Ok(());
                }
                // Put the file back where the IDE moved it.
                if to.symlink_metadata().is_err() {
                    let _ = std::fs::rename(from, to);
                }
            }
            if created {
                let _ = std::fs::remove_dir(parent);
            }
        }
        // Only what is gone from disk is recorded as deleted, and `--keep-local` never removes a file.
        if from.symlink_metadata().is_err() {
            self.run(&[args(["delete", "--keep-local", "--force"]), vec![target(from)]].concat())?;
        }
        self.add(std::slice::from_ref(&to.to_path_buf()))
    }
}

/// `a` and `b` are different names of one file: a rename that only changed case on a
/// case-insensitive file system.
fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return false;
    }
    let (Ok(ma), Ok(mb)) = (a.symlink_metadata(), b.symlink_metadata()) else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ma.dev() == mb.dev() && ma.ino() == mb.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = (ma, mb);
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    }
}
