use crate::extensions::skills;
use crate::manager::hooks::Connector;
use crate::manager::{AgentManager, AgentPaths};
use crate::model::{AgentConfigChoice, AgentEntry, AgentEvent, AgentStatus, Isolation, NewAgentTask};
use crate::tests::changes::turns::{Checkout, Eol};
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, delete_with_worktree, manager, wait_for};
use ide_jsonrpc::Peer;
use parking_lot::Mutex;

use std::sync::Arc;
use std::time::Duration;
use tokio::io::duplex;

/// Drives the real Claude Code adapter (needs `npx`, network and a signed-in `claude`):
/// `OPENIDEA_AGENT_E2E=1 cargo test -p ide-agent real_claude -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs npx, the network and a signed-in claude"]
async fn real_claude_task_in_a_worktree() {
    if ide_core::needs::variable("OPENIDEA_AGENT_E2E", "claude").is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["commit", "-q", "--allow-empty", "-m", "init"]] {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success();
        assert!(ok);
    }
    let mgr = AgentManager::new(
        AgentPaths {
            project_root: repo.clone(),
            store_dir: tmp.path().join("store"),
            worktrees_dir: tmp.path().join("wt"),
            models_file: tmp.path().join("models.json"),
            cli_dir: tmp.path().join("agent-cli"),
            custom_agents_dir: None,
            home_dir: None,
            env_secrets: None,
            catalogs: Arc::default(),
        },
        tokio::runtime::Handle::current(),
    );
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("Create a file named hello.txt containing the single word hi. Do nothing else."),
            provider: "claude".into(),
            config: vec![AgentConfigChoice { id: "model".into(), value: "haiku".into() }],
            isolation: Isolation::Worktree,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(240);
    loop {
        assert!(std::time::Instant::now() < deadline, "timed out");
        let status = mgr.task(&task.id).unwrap().state.lock().task.status;
        match status {
            AgentStatus::NeedsInput => {
                let pending = mgr.entries(&task.id, None).unwrap().into_iter().rev().find_map(|e| match e {
                    AgentEntry::Permission { id, options, chosen: None, .. } => Some((id, options)),
                    _ => None,
                });
                if let Some((id, options)) = pending {
                    let allow = options.iter().find(|o| o.kind == "allow_once").or(options.first()).unwrap();
                    eprintln!("allowing: {}", allow.name);
                    let _ = mgr.respond(&task.id, id, Some(allow.id.clone()));
                }
            }
            AgentStatus::Ready | AgentStatus::Failed => break,
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    for e in mgr.entries(&task.id, None).unwrap() {
        eprintln!("{e:?}");
    }
    let t = mgr.task(&task.id).unwrap().state.lock().task.clone();
    assert_eq!(t.status, AgentStatus::Ready, "{:?}", t.error);
    assert_eq!(t.model.as_deref(), Some("haiku"));
    let changes = mgr.changes(&task.id).await.unwrap();
    assert!(changes.iter().any(|c| c.rel_path == "hello.txt"), "{changes:?}");
    assert!(!repo.join("hello.txt").exists(), "the project checkout is untouched");
    assert!(!mgr.providers().iter().find(|p| p.id == "claude").unwrap().config.is_empty());
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_comparison_rechecks_changes_after_preview_and_preserves_the_task_on_refusal() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("file.txt", "original\n");
    repo.write(".gitignore", "*.private\n");
    repo.commit("initial");
    let mgr = manager(&repo.dir, Arc::default());
    let task = mgr
        .create_with_meta(
            NewAgentTask {
                prompt: text("Compare edits"),
                provider: "claude".into(),
                isolation: Isolation::Worktree,
                idle: true,
                ..Default::default()
            },
            None,
            None,
            Some("pair".into()),
        )
        .await
        .unwrap();
    let attempt = mgr.task(&task.id).unwrap();
    assert_eq!(task.comparison.as_deref(), Some("pair"));
    assert!(mgr.worktree_removal_preview(&task.id).await.unwrap().is_empty());

    attempt.state.lock().busy = true;
    assert!(mgr.delete(&task.id, Some(Vec::new()), false).await.is_err());
    assert!(task.cwd.0.is_dir());
    attempt.state.lock().busy = false;

    let edit = task.cwd.0.join("late.txt");
    std::fs::write(&edit, "after preview").unwrap();
    assert!(mgr.delete(&task.id, Some(Vec::new()), false).await.is_err());
    assert_eq!(std::fs::read_to_string(&edit).unwrap(), "after preview");
    assert_eq!(mgr.task_snapshot(&task.id).unwrap().cwd, task.cwd);
    std::fs::remove_file(edit).unwrap();

    let ignored = task.cwd.0.join("draft.private");
    std::fs::write(&ignored, "ignored user draft").unwrap();
    assert_eq!(mgr.worktree_removal_preview(&task.id).await.unwrap(), ["draft.private"]);
    assert!(mgr.delete(&task.id, Some(Vec::new()), false).await.is_err());
    assert_eq!(std::fs::read_to_string(&ignored).unwrap(), "ignored user draft");
    std::fs::remove_file(ignored).unwrap();

    mgr.delete(&task.id, Some(Vec::new()), false).await.unwrap();
    assert!(!task.cwd.0.exists());
    assert!(mgr.task_snapshot(&task.id).is_none());
    mgr.shutdown();
}

/// The second attempt gets the first's task settings and permission mode; a retry after the
/// second failed to prepare reuses the first attempt and its worktree.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn comparing_carries_the_task_settings_and_reuses_a_prepared_first_attempt() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("file.txt", "original\n");
    repo.commit("initial");
    // FakeAgent answers; the configured command only has to be installed.
    let command = repo.dir.join("missing-claude");
    std::fs::write(&command, "").unwrap();
    ide_core::script::make_executable(&command);
    let mgr = manager(&repo.dir, Arc::default());
    let request = || NewAgentTask {
        prompt: text("Compare edits"),
        provider: "claude".into(),
        config: vec![AgentConfigChoice { id: "mode".into(), value: "code".into() }],
        mcp_overrides: [("docs".to_owned(), false)].into(),
        skill_overrides: [("review".to_owned(), ide_core::settings::AgentSkillMode::Off)].into(),
        ..Default::default()
    };
    let prepared = NewAgentTask { isolation: Isolation::Worktree, idle: true, ..request() };
    let first = mgr.create_with_meta(prepared, Some("A".into()), None, Some("pair".into())).await.unwrap();
    mgr.task(&first.id).unwrap().set_status(AgentStatus::Failed, Some("Could not prepare claude".into()));

    let attempts = mgr.compare(request(), "claude".into(), None, Some(first.id.clone())).await.unwrap();
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[0].id, first.id);
    assert_eq!(attempts[1].comparison.as_deref(), Some("pair"));
    assert_eq!(attempts[1].base_commit, first.base_commit);
    assert_eq!(std::fs::read_dir(repo.dir.join("worktrees")).unwrap().count(), 2, "no third worktree");
    for attempt in &attempts {
        assert_eq!(attempt.mcp_overrides, request().mcp_overrides, "{}", attempt.title);
        assert_eq!(attempt.skill_overrides, request().skill_overrides, "{}", attempt.title);
        let wanted = mgr.task(&attempt.id).unwrap().state.lock().wanted.clone();
        assert!(wanted.iter().any(|c| c.id == "mode" && c.value == "code"), "{}: {wanted:?}", attempt.title);
    }
    // A reused attempt is no longer alone: it cannot seed another comparison.
    assert!(mgr.compare(request(), "claude".into(), None, Some(first.id.clone())).await.is_err());
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_worktree_task_refuses_when_its_files_changed_after_the_preview() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("file.txt", "original\n");
    repo.commit("initial");
    let mgr = manager(&repo.dir, Arc::default());
    let task = mgr
        .create(NewAgentTask {
            prompt: text("Edit"),
            provider: "claude".into(),
            isolation: Isolation::Worktree,
            idle: true,
            ..Default::default()
        })
        .await
        .unwrap();
    std::fs::write(task.cwd.0.join("draft.txt"), "listed").unwrap();
    let listed = mgr.worktree_removal_preview(&task.id).await.unwrap();
    assert_eq!(listed, ["draft.txt"]);
    let late = task.cwd.0.join("late.txt");
    std::fs::write(&late, "written after the preview").unwrap();
    assert!(mgr.delete(&task.id, Some(listed), false).await.is_err());
    assert_eq!(std::fs::read_to_string(&late).unwrap(), "written after the preview");
    assert!(mgr.task_snapshot(&task.id).is_some());

    let listed = mgr.worktree_removal_preview(&task.id).await.unwrap();
    assert_eq!(listed, ["draft.txt", "late.txt"]);
    mgr.delete(&task.id, Some(listed), false).await.unwrap();
    assert!(!task.cwd.0.exists());
    assert!(mgr.task_snapshot(&task.id).is_none());
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn accepting_takes_only_the_chosen_files_of_an_idle_worktree_task() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("chosen.txt", "original\n");
    repo.write("other.txt", "original\n");
    repo.commit("initial");
    let mgr = manager(&repo.dir, Arc::default());
    let create = |isolation| {
        mgr.create(NewAgentTask {
            prompt: text("Edit"),
            provider: "claude".into(),
            isolation,
            idle: true,
            ..Default::default()
        })
    };
    let read = |name: &str| std::fs::read_to_string(repo.dir.join(name)).unwrap();
    let task = create(Isolation::Worktree).await.unwrap();
    for name in ["chosen.txt", "other.txt"] {
        std::fs::write(task.cwd.0.join(name), "by the agent\n").unwrap();
    }

    mgr.task(&task.id).unwrap().state.lock().busy = true;
    assert!(mgr.accept_changes(&task.id, None).await.is_err(), "the agent may still be writing");
    assert_eq!(read("chosen.txt"), "original\n");
    mgr.task(&task.id).unwrap().state.lock().busy = false;

    let outcome = mgr.accept_changes(&task.id, Some(vec!["chosen.txt".into()])).await.unwrap();
    assert_eq!(outcome.accepted, ["chosen.txt"]);
    assert_eq!((read("chosen.txt").as_str(), read("other.txt").as_str()), ("by the agent\n", "original\n"));

    let local = create(Isolation::Local).await.unwrap();
    assert!(mgr.accept_changes(&local.id, None).await.is_err(), "its files are in the checkout already");
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_comparison_attempt_discards_exactly_the_listed_edits() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("file.txt", "original\n");
    repo.commit("initial");
    let mgr = manager(&repo.dir, Arc::default());
    let request = NewAgentTask {
        prompt: text("Compare edits"),
        provider: "claude".into(),
        isolation: Isolation::Worktree,
        idle: true,
        ..Default::default()
    };
    let task = mgr.create_with_meta(request, None, None, Some("pair".into())).await.unwrap();
    std::fs::write(task.cwd.0.join("file.txt"), "attempt\n").unwrap();
    let listed = mgr.worktree_removal_preview(&task.id).await.unwrap();
    assert_eq!(listed, ["file.txt"]);

    let attempt = mgr.task(&task.id).unwrap();
    attempt.state.lock().busy = true;
    assert!(mgr.delete(&task.id, Some(listed.clone()), false).await.is_err());
    attempt.state.lock().busy = false;
    assert!(mgr.delete(&task.id, Some(Vec::new()), false).await.is_err(), "an edited attempt is not clean");
    assert_eq!(std::fs::read_to_string(task.cwd.0.join("file.txt")).unwrap(), "attempt\n");

    mgr.delete(&task.id, Some(listed), false).await.unwrap();
    assert!(!task.cwd.0.exists());
    assert!(mgr.task_snapshot(&task.id).is_none());
    mgr.shutdown();
}

