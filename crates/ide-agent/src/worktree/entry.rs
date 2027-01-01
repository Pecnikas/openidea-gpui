//! A file or link as it is on disk, in a commit or in a copy.

use crate::worktree::changes::existing;
#[cfg(windows)]
use crate::worktree::restore::is_reparse_point;
use ide_core::{IdeError, IdeResult};
use ide_vcs::Repo;

use std::path::{Path, PathBuf};

/// What a path itself holds: a file's bytes, or the target a link names (what Git stores for
/// one). Never what a link points at.
#[derive(Clone, Debug, Default)]
pub(crate) struct Entry {
    pub(super) link: bool,
    pub(crate) bytes: Vec<u8>,
    /// For a link on Windows that was one to a folder (`Some(true)`) or to a file: what a copy
    /// kept of it, so the link comes back as it was. `None`: not known, as for one Git holds.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) dir: Option<bool>,
}

impl Entry {
    pub(crate) fn is_link(&self) -> bool {
        self.link
    }
}

/// Entries are the same when they hold the same, whatever kind of link a link is.
impl PartialEq for Entry {
    fn eq(&self, other: &Self) -> bool {
        self.link == other.link && self.bytes == other.bytes
    }
}

/// Whether `path` is a link; one that can't be looked at counts as one, so nothing goes through it.
pub(super) fn is_link(path: &Path) -> bool {
    link_where(path, |meta| meta.file_type().is_symlink())
}

/// Whether `path` could send a path through it elsewhere. On Windows that is every reparse point
/// (not only a symbolic link or a junction), which is what keeps a write inside the checkout; a
/// file the system compresses in place is one too, though it is no link to read or save.
fn redirects(path: &Path) -> bool {
    #[cfg(windows)]
    return link_where(path, is_reparse_point);
    #[cfg(not(windows))]
    is_link(path)
}

fn link_where(path: &Path, test: impl Fn(&std::fs::Metadata) -> bool) -> bool {
    match path.symlink_metadata() {
        Ok(meta) => test(&meta),
        // Missing, or below a file: nothing there to be a link.
        Err(e) => !matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory),
    }
}

/// The folders of `native` (the path below the checkout), found at `path`, that are links: with
/// one, nothing at `path` is in the checkout.
pub(super) fn links_above<'a>(path: &'a Path, native: &Path) -> impl Iterator<Item = &'a Path> {
    let folders = native.components().count().saturating_sub(1);
    path.ancestors().skip(1).take(folders).filter(|folder| redirects(folder))
}

fn under_link(path: &Path, native: &Path) -> bool {
    links_above(path, native).next().is_some()
}

pub(super) fn in_linked_folder(rel: &str) -> IdeError {
    IdeError::invalid(format!("{rel} is in a folder that is now a link; roll back that link first"))
}

#[cfg(unix)]
fn link_bytes(target: PathBuf) -> Vec<u8> {
    std::os::unix::ffi::OsStringExt::into_vec(target.into_os_string())
}

#[cfg(windows)]
fn link_bytes(target: PathBuf) -> Vec<u8> {
    target.to_string_lossy().replace('\\', "/").into_bytes()
}

#[cfg(windows)]
pub(super) fn symlink(target: Vec<u8>, dir: Option<bool>, path: &Path) -> std::io::Result<()> {
    let target = PathBuf::from(String::from_utf8_lossy(&target).replace('/', "\\"));
    // A link Git holds doesn't say what it is: a folder, when the target is one now.
    if dir.unwrap_or_else(|| path.parent().is_some_and(|parent| parent.join(&target).is_dir())) {
        std::os::windows::fs::symlink_dir(target, path)
    } else {
        std::os::windows::fs::symlink_file(target, path)
    }
}

/// The entry of `rel` at `path` (`Some(None)`: none), or `None` when it is there but can't be read.
pub(crate) fn on_disk(path: &Path, rel: &str) -> Option<Option<Entry>> {
    if under_link(path, Path::new(rel)) {
        return Some(None);
    }
    if !is_link(path) {
        return existing(path).map(|bytes| bytes.map(|bytes| Entry { link: false, bytes, ..Default::default() }));
    }
    std::fs::read_link(path)
        .ok()
        .map(|target| Some(Entry { link: true, bytes: link_bytes(target), dir: dir_link(path) }))
}

/// The entry of `path` at `rev`.
pub(super) fn at_rev(repo: &Repo, path: &Path, rev: &str) -> IdeResult<Option<Entry>> {
    // `HEAD` could move between the two reads. Without a commit it holds nothing.
    let head;
    let rev = if rev == "HEAD" {
        let Some(commit) = repo.head()?.1 else { return Ok(None) };
        head = commit;
        head.as_str()
    } else {
        rev
    };
    let Some(bytes) = repo.file_bytes_at(path, Some(rev))? else { return Ok(None) };
    // With `core.symlinks` off, Git checks a link out as a file holding its target.
    let link = repo.diff_entry_at(path, rev)?.is_some_and(|entry| entry.mode == "120000")
        && repo.config_get_bool("core.symlinks")? != Some(false);
    Ok(Some(Entry { link, bytes, ..Default::default() }))
}

/// Whether the link at `path` is one to a folder (Windows keeps the kind in the link).
#[cfg(windows)]
fn dir_link(path: &Path) -> Option<bool> {
    use std::os::windows::fs::MetadataExt;
    const DIRECTORY: u32 = 0x10;
    path.symlink_metadata().ok().map(|meta| meta.file_attributes() & DIRECTORY != 0)
}

#[cfg(not(windows))]
fn dir_link(_: &Path) -> Option<bool> {
    None
}

/// Saves `path` as `copy`: a link as the target it names, in a `.link` file beside that name
/// (`.dirlink` for a Windows link to a folder).
pub(super) fn keep_copy(path: &Path, copy: &Path) -> std::io::Result<()> {
    if is_link(path) {
        let sidecar = if dir_link(path) == Some(true) { "dirlink" } else { "link" };
        std::fs::write(copy.with_extension(sidecar), link_bytes(std::fs::read_link(path)?))
    } else {
        std::fs::copy(path, copy).map(drop)
    }
}

/// The link kept as `copy`, if one was.
pub(super) fn read_link_copy(copy: &Path) -> Option<Entry> {
    [("link", Some(false)), ("dirlink", Some(true))].into_iter().find_map(|(sidecar, dir)| {
        let bytes = std::fs::read(copy.with_extension(sidecar)).ok()?;
        Some(Entry { link: true, bytes, dir: if cfg!(windows) { dir } else { None } })
    })
}

pub(super) fn read_file_copy(copy: &Path) -> Option<Entry> {
    std::fs::read(copy).ok().map(|bytes| Entry { link: false, bytes, ..Default::default() })
}

pub(super) fn read_copy(copy: &Path) -> Option<Entry> {
    read_link_copy(copy).or_else(|| read_file_copy(copy))
}

/// Whether a copy of a link is kept as `copy`.
pub(super) fn has_link_copy(copy: &Path) -> bool {
    ["link", "dirlink"].iter().any(|sidecar| copy.with_extension(sidecar).is_file())
}
