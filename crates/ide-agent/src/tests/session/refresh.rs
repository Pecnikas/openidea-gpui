use crate::conversation::Conversation;
use crate::manager::AgentManager;
use crate::manager::recorded::external::ExternalSession;
use crate::model::{
    AgentEntry, AgentEvent, AgentStatus, AgentSubagentStatus, AgentToolStatus, Isolation, NewAgentTask,
};
use crate::task::store::TaskFile;
use crate::tests::agents::cursor::{agent_chunk, check_cursor_child, cursor_subagent_updates};
use crate::tests::session::fork::{NATIVE_SOURCE, plant_claude_session};
use crate::tests::session::open::wait_for_session_open_attempts;
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, LoadResponse, ShutDown, manager, task_file, wait_for};
use ide_jsonrpc::codes;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn refresh_imported_session_accepts_only_an_extension_of_the_recording() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    plant_claude_session(&mgr, tmp.path(), NATIVE_SOURCE);
    let task = mgr.import_session("claude", NATIVE_SOURCE).unwrap();
    let question = |text: &str| json!({"sessionUpdate":"user_message_chunk", "content":{"type":"text", "text":text}});
    let mut recording = vec![
        question("First"),
        json!({"sessionUpdate":"tool_call", "toolCallId":"a", "title":"Read", "status":"completed"}),
        agent_chunk("Answer"),
    ];
    *agent.recording.lock() = Some(recording.clone());
    mgr.load_history(&task.id).await.unwrap();
    let first = mgr.entries(&task.id, None).unwrap();
    assert_eq!(first.len(), 3);
    recording.extend([
        question("Continued in CLI"),
        json!({"sessionUpdate":"tool_call", "toolCallId":"b", "title":"Read", "status":"in_progress"}),
    ]);
    *agent.recording.lock() = Some(recording.clone());
    mgr.refresh_session(&task.id).await.unwrap();
    assert_eq!(mgr.entries(&task.id, None).unwrap(), first);
    recording.extend([
        json!({"sessionUpdate":"tool_call_update", "toolCallId":"b", "status":"completed"}),
        agent_chunk("New answer"),
    ]);
    *agent.recording.lock() = Some(recording);
    mgr.refresh_session(&task.id).await.unwrap();
    let extended = mgr.entries(&task.id, None).unwrap();
    assert!(extended.starts_with(&first));
    assert_eq!(extended.len(), 6);
    assert!(matches!(&extended[5], AgentEntry::Agent { text, .. } if text == "New answer"));
    mgr.refresh_session(&task.id).await.unwrap();
    assert_eq!(mgr.entries(&task.id, None).unwrap(), extended);
    for invalid in [vec![], vec![question("Another branch")], vec![question("First")]] {
        *agent.recording.lock() = Some(invalid);
        assert!(mgr.refresh_session(&task.id).await.is_err());
        assert_eq!(mgr.entries(&task.id, None).unwrap(), extended);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_imported_session_protects_running_and_local_turns() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    plant_claude_session(&mgr, tmp.path(), NATIVE_SOURCE);
    let id = mgr.import_session("claude", NATIVE_SOURCE).unwrap().id;
    mgr.load_history(&id).await.unwrap();
    let (release, gate) = std::sync::mpsc::channel();
    *agent.load_gate.lock() = Some(gate);
    let mut refresh = Box::pin(mgr.refresh_session(&id));
    tokio::select! {
        _ = &mut refresh => panic!("refresh finished before the recording was sent"),
        _ = wait_for_session_open_attempts(&agent, "session/load", 2) => {}
    }
    mgr.prompt(&id, text("wait"), false).await.unwrap();
    release.send(LoadResponse::Replay).unwrap();
    assert!(refresh.await.is_err());
    wait_for(&mgr, &id, AgentStatus::Running).await;
    assert!(mgr.refresh_session(&id).await.is_err());
    assert_eq!(mgr.task_snapshot(&id).unwrap().status, AgentStatus::Running);
    mgr.cancel(&id, None).unwrap();
    wait_for(&mgr, &id, AgentStatus::Ready).await;
    let entries = mgr.entries(&id, None).unwrap();
    assert!(entries.iter().any(|e| matches!(e, AgentEntry::User { text, .. } if text == "wait")));
    assert!(mgr.refresh_session(&id).await.is_err());
    assert_eq!(mgr.entries(&id, None).unwrap(), entries);
    assert!(!mgr.task_snapshot(&id).unwrap().imported);
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_imported_session_keeps_legacy_history_when_the_recording_is_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    plant_claude_session(&mgr, tmp.path(), NATIVE_SOURCE);
    let id = mgr.import_session("claude", NATIVE_SOURCE).unwrap().id;
    mgr.load_history(&id).await.unwrap();
    let entries = mgr.entries(&id, None).unwrap();
    mgr.shutdown();
    let path = task_file(tmp.path(), &id);
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    saved["task"].as_object_mut().unwrap().remove("imported");
    std::fs::write(path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let agent = Arc::new(FakeAgent {
        load_error: Some((codes::INTERNAL_ERROR, "Recording missing".into())),
        ..Default::default()
    });
    let restored = manager(tmp.path(), agent);
    let _down = ShutDown(&restored);
    assert!(restored.task_snapshot(&id).unwrap().imported);
    let error = restored.refresh_session(&id).await.unwrap_err();
    assert!(error.message.contains("Recording missing"), "{error}");
    assert_eq!(restored.entries(&id, None).unwrap(), entries);
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_imported_session_ignores_foreign_cursor_messages_across_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let question = |text: &str| json!({"sessionUpdate":"user_message_chunk", "content":{"type":"text","text":text}});
    let agent = Arc::new(FakeAgent {
        load_updates: vec![
            ("saved".into(), question("First")),
            ("saved".into(), agent_chunk("Answer")),
            (
                "saved".into(),
                json!({"sessionUpdate":"subagent_state_update","subagentSessionId":"stranger","state":"completed"}),
            ),
            ("stranger".into(), question("Foreign")),
            ("stranger".into(), agent_chunk("Foreign reply")),
        ],
        ..Default::default()
    });
    let mgr = manager(tmp.path(), agent.clone());
    let id = import_cursor_recording(&mgr, "saved");
    *agent.recording.lock() = Some(vec![question("First"), agent_chunk("Answer")]);
    mgr.load_history(&id).await.unwrap();
    *agent.recording.lock() = None;
    mgr.refresh_session(&id).await.unwrap();
    let entries = mgr.entries(&id, None).unwrap();
    assert_eq!(entries.len(), 4);
    assert!(matches!(&entries[2], AgentEntry::User { text, .. } if text == "earlier question"));
    mgr.shutdown();
    let restored = manager(tmp.path(), agent);
    let _down = ShutDown(&restored);
    assert_eq!(restored.entries(&id, None).unwrap(), entries);
    assert!(restored.entries(&id, Some("stranger".into())).is_err());
}

fn import_cursor_recording(mgr: &AgentManager, session: &str) -> String {
    let session = ExternalSession {
        provider: "cursor".into(),
        session_id: session.into(),
        title: "Saved".into(),
        cwd: None,
        updated_ms: 0.,
        in_use: false,
    };
    let (task, handle, _) = mgr.register_import(session, false).unwrap();
    handle.persist();
    task.id
}

fn cache_cursor_child(mgr: &AgentManager, id: &str) -> Arc<Mutex<Vec<AgentEntry>>> {
    let cached = Arc::new(Mutex::new(mgr.entries(id, Some("child".into())).unwrap()));
    let sink = cached.clone();
    mgr.subscribe_as(
        "main",
        Arc::new(move |event| {
            if let AgentEvent::Entry { subagent: Some(id), index, entry, .. } = event
                && id == "child"
            {
                let mut entries = sink.lock();
                let index = index as usize;
                if index == entries.len() {
                    entries.push(entry);
                } else {
                    entries[index] = entry;
                }
            }
        }),
    );
    cached
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_imported_session_completes_only_an_unfinished_cursor_child() {
    for case in ["open", "pending", "cancelled", "first-tool", "add-tool", "pending-add-tool"] {
        let cancelled = case == "cancelled";
        let extra = matches!(case, "add-tool" | "pending-add-tool");
        let tmp = tempfile::tempdir().unwrap();
        let mut initial = cursor_subagent_updates();
        initial.remove(3);
        if cancelled {
            initial[3].1["state"] = json!("cancelled");
        } else {
            initial.pop();
        }
        if case == "first-tool" {
            initial.remove(2);
        } else if matches!(case, "pending" | "pending-add-tool") {
            initial[2].1["status"] = json!("in_progress");
        }
        let mgr = manager(tmp.path(), Arc::new(FakeAgent { load_updates: initial, ..Default::default() }));
        let id = import_cursor_recording(&mgr, "parent");
        let child = Some("child".to_owned());
        mgr.load_history(&id).await.unwrap();
        assert_eq!(mgr.entries(&id, None).unwrap().len(), 3);
        let initial_entries = mgr.entries(&id, child.clone()).unwrap();
        assert_eq!(initial_entries.len(), usize::from(case != "first-tool"));
        mgr.shutdown();
        drop(mgr);

        let mut full = cursor_subagent_updates();
        if extra {
            full.insert(
                3,
                (
                    "child".into(),
                    json!({"sessionUpdate":"tool_call","toolCallId":"list","title":"List files","status":"completed"}),
                ),
            );
        }
        full.extend([
            (
                "parent".into(),
                json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"earlier question"}}),
            ),
            ("parent".into(), agent_chunk("replayed history")),
        ]);
        let agent = Arc::new(FakeAgent { load_updates: full, ..Default::default() });
        let mgr = manager(tmp.path(), agent.clone());
        let before = mgr.entries(&id, None).unwrap();
        assert!(matches!(&before[0], AgentEntry::Subagent { status: AgentSubagentStatus::Cancelled, .. }));
        if cancelled {
            assert!(mgr.refresh_session(&id).await.is_err());
            assert_eq!(mgr.entries(&id, None).unwrap(), before);
            mgr.shutdown();
            continue;
        }
        let cached = cache_cursor_child(&mgr, &id);
        mgr.refresh_session(&id).await.unwrap();
        mgr.task(&id).unwrap().flush();
        let entries = mgr.entries(&id, child.clone()).unwrap();
        assert_eq!(*cached.lock(), entries, "{case}");
        let main = mgr.entries(&id, None).unwrap();
        assert_eq!(main.len(), 5);
        let AgentEntry::Subagent { status, tools, activity, .. } = &main[0] else { panic!("missing child card") };
        assert_eq!(*status, AgentSubagentStatus::Done);
        assert_eq!(*tools, if extra { 2 } else { 1 });
        assert_eq!(activity.as_deref(), Some(if extra { "List files" } else { "Read tests.rs" }));
        assert_eq!(entries.len(), *tools as usize + 1);
        assert!(matches!(&entries[0], AgentEntry::Tool { id, status: AgentToolStatus::Completed, .. } if id == "read"));
        if extra {
            assert!(matches!(&entries[1], AgentEntry::Tool { id, title, .. } if id == "list" && title == "List files"));
        }
        assert!(matches!(entries.last(), Some(AgentEntry::Agent { text, .. }) if text == "Found tests.rs"));
        mgr.refresh_session(&id).await.unwrap();
        assert_eq!(mgr.entries(&id, child.clone()).unwrap(), entries);
        mgr.shutdown();
        drop(mgr);
        let restored = manager(tmp.path(), agent);
        let _down = ShutDown(&restored);
        assert_eq!(restored.entries(&id, child.clone()).unwrap(), entries);
        restored.refresh_session(&id).await.unwrap();
        assert_eq!(restored.entries(&id, None).unwrap(), main);
        assert_eq!(restored.entries(&id, child).unwrap(), entries);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_imported_session_accepts_stepped_child_input_and_keeps_known_fields() {
    for shell in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let child = Some("child".to_owned());
        let mut source = cursor_subagent_updates();
        source[2].1["status"] = json!("in_progress");
        let input = if shell {
            source[2].1["kind"] = json!("execute");
            source[2].1["rawInput"] = json!({"command": "echo hello"});
            json!({"description": "Show greeting"})
        } else {
            json!({"path": "private-input.rs"})
        };
        let update = json!({"sessionUpdate":"tool_call_update", "toolCallId":"read", "rawInput":input});
        source.insert(3, ("child".into(), update.clone()));
        source.insert(
            4,
            ("child".into(), json!({"sessionUpdate":"tool_call_update", "toolCallId":"read", "status":"completed"})),
        );
        let agent = Arc::new(FakeAgent { load_updates: source.clone(), ..Default::default() });
        let mgr = manager(tmp.path(), agent.clone());
        let id = import_cursor_recording(&mgr, "parent");
        mgr.load_history(&id).await.unwrap();
        let saved = mgr.entries(&id, child.clone()).unwrap();
        assert_eq!(saved.len(), 2);
        mgr.shutdown();
        drop(mgr);
        assert!(!std::fs::read_to_string(task_file(tmp.path(), &id)).unwrap().contains("private-input.rs"));
        let mgr = manager(tmp.path(), agent.clone());
        let _down = ShutDown(&mgr);
        mgr.refresh_session(&id).await.unwrap();
        let main = mgr.entries(&id, None).unwrap();
        assert_eq!(main.len(), 3);
        source.insert(4, ("child".into(), update));
        source.extend([
            (
                "parent".into(),
                json!({"sessionUpdate":"user_message_chunk", "content":{"type":"text", "text":"earlier question"}}),
            ),
            ("parent".into(), agent_chunk("replayed history")),
        ]);
        for index in [3, 4] {
            let mut bad = source.clone();
            let key = if shell { "description" } else { "path" };
            bad[index].1["rawInput"][key] = json!("rewritten");
            *agent.next_load.lock() = Some(bad);
            assert!(mgr.refresh_session(&id).await.is_err());
            assert_eq!(mgr.entries(&id, None).unwrap(), main);
            assert_eq!(mgr.entries(&id, child.clone()).unwrap(), saved);
        }
        for _ in 0..2 {
            *agent.next_load.lock() = Some(source.clone());
            mgr.refresh_session(&id).await.unwrap();
            assert_eq!(mgr.entries(&id, None).unwrap().len(), 5);
            assert_eq!(mgr.entries(&id, child.clone()).unwrap(), saved);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_imported_session_derives_delayed_child_input_like_direct_import() {
    for (kind, input, typed) in [
        ("read", json!({"file_path":"tests.rs"}), false),
        ("execute", json!({"command":"echo hello"}), false),
        ("read", json!({"file_path":"tests.rs"}), true),
        ("execute", json!({"command":"echo hello"}), true),
        ("other", json!({"path":"tests.rs"}), false),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let child = Some("child".to_owned());
        let mut source = cursor_subagent_updates();
        source.truncate(3);
        source[2].1["status"] = json!("in_progress");
        if typed {
            source[2].1["kind"] = json!(kind);
        }
        if kind == "execute" {
            source[2].1["title"] = json!("Run echo");
        }
        let agent = Arc::new(FakeAgent { load_updates: source.clone(), ..Default::default() });
        let mgr = manager(tmp.path(), agent.clone());
        let id = import_cursor_recording(&mgr, "parent");
        mgr.load_history(&id).await.unwrap();
        mgr.shutdown();
        drop(mgr);

        source
            .push(("child".into(), json!({"sessionUpdate":"tool_call_update", "toolCallId":"read", "rawInput":input})));
        let mgr = manager(tmp.path(), agent.clone());
        let cached = cache_cursor_child(&mgr, &id);
        let original = mgr.entries(&id, child.clone()).unwrap();
        let main = mgr.entries(&id, None).unwrap();
        for (key, value) in
            [("title", json!("Rewritten")), ("kind", json!("delete")), ("locations", json!([{"path":"other.rs"}]))]
        {
            let mut bad = source.clone();
            bad[2].1[key] = value;
            *agent.next_load.lock() = Some(bad);
            assert!(mgr.refresh_session(&id).await.is_err(), "{key}");
            assert_eq!(mgr.entries(&id, child.clone()).unwrap(), original);
            assert_eq!(mgr.entries(&id, None).unwrap(), main);
        }
        *agent.next_load.lock() = Some(source.clone());
        mgr.refresh_session(&id).await.unwrap();
        mgr.task(&id).unwrap().flush();
        let mid = mgr.entries(&id, child.clone()).unwrap();
        assert_eq!(*cached.lock(), mid);
        assert!(
            matches!(&mid[0], AgentEntry::Tool { kind: actual, locations, .. } if actual == kind && locations.len() == usize::from(kind == "read" && !typed))
        );
        mgr.shutdown();
        drop(mgr);

        source.push((
            "child".into(),
            json!({"sessionUpdate":"tool_call_update", "toolCallId":"read", "status":"completed"}),
        ));
        source.extend_from_slice(&cursor_subagent_updates()[3..]);
        source.extend([
            (
                "parent".into(),
                json!({"sessionUpdate":"user_message_chunk", "content":{"type":"text", "text":"earlier question"}}),
            ),
            ("parent".into(), agent_chunk("replayed history")),
        ]);
        let agent = Arc::new(FakeAgent { load_updates: source, ..Default::default() });
        let mgr = manager(tmp.path(), agent.clone());
        let cached = cache_cursor_child(&mgr, &id);
        mgr.refresh_session(&id).await.unwrap();
        mgr.task(&id).unwrap().flush();
        let final_child = mgr.entries(&id, child.clone()).unwrap();
        let final_main = mgr.entries(&id, None).unwrap();
        assert_eq!(*cached.lock(), final_child);
        assert_eq!((final_main.len(), final_child.len()), (5, 2));
        mgr.refresh_session(&id).await.unwrap();
        mgr.shutdown();
        drop(mgr);
        let mgr = manager(tmp.path(), agent.clone());
        let _down = ShutDown(&mgr);
        assert_eq!(mgr.entries(&id, child.clone()).unwrap(), final_child);
        mgr.refresh_session(&id).await.unwrap();
        assert_eq!(mgr.entries(&id, None).unwrap(), final_main);
        assert_eq!(mgr.entries(&id, child.clone()).unwrap(), final_child);

        let fresh = tempfile::tempdir().unwrap();
        let direct = manager(fresh.path(), agent);
        let _direct_down = ShutDown(&direct);
        let fresh_id = import_cursor_recording(&direct, "parent");
        direct.load_history(&fresh_id).await.unwrap();
        let mut expected = direct.entries(&fresh_id, child).unwrap();
        if let (
            AgentEntry::Tool { started_ms, ended_ms, .. },
            AgentEntry::Tool { started_ms: start, ended_ms: end, .. },
        ) = (&mut expected[0], &final_child[0])
        {
            *started_ms = *start;
            *ended_ms = *end;
        }
        assert_eq!(expected, final_child);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_imported_session_keeps_the_original_command_across_aliases() {
    for (first, alias) in [("command", "cmd"), ("cmd", "command")] {
        let tmp = tempfile::tempdir().unwrap();
        let child = Some("child".to_owned());
        let mut source = cursor_subagent_updates();
        source.truncate(3);
        source[2].1 = json!({"sessionUpdate":"tool_call", "toolCallId":"run", "title":"Run echo",
            "status":"in_progress", "rawInput":{(first):"echo original"}});
        let agent = Arc::new(FakeAgent { load_updates: source.clone(), ..Default::default() });
        let mgr = manager(tmp.path(), agent.clone());
        let id = import_cursor_recording(&mgr, "parent");
        mgr.load_history(&id).await.unwrap();
        mgr.shutdown();
        drop(mgr);

        let mgr = manager(tmp.path(), agent.clone());
        let main = mgr.entries(&id, None).unwrap();
        let saved = mgr.entries(&id, child.clone()).unwrap();
        let cached = cache_cursor_child(&mgr, &id);
        source.push((
            "child".into(),
            json!({"sessionUpdate":"tool_call_update", "toolCallId":"run",
            "status":"completed", "rawInput":{(alias):"echo changed"}}),
        ));
        source.extend_from_slice(&cursor_subagent_updates()[3..]);
        *agent.next_load.lock() = Some(source.clone());
        assert!(mgr.refresh_session(&id).await.is_err(), "{first} to {alias}");
        mgr.task(&id).unwrap().flush();
        assert_eq!(*cached.lock(), saved);
        assert_eq!(mgr.entries(&id, child.clone()).unwrap(), saved);
        assert_eq!(mgr.entries(&id, None).unwrap(), main);
        mgr.shutdown();
        drop(mgr);

        let disk: TaskFile = serde_json::from_slice(&std::fs::read(task_file(tmp.path(), &id)).unwrap()).unwrap();
        assert_eq!(disk.entries, main);
        assert_eq!(disk.subagents[0].entries, saved);
        let mgr = manager(tmp.path(), agent.clone());
        let _down = ShutDown(&mgr);
        assert_eq!(mgr.entries(&id, child.clone()).unwrap(), saved);
        source[3].1["rawInput"][alias] = json!("echo original");
        *agent.next_load.lock() = Some(source);
        mgr.refresh_session(&id).await.unwrap();
        let entries = mgr.entries(&id, child).unwrap();
        assert!(
            matches!(&entries[0], AgentEntry::Tool { status: AgentToolStatus::Completed, command: Some(command), raw_command: Some(raw), .. }
            if command == "echo original" && raw.as_str() == command)
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_imported_session_remembers_input_added_while_a_child_is_running() {
    let tmp = tempfile::tempdir().unwrap();
    let mut source = cursor_subagent_updates();
    source.truncate(3);
    source[2].1["status"] = json!("in_progress");
    source[2].1["kind"] = json!("execute");
    source[2].1["rawInput"] = json!({"command":"echo hello"});
    let agent = Arc::new(FakeAgent { load_updates: source.clone(), ..Default::default() });
    let mgr = manager(tmp.path(), agent.clone());
    let id = import_cursor_recording(&mgr, "parent");
    mgr.load_history(&id).await.unwrap();
    for input in [json!({"description":"Show greeting"}), json!({"path":"private-input.rs"})] {
        source
            .push(("child".into(), json!({"sessionUpdate":"tool_call_update", "toolCallId":"read", "rawInput":input})));
        *agent.next_load.lock() = Some(source.clone());
        mgr.refresh_session(&id).await.unwrap();
    }
    let child = Some("child".to_owned());
    let entries = mgr.entries(&id, child.clone()).unwrap();
    assert!(matches!(&entries[0], AgentEntry::Tool { description: Some(d), .. } if d == "Show greeting"));
    mgr.shutdown();
    drop(mgr);
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    let saved = mgr.entries(&id, child.clone()).unwrap();
    let mut bad = source.clone();
    bad[4].1["rawInput"]["path"] = json!("rewritten");
    *agent.next_load.lock() = Some(bad);
    assert!(mgr.refresh_session(&id).await.is_err());
    assert_eq!(mgr.entries(&id, child).unwrap(), saved);
    *agent.next_load.lock() = Some(source);
    mgr.refresh_session(&id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_imported_session_completes_parallel_child_tools_in_either_order() {
    for restart in [false, true] {
        for order in [["read", "list"], ["list", "read"]] {
            let tmp = tempfile::tempdir().unwrap();
            let child = Some("child".to_owned());
            let mut mid = cursor_subagent_updates();
            mid.truncate(3);
            mid[2].1["status"] = json!("in_progress");
            mid[2].1["rawInput"] = json!({"path":"tests.rs"});
            let initial = mid.clone();
            mid.push((
                "child".into(),
                json!({"sessionUpdate":"tool_call", "toolCallId":"list", "title":"List files", "status":"in_progress"}),
            ));
            let mut full = mid.clone();
            for tool in order {
                full.push((
                    "child".into(),
                    json!({"sessionUpdate":"tool_call_update", "toolCallId":tool, "status":"completed",
                    "content":[{"type":"content", "content":{"type":"text", "text":tool}}]}),
                ));
            }
            full.extend_from_slice(&cursor_subagent_updates()[3..]);
            full.extend([
                (
                    "parent".into(),
                    json!({"sessionUpdate":"user_message_chunk", "content":{"type":"text", "text":"earlier question"}}),
                ),
                ("parent".into(), agent_chunk("replayed history")),
            ]);
            let agent = Arc::new(FakeAgent { load_updates: full.clone(), ..Default::default() });
            let mut mgr = manager(tmp.path(), agent.clone());
            let id = import_cursor_recording(&mgr, "parent");
            *agent.next_load.lock() = Some(initial);
            mgr.load_history(&id).await.unwrap();
            *agent.next_load.lock() = Some(mid);
            mgr.refresh_session(&id).await.unwrap();
            assert_eq!(mgr.entries(&id, child.clone()).unwrap().len(), 2);
            if restart {
                mgr.shutdown();
                drop(mgr);
                mgr = manager(tmp.path(), agent.clone());
            }
            let before = mgr.entries(&id, child.clone()).unwrap();
            let main = mgr.entries(&id, None).unwrap();
            let mut changed = full.clone();
            changed[2].1["rawInput"] = json!({"path":"different.rs"});
            let mut duplicate = full.clone();
            duplicate.insert(3, full[2].clone());
            for invalid in [changed, duplicate] {
                *agent.next_load.lock() = Some(invalid);
                assert!(mgr.refresh_session(&id).await.is_err());
                assert_eq!(mgr.entries(&id, child.clone()).unwrap(), before);
                assert_eq!(mgr.entries(&id, None).unwrap(), main);
            }
            let cached = cache_cursor_child(&mgr, &id);
            mgr.refresh_session(&id).await.unwrap();
            mgr.task(&id).unwrap().flush();
            let main = mgr.entries(&id, None).unwrap();
            let entries = mgr.entries(&id, child.clone()).unwrap();
            assert_eq!(*cached.lock(), entries);
            assert_eq!((main.len(), entries.len()), (5, 3));
            assert!(
                matches!(&main[0], AgentEntry::Subagent { status: AgentSubagentStatus::Done, tools: 2, activity: Some(title), .. } if title == "List files")
            );
            for (entry, expected) in entries.iter().zip(["read", "list"]) {
                assert!(
                    matches!(entry, AgentEntry::Tool { id, status: AgentToolStatus::Completed, output: Some(output), .. } if id == expected && output == expected)
                );
            }
            let mut rewrite = full;
            rewrite[4].1["content"][0]["content"]["text"] = json!("other result");
            *agent.next_load.lock() = Some(rewrite);
            assert!(mgr.refresh_session(&id).await.is_err());
            mgr.refresh_session(&id).await.unwrap();
            assert_eq!(mgr.entries(&id, child.clone()).unwrap(), entries);
            mgr.shutdown();
            drop(mgr);
            let restored = manager(tmp.path(), agent);
            let _down = ShutDown(&restored);
            restored.refresh_session(&id).await.unwrap();
            assert_eq!(restored.entries(&id, None).unwrap(), main);
            assert_eq!(restored.entries(&id, child).unwrap(), entries);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_imported_session_keeps_complete_turns_after_interrupted_tools() {
    for append in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let agent = Arc::new(FakeAgent::default());
        let mgr = manager(tmp.path(), agent.clone());
        plant_claude_session(&mgr, tmp.path(), NATIVE_SOURCE);
        let id = mgr.import_session("claude", NATIVE_SOURCE).unwrap().id;
        let question = |text: &str| json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":text}});
        let mut updates = vec![
            question("First"),
            agent_chunk("Answer"),
            question("Check file"),
            json!({"sessionUpdate":"tool_call","toolCallId":"read","title":"Read","status":"in_progress"}),
            question("Next question"),
            agent_chunk("Later complete reply"),
        ];
        *agent.recording.lock() = Some(if append { updates[..2].to_vec() } else { updates.clone() });
        mgr.load_history(&id).await.unwrap();
        assert_eq!(mgr.entries(&id, None).unwrap().len(), if append { 2 } else { 6 });
        mgr.shutdown();
        drop(mgr);
        let mgr = manager(tmp.path(), agent.clone());
        if append {
            updates.extend([
                question("Still writing"),
                json!({"sessionUpdate":"tool_call","toolCallId":"pending","title":"Read","status":"in_progress"}),
            ]);
        }
        *agent.recording.lock() = Some(updates);
        mgr.refresh_session(&id).await.unwrap();
        mgr.refresh_session(&id).await.unwrap();
        mgr.shutdown();
        drop(mgr);
        let restored = manager(tmp.path(), agent);
        let _down = ShutDown(&restored);
        let entries = restored.entries(&id, None).unwrap();
        assert_eq!(entries.len(), 6);
        assert!(matches!(&entries[3], AgentEntry::Tool { status: AgentToolStatus::Failed, .. }));
        assert!(matches!(&entries[5], AgentEntry::Agent { text, .. } if text == "Later complete reply"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_imported_session_persists_child_only_growth() {
    for legacy in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let mut updates = cursor_subagent_updates();
        updates.insert(
            2,
            (
                "child".into(),
                json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"Find tests"}}),
            ),
        );
        let mut initial = updates.clone();
        initial.remove(4);
        if legacy {
            initial.remove(2);
        }
        let mgr = manager(tmp.path(), Arc::new(FakeAgent { load_updates: initial, ..Default::default() }));
        let id = import_cursor_recording(&mgr, "parent");
        mgr.load_history(&id).await.unwrap();
        let child = Some("child".to_string());
        assert_eq!(mgr.entries(&id, child.clone()).unwrap().len(), if legacy { 1 } else { 2 });
        mgr.refresh_session(&id).await.unwrap();
        let main = mgr.entries(&id, None).unwrap();
        mgr.shutdown();
        drop(mgr);
        let mgr = manager(tmp.path(), Arc::new(FakeAgent { load_updates: updates, ..Default::default() }));
        let received = Arc::new(AtomicBool::default());
        let seen = received.clone();
        mgr.subscribe_as(
            "main",
            Arc::new(move |event| {
                if let AgentEvent::Entry { subagent: Some(id), index: 2, entry: AgentEntry::Agent { text, .. }, .. } =
                    event
                    && id == "child"
                    && text == "Found tests.rs"
                {
                    seen.store(true, Ordering::SeqCst);
                }
            }),
        );
        mgr.refresh_session(&id).await.unwrap();
        mgr.task(&id).unwrap().flush();
        assert!(received.load(Ordering::SeqCst));
        mgr.refresh_session(&id).await.unwrap();
        mgr.shutdown();
        drop(mgr);
        let restored = manager(tmp.path(), Arc::default());
        let _down = ShutDown(&restored);
        assert_eq!(restored.entries(&id, None).unwrap(), main);
        let entries = restored.entries(&id, child).unwrap();
        assert!(matches!(&entries[0], AgentEntry::User { text, .. } if text == "Find tests"));
        check_cursor_child(&entries[1..]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_imported_session_completes_an_initial_partial_tool_after_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    plant_claude_session(&mgr, tmp.path(), NATIVE_SOURCE);
    let id = mgr.import_session("claude", NATIVE_SOURCE).unwrap().id;
    let mut updates = vec![
        json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"Check file"}}),
        json!({"sessionUpdate":"tool_call","toolCallId":"read","title":"Read","status":"in_progress"}),
    ];
    *agent.recording.lock() = Some(updates.clone());
    mgr.load_history(&id).await.unwrap();
    assert_eq!(mgr.entries(&id, None).unwrap().len(), 1);
    mgr.shutdown();
    drop(mgr);
    updates.extend([
        json!({"sessionUpdate":"tool_call_update","toolCallId":"read","status":"completed"}),
        agent_chunk("File checked"),
    ]);
    *agent.recording.lock() = Some(updates);
    let restored = manager(tmp.path(), agent);
    let _down = ShutDown(&restored);
    restored.refresh_session(&id).await.unwrap();
    let entries = restored.entries(&id, None).unwrap();
    assert_eq!(entries.len(), 3);
    assert!(matches!(&entries[1], AgentEntry::Tool { status: AgentToolStatus::Completed, .. }));
    assert!(matches!(&entries[2], AgentEntry::Agent { text, .. } if text == "File checked"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_imported_answer_stays_after_a_tool_recorded_without_its_end() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    plant_claude_session(&mgr, tmp.path(), NATIVE_SOURCE);
    let id = mgr.import_session("claude", NATIVE_SOURCE).unwrap().id;
    let user = |text: &str| json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":text}});
    let mut updates = vec![
        user("Check file"),
        json!({"sessionUpdate":"tool_call","toolCallId":"read","title":"Read"}),
        agent_chunk("File checked"),
    ];
    *agent.recording.lock() = Some(updates.clone());
    mgr.load_history(&id).await.unwrap();
    let imported = mgr.entries(&id, None).unwrap();
    assert_eq!(imported.len(), 3);
    assert!(matches!(&imported[2], AgentEntry::Agent { text, .. } if text == "File checked"));
    updates.extend([user("And now?"), agent_chunk("Still fine")]);
    *agent.recording.lock() = Some(updates);
    mgr.refresh_session(&id).await.unwrap();
    let entries = mgr.entries(&id, None).unwrap();
    assert_eq!(entries[..3], imported[..]);
    assert!(matches!(&entries[4], AgentEntry::Agent { text, .. } if text == "Still fine"));
}

#[test]
fn refresh_imported_session_only_completes_the_same_legacy_tool() {
    let mut old = Conversation::default();
    let call = json!({"sessionUpdate":"tool_call", "toolCallId":"read", "title":"Read", "status":"in_progress"});
    old.apply_replayed(None, &call, 1.0);
    old.end_turn(None, &HashSet::new());
    for (id, title, valid) in [("read", "Read", true), ("other", "Read", false), ("read", "Write", false)] {
        let mut replay = Conversation::default();
        let completed = json!({"sessionUpdate":"tool_call", "toolCallId":id, "title":title, "status":"completed"});
        replay.apply_replayed(None, &completed, 2.0);
        assert_eq!(replay.recording_changes(&old).is_some(), valid);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_imported_session_detects_legacy_local_turn_before_opening_history() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    plant_claude_session(&mgr, tmp.path(), NATIVE_SOURCE);
    let id = mgr.import_session("claude", NATIVE_SOURCE).unwrap().id;
    mgr.load_history(&id).await.unwrap();
    mgr.prompt(&id, text("again"), false).await.unwrap();
    wait_for(&mgr, &id, AgentStatus::Ready).await;
    mgr.shutdown();
    drop(mgr);
    let path = task_file(tmp.path(), &id);
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    saved["task"].as_object_mut().unwrap().remove("imported");
    saved.as_object_mut().unwrap().remove("turns");
    std::fs::write(path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let restored = manager(tmp.path(), Arc::default());
    let _down = ShutDown(&restored);
    assert!(!restored.task_snapshot(&id).unwrap().imported);
    assert!(!restored.task(&id).unwrap().state.lock().history.is_loaded());
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_imported_session_cannot_publish_after_deletion() {
    for loading in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let agent = Arc::new(FakeAgent::default());
        let mgr = manager(tmp.path(), agent.clone());
        let _down = ShutDown(&mgr);
        plant_claude_session(&mgr, tmp.path(), NATIVE_SOURCE);
        let id = mgr.import_session("claude", NATIVE_SOURCE).unwrap().id;
        mgr.load_history(&id).await.unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        mgr.subscribe_as(
            "main",
            Arc::new(move |e| match e {
                AgentEvent::Task { .. } => sink.lock().push("task"),
                AgentEvent::Removed { .. } => sink.lock().push("removed"),
                _ => {}
            }),
        );
        let task = mgr.task(&id).unwrap();
        let mut first = Box::pin(mgr.refresh_session(&id));
        let (release, gate) = std::sync::mpsc::channel();
        let guard = if loading {
            *agent.load_gate.lock() = Some(gate);
            tokio::select! {
                _ = &mut first => panic!("unexpected load result"),
                _ = wait_for_session_open_attempts(&agent, "session/load", 2) => {}
            }
            None
        } else {
            Some(task.connecting.lock().await)
        };
        let mut queued = Box::pin(mgr.refresh_session(&id));
        tokio::select! { biased; _ = &mut queued => panic!("expected to wait for connection"), _ = std::future::ready(()) => {} }
        mgr.delete(&id, None, false).await.unwrap();
        drop(guard);
        if loading {
            let (cancelled, confirmed) = tokio::sync::oneshot::channel();
            release.send(LoadResponse::Cancel(cancelled)).unwrap();
            tokio::time::timeout(Duration::from_secs(10), confirmed).await.unwrap().unwrap();
            assert!(first.await.is_err());
        }
        assert!(queued.await.is_err());
        assert!(!task_file(tmp.path(), &id).exists());
        assert_eq!(&*events.lock(), &["removed"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_imported_session_excludes_local_comparisons_on_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    let prepared = NewAgentTask {
        prompt: text("compare"),
        provider: "claude".into(),
        isolation: Isolation::Local,
        idle: true,
        ..Default::default()
    };
    let attempt = mgr.create_with_meta(prepared, Some("A".into()), None, Some("pair".into())).await.unwrap();
    let id = &attempt.id;
    mgr.prompt(id, text("again"), false).await.unwrap();
    wait_for(&mgr, id, AgentStatus::Ready).await;
    mgr.shutdown();
    let path = task_file(tmp.path(), id);
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["task"]["imported"], false);
    saved["task"].as_object_mut().unwrap().remove("imported");
    std::fs::write(path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let restored = manager(tmp.path(), Arc::default());
    let _down = ShutDown(&restored);
    assert!(!restored.task_snapshot(id).unwrap().imported);
}