/// An attempt whose agent committed lists no files but is no longer at its base: Delete with
/// Worktree names its commits, removes the folder and keeps the branch.
#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_comparison_attempt_that_committed_removes_its_folder_and_keeps_the_branch() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("file.txt", "original\n");
    repo.commit("initial");
    let mgr = manager(&repo.dir, Arc::default());
    let request = NewAgentTask {
        prompt: text("Compare edits"),
        provider: "claude".into(),
        isolation: Isolation::Worktree,
        idle: true,
        ..Default::default()
    };
    let task = mgr.create_with_meta(request, None, None, Some("pair".into())).await.unwrap();
    let attempt = Checkout { _tmp: tempfile::tempdir().unwrap(), dir: task.cwd.0.clone(), eol: Eol::Lf };
    attempt.write("file.txt", "attempt\n");
    attempt.commit("Attempt's fix");
    assert!(mgr.worktree_removal_preview(&task.id).await.unwrap().is_empty());
    let commits = mgr.worktree_commits(&task.id).await.unwrap();
    assert!(commits.len() == 1 && commits[0].ends_with("Attempt's fix"), "{commits:?}");

    mgr.delete(&task.id, Some(Vec::new()), false).await.unwrap();
    assert!(!task.cwd.0.exists());
    let branch = task.branch.clone().unwrap();
    let log = std::process::Command::new("git")
        .args(["log", "-1", "--format=%s", &branch])
        .current_dir(&repo.dir)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&log.stdout).trim(), "Attempt's fix", "the branch keeps the commit");
    mgr.shutdown();
}

