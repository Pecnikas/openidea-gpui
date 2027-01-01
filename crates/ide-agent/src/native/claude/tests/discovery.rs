use super::Harness;
#[cfg(unix)]
use super::{Seen, TestClient};
use crate::native::claude::cli;
use crate::native::claude::cli::{Cli, Launch, OnStderr};
use crate::native::claude::process::{emit_stdout_diagnostic, keep_output, read_stdout_line, stdout_diagnostic};
#[cfg(unix)]
use crate::native::claude::{Config, Shim, discover};
use ide_core::CancellationToken;
use ide_jsonrpc::RpcError;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::VecDeque;
#[cfg(unix)]
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

// ---------- version probe ----------

/// A shim connection used only for `initialize` (no session processes).
struct VersionOnlyCli;

impl Cli for VersionOnlyCli {
    fn launch(&self, _: &Launch, _: OnStderr) -> std::io::Result<cli::CliIo> {
        panic!("version probe tests must not launch a session")
    }
}

#[cfg(unix)]
fn fake_claude_version_script(dir: &Path, log: Option<&Path>) -> PathBuf {
    let script = dir.join("fake-claude");
    let pid_file = dir.join("version.pid");
    let log_line = log.map(|p| format!("printf 'x\\n' >> '{}'\n", p.display())).unwrap_or_default();
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n{log_line}if [ \"$1\" = \"--version\" ]; then echo $$ > '{}'; exec sleep 60; fi\n",
            pid_file.display()
        ),
    )
    .unwrap();
    ide_core::script::make_executable(&script);
    script
}

#[cfg(unix)]
fn version_probe_pid(dir: &Path) -> u32 {
    std::fs::read_to_string(dir.join("version.pid")).unwrap().trim().parse().unwrap()
}

#[cfg(unix)]
fn assert_version_probe_gone(pid: u32) {
    let gone = (0..50).any(|_| {
        if ide_core::process::process_alive(pid) {
            std::thread::sleep(Duration::from_millis(20));
            false
        } else {
            true
        }
    });
    assert!(gone, "version probe {pid} still running after the timeout");
}

#[cfg(unix)]
async fn initialize_with_program(program: &str, remote: bool) -> (Value, Duration) {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let answers = Arc::new(Mutex::new(VecDeque::new()));
    let cwd = std::fs::canonicalize(std::env::temp_dir()).unwrap();
    let config = Config {
        program: program.into(),
        args: Vec::new(),
        env: Vec::new(),
        config_dir: None,
        pending_dir: tempfile::tempdir().unwrap().keep(),
        cwd: cwd.clone(),
        remote,
    };
    let shim = Shim::new(config, Arc::new(VersionOnlyCli), Arc::new(|_| {}));
    let client = crate::native::serve(shim, Arc::new(TestClient { seen, answers }));
    let start = std::time::Instant::now();
    let init = tokio::time::timeout(
        Duration::from_secs(6),
        client.request("initialize", json!({ "protocolVersion": 1, "clientCapabilities": { "subagents": {} } }), None),
    )
    .await
    .expect("initialize must answer within six seconds")
    .unwrap();
    (init, start.elapsed())
}

/// A `claude --version` that never returns must not hold up `initialize` past the probe timeout.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_hanging_version_probe_does_not_delay_initialize() {
    let dir = tempfile::tempdir().unwrap();
    let script = fake_claude_version_script(dir.path(), None);
    let (init, elapsed) = initialize_with_program(&script.to_string_lossy(), false).await;
    assert!(elapsed < Duration::from_secs(6), "initialize took {:?}", elapsed);
    assert!(init["agentInfo"]["version"].is_null());
    assert_version_probe_gone(version_probe_pid(dir.path()));
}

/// Two local connections with the same probe key must reuse one `--version` run.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn version_probe_is_cached_across_connections() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("calls");
    let script = fake_claude_version_script(dir.path(), Some(&log));
    let program = script.to_string_lossy().into_owned();
    let (_, first) = initialize_with_program(&program, false).await;
    assert!(first < Duration::from_secs(6));
    let (_, second) = initialize_with_program(&program, false).await;
    assert!(second < Duration::from_millis(500), "cached probe took {:?}", second);
    assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);
}

/// A remote launch must not reuse a local cache entry with the same program, cwd and env.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn remote_version_probe_does_not_reuse_the_local_cache() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("calls");
    let script = fake_claude_version_script(dir.path(), Some(&log));
    let program = script.to_string_lossy().into_owned();
    initialize_with_program(&program, false).await;
    initialize_with_program(&program, true).await;
    assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 2);
}

