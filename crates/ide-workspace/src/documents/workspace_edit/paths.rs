//! The paths an edit touches, through renames and links.

use ide_core::{FileEdit, IdeError, IdeResult, WorkspaceEdit};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Absolute lexical spelling, without resolving links that resource operations may replace.
fn lexical_path(path: &Path) -> IdeResult<PathBuf> {
    let path = if path.is_absolute() { path.to_owned() } else { std::env::current_dir()?.join(path) };
    let mut clean = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                clean.pop();
            }
            other => clean.push(other),
        }
    }
    Ok(clean)
}

/// Resolve parent aliases while retaining the last component of resource operations.
fn normalized(path: &Path) -> IdeResult<PathBuf> {
    let clean = lexical_path(path)?;
    let Some(name) = clean.file_name() else { return Ok(clean) };
    let parent = clean.parent().expect("absolute path");
    let parent = dunce::canonicalize(parent).map_err(IdeError::from).or_else(|_| normalized(parent))?;
    Ok(parent.join(name))
}

pub(super) fn text_path(path: &Path) -> IdeResult<PathBuf> {
    dunce::canonicalize(path).map_err(IdeError::from).or_else(|_| normalized(path))
}

/// Resolve existing parent links one component at a time. Stop before entering
/// any resource operation's namespace, even through another spelling or link chain.
fn after_resources(path: &Path, changed: &[(PathBuf, PathBuf)], links: u32) -> IdeResult<PathBuf> {
    if links > 40 {
        return Err(IdeError::invalid("too many symbolic links in workspace edit"));
    }
    let path = lexical_path(path)?;
    let parts: Vec<_> = path.components().collect();
    let mut current = PathBuf::new();
    for (index, part) in parts.iter().enumerate() {
        current.push(part);
        if let Some((_, resolved)) = changed.iter().find(|(original, _)| *original == current) {
            let suffix: PathBuf = parts[index + 1..].iter().collect();
            return Ok(if suffix.as_os_str().is_empty() { resolved.clone() } else { resolved.join(suffix) });
        }
        if index + 1 == parts.len() || !matches!(part, std::path::Component::Normal(_)) {
            continue;
        }
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let target = fs::read_link(&current)?;
                let target = if target.is_absolute() { target } else { current.parent().expect("parent").join(target) };
                let suffix: PathBuf = parts[index + 1..].iter().collect();
                return after_resources(&target.join(suffix), changed, links + 1);
            }
            Err(error) if !matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
                return Err(error.into());
            }
            _ => {}
        }
        if let Ok(canonical) = dunce::canonicalize(&current) {
            current = canonical;
        }
    }
    Ok(current)
}

pub(super) fn normalize_edit(edit: &WorkspaceEdit) -> IdeResult<WorkspaceEdit> {
    // Later paths below a resource operation refer to its future filesystem
    // state. Preserve that suffix, including links in the old directory tree.
    let mut changed: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut files = Vec::new();
    for file in &edit.files {
        let resolve = |path: &Path, text: bool| -> IdeResult<PathBuf> {
            if ide_core::is_virtual_uri(&path.to_string_lossy()) {
                return Err(IdeError::invalid("library documents are always read-only"));
            }
            if !changed.is_empty() {
                return after_resources(path, &changed, 0);
            }
            if text { text_path(path) } else { normalized(path) }
        };
        let next = match file {
            FileEdit::Edit { path, edits, version } => {
                FileEdit::Edit { path: resolve(path, true)?.into(), edits: edits.clone(), version: *version }
            }
            FileEdit::Create { path, overwrite } => {
                FileEdit::Create { path: resolve(path, false)?.into(), overwrite: *overwrite }
            }
            FileEdit::Rename { from, to } => {
                FileEdit::Rename { from: resolve(from, false)?.into(), to: resolve(to, false)?.into() }
            }
            FileEdit::Delete { path, recursive } => {
                FileEdit::Delete { path: resolve(path, false)?.into(), recursive: *recursive }
            }
        };
        let resources: Vec<_> = match (file, &next) {
            (FileEdit::Rename { from, to }, FileEdit::Rename { from: new_from, to: new_to }) => {
                vec![(from, new_from), (to, new_to)]
            }
            (FileEdit::Create { path, .. }, FileEdit::Create { path: new, .. })
            | (FileEdit::Delete { path, .. }, FileEdit::Delete { path: new, .. }) => vec![(path, new)],
            _ => Vec::new(),
        };
        for (original, resolved) in resources {
            changed.push((lexical_path(original)?, resolved.to_path_buf()));
            changed.push((resolved.to_path_buf(), resolved.to_path_buf()));
        }
        files.push(next);
    }
    Ok(WorkspaceEdit { files, preconditions: edit.preconditions.clone() })
}

