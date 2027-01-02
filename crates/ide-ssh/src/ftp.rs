//! Remote files over FTP, or FTPS with `AUTH TLS`. Remote paths are POSIX strings.

use crate::session::credential;
use crate::sftp::{RemoteEntry, join, parent, staged_upload_name};
use ide_core::remote_settings::FtpConnection;
use ide_core::{CancellationToken, IdeError, IdeResult, error::ErrorKind};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use suppaftp::list::{File, ListParser, PosixPexQuery};
use suppaftp::tokio::{AsyncRustlsConnector, AsyncRustlsFtpStream};
use suppaftp::types::FileType;
use suppaftp::{FtpError, Mode, Status};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt, AsyncWriteExt};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

const DEFAULT_PORT: u16 = 21;

/// Key of an FTP deployment server's password among the saved passwords. It names where the password goes, and
/// whether encrypted: a project can define a server with the id of another one.
pub fn secret_key(server: &str, c: &FtpConnection, secure: bool) -> String {
    let scheme = if secure { "ftps" } else { "ftp" };
    let (user, host, port) = (c.user.trim(), c.host.trim(), c.port.unwrap_or(DEFAULT_PORT));
    format!("{scheme}:{server}:{user}@{host}:{port}")
}

/// The server's reply text (it starts with the reply code), or the error.
fn describe(e: &FtpError) -> String {
    match e {
        FtpError::UnexpectedResponse(r) => r.as_string().unwrap_or_else(|_| r.to_string()),
        FtpError::SecureError(s) => s.trim_start_matches("Secure error: ").to_owned(),
        e => e.to_string(),
    }
}

fn err(path: &str, e: FtpError) -> IdeError {
    let kind = match &e {
        FtpError::UnexpectedResponse(r) if r.status == Status::FileUnavailable => ErrorKind::NotFound,
        FtpError::UnexpectedResponse(r) if r.status == Status::NotLoggedIn => ErrorKind::PermissionDenied,
        _ => ErrorKind::Io,
    };
    IdeError::new(kind, format!("{path}: {}", describe(&e)))
}

fn tls() -> IdeResult<AsyncRustlsConnector> {
    use rustls_platform_verifier::BuilderVerifierExt;
    let fail = |e: String| IdeError::internal(format!("FTPS: {e}"));
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| fail(e.to_string()))?
        .with_platform_verifier()
        .map_err(|e| fail(e.to_string()))?
        .with_no_client_auth();
    Ok(tokio_rustls::TlsConnector::from(Arc::new(config)).into())
}

fn permissions(f: &File) -> String {
    [PosixPexQuery::Owner, PosixPexQuery::Group, PosixPexQuery::Others]
        .into_iter()
        .flat_map(|q| {
            [
                if f.can_read(q) { 'r' } else { '-' },
                if f.can_write(q) { 'w' } else { '-' },
                if f.can_execute(q) { 'x' } else { '-' },
            ]
        })
        .collect()
}

fn seconds(t: SystemTime) -> Option<u32> {
    t.duration_since(UNIX_EPOCH).ok()?.as_secs().try_into().ok()
}

/// `YYYYMMDDHHMMSS` (UTC) for `MFMT`.
fn mfmt_time(seconds: u32) -> String {
    let days = i64::from(seconds / 86_400);
    let rem = seconds % 86_400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}{month:02}{day:02}{:02}{:02}{:02}", rem / 3600, rem / 60 % 60, rem % 60)
}

/// A folder known only to exist: no size, time or permissions.
fn folder(name: &str, path: &str) -> RemoteEntry {
    RemoteEntry {
        name: name.to_owned(),
        path: path.to_owned(),
        is_dir: true,
        is_symlink: false,
        size: 0,
        mtime: None,
        permissions: String::new(),
    }
}

/// What a server tells about one file, as far as an upload has to keep it.
struct Facts {
    is_link: bool,
    mode: Option<u32>,
}

/// The entry of a file in a `LIST` or `STAT` reply; `None` for a folder, whose files are listed.
fn listed_facts(reply: &str) -> Option<Facts> {
    let mut entries = reply.lines().filter_map(|line| {
        let bits = line.split_whitespace().next()?;
        Some(Facts { is_link: bits.starts_with('l'), mode: Some(mode_of(bits)?) })
    });
    entries.next().filter(|_| entries.next().is_none())
}

/// The mode `-rwsr-x--T` stands for; an ACL mark may follow it.
fn mode_of(bits: &str) -> Option<u32> {
    let bits = bits.as_bytes();
    if !matches!(bits.len(), 10 | 11) || !matches!(bits[0], b'-' | b'l') {
        return None;
    }
    bits[1..10].iter().enumerate().try_fold(0, |mode, (i, bit)| {
        let (here, special) = (0o400 >> i, 0o4000 >> (i / 3));
        Some(match (i % 3, bit) {
            (_, b'-') => mode,
            (0, b'r') | (1, b'w') | (2, b'x') => mode | here,
            (2, b's' | b't') => mode | here | special,
            (2, b'S' | b'T') => mode | special,
            _ => return None,
        })
    })
}

/// The entry in an `MLST` reply: `type=file;unix.mode=0644; /a.txt`.
fn mlst_facts(reply: &str) -> Facts {
    let facts = reply.trim_start().split(' ').next().unwrap_or_default().to_ascii_lowercase();
    let mode = facts.split(';').find_map(|fact| u32::from_str_radix(fact.strip_prefix("unix.mode=")?, 8).ok());
    Facts { is_link: facts.contains("slink") || facts.contains("symlink"), mode: mode.map(|mode| mode & 0o7777) }
}