/// Claude Code as root: it refuses `--allow-dangerously-skip-permissions` and exits, and answers
/// the IDE's control requests once started without it.
struct AsRoot {
    launched: Mutex<Vec<Vec<String>>>,
}

impl Cli for AsRoot {
    fn launch(&self, launch: &Launch, on_stderr: OnStderr) -> std::io::Result<cli::CliIo> {
        self.launched.lock().push(launch.args.clone());
        let (shim_in, cli_in) = tokio::io::duplex(1 << 16);
        let (mut cli_out, shim_out) = tokio::io::duplex(1 << 16);
        let kill = CancellationToken::new();
        if launch.args.iter().any(|a| a == cli::ALLOW_BYPASS) {
            on_stderr(
                "--dangerously-skip-permissions cannot be used with root/sudo privileges for security reasons".into(),
            );
            drop(cli_out);
        } else {
            let token = kill.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(cli_in).lines();
                loop {
                    let line = tokio::select! {
                        l = lines.next_line() => l,
                        _ = token.cancelled() => break,
                    };
                    let Ok(Some(line)) = line else { break };
                    let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
                    if msg["type"] != "control_request" {
                        continue;
                    }
                    let response = match msg["request"]["subtype"].as_str() {
                        Some("initialize") => json!({ "commands": [], "models": [] }),
                        _ => json!({}),
                    };
                    let reply = json!({ "type": "control_response",
                        "response": { "subtype": "success", "request_id": msg["request_id"], "response": response } });
                    if cli_out.write_all(format!("{reply}\n").as_bytes()).await.is_err() {
                        break;
                    }
                }
            });
        }
        Ok(cli::CliIo { stdin: Box::pin(shim_in), stdout: Box::pin(shim_out), kill, stop_with_commands: None })
    }
}

/// A CLI whose `initialize` handshake fails with `subtype: "error"`.
struct InitHandshakeFails {
    kills: Mutex<Vec<CancellationToken>>,
}

