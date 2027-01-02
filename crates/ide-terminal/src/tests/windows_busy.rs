use super::*;
use crate::manager::TerminalManager;
use crate::shell::find_in_path;
use ide_core::TerminalId;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

fn spawn(manager: &TerminalManager, shell: &str, shell_integration: bool) -> (TerminalInfo, Receiver<String>) {
    let (tx, rx) = mpsc::channel();
    let opts = TerminalOptions {
        cwd: std::env::temp_dir().into(),
        shell: Some(shell.into()),
        args: Vec::new(),
        env: BTreeMap::new(),
        cols: 120,
        rows: 30,
        shell_integration,
    };
    let on_output = Box::new(move |s| {
        let _ = tx.send(s);
    });
    (manager.spawn(opts, "test".into(), Arc::new(|_| {}), on_output, None).unwrap(), rx)
}

/// Output for `wait`, or until `needle` shows, answering ConPTY's start-up queries as
/// a terminal does.
fn pump(manager: &TerminalManager, id: TerminalId, rx: &Receiver<String>, needle: &str, wait: Duration) -> String {
    let until = Instant::now() + wait;
    let mut out = String::new();
    while Instant::now() < until && (needle.is_empty() || !out.contains(needle)) {
        let Ok(chunk) = rx.recv_timeout(Duration::from_millis(20)) else { continue };
        if chunk.contains("\x1b[6n") {
            let _ = manager.write(id, "\x1b[1;1R");
        }
        if chunk.contains("\x1b[c") {
            let _ = manager.write(id, "\x1b[?1;2c");
        }
        out.push_str(&chunk);
    }
    out
}

/// PowerShell's integration marks the prompt and completes the typed line on a key. No command runs:
/// it would stay in the user's own history.
#[test]
fn powershell_integration_marks_the_prompt_and_completes() {
    for shell in ["powershell.exe", "pwsh.exe"] {
        if find_in_path(shell).is_none() {
            ide_core::needs::skipped(shell, &format!("{shell} is not installed"));
            continue;
        }
        let manager = TerminalManager::new();
        let (info, rx) = spawn(&manager, shell, true);
        let ready = "\x1b]133;OpenIDEA;History;powershell;";
        let out = pump(&manager, info.id, &rx, ready, Duration::from_secs(30));
        assert!(out.contains("\x1b]133;B\x07") && out.contains(ready), "{shell}: {out:?}");

        manager.write(info.id, "Get-ChildItem -Rec\x1b[21;8~").unwrap();
        // The typed line, the word's place and the match: "Get-ChildItem -Rec\n14\n4\nParameterName\t-Recurs…".
        let reply = "Completion;R2V0LUNoaWxkSXRlbSAtUmVjCjE0CjQKUGFyYW1ldGVyTmFtZQktUmVjdXJz";
        let out = pump(&manager, info.id, &rx, reply, Duration::from_secs(20));
        assert!(out.contains(reply), "{shell}: {out:?}");
        let _ = manager.kill(info.id);
    }
}

/// Git for Windows' `bin\bash.exe` runs the real bash as its child: an idle Git Bash
/// must not count as running a command (closing its tab asked every time).
#[test]
fn idle_git_bash_is_not_busy() {
    let Some(bash) = ["ProgramFiles", "ProgramW6432"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|dir| PathBuf::from(dir).join("Git").join("bin").join("bash.exe"))
        .find(|p| p.is_file())
    else {
        ide_core::needs::skipped("git-bash", "Git for Windows is not installed");
        return;
    };
    let manager = TerminalManager::new();
    let (info, rx) = spawn(&manager, &bash.to_string_lossy(), true);
    let prompt = "\x1b]133;B\x07";
    let out = pump(&manager, info.id, &rx, prompt, Duration::from_secs(20));
    assert!(out.contains(prompt), "no prompt: {out:?}");
    assert!(!manager.is_busy(info.id).unwrap(), "an idle Git Bash counts as busy");
    assert_eq!(manager.list_key("test").iter().map(|s| s.command_running).collect::<Vec<_>>(), [false]);
    // MSYS programs are no Windows children of bash: the integration's marks tell.
    manager.write(info.id, "sleep 2\r").unwrap();
    pump(&manager, info.id, &rx, "\x1b]133;C\x07", Duration::from_secs(5));
    assert!(manager.is_busy(info.id).unwrap(), "`sleep` in Git Bash is a command");
    pump(&manager, info.id, &rx, prompt, Duration::from_secs(10));
    assert!(!manager.is_busy(info.id).unwrap(), "the command finished");
    // Its directory is reported as a Windows path.
    manager.write(info.id, "cd /c/Windows\r").unwrap();
    let out = pump(&manager, info.id, &rx, "file://", Duration::from_secs(5));
    pump(&manager, info.id, &rx, prompt, Duration::from_secs(5));
    assert_eq!(manager.list_key("test")[0].cwd, "C:/Windows", "{out:?}");
    let _ = manager.kill(info.id);
}

#[test]
fn cmd_is_busy_while_a_program_runs() {
    let comspec = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into());
    let manager = TerminalManager::new();
    let (info, rx) = spawn(&manager, &comspec, false);
    pump(&manager, info.id, &rx, "", Duration::from_millis(500));
    assert!(!manager.is_busy(info.id).unwrap());
    // By its path: `cargo test` adds a folder per native library to PATH, and cmd reads none longer than 8191.
    manager.write(info.id, "%SystemRoot%\\System32\\ping.exe -n 20 127.0.0.1\r").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !manager.is_busy(info.id).unwrap() {
        assert!(Instant::now() < deadline, "cmd never reported the running ping");
        pump(&manager, info.id, &rx, "", Duration::from_millis(50));
    }
    let _ = manager.kill(info.id);
}
