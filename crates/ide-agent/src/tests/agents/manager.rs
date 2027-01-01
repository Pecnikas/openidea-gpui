use crate::conversation::Conversation;
use crate::manager::changes::{ReadFlights, read_changes};
use crate::manager::hooks::Connector;
use crate::manager::{AgentManager, AgentPaths};
use crate::model::{
    AgentCapabilities, AgentChangesView, AgentCommand, AgentEntry, AgentEvent, AgentMemoryOverrides, AgentProbe,
    AgentStatus, AgentTask, Isolation, NewAgentTask,
};
use crate::providers::provider;
use crate::tests::changes::turns::count_every_change;
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, ShutDown, delete_with_worktree, idle_task, manager, shut_down, wait_for};
use ide_ai::SecretStore as EnvSecrets;
use ide_core::settings::{AgentSkillMode, AutoMemoryMode};
use ide_core::{IdeResult, IpcPath};
use ide_jsonrpc::{Framing, Peer};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tokio::io::duplex;

#[tokio::test]
async fn change_reads_share_a_budget_until_the_blocking_work_finishes() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    let submitted = Arc::new(AtomicU32::new(0));
    mgr.set_git_executable_hook(Arc::new({
        let submitted = submitted.clone();
        move || {
            submitted.fetch_add(1, Ordering::SeqCst);
            None
        }
    }));
    let (started, mut starts) = tokio::sync::mpsc::unbounded_channel();
    let (finished, mut finishes) = tokio::sync::mpsc::unbounded_channel();
    let mut releases = Vec::new();
    let mut reads = Vec::new();
    for job in 0..12 {
        let (release, gate) = tokio::sync::oneshot::channel::<()>();
        releases.push(release);
        let (started, finished) = (started.clone(), finished.clone());
        let mut read = Box::pin(read_changes(&mgr.shared, move || {
            started.send(()).unwrap();
            gate.blocking_recv().unwrap();
            finished.send(()).unwrap();
            Ok(())
        }));
        tokio::select! { biased; _ = &mut read => panic!("read finished before release"), _ = std::future::ready(()) => {} }
        reads.push(read);
        if job == 0 {
            // Cancelling the requester cannot stop the blocking job or free its slot.
            starts.recv().await.unwrap();
            drop(reads.pop());
        }
    }
    let admitted = submitted.load(Ordering::SeqCst);
    for _ in 1..admitted {
        starts.recv().await.unwrap();
    }
    for release in releases {
        release.send(()).unwrap();
    }
    for read in reads {
        read.await.unwrap();
    }
    for _ in 0..12 {
        finishes.recv().await.unwrap();
    }
    eprintln!("change-read fixture: peak active {admitted}; completed 12/12");
    assert_eq!(admitted, 4);
}

#[tokio::test]
async fn subscribers_do_not_replace_or_close_each_other() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let main = Arc::new(Mutex::new(Vec::new()));
    let child = Arc::new(Mutex::new(Vec::new()));
    let subscribe = |window: &str, events: &Arc<Mutex<Vec<AgentEvent>>>| {
        let events = events.clone();
        mgr.subscribe_as(window, Arc::new(move |event| events.lock().push(event)));
    };
    subscribe("main", &main);
    subscribe("editor-main-1", &child);
    mgr.shared.emit(AgentEvent::Providers);
    assert_eq!(main.lock().len(), 1);
    assert_eq!(child.lock().len(), 1);
    // A reloaded webview replaces only its own old channel.
    let reloaded = Arc::new(Mutex::new(Vec::new()));
    subscribe("editor-main-1", &reloaded);
    mgr.shared.emit(AgentEvent::Providers);
    assert_eq!(main.lock().len(), 2);
    assert_eq!(child.lock().len(), 1);
    assert_eq!(reloaded.lock().len(), 1);
    mgr.unsubscribe("editor-main-1");
    mgr.shared.emit(AgentEvent::Providers);
    assert_eq!(main.lock().len(), 3);
    assert_eq!(reloaded.lock().len(), 1);
    mgr.shutdown();
}

