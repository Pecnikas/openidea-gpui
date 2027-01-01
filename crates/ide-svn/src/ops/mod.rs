//! What only Subversion has, without UI yet: update, cleanup, resolve,
//! locks, changelists, `svn:ignore`, switch, merge, checkout and relocate.
//!
//! Commands that may meet a conflict pass `--accept postpone`: in interactive
//! mode svn would otherwise ask how to resolve it on the terminal it does not have.

mod branch;
mod checkout;
mod conflict;
mod incoming;
mod info;
pub(crate) mod merge;
mod properties;
mod remote;
#[cfg(test)]
mod tests;
pub(crate) mod update;

use crate::cli::{args, target};
use crate::workspace::{BATCH, WorkingCopy};
use crate::xml;
pub use branch::{BranchCompareEntry, BranchEntry, BranchLayout};
use ide_core::{CancellationToken, IdeError, IdeResult};
pub use incoming::{IncomingChange, IncomingPath, IncomingRevision};
pub use info::WorkingCopyInfo;
pub use merge::{EligibleRevision, EligibleRevisionsPage, MergeOptions, MergeResult};
pub use properties::PropertyDiff;
pub(crate) use remote::escape_path;
pub use remote::{
    RemoteEntry, cat_url, export_url, list_url, remote_copy, remote_delete, remote_log, remote_mkdir,
    repository_root_url,
};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
pub use update::{UpdateOptions, UpdateResult};

/// How `svn resolve` settles a conflict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolveAccept {
    /// The working file as the user (or a merge tool) left it.
    Working,
    /// The version before the conflicting change.
    Base,
    /// The whole file as it was locally.
    MineFull,
    /// The whole file as the repository has it.
    TheirsFull,
    /// Local side of the conflicting hunks only.
    MineConflict,
    /// Repository side of the conflicting hunks only.
    TheirsConflict,
}

impl ResolveAccept {
    fn arg(self) -> &'static str {
        match self {
            ResolveAccept::Working => "working",
            ResolveAccept::Base => "base",
            ResolveAccept::MineFull => "mine-full",
            ResolveAccept::TheirsFull => "theirs-full",
            ResolveAccept::MineConflict => "mine-conflict",
            ResolveAccept::TheirsConflict => "theirs-conflict",
        }
    }
}

/// How much of a folder a checkout brings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Depth {
    Empty,
    Files,
    Immediates,
    #[default]
    Infinity,
}

impl Depth {
    fn arg(self) -> &'static str {
        match self {
            Depth::Empty => "empty",
            Depth::Files => "files",
            Depth::Immediates => "immediates",
            Depth::Infinity => "infinity",
        }
    }
}

/// Options for Subversion Cleanup (`svn cleanup`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CleanupOptions {
    pub remove_unversioned: bool,
    pub remove_ignored: bool,
    pub include_externals: bool,
    pub vacuum_pristines: bool,
    /// Scope for `--remove-unversioned` / `--remove-ignored` (defaults to `self.root()`, never parent checkouts).
    pub target: Option<PathBuf>,
}

/// The revision `svn commit` / `svn copy` printed: `Committed revision 7.`
pub(crate) fn committed_revision(output: &str) -> Option<u64> {
    output.lines().find_map(|l| l.strip_prefix("Committed revision ")?.trim_end_matches('.').parse().ok())
}

fn targets(paths: &[PathBuf]) -> Vec<OsString> {
    paths.iter().map(|p| target(p)).collect()
}

fn contains_nested_vcs(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name == ".git" || name == ".svn" {
            return true;
        }
        if entry.file_type().is_ok_and(|t| t.is_dir()) && contains_nested_vcs(&entry.path()) {
            return true;
        }
    }
    false
}

impl WorkingCopy {
    /// `paths` inside the working copy, or its root for none given. Paths that are all
    /// outside it are an error, not the whole working copy.
    fn paths_or_root(&self, paths: &[PathBuf]) -> IdeResult<Vec<PathBuf>> {
        if paths.is_empty() {
            return Ok(vec![self.root().to_path_buf()]);
        }
        let inside = self.inside(paths);
        if inside.is_empty() {
            return Err(IdeError::invalid(format!("no path is in the working copy {}", self.root().display())));
        }
        Ok(inside)
    }