/// Deleting a task whose agent still runs in the worktree removes both and leaves no
/// process behind, whether it is waiting for permission or idle without session/load.
#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_task_waits_for_its_agent_to_exit_before_removing_the_worktree() {
    for no_load in [false, true] {
        delete_running_agent(no_load).await;
    }
}

#[tokio::test]
async fn deleting_rejects_invalid_task_ids() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    let id = uuid::Uuid::new_v4();
    let absolute = tmp.path().join(id.simple().to_string());
    for invalid in [format!("../{}", id.simple()), absolute.display().to_string(), id.to_string(), String::new()] {
        assert!(mgr.delete(&invalid, None, false).await.is_err(), "accepted invalid task id {invalid:?}");
    }
    mgr.shutdown();
}

/// A store file `restore` could not read is skipped, so the id stays in the views with no task
/// behind it: deleting it is the only way out, and it must clear the record and tell the views.
#[tokio::test]
async fn deleting_a_task_the_store_skipped_clears_its_record_and_notifies() {
    let tmp = tempfile::tempdir().unwrap();
    let store = tmp.path().join("store");
    std::fs::create_dir_all(&store).unwrap();
    let id = "b3e27d53bf4546ccb81f8609ceeb9456";
    let file = store.join(format!("{id}.json"));
    std::fs::write(&file, b"{\"task\": {\"id\": ").unwrap();
    let turn = store.join(format!("{id}.turn"));
    std::fs::create_dir(&turn).unwrap();
    let farm = skills::farm_dir(&store, id);
    std::fs::create_dir_all(&farm).unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    assert!(mgr.entries(id, None).is_err(), "the unreadable file leaves no task holding the id");

    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = {
        let events = events.clone();
        Arc::new(move |event| events.lock().push(event))
    };
    mgr.subscribe_as("main", sink);

    mgr.delete(id, None, false).await.unwrap();
    assert!(!file.exists(), "the record of the task that cannot be loaded is gone");
    assert!(!turn.exists());
    assert!(!farm.exists());
    assert!(
        events.lock().iter().any(|e| matches!(e, AgentEvent::Removed { id: removed } if removed == id)),
        "the views are told, or the conversation stays in the dock"
    );

    // Still a no-op: the docked conversation may ask twice.
    mgr.delete(id, None, false).await.unwrap();
    mgr.shutdown();
}

