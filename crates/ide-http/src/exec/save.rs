//! Saving bodies to files.

use super::{PreparedRedirect, TempCleanup};
use ide_core::{IdeError, IdeResult, IpcPath};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncWriteExt, BufWriter};

pub(super) fn has_attachment_disposition(headers: &[(String, String)]) -> bool {
    headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("content-disposition")
            && v.split(';').next().is_some_and(|head| head.trim().eq_ignore_ascii_case("attachment"))
    })
}

/// Candidate path for `>>` without overwrite: `n == 0` is `path` itself; `n >= 1` inserts `-n`
/// before the extension (`out.pdf` → `out-1.pdf`).
fn numbered_path(path: &Path, n: u32) -> PathBuf {
    if n == 0 {
        return path.to_path_buf();
    }
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("response");
    let file_name = match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => format!("{stem}-{n}.{ext}"),
        None => format!("{stem}-{n}"),
    };
    path.with_file_name(file_name)
}

/// Streams a `>>` / `>>!` response body directly to disk, avoiding partial/corrupt files on error.
pub(super) struct RedirectWriter {
    writer: BufWriter<tokio::fs::File>,
    temp_path: Option<PathBuf>,
    final_path: PathBuf,
    cleanup: TempCleanup,
}

impl RedirectWriter {
    pub(super) async fn open(redirect: &PreparedRedirect) -> IdeResult<Self> {
        let target = redirect.path.clone();
        let overwrite = redirect.overwrite;
        tokio::task::spawn_blocking(move || {
            if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)?;
            }
            if overwrite {
                let name = format!(".openidea-http-{}.tmp", uuid::Uuid::new_v4().simple());
                let temp = target.with_file_name(name);
                let file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;
                let cleanup = TempCleanup::new(temp.clone());
                Ok(Self {
                    writer: BufWriter::new(tokio::fs::File::from_std(file)),
                    temp_path: Some(temp),
                    final_path: target,
                    cleanup,
                })
            } else {
                for n in 0..10_000u32 {
                    let candidate = numbered_path(&target, n);
                    match std::fs::OpenOptions::new().write(true).create_new(true).open(&candidate) {
                        Ok(file) => {
                            let cleanup = TempCleanup::new(candidate.clone());
                            return Ok(Self {
                                writer: BufWriter::new(tokio::fs::File::from_std(file)),
                                temp_path: None,
                                final_path: candidate,
                                cleanup,
                            });
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                        Err(e) => return Err(IdeError::from(e)),
                    }
                }
                Err(IdeError::new(
                    ide_core::error::ErrorKind::Io,
                    format!("too many existing files matching `{}`", target.display()),
                ))
            }
        })
        .await
        .map_err(|e| IdeError::internal(e.to_string()))?
    }

    pub(super) async fn write_chunk(&mut self, chunk: &[u8]) -> IdeResult<()> {
        self.writer.write_all(chunk).await.map_err(IdeError::from)
    }

    pub(super) async fn finish(mut self) -> IdeResult<PathBuf> {
        self.writer.flush().await.map_err(IdeError::from)?;
        drop(self.writer);
        if let Some(temp) = self.temp_path.take() {
            tokio::fs::rename(&temp, &self.final_path).await.map_err(IdeError::from)?;
        }
        self.cleanup.disarm();
        Ok(self.final_path)
    }
}

/// Writes a response body received in full to its `>>` / `>>!` target.
pub(crate) async fn save_body(redirect: &PreparedRedirect, body: &str) -> IdeResult<IpcPath> {
    let mut writer = RedirectWriter::open(redirect).await?;
    writer.write_chunk(body.as_bytes()).await?;
    writer.finish().await.map(IpcPath::from)
}

/// Streams binary or truncated raw response bytes to a private `<history_dir>/<id>.bin` sidecar
/// so the user can download/save the exact file after the request completes.
pub(super) struct RawHistoryWriter {
    writer: BufWriter<tokio::fs::File>,
    temp_path: PathBuf,
    final_path: PathBuf,
    cleanup: TempCleanup,
}

impl RawHistoryWriter {
    pub(super) async fn open(dir: PathBuf, id: String) -> IdeResult<Self> {
        tokio::task::spawn_blocking(move || {
            crate::history::create_private_dir(&dir)?;
            let final_path = dir.join(format!("{id}.bin"));
            let temp_path = dir.join(format!("{id}.bin.tmp"));
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let file = opts.open(&temp_path)?;
            let cleanup = TempCleanup::new(temp_path.clone());
            Ok(Self { writer: BufWriter::new(tokio::fs::File::from_std(file)), temp_path, final_path, cleanup })
        })
        .await
        .map_err(|e| IdeError::internal(e.to_string()))?
    }

    pub(super) async fn write_chunk(&mut self, chunk: &[u8]) -> IdeResult<()> {
        self.writer.write_all(chunk).await.map_err(IdeError::from)
    }

    pub(super) async fn finish(mut self) -> IdeResult<()> {
        self.writer.flush().await.map_err(IdeError::from)?;
        drop(self.writer);
        tokio::fs::rename(&self.temp_path, &self.final_path).await.map_err(IdeError::from)?;
        self.cleanup.disarm();
        Ok(())
    }
}
