//! One process per data folder on Windows, as `instance.rs` for the other systems: a second launch hands its folders and
//! files to the running process and exits.
//!
//! The first process holds `instance-<key>.lock` for its whole life (the OS drops it however the process ends), listens
//! on a named pipe and writes the pipe's name into `instance-<key>.pipe` beside it: a locked file cannot be read. The
//! name is made anew at every start, and both files are in the user's own data folder, so that nobody else can wait
//! under the name.

use std::hash::{BuildHasher as _, Hasher as _};
use std::io::{Read as _, Write as _};
use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

/// Set to any value to start a separate process even when one runs for the same data folder.
pub const ENV_NEW_INSTANCE: &str = "OPENIDEA_GPUI_NEW_INSTANCE";

const HELLO: &[u8] = b"openidea-gpui open 1\n";
const TAKEN: &[u8] = b"ok\n";
/// How long a second launch waits for a first one that is still starting to listen, or busy with another launch.
const CONNECT_LIMIT: Duration = Duration::from_secs(5);
const ANSWER_LIMIT: Duration = Duration::from_secs(10);
/// The largest hand-off read: the hello line and a few thousand paths.
const REQUEST_LIMIT: u32 = 1 << 20;

pub enum Claim {
    /// This process is the first: arguments of later launches arrive through `Primary::serve`.
    Primary(Primary),
    /// Another process took the arguments; this one should exit.
    Forwarded,
    /// No single-instance service: an error, or the environment asked for a separate process.
    Alone,
}

pub struct Primary {
    lock: std::fs::File,
    pipe: String,
}

/// The lock and the file with the name of the pipe. One pair per executable: a development build does not hand its
/// folders to the installed app that shares the data folder.
fn paths(dir: &Path) -> (PathBuf, PathBuf) {
    let exe = std::env::current_exe().ok().and_then(|e| e.canonicalize().ok()).unwrap_or_default();
    let key = format!("{:08x}", crate::app::recovery::hash(&exe.to_string_lossy()) as u32);
    (dir.join(format!("instance-{key}.lock")), dir.join(format!("instance-{key}.pipe")))
}

/// Takes the lock of `dir` or hands `args` to the process that holds it.
pub fn claim(dir: &Path, args: &[PathBuf]) -> Claim {
    if std::env::var_os(ENV_NEW_INSTANCE).is_some() {
        return Claim::Alone;
    }
    let (lock, name) = paths(dir);
    let made = std::fs::create_dir_all(dir);
    let file = made.and_then(|()| std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&lock));
    let file = match file {
        Ok(file) => file,
        Err(e) => {
            tracing::warn!("single instance: {}: {e}", lock.display());
            return Claim::Alone;
        }
    };
    match file.try_lock() {
        Ok(()) => {
            let random = std::hash::RandomState::new().build_hasher().finish();
            let pipe = format!(r"\\.\pipe\openidea-gpui-{}-{random:016x}", std::process::id());
            if let Err(e) = std::fs::write(&name, &pipe) {
                tracing::warn!("single instance: {}: {e}", name.display());
                return Claim::Alone;
            }
            Claim::Primary(Primary { lock: file, pipe })
        }
        Err(std::fs::TryLockError::WouldBlock) => match forward(&name, args) {
            Ok(()) => Claim::Forwarded,
            Err(e) => {
                tracing::warn!("single instance: the running process did not take the arguments: {e}");
                Claim::Alone
            }
        },
        Err(std::fs::TryLockError::Error(e)) => {
            tracing::warn!("single instance: {}: {e}", lock.display());
            Claim::Alone
        }
    }
}

fn forward(name: &Path, args: &[PathBuf]) -> std::io::Result<()> {
    let end = Instant::now() + CONNECT_LIMIT;
    let mut pipe = loop {
        // Read each time: the first process may hold the lock without having written its name yet.
        let opened = std::fs::read_to_string(name)
            .and_then(|pipe| std::fs::OpenOptions::new().read(true).write(true).open(pipe));
        match opened {
            Ok(pipe) => break pipe,
            Err(_) if Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e),
        }
    };
    allow_focus();
    let request = encode(args);
    pipe.write_all(&(request.len() as u32).to_le_bytes())?;
    pipe.write_all(&request)?;
    let mut answer = [0u8; TAKEN.len()];
    // The server closes the pipe at the latest after `ANSWER_LIMIT`, which ends this read.
    pipe.read_exact(&mut answer)?;
    if answer == TAKEN { Ok(()) } else { Err(std::io::Error::other("no answer")) }
}

/// Lets the running process bring its window to the front: Windows leaves that to the process that has the focus, which
/// is the one the user just started.
fn allow_focus() {
    const ANY_PROCESS: u32 = u32::MAX;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn AllowSetForegroundWindow(process: u32) -> i32;
    }
    // SAFETY: the function takes a number and has no preconditions.
    unsafe { AllowSetForegroundWindow(ANY_PROCESS) };
}