/// Why an upload is not staged.
struct InPlace {
    text: String,
    /// It will be the same for every file of the folder.
    for_folder: bool,
}

/// Whether the server answered, and said no; otherwise the connection is broken.
fn refused(e: &FtpError) -> bool {
    matches!(e, FtpError::UnexpectedResponse(_))
}

/// One logged-in FTP control connection; operations take turns on it.
pub struct FtpFs {
    ftp: tokio::sync::Mutex<AsyncRustlsFtpStream>,
    home: String,
    /// `MLSD` listings (exact UTC times); otherwise `LIST`, with `MDTM` for times when supported.
    mlsd: bool,
    mdtm: bool,
    /// Folders where an upload cannot be staged, because the server refuses new names or renames there.
    in_place: std::sync::Mutex<HashSet<String>>,
}

impl FtpFs {
    /// Connects and logs in; an empty user logs in anonymously.
    pub async fn connect(c: &FtpConnection, secure: bool, password: Option<String>) -> IdeResult<Self> {
        let host = c.host.trim();
        if host.is_empty() {
            return Err(IdeError::invalid("the deployment server has no FTP host"));
        }
        let port = c.port.unwrap_or(DEFAULT_PORT);
        let user = c.user.trim();
        let label = if user.is_empty() { format!("{host}:{port}") } else { format!("{user}@{host}:{port}") };
        let (user, password) = if user.is_empty() {
            ("anonymous", "anonymous@".to_owned())
        } else {
            let password = password.ok_or_else(|| credential(format!("FTP password required for {label}"), false))?;
            (user, password)
        };
        let connect = async {
            let mut ftp = AsyncRustlsFtpStream::connect((host, port)).await.map_err(|e| err(&label, e))?;
            if secure {
                ftp = ftp.into_secure(tls()?, host).await.map_err(|e| err(&label, e))?;
            }
            IdeResult::Ok(ftp)
        };
        let mut ftp = tokio::time::timeout(CONNECT_TIMEOUT, connect)
            .await
            .map_err(|_| IdeError::new(ErrorKind::Io, format!("{label}: connection timed out")))??;
        if let Err(e) = ftp.login(user, password.as_str()).await {
            return Err(match e {
                FtpError::UnexpectedResponse(r) if r.status == Status::NotLoggedIn => {
                    let reply = describe(&FtpError::UnexpectedResponse(r));
                    credential(format!("FTP authentication failed for {label}: {reply}"), true)
                }
                e => err(&label, e),
            });
        }
        ftp.transfer_type(FileType::Binary).await.map_err(|e| err(&label, e))?;
        if c.passive {
            ftp.set_mode(Mode::Passive);
            // Servers behind NAT often announce a private address; the data
            // connection goes to the host of the control connection instead.
            ftp.set_passive_nat_workaround(true);
        } else {
            ftp = ftp.active_mode(CONNECT_TIMEOUT);
        }
        let home = ftp.pwd().await.map_err(|e| err(&label, e))?;
        let features = ftp.feat().await.unwrap_or_default();
        let (mlsd, mdtm) = (features.contains_key("MLST"), features.contains_key("MDTM"));
        Ok(Self { ftp: tokio::sync::Mutex::new(ftp), home, mlsd, mdtm, in_place: Default::default() })
    }

    pub fn home(&self) -> String {
        self.home.clone()
    }

    /// Absolute form of `path`; `~` and `~/…` are relative to the login directory.
    pub fn resolve(&self, path: &str) -> String {
        let path = path.trim();
        if path.is_empty() || path == "~" {
            return self.home.clone();
        }
        if let Some(rest) = path.strip_prefix("~/") {
            return join(&self.home, rest);
        }
        if path.starts_with('/') { path.to_owned() } else { join(&self.home, path) }
    }

    async fn is_dir(&self, path: &str) -> bool {
        self.ftp.lock().await.cwd(path).await.is_ok()
    }

