//! Writing a skill without following links.

#[cfg(unix)]
use crate::extensions::skill_installer::scan::MAX_SYMLINK_HOPS;
use crate::extensions::skill_installer::scan::validate_rel_skill_file;
use ide_core::error::ErrorKind;
use ide_core::{IdeError, IdeResult};
#[cfg(unix)]
use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Creates the missing parent directories of `rel` under `root`, refusing to pass through a symlink or
/// anything else that is not a real directory.
pub(super) fn create_parent_dirs_no_follow(root: &Path, rel: &Path) -> IdeResult<()> {
    let mut dir = root.to_path_buf();
    let Some(parent) = rel.parent() else { return Ok(()) };
    for component in parent.components() {
        dir.push(component);
        match std::fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                return Err(IdeError::invalid(format!(
                    "Skill path {:?} passes through a symlink or file",
                    rel.display().to_string()
                )));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => std::fs::create_dir(&dir)?,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Creates `target` below the existing `anchor` (the home or project folder) without following a
/// symlink in any directory between them, the harness store root included.
fn create_dirs_below_anchor(anchor: &Path, target: &Path) -> IdeResult<()> {
    if !anchor.is_dir() {
        return Err(IdeError::not_found(format!("{} does not exist", anchor.display())));
    }
    let rel = target
        .strip_prefix(anchor)
        .map_err(|_| IdeError::invalid(format!("{} is outside {}", target.display(), anchor.display())))?;
    let mut dir = anchor.to_path_buf();
    for component in rel.components() {
        if !matches!(component, Component::Normal(_)) {
            return Err(IdeError::invalid(format!("{} is not a plain path below the store", target.display())));
        }
        dir.push(component);
        match std::fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                return Err(IdeError::invalid(format!("{} passes through a symlink or file", dir.display())));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => std::fs::create_dir(&dir)?,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Whether the symlink at `link` resolves strictly inside `root` (canonical), following links on disk.
/// Components that do not exist are resolved lexically.
#[cfg(unix)]
pub(super) fn link_resolves_inside(root: &Path, link: &Path) -> bool {
    let (Some(parent), Ok(target)) = (link.parent(), std::fs::read_link(link)) else { return false };
    let Ok(mut dir) = std::fs::canonicalize(parent) else { return false };
    if !dir.starts_with(root) || target.is_absolute() {
        return false;
    }
    let mut pending: VecDeque<PathBuf> = target.components().map(|c| PathBuf::from(c.as_os_str())).collect();
    let mut hops = 0;
    while let Some(seg) = pending.pop_front() {
        match seg.to_str() {
            Some(".") => continue,
            Some("..") => {
                if dir == root {
                    return false;
                }
                dir.pop();
                continue;
            }
            _ => {}
        }
        let next = dir.join(&seg);
        match std::fs::symlink_metadata(&next) {
            Ok(meta) if meta.file_type().is_symlink() => {
                hops += 1;
                let Ok(next_target) = std::fs::read_link(&next) else { return false };
                if hops > MAX_SYMLINK_HOPS || next_target.is_absolute() {
                    return false;
                }
                for c in next_target.components().rev() {
                    pending.push_front(PathBuf::from(c.as_os_str()));
                }
            }
            _ => dir = next,
        }
    }
    dir != root
}

/// Atomically writes `regular_files`, `in_root_symlinks`, and `extra_files` into a staging folder
/// under `target_root`, verifies created symlinks stay inside the folder, and swaps into `<target_root>/<folder_name>`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn write_staged_subtree(
    anchor: &Path,
    target_root: &Path,
    folder_name: &str,
    overwrite: bool,
    noun_cap: &str,
    regular_files: &[(PathBuf, Vec<u8>, bool)],
    in_root_symlinks: &[(PathBuf, PathBuf)],
    extra_files: &[(&str, &[u8])],
) -> IdeResult<PathBuf> {
    create_dirs_below_anchor(anchor, target_root)?;
    if folder_name.is_empty() || !Path::new(folder_name).components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(IdeError::invalid(format!("Invalid {} folder name", noun_cap.to_ascii_lowercase())));
    }
    let final_dir = target_root.join(folder_name);
    let existing = match std::fs::symlink_metadata(&final_dir) {
        Ok(meta) if meta.is_dir() => true,
        Ok(_) => {
            return Err(IdeError::invalid(format!(
                "{} is a symlink or file, not a {} folder",
                final_dir.display(),
                noun_cap.to_ascii_lowercase()
            )));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.into()),
    };
    if existing && !overwrite {
        return Err(IdeError::new(
            ErrorKind::AlreadyExists,
            format!("{noun_cap} `{folder_name}` is already installed in {}", target_root.display()),
        ));
    }

    let nonce = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or_default();
    let staging = target_root.join(format!(".staging-{folder_name}-{nonce}-{}", std::process::id()));
    let write_res = (|| -> IdeResult<()> {
        std::fs::create_dir_all(&staging)?;
        for (rel_path, bytes, is_exec) in regular_files {
            create_parent_dirs_no_follow(&staging, rel_path)?;
            let dest = staging.join(rel_path);
            std::fs::write(&dest, bytes)?;
            #[cfg(unix)]
            if *is_exec {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755));
            }
            #[cfg(not(unix))]
            let _ = is_exec;
        }
        for (rel_str, bytes) in extra_files {
            let rel_path = validate_rel_skill_file(rel_str)?;
            create_parent_dirs_no_follow(&staging, &rel_path)?;
            std::fs::write(staging.join(&rel_path), bytes)?;
        }
        for (rel_link, target) in in_root_symlinks {
            create_parent_dirs_no_follow(&staging, rel_link)?;
            let dest = staging.join(rel_link);
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, &dest)?;
            #[cfg(not(unix))]
            {
                let resolved = dest.parent().unwrap_or(&staging).join(target);
                if resolved.is_file() {
                    std::fs::copy(&resolved, &dest)?;
                }
            }
        }
        // Backstop for the scan's graph check: resolve every created link on disk, where the file
        // system's own case and Unicode folding apply.
        #[cfg(unix)]
        {
            let root = std::fs::canonicalize(&staging)?;
            for (rel_link, _) in in_root_symlinks {
                if !link_resolves_inside(&root, &staging.join(rel_link)) {
                    return Err(IdeError::invalid(format!(
                        "Symlink {:?} leaves the {} folder",
                        rel_link.display().to_string(),
                        noun_cap.to_ascii_lowercase()
                    )));
                }
            }
        }
        let backup = if existing {
            let bak = target_root.join(format!(".old-{folder_name}-{nonce}"));
            std::fs::rename(&final_dir, &bak)?;
            Some(bak)
        } else {
            None
        };
        if let Err(err) = std::fs::rename(&staging, &final_dir) {
            if let Some(bak) = backup {
                let _ = std::fs::rename(&bak, &final_dir);
            }
            return Err(err.into());
        }
        if let Some(bak) = backup {
            let _ = std::fs::remove_dir_all(bak);
        }
        Ok(())
    })();

    if write_res.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    write_res?;
    Ok(final_dir)
}
