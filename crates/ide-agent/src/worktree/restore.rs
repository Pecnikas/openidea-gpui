//! Putting files back without following a link out of the checkout.

use super::rename_sources;
use crate::model::AgentChange;
use crate::worktree::changes::TaskBase;
use crate::worktree::copies::{NestedBase, Stamp, restore_content, saved_name};
use crate::worktree::entry::{Entry, in_linked_folder, links_above, read_copy};
#[cfg(windows)]
use crate::worktree::entry::{is_link, symlink};
use crate::worktree::repos::nested_repos;
use crate::worktree::turn::PutBack;
use ide_core::{IdeError, IdeResult};
use std::collections::{BTreeMap, BTreeSet};

use std::path::{Path, PathBuf};

/// Where `change` is below the checkout: its `rel_path`, unless that was written for the user
/// (the files of nested repositories are named from the folder holding them).
/// `nested_base` holds that folder once found.
/// Fails, rather than going by the name written for the user, when that folder can't be found.
fn native_rel(nested_base: &mut NestedBase, cwd: &Path, change: &AgentChange) -> IdeResult<PathBuf> {
    if change.repo.is_none() {
        return Ok(PathBuf::from(&change.rel_path));
    }
    let base = nested_base.get_or_insert_with(|| nested_repos(cwd).ok().flatten().map(|(base, _)| base));
    base.as_deref()
        .and_then(|base| change.path.0.strip_prefix(base).ok())
        .map(Path::to_path_buf)
        .ok_or_else(|| IdeError::invalid(format!("{} is not below {}", change.rel_path, cwd.display())))
}

