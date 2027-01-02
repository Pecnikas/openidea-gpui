use crate::model::{AgentChangesView, AgentQueued, AgentStatus, NewAgentTask};
use crate::task::now_ms;
use crate::task::store::checkpoint_retention;
use crate::tests::changes::turns::{Checkout, Eol, changed, one_turn};
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, ShutDown, manager, manager_at_with_live_tasks, wait_for};
use crate::worktree;
use ide_core::IdeError;
use serde_json::{Value, json};
use std::collections::HashSet;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

fn sized_checkpoint_file(path: &Path, bytes: u64) {
    std::fs::File::create(path).unwrap().set_len(bytes).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn checkpoint_copy_budget_keeps_tracked_edits_then_smallest_untracked_files() {
    const MIB: u64 = 1024 * 1024;
    let repo = Checkout::new(Eol::Lf);
    let tracked = "z-tracked.bin";
    let first = "0-empty-tracked.bin";
    let skipped = "a-large-untracked.bin";
    repo.write(tracked, "base");
    repo.write(first, "base");
    repo.commit("init");
    sized_checkpoint_file(&repo.dir.join(first), 0);
    sized_checkpoint_file(&repo.dir.join(tracked), 8 * MIB);
    sized_checkpoint_file(&repo.dir.join(skipped), 8 * MIB);
    for index in 0..33 {
        sized_checkpoint_file(&repo.dir.join(format!("b-untracked-{index:02}.bin")), 31 * MIB / 4);
    }

    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    let _shutdown = ShutDown(&mgr);
    let task = mgr
        .create(NewAgentTask { prompt: text("Hello"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    let store = repo.dir.join("store");
    let baseline = store.join(format!("{}.before", task.id));
    let turns = store.join(format!("{}.turn", task.id));
    for dir in [&baseline, &turns] {
        let sizes: Vec<_> =
            std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().metadata().unwrap().len()).collect();
        assert_eq!(sizes.iter().sum::<u64>(), 256 * MIB);
        assert_eq!(sizes.iter().filter(|&&size| size == 8 * MIB).count(), 1);
        assert_eq!(sizes.iter().filter(|&&size| size == 31 * MIB / 4).count(), 32);
    }
    assert!(worktree::saved_copy(&baseline, tracked).is_some());
    assert!(worktree::saved_copy(&baseline, skipped).is_none());
    let handle = mgr.task(&task.id).unwrap();
    let start = handle.state.lock().history.turns[0].clone().unwrap();
    assert!(start.saved.contains(tracked));
    assert!(start.saved.contains("b-untracked-00.bin"));
    assert!(!start.saved.contains(skipped));

    // Reuse the first turn's copies without charging for them again.
    let next = worktree::start_turn(&repo.dir, &turns).unwrap();
    assert!(next.saved.is_superset(&start.saved));
    assert_eq!(
        next.saved.difference(&start.saved).map(String::as_str).collect::<Vec<_>>(),
        [skipped, "b-untracked-32.bin"]
    );
    worktree::prune_turn_copies(&turns, [start.as_ref()]);

    one_turn(&mgr, &task.id, None, || {
        repo.write(first, "agent edit");
        repo.write(tracked, "agent edit");
        repo.write(skipped, "agent output");
    })
    .await;
    let entries = mgr.entries(&task.id, None).unwrap();
    let assert_unchanged = |error: IdeError| {
        assert!(error.message.contains(skipped), "{error:?}");
        assert!(error.message.contains("weren't saved"));
        assert_eq!(repo.read(first), "agent edit");
        assert_eq!(repo.read(tracked), "agent edit");
        assert_eq!(repo.read(skipped), "agent output");
        assert_eq!(mgr.entries(&task.id, None).unwrap(), entries);
    };
    let paths = changed(&mgr, &task.id).await;
    let first_index = paths.iter().position(|path| path == first).unwrap();
    let skipped_index = paths.iter().position(|path| path == skipped).unwrap();
    assert!(first_index < skipped_index, "a restorable file must come before the skipped file");
    assert_unchanged(mgr.rollback_changes(&task.id, None, AgentChangesView::SinceStart).await.unwrap_err());
    assert_unchanged(mgr.rollback_changes(&task.id, None, AgentChangesView::LastTurn).await.unwrap_err());
    assert_unchanged(mgr.rollback(&task.id, 0, true).await.unwrap_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn reopening_prunes_inactive_checkpoints_and_preserves_fork_baselines() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("a.txt", "base\n");
    repo.commit("init");
    repo.write("a.txt", "user edit\n");
    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    let request = || NewAgentTask { prompt: text("Hello"), provider: "claude".into(), ..Default::default() };
    let task = mgr.create(request()).await.unwrap();
    let parent = mgr.create(NewAgentTask { idle: true, ..request() }).await.unwrap();
    one_turn(&mgr, &task.id, None, || repo.write("a.txt", "agent edit\n")).await;
    let fork = mgr.create(NewAgentTask { idle: true, ..request() }).await.unwrap();
    let store = repo.dir.join("store");
    let task_filename = |id: &str| store.join(format!("{id}.json"));
    let baseline = |id: &str| store.join(format!("{id}.before"));
    let turn_dir = store.join(format!("{}.turn", task.id));
    let entries = mgr.entries(&task.id, None).unwrap();
    let shared = Arc::downgrade(&mgr.shared);
    mgr.shutdown();
    drop(mgr);
    tokio::time::timeout(Duration::from_secs(5), async {
        while shared.upgrade().is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the closed project's tasks and store lease should be released");

    let saved = |id: &str| serde_json::from_slice::<Value>(&std::fs::read(task_filename(id)).unwrap()).unwrap();
    let save = |id: &str, file: Value| std::fs::write(task_filename(id), serde_json::to_vec(&file).unwrap()).unwrap();
    let older = now_ms() - 31.0 * 24.0 * 60.0 * 60.0 * 1_000.0;
    for old in [&task, &parent] {
        let mut file = saved(&old.id);
        file["task"]["updatedMs"] = json!(older);
        save(&old.id, file);
    }
    let mut fork_file = saved(&fork.id);
    let parent_file = saved(&parent.id);
    fork_file["saved"] = parent_file["saved"].clone();
    fork_file["before"] = parent_file["before"].clone();
    save(&fork.id, fork_file);
    assert!(turn_dir.is_dir());
    assert!(baseline(&task.id).is_dir());
    assert!(baseline(&parent.id).is_dir());

    let reopened = manager(&repo.dir, Arc::new(FakeAgent::default()));
    assert!(!turn_dir.exists());
    assert!(!baseline(&task.id).exists());
    assert!(baseline(&parent.id).is_dir());
    assert_eq!(reopened.entries(&task.id, None).unwrap(), entries);
    let error = reopened.rollback(&task.id, 0, true).await.unwrap_err();
    assert_eq!(error.message, checkpoint_retention::EXPIRED);
    for view in [AgentChangesView::SinceStart, AgentChangesView::LastTurn] {
        let error = reopened.rollback_changes(&task.id, None, view).await.unwrap_err();
        assert_eq!(error.message, checkpoint_retention::EXPIRED);
    }
    assert_eq!(repo.read("a.txt"), "agent edit\n");
    assert_eq!(reopened.entries(&task.id, None).unwrap(), entries);
    assert!(reopened.turn_changes(&task.id).await.unwrap().iter().any(|change| change.rel_path == "a.txt"));
    one_turn(&reopened, &task.id, Some("New turn"), || repo.write("a.txt", "new edit\n")).await;
    reopened.rollback(&task.id, 1, true).await.unwrap();
    assert_eq!(repo.read("a.txt"), "agent edit\n");
    reopened.rollback(&task.id, 0, false).await.unwrap();
    one_turn(&reopened, &task.id, Some("Start over"), || repo.write("a.txt", "restarted edit\n")).await;
    reopened.rollback(&task.id, 0, true).await.unwrap();
    assert_eq!(repo.read("a.txt"), "agent edit\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn reopening_expires_interrupted_checkpoints_but_pins_live_workers() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("tracked.txt", "base\n");
    repo.commit("init");
    repo.write("tracked.txt", "user edits\n");
    let store = repo.dir.join("store");
    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    let mut tasks = Vec::new();
    for _ in 0..3 {
        let task = mgr
            .create(NewAgentTask { prompt: text("Hello"), provider: "claude".into(), idle: true, ..Default::default() })
            .await
            .unwrap();
        tasks.push(task.id);
    }
    drop(mgr);

    let older = now_ms() - 31.0 * 24.0 * 60.0 * 60.0 * 1_000.0;
    let saved_task = |id: &str| store.join(format!("{id}.json"));
    let baseline = |id: &str| store.join(format!("{id}.before"));
    let turn_dir = |id: &str| store.join(format!("{id}.turn"));
    let background = json!([{ "id": "b1", "kind": "local_bash", "description": "Running task", "startedMs": older }]);
    let saved_states = [(AgentStatus::Running, false), (AgentStatus::Ready, true), (AgentStatus::Running, true)];
    for (id, (status, has_background)) in tasks.iter().zip(saved_states) {
        let path = saved_task(id);
        let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        saved["task"]["updatedMs"] = json!(older);
        saved["task"]["status"] = json!(status);
        if has_background {
            saved["task"]["background"] = background.clone();
        }
        std::fs::write(path, serde_json::to_vec(&saved).unwrap()).unwrap();
        assert!(baseline(id).is_dir());
        std::fs::create_dir(turn_dir(id)).unwrap();
        std::fs::write(turn_dir(id).join("copy"), b"checkpoint").unwrap();
    }
    let live = tasks.last().unwrap();
    let live_bytes = std::fs::read(saved_task(live)).unwrap();
    let reopened = manager_at_with_live_tasks(
        &repo.dir,
        &repo.dir.join("models.json"),
        Arc::new(FakeAgent::default()),
        &HashSet::from([live.clone()]),
    );
    for (index, id) in tasks[..2].iter().enumerate() {
        let task = reopened.task(id).unwrap();
        let state = task.state.lock();
        assert_eq!(state.task.status, AgentStatus::Ready);
        assert_eq!(state.task.interrupted.is_some(), index == 0);
        assert!(state.task.background.is_empty());
        assert!(!baseline(id).exists(), "inactive baseline for {id}");
        assert!(!turn_dir(id).exists(), "inactive turn for {id}");
    }
    let task = reopened.task(live).unwrap();
    assert_eq!(task.state.lock().task.status, AgentStatus::Running);
    assert_eq!(task.state.lock().task.background.len(), 1);
    assert!(baseline(live).is_dir());
    assert!(turn_dir(live).join("copy").is_file());
    assert_eq!(std::fs::read(saved_task(live)).unwrap(), live_bytes);
}

#[tokio::test(flavor = "multi_thread")]
async fn reopening_an_over_budget_store_expires_the_oldest_eligible_checkpoint() {
    const MIB: u64 = 1024 * 1024;
    let repo = Checkout::new(Eol::Lf);
    repo.write("tracked.txt", "base");
    repo.commit("init");
    repo.write("tracked.txt", "user edit");
    let store = repo.dir.join("store");
    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    let mut ids = Vec::new();
    for _ in 0..6 {
        let task = mgr
            .create(NewAgentTask { prompt: text("Hello"), provider: "claude".into(), idle: true, ..Default::default() })
            .await
            .unwrap();
        ids.push(task.id);
    }
    drop(mgr);

    let [live, queued, shared, oldest, newer, fork] = ids.as_slice() else { unreachable!() };
    let baseline = |id: &str| store.join(format!("{id}.before"));
    let turns = |id: &str| store.join(format!("{id}.turn"));

    let now = now_ms();
    for (index, (id, turn_mib)) in ids.iter().zip([1024, 1024, 768, 768, 128, 0]).enumerate() {
        let task_path = store.join(format!("{id}.json"));
        let mut file: Value = serde_json::from_slice(&std::fs::read(&task_path).unwrap()).unwrap();
        file["task"]["updatedMs"] = json!(now - (6 - index) as f64 * 60_000.0);
        if id == live {
            file["task"]["status"] = json!(AgentStatus::Running);
        } else if id == queued {
            file["task"]["queue"] = json!([AgentQueued { id: "queued".into(), prompt: text("Next"), scheduled: None }]);
        } else if id == fork {
            file["saved"] = json!(format!("{shared}.before"));
        }
        std::fs::write(task_path, serde_json::to_vec(&file).unwrap()).unwrap();
        if turn_mib > 0 {
            std::fs::create_dir(turns(id)).unwrap();
            sized_checkpoint_file(&turns(id).join("copy"), turn_mib * MIB);
        }
    }
    // The baseline contributes to crossing 4 GiB. Removing it and the oldest
    // eligible task's turns takes the store below 3 GiB.
    sized_checkpoint_file(&baseline(oldest).join("copy"), 768 * MIB);
    let reopened = manager_at_with_live_tasks(
        &repo.dir,
        &repo.dir.join("models.json"),
        Arc::new(FakeAgent::default()),
        &HashSet::from([live.clone()]),
    );
    assert!(!baseline(oldest).exists());
    assert!(!turns(oldest).exists());
    assert!(reopened.task_snapshot(oldest).unwrap().baseline_checkpoint_expired());
    for id in [live, queued, shared, newer] {
        assert!(baseline(id).is_dir(), "{id} baseline");
        assert!(turns(id).is_dir(), "{id} turns");
        assert!(reopened.task_snapshot(id).unwrap().expired_checkpoints.is_none(), "{id} still rolls back");
    }
}
