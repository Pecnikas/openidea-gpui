//! Writing a file so that whoever reads it meanwhile sees the old or the new contents, never a part.

use crate::replace::{lock_target, rename_over};
use crate::{IdeError, IdeResult};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static TMP_COUNTER: AtomicU32 = AtomicU32::new(0);
const TMP_MARKER: &str = ".openidea-tmp-";

pub fn temp_path_for(target: &Path) -> PathBuf {
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    target.with_file_name(format!(".{name}{TMP_MARKER}{}-{n}", std::process::id()))
}

/// Whether `path` is one of `write_atomic`'s short-lived temp files.
pub fn is_atomic_temp(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with('.') && n.contains(TMP_MARKER))
}

/// `sync_all` failures that mean "this filesystem cannot fsync at all", not that
/// the data was lost: ENOTTY (`os error 25`, virtio-fs on macOS VMs answering
/// F_FULLFSYNC/fsync with "Inappropriate ioctl for device") and EINVAL (some
/// network filesystems). Other errors keep failing the write.
fn sync_error_is_tolerable(e: &std::io::Error) -> bool {
    if e.kind() == std::io::ErrorKind::InvalidInput {
        return true;
    }
    // EINVAL is already covered by InvalidInput; ENOTTY has no ErrorKind of its own.
    #[cfg(unix)]
    return e.raw_os_error() == Some(25);
    #[cfg(not(unix))]
    false
}

/// Writes `bytes` to `path` atomically: temp file in the same directory, fsync,
/// rename over the target. Preserves the permissions of an existing file and
/// writes through symlinks. Falls back to an in-place write when the directory
/// does not allow creating files. Returns the new mtime in ms.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> IdeResult<f64> {
    let _guard = lock_target(path);
    write_atomic_locked(path, bytes, true, false, true)
}

/// [`write_atomic`] without the fsync: the rename still makes the write atomic, but a
/// crash can lose the new content or leave it short. For writes the caller remembers as
/// unsynced and flushes before they become the only copy of something.
pub fn write_atomic_unsynced(path: &Path, bytes: &[u8]) -> IdeResult<f64> {
    let _guard = lock_target(path);
    write_atomic_locked(path, bytes, true, false, false)
}

/// `sync_all` on an existing file, with the tolerable-filesystem handling of [`write_atomic`].
pub fn sync_file(path: &Path) -> IdeResult<()> {
    // Windows flushes a file (`FlushFileBuffers`) only through a handle with write access.
    let file = fs::OpenOptions::new().read(true).write(cfg!(windows)).open(path)?;
    sync(&file, path)?;
    Ok(())
}

/// Replaces a file atomically without falling back to truncating it in place.
/// Preserves existing permissions and writes through symlinks; if a sibling
/// temporary file cannot be created, leaves the existing file untouched.
pub fn write_atomic_strict(path: &Path, bytes: &[u8]) -> IdeResult<f64> {
    let _guard = lock_target(path);
    write_atomic_locked(path, bytes, false, false, true)
}

/// Atomically creates/replaces a private file, owner-only from creation.
/// The parent must be a private directory (including an inheritable owner ACL
/// on Windows). Existing Unix permissions are restricted to the owner.
pub fn write_atomic_private(path: &Path, bytes: &[u8]) -> IdeResult<f64> {
    let _guard = lock_target(path);
    write_atomic_locked(path, bytes, false, true, true)
}

/// Where the link `path` leads, also when no file is there yet.
fn link_target(path: &Path) -> std::io::Result<PathBuf> {
    match fs::canonicalize(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let target = path.parent().unwrap_or(Path::new("")).join(fs::read_link(path)?);
            // A loop of links ends here: it is an error of another kind.
            if target.is_symlink() { link_target(&target) } else { Ok(target) }
        }
        other => other,
    }
}