    /// `svn cleanup`: finishes or rolls back an interrupted operation and releases its lock.
    pub fn cleanup(&self, cancel: &CancellationToken) -> IdeResult<()> {
        // The lock an interrupted operation leaves is the checkout's, wherever this folder is in it.
        self.remote(&[args(["cleanup"]), vec![target(self.wc_root())]].concat(), Some(cancel)).map(|_| ())
    }

    /// `svn cleanup` with optional scoped unversioned/ignored removal, externals, and pristine vacuuming.
    pub fn cleanup_with_options(&self, opts: &CleanupOptions, cancel: &CancellationToken) -> IdeResult<()> {
        let scope = opts.target.as_deref().unwrap_or(self.root());
        if opts.remove_unversioned || opts.remove_ignored {
            self.require_inside(&[scope.to_path_buf()])?;
        }
        self.exclusively(|| {
            let mut argv = args(["cleanup"]);
            if opts.include_externals {
                argv.push("--include-externals".into());
            }
            if opts.vacuum_pristines {
                argv.push("--vacuum-pristines".into());
            }
            argv.push(target(self.wc_root()));
            self.remote(&argv, Some(cancel))?;

            if !(opts.remove_unversioned || opts.remove_ignored) {
                return Ok(());
            }

            let scope_canon = dunce::canonicalize(scope).unwrap_or_else(|_| scope.to_path_buf());
            let status_out =
                self.run(&[args(["status", "--no-ignore", "--xml", "--"]), vec![target(scope)]].concat())?;
            let mut link_cache = self.link_cache();
            let mut targets_to_delete: Vec<PathBuf> = xml::status(&status_out)?
                .into_iter()
                .filter(|e| {
                    (opts.remove_unversioned && e.item == "unversioned") || (opts.remove_ignored && e.item == "ignored")
                })
                .filter_map(|e| {
                    let raw = PathBuf::from(&e.path);
                    let abs = if raw.is_absolute() { raw } else { self.root().join(&raw) };
                    // The folder's real path and the name: a link counts where it is, not where it
                    // points; what is behind one is not this working copy's.
                    let canon = match (abs.parent().map(dunce::canonicalize), abs.file_name()) {
                        (Some(Ok(parent)), Some(name)) => parent.join(name),
                        _ => abs.clone(),
                    };
                    (link_cache.link_above(&abs).is_none() && canon != scope_canon && canon.starts_with(&scope_canon))
                        .then_some(abs)
                })
                .collect();
            // Sort longest-first so nested children are handled safely if both parent and child appear.
            targets_to_delete.sort_by_key(|p| std::cmp::Reverse(p.as_os_str().len()));
            for path in targets_to_delete {
                let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
                if meta.file_type().is_symlink() {
                    let _ = crate::backend::remove_link(&path);
                } else if meta.file_type().is_file() {
                    let _ = std::fs::remove_file(&path);
                } else if meta.file_type().is_dir() && !contains_nested_vcs(&path) {
                    let _ = std::fs::remove_dir_all(&path);
                }
            }
            Ok(())
        })
    }

    /// Marks the conflicts of `paths` resolved, keeping `accept`'s side.
    pub fn resolve(&self, paths: &[PathBuf], accept: ResolveAccept) -> IdeResult<()> {
        self.require_inside(paths)?;
        for chunk in paths.chunks(BATCH) {
            // The default depth: a folder's own conflict, not every conflict below it.
            self.run(&[args(["resolve", "--accept", accept.arg()]), targets(chunk)].concat())?;
        }
        Ok(())
    }

