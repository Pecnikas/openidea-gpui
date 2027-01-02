use crate::manager::recorded::external::ExternalSession;
use crate::model::AgentEntry;
use crate::task::session::recorded::HISTORY_RETRY_AFTER;
use crate::tests::session::fork::{NATIVE_SOURCE, plant_claude_session};
use crate::tests::{FakeAgent, ShutDown, manager, saved_task, task_file};
use ide_jsonrpc::codes;
use parking_lot::Mutex;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Plants a recorded codex rollout for `session_id` under the home `.codex/sessions` tree.
pub(super) fn plant_codex_session(root: &Path, session_id: &str) {
    let dir = root.join(".codex").join("sessions").join("2026").join("11").join("23");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("rollout-{session_id}.jsonl")),
        format!(
            "{}\n{}\n",
            json!({"type": "session_meta", "payload": {"id": session_id, "cwd": root.to_string_lossy()}}),
            json!({"type": "event_msg", "payload": {"type": "user_message", "message": "fix the login bug"}})
        ),
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_task_can_also_delete_the_agents_own_session() {
    const OTHER: &str = "22222222-2222-4222-8222-222222222222";
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let _down = ShutDown(&mgr);
    plant_claude_session(&mgr, tmp.path(), NATIVE_SOURCE);
    plant_claude_session(&mgr, tmp.path(), OTHER);
    plant_codex_session(tmp.path(), NATIVE_SOURCE);
    plant_copilot_session(tmp.path(), NATIVE_SOURCE);
    let escaped: String =
        tmp.path().to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let claude = tmp.path().join("claude-config/projects").join(escaped);
    std::fs::create_dir_all(claude.join(NATIVE_SOURCE).join("subagents")).unwrap();
    let codex = tmp.path().join(".codex/sessions/2026/11/23").join(format!("rollout-{NATIVE_SOURCE}.jsonl"));
    let copilot = tmp.path().join(".copilot/session-state").join(NATIVE_SOURCE);

    // Without the option, the CLI's history stays.
    let kept = mgr.import_session("claude", OTHER).unwrap().id;
    assert_eq!(mgr.session_id(&kept).unwrap().as_deref(), Some(OTHER), "Copy Session ID gives the CLI's id");
    mgr.delete(&kept, None, false).await.unwrap();
    assert!(claude.join(format!("{OTHER}.jsonl")).is_file());

    for provider in ["claude", "codex", "copilot"] {
        let id = mgr.import_session(provider, NATIVE_SOURCE).unwrap().id;
        mgr.delete(&id, None, true).await.unwrap();
    }
    assert!(!claude.join(format!("{NATIVE_SOURCE}.jsonl")).exists());
    assert!(!claude.join(NATIVE_SOURCE).exists(), "the transcript's folder goes with it");
    assert!(claude.join(format!("{OTHER}.jsonl")).is_file(), "other sessions stay");
    assert!(!codex.exists());
    assert!(!copilot.exists());
}

/// Plants a recorded Copilot session below the test home.
pub(in crate::tests) fn plant_copilot_session(root: &Path, session_id: &str) {
    let dir = root.join(".copilot").join("session-state").join(session_id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("workspace.yaml"),
        format!("id: {session_id}\ncwd: {}\nname: Fix the Copilot parser\n", root.to_string_lossy()),
    )
    .unwrap();
    std::fs::write(
        dir.join("events.jsonl"),
        format!(
            "{}\n",
            json!({
                "type": "user.message",
                "data": {"content": "fix the Copilot parser"}
            })
        ),
    )
    .unwrap();
}