/// Resolve the entire selection, including rename sources, before changing any files.
pub(crate) fn plan_selected<'a>(
    cwd: &Path,
    rev: Option<&str>,
    changes: impl IntoIterator<Item = &'a AgentChange>,
    before: &BTreeMap<String, Stamp>,
    saved: Option<&Path>,
) -> IdeResult<Vec<PutBack>> {
    let sources = match rev {
        Some(rev) => rename_sources(cwd, rev)?,
        None => Default::default(),
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut nested_base = None;
    for change in changes {
        for change in std::iter::once(change).chain(sources.get(&change.rel_path)) {
            if !seen.insert(change.rel_path.clone()) {
                continue;
            }
            let content = restore_content(cwd, rev, change, before, saved)?;
            let native = native_rel(&mut nested_base, cwd, change)?;
            out.push(PutBack { rel: change.rel_path.clone(), native, path: change.path.0.clone(), content });
        }
    }
    check_links(&out)?;
    Ok(out)
}

/// The files the task changed since it started, with what to put back. Fails, changing
/// nothing, when one can't be put back.
pub(crate) fn plan_restore(
    at: &TaskBase,
    before: &BTreeMap<String, Stamp>,
    saved: Option<&Path>,
    touched: Option<&BTreeSet<String>>,
) -> IdeResult<Vec<PutBack>> {
    let changes = at.changes(before, saved, touched)?;
    plan_selected(at.cwd(), at.rev()?.as_deref(), &changes, before, saved)
}

/// Fails, before anything is put back, when `planned` writes into a linked folder it doesn't
/// also remove.
pub(crate) fn check_links(planned: &[PutBack]) -> IdeResult<()> {
    let removed: BTreeSet<&Path> = planned.iter().filter(|f| f.content.is_none()).map(|f| f.path.as_path()).collect();
    for file in planned.iter().filter(|f| f.content.is_some()) {
        // Only the outermost link counts: the ones seen through it go when it does.
        if links_above(&file.path, &file.native).last().is_some_and(|folder| !removed.contains(folder)) {
            return Err(in_linked_folder(&file.rel));
        }
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn put_at(root: &std::os::fd::OwnedFd, native: &Path, rel: &str, content: Option<Entry>) -> IdeResult<()> {
    let (dir, name) = match open_parent(root, native, content.is_some())? {
        Parent::Open(dir, name) => (dir, name),
        Parent::Absent => return Ok(()),
        Parent::Linked => {
            return match content {
                None => Ok(()),
                Some(_) => Err(in_linked_folder(rel)),
            };
        }
    };
    put_in(&dir, &name, content)
}

/// All mutations in one rollback share a checkout. Resolve its spelling once, before writing.
pub(super) fn planned_root(planned: &[PutBack]) -> IdeResult<PathBuf> {
    let first = &planned[0];
    let root = first
        .path
        .ancestors()
        .nth(first.native.components().count())
        .ok_or_else(|| IdeError::invalid(format!("{} is outside the checkout", first.path.display())))?;
    for file in planned {
        if file.native.as_os_str().is_empty()
            || file.native.components().any(|c| !matches!(c, std::path::Component::Normal(_)))
            || file.path.strip_prefix(root).ok() != Some(file.native.as_path())
        {
            return Err(IdeError::invalid(format!("{} is outside the checkout", file.path.display())));
        }
    }
    Ok(dunce::canonicalize(root)?)
}

/// Where the folder of a file is, looked up from the checkout without following a link.
#[cfg(unix)]
pub(super) enum Parent {
    /// The folder, opened, and the file's name in it.
    Open(std::os::fd::OwnedFd, std::ffi::OsString),
    Absent,
    /// A link stands in for one of the folders.
    Linked,
}

/// Open a directory without following links, using a search-only handle where available.
#[cfg(unix)]
pub(super) fn open_dir(at: Option<&std::os::fd::OwnedFd>, name: &Path) -> rustix::io::Result<std::os::fd::OwnedFd> {
    use rustix::fs::{Mode, OFlags};
    let flags = OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let open = |flags: OFlags| match at {
        Some(dir) => rustix::fs::openat(dir, name, flags, Mode::empty()),
        None => rustix::fs::open(name, flags, Mode::empty()),
    };
    match open(flags | OFlags::RDONLY) {
        #[cfg(any(target_os = "linux", target_os = "android", target_os = "freebsd"))]
        Err(rustix::io::Errno::ACCESS) => open(flags | OFlags::PATH),
        found => found,
    }
}

/// Walk from the checkout handle without following links. Make missing folders when `create`.
#[cfg(unix)]
pub(super) fn open_parent(root: &std::os::fd::OwnedFd, native: impl AsRef<Path>, create: bool) -> IdeResult<Parent> {
    use rustix::fs::{AtFlags, FileType, Mode};
    use rustix::io::Errno;
    let native = native.as_ref();
    let Some((file, folders)) =
        native.iter().collect::<Vec<_>>().split_last().map(|(f, d)| (f.to_os_string(), d.to_vec()))
    else {
        return Err(IdeError::invalid(format!("{} is not a path inside the checkout", native.display())));
    };
    let mut dir = root.try_clone()?;
    for folder in folders {
        dir = match open_dir(Some(&dir), Path::new(folder)) {
            Ok(next) => next,
            Err(Errno::NOENT) if !create => return Ok(Parent::Absent),
            Err(Errno::NOENT) => {
                match rustix::fs::mkdirat(&dir, folder, Mode::from_bits_truncate(0o777)) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(e) => return Err(io_err(e)),
                }
                open_dir(Some(&dir), Path::new(folder)).map_err(io_err)?
            }
            // A link, or something that isn't a folder.
            Err(e @ (Errno::LOOP | Errno::NOTDIR)) => {
                let stat = rustix::fs::statat(&dir, folder, AtFlags::SYMLINK_NOFOLLOW).map_err(io_err)?;
                return if FileType::from_raw_mode(stat.st_mode) == FileType::Symlink {
                    Ok(Parent::Linked)
                } else {
                    Err(io_err(e))
                };
            }
            Err(e) => return Err(io_err(e)),
        };
    }
    Ok(Parent::Open(dir, file))
}

#[cfg(unix)]
pub(super) fn io_err(e: rustix::io::Errno) -> IdeError {
    std::io::Error::from(e).into()
}

/// Puts `content` at `name` in `dir`, or removes what is there when there is none. A link in the
/// way is replaced, not followed, and so is a file where a link was.
#[cfg(unix)]
pub(super) fn put_in(dir: &std::os::fd::OwnedFd, name: &std::ffi::OsStr, content: Option<Entry>) -> IdeResult<()> {
    use rustix::fs::{AtFlags, FileType, Mode, OFlags};
    use std::io::Write;
    let is_link = match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => FileType::from_raw_mode(stat.st_mode) == FileType::Symlink,
        Err(rustix::io::Errno::NOENT) => false,
        Err(error) => return Err(io_err(error)),
    };
    if content.as_ref().is_none_or(|entry| entry.link) || is_link {
        match rustix::fs::unlinkat(dir, name, AtFlags::empty()) {
            Err(e) if e != rustix::io::Errno::NOENT => return Err(std::io::Error::from(e).into()),
            _ => {}
        }
    }
    let Some(entry) = content else { return Ok(()) };
    if entry.link {
        rustix::fs::symlinkat(entry.bytes.as_slice(), dir, name).map_err(std::io::Error::from)?;
    } else {
        let file = rustix::fs::openat(
            dir,
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate(0o666),
        )
        .map_err(std::io::Error::from)?;
        std::fs::File::from(file).write_all(&entry.bytes)?;
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn is_reparse_point(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// Keep the parent folders open with read sharing only until the write completes.
#[cfg(windows)]
pub(super) fn put_at(root: &Path, native: &Path, rel: &str, content: Option<Entry>) -> IdeResult<()> {
    let _held = match hold_parent(root, native, content.is_some())? {
        Held::Folders(folders) => folders,
        Held::Absent => return Ok(()),
        Held::Linked => {
            return match content {
                None => Ok(()),
                Some(_) => Err(in_linked_folder(rel)),
            };
        }
    };
    put_in(&root.join(native), content)
}

/// The folders of a file, looked up from the checkout without following a link.
#[cfg(windows)]
pub(super) enum Held {
    /// The folders below the checkout, held until the leaf operation completes.
    Folders(Vec<std::fs::File>),
    Absent,
    /// A link (a symbolic link or a junction) stands in for one of the folders.
    Linked,
}

/// Deny delete sharing to prevent renames and write sharing to prevent turning an empty folder
/// into a reparse point in place. Ask to traverse because attributes alone don't participate in
/// sharing checks. A reparse point is opened as itself.
#[cfg(windows)]
fn hold(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_TRAVERSE: u32 = 0x20;
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    std::fs::OpenOptions::new()
        .access_mode(FILE_TRAVERSE | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(flags)
        .open(path)
}

#[cfg(windows)]
pub(super) fn hold_root(root: &Path) -> IdeResult<std::fs::File> {
    let handle = hold(root)?;
    let meta = handle.metadata()?;
    if is_reparse_point(&meta) || !meta.is_dir() {
        return Err(IdeError::invalid(format!("{} is not a checkout folder", root.display())));
    }
    Ok(handle)
}

/// Walk from the held checkout, keeping each parent open before looking up its children.
#[cfg(windows)]
pub(super) fn hold_parent(root: &Path, native: &Path, create: bool) -> IdeResult<Held> {
    use std::io::ErrorKind;
    let mut folders = Vec::new();
    let mut at = root.to_path_buf();
    let names: Vec<_> = native.iter().collect();
    let Some((_, dirs)) = names.split_last() else {
        return Err(IdeError::invalid(format!("{} is not a path inside the checkout", native.display())));
    };
    for name in dirs {
        at.push(name);
        let folder = match hold(&at) {
            Ok(folder) => folder,
            Err(e) if e.kind() == ErrorKind::NotFound && !create => return Ok(Held::Absent),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                match std::fs::create_dir(&at) {
                    Ok(()) => {}
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e.into()),
                }
                hold(&at)?
            }
            Err(e) => return Err(e.into()),
        };
        let kind = folder.metadata()?;
        if is_reparse_point(&kind) {
            return Ok(Held::Linked);
        }
        if !kind.is_dir() {
            return Err(
                std::io::Error::new(ErrorKind::NotADirectory, format!("{} is not a folder", at.display())).into()
            );
        }
        folders.push(folder);
    }
    Ok(Held::Folders(folders))
}

/// Puts `content` at `path`, whose folders are held, or removes what is there when there is none.
/// A link in the way is replaced, not followed, and so is a file where a link was.
#[cfg(windows)]
pub(super) fn put_in(path: &Path, content: Option<Entry>) -> IdeResult<()> {
    if content.as_ref().is_none_or(|entry| entry.link) || is_link(path) {
        // Windows removes a link to a folder as a folder. Removing never follows a link.
        let removed =
            std::fs::remove_file(path).or_else(|e| if is_link(path) { std::fs::remove_dir(path) } else { Err(e) });
        match removed {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    let Some(entry) = content else { return Ok(()) };
    if entry.link {
        // Fails when the name is taken again meanwhile, instead of following what took it.
        symlink(entry.bytes, entry.dir, path)?;
    } else {
        write_file(path, &entry.bytes)?;
    }
    Ok(())
}

/// Writes `bytes` to the file at `path` (made when missing). A link that took the name since it
/// was looked at is what gets opened, not what it points at, and is refused.
#[cfg(windows)]
pub(super) fn write_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    // No read access: a file another process shares for writing only is still written.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .access_mode(GENERIC_WRITE | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if is_reparse_point(&file.metadata()?) {
        return Err(std::io::Error::other(format!("{} became a link while it was being written", path.display())));
    }
    file.set_len(0)?;
    file.write_all(bytes)
}

/// The copy of `rel` saved in `dir`, if there is one.
pub(crate) fn saved_copy(dir: &Path, rel: &str) -> Option<Entry> {
    read_copy(&dir.join(saved_name(rel)))
}