#[tokio::test]
async fn detach_ui_sinks_preserves_internal_host_subscribers() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let ui = Arc::new(Mutex::new(Vec::new()));
    let watcher = Arc::new(Mutex::new(Vec::new()));
    let subscribe = |key: &str, events: &Arc<Mutex<Vec<AgentEvent>>>| {
        let events = events.clone();
        mgr.subscribe_as(key, Arc::new(move |event| events.lock().push(event)));
    };
    subscribe("main", &ui);
    subscribe("__automation_watch_run1", &watcher);

    mgr.detach_ui_sinks();
    mgr.shared.emit(AgentEvent::Providers);
    assert_eq!(ui.lock().len(), 0, "UI window sink must be detached");
    assert_eq!(watcher.lock().len(), 1, "internal __-prefixed automation watcher must stay attached");

    mgr.detach_sinks();
    mgr.shared.emit(AgentEvent::Providers);
    assert_eq!(watcher.lock().len(), 1, "detach_sinks clears all remaining sinks");
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn saved_conversation_reads_do_not_start_or_load_the_agent() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("Review the saved conversation"),
            provider: "claude".into(),
            config: Vec::new(),
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    shut_down(&mgr, &agent).await;
    let restored_agent = Arc::new(FakeAgent::default());
    let restored = manager(tmp.path(), restored_agent.clone());
    // Listing the tasks leaves the conversation on disk until something asks for it.
    assert_eq!(restored.subscribe_as("view", Arc::new(|_| {})).len(), 1);
    assert!(!restored.task(&task.id).unwrap().state.lock().history.is_loaded());
    assert!(!restored.entries(&task.id, None).unwrap().is_empty());
    assert!(restored.task(&task.id).unwrap().state.lock().history.is_loaded());
    assert!(restored_agent.calls.lock().is_empty());
    assert!(restored.entries("missing-task", None).is_err());
    assert!(restored.entries(&task.id, Some("missing-subagent".into())).is_err());
    restored.task(&task.id).unwrap().state.lock().history.conversation = Conversation::default();
    assert!(restored.entries(&task.id, None).unwrap().is_empty());
    restored.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_archived_task_keeps_no_command_list_and_completes_the_known_one() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("hello"),
            provider: "claude".into(),
            config: Vec::new(),
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    let names = |list: Vec<AgentCommand>| list.into_iter().map(|c| c.name).collect::<Vec<_>>();
    let snapshot = |mgr: &AgentManager| mgr.task(&task.id).unwrap().state.lock().snapshot();
    assert!(names(snapshot(&mgr).commands).contains(&"review".to_owned()));

    mgr.archive(&task.id).unwrap();
    assert!(snapshot(&mgr).commands.is_empty());
    assert!(names(mgr.commands("claude", Some(&task.id)).await.unwrap()).contains(&"review".to_owned()));
    shut_down(&mgr, &agent).await;

    // A list saved with an archived task (by an earlier version) isn't read back.
    let other = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(other.path().join("store")).unwrap();
    let name = format!("{}.json", task.id);
    let mut file: Value =
        serde_json::from_slice(&std::fs::read(tmp.path().join("store").join(&name)).unwrap()).unwrap();
    assert_eq!(file["task"]["status"], json!("archived"));
    file["task"]["commands"] = json!([{"name": "old", "description": "Old", "hint": null}]);
    std::fs::write(other.path().join("store").join(&name), serde_json::to_vec(&file).unwrap()).unwrap();
    let restored = manager(other.path(), Arc::new(FakeAgent::default()));
    assert!(snapshot(&restored).commands.is_empty());
    restored.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn archiving_a_task_keeps_the_permission_answer_that_is_settling() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let shut_down = ShutDown(&mgr);
    let (published, mut requests) = tokio::sync::mpsc::unbounded_channel();
    mgr.subscribe_as(
        "",
        Arc::new(move |event| {
            if let AgentEvent::Entry { task, entry: AgentEntry::Permission { id, chosen: None, .. }, .. } = event {
                let _ = published.send((task, id));
            }
        }),
    );
    let task = mgr
        .create(NewAgentTask { prompt: text("hello"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    // The status becomes visible before the request has enqueued its initial delivery.
    let (owner, permission) = tokio::time::timeout(Duration::from_secs(5), requests.recv())
        .await
        .expect("permission request was never published")
        .unwrap();
    assert_eq!(owner, task.id);
    let handle = mgr.task(&task.id).unwrap();
    let answered = |e: &AgentEntry| matches!(e, AgentEntry::Permission { chosen: Some(name), .. } if name == "Allow");

    let status_at_answer = tokio::task::block_in_place(|| {
        // Pause delivery of the changed entry so archive runs before the reply handler returns.
        let _delivery = handle.dirty.lock();
        mgr.respond(&task.id, permission, Some("yes".into())).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let status = loop {
            let s = handle.state.lock();
            if s.history.conversation.main.entries.iter().any(answered) {
                break s.task.status;
            }
            drop(s);
            assert!(std::time::Instant::now() < deadline, "permission answer was never recorded");
            std::thread::sleep(Duration::from_millis(1));
        };
        mgr.archive(&task.id).unwrap();
        status
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while handle.state.lock().busy {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the archived turn did not finish");
    drop(shut_down);

    let restored = manager(tmp.path(), Arc::new(FakeAgent::default()));
    assert_eq!(restored.task(&task.id).unwrap().state.lock().task.status, AgentStatus::Archived);
    assert!(restored.entries(&task.id, None).unwrap().iter().any(answered));
    assert_eq!(status_at_answer, AgentStatus::Running, "the recorded answer must finish the wait for input");
    restored.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_that_cannot_be_read_is_never_saved_over() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("Keep this"),
            provider: "claude".into(),
            config: Vec::new(),
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    shut_down(&mgr, &agent).await;
    // In a store of its own: a late save of the first manager can't touch it.
    let name = format!("{}.json", task.id);
    let mut file: Value =
        serde_json::from_slice(&std::fs::read(tmp.path().join("store").join(&name)).unwrap()).unwrap();
    file["entries"].as_array_mut().unwrap().push(json!({"type": "no-such-entry"}));
    let damaged = serde_json::to_vec(&file).unwrap();
    let other = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(other.path().join("store")).unwrap();
    let path = other.path().join("store").join(&name);
    std::fs::write(&path, &damaged).unwrap();

    let restored = manager(other.path(), Arc::new(FakeAgent::default()));
    // The task is listed from its own fields; its conversation shows empty.
    assert_eq!(restored.subscribe_as("view", Arc::new(|_| {})).len(), 1);
    assert!(restored.entries(&task.id, None).unwrap().is_empty());
    restored.rename(&task.id, "Renamed").unwrap();
    restored.shutdown();
    assert_eq!(std::fs::read(&path).unwrap(), damaged);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ephemeral_task_is_not_saved_and_asks_for_an_unsaved_session() {
    let tmp = tempfile::tempdir().unwrap();
    for ephemeral in [true, false] {
        let agent = Arc::new(FakeAgent::default());
        let mgr = manager(tmp.path(), agent.clone());
        let task = mgr
            .create(NewAgentTask {
                prompt: text("Write a commit message"),
                provider: "claude".into(),
                isolation: Isolation::Local,
                ephemeral,
                ..Default::default()
            })
            .await
            .unwrap();
        wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
        assert_eq!(agent.calls.lock().iter().any(|c| c == "ephemeral"), ephemeral);
        shut_down(&mgr, &agent).await;
        // The caller never deleted it (its window closed): only a saved task comes back.
        let restored = manager(tmp.path(), Arc::new(FakeAgent::default()));
        assert_eq!(restored.task(&task.id).is_ok(), !ephemeral);
        restored.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn archived_tasks_can_be_restored_and_continue_their_session() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("again"),
            provider: "claude".into(),
            config: vec![],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let entries = mgr.entries(&task.id, None).unwrap();
    mgr.archive(&task.id).unwrap();
    assert!(mgr.prompt(&task.id, text("again"), false).await.is_err());
    mgr.unarchive(&task.id).unwrap();
    assert_eq!(mgr.task(&task.id).unwrap().state.lock().task.status, AgentStatus::Ready);
    assert!(mgr.task(&task.id).unwrap().live.lock().is_none());
    assert_eq!(mgr.entries(&task.id, None).unwrap().len(), entries.len());
    drop(mgr);
    let mgr = manager(tmp.path(), agent.clone());
    assert_eq!(mgr.task(&task.id).unwrap().state.lock().task.status, AgentStatus::Ready);
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(agent.calls.lock().iter().any(|call| call == "session/load"));
    assert_eq!(mgr.entries(&task.id, None).unwrap().len(), entries.len() + 2);
    mgr.unarchive(&task.id).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn task_project_root_controls_local_and_worktree_repositories() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let member = root.join("project-b");
    std::fs::create_dir(&member).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(&member)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    git(&["init", "-q", "-b", "member-main"]);
    git(&["config", "core.autocrlf", "false"]);
    std::fs::write(member.join("file.txt"), "original\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "initial"]);
    let mgr = manager(&root, Arc::new(FakeAgent::default()));
    for isolation in [Isolation::Local, Isolation::Worktree] {
        let task = mgr
            .create(NewAgentTask {
                project_root: Some(IpcPath(member.clone())),
                prompt: text("member task"),
                provider: "claude".into(),
                config: vec![],
                isolation,
                base: None,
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
        count_every_change(&mgr, &task.id);
        assert_eq!(task.project_root, Some(IpcPath(member.clone())));
        assert_eq!(task.base.as_deref(), Some("member-main"));
        if isolation == Isolation::Local {
            assert_eq!(task.cwd.0, member);
        } else {
            assert_ne!(task.cwd.0, member);
            assert_eq!(std::fs::read_to_string(task.cwd.0.join("file.txt")).unwrap(), "original\n");
        }
        std::fs::write(task.cwd.0.join("file.txt"), "changed\n").unwrap();
        let changes = mgr.changes(&task.id).await.unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path.0, task.cwd.0.join("file.txt"));
        assert_eq!(
            mgr.base_text(&task.id, changes[0].path.0.clone(), AgentChangesView::SinceStart).await.unwrap().as_deref(),
            Some("original\n")
        );
        let saved = std::fs::read(root.join("store").join(format!("{}.json", task.id))).unwrap();
        assert!(String::from_utf8(saved).unwrap().contains("projectRoot"));
        let mut old = serde_json::to_value(&task).unwrap();
        old.as_object_mut().unwrap().remove("projectRoot");
        assert!(serde_json::from_value::<AgentTask>(old).unwrap().project_root.is_none());
        delete_with_worktree(&mgr, &task.id).await.unwrap();
        if isolation == Isolation::Worktree {
            assert!(!task.cwd.0.exists());
        }
        std::fs::write(member.join("file.txt"), "original\n").unwrap();
    }
    assert_eq!(git(&["worktree", "list", "--porcelain"]).matches("worktree ").count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn reload_providers_updates_registry_install_clears_stale_probes_and_notifies_subscribers() {
    let tmp = tempfile::tempdir().unwrap();
    let agents_dir = tmp.path().join("agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    let fake_bin = tmp.path().join(if cfg!(windows) { "copilot.cmd" } else { "copilot" });
    std::fs::write(&fake_bin, "").unwrap();
    #[cfg(unix)]
    {
        ide_core::script::make_executable(&fake_bin);
    }

    let agent = Arc::new(FakeAgent::default());
    let connector: Connector = {
        let agent = agent.clone();
        Arc::new(move |_spec, _cwd, client, _stderr| {
            let (a, b) = duplex(1 << 20);
            let (ar, aw) = tokio::io::split(a);
            let (br, bw) = tokio::io::split(b);
            let server = Peer::connect_framed(br, bw, agent.clone(), Framing::Lines);
            agent.servers.lock().push(server);
            Ok(Peer::connect_framed(ar, aw, client, Framing::Lines))
        })
    };
    let mgr = AgentManager::with_connector(
        AgentPaths {
            project_root: tmp.path().to_path_buf(),
            store_dir: tmp.path().join("store"),
            worktrees_dir: tmp.path().join("worktrees"),
            models_file: tmp.path().join("models.json"),
            cli_dir: tmp.path().join("agent-cli"),
            custom_agents_dir: Some(agents_dir.clone()),
            home_dir: None,
            env_secrets: None,
            catalogs: Arc::default(),
        },
        tokio::runtime::Handle::current(),
        connector,
    );

    // Seed a stale failed probe for copilot before installing its custom TOML.
    mgr.shared.probes.lock().insert(
        "copilot".into(),
        AgentProbe {
            provider: "copilot".into(),
            name: None,
            version: None,
            protocol: "ACP".into(),
            capabilities: AgentCapabilities::default(),
            auth_methods: Vec::new(),
            error: Some("copilot --acp was not found on PATH.".into()),
        },
    );

    let events = Arc::new(Mutex::new(Vec::new()));
    let events_sink = events.clone();
    mgr.subscribe_as("", Arc::new(move |ev| events_sink.lock().push(ev)));

    let toml = format!(
        "name = \"GitHub Copilot\"\ncommand = {:?}\nargs = [\"--acp\", \"--stdio\"]\n",
        fake_bin.to_string_lossy()
    );
    std::fs::write(agents_dir.join("copilot.toml"), toml).unwrap();

    mgr.reload_providers();

    assert!(events.lock().iter().any(|ev| matches!(ev, AgentEvent::Providers)));
    assert!(!mgr.shared.probes.lock().contains_key("copilot"));

    let copilot = mgr.providers().into_iter().find(|p| p.id == "copilot").unwrap();
    assert!(copilot.installed);
    assert!(copilot.command.contains(&*fake_bin.to_string_lossy()));

    let probe = mgr.probe("copilot", false).await.unwrap();
    assert!(probe.error.is_none());

    // A list read before an agent was added and finished after it does not take the agent away again.
    let before = mgr.shared.read_specs();
    std::fs::write(agents_dir.join("added.toml"), "name = \"Added\"\ncommand = \"added\"\n").unwrap();
    mgr.reload_providers();
    mgr.shared.keep_specs(before);
    assert!(mgr.shared.spec("added").is_some());
}

/// A probe that fails is not remembered, so the next new-task page tries the agent again
/// instead of showing the same startup failure until the IDE restarts.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_probe_is_retried_instead_of_remembered() {
    let tmp = tempfile::tempdir().unwrap();
    let calls = Arc::new(Mutex::new(0usize));
    let connector: Connector = {
        let calls = calls.clone();
        Arc::new(move |_spec, _cwd, _client, _stderr| {
            *calls.lock() += 1;
            Err(std::io::Error::from(std::io::ErrorKind::NotFound))
        })
    };
    let mgr = AgentManager::with_connector(
        AgentPaths {
            project_root: tmp.path().to_path_buf(),
            store_dir: tmp.path().join("store"),
            worktrees_dir: tmp.path().join("worktrees"),
            models_file: tmp.path().join("models.json"),
            cli_dir: tmp.path().join("agent-cli"),
            custom_agents_dir: None,
            home_dir: None,
            env_secrets: None,
            catalogs: Arc::default(),
        },
        tokio::runtime::Handle::current(),
        connector,
    );

    assert!(mgr.probe("claude", false).await.unwrap().error.is_some());
    assert!(mgr.probe("claude", false).await.unwrap().error.is_some());
    assert_eq!(*calls.lock(), 2, "the second call must start the agent again");
    assert!(!mgr.shared.probes.lock().contains_key("claude"));
}

/// A provider that dies during `initialize` says why over several stderr lines (mise's shim prints
/// three, the useful one first): the new-task page shows them all, with the command that ran.
#[tokio::test(flavor = "multi_thread")]
async fn a_probe_failure_shows_the_whole_stderr_tail_and_the_command() {
    let tmp = tempfile::tempdir().unwrap();
    let connector: Connector = Arc::new(|_spec, _cwd, client, on_stderr| {
        on_stderr("mise-shim: failed to execute mise: program not found".into());
        on_stderr("Ensure `mise` is installed and available on your PATH.".into());
        on_stderr("See https://mise.jdx.dev for installation instructions.".into());
        // The process exits without answering `initialize`.
        let (ours, theirs) = duplex(1 << 20);
        drop(theirs);
        let (r, w) = tokio::io::split(ours);
        Ok(Peer::connect_framed(r, w, client, Framing::Lines))
    });
    let mgr = AgentManager::with_connector(
        AgentPaths {
            project_root: tmp.path().to_path_buf(),
            store_dir: tmp.path().join("store"),
            worktrees_dir: tmp.path().join("worktrees"),
            models_file: tmp.path().join("models.json"),
            cli_dir: tmp.path().join("agent-cli"),
            custom_agents_dir: None,
            home_dir: None,
            env_secrets: None,
            catalogs: Arc::default(),
        },
        tokio::runtime::Handle::current(),
        connector,
    );

    let error = mgr.probe("claude", false).await.unwrap().error.expect("the probe reports why it failed");
    assert!(error.contains("program not found"), "the line naming the failure: {error}");
    assert!(error.contains("available on your PATH"), "the hint after it: {error}");
    assert!(error.contains("mise.jdx.dev"), "and the last one: {error}");
    assert!(error.contains("claude"), "the command that ran: {error}");
    assert!(error.lines().count() >= 3, "each line on its own: {error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn metadata_edits_do_not_bump_updated_ms() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let _down = ShutDown(&mgr);
    let task = mgr
        .create(NewAgentTask { provider: "claude".into(), prompt: text("again"), ..Default::default() })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let handle = mgr.task(&task.id).unwrap();
    let fixed_ms = 1_234.0;
    handle.state.lock().task.updated_ms = fixed_ms;

    mgr.rename(&task.id, "Custom Title").unwrap();
    assert_eq!(handle.state.lock().task.updated_ms, fixed_ms);

    let after_mcp = mgr.set_mcp_overrides(&task.id, BTreeMap::from([("github".into(), false)])).unwrap();
    assert_eq!(after_mcp.updated_ms, fixed_ms);

    let after_skill =
        mgr.set_skill_overrides(&task.id, BTreeMap::from([("triage".into(), AgentSkillMode::Off)])).unwrap();
    assert_eq!(after_skill.updated_ms, fixed_ms);

    let after_memory = mgr
        .set_memory_overrides(
            &task.id,
            AgentMemoryOverrides { auto_memory: Some(AutoMemoryMode::Off), entries: BTreeMap::new() },
        )
        .unwrap();
    assert_eq!(after_memory.updated_ms, fixed_ms);
}

#[tokio::test]
async fn change_reads_of_a_task_coalesce_and_never_answer_with_an_older_read() {
    let flights = Arc::new(ReadFlights::<u32>::default());
    let reads = Arc::new(AtomicU32::new(0));
    let (release, gate) = tokio::sync::watch::channel(false);
    let read = |flights: Arc<ReadFlights<u32>>, reads: Arc<AtomicU32>, mut gate: tokio::sync::watch::Receiver<bool>| async move {
        flights
            .read("task", async move {
                let n = reads.fetch_add(1, Ordering::SeqCst) + 1;
                gate.wait_for(|open| *open).await.unwrap();
                Ok(n)
            })
            .await
            .unwrap()
    };
    // The first read starts; ten requests arrive while it runs.
    let first = tokio::spawn(read(flights.clone(), reads.clone(), gate.clone()));
    while reads.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    let waiting: Vec<_> = (0..10).map(|_| tokio::spawn(read(flights.clone(), reads.clone(), gate.clone()))).collect();
    tokio::task::yield_now().await;
    release.send(true).unwrap();
    assert_eq!(first.await.unwrap(), 1);
    // They were made after the first read started: all of them share one later read.
    for request in waiting {
        assert_eq!(request.await.unwrap(), 2);
    }
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    // Nothing is kept once the reads are done.
    assert!(flights.flights.lock().is_empty());
    // A later request reads again.
    assert_eq!(read(flights.clone(), reads.clone(), gate.clone()).await, 3);
}

#[tokio::test]
async fn restoring_tasks_does_not_read_provider_secrets() {
    #[derive(Default)]
    struct Reads(std::sync::atomic::AtomicUsize);
    impl EnvSecrets for Reads {
        fn get(&self, _: &str) -> Option<String> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Some("resolved".into())
        }
        fn set(&self, _: &str, _: &str) -> IdeResult<()> {
            unreachable!()
        }
        fn delete(&self, _: &str) {
            unreachable!()
        }
        fn keys(&self, _: &str) -> Vec<String> {
            vec![]
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(dir, agent.clone());
    let task = idle_task(&mgr, "saved").await;
    shut_down(&mgr, &agent).await;
    let agents = dir.join("agents");
    provider::set_builtin_env(&agents, None, "claude", [("EXAMPLE".into(), String::new())].into()).unwrap();
    let reads = Arc::new(Reads::default());
    let restored = AgentManager::new(
        AgentPaths {
            project_root: dir.to_path_buf(),
            store_dir: dir.join("store"),
            worktrees_dir: dir.join("worktrees"),
            models_file: dir.join("models.json"),
            cli_dir: dir.join("agent-cli"),
            custom_agents_dir: Some(agents),
            home_dir: Some(dir.to_path_buf()),
            env_secrets: Some(reads.clone()),
            catalogs: Arc::default(),
        },
        tokio::runtime::Handle::current(),
    );
    assert!(restored.has_task(&task.id));
    assert!(restored.shared.provider_metadata("claude").is_some());
    assert_eq!(reads.0.load(std::sync::atomic::Ordering::Relaxed), 0);
    assert!(restored.shared.spec("claude").unwrap().env.contains(&("EXAMPLE".into(), "resolved".into())));
}
