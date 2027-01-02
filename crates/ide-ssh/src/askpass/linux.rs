//! On Linux a hook can inherit the operation id. Require a local peer that
//! the kernel identifies as our helper, running for Git's HTTP transport or Git LFS.
use super::*;
use std::io;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _};

/// How long an answer may take: an account's token may have to be renewed first.
const ANSWER: Duration = Duration::from_secs(90);

fn address(port: u16) -> io::Result<SocketAddr> {
    SocketAddr::from_abstract_name(format!("openidea-git-{port}"))
}

// The command launcher makes the top-level Git process its own process group.
// Git may run intermediate launchers. Do not assume a fixed depth to that root.
fn parent_group(pid: u32) -> Option<(u32, u32)> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let mut fields = std::str::from_utf8(stat.rsplit(|c| *c == b')').next()?).ok()?.split_whitespace();
    Some((fields.nth(1)?.parse().ok()?, fields.next()?.parse().ok()?))
}

fn transport_peer(pid: u32, helper: &Path) -> Option<PathBuf> {
    let exe = |id| std::fs::read_link(format!("/proc/{id}/exe")).ok();
    if exe(pid)?.as_path() != helper {
        return None;
    }
    let (parent, group) = parent_group(pid)?;
    if parent_group(group)? != (std::process::id(), group) {
        return None;
    }
    exe(parent)
}

pub(super) fn start(port: u16, helper: &Path) -> io::Result<tokio::sync::oneshot::Sender<()>> {
    let listener = UnixListener::bind_addr(&address(port)?)?;
    listener.set_nonblocking(true)?;
    let helper = std::fs::canonicalize(helper).unwrap_or_else(|_| PathBuf::from(helper));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let (stop, mut stopped) = tokio::sync::oneshot::channel();
    std::thread::Builder::new().name("git-askpass".into()).spawn(move || {
        runtime.block_on(async {
            let Ok(listener) = tokio::net::UnixListener::from_std(listener) else { return };
            loop {
                let accepted = tokio::select! {
                    _ = &mut stopped => break,
                    next = listener.accept() => next,
                };
                let Ok((socket, _)) = accepted else { break };
                let Some(pid) = socket.peer_cred().ok().and_then(|c| c.pid()) else { continue };
                let transport = transport_peer(pid as u32, &helper);
                tokio::spawn(async move {
                    let _ = tokio::time::timeout(ANSWER, respond(socket, transport)).await;
                });
            }
        })
    })?;
    Ok(stop)
}

async fn respond(mut socket: tokio::net::UnixStream, transport: Option<PathBuf>) -> io::Result<()> {
    let mut line = String::new();
    tokio::io::BufReader::new((&mut socket).take(16 * 1024)).read_line(&mut line).await?;
    let (ticket, prompt): (String, String) = serde_json::from_str(&line)?;
    let trusted = {
        let tickets = SCOPED.lock();
        let Some(entry) = tickets.get(&ticket) else { return Ok(()) };
        // No secret: that a prompt is about another server may be said to anyone.
        if matches!(entry.answer(&prompt), Scoped::OtherServer) {
            Err(Response { answer: None, other_server: true })
        } else if transport.is_some_and(|t| entry.transports.contains(&t)) {
            Ok(())
        } else {
            return Ok(());
        }
    };
    if let Err(other) = trusted {
        return socket.write_all(&serde_json::to_vec(&other)?).await;
    }
    let answer = tokio::task::spawn_blocking(move || scoped(&ticket, &prompt)).await.unwrap_or_default();
    socket.write_all(&serde_json::to_vec(&answer)?).await
}

pub(super) fn ask(port: u16, ticket: &str, prompt: &str) -> io::Result<Response> {
    let mut socket = UnixStream::connect_addr(&address(port)?)?;
    socket.set_read_timeout(Some(ANSWER + Duration::from_secs(1)))?;
    writeln!(socket, "{}", serde_json::to_string(&(ticket, prompt))?)?;
    let mut line = String::new();
    BufReader::new(socket).read_line(&mut line)?;
    Ok(serde_json::from_str::<Response>(&line)?)
}
