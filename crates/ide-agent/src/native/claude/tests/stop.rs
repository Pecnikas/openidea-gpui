use super::{Frame, Harness, Replay, load_fixture, replay_cli};
use crate::acp::openidea::SESSION_STATE_UPDATE;
use crate::native::claude::cli::{Cli, Launch, OnStderr};
use crate::native::claude::process::{OUTPUT_TAIL, exit_message, keep_output};
use crate::native::claude::{cli, history};
use ide_jsonrpc::RpcError;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::oneshot;

/// Claude Code 2.1.332 sends init and result without session_state_changed when
/// a background task wakes it. Stop must interrupt that turn, not the next prompt.
#[tokio::test(flavor = "multi_thread")]
async fn a_background_wake_without_session_state_can_be_stopped() {
    let mut process = load_fixture("simple").remove(0);
    process.retain(|f| !matches!(f, Frame::Cli(m) if m["subtype"] == "session_state_changed"));
    let wake = || {
        [
            Frame::Cli(json!({"type": "system", "subtype": "task_notification", "status": "completed"})),
            Frame::Cli(json!({"type": "system", "subtype": "init"})),
            Frame::Cli(json!({"type": "system", "subtype": "status", "status": "requesting"})),
            Frame::Cli(json!({"type": "system", "subtype": "status", "status": "requesting"})),
        ]
    };
    let result = |reason: &str| {
        Frame::Cli(json!({
            "type": "result", "origin": {"kind": "task-notification"}, "terminal_reason": reason,
        }))
    };
    process.extend(wake());
    process.push(result("completed"));
    process.extend(wake());
    process.extend([
        Frame::Shim(json!({"type": "control_request", "request_id": "stop", "request": {"subtype": "interrupt"}})),
        Frame::Cli(json!({"type": "control_response", "response": {"subtype": "success", "request_id": "stop"}})),
        result("aborted_tools"),
        Frame::Shim(json!({"type": "user", "uuid": "next-prompt"})),
        Frame::Cli(json!({"type": "result", "origin": {"kind": "human"}, "user_message_uuid": "next-prompt"})),
    ]);
    let cli = replay_cli(vec![process]);
    let (dir, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let h = Harness::connect(cli.clone(), dir.path().into(), dir.path().join("p"), cwd.path().into(), Vec::new()).await;
    let s = h.new_session().await;
    let states = || h.updates(&s, SESSION_STATE_UPDATE).into_iter().map(|u| u["state"].clone()).collect::<Vec<_>>();
    h.prompt(&s, "start").await.unwrap();
    h.settle().await;
    assert_eq!(states(), ["running", "idle", "running"]);
    h.client.notify("session/cancel", json!({ "sessionId": s })).unwrap();
    h.settle().await;
    assert_eq!(states(), ["running", "idle", "running", "idle"]);
    assert_eq!(h.prompt(&s, "next").await.unwrap()["stopReason"], "end_turn");
    assert!(cli.errors.lock().is_empty(), "{:?}", cli.errors.lock());
}

/// Claude Code sends its suggestion after the turn; one that comes once the next prompt runs is
/// about the conversation before it.
#[tokio::test(flavor = "multi_thread")]
async fn suggests_the_next_prompt_between_turns() {
    let suggestion = |text: &str| Frame::Cli(json!({ "type": "prompt_suggestion", "suggestion": text }));
    let mut process = load_fixture("simple").remove(0);
    process.extend([
        suggestion("add unit tests for it"),
        Frame::Shim(json!({"type": "user", "uuid": "next-prompt"})),
        suggestion("too late"),
        Frame::Cli(json!({"type": "result", "origin": {"kind": "human"}, "user_message_uuid": "next-prompt"})),
    ]);
    let cli = replay_cli(vec![process]);
    let (dir, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let h = Harness::connect(cli.clone(), dir.path().into(), dir.path().join("p"), cwd.path().into(), Vec::new()).await;
    let s = h.new_session().await;
    h.prompt(&s, "start").await.unwrap();
    h.settle().await;
    h.prompt(&s, "next").await.unwrap();
    h.settle().await;
    let suggested = h.updates(&s, "prompt_suggestions_update");
    assert_eq!(suggested.len(), 1, "{suggested:?}");
    assert_eq!(suggested[0]["suggestions"][0]["prompt"][0]["text"], "add unit tests for it");
    assert_eq!(cli.sent.lock()[0][0]["request"]["promptSuggestions"], true);
    assert!(cli.errors.lock().is_empty(), "{:?}", cli.errors.lock());
}

/// A stop that reaches the shim before its prompt (they race) still stops the turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_ahead_of_its_prompt_cancels_it() {
    // The recorded start of a session, and nothing more.
    let mut process = load_fixture("simple").remove(0);
    process.truncate(5);
    let cli = Arc::new(Replay {
        processes: Mutex::new(VecDeque::from([process])),
        sent: Arc::default(),
        launched: Mutex::default(),
        errors: Arc::default(),
        kills: Mutex::default(),
    });
    let (dir, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let h = Harness::connect(cli.clone(), dir.path().into(), dir.path().join("p"), cwd.path().into(), Vec::new()).await;
    let s = h.new_session().await;
    h.client.notify("session/cancel", json!({ "sessionId": s })).unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let r = h.prompt(&s, "hi").await.unwrap();
    assert_eq!(r["stopReason"], "cancelled");
    assert!(cli.sent.lock()[0].iter().all(|m| m["type"] != "user"), "nothing was sent");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_turn_reports_its_failure() {
    let text = "Failed to authenticate: OAuth session expired and could not be refreshed";
    let lifecycle = |uuid: &str, state: &str| {
        Frame::Cli(json!({ "type": "command_lifecycle", "command_uuid": uuid, "state": state }))
    };
    let result = |uuid: &str| {
        Frame::Cli(json!({
            "type": "result", "subtype": "success", "is_error": true, "result": text, "stop_reason": "stop_sequence",
            "terminal_reason": "api_error", "origin": { "kind": "human" }, "user_message_uuids": [uuid],
        }))
    };
    // As Claude Code sends it, and with the turn's end ahead of its result.
    for lifecycle_first in [false, true] {
        let mut process = load_fixture("simple").remove(0);
        process.truncate(6);
        let Some(Frame::Shim(prompt)) = process.last() else { panic!("the fixture's prompt") };
        let uuid = prompt["uuid"].as_str().unwrap().to_owned();
        process.push(Frame::Cli(json!({
            "type": "assistant", "error": "authentication_failed", "parent_tool_use_id": null,
            "message": { "id": "m", "model": "<synthetic>", "content": [{ "type": "text", "text": text }] },
        })));
        if lifecycle_first {
            process.extend([lifecycle(&uuid, "cancelled"), result(&uuid)]);
        } else {
            process.extend([result(&uuid), lifecycle(&uuid, "cancelled")]);
        }
        let cli = Arc::new(Replay {
            processes: Mutex::new(VecDeque::from([process])),
            sent: Arc::default(),
            launched: Mutex::default(),
            errors: Arc::default(),
            kills: Mutex::default(),
        });
        let (dir, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let h =
            Harness::connect(cli.clone(), dir.path().into(), dir.path().join("p"), cwd.path().into(), Vec::new()).await;
        let s = h.new_session().await;
        let Err(RpcError::Server { message, .. }) = h.prompt(&s, "hi").await else {
            panic!("the turn should fail (lifecycle first: {lifecycle_first})");
        };
        assert_eq!(message, format!("Claude Code authentication failed: {text}"));
    }
}

struct RollbackCli {
    replay: Arc<Replay>,
    events: Arc<Mutex<Vec<&'static str>>>,
}

impl Cli for RollbackCli {
    fn launch(&self, launch: &Launch, stderr: OnStderr) -> std::io::Result<cli::CliIo> {
        let mut io = self.replay.launch(launch, stderr)?;
        self.events.lock().push("launch");
        let (stop, mut requests) = tokio::sync::mpsc::channel::<oneshot::Sender<()>>(1);
        let events = self.events.clone();
        let kill = io.kill.clone();
        tokio::spawn(async move {
            if let Some(done) = requests.recv().await {
                events.lock().push("stop with commands");
                kill.cancel();
                let _ = done.send(());
            }
        });
        io.stop_with_commands = Some(stop);
        Ok(io)
    }
}

async fn check_command_stop_on_rollback(reject: bool) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let handshake: Vec<_> = ["initialize", "get_settings"].into_iter().flat_map(|request| [
        Frame::Shim(json!({"type": "control_request", "request_id": format!("id-{request}"), "request": {"subtype": request}})),
        Frame::Cli(json!({"type": "control_response", "response": {
            "subtype": "success", "request_id": format!("id-{request}"), "response": {}
        }})),
    ]).collect();
    let cli = Arc::new(RollbackCli { replay: replay_cli(vec![handshake.clone(), handshake]), events: events.clone() });
    let config = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let h = Harness::connect(
        cli,
        config.path().into(),
        config.path().join("pending"),
        cwd.path().canonicalize().unwrap(),
        vec![],
    )
    .await;
    let id = h.new_session().await;
    let path = history::transcript(config.path(), &h.cwd, &id);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let entries = [
        json!({"type":"user","uuid":"u1","message":{"content":"first"}}),
        json!({"type":"user","uuid":"u2","parentUuid":"u1","message":{"content":"second"}}),
    ];
    std::fs::write(path, entries.map(|e| e.to_string()).join("\n")).unwrap();
    assert_eq!(*events.lock(), ["launch"]);
    events.lock().clear();
    let turns = if reject { 3 } else { 1 };
    let answer = h.request("_openidea/rollback", json!({"sessionId":id,"turns":turns})).await;
    events.lock().push("answer");
    if reject {
        assert!(answer.unwrap_err().to_string().contains("the session has only 2 turns"));
        assert_eq!(*events.lock(), ["answer"]);
    } else {
        answer.unwrap();
        assert_eq!(*events.lock(), ["stop with commands", "launch", "answer"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rollback_stops_the_commands_before_it_answers() {
    check_command_stop_on_rollback(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rejected_rollback_leaves_commands_running() {
    check_command_stop_on_rollback(true).await;
}

/// Fork and undo against the real CLI, across connections, in a symlinked directory
/// (macOS `/tmp`).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "drives the real claude CLI (signed in)"]
async fn live_fork_and_rollback() {
    let base = tempfile::Builder::new().prefix("openidea-claude-").tempdir_in("/tmp").unwrap();
    let cwd = base.path().to_path_buf(); // /tmp/…: a symlink on macOS
    let pending = tempfile::tempdir().unwrap();
    let config_dir = cli::config_dir(&[]).unwrap();
    let args = vec!["--model".to_owned(), "haiku".to_owned()];
    let connect = || {
        Harness::connect(Arc::new(cli::Process), config_dir.clone(), pending.path().into(), cwd.clone(), args.clone())
    };
    let words = "List every word I asked you to remember, comma separated, uppercase, nothing else.";
    let last = |h: &Harness, s: &str| h.text(s, "agent_message_chunk");

    let h = connect().await;
    let s = h.new_session().await;
    h.prompt(&s, "Remember the word APPLE. Reply with just OK.").await.unwrap();
    h.prompt(&s, "Remember the word BOAT. Reply with just OK.").await.unwrap();
    let fork: Value = h.request("session/fork", json!({ "sessionId": s, "cwd": cwd, "mcpServers": [] })).await.unwrap();
    let f = fork["sessionId"].as_str().unwrap().to_owned();
    assert_ne!(f, s);

    // The copy, loaded by a fresh connection, its last turn dropped.
    let h2 = connect().await;
    h2.request("session/load", json!({ "sessionId": f, "cwd": cwd, "mcpServers": [] })).await.unwrap();
    assert!(h2.text(&f, "user_message_chunk").contains("BOAT"), "history replayed");
    h2.request("_openidea/rollback", json!({ "sessionId": f, "turns": 1 })).await.unwrap();
    h2.prompt(&f, words).await.unwrap();
    h2.settle().await;
    let answer = last(&h2, &f);
    assert!(answer.contains("APPLE") && !answer.contains("BOAT"), "fork: {answer}");

    // The original still has both.
    h.prompt(&s, words).await.unwrap();
    h.settle().await;
    assert!(last(&h, &s).contains("BOAT"), "original: {}", last(&h, &s));

    // Undo in the original, then reload it elsewhere before prompting: the undo holds.
    h.request("_openidea/rollback", json!({ "sessionId": s, "turns": 2 })).await.unwrap();
    let h3 = connect().await;
    h3.request("session/load", json!({ "sessionId": s, "cwd": cwd, "mcpServers": [] })).await.unwrap();
    assert!(!h3.text(&s, "user_message_chunk").contains("List every"), "the undone turns are gone");
    h3.prompt(&s, words).await.unwrap();
    h3.settle().await;
    let answer = last(&h3, &s);
    assert!(answer.contains("APPLE") && !answer.contains("BOAT"), "rolled back: {answer}");
}

#[test]
fn an_exit_says_what_claude_code_printed_last() {
    let output = Mutex::new(VecDeque::new());
    assert_eq!(exit_message(&output.lock()), "Claude Code exited.");
    for i in 0..OUTPUT_TAIL + 5 {
        keep_output(&output, &format!("line {i}\r"));
    }
    keep_output(&output, "Invalid API key · Please run /login");
    let message = exit_message(&output.lock());
    // Only the last lines, newest last, without line endings.
    assert!(message.starts_with("Claude Code exited:\nline 6\n"), "{message}");
    assert!(message.ends_with("line 24\nInvalid API key · Please run /login"), "{message}");
    assert_eq!(message.lines().count(), OUTPUT_TAIL + 1);
}