/// The hello line, then each argument followed by a NUL, in UTF-16 as Windows has them.
fn encode(args: &[PathBuf]) -> Vec<u8> {
    let mut out = HELLO.to_vec();
    for arg in args {
        out.extend(arg.as_os_str().encode_wide().chain([0]).flat_map(u16::to_le_bytes));
    }
    out
}

fn decode(bytes: &[u8]) -> Option<Vec<PathBuf>> {
    let units: Vec<u16> =
        bytes.strip_prefix(HELLO)?.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
    let args = units.split(|unit| *unit == 0).filter(|arg| !arg.is_empty());
    Some(args.map(|arg| PathBuf::from(std::ffi::OsString::from_wide(arg))).collect())
}

impl Primary {
    /// Calls `take` on a thread of its own with the arguments of every later launch of this user; the launch exits once
    /// `take` returned `true` (accepted), and opens its own window when it returned `false`.
    pub fn serve(self, take: impl Fn(Vec<PathBuf>) -> bool + Send + 'static) {
        let Primary { lock, pipe } = self;
        std::thread::Builder::new()
            .name("single-instance".into())
            .spawn(move || {
                // The thread owns the lock: it is held as long as the process listens.
                let _lock = lock;
                let served = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .and_then(|runtime| runtime.block_on(listen(&pipe, take)));
                if let Err(e) = served {
                    tracing::warn!("single instance: {pipe}: {e}");
                }
            })
            .ok();
    }
}

async fn listen(pipe: &str, take: impl Fn(Vec<PathBuf>) -> bool) -> std::io::Result<()> {
    // Nobody else may have the name, and other computers cannot connect. The default rights of a pipe let other users
    // of this one read at most, and nothing is written before a request came.
    let mut server = ServerOptions::new().first_pipe_instance(true).reject_remote_clients(true).create(pipe)?;
    loop {
        server.connect().await?;
        let mut client = std::mem::replace(&mut server, ServerOptions::new().reject_remote_clients(true).create(pipe)?);
        let request = tokio::time::timeout(ANSWER_LIMIT, read_request(&mut client)).await;
        if let Ok(Some(args)) = request.map(|bytes| bytes.as_deref().and_then(decode))
            && take(args)
            && client.write_all(TAKEN).await.is_ok()
        {
            // Closing the pipe throws away what the other side has not read.
            client.flush().await.ok();
            let _ = tokio::time::timeout(ANSWER_LIMIT, client.read_u8()).await;
        }
    }
}

/// The request of one launch: its length, then as many bytes.
async fn read_request(client: &mut NamedPipeServer) -> Option<Vec<u8>> {
    let length = client.read_u32_le().await.ok().filter(|length| *length <= REQUEST_LIMIT)?;
    let mut bytes = vec![0; length as usize];
    client.read_exact(&mut bytes).await.ok()?;
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn primary(claim: Claim) -> Primary {
        match claim {
            Claim::Primary(p) => p,
            _ => panic!("not the first process"),
        }
    }

    #[test]
    fn arguments_with_spaces_and_other_alphabets_survive_the_trip() {
        let args = vec![PathBuf::from(r"C:\a b\c"), PathBuf::from(r"\\server\share\Жар-птица.rs")];
        assert_eq!(decode(&encode(&args)), Some(args));
        assert_eq!(decode(&encode(&[])), Some(vec![]));
        assert_eq!(decode(b"something else\n"), None);
    }

    #[test]
    fn a_second_claim_hands_its_arguments_to_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let first = primary(claim(dir.path(), &[]));
        let (tx, rx) = std::sync::mpsc::channel();
        first.serve(move |args| tx.send(args).is_ok());
        for args in [vec![PathBuf::from(r"C:\one"), PathBuf::from(r"C:\two\file.rs")], Vec::new()] {
            assert!(matches!(claim(dir.path(), &args), Claim::Forwarded));
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), args);
        }
    }

    #[test]
    fn a_launch_the_first_process_cannot_take_opens_its_own_window() {
        let dir = tempfile::tempdir().unwrap();
        primary(claim(dir.path(), &[])).serve(|_| false);
        assert!(matches!(claim(dir.path(), &[PathBuf::from(r"C:\p")]), Claim::Alone));
    }

    #[test]
    fn a_request_that_is_not_a_hand_off_does_not_stop_the_next_one() {
        let dir = tempfile::tempdir().unwrap();
        let first = primary(claim(dir.path(), &[]));
        let pipe = first.pipe.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        first.serve(move |args| tx.send(args).is_ok());
        let end = Instant::now() + CONNECT_LIMIT;
        let mut other = loop {
            match std::fs::OpenOptions::new().read(true).write(true).open(&pipe) {
                Ok(other) => break other,
                Err(e) => assert!(Instant::now() < end, "{e}"),
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        other.write_all(b"GET / HTTP/1.1\r\n").unwrap();
        drop(other);
        assert!(matches!(claim(dir.path(), &[PathBuf::from(r"C:\p")]), Claim::Forwarded));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), vec![PathBuf::from(r"C:\p")]);
    }
}