pub(super) fn paths(edit: &WorkspaceEdit) -> IdeResult<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for file in &edit.files {
        match file {
            FileEdit::Edit { path, .. } | FileEdit::Create { path, .. } | FileEdit::Delete { path, .. } => {
                paths.push(path.to_path_buf())
            }
            FileEdit::Rename { from, to } => {
                if to != from && to.starts_with(from) {
                    return Err(IdeError::invalid("cannot move a directory into itself"));
                }
                paths.extend([from.to_path_buf(), to.to_path_buf()]);
            }
        }
    }
    // Include missing parents so rollback/undo also removes directories we create.
    for path in &mut paths {
        while let Some(parent) = path.parent() {
            match fs::symlink_metadata(parent) {
                Ok(_) => break,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => *path = parent.to_owned(),
                Err(e) => return Err(e.into()),
            }
        }
        if path.parent().is_none() {
            return Err(IdeError::invalid("cannot refactor a filesystem root"));
        }
    }
    paths.sort();
    paths.dedup();
    let mut roots: Vec<PathBuf> = Vec::new();
    for path in paths {
        if !roots.iter().any(|p| path.starts_with(p)) {
            roots.push(path);
        }
    }
    Ok(roots)
}

/// On a case-insensitive file system a case-only rename's two roots name one directory entry.
/// Only the spelling on disk keeps a snapshot, so a restore recreates the entry with that name.
/// `keys` are the lowercased roots, to skip the identity check for unrelated paths.
pub(super) fn spelled_elsewhere(index: usize, roots: &[PathBuf], keys: &[String]) -> bool {
    let on_disk = |path: &Path| {
        path.parent().zip(path.file_name()).is_some_and(|(dir, name)| {
            fs::read_dir(dir).is_ok_and(|entries| entries.flatten().any(|entry| entry.file_name() == name))
        })
    };
    let path = &roots[index];
    let mut aliases = roots.iter().zip(keys).enumerate().filter(|&(other, (alias, key))| {
        other != index && *key == keys[index] && ide_vfs::same_file(path, alias).unwrap_or(false)
    });
    aliases.any(|(_, (alias, _))| on_disk(alias)) && !on_disk(path)
}

pub(super) fn check_link_parents(path: &Path) -> IdeResult<()> {
    for parent in path.ancestors().skip(1) {
        match fs::symlink_metadata(parent) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(IdeError::invalid(format!("workspace edit traverses symbolic link {}", parent.display())));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

pub(super) type FileIdentity = (u64, u64);

/// The hash of the bytes an operation last wrote into each file it saved, so restoring it later
/// writes in place only a file nobody else wrote since.
pub(super) type Written = HashMap<FileIdentity, blake3::Hash>;

/// The device and inode of the regular file at `path`. `None` on platforms without a stable
/// file id (Windows), where restoring replaces the file as before.
pub(super) fn file_identity(path: &Path) -> Option<FileIdentity> {
    identity_of(&fs::symlink_metadata(path).ok().filter(fs::Metadata::is_file)?)
}

/// [`file_identity`] of a file that has other hard links.
pub(super) fn linked_file(path: &Path) -> Option<FileIdentity> {
    let meta = fs::symlink_metadata(path).ok().filter(fs::Metadata::is_file)?;
    if links(&meta) > 1 { identity_of(&meta) } else { None }
}

pub(super) fn identity_of(meta: &fs::Metadata) -> Option<FileIdentity> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

pub(super) fn links(meta: &fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.nlink()
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        1
    }
}
