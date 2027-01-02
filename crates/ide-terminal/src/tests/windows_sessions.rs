use super::*;
use crate::manager::TerminalManager;
use ide_core::{SharedSink, TerminalId};
use std::collections::BTreeMap;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

fn options(shell: String, args: Vec<String>, shell_integration: bool) -> TerminalOptions {
    TerminalOptions {
        cwd: std::env::temp_dir().into(),
        shell: Some(shell),
        args,
        env: BTreeMap::new(),
        cols: 120,
        rows: 30,
        shell_integration,
    }
}

fn spawn(manager: &TerminalManager, opts: TerminalOptions) -> (TerminalInfo, Receiver<String>) {
    let (tx, rx) = mpsc::channel();
    let sink: SharedSink = Arc::new(|_| {});
    let on_output = Box::new(move |s| {
        let _ = tx.send(s);
    });
    (manager.spawn(opts, "test".into(), sink, on_output, None).unwrap(), rx)
}

/// Output until `needle`, answering ConPTY's start-up queries as a terminal does: it
/// waits up to a second for the cursor position and the device attributes.
fn read_until(
    manager: &TerminalManager,
    id: TerminalId,
    rx: &Receiver<String>,
    needle: &str,
    trace: Option<Instant>,
) -> String {
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut out = String::new();
    while !out.contains(needle) && Instant::now() < deadline {
        let Ok(chunk) = rx.recv_timeout(Duration::from_millis(20)) else { continue };
        if chunk.contains("\x1b[6n") {
            let _ = manager.write(id, "\x1b[1;1R");
        }
        if chunk.contains("\x1b[c") {
            let _ = manager.write(id, "\x1b[?1;2c");
        }
        if let Some(started) = trace {
            println!("{:>5}ms {chunk:?}", started.elapsed().as_millis());
        }
        out.push_str(&chunk);
    }
    out
}

fn powershell() -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    format!(r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe")
}

/// `Clear-Host` / `cls` still clear the scrollback with shell integration on.
#[test]
fn powershell_clear_host_clears_the_scrollback() {
    let manager = TerminalManager::new();
    // No arguments: explicit ones (`-NoProfile`) would turn the integration off.
    let (info, rx) = spawn(&manager, options(powershell(), Vec::new(), true));
    read_until(&manager, info.id, &rx, "PS ", None);
    manager.write(info.id, "cls\r").unwrap();
    let out = read_until(&manager, info.id, &rx, "OpenIDEA;ClearScrollback", None);
    let _ = manager.kill(info.id);
    assert!(out.contains("\x1b]133;OpenIDEA;ClearScrollback\x07"), "{out:?}");
}

/// How long a process's first terminal takes to show its first line (`cmd /c echo`) or,
/// with `OPENIDEA_PTY_SHELL=powershell.exe`, its prompt. Run in a fresh process each time:
/// `cargo test -p ide-terminal --lib -- --ignored --nocapture first_terminal_latency`.
/// `OPENIDEA_PTY_INTEGRATION=1`: with shell integration. `OPENIDEA_PTY_TRACE=1`: each chunk.
#[test]
#[ignore = "measurement: the time to the first terminal's first line"]
fn first_terminal_latency() {
    let (shell, args, needle) = match std::env::var("OPENIDEA_PTY_SHELL") {
        Ok(shell) => (shell, Vec::new(), "PS "),
        Err(_) => (
            std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into()),
            vec!["/d".into(), "/c".into(), "echo ready".into()],
            "ready",
        ),
    };
    let integration = std::env::var_os("OPENIDEA_PTY_INTEGRATION").is_some();
    let manager = TerminalManager::new();
    let started = Instant::now();
    let (info, rx) = spawn(&manager, options(shell, args, integration));
    let spawned = started.elapsed();
    let trace = std::env::var_os("OPENIDEA_PTY_TRACE").is_some().then_some(started);
    let out = read_until(&manager, info.id, &rx, needle, trace);
    println!(
        "integration={integration} spawn={}ms until {needle:?}={}ms",
        spawned.as_millis(),
        started.elapsed().as_millis()
    );
    let _ = manager.kill(info.id);
    assert!(out.contains(needle), "{out:?}");
}