/// Plants a recorded jcode session below the test home.
fn plant_jcode_session(root: &Path, session_id: &str) {
    let dir = root.join(".jcode").join("sessions");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("session_{session_id}.json")),
        json!({
            "id": session_id,
            "title": "Fix the parser",
            "working_dir": root.to_string_lossy(),
            "messages": [{"id": "m1", "role": "user",
                "content": [{"type": "text", "text": "fix the parser"}]}]
        })
        .to_string(),
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn imports_jcode_sessions_and_loads_their_history() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    plant_jcode_session(tmp.path(), NATIVE_SOURCE);

    let sessions = mgr.external_sessions();
    assert!(
        sessions.iter().any(|session| session.provider == "jcode" && session.session_id == NATIVE_SOURCE),
        "{sessions:?}"
    );
    let task = mgr.import_session("jcode", NATIVE_SOURCE).unwrap();
    assert_eq!(task.provider, "jcode");
    assert_eq!(task.title, "Fix the parser");

    mgr.load_history(&task.id).await.unwrap();
    assert!(agent.calls.lock().iter().any(|call| call == "session/load"));
    assert!(
        mgr.entries(&task.id, None)
            .unwrap()
            .iter()
            .any(|entry| matches!(entry, AgentEntry::User { text, .. } if text == "earlier question"))
    );
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn import_picker_rejects_escaped_recordings_and_revoked_trust_before_starting_a_provider() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let elsewhere = temp.path().join("other");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(project.join("not-a-folder"), "file").unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(&project, agent.clone());
    let row = |path: PathBuf| ExternalSession {
        provider: "claude".into(),
        title: "Private title".into(),
        session_id: NATIVE_SOURCE.into(),
        updated_ms: 0.,
        cwd: Some(path.display().to_string()),
        in_use: false,
    };
    let mut sessions = vec![row(project.join("../other")), row(project.join("not-a-folder"))];
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&elsewhere, project.join("linked")).unwrap();
        sessions.push(row(project.join("linked")));
    }
    mgr.order_sessions(&mut sessions);
    assert!(sessions.is_empty());
    mgr.set_dispatch_trust_hook(Arc::new(|_, _| Err("trust revoked".into())));
    assert!(mgr.listed_sessions("claude").await.unwrap_err().message.contains("trust revoked"));
    assert!(agent.calls.lock().is_empty());
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_the_agent_never_answers_times_out_and_leaves_no_task() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent { hold_initialize: AtomicBool::new(true), ..FakeAgent::default() });
    let mgr = Arc::new(manager(tmp.path(), agent.clone()));
    plant_copilot_session(tmp.path(), NATIVE_SOURCE);
    let import = mgr.import_local_session("copilot".into(), NATIVE_SOURCE.into());
    let err = tokio::time::timeout(Duration::from_secs(8), import).await.expect("the import gives up").unwrap_err();
    assert!(err.message.contains("in time"), "{}", err.message);
    assert!(mgr.tasks.read().is_empty(), "the provisional task is deleted");
    assert!(mgr.external_sessions().iter().any(|s| s.session_id == NATIVE_SOURCE && s.provider == "copilot"));
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn import_picker_keeps_a_local_recording_available_after_session_load_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent {
        load_error: Some((codes::INTERNAL_ERROR, "sign-in required".into())),
        ..FakeAgent::default()
    });
    let mgr = Arc::new(manager(tmp.path(), agent.clone()));
    plant_copilot_session(tmp.path(), NATIVE_SOURCE);
    assert!(mgr.import_local_session("copilot".into(), NATIVE_SOURCE.into()).await.is_err());
    assert!(agent.calls.lock().iter().any(|call| call == "session/load"));
    assert!(mgr.tasks.read().is_empty(), "a failed import must not leave a blank task");
    assert!(mgr.external_sessions().iter().any(|s| s.session_id == NATIVE_SOURCE && s.provider == "copilot"));
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn imports_copilot_sessions_and_loads_their_history() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    plant_copilot_session(tmp.path(), NATIVE_SOURCE);

    let sessions = mgr.external_sessions();
    assert!(sessions.iter().any(|session| session.provider == "copilot" && session.session_id == NATIVE_SOURCE));
    let task = mgr.import_session("copilot", NATIVE_SOURCE).unwrap();
    assert_eq!(task.provider, "copilot");

    mgr.load_history(&task.id).await.unwrap();
    assert!(agent.calls.lock().iter().any(|call| call == "session/load"));
    assert!(
        mgr.entries(&task.id, None)
            .unwrap()
            .iter()
            .any(|entry| matches!(entry, AgentEntry::User { text, .. } if text == "earlier question"))
    );
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_loads_its_history_only_while_the_project_is_trusted() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    plant_copilot_session(tmp.path(), NATIVE_SOURCE);
    let task = mgr.import_session("copilot", NATIVE_SOURCE).unwrap();

    mgr.set_dispatch_trust_hook(Arc::new(|_, _| Err("trust revoked".into())));
    // Both ways to read a conversation: the one that starts the load and the one that waits for it.
    assert!(mgr.entries(&task.id, None).unwrap().is_empty());
    let refused = mgr.load_history(&task.id).await.unwrap_err();
    assert!(refused.message.contains("Restricted Mode"), "{}", refused.message);
    assert!(agent.calls.lock().is_empty(), "{:?}", agent.calls.lock());

    mgr.set_dispatch_trust_hook(Arc::new(|_, _| Ok(())));
    tokio::time::sleep(HISTORY_RETRY_AFTER).await;
    mgr.load_history(&task.id).await.unwrap();
    assert!(!mgr.entries(&task.id, None).unwrap().is_empty());
}

