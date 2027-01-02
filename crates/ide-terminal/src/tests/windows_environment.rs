use super::*;
use crate::manager::TerminalManager;
use ide_core::{SharedSink, TerminalId};
use std::collections::BTreeMap;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

fn cmd(script: &str) -> TerminalOptions {
    TerminalOptions {
        cwd: std::env::temp_dir().into(),
        shell: Some(std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into())),
        args: vec!["/d".into(), "/c".into(), script.into()],
        env: BTreeMap::new(),
        cols: 120,
        rows: 30,
        shell_integration: false,
    }
}

/// Spawns `opts` and answers ConPTY's cursor-position query, as a terminal does.
fn spawn(manager: &TerminalManager, opts: TerminalOptions) -> (TerminalInfo, Receiver<String>) {
    let (tx, rx) = mpsc::channel();
    let sink: SharedSink = Arc::new(|_| {});
    let info = manager
        .spawn(
            opts,
            "test".into(),
            sink,
            Box::new(move |s| {
                let _ = tx.send(s);
            }),
            None,
        )
        .unwrap();
    (info, rx)
}

fn read_until(manager: &TerminalManager, id: TerminalId, rx: &Receiver<String>, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut out = String::new();
    while Instant::now() < deadline && !out.contains(needle) {
        if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(50)) {
            if chunk.contains("\x1b[6n") {
                let _ = manager.write(id, "\x1b[1;1R");
            }
            out.push_str(&chunk);
        }
    }
    out
}

/// Removes a `HKCU\Environment` value when the test ends.
struct UserVariable(String);

impl UserVariable {
    fn set(name: &str, value: &str) -> Self {
        let status = std::process::Command::new("reg")
            .args(["add", r"HKCU\Environment", "/v", name, "/t", "REG_SZ", "/d", value, "/f"])
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        Self(name.to_owned())
    }
}

impl Drop for UserVariable {
    fn drop(&mut self) {
        let _ = std::process::Command::new("reg")
            .args(["delete", r"HKCU\Environment", "/v", &self.0, "/f"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

/// A program installed while the IDE runs sets its variables in the registry: a new
/// terminal must see them without restarting the IDE.
#[test]
fn a_new_terminal_sees_variables_set_after_the_ide_started() {
    ide_core::process::record_startup_registry_env();
    let name = format!("OPENIDEA_TERMINAL_ENV_TEST_{}", std::process::id());
    let _var = UserVariable::set(&name, "installed-later");
    let manager = TerminalManager::new();
    let (info, rx) = spawn(&manager, cmd(&format!("echo value=%{name}%")));
    let out = read_until(&manager, info.id, &rx, "value=installed-later");
    assert!(out.contains("value=installed-later"), "{out:?}");
}