    /// The entry of `path` as its parent lists it (FTP has no portable stat).
    pub async fn stat(&self, path: &str) -> IdeResult<Option<RemoteEntry>> {
        let path = path.trim_end_matches('/');
        let Some(dir) = parent(path) else {
            return Ok(self.is_dir("/").await.then(|| folder("/", "/")));
        };
        let name = &path[dir.len()..].trim_start_matches('/');
        // The login folder's parent is often off limits, and a refused listing can leave the
        // server unable to open the next data connection (bunny.net over FTPS).
        if path == self.home.trim_end_matches('/') {
            return Ok(self.is_dir(path).await.then(|| folder(name, path)));
        }
        match self.list(dir).await {
            Ok(entries) => Ok(entries.into_iter().find(|e| e.name == *name)),
            // Servers that lock the user into a folder may refuse to list its parent.
            Err(_) if self.is_dir(path).await => Ok(Some(folder(name, path))),
            Err(e) if e.kind == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Entries of `dir`, folders first, then by name; symlinks to folders count as folders.
    pub async fn list(&self, dir: &str) -> IdeResult<Vec<RemoteEntry>> {
        // Some servers (bunny.net Storage) list a folder only when its path ends with `/`.
        let target = if dir.ends_with('/') { dir.to_owned() } else { format!("{dir}/") };
        let lines = {
            let mut ftp = self.ftp.lock().await;
            if self.mlsd { ftp.mlsd(Some(&target)).await } else { ftp.list(Some(&target)).await }
                .map_err(|e| err(dir, e))?
        };
        let mut out = Vec::new();
        for line in lines {
            // Permissions only when the listing has them (MLSD's optional `unix.mode`, a POSIX `LIST` line).
            let parsed = if self.mlsd {
                ListParser::parse_mlsd(&line).map(|f| (f, line.to_ascii_lowercase().contains("unix.mode=")))
            } else {
                ListParser::parse_posix(&line)
                    .map(|f| (f, true))
                    .or_else(|_| ListParser::parse_dos(&line).map(|f| (f, false)))
            };
            let Ok((f, has_mode)) = parsed else { continue };
            let name = f.name().to_owned();
            // A name with `/` (from a hostile server) would point elsewhere once joined.
            if name.is_empty() || name == "." || name == ".." || name.contains('/') {
                continue;
            }
            let path = join(dir, &name);
            let is_dir = f.is_directory() || (f.is_symlink() && self.is_dir(&path).await);
            // `LIST` times are to the minute at best, in the server's time zone.
            let mtime = if self.mlsd {
                seconds(f.modified())
            } else if self.mdtm && !is_dir {
                let exact = self.ftp.lock().await.mdtm(&path).await;
                exact.ok().and_then(|t| t.and_utc().timestamp().try_into().ok())
            } else {
                None
            };
            out.push(RemoteEntry {
                is_dir,
                is_symlink: f.is_symlink(),
                size: f.size() as u64,
                mtime,
                permissions: if has_mode { permissions(&f) } else { String::new() },
                name,
                path,
            });
        }
        out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        Ok(out)
    }

    pub async fn read(&self, path: &str) -> IdeResult<Vec<u8>> {
        let mut ftp = self.ftp.lock().await;
        let mut stream = ftp.retr_as_stream(path).await.map_err(|e| err(path, e))?;
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await?;
        stream.finish().await.map_err(|e| err(path, e))?;
        Ok(buf)
    }

    async fn facts(&self, path: &str) -> Option<Facts> {
        let mut ftp = self.ftp.lock().await;
        // Over the control connection: a refused `LIST` can leave a server unable to open the next data connection.
        let told = match ftp.custom_command(format!("STAT {path}"), &[Status::File, Status::Directory]).await {
            Ok(reply) => Some(reply),
            // ProFTPD's code. Expecting it makes suppaftp leave all lines but the first unread.
            Err(FtpError::UnexpectedResponse(reply)) if reply.status == Status::System => Some(reply),
            Err(_) => None,
        };
        let answered = told.is_some();
        let listed = told.and_then(|reply| listed_facts(&reply.as_string().ok()?));
        if listed.is_some() {
            return listed;
        }
        if self.mlsd {
            return ftp.mlst(Some(path)).await.ok().map(|reply| mlst_facts(&reply));
        }
        // vsftpd lists nothing for a link in the current folder.
        let unlisted = answered && ftp.size(path).await.is_ok();
        unlisted.then_some(Facts { is_link: true, mode: None })
    }

    /// Whether the server says so itself: a folder that nobody may enter looks like a missing file to `is_dir`.
    async fn is_file(&self, path: &str) -> bool {
        let mut ftp = self.ftp.lock().await;
        if ftp.size(path).await.is_ok() {
            return true;
        }
        self.mlsd && ftp.mlst(Some(path)).await.is_ok_and(|reply| reply.to_ascii_lowercase().contains("type=file;"))
    }

    async fn set_mode(&self, path: &str, mode: u32) -> bool {
        let command = format!("SITE CHMOD {mode:o} {path}");
        let ok = &[Status::CommandOk, Status::RequestedFileActionOk];
        self.ftp.lock().await.custom_command(command, ok).await.is_ok()
    }

    async fn rename_raw(&self, from: &str, to: &str) -> Result<(), FtpError> {
        self.ftp.lock().await.rename(from, to).await
    }

    async fn discard(&self, temp: &str) {
        if let Err(e) = self.ftp.lock().await.rm(temp).await {
            tracing::warn!("FTP: cannot remove the unfinished upload {temp}: {}", describe(&e));
        }
    }

    /// Uploads `input` under a temporary name beside `path` and renames it into place once it is complete, so that a
    /// connection that breaks leaves the old file as it was. Where the server does not allow that, writes over `path`.
    async fn replace(&self, path: &str, input: &mut (impl AsyncRead + AsyncSeek + Unpin)) -> IdeResult<()> {
        let folder = parent(path).unwrap_or_default().to_owned();
        if !folder.is_empty() {
            self.mkdir_all(&folder).await?;
        }
        if self.is_dir(path).await {
            return Err(IdeError::invalid(format!("{path} is a folder")));
        }
        if !self.in_place.lock().expect("no panic under the lock").contains(&folder) {
            let beside = || if folder.is_empty() { staged_upload_name() } else { join(&folder, &staged_upload_name()) };
            let Some(reason) = self.stage(path, &beside(), &beside(), input).await? else { return Ok(()) };
            tracing::info!("FTP: writing over {path} in place: {}", reason.text);
            if reason.for_folder {
                self.in_place.lock().expect("no panic under the lock").insert(folder);
            }
            input.seek(std::io::SeekFrom::Start(0)).await?;
        }
        self.store(path, input, None).await
    }

    /// `None` once `input` is in place; otherwise nothing has changed, and the reason says what the server refused.
    async fn stage(
        &self,
        path: &str,
        temp: &str,
        backup: &str,
        input: &mut (impl AsyncRead + Unpin),
    ) -> IdeResult<Option<InPlace>> {
        let old = self.facts(path).await;
        if old.as_ref().is_some_and(|old| old.is_link) {
            return Ok(Some(InPlace { text: "it is a link".into(), for_folder: false }));
        }
        let opened = self.ftp.lock().await.put_with_stream(temp).await;
        let mut stream = match opened {
            Ok(stream) => stream,
            Err(e) if refused(&e) => {
                return Ok(Some(InPlace {
                    text: format!("no new file beside it ({})", describe(&e)),
                    for_folder: true,
                }));
            }
            Err(e) => return Err(err(path, e)),
        };
        let sent = match tokio::io::copy(input, &mut stream).await {
            Ok(_) => stream.finish().await.map_err(|e| err(path, e)),
            Err(e) => {
                drop(stream);
                Err(e.into())
            }
        };
        if let Err(e) = sent {
            self.discard(temp).await;
            return Err(e);
        }
        if let Some(mode) = old.and_then(|old| old.mode)
            && !self.set_mode(temp, mode).await
            && self.facts(temp).await.and_then(|new| new.mode) != Some(mode)
        {
            self.discard(temp).await;
            return Ok(Some(InPlace { text: format!("a new file cannot get its mode {mode:o}"), for_folder: false }));
        }
        let Err(e) = self.rename_raw(temp, path).await else { return Ok(None) };
        if !refused(&e) {
            return Err(err(path, e));
        }
        // The server renames onto no name that is taken: the old file makes room, and comes back if that is in vain.
        if self.is_file(path).await && self.rename_raw(path, backup).await.is_ok() {
            if self.rename_raw(temp, path).await.is_ok() {
                self.discard(backup).await;
                return Ok(None);
            }
            if let Err(e) = self.rename_raw(backup, path).await {
                return Err(IdeError::new(
                    ErrorKind::Io,
                    format!("{}; the old file is kept as {backup}, the new one as {temp}", err(path, e).message),
                ));
            }
        }
        self.discard(temp).await;
        Ok(Some(InPlace { text: format!("no rename ({})", describe(&e)), for_folder: true }))
    }

    async fn store(
        &self,
        path: &str,
        input: &mut (impl AsyncRead + Unpin),
        cancel: Option<&CancellationToken>,
    ) -> IdeResult<()> {
        if let Some(dir) = parent(path) {
            self.mkdir_all(dir).await?;
        }
        let mut ftp = self.ftp.lock().await;
        let mut stream = ftp.put_with_stream(path).await.map_err(|e| err(path, e))?;
        match cancel {
            Some(cancel) => crate::filesystem::copy_stream(input, &mut stream, cancel).await?,
            None => {
                tokio::io::copy(input, &mut stream).await?;
            }
        }
        stream.finish().await.map_err(|e| err(path, e))
    }

    async fn set_mtime(&self, path: &str, seconds: u32) {
        let command = format!("MFMT {} {path}", mfmt_time(seconds));
        if let Err(e) = self.ftp.lock().await.custom_command(command, &[Status::File]).await {
            tracing::debug!("FTP: cannot set the time of {path}: {e}");
        }
    }

    /// Writes `data`, creating missing parent folders.
    pub async fn write(&self, path: &str, data: &[u8], mtime: Option<u32>) -> IdeResult<()> {
        self.replace(path, &mut std::io::Cursor::new(data)).await?;
        if let Some(t) = mtime {
            self.set_mtime(path, t).await;
        }
        Ok(())
    }

    pub async fn upload(&self, local: &Path, remote: &str, preserve_time: bool) -> IdeResult<()> {
        let mut input = tokio::fs::File::open(local).await?;
        self.replace(remote, &mut input).await?;
        if let Some(t) = preserve_time.then(|| crate::sftp::mtime_of(local)).flatten() {
            self.set_mtime(remote, t).await;
        }
        Ok(())
    }

    /// Uploads unless `remote` exists (FTP has no exclusive create: checked first).
    pub async fn upload_new(&self, local: &Path, remote: &str, cancel: &CancellationToken) -> IdeResult<()> {
        if self.stat(remote).await?.is_some() {
            return Err(IdeError::new(ErrorKind::AlreadyExists, format!("{remote} already exists")));
        }
        let mut input = tokio::fs::File::open(local).await?;
        let result = self.store(remote, &mut input, Some(cancel)).await;
        if result.is_err() {
            let _ = self.ftp.lock().await.rm(remote).await;
        }
        result
    }

    pub async fn create_dir(&self, path: &str) -> IdeResult<()> {
        self.ftp.lock().await.mkdir(path).await.map_err(|e| err(path, e))
    }

    /// Downloads into a new temporary file beside `local` and replaces `local` (keeping its
    /// permissions) only once the server confirmed the transfer, so a failed one leaves an
    /// existing file as it was.
    pub async fn download(&self, remote: &str, local: &Path) -> IdeResult<()> {
        let dir = match local.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir,
            _ => Path::new("."),
        };
        tokio::fs::create_dir_all(dir).await?;
        // A fresh, unpredictable name created exclusively: never an existing file or link.
        let partial = tempfile::Builder::new().prefix(".download-").tempfile_in(dir)?;
        let mut output = tokio::fs::File::from_std(partial.reopen()?);
        {
            let mut ftp = self.ftp.lock().await;
            let mut stream = ftp.retr_as_stream(remote).await.map_err(|e| err(remote, e))?;
            tokio::io::copy(&mut stream, &mut output).await?;
            output.flush().await?;
            drop(output);
            stream.finish().await.map_err(|e| err(remote, e))?;
        }
        if let Ok(existing) = tokio::fs::metadata(local).await {
            tokio::fs::set_permissions(partial.path(), existing.permissions()).await?;
        }
        partial.persist(local).map_err(|e| e.error)?;
        Ok(())
    }

    /// `mkdir -p`.
    pub async fn mkdir_all(&self, dir: &str) -> IdeResult<()> {
        if dir.is_empty() || dir == "/" || self.is_dir(dir).await {
            return Ok(());
        }
        if let Some(p) = parent(dir) {
            Box::pin(self.mkdir_all(p)).await?;
        }
        // The connection's lock is released before `is_dir` takes it again.
        let made = self.ftp.lock().await.mkdir(dir).await;
        match made {
            Ok(()) => Ok(()),
            Err(e) => {
                if self.is_dir(dir).await {
                    Ok(())
                } else {
                    Err(err(dir, e))
                }
            }
        }
    }

    /// Deletes a file, or a folder with its contents (a symlink itself, never its target).
    pub async fn remove(&self, path: &str) -> IdeResult<()> {
        let entry = self.stat(path).await?.ok_or_else(|| IdeError::not_found(format!("{path} does not exist")))?;
        if entry.is_dir && !entry.is_symlink {
            for e in self.list(path).await? {
                if e.is_dir && !e.is_symlink {
                    Box::pin(self.remove(&e.path)).await?;
                } else {
                    self.ftp.lock().await.rm(&e.path).await.map_err(|x| err(&e.path, x))?;
                }
            }
            self.ftp.lock().await.rmdir(path).await.map_err(|e| err(path, e))
        } else {
            self.ftp.lock().await.rm(path).await.map_err(|e| err(path, e))
        }
    }

    pub async fn rename(&self, from: &str, to: &str) -> IdeResult<()> {
        self.ftp.lock().await.rename(from, to).await.map_err(|e| err(from, e))
    }

    pub async fn close(&self) {
        let _ = self.ftp.lock().await.quit().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_mfmt_times_in_utc() {
        assert_eq!(mfmt_time(0), "19700101000000");
        assert_eq!(mfmt_time(951_782_400), "20000229000000");
        assert_eq!(mfmt_time(1_794_484_245), "20261112115045");
    }

    /// A server that locks the user into `/zone/` but shows its real path (bunny.net Storage):
    /// it refuses `LIST /` and folder paths without a trailing `/`, and answers `LIST /locked/` with `550`.
    async fn locked_in_server() -> (u16, Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncBufReadExt, BufReader};
        use tokio::net::TcpListener;

        let control = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = control.local_addr().unwrap().port();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            let (stream, _) = control.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut lines = BufReader::new(read).lines();
            let mut data: Option<TcpListener> = None;
            write.write_all(b"220 Service Ready.\r\n").await.unwrap();
            while let Ok(Some(line)) = lines.next_line().await {
                log.lock().unwrap().push(line.clone());
                let (cmd, arg) = line.split_once(' ').unwrap_or((line.as_str(), ""));
                let reply: String = match (cmd.to_ascii_uppercase().as_str(), arg) {
                    ("USER", _) => "331 Password required\r\n".into(),
                    ("PASS", _) => "230 User logged in\r\n".into(),
                    ("TYPE", _) => "200 Type set\r\n".into(),
                    ("PWD", _) => "257 \"/zone/\" is current directory.\r\n".into(),
                    ("FEAT", _) => "211-Extensions supported:\r\n UTF8\r\n211 End\r\n".into(),
                    ("CWD", "/zone" | "/zone/" | "/zone/data" | "/shared" | "/locked/home") => "250 OK\r\n".into(),
                    ("CWD", _) => "550 No such folder\r\n".into(),
                    ("PASV", _) => {
                        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                        let p = listener.local_addr().unwrap().port();
                        data = Some(listener);
                        format!("227 Entering Passive Mode (127,0,0,1,{},{})\r\n", p >> 8, p & 0xff)
                    }
                    ("LIST", target) => {
                        let (mut conn, _) = data.take().unwrap().accept().await.unwrap();
                        match target {
                            "/zone/" => {
                                write.write_all(b"150 Opening Ascii mode data transfer for LIST\r\n").await.unwrap();
                                conn.write_all(b"drwxr-xr-x 1 zone zone 0 Jan 01 00:00 data\r\n").await.unwrap();
                                drop(conn);
                                "226 Transfer complete\r\n".into()
                            }
                            "/locked/" => "550 Permission denied\r\n".into(),
                            _ => "450 Requested file action not taken\r\n".into(),
                        }
                    }
                    ("QUIT", _) => {
                        write.write_all(b"221 Bye\r\n").await.unwrap();
                        break;
                    }
                    _ => "502 Command not implemented\r\n".into(),
                };
                write.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        (port, seen)
    }

    #[tokio::test]
    async fn stat_falls_back_to_cwd_when_the_parent_cannot_be_listed() {
        let (port, seen) = locked_in_server().await;
        let connection =
            FtpConnection { host: "127.0.0.1".into(), port: Some(port), user: "zone".into(), passive: true };
        let fs = FtpFs::connect(&connection, false, Some("pw".into())).await.unwrap();

        // The login folder: `CWD` only, its parent is never listed.
        let home = fs.stat("/zone/").await.unwrap().expect("the login folder");
        assert!(home.is_dir);
        assert_eq!((home.name.as_str(), home.path.as_str()), ("zone", "/zone"));
        assert_eq!((home.size, home.mtime, home.permissions.as_str()), (0, None, ""));
        assert!(!seen.lock().unwrap().iter().any(|c| c == "LIST /"));

        // Another folder whose parent is refused.
        let shared = fs.stat("/shared").await.unwrap().expect("a folder found with CWD");
        assert!(shared.is_dir);
        assert_eq!((shared.name.as_str(), shared.path.as_str()), ("shared", "/shared"));

        // The parent listing works: no `CWD` fallback.
        let data = fs.stat("/zone/data").await.unwrap().expect("a listed folder");
        assert!(data.is_dir);
        assert!(!seen.lock().unwrap().iter().any(|c| c == "CWD /zone/data"));

        // Both fail: the listing error, not the `CWD` one.
        let missing = fs.stat("/missing").await.unwrap_err();
        assert_eq!(missing.message, "/: 450 Requested file action not taken");

        // A parent answered with `550`: the fallback runs, and without it the path doesn't exist.
        assert!(fs.stat("/locked/home").await.unwrap().is_some_and(|e| e.is_dir));
        assert!(fs.stat("/locked/none").await.unwrap().is_none());

        let names: Vec<_> = fs.list("/zone").await.unwrap().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["data"]);
        fs.close().await;
    }

    type Files = Arc<std::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>>>;

    async fn file_server(files: Files) -> FtpFs {
        serve(files, Rules::default()).await.0
    }

    /// What a server does otherwise than most.
    #[derive(Clone, Copy, Default)]
    struct Rules {
        /// Loses the data connection halfway through an upload.
        cuts_uploads: bool,
        /// Refuses to rename onto a name that is taken.
        keeps_taken_names: bool,
        refuses_renames: bool,
        /// Takes uploads to files that exist, and no others.
        refuses_new_files: bool,
        refuses_chmod: bool,
        /// Does not know `STAT`.
        refuses_stat: bool,
        /// Lists nothing for a link, and has no `MLST`.
        hides_links: bool,
        /// Lets nobody into the folder `/site/a.txt`.
        locks_folder: bool,
    }

    /// Modes of the files that have another than `644`; `None` for a link.
    type Modes = Arc<std::sync::Mutex<std::collections::BTreeMap<String, Option<u32>>>>;
    type Commands = Arc<std::sync::Mutex<Vec<String>>>;

    /// Serves `files` (folders end with `/`) to one client. It loses the data connection halfway through `/cut.bin`.
    async fn serve(files: Files, rules: Rules) -> (FtpFs, Modes, Commands) {
        use tokio::io::{AsyncBufReadExt, BufReader};
        use tokio::net::TcpListener;

        let control = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = control.local_addr().unwrap().port();
        let (modes, commands) = (Modes::default(), Commands::default());
        let (changed, seen) = (modes.clone(), commands.clone());
        tokio::spawn(async move {
            let (modes, commands) = (changed, seen);
            let mut renamed = String::new();
            let (stream, _) = control.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut lines = BufReader::new(read).lines();
            let mut data: Option<TcpListener> = None;
            write.write_all(b"220 Ready\r\n").await.unwrap();
            while let Ok(Some(line)) = lines.next_line().await {
                let (cmd, arg) = line.split_once(' ').unwrap_or((line.as_str(), ""));
                commands.lock().unwrap().push(line.clone());
                let exists = files.lock().unwrap().contains_key(arg);
                let is_folder = files.lock().unwrap().contains_key(&format!("{arg}/"));
                if cmd == "STOR" && (is_folder || rules.refuses_new_files && !exists) {
                    write.write_all(b"553 Could not create file\r\n").await.unwrap();
                    continue;
                }
                if matches!(cmd, "MLSD" | "RETR" | "STOR") {
                    write.write_all(b"150 Opening data connection\r\n").await.unwrap();
                    let (mut conn, _) = data.take().unwrap().accept().await.unwrap();
                    let known = files.lock().unwrap().clone();
                    let mut reply = "226 Transfer complete\r\n";
                    if cmd == "STOR" {
                        let mut body = Vec::new();
                        if rules.cuts_uploads {
                            body.resize(1000, 0);
                            conn.read_exact(&mut body).await.unwrap();
                            reply = "426 Connection closed; transfer aborted\r\n";
                        } else {
                            let _ = conn.read_to_end(&mut body).await;
                        }
                        files.lock().unwrap().insert(arg.to_owned(), body);
                    } else if cmd == "MLSD" {
                        for (path, body) in &known {
                            let Some(name) = path.strip_prefix(arg).filter(|n| !n.is_empty()) else { continue };
                            let (name, kind) = name.strip_suffix('/').map_or((name, "file"), |name| (name, "dir"));
                            if !name.contains('/') {
                                let entry = format!("type={kind};size={}; {name}\r\n", body.len());
                                conn.write_all(entry.as_bytes()).await.unwrap();
                            }
                        }
                    } else {
                        let body = &known[arg];
                        let cut = arg == "/cut.bin";
                        conn.write_all(if cut { &body[..body.len() / 2] } else { body }).await.unwrap();
                        if cut {
                            reply = "426 Connection closed; transfer aborted\r\n";
                        }
                    }
                    drop(conn);
                    write.write_all(reply.as_bytes()).await.unwrap();
                    continue;
                }
                let folder = format!("{}/", arg.trim_end_matches('/'));
                let reply: String = match cmd {
                    "USER" => "331 Password required\r\n".into(),
                    "PASS" => "230 Logged in\r\n".into(),
                    "TYPE" => "200 Type set\r\n".into(),
                    "PWD" => "257 \"/\" is the current directory\r\n".into(),
                    "FEAT" => {
                        if rules.hides_links {
                            "211-Extensions\r\n SIZE\r\n211 End\r\n".into()
                        } else {
                            "211-Extensions\r\n MLST type*;size*;\r\n211 End\r\n".into()
                        }
                    }
                    "CWD" if rules.locks_folder && arg == "/site/a.txt" => "550 Permission denied\r\n".into(),
                    "CWD" if folder == "/" || files.lock().unwrap().contains_key(&folder) => "250 OK\r\n".into(),
                    "MKD" => {
                        files.lock().unwrap().insert(folder, Vec::new());
                        format!("257 \"{arg}\" created\r\n")
                    }
                    "DELE" if files.lock().unwrap().remove(arg).is_some() => {
                        modes.lock().unwrap().remove(arg);
                        "250 Deleted\r\n".into()
                    }
                    "RNFR" if (exists || is_folder) && !rules.refuses_renames => {
                        renamed = arg.to_owned();
                        "350 Ready for RNTO\r\n".into()
                    }
                    "RNTO" if !(is_folder || exists && rules.keeps_taken_names) => {
                        let inside = format!("{renamed}/");
                        let moved = |name: &String| *name == renamed || name.starts_with(&inside);
                        let mut files = files.lock().unwrap();
                        let entries: Vec<_> = files.extract_if(.., |name, _| moved(name)).collect();
                        files.extend(entries.into_iter().map(|(name, body)| (name.replacen(&renamed, arg, 1), body)));
                        let mut modes = modes.lock().unwrap();
                        modes.remove(arg);
                        if let Some(mode) = modes.remove(&renamed) {
                            modes.insert(arg.to_owned(), mode);
                        }
                        "250 Renamed\r\n".into()
                    }
                    "STAT" if exists && !rules.refuses_stat => {
                        let bits = match modes.lock().unwrap().get(arg) {
                            Some(None) => "lrwxrwxrwx",
                            Some(Some(0o600)) => "-rw-------",
                            _ => "-rw-r--r--",
                        };
                        // vsftpd answers 213, ProFTPD 211.
                        let code = if bits == "-rw-------" { 211 } else { 213 };
                        let entry = format!("{bits}   1 me  me  3 Jan 01 00:00 {arg}\r\n");
                        let hidden = rules.hides_links && bits.starts_with('l');
                        format!("{code}-Status:\r\n{}{code} End\r\n", if hidden { "" } else { &entry })
                    }
                    "STAT" if is_folder => {
                        let known = files.lock().unwrap().clone();
                        let inside = known.keys().filter_map(|name| name.strip_prefix(&folder));
                        let entry = |name: &str| format!("-rwxr-xr-x   1 me  me  3 Jan 01 00:00 {name}\r\n");
                        let entries: String = inside.filter(|name| !name.is_empty()).map(entry).collect();
                        format!("213-Status:\r\n{entries}213 End\r\n")
                    }
                    "SIZE" if exists && !is_folder => "213 3\r\n".into(),
                    "SITE" if arg.starts_with("CHMOD ") && !rules.refuses_chmod => {
                        let (mode, path) = arg["CHMOD ".len()..].split_once(' ').unwrap();
                        modes.lock().unwrap().insert(path.to_owned(), Some(u32::from_str_radix(mode, 8).unwrap()));
                        "200 Mode changed\r\n".into()
                    }
                    "PASV" => {
                        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                        let p = listener.local_addr().unwrap().port();
                        data = Some(listener);
                        format!("227 Entering Passive Mode (127,0,0,1,{},{})\r\n", p >> 8, p & 0xff)
                    }
                    _ => "550 Not available\r\n".into(),
                };
                write.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        let connection = FtpConnection { host: "127.0.0.1".into(), port: Some(port), user: "me".into(), passive: true };
        (FtpFs::connect(&connection, false, Some("pw".into())).await.unwrap(), modes, commands)
    }

    /// Uploads `new` over `/site/a.txt`, which holds `old`, to a server with `rules`.
    async fn replaced(rules: Rules, mode: Option<u32>) -> (IdeResult<()>, Files, Modes, Commands) {
        let files: Files = Arc::default();
        files.lock().unwrap().extend([("/site/".into(), Vec::new()), ("/site/a.txt".into(), b"old".to_vec())]);
        let (fs, modes, commands) = serve(files.clone(), rules).await;
        modes.lock().unwrap().insert("/site/a.txt".into(), mode);
        let result = fs.write("/site/a.txt", &vec![b'n'; 300_000], None).await;
        // Asked over the same connection, so the server is done with the upload.
        fs.create_dir("/done").await.unwrap();
        (result, files, modes, commands)
    }

    fn names(files: &Files) -> Vec<String> {
        files.lock().unwrap().keys().filter(|name| !name.ends_with('/')).cloned().collect()
    }

    #[test]
    fn modes_are_read_from_listings() {
        let mode = |reply: &str| listed_facts(reply).map(|facts| (facts.is_link, facts.mode));
        assert_eq!(mode("213-Status:\r\n-rwsr-x--T 1 a b 3 Jan 1 1970 x y\r\n213 End"), Some((false, Some(0o5750))));
        assert_eq!(mode("lrwxrwxrwx. 1 a b 3 Jan 1 1970 x -> y"), Some((true, Some(0o777))));
        assert_eq!(mode("-rw-r--r-- 1 a b 3 Jan 1 1970 x\n-rw-r--r-- 1 a b 3 Jan 1 1970 y"), None);
        assert_eq!(mode("213 no such file"), None);
        assert_eq!(mlst_facts(" type=file;UNIX.mode=0640; /a unix.mode=1;").mode, Some(0o640));
        assert!(mlst_facts("type=OS.unix=slink:/b; /a").is_link);
    }

    #[tokio::test]
    async fn an_upload_that_breaks_off_leaves_the_old_file() {
        let (result, files, _, _) = replaced(Rules { cuts_uploads: true, ..Rules::default() }, Some(0o644)).await;
        result.unwrap_err();
        assert!(files.lock().unwrap()["/site/a.txt"] == b"old", "the old file is gone");
        assert_eq!(names(&files), ["/site/a.txt"], "the part that came is not left behind");
    }

    #[tokio::test]
    async fn an_upload_takes_the_place_and_the_mode_of_the_old_file() {
        for rules in [
            Rules::default(),
            Rules { keeps_taken_names: true, ..Rules::default() },
            Rules { refuses_renames: true, ..Rules::default() },
            Rules { refuses_new_files: true, ..Rules::default() },
            Rules { refuses_chmod: true, ..Rules::default() },
        ] {
            let (result, files, modes, _) = replaced(rules, Some(0o600)).await;
            result.unwrap();
            assert_eq!(files.lock().unwrap()["/site/a.txt"].len(), 300_000);
            assert_eq!(names(&files), ["/site/a.txt"]);
            assert_eq!(modes.lock().unwrap()["/site/a.txt"], Some(0o600));
        }
        let (result, files, ..) = replaced(Rules { refuses_stat: true, ..Rules::default() }, Some(0o644)).await;
        result.unwrap();
        assert_eq!((names(&files).len(), files.lock().unwrap()["/site/a.txt"].len()), (1, 300_000));
    }

    #[tokio::test]
    async fn an_upload_to_a_link_goes_to_what_it_names() {
        for hides_links in [false, true] {
            let (result, files, modes, commands) = replaced(Rules { hides_links, ..Rules::default() }, None).await;
            result.unwrap();
            assert_eq!(files.lock().unwrap()["/site/a.txt"].len(), 300_000);
            assert_eq!(modes.lock().unwrap()["/site/a.txt"], None, "still a link");
            assert!(!commands.lock().unwrap().iter().any(|c| c.starts_with("RN")));
        }
    }

    #[tokio::test]
    async fn an_upload_never_takes_the_place_of_a_folder() {
        for entries in [&["", "x", "y"][..], &[""], &["", "x"]] {
            for is_link in [false, true] {
                for locks_folder in [false, true] {
                    let files: Files = Arc::default();
                    let inside = entries.iter().map(|name| (format!("/site/a.txt/{name}"), b"kept".to_vec()));
                    files.lock().unwrap().extend([("/site/".to_owned(), Vec::new())].into_iter().chain(inside));
                    if is_link {
                        files.lock().unwrap().insert("/site/a.txt".into(), Vec::new());
                    }
                    let before = files.lock().unwrap().clone();
                    let (fs, modes, _) = serve(files.clone(), Rules { locks_folder, ..Rules::default() }).await;
                    if is_link {
                        modes.lock().unwrap().insert("/site/a.txt".into(), None);
                    }
                    let error = fs.write("/site/a.txt", b"new", None).await.unwrap_err();
                    assert!(*files.lock().unwrap() == before, "{entries:?} {is_link} {locks_folder}: {files:?}");
                    if !locks_folder {
                        assert_eq!(error.message, "/site/a.txt is a folder");
                        assert_eq!(error.kind, ErrorKind::InvalidInput);
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn a_folder_that_refuses_renames_is_asked_once() {
        let files: Files = Arc::default();
        files.lock().unwrap().insert("/a.txt".into(), b"old".to_vec());
        let (fs, _, commands) = serve(files.clone(), Rules { refuses_renames: true, ..Rules::default() }).await;
        for name in ["/a.txt", "/b.txt", "/c.txt"] {
            fs.write(name, b"new", None).await.unwrap();
        }
        assert_eq!(names(&files), ["/a.txt", "/b.txt", "/c.txt"]);
        let uploads = commands.lock().unwrap().iter().filter(|c| c.starts_with("STOR")).count();
        assert_eq!(uploads, 4, "the first one twice, then each once");
    }

    #[tokio::test]
    async fn a_download_replaces_the_local_file_only_when_it_is_complete() {
        let files: Files = Arc::default();
        files.lock().unwrap().extend([("/cut.bin".into(), vec![b'n'; 4000]), ("/whole.bin".into(), vec![b'n'; 4000])]);
        let fs = file_server(files).await;
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("local.bin");
        std::fs::write(&local, "old").unwrap();
        fs.download("/cut.bin", &local).await.unwrap_err();
        assert_eq!(std::fs::read(&local).unwrap(), b"old");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "the part that came is not left behind");
        // The connection is in step with the server again.
        fs.download("/whole.bin", &local).await.unwrap();
        assert_eq!(std::fs::read(&local).unwrap(), vec![b'n'; 4000]);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn a_new_upload_never_replaces_a_file_and_leaves_no_part_when_cancelled() {
        let files: Files = Arc::default();
        files.lock().unwrap().insert("/taken.txt".into(), b"theirs".to_vec());
        let fs = file_server(files.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("local.txt");
        std::fs::write(&local, "mine").unwrap();
        let cancel = CancellationToken::new();
        let taken = fs.upload_new(&local, "/taken.txt", &cancel).await.unwrap_err();
        assert_eq!(taken.kind, ErrorKind::AlreadyExists);

        fs.upload_new(&local, "/a/b/new.txt", &cancel).await.unwrap();
        cancel.cancel();
        let cancelled = fs.upload_new(&local, "/a/cancelled.txt", &cancel).await.unwrap_err();
        assert_eq!(cancelled.kind, ErrorKind::Cancelled);
        // Asked over the same connection, so the server is done with the upload.
        assert!(fs.stat("/a/cancelled.txt").await.unwrap().is_none());
        let left = files.lock().unwrap().clone();
        assert_eq!(left.keys().collect::<Vec<_>>(), ["/a/", "/a/b/", "/a/b/new.txt", "/taken.txt"]);
        assert_eq!((left["/taken.txt"].as_slice(), left["/a/b/new.txt"].as_slice()), (&b"theirs"[..], &b"mine"[..]));
    }
}