pub(super) fn session_calls(agent: &FakeAgent) -> Vec<String> {
    agent.calls.lock().iter().filter(|c| c.starts_with("session/")).cloned().collect()
}

/// Imports a claude session whose load fails, which leaves what a quit during the load leaves
/// too: a task that holds the recorded session but no conversation.
pub(super) async fn import_without_history(dir: &Path) -> String {
    let agent = Arc::new(FakeAgent {
        load_error: Some((codes::INTERNAL_ERROR, "Claude Code exited".into())),
        ..Default::default()
    });
    let mgr = manager(dir, agent.clone());
    let _down = ShutDown(&mgr);
    plant_claude_session(&mgr, dir, NATIVE_SOURCE);
    let id = mgr.import_session("claude", NATIVE_SOURCE).unwrap().id;
    let error = mgr.load_history(&id).await.unwrap_err();
    assert!(error.message.contains("Claude Code exited"), "{error}");
    assert_eq!(session_calls(&agent), ["session/load"]);
    assert_eq!(saved_task(&task_file(dir, &id)).unwrap().1, 0);
    id
}

#[tokio::test(flavor = "multi_thread")]
async fn an_imported_task_without_its_history_loads_it_when_shown() {
    let tmp = tempfile::tempdir().unwrap();
    let id = import_without_history(tmp.path()).await;

    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    for _ in 0..300 {
        if !mgr.entries(&id, None).unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let entries = mgr.entries(&id, None).unwrap();
    assert!(matches!(&entries[0], AgentEntry::User { text, .. } if text == "earlier question"), "{entries:?}");
    assert_eq!(session_calls(&agent), ["session/load"], "loaded once, however often it is shown");
}

/// Each load runs an agent with its MCP servers: dozens at once exhausted the memory (#13307).
#[tokio::test(flavor = "multi_thread")]
async fn importing_many_sessions_starts_no_agent_until_one_is_opened() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    let sessions: Vec<String> = (0..5).map(|_| uuid::Uuid::new_v4().to_string()).collect();
    let ids: Vec<String> = sessions
        .iter()
        .map(|session| {
            plant_claude_session(&mgr, tmp.path(), session);
            mgr.import_session("claude", session).unwrap().id
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(session_calls(&agent).is_empty(), "{:?}", session_calls(&agent));

    mgr.load_history(&ids[3]).await.unwrap();
    let entries = mgr.entries(&ids[3], None).unwrap();
    assert!(matches!(&entries[0], AgentEntry::User { text, .. } if text == "earlier question"), "{entries:?}");
    assert_eq!(session_calls(&agent), ["session/load"]);
    mgr.load_history(&ids[3]).await.unwrap();
    assert_eq!(session_calls(&agent), ["session/load"], "loaded once");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_history_load_is_reported_and_tried_again() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent {
        open_errors: Mutex::new([(codes::INTERNAL_ERROR, "database is locked".into(), None)].into()),
        ..Default::default()
    });
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    plant_claude_session(&mgr, tmp.path(), NATIVE_SOURCE);
    let id = mgr.import_session("claude", NATIVE_SOURCE).unwrap().id;
    let error = mgr.load_history(&id).await.unwrap_err();
    assert!(error.message.contains("database is locked"), "{error}");
    // The failure clears the conversation, which makes the UI read it again: no loop of agents.
    let error = mgr.load_history(&id).await.unwrap_err();
    assert!(error.message.contains("database is locked"), "{error}");
    assert_eq!(session_calls(&agent), ["session/load"]);
    tokio::time::sleep(HISTORY_RETRY_AFTER).await;
    mgr.load_history(&id).await.unwrap();
    assert!(!mgr.entries(&id, None).unwrap().is_empty());
}