    /// `svn lock`; `steal` takes a lock someone else holds.
    pub fn lock(&self, paths: &[PathBuf], comment: &str, steal: bool, cancel: &CancellationToken) -> IdeResult<()> {
        self.require_inside(paths)?;
        // From a file, as a commit message: `-m` takes a comment that names a file for a mistake.
        let mut file = tempfile::NamedTempFile::new()?;
        file.write_all(comment.as_bytes())?;
        file.flush()?;
        let mut argv = args(["lock", "--encoding", "UTF-8", "--force-log", "-F"]);
        argv.push(file.path().into());
        if steal {
            argv.push("--force".into());
        }
        argv.extend(targets(paths));
        self.remote(&argv, Some(cancel)).map(|_| ())
    }

    /// `svn unlock`; `force` breaks a lock this working copy does not hold.
    pub fn unlock(&self, paths: &[PathBuf], force: bool, cancel: &CancellationToken) -> IdeResult<()> {
        self.require_inside(paths)?;
        let mut argv = args(["unlock"]);
        if force {
            argv.push("--force".into());
        }
        argv.extend(targets(paths));
        self.remote(&argv, Some(cancel)).map(|_| ())
    }

    /// Moves `paths` to the svn changelist `name`, or out of any with `None`.
    /// [`entries`](Self::entries) reports each file's changelist.
    pub fn set_changelist(&self, paths: &[PathBuf], name: Option<&str>) -> IdeResult<()> {
        self.require_inside(paths)?;
        let head = match name {
            // `--`: a list name may start with `-`.
            Some(name) => args(["changelist", "--", name]),
            None => args(["changelist", "--remove"]),
        };
        for chunk in paths.chunks(BATCH) {
            self.run(&[head.clone(), targets(chunk)].concat())?;
        }
        Ok(())
    }

    /// The `svn:ignore` patterns of `dir`.
    pub fn ignore_patterns(&self, dir: &Path) -> IdeResult<Vec<String>> {
        match self.run(&[args(["propget", "svn:ignore"]), vec![target(dir)]].concat()) {
            Ok(out) => Ok(String::from_utf8_lossy(&out)
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect()),
            // W200017: the property is not set.
            Err(e) if e.message.contains("200017:") => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    /// Adds `pattern` to the `svn:ignore` of `dir` (a versioned folder).
    pub fn ignore(&self, dir: &Path, pattern: &str) -> IdeResult<()> {
        self.require_inside(&[dir.to_path_buf()])?;
        let mut patterns = self.ignore_patterns(dir)?;
        if patterns.iter().any(|p| p == pattern) {
            return Ok(());
        }
        patterns.push(pattern.to_owned());
        let mut value = tempfile::NamedTempFile::new()?;
        value.write_all(format!("{}\n", patterns.join("\n")).as_bytes())?;
        value.flush()?;
        let mut argv = args(["propset", "svn:ignore", "--encoding", "UTF-8", "-F"]);
        argv.push(value.path().into());
        argv.push(target(dir));
        self.run(&argv).map(|_| ())
    }
}

fn validate_url(url: &str) -> IdeResult<&str> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') || !trimmed.contains("://") {
        return Err(IdeError::invalid("Enter a valid Subversion repository URL"));
    }
    Ok(trimmed)
}

fn validate_revision(revision: Option<&str>) -> IdeResult<&str> {
    let Some(raw) = revision.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok("HEAD");
    };
    if raw.eq_ignore_ascii_case("HEAD") {
        return Ok("HEAD");
    }
    if raw.chars().all(|c| c.is_ascii_digit()) {
        return Ok(raw);
    }
    if raw.starts_with('{')
        && raw.ends_with('}')
        && raw.len() >= 12
        && raw[1..raw.len() - 1].bytes().all(|b| b.is_ascii_digit() || matches!(b, b'-' | b':' | b'T' | b' ' | b'Z'))
    {
        return Ok(raw);
    }
    Err(IdeError::invalid("Revision must be HEAD, a number, or {YYYY-MM-DD}"))
}

fn write_message_file(message: &str, fallback: &str) -> IdeResult<tempfile::NamedTempFile> {
    let mut file = tempfile::NamedTempFile::new()?;
    let text = if message.trim().is_empty() { fallback } else { message };
    file.write_all(text.as_bytes())?;
    file.flush()?;
    Ok(file)
}
