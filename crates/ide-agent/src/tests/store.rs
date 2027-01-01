use super::{
    FakeAgent, ShutDown, idle_task, manager, manager_at, saved_task, saved_title, saves, shut_down, task_file,
    task_file_copies, wait_for,
};
use crate::acp::openidea::LIMITS_UPDATE;
use crate::model::{
    AgentConfigChoice, AgentConfigVia, AgentCost, AgentEntry, AgentEvent, AgentLimit, AgentStatus, Isolation,
    NewAgentTask,
};
use crate::task::Task;
use crate::task::cancel::TURN_GRACE;
use crate::task::client::Client;
use crate::task::store::History;
#[cfg(target_os = "macos")]
use crate::task::store::save::write_file;
use crate::task::store::save::{FILE_WRITES, SAVE_DELAY};
use crate::task::stream::FLUSH_DELAY;
use crate::tests::turn::questions::text;
use ide_jsonrpc::Handler;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn text_the_agent_sends_before_the_prompt_is_not_part_of_the_reply() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    *agent.startup_notice.lock() = Some("pi v1.5.2\n---\n## Context\n- AGENTS.md\n".into());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            prompt: text("again"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let replies: Vec<String> = mgr
        .entries(&task.id, None)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e {
            AgentEntry::Agent { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(replies.last().map(String::as_str), Some("second turn"));
    assert!(replies.iter().any(|t| t.starts_with("pi v1.5.2")));
    shut_down(&mgr, &agent).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ephemeral_task_drops_text_sent_before_the_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    *agent.startup_notice.lock() = Some("pi v1.8.0\n---\n## Context\n- AGENTS.md\n".into());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            prompt: text("silent"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ephemeral: true,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let replies: Vec<String> = mgr
        .entries(&task.id, None)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e {
            AgentEntry::Agent { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert!(replies.is_empty(), "expected no reply when prompt produced nothing, got {replies:?}");
    shut_down(&mgr, &agent).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_runs_asks_for_permission_and_survives_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let events = Arc::new(Mutex::new(Vec::<AgentEvent>::new()));
    let sink = events.clone();
    mgr.subscribe_as("", Arc::new(move |e| sink.lock().push(e)));

    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("Fix the lexer\nmore detail"),
            provider: "claude".into(),
            config: vec![AgentConfigChoice { id: "model".into(), value: "small".into() }],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(task.title, "Fix the lexer");
    assert_ne!(mgr.task(&task.id).unwrap().state.lock().task.status, AgentStatus::Ready, "a new task is not settled");
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;

    let permission = mgr
        .entries(&task.id, None)
        .unwrap()
        .iter()
        .find_map(|e| match e {
            AgentEntry::Permission { id, .. } => Some(*id),
            _ => None,
        })
        .unwrap();
    mgr.respond(&task.id, permission, Some("yes".into())).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;

    let entries = mgr.entries(&task.id, None).unwrap();
    let kinds: Vec<String> = entries
        .iter()
        .map(|e| match e {
            AgentEntry::User { text, .. } | AgentEntry::Agent { text, .. } => text.clone(),
            AgentEntry::Tool { title, .. } => title.clone(),
            AgentEntry::Permission { chosen, .. } => format!("permission: {}", chosen.clone().unwrap_or_default()),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(kinds, ["Fix the lexer\nmore detail", "Hi", "Edit a.rs", "permission: Allow", "chose yes"]);
    assert!(
        agent.calls.lock().contains(&"session/set_config_option \"small\"".to_owned()),
        "switched to the chosen model"
    );
    {
        let t = mgr.task(&task.id).unwrap().state.lock().task.clone();
        assert_eq!(t.model.as_deref(), Some("small"));
        let modes = t.config.iter().find(|o| o.id == "mode").unwrap();
        assert_eq!((modes.via, modes.current.as_deref()), (AgentConfigVia::Mode, Some("ask")));
        assert_eq!(t.commands.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["review"]);
        assert_eq!(t.usage.as_ref().map(|u| (u.used, u.size)), Some((50, 1000)));
        assert_eq!(
            t.usage.as_ref().and_then(|u| u.cost.clone()),
            Some(Box::new(AgentCost { amount: 0.25, currency: "USD".into() }))
        );
        assert_eq!(t.title, "Lexer fix", "the agent's title replaces the prompt's first line");
    }
    mgr.set_config(&task.id, "mode", "code".into()).await.unwrap();
    assert!(agent.calls.lock().contains(&"session/set_mode \"code\"".to_owned()));
    assert!(mgr.set_config(&task.id, "mode", "nope".into()).await.is_err());

    tokio::time::sleep(FLUSH_DELAY * 3).await;
    {
        let events = events.lock();
        assert!(
            events.iter().any(|e| matches!(e, AgentEvent::Task { task } if task.status == AgentStatus::NeedsInput))
        );
        let limits = events.iter().find_map(|e| match e {
            AgentEvent::Limits { provider, limits } => Some((provider.as_str(), limits.clone())),
            _ => None,
        });
        assert_eq!(
            limits,
            Some((
                task.provider.as_str(),
                vec![AgentLimit { window: "five_hour".into(), used_percent: 19.0, resets_ms: Some(5000.0) }]
            )),
            "an agent's usage limits are its provider's"
        );
        let last_entry = events.iter().rev().find_map(|e| match e {
            AgentEvent::Entry { index, entry, .. } if !matches!(entry, AgentEntry::User { .. }) => {
                Some((*index, entry.clone()))
            }
            _ => None,
        });
        assert!(
            matches!(&last_entry, Some((4, AgentEntry::Agent { text, sent_ms: Some(_) })) if text == "chose yes"),
            "{last_entry:?}"
        );
        // The turn's end is recorded on the message that started it.
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::Entry { index: 0, entry: AgentEntry::User { sent_ms: Some(_), done_ms: Some(_), .. }, .. }
        )));
    }
    let providers = mgr.providers();
    let claude = providers.iter().find(|p| p.id == "claude").unwrap();
    assert_eq!(claude.commands.len(), 1);

    // A new manager (IDE restart) finds the task and resumes its session without duplicating history.
    mgr.shutdown();
    let agent2 = Arc::new(FakeAgent::default());
    let mgr2 = manager(tmp.path(), agent2.clone());
    assert_eq!(mgr2.entries(&task.id, None).unwrap().len(), 5);
    assert_eq!(mgr2.task(&task.id).unwrap().state.lock().task.title, "Lexer fix");
    mgr2.prompt(&task.id, text("again"), false).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    wait_for(&mgr2, &task.id, AgentStatus::Ready).await;
    let entries = mgr2.entries(&task.id, None).unwrap();
    assert_eq!(entries.len(), 7);
    assert!(
        matches!(&entries[6], AgentEntry::Agent { text, sent_ms: Some(_) } if text == "second turn"),
        "{:?}",
        entries[6]
    );
    assert!(agent2.calls.lock().contains(&"session/load".to_owned()));
    // The chosen settings are re-applied to the reloaded session.
    let calls = agent2.calls.lock().clone();
    assert!(calls.contains(&"session/set_mode \"code\"".to_owned()), "{calls:?}");
}

/// A window told the task is Ready already has the transcript as the turn left it, its end included.
#[tokio::test(flavor = "multi_thread")]
async fn a_finished_turn_records_its_end_before_the_task_is_ready() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let _shut_down = ShutDown(&mgr);
    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let sink = order.clone();
    mgr.subscribe_as(
        "",
        Arc::new(move |event| match event {
            AgentEvent::Entry { entry: AgentEntry::User { done_ms: Some(_), .. }, .. } => sink.lock().push("end"),
            AgentEvent::Task { task } if task.status == AgentStatus::Ready => sink.lock().push("ready"),
            _ => {}
        }),
    );
    let task = mgr
        .create(NewAgentTask {
            prompt: text("again"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    // The state turns Ready before the task file is saved and the Ready event goes out.
    for _ in 0..500 {
        if order.lock().contains(&"ready") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let order = order.lock().clone();
    let at = |what| order.iter().position(|e| *e == what);
    assert!(at("end").is_some() && at("end") < at("ready"), "{order:?}");
}

/// A turn does not rewrite the whole task file for every step it goes through, and where the
/// task stops for the user (a question, the end) the file already holds everything, as the
/// window that was told finds it.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_saves_the_task_file_once_per_stop() {
    struct Stop {
        status: AgentStatus,
        saves: u32,
        file: Option<(Value, usize)>,
    }
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let _shut_down = ShutDown(&mgr);
    let stops = Arc::new(Mutex::new(Vec::<Stop>::new()));
    let (sink, dir) = (stops.clone(), tmp.path().to_path_buf());
    mgr.subscribe_as(
        "",
        Arc::new(move |event| {
            if let AgentEvent::Task { task } = event
                && matches!(task.status, AgentStatus::NeedsInput | AgentStatus::Ready)
            {
                let path = task_file(&dir, &task.id);
                sink.lock().push(Stop { status: task.status, saves: saves(&path), file: saved_task(&path) });
            }
        }),
    );
    let task = mgr
        .create(NewAgentTask {
            prompt: text("Fix the lexer"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    // The first time the task stopped as `status` after the `from`th stop: what its file held then.
    let stopped = |status: AgentStatus, from: usize| {
        let stops = stops.clone();
        async move {
            for _ in 0..500 {
                if let Some(stop) = stops.lock().iter().skip(from).find(|s| s.status == status) {
                    return (stop.saves, stop.file.clone());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("the task never stopped as {status:?}");
        }
    };
    let status = |s: AgentStatus| serde_json::to_value(s).unwrap();

    let (first_turn, asked) = stopped(AgentStatus::NeedsInput, 0).await;
    // The user's message, "Hi", the edit and the pending permission are all in the file.
    assert_eq!(asked, Some((status(AgentStatus::NeedsInput), 4)));

    let permission = mgr
        .entries(&task.id, None)
        .unwrap()
        .iter()
        .find_map(|e| match e {
            AgentEntry::Permission { id, .. } => Some(*id),
            _ => None,
        })
        .unwrap();
    let seen = stops.lock().len();
    mgr.respond(&task.id, permission, Some("yes".into())).unwrap();
    let (ready_at, ready) = stopped(AgentStatus::Ready, seen).await;
    assert_eq!(ready, Some((status(AgentStatus::Ready), 5)));
    let answered = ready_at - first_turn;

    let seen = stops.lock().len();
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    let (again_at, again) = stopped(AgentStatus::Ready, seen).await;
    assert_eq!(again, Some((status(AgentStatus::Ready), 7)));
    let second_turn = again_at - ready_at;
    eprintln!(
        "task file saves: {first_turn} to the first question, {answered} to answer it and finish, {second_turn} for a second turn"
    );
    assert!(
        first_turn <= 4 && answered <= 2 && second_turn <= 3,
        "task file saves: {first_turn} to the first question (4 or fewer), {answered} to answer it and finish (2 or fewer), {second_turn} for a second turn (3 or fewer)"
    );
}

/// A reader of the task's state waits only for a copy of it, not for the whole transcript to
/// be turned into JSON and written.
#[tokio::test(flavor = "multi_thread")]
async fn saving_a_large_task_does_not_hold_up_readers() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let task = mgr
        .create(NewAgentTask {
            prompt: text("again"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let handle = mgr.task(&task.id).unwrap();
    let path = task_file(tmp.path(), &task.id);
    for i in 0..24 {
        let text = format!("output {i}: \"quoted\"\n").repeat(40_000);
        handle.state.lock().history.conversation.main.push(AgentEntry::Agent { text, sent_ms: None });
    }
    let entries = handle.state.lock().history.conversation.main.entries.clone();
    let started = std::time::Instant::now();
    let json = serde_json::to_vec(&entries).unwrap();
    let serialising = started.elapsed();
    eprintln!("large task: {} MB of JSON, {serialising:?} to serialise", json.len() >> 20);

    // The longest wait for the state lock while a save runs: the best of a few saves, so a
    // reader that was descheduled once does not fail the test.
    let mut waits = Vec::new();
    for _ in 0..3 {
        let writes = saves(&path);
        let stop = Arc::new(AtomicBool::new(false));
        let reader = {
            let (handle, stop) = (handle.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut longest = Duration::ZERO;
                while !stop.load(Ordering::Acquire) {
                    let asked = std::time::Instant::now();
                    drop(handle.state.lock());
                    longest = longest.max(asked.elapsed());
                    std::thread::sleep(Duration::from_micros(200));
                }
                longest
            })
        };
        handle.persist();
        while saves(&path) == writes {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        stop.store(true, Ordering::Release);
        waits.push(reader.join().unwrap());
    }
    let shortest = waits.iter().min().copied().unwrap();
    eprintln!("longest wait for the state lock while saving: {waits:?}");
    assert!(shortest * 3 < serialising, "readers waited {shortest:?} while the task was saved ({serialising:?})");
    mgr.shutdown();
}

/// Changes asked for in a burst are written once, as the latest state, and no older state is
/// written after it.
#[tokio::test(flavor = "multi_thread")]
async fn saves_asked_for_in_a_burst_write_the_latest_state_once() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let task = idle_task(&mgr, "first").await;
    let handle = mgr.task(&task.id).unwrap();
    let path = task_file(tmp.path(), &task.id);
    let before = saves(&path);
    for i in 0..50 {
        handle.state.lock().task.title = format!("title {i}");
        handle.persist_soon();
    }
    for _ in 0..500 {
        if saved_title(&path).as_deref() == Some("title 49") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(saved_title(&path).as_deref(), Some("title 49"));
    tokio::time::sleep(SAVE_DELAY * 2).await;
    assert_eq!(saved_title(&path).as_deref(), Some("title 49"), "an older state was written back");
    let written = saves(&path) - before;
    mgr.shutdown();
    assert!(written <= 2, "50 changes in a burst were saved {written} times");
}

/// Two threads report a task at the same time: the views get the newer state last, as they keep the last one.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_state_never_reaches_the_views_after_a_newer_one() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let task = idle_task(&mgr, "task").await;
    let handle = mgr.task(&task.id).unwrap();
    let (seen, first) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicBool::new(true)));
    let (reached, in_sink) = std::sync::mpsc::channel();
    let (go_on, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(held);
    let sink = seen.clone();
    mgr.subscribe_as(
        "view",
        Arc::new(move |event| {
            let AgentEvent::Task { task } = event else { return };
            if first.swap(false, Ordering::AcqRel) {
                reached.send(()).unwrap();
                // Until the newer state has arrived, or long enough for it to have done so.
                let _ = held.lock().recv_timeout(Duration::from_millis(500));
            }
            sink.lock().push(task.title);
        }),
    );
    let set = |title: &str| {
        handle.state.lock().task.title = title.into();
        let handle = handle.clone();
        std::thread::spawn(move || handle.emit_task())
    };
    let older = set("older");
    in_sink.recv().unwrap();
    let newer = set("newer");
    newer.join().unwrap();
    let _ = go_on.send(());
    older.join().unwrap();
    assert_eq!(*seen.lock(), ["older", "newer"]);
}

/// Saves of one task from several threads, whether they wait or not, never put an older
/// state back over a newer one, and saves of other tasks never mix in.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_saves_keep_the_newest_state_of_each_task() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let mut tasks = Vec::new();
    for name in ["alpha", "beta"] {
        let task = idle_task(&mgr, name).await;
        let handle = mgr.task(&task.id).unwrap();
        // Long enough that a save takes a while between the copy and the write.
        handle
            .state
            .lock()
            .history
            .conversation
            .main
            .push(AgentEntry::Agent { text: "text ".repeat(60_000), sent_ms: None });
        tasks.push((name, handle, task_file(tmp.path(), &task.id)));
    }
    // "<name> <n>", n growing with every change made under the state lock.
    let change = |name: &str, handle: &Task, n: &AtomicU64| {
        let mut s = handle.state.lock();
        s.task.title = format!("{name} {}", n.fetch_add(1, Ordering::AcqRel) + 1);
    };
    let stop = Arc::new(AtomicBool::new(false));
    let mut watchers = Vec::new();
    let mut writers = Vec::new();
    for (name, handle, path) in &tasks {
        let counter = Arc::new(AtomicU64::new(0));
        for pace in 0..2 {
            let (name, handle, counter) = (*name, handle.clone(), counter.clone());
            writers.push(std::thread::spawn(move || {
                for i in 0..40 {
                    change(name, &handle, &counter);
                    if (i + pace) % 2 == 0 {
                        handle.persist();
                    } else {
                        handle.persist_soon();
                    }
                }
            }));
        }
        let (name, path, stop) = (*name, path.clone(), stop.clone());
        watchers.push(std::thread::spawn(move || {
            let mut newest = 0;
            while !stop.load(Ordering::Acquire) {
                if let Some(title) = saved_title(&path) {
                    // Nothing was saved yet but the task's name, before the first change.
                    let n: u64 = match title.strip_prefix(&format!("{name} ")) {
                        Some(n) => n.parse().unwrap(),
                        None => {
                            assert_eq!(title, name, "another task's state");
                            0
                        }
                    };
                    assert!(n >= newest, "{name}: state {n} was written after state {newest}");
                    newest = n;
                }
                std::thread::sleep(Duration::from_micros(100));
            }
        }));
    }
    for writer in writers {
        writer.join().unwrap();
    }
    for (_, handle, _) in &tasks {
        handle.persist();
    }
    stop.store(true, Ordering::Release);
    for watcher in watchers {
        watcher.join().unwrap();
    }
    tokio::time::sleep(SAVE_DELAY * 2).await;
    for (name, handle, path) in &tasks {
        let title = handle.state.lock().task.title.clone();
        assert_eq!(title, format!("{name} 80"));
        assert_eq!(saved_title(path), Some(title));
    }
    mgr.shutdown();
}

/// What was asked to be saved soon is written when the manager shuts down, and a task that
/// is deleted meanwhile stays deleted.
#[tokio::test]
async fn shutdown_writes_the_saves_still_waiting_and_a_delete_drops_them() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let kept = idle_task(&mgr, "kept").await;
    let gone = idle_task(&mgr, "gone").await;
    let (kept_path, gone_path) = (task_file(tmp.path(), &kept.id), task_file(tmp.path(), &gone.id));
    for id in [&kept.id, &gone.id] {
        let handle = mgr.task(id).unwrap();
        handle.state.lock().task.title = "renamed".into();
        handle.persist_soon();
    }
    // This runtime runs one thing at a time and nothing has yielded to it: the saves wait.
    assert_eq!(saved_title(&kept_path).as_deref(), Some("kept"));
    mgr.delete(&gone.id, None, false).await.unwrap();
    mgr.shutdown();
    assert_eq!(saved_title(&kept_path).as_deref(), Some("renamed"), "shutdown left the task unsaved");

    let restored = manager(tmp.path(), Arc::new(FakeAgent::default()));
    assert_eq!(restored.task(&kept.id).unwrap().state.lock().task.title, "renamed");
    assert!(restored.task(&gone.id).is_err());
    tokio::time::sleep(SAVE_DELAY * 2).await;
    assert!(!gone_path.exists(), "the save that was waiting brought the deleted task back");
    assert_eq!(saved_title(&kept_path).as_deref(), Some("renamed"));
}

/// Closing a project with many restored/archived tasks must not rewrite tasks that never changed.
#[tokio::test]
async fn shutdown_skips_rewriting_untouched_restored_tasks() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let untouched = idle_task(&mgr, "untouched").await;
    let archived = idle_task(&mgr, "archived").await;
    mgr.archive(&archived.id).unwrap();
    let dirty = idle_task(&mgr, "dirty").await;
    mgr.shutdown();

    let (untouched_path, archived_path, dirty_path) =
        (task_file(tmp.path(), &untouched.id), task_file(tmp.path(), &archived.id), task_file(tmp.path(), &dirty.id));
    let restored = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let before_untouched = FILE_WRITES.lock().get(&untouched_path).copied().unwrap_or(0);
    let before_archived = FILE_WRITES.lock().get(&archived_path).copied().unwrap_or(0);
    let before_dirty = FILE_WRITES.lock().get(&dirty_path).copied().unwrap_or(0);

    let dirty_handle = restored.task(&dirty.id).unwrap();
    dirty_handle.state.lock().task.title = "updated".into();
    dirty_handle.persist_soon();

    restored.shutdown();

    assert_eq!(
        FILE_WRITES.lock().get(&untouched_path).copied().unwrap_or(0),
        before_untouched,
        "untouched task should not be rewritten on shutdown"
    );
    assert_eq!(
        FILE_WRITES.lock().get(&archived_path).copied().unwrap_or(0),
        before_archived,
        "archived task should not be rewritten on shutdown"
    );
    assert!(
        FILE_WRITES.lock().get(&dirty_path).copied().unwrap_or(0) > before_dirty,
        "pending persist_soon task must still be flushed on shutdown"
    );
    assert_eq!(saved_title(&dirty_path).as_deref(), Some("updated"));
}

/// Subagent progress must not clone or rewrite the whole task on every tick; a later
/// explicit save still writes the latest subagent state.
#[tokio::test(flavor = "multi_thread")]
async fn subagent_updates_do_not_clone_or_rewrite_the_full_task() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let task = idle_task(&mgr, "subagent persist").await;
    let handle = mgr.task(&task.id).unwrap();
    let path = task_file(tmp.path(), &task.id);
    handle
        .state
        .lock()
        .history
        .conversation
        .main
        .push(AgentEntry::Agent { text: "transcript ".repeat(20_000), sent_ms: None });
    handle.persist();
    let writes = saves(&path);
    let copies = task_file_copies(&task.id);
    handle.on_update(
        None,
        &json!({"sessionUpdate": "subagent_update", "sessionId": "c1", "title": "Explore",
            "state": {"state": "running"}}),
    );
    handle.on_update(
        Some("c1"),
        &json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "working"}}),
    );
    for i in 0..40 {
        handle.on_update(
            None,
            &json!({"sessionUpdate": "subagent_update", "sessionId": "c1",
                "description": format!("tick {i}"), "state": {"state": "running"}}),
        );
    }
    tokio::time::sleep(SAVE_DELAY * 2).await;
    assert_eq!(saves(&path), writes, "subagent ticks rewrote the whole task file");
    assert_eq!(task_file_copies(&task.id), copies, "subagent ticks cloned the whole task");
    let restored = History::read(&path);
    let card = restored.conversation.main.entries.iter().find_map(|e| match e {
        AgentEntry::Subagent { id, description, .. } if id == "c1" => description.clone(),
        _ => None,
    });
    assert_eq!(card.as_deref(), Some("tick 39"));
    assert!(matches!(
        &restored.conversation.saved_subagents().into_iter().find(|s| s.id == "c1").unwrap().entries[0],
        AgentEntry::Agent { text, sent_ms: Some(_) } if text == "working"
    ));
    handle.persist();
    let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let card =
        saved["entries"].as_array().unwrap().iter().find(|e| e["type"] == "subagent" && e["id"] == "c1").unwrap();
    assert_eq!(card["description"], "tick 39");
    let sub = saved["subagents"].as_array().unwrap().iter().find(|s| s["id"] == "c1").unwrap();
    assert_eq!(sub["entries"][0]["text"], "working");
    mgr.shutdown();
}

/// Closing a project while a turn is in flight must not let the killed turn wake up and
/// mark the persisted task as `Failed` with "The agent process exited.".
#[tokio::test(flavor = "multi_thread")]
async fn shutdown_during_running_turn_does_not_mark_task_failed() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            prompt: text("wait"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Running).await;
    for _ in 0..500 {
        if agent.calls.lock().iter().any(|c| c == "session/prompt") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(agent.calls.lock().iter().any(|c| c == "session/prompt"));

    mgr.shutdown();
    // Wait past TURN_GRACE so any unguarded Task::run continuation would have settled and failed.
    tokio::time::sleep(TURN_GRACE * 3).await;

    let path = task_file(tmp.path(), &task.id);
    assert_eq!(saved_task(&path).map(|(status, _)| status), Some(serde_json::to_value(AgentStatus::Ready).unwrap()));

    let restored = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let restored_task = restored.task(&task.id).unwrap();
    assert_eq!(restored_task.state.lock().task.status, AgentStatus::Ready);
    assert_eq!(restored_task.state.lock().task.error, None);
    let entries = restored.entries(&task.id, None).unwrap();
    assert!(
        !entries.iter().any(|e| matches!(e, AgentEntry::Error { .. })),
        "shutdown must not append an exit error entry: {entries:?}"
    );
    assert!(
        entries.iter().any(|e| matches!(e, AgentEntry::User { text, done_ms: None, .. } if text == "wait")),
        "interrupted turn must not stamp a bogus completion timestamp: {entries:?}"
    );

    restored.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&restored, &task.id, AgentStatus::Ready).await;
    restored.shutdown();
}

/// Shutting down while `open_session` is still mid-handshake kills the connecting peer
/// immediately and leaves the task `Ready` rather than failing or leaking the process.
#[tokio::test(flavor = "multi_thread")]
async fn shutdown_during_session_open_kills_connecting_peer_without_failing() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    agent.hold_session_new.store(true, Ordering::Release);
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            prompt: text("again"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    for _ in 0..500 {
        if agent.calls.lock().iter().any(|c| c == "session/new") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(agent.calls.lock().iter().any(|c| c == "session/new"));

    mgr.shutdown();
    tokio::time::sleep(TURN_GRACE * 3).await;

    assert!(agent.latest().is_closed(), "shutdown must kill the in-flight connecting peer");
    let handle = mgr.task(&task.id).unwrap();
    assert!(handle.live.lock().is_none(), "opening peer must not be published after shutdown");
    assert_eq!(handle.state.lock().task.status, AgentStatus::Ready);
    assert_eq!(handle.state.lock().task.error, None);

    let restored = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let restored_task = restored.task(&task.id).unwrap();
    assert_eq!(restored_task.state.lock().task.status, AgentStatus::Ready);
    assert_eq!(restored_task.state.lock().task.error, None);
    let entries = restored.entries(&task.id, None).unwrap();
    assert!(
        !entries.iter().any(|e| matches!(e, AgentEntry::Error { .. })),
        "shutdown during session open must not record an error: {entries:?}"
    );
    restored.shutdown();
}

/// Shutting down while the agent is blocked on a permission prompt settles the pending
/// permission as Cancelled and leaves the task `Ready` without an exit error.
#[tokio::test(flavor = "multi_thread")]
async fn shutdown_during_permission_request_settles_without_failing() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            prompt: text("decide"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;

    shut_down(&mgr, &agent).await;
    tokio::time::sleep(TURN_GRACE * 3).await;

    let restored = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let restored_task = restored.task(&task.id).unwrap();
    assert_eq!(restored_task.state.lock().task.status, AgentStatus::Ready);
    assert_eq!(restored_task.state.lock().task.error, None);
    let entries = restored.entries(&task.id, None).unwrap();
    assert!(
        !entries.iter().any(|e| matches!(e, AgentEntry::Error { .. })),
        "shutdown during permission prompt must not append an exit error: {entries:?}"
    );
    assert!(
        entries.iter().any(|e| matches!(e, AgentEntry::Permission { chosen: Some(c), .. } if c == "Cancelled")),
        "unanswered permission should be settled as Cancelled: {entries:?}"
    );
    restored.shutdown();
}

/// Revoking and restoring project trust calls `shutdown()` on a manager that stays in use;
/// interrupting a running turn must leave the manager ready to accept later prompts.
#[tokio::test(flavor = "multi_thread")]
async fn manager_can_run_new_turns_after_shutdown_replaces_an_interrupted_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            prompt: text("wait"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Running).await;
    for _ in 0..500 {
        if agent.calls.lock().iter().any(|c| c == "session/prompt") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    mgr.shutdown();
    tokio::time::sleep(TURN_GRACE * 3).await;

    let handle = mgr.task(&task.id).unwrap();
    assert_eq!(handle.state.lock().task.status, AgentStatus::Ready);
    assert!(!handle.state.lock().busy);

    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let entries = mgr.entries(&task.id, None).unwrap();
    assert!(
        entries.iter().any(|e| matches!(e, AgentEntry::Agent { text, .. } if text == "second turn")),
        "follow-up turn on the same manager after shutdown should succeed: {entries:?}"
    );
    assert!(
        !entries.iter().any(|e| matches!(e, AgentEntry::Error { .. })),
        "no stale shutdown error should appear: {entries:?}"
    );
    mgr.shutdown();
}

/// Archiving saves the task as it is, including changes nobody asked to be saved.
#[tokio::test]
async fn archiving_saves_the_task_before_it_returns() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let task = idle_task(&mgr, "task").await;
    let path = task_file(tmp.path(), &task.id);
    mgr.task(&task.id).unwrap().state.lock().task.title = "changed meanwhile".into();
    mgr.archive(&task.id).unwrap();
    assert_eq!(saved_task(&path).map(|(status, _)| status), Some(serde_json::to_value(AgentStatus::Archived).unwrap()));
    assert_eq!(saved_title(&path).as_deref(), Some("changed meanwhile"));
    mgr.shutdown();
}

/// The answer to a request is in the task file before the agent hears it: a restart right
/// after still shows the request as answered, not cancelled.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_is_saved_before_the_agent_is_told() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    *agent.store_dir.lock() = Some(tmp.path().join("store"));
    let mgr = manager(tmp.path(), agent.clone());
    let _shut_down = ShutDown(&mgr);
    let task = mgr
        .create(NewAgentTask {
            prompt: text("decide"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    let permission = mgr
        .entries(&task.id, None)
        .unwrap()
        .iter()
        .find_map(|e| match e {
            AgentEntry::Permission { id, .. } => Some(*id),
            _ => None,
        })
        .unwrap();
    mgr.respond(&task.id, permission, Some("yes".into())).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert_eq!(*agent.file_at_reply.lock(), [json!("Allow")]);
}

/// A turn that fails or hits the usage limit is in the task file by the time the window is
/// told, like the end of a turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_turn_is_saved_before_the_window_hears_of_it() {
    for (message, status) in [("auth", AgentStatus::Failed), ("limit", AgentStatus::Limited)] {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
        let _shut_down = ShutDown(&mgr);
        let told = Arc::new(Mutex::new(None));
        let (sink, dir) = (told.clone(), tmp.path().to_path_buf());
        mgr.subscribe_as(
            "",
            Arc::new(move |event| {
                if let AgentEvent::Task { task } = event
                    && task.status == status
                {
                    *sink.lock() = Some(saved_task(&task_file(&dir, &task.id)).map(|(status, _)| status));
                }
            }),
        );
        let task = mgr
            .create(NewAgentTask {
                prompt: text(message),
                provider: "claude".into(),
                isolation: Isolation::Local,
                ..Default::default()
            })
            .await
            .unwrap();
        wait_for(&mgr, &task.id, status).await;
        for _ in 0..500 {
            if told.lock().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(*told.lock(), Some(Some(serde_json::to_value(status).unwrap())), "{status:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn old_session_cannot_replace_or_clear_current_usage_limits() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let task = idle_task(&mgr, "usage limits").await;
    let handle = mgr.task(&task.id).unwrap();
    let connect = || Client::new(&handle, handle.shared.shutdown_epoch(), None);
    let report = |client: &Client, limits: Value| {
        client.on_notification("session/update", json!({"update": {"sessionUpdate": LIMITS_UPDATE, "limits": limits}}));
    };
    let old = connect();
    report(&old, json!([{"window":"day","usedPercent":10.0}]));
    assert_eq!(mgr.usage_limits("claude")[0].used_percent, 10.0);
    mgr.clear_usage_limits("claude");
    assert!(mgr.usage_limits("claude").is_empty());

    let current = connect();
    report(&current, json!([{"window":"day","usedPercent":20.0}]));
    report(&old, json!([{"window":"day","usedPercent":90.0}]));
    report(&old, json!([]));
    assert_eq!(mgr.usage_limits("claude"), [AgentLimit { window: "day".into(), used_percent: 20.0, resets_ms: None }]);
    report(&current, json!([]));
    assert!(mgr.usage_limits("claude").is_empty());
}

#[tokio::test]
async fn sign_out_clears_usage_limits_across_projects_and_rejects_late_updates() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    let other = manager_at(&tmp.path().join("other"), &mgr.shared.paths.models_file, Arc::default());
    let unrelated = manager(&tmp.path().join("unrelated"), Arc::default());
    for peer in [&other, &unrelated] {
        mgr.shared.paths.catalogs.subscribe(&peer.shared);
        peer.set_usage_limits("claude", vec![AgentLimit { window: "day".into(), used_percent: 12.0, resets_ms: None }]);
    }
    let task = idle_task(&mgr, "signed out").await;
    let handle = mgr.task(&task.id).unwrap();
    let client = Client::new(&handle, handle.shared.shutdown_epoch(), None);
    let logout = || {
        client.on_notification(
            "session/update",
            json!({"update": {
                "sessionUpdate": LIMITS_UPDATE, "limits": [], "signedOut": true
            }}),
        )
    };
    logout();
    assert!(other.usage_limits("claude").is_empty(), "even when this project's own cache was empty");
    assert_eq!(unrelated.usage_limits("claude").len(), 1);
    client.on_notification(
        "session/update",
        json!({"update": {
            "sessionUpdate": LIMITS_UPDATE, "limits": [{"window":"day","usedPercent":99.0}]
        }}),
    );
    assert!(mgr.usage_limits("claude").is_empty());
    other.set_usage_limits("claude", vec![AgentLimit { window: "day".into(), used_percent: 5.0, resets_ms: None }]);
    logout();
    assert_eq!(other.usage_limits("claude").len(), 1, "ignore an old session's delayed logout");
}

#[tokio::test(flavor = "multi_thread")]
async fn usage_limits_and_late_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("limit"),
            provider: "claude".into(),
            // `effort` isn't offered until the session runs.
            config: vec![AgentConfigChoice { id: "effort".into(), value: "high".into() }],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Limited).await;
    assert_eq!(mgr.task(&task.id).unwrap().state.lock().task.resets_ms, Some(1234.0));

    mgr.prompt(&task.id, text("late option"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    for _ in 0..100 {
        if agent.calls.lock().iter().any(|c| c == "session/set_config_option \"high\"") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(agent.calls.lock().iter().any(|c| c == "session/set_config_option \"high\""));
    let config = mgr.task(&task.id).unwrap().state.lock().task.config.clone();
    assert_eq!(config.iter().find(|o| o.id == "effort").unwrap().current.as_deref(), Some("high"));
}

/// Marking a task read updates listeners immediately without synchronously cloning or
/// rewriting the task file, coalesces rapid ones, and still persists within `SAVE_DELAY`.
#[tokio::test(flavor = "multi_thread")]
async fn mark_read_defers_and_coalesces_persistence() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let _down = ShutDown(&mgr);
    let task = idle_task(&mgr, "unread coalesce").await;
    let handle = mgr.task(&task.id).unwrap();
    let path = task_file(tmp.path(), &task.id);
    handle.state.lock().task.unread = true;
    handle.persist();
    let before_saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(before_saved["task"]["unread"], json!(true));

    let events = Arc::new(Mutex::new(Vec::<bool>::new()));
    let seen = events.clone();
    let id = task.id.clone();
    mgr.subscribe_as(
        "unread-watcher",
        Arc::new(move |ev| {
            if let AgentEvent::Task { task: t } = ev
                && t.id == id
            {
                seen.lock().push(t.unread);
            }
        }),
    );

    let writes = saves(&path);
    let copies = task_file_copies(&task.id);

    mgr.mark_read(&task.id).unwrap();
    handle.state.lock().task.unread = true;
    mgr.mark_read(&task.id).unwrap();

    assert_eq!(*events.lock(), vec![false, false]);
    assert_eq!(saves(&path), writes, "mark_read must not write the task file synchronously");
    assert_eq!(task_file_copies(&task.id), copies, "mark_read must not clone the task file synchronously");

    let deadline = std::time::Instant::now() + SAVE_DELAY * 8;
    loop {
        if saves(&path) > writes {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "deferred unread save did not flush");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(saves(&path), writes + 1, "rapid reads should coalesce into one write");
    let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert!(!saved["task"]["unread"].as_bool().unwrap_or(false));
}

/// `/dev/null` takes the write but not the flush. On Linux it answers EINVAL, which
/// `ide_vfs::sync` accepts from filesystems without fsync, so this runs on macOS only.
#[cfg(target_os = "macos")]
#[test]
fn a_save_that_cannot_be_flushed_keeps_the_previous_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("task.json");
    write_file(&path, b"previous").unwrap();
    std::os::unix::fs::symlink("/dev/null", path.with_extension("json.tmp")).unwrap();

    let saved = write_file(&path, b"next");

    assert_eq!(std::fs::read(&path).unwrap(), b"previous");
    assert!(saved.is_err());
}

/// An immediate shutdown right after `mark_read` still flushes the cleared unread flag to disk.
#[tokio::test(flavor = "multi_thread")]
async fn mark_read_flushes_on_immediate_shutdown() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let task = idle_task(&mgr, "unread shutdown").await;
    let handle = mgr.task(&task.id).unwrap();
    handle.state.lock().task.unread = true;
    handle.persist();

    mgr.mark_read(&task.id).unwrap();
    mgr.shutdown();

    let reopened = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let _down = ShutDown(&reopened);
    let tasks = reopened.subscribe_as("", Arc::new(|_| {}));
    let restored = tasks.iter().find(|t| t.id == task.id).unwrap();
    assert!(!restored.unread);
}