/// What the functions above share, for a caller that holds [`lock_target`] already.
/// `allow_in_place`: in a folder that allows no new file, write the existing one in place.
pub fn write_atomic_locked(
    path: &Path,
    bytes: &[u8],
    allow_in_place: bool,
    private: bool,
    sync_data: bool,
) -> IdeResult<f64> {
    #[cfg(not(unix))]
    let _ = private;
    let target = match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => link_target(path)?,
        _ => path.to_path_buf(),
    };
    let existing = fs::metadata(&target).ok();
    if existing.as_ref().is_some_and(|m| m.is_dir()) {
        return Err(IdeError::invalid(format!("{} is a directory", target.display())));
    }
    let tmp = temp_path_for(&target);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if existing.is_some() || !allow_in_place {
        use std::os::unix::fs::OpenOptionsExt;
        // Replacement bytes must not become readable before the final
        // permissions are restored, even when the directory has a loose umask.
        options.mode(0o600);
    }
    let file = options.open(&tmp);
    let mut file = match file {
        Ok(f) => f,
        Err(e) if allow_in_place && e.kind() == std::io::ErrorKind::PermissionDenied && existing.is_some() => {
            tracing::debug!("cannot create temp file next to {}: {e}; writing in place", target.display());
            fs::write(&target, bytes)?;
            return Ok(mtime_ms(&fs::metadata(&target)?));
        }
        Err(e) => return Err(e.into()),
    };
    let result = (|| -> std::io::Result<()> {
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(bytes)?;
        if sync_data {
            sync(&file, &target)?;
        }
        if let Some(meta) = &existing {
            #[allow(unused_mut)]
            let mut permissions = meta.permissions();
            #[cfg(unix)]
            if private {
                use std::os::unix::fs::PermissionsExt;
                permissions.set_mode(0o600);
            }
            fs::set_permissions(&tmp, permissions)?;
        }
        drop(file);
        rename_over(&tmp, &target)
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(mtime_ms(&fs::metadata(&target)?))
}

/// `file.sync_all()`, except that virtio-fs (macOS VMs) and similar filesystems have no
/// fsync/F_FULLFSYNC (ENOTTY, EINVAL): the write itself already went through, so it is the best
/// durability the filesystem offers. Degrade like SQLite instead of failing the write.
pub fn sync(file: &fs::File, path: &Path) -> std::io::Result<()> {
    match file.sync_all() {
        Err(e) if sync_error_is_tolerable(&e) => {
            tracing::debug!("fsync unsupported for {}: {e}; continuing", path.display());
            Ok(())
        }
        result => result,
    }
}

/// Milliseconds since the Unix epoch of a file's modification time (0 when unknown).
pub fn mtime_ms(meta: &fs::Metadata) -> f64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as f64 / 1_000_000.0)
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_write_replaces_complete_contents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notebook.ipynb");
        fs::write(&path, b"original, longer contents").unwrap();

        write_atomic_strict(&path, b"{\"cells\":[]}").unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"{\"cells\":[]}");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_missing_file_is_written_through() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("to")).unwrap();
        let [first, second, target] = ["first", "to/second", "to/target"].map(|n| dir.path().join(n));
        symlink("to/second", &first).unwrap();
        symlink("target", &second).unwrap();
        write_atomic(&first, b"new").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert!(first.is_symlink() && second.is_symlink());
        let looped = dir.path().join("loop");
        symlink("loop", &looped).unwrap();
        assert!(write_atomic(&looped, b"x").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn strict_write_preserves_symlink_and_target_permissions() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.ipynb");
        let link = dir.path().join("link.ipynb");
        fs::write(&target, b"old").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
        symlink(&target, &link).unwrap();

        write_atomic_strict(&link, b"new notebook").unwrap();

        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read(&target).unwrap(), b"new notebook");
        assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o640);
    }

    #[cfg(unix)]
    #[test]
    fn strict_write_does_not_truncate_when_sibling_creation_is_denied() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notebook.ipynb");
        fs::write(&path, b"original notebook").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
        // Privileged test runners can bypass directory permissions.
        let probe = dir.path().join("probe");
        if fs::File::create(&probe).is_ok() {
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
            fs::remove_file(probe).unwrap();
            crate::needs::skipped("not-root", "root ignores file permissions");
            return;
        }

        let result = write_atomic_strict(&path, b"replacement");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(result.unwrap_err().kind, crate::error::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&path).unwrap(), b"original notebook");
    }

    #[test]
    fn sync_errors_without_fsync_support_are_tolerable() {
        // Some network filesystems report EINVAL for fsync.
        assert!(sync_error_is_tolerable(&std::io::Error::new(std::io::ErrorKind::InvalidInput, "EINVAL")));
        #[cfg(unix)]
        {
            // virtio-fs on macOS VMs answers fsync with "Inappropriate ioctl for device".
            assert!(sync_error_is_tolerable(&std::io::Error::from_raw_os_error(25)));
            assert!(sync_error_is_tolerable(&std::io::Error::from_raw_os_error(22)));
        }
        // Real write failures still fail the atomic write.
        assert!(!sync_error_is_tolerable(&std::io::Error::from_raw_os_error(28)));
        assert!(!sync_error_is_tolerable(&std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied")));
    }
}
