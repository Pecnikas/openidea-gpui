use crate::acp::openidea::WARNING_NOTIFICATION;
use crate::model::{AgentEntry, AgentStatus, Isolation, NewAgentTask};
use crate::task::client::Client;
use crate::task::config;
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, ShutDown, manager, saved_task, task_file, wait_for};
use ide_jsonrpc::Handler;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn hermes_session_info_names_the_task_and_counts_compressions() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let task = mgr
        // "again" ends the turn at once; the default prompt waits for a permission answer.
        .create(NewAgentTask { prompt: text("again"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let handle = mgr.task(&task.id).unwrap();
    let info = |title: &str, depth: u32| {
        json!({"sessionUpdate": "session_info_update", "title": title, "updatedAt": "2026-11-18T18:35:32.068362+00:00",
            "_meta": {"hermes": {"sessionProvenance": {"sessionKind": "root", "parentHermesSessionId": null,
                "compressionDepth": depth}}}})
    };
    handle.on_update(None, &info("Make a 3-step plan and carry it out: 1) list the…", 0));
    handle.on_update(None, &info("List files and edit notes.txt", 0));
    let t = handle.state.lock().task.clone();
    assert_eq!(t.title, "List files and edit notes.txt", "the agent's latest title wins");
    assert_eq!(t.stats.compressions, 0);
    handle.on_update(None, &info("List files and edit notes.txt", 2));
    assert_eq!(handle.state.lock().task.stats.compressions, 2);
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn renamed_titles_survive_updates_forks_and_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("again"),
            provider: "claude".into(),
            config: Vec::new(),
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let handle = mgr.task(&task.id).unwrap();
    // `/rename` reports an explicit title through the same update; later automatic names
    // must not replace it even though AgentManager.rename was not called.
    handle
        .on_update(None, &json!({"sessionUpdate": "session_info_update", "title": "Command title", "userNamed": true}));
    handle.on_update(None, &json!({"sessionUpdate": "session_info_update", "title": "Automatic title"}));
    assert_eq!(handle.state.lock().task.title, "Command title");
    let initial = handle.state.lock().task.title.clone();
    for title in [initial, "My task".to_owned(), "名".repeat(205)] {
        mgr.rename(&task.id, &title).unwrap();
        handle.on_update(None, &json!({"sessionUpdate": "session_info_update", "title": "Agent title"}));
        assert_eq!(handle.state.lock().task.title, title.chars().take(200).collect::<String>());
    }
    mgr.rename(&task.id, "  My task  ").unwrap();
    let copy = mgr.fork(&task.id, None).await.unwrap();
    let copied = mgr.task(&copy.id).unwrap();
    copied.on_update(None, &json!({"sessionUpdate": "session_info_update", "title": "Copied agent title"}));
    assert_eq!(copied.state.lock().task.title, "My task");
    mgr.shutdown();
    let restored = manager(tmp.path(), agent);
    let handle = restored.task(&task.id).unwrap();
    handle.on_update(None, &json!({"sessionUpdate": "session_info_update", "title": "Resumed title"}));
    assert_eq!(handle.state.lock().task.title, "My task");
    restored.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn clearing_a_custom_title_restores_the_automatic_one() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask { provider: "claude".into(), prompt: text("again"), ..Default::default() })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let handle = mgr.task(&task.id).unwrap();
    assert_eq!(handle.state.lock().task.title, "again");
    // Blank while the title is still automatic changes nothing.
    mgr.rename(&task.id, "  ").unwrap();
    handle.on_update(None, &json!({"sessionUpdate": "session_info_update", "title": "List files"}));
    assert_eq!(handle.state.lock().task.title, "List files");
    mgr.rename(&task.id, "  ").unwrap();
    assert_eq!(handle.state.lock().task.title, "List files");

    mgr.rename(&task.id, "  My task  ").unwrap();
    handle.on_update(None, &json!({"sessionUpdate": "session_info_update", "title": "Ignored"}));
    assert_eq!(handle.state.lock().task.title, "My task");
    mgr.rename(&task.id, "").unwrap();
    assert_eq!(handle.state.lock().task.title, "List files");
    handle.on_update(None, &json!({"sessionUpdate": "session_info_update", "title": "After clear"}));
    assert_eq!(handle.state.lock().task.title, "After clear");

    mgr.rename(&task.id, "Kept").unwrap();
    mgr.shutdown();
    let restored = manager(tmp.path(), agent);
    let handle = restored.task(&task.id).unwrap();
    handle.on_update(None, &json!({"sessionUpdate": "session_info_update", "title": "Resumed title"}));
    assert_eq!(handle.state.lock().task.title, "Kept");
    restored.rename(&task.id, " ").unwrap();
    assert_eq!(handle.state.lock().task.title, "After clear");
    handle.on_update(None, &json!({"sessionUpdate": "session_info_update", "title": "Live again"}));
    assert_eq!(handle.state.lock().task.title, "Live again");

    // `/rename` keeps the title it replaced, so clearing the tab name can bring it back.
    handle
        .on_update(None, &json!({"sessionUpdate": "session_info_update", "title": "Command title", "userNamed": true}));
    handle.on_update(None, &json!({"sessionUpdate": "session_info_update", "title": "Ignored command"}));
    assert_eq!(handle.state.lock().task.title, "Command title");
    restored.rename(&task.id, " ").unwrap();
    assert_eq!(handle.state.lock().task.title, "Live again");
    restored.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_without_history_takes_it_from_the_replay_before_the_first_message() {
    let tmp = tempfile::tempdir().unwrap();
    let path = {
        let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
        let _down = ShutDown(&mgr);
        let task = mgr
            .create(NewAgentTask { provider: "claude".into(), prompt: text("again"), ..Default::default() })
            .await
            .unwrap();
        wait_for(&mgr, &task.id, AgentStatus::Ready).await;
        task_file(tmp.path(), &task.id)
    };
    let id = path.file_stem().unwrap().to_string_lossy().into_owned();
    // As an imported session is saved: its session id, none of its history.
    let mut file: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    file["entries"] = json!([]);
    std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();

    {
        let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
        let _down = ShutDown(&mgr);
        mgr.prompt(&id, text("again"), false).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        wait_for(&mgr, &id, AgentStatus::Ready).await;
        let entries = mgr.entries(&id, None).unwrap();
        assert!(
            matches!(&entries[0], AgentEntry::User { text, sent_ms: None, .. } if text == "earlier question"),
            "{entries:?}"
        );
        assert_eq!(entries[1], AgentEntry::Agent { text: "replayed history".into(), sent_ms: None }, "{entries:?}");
        assert!(
            matches!(&entries[2], AgentEntry::User { text, sent_ms: Some(_), .. } if text == "again"),
            "{entries:?}"
        );
        assert!(
            matches!(entries.last(), Some(AgentEntry::Agent { text, sent_ms: Some(_) }) if text == "second turn"),
            "{entries:?}"
        );
    }
    assert_eq!(saved_task(&path).unwrap().1, 4);

    // From then on the task has its history: a later reload's replay is dropped again.
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let _down = ShutDown(&mgr);
    mgr.prompt(&id, text("again"), false).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    wait_for(&mgr, &id, AgentStatus::Ready).await;
    let entries = mgr.entries(&id, None).unwrap();
    assert_eq!(entries.len(), 6, "{entries:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn startup_warnings_survive_replay_and_restart_without_failing_the_task() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask { provider: "claude".into(), prompt: text("again"), ..Default::default() })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let handle = mgr.task(&task.id).unwrap();
    handle.replaying.store(true, Ordering::Release);
    handle.turn_started.store(false, Ordering::Release);
    let client = Client::new(&handle, handle.shared.shutdown_epoch(), None);
    client.on_notification(WARNING_NOTIFICATION, json!({"message": "Project MCP config is disabled until trusted."}));
    client.on_notification(WARNING_NOTIFICATION, json!({"message": "  "}));
    client.on_notification(WARNING_NOTIFICATION, json!({}));
    assert_eq!(handle.state.lock().task.status, AgentStatus::Ready);
    assert!(!handle.turn_started.load(Ordering::Acquire));
    mgr.shutdown();
    let restored = manager(tmp.path(), agent);
    let handle = restored.task(&task.id).unwrap();
    assert_eq!(handle.state.lock().history.conversation.main.entries.iter().filter(|entry| matches!(entry, AgentEntry::Error { message, warning: true } if message == "Project MCP config is disabled until trusted.")).count(), 1);
    restored.shutdown();
}

/// A warning keeps the error entry's shape, so a build without the flag still reads it (as an
/// error), and an error saved before the flag existed reads as an error.
#[test]
fn warning_entries_keep_the_error_shape() {
    let warning = AgentEntry::Error { message: "w".into(), warning: true };
    assert_eq!(serde_json::to_value(&warning).unwrap(), json!({"type": "error", "message": "w", "warning": true}));
    let error = AgentEntry::Error { message: "e".into(), warning: false };
    assert_eq!(serde_json::from_value::<AgentEntry>(json!({"type": "error", "message": "e"})).unwrap(), error);
}

#[tokio::test(flavor = "multi_thread")]
async fn persistent_project_trust_needs_confirmation_even_with_bypass() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let task = mgr
        .create(NewAgentTask { provider: "claude".into(), prompt: text("again"), ..Default::default() })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let handle = mgr.task(&task.id).unwrap();
    handle.state.lock().task.config = config::options_of(&json!({"configOptions": [{
        "id": "mode", "category": "mode", "type": "select", "currentValue": "full-access",
        "options": [{"value": "full-access", "name": "Full Access"}]
    }]}));
    assert!(config::bypass_approvals(&handle.state.lock().task.config));
    let params = json!({"toolCall": {"toolCallId": "trust", "kind": "edit", "title": "Trust Project in Codex"},
    "options": [
        {"optionId": "codex-trust-project", "name": "Trust Project in Codex", "kind": "allow_always"},
        {"optionId": "codex-keep-untrusted", "name": "Keep Untrusted", "kind": "reject_once"}
    ]});
    let asking = {
        let handle = handle.clone();
        let params = params.clone();
        let epoch = handle.shared.shutdown_epoch();
        tokio::task::spawn_blocking(move || handle.ask_permission(&params, None, epoch))
    };
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    assert!(!asking.is_finished());
    let id = *handle.permissions.lock().keys().next().unwrap();
    mgr.respond(&task.id, id, Some("codex-keep-untrusted".into())).unwrap();
    assert_eq!(asking.await.unwrap()["outcome"]["optionId"], "codex-keep-untrusted");
    mgr.shutdown();
}