#[cfg(unix)]
#[tokio::test]
async fn deleting_a_skipped_task_leaves_files_outside_the_store() {
    let tmp = tempfile::tempdir().unwrap();
    let store = tmp.path().join("store");
    std::fs::create_dir(&store).unwrap();
    let id = uuid::Uuid::new_v4().simple().to_string();
    let other_store = tmp.path().join("store-backup");
    let other_farm = other_store.join(&id);
    std::fs::create_dir_all(&other_farm).unwrap();
    std::os::unix::fs::symlink(&other_store, store.join("session-skills")).unwrap();

    let mgr = manager(tmp.path(), Arc::default());
    mgr.delete(&id, None, false).await.unwrap();
    assert!(other_farm.is_dir());
    mgr.shutdown();
}

async fn delete_running_agent(no_load: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "core.autocrlf", "false"]);
    std::fs::write(root.join("file.txt"), "original\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "initial"]);

    let agent = Arc::new(FakeAgent { no_load, ..FakeAgent::default() });
    let pids: Arc<Mutex<Vec<u32>>> = Arc::default();
    let (fake, started) = (agent.clone(), pids.clone());
    // The fake agent, served on behalf of a real process that exits only when killed.
    let connector: Connector = Arc::new(move |_spec, cwd, client, _stderr| {
        #[cfg(unix)]
        let mut cmd = {
            let mut cmd = tokio::process::Command::new("sleep");
            cmd.arg("30");
            cmd
        };
        #[cfg(windows)]
        let mut cmd = {
            let mut cmd = tokio::process::Command::new("cmd");
            // By its path: `cargo test` adds a folder per native library to PATH, and cmd reads none longer than 8191.
            let ping = r"%SystemRoot%\System32\ping.exe";
            cmd.args(["/D", "/C", &format!("echo ready>agent-ready & {ping} -n 30 127.0.0.1 >nul")]);
            cmd
        };
        ide_core::process::prepare(cmd.as_std_mut());
        ide_core::process::own_group(cmd.as_std_mut());
        cmd.current_dir(cwd).kill_on_drop(true);
        let child = cmd.spawn()?;
        started.lock().push(child.id().unwrap());
        let (a, b) = duplex(1 << 20);
        let (ar, aw) = tokio::io::split(a);
        let (br, bw) = tokio::io::split(b);
        // `connect_with_child` frames with Content-Length.
        fake.servers.lock().push(Peer::connect(br, bw, fake.clone()));
        Ok(Peer::connect_with_child(ar, aw, client, child))
    });
    let mgr = AgentManager::with_connector(
        AgentPaths {
            project_root: root.clone(),
            store_dir: root.join("store"),
            worktrees_dir: root.join("worktrees"),
            models_file: root.join("models.json"),
            cli_dir: root.join("agent-cli"),
            custom_agents_dir: None,
            home_dir: None,
            env_secrets: None,
            catalogs: Arc::default(),
        },
        tokio::runtime::Handle::current(),
        connector,
    );
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text(if no_load { "again" } else { "Fix the lexer" }),
            provider: "claude".into(),
            config: vec![],
            isolation: Isolation::Worktree,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, if no_load { AgentStatus::Ready } else { AgentStatus::NeedsInput }).await;
    let pid = *pids.lock().last().expect("the agent was started");

    #[cfg(windows)]
    {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !task.cwd.0.join("agent-ready").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            std::fs::rename(&task.cwd.0, task.cwd.0.with_extension("moved")).unwrap_err().raw_os_error(),
            Some(32),
            "the running agent really locks its worktree"
        );
    }

    delete_with_worktree(&mgr, &task.id).await.unwrap();
    assert!(!task.cwd.0.exists());
    // Killed and reaped: not even a zombie is left.
    #[cfg(unix)]
    let alive = std::process::Command::new("kill").args(["-0", &pid.to_string()]).status().unwrap().success();
    #[cfg(windows)]
    let alive = {
        let mut cmd = std::process::Command::new("tasklist");
        ide_core::process::prepare(&mut cmd).args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"]);
        String::from_utf8_lossy(&cmd.output().unwrap().stdout).contains(&format!("\"{pid}\""))
    };
    assert!(!alive, "the agent (pid {pid}) is still running");
}