impl Cli for InitHandshakeFails {
    fn launch(&self, _: &Launch, _: OnStderr) -> std::io::Result<cli::CliIo> {
        let (shim_in, cli_in) = tokio::io::duplex(1 << 16);
        let (mut cli_out, shim_out) = tokio::io::duplex(1 << 16);
        let kill = CancellationToken::new();
        self.kills.lock().push(kill.clone());
        let token = kill.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(cli_in).lines();
            loop {
                let line = tokio::select! {
                    l = lines.next_line() => l,
                    _ = token.cancelled() => break,
                };
                let Ok(Some(line)) = line else { break };
                let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
                if msg["type"] != "control_request" || msg["request"]["subtype"] != "initialize" {
                    continue;
                }
                let reply = json!({ "type": "control_response",
                    "response": { "subtype": "error", "request_id": msg["request_id"], "error": "init failed" } });
                if cli_out.write_all(format!("{reply}\n").as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        Ok(cli::CliIo { stdin: Box::pin(shim_in), stdout: Box::pin(shim_out), kill, stop_with_commands: None })
    }
}

/// Emits a non-UTF-8 stdout line before answering control requests.
struct NonUtf8Stdout {
    kills: Mutex<Vec<CancellationToken>>,
}

impl Cli for NonUtf8Stdout {
    fn launch(&self, _: &Launch, _: OnStderr) -> std::io::Result<cli::CliIo> {
        let (shim_in, cli_in) = tokio::io::duplex(1 << 16);
        let (mut cli_out, shim_out) = tokio::io::duplex(1 << 16);
        let kill = CancellationToken::new();
        self.kills.lock().push(kill.clone());
        let token = kill.clone();
        tokio::spawn(async move {
            if cli_out.write_all(b"\xff\xfe junk\n").await.is_err() {
                return;
            }
            let mut lines = BufReader::new(cli_in).lines();
            loop {
                let line = tokio::select! {
                    l = lines.next_line() => l,
                    _ = token.cancelled() => break,
                };
                let Ok(Some(line)) = line else { break };
                let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
                if msg["type"] != "control_request" {
                    continue;
                }
                let response = match msg["request"]["subtype"].as_str() {
                    Some("initialize") => json!({ "commands": [], "models": [] }),
                    _ => json!({}),
                };
                let reply = json!({ "type": "control_response",
                    "response": { "subtype": "success", "request_id": msg["request_id"], "response": response } });
                if cli_out.write_all(format!("{reply}\n").as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        Ok(cli::CliIo { stdin: Box::pin(shim_in), stdout: Box::pin(shim_out), kill, stop_with_commands: None })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn non_utf8_stdout_does_not_end_session() {
    let cli = Arc::new(NonUtf8Stdout { kills: Mutex::new(Vec::new()) });
    let config = tempfile::tempdir().unwrap();
    let pending = tempfile::tempdir().unwrap();
    let h = Harness::connect(
        cli.clone(),
        config.path().to_path_buf(),
        pending.path().to_path_buf(),
        std::env::temp_dir(),
        Vec::new(),
    )
    .await;
    let result = h.request("session/new", json!({ "cwd": h.cwd, "mcpServers": [] })).await;
    assert!(result.is_ok(), "session should survive non-UTF-8 stdout: {result:?}");
    let session = result.unwrap()["sessionId"].as_str().unwrap().to_owned();
    let later = h
        .request("session/set_config_option", json!({ "sessionId": session, "configId": "mode", "value": "plan" }))
        .await;
    assert!(later.is_ok(), "stdout reader should still deliver control responses: {later:?}");
    let kills = cli.kills.lock().clone();
    assert_eq!(kills.len(), 1);
    assert!(!kills[0].is_cancelled(), "the CLI process should stay running");
}

#[tokio::test]
async fn stdout_reader_parses_json_after_a_non_utf8_line() {
    let mut input = b"\xff\xfe junk\n".to_vec();
    input.extend_from_slice(br#"{"type":"control_response","pad":""#);
    input.extend(std::iter::repeat_n(b'x', ide_jsonrpc::output::MAX_LINE + 64));
    input.extend_from_slice(b"\"}\n");
    let mut reader = BufReader::new(&input[..]);
    let mut buf = Vec::new();
    assert!(read_stdout_line(&mut reader, &mut buf).await);
    assert!(serde_json::from_slice::<Value>(&buf).is_err());
    let text = stdout_diagnostic(&buf).expect("non-empty diagnostic");
    assert!(text.contains("junk"), "{text}");
    assert!(read_stdout_line(&mut reader, &mut buf).await);
    let msg: Value = serde_json::from_slice(&buf).expect("JSON longer than the stderr line cap");
    assert_eq!(msg["type"], "control_response");
    assert_eq!(msg["pad"].as_str().unwrap().len(), ide_jsonrpc::output::MAX_LINE + 64);
    assert!(!read_stdout_line(&mut reader, &mut buf).await);
}

#[test]
fn discover_records_a_stdout_diagnostic_once() {
    let output = Arc::new(Mutex::new(VecDeque::new()));
    let on_stderr: OnStderr = {
        let output = output.clone();
        Arc::new(move |line: String| keep_output(&output, &line))
    };
    emit_stdout_diagnostic(b"\xff\xfe junk\n", &on_stderr);
    let kept = output.lock();
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(kept[0].contains("junk"), "{kept:?}");
}

/// Discovery uses the same stdout reader as a session, and talks to a real process.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn discovery_survives_non_utf8_stdout() {
    let tmp = tempfile::tempdir().unwrap();
    let script = tmp.path().join("fake-claude");
    std::fs::write(
        &script,
        r#"#!/usr/bin/env python3
import json, sys
sys.stdout.buffer.write(b"\xff\xfe junk\n")
sys.stdout.buffer.flush()
for line in sys.stdin:
    request = json.loads(line)
    subtype = request['request']['subtype']
    if subtype == 'initialize':
        response = {'commands': [{'name': 'review', 'description': 'Review', 'argumentHint': ''}],
            'models': [{'value': 'default', 'displayName': 'Default', 'resolvedModel': 'opus'}]}
    else:
        response = {}
    print(json.dumps({'type': 'control_response', 'response': {'subtype': 'success',
        'request_id': request['request_id'], 'response': response}}), flush=True)
"#,
    )
    .unwrap();
    ide_core::script::make_executable(&script);
    let spec = crate::providers::provider::ProviderSpec {
        id: "claude".into(),
        name: "Claude Code".into(),
        driver: crate::providers::provider::Driver::Claude,
        command: script.to_string_lossy().into_owned(),
        args: Vec::new(),
        additional_args_len: 0,
        service: None,
        env: Vec::new(),
        login_hint: String::new(),
        source: crate::AgentSource::Builtin,
        base: None,
        managed_cli: None,
    };
    let found = discover(spec, tmp.path().to_path_buf()).await.unwrap();
    assert_eq!(found.commands.len(), 1, "{:?}", found.commands);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_initialize_cancels_the_process() {
    let cli = Arc::new(InitHandshakeFails { kills: Mutex::new(Vec::new()) });
    let config = tempfile::tempdir().unwrap();
    let pending = tempfile::tempdir().unwrap();
    let h = Harness::connect(
        cli.clone(),
        config.path().to_path_buf(),
        pending.path().to_path_buf(),
        std::env::temp_dir(),
        Vec::new(),
    )
    .await;
    let result = h.request("session/new", json!({ "cwd": h.cwd, "mcpServers": [] })).await;
    assert!(matches!(&result, Err(RpcError::Server { message, .. }) if message == "init failed"), "{result:?}");
    let kills = cli.kills.lock().clone();
    assert_eq!(kills.len(), 1, "one process was started");
    tokio::time::timeout(Duration::from_secs(5), kills[0].cancelled())
        .await
        .expect("the process kill token was cancelled after a failed launch");
}

#[tokio::test(flavor = "multi_thread")]
async fn as_root_starts_without_bypass_mode() {
    let cli = Arc::new(AsRoot { launched: Mutex::new(Vec::new()) });
    let config = tempfile::tempdir().unwrap();
    let pending = tempfile::tempdir().unwrap();
    let h = Harness::connect(
        cli.clone(),
        config.path().to_path_buf(),
        pending.path().to_path_buf(),
        std::env::temp_dir(),
        Vec::new(),
    )
    .await;
    let modes = |reply: &Value| -> Vec<String> {
        let options = reply["configOptions"].as_array().unwrap();
        let mode = options.iter().find(|o| o["id"] == "mode").unwrap();
        mode["options"].as_array().unwrap().iter().map(|o| o["value"].as_str().unwrap().to_owned()).collect()
    };
    let first = h.request("session/new", json!({ "cwd": h.cwd, "mcpServers": [] })).await.unwrap();
    assert_eq!(modes(&first), ["default", "acceptEdits", "plan"]);
    {
        let launched = cli.launched.lock();
        assert_eq!(launched.len(), 2, "refused, then started without the flag");
        assert!(launched[0].iter().any(|a| a == cli::ALLOW_BYPASS));
        assert!(!launched[1].iter().any(|a| a == cli::ALLOW_BYPASS));
    }
    // Later sessions start without it right away.
    let second = h.request("session/new", json!({ "cwd": h.cwd, "mcpServers": [] })).await.unwrap();
    assert_eq!(modes(&second), ["default", "acceptEdits", "plan"]);
    assert_eq!(cli.launched.lock().len(), 3);
    let session = second["sessionId"].as_str().unwrap();
    let refused = h
        .request(
            "session/set_config_option",
            json!({ "sessionId": session, "configId": "mode", "value": "bypassPermissions" }),
        )
        .await;
    assert!(refused.is_err(), "{refused:?}");
}

/// Claude Code answers `initialize` only after loading its plugins, hooks and settings, which
/// can take several seconds; discovery waits for it rather than reporting a timeout.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn discovery_waits_for_a_slow_initialize() {
    let tmp = tempfile::tempdir().unwrap();
    let script = tmp.path().join("fake-claude");
    std::fs::write(
        &script,
        r#"#!/usr/bin/env python3
import json, sys, time
for line in sys.stdin:
    request = json.loads(line)
    subtype = request['request']['subtype']
    if subtype == 'initialize':
        time.sleep(6)
        response = {'commands': [{'name': 'review', 'description': 'Review', 'argumentHint': ''}],
            'models': [{'value': 'default', 'displayName': 'Default', 'resolvedModel': 'opus'}]}
    else:
        response = {}
    print(json.dumps({'type': 'control_response', 'response': {'subtype': 'success',
        'request_id': request['request_id'], 'response': response}}), flush=True)
"#,
    )
    .unwrap();
    ide_core::script::make_executable(&script);
    let spec = crate::providers::provider::ProviderSpec {
        id: "claude".into(),
        name: "Claude Code".into(),
        driver: crate::providers::provider::Driver::Claude,
        command: script.to_string_lossy().into_owned(),
        args: Vec::new(),
        additional_args_len: 0,
        service: None,
        env: Vec::new(),
        login_hint: String::new(),
        source: crate::AgentSource::Builtin,
        base: None,
        managed_cli: None,
    };
    let found = discover(spec, tmp.path().to_path_buf()).await.unwrap();
    assert_eq!(found.commands.len(), 1, "{:?}", found.commands);
    assert!(found.options.to_string().contains("Default (opus)"), "{}", found.options);
}
