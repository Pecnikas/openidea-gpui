use crate::manager::AgentManager;
use crate::model::{AgentChangesView, Isolation, NewAgentTask};
use crate::tests::changes::turns::{Checkout, EOLS, Eol, one_turn};
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, manager};
use ide_core::IpcPath;

use std::sync::Arc;

/// A local task whose first turn did `work`, with the files the turn changed recorded as its own.
async fn task_after(repo: &Checkout, work: impl FnOnce()) -> (AgentManager, String) {
    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    let new = NewAgentTask {
        prompt: text("Hello"),
        provider: "claude".into(),
        isolation: Isolation::Local,
        ..Default::default()
    };
    let id = mgr.create(new).await.unwrap().id;
    one_turn(&mgr, &id, None, work).await;
    (mgr, id)
}

async fn whole_task(mgr: &AgentManager, id: &str) -> Vec<(String, ide_vcs::ChangeKind, u32, u32)> {
    let changes = mgr.changes(id).await.unwrap();
    changes.into_iter().map(|c| (c.rel_path, c.kind, c.added, c.removed)).collect()
}

/// The left side of the Whole Task diff of `rel`, with LF line endings.
async fn whole_task_base(mgr: &AgentManager, id: &str, repo: &Checkout, rel: &str) -> Option<String> {
    let text = mgr.base_text(id, repo.dir.join(rel), AgentChangesView::SinceStart).await.unwrap();
    text.map(|text| text.replace("\r\n", "\n"))
}

async fn roll_back_whole_task(mgr: &AgentManager, id: &str) {
    mgr.rollback_changes(id, None, AgentChangesView::SinceStart).await.unwrap();
    assert!(whole_task(mgr, id).await.is_empty());
}

fn numbered_lines(count: usize) -> String {
    (1..=count).map(|n| format!("line {n}\n")).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn whole_task_untracked_edit_counts_only_the_agents_lines() {
    for eol in EOLS {
        let repo = Checkout::new(eol);
        repo.write("a.txt", "base\n");
        repo.commit("init");
        let mine = numbered_lines(216);
        repo.write("mine.md", &mine);
        let (mgr, id) = task_after(&repo, || repo.write("mine.md", &mine.replace("line 100\n", "agent\n"))).await;

        assert_eq!(whole_task(&mgr, &id).await, [("mine.md".into(), ide_vcs::ChangeKind::Modified, 1, 1)], "{eol:?}");
        assert_eq!(whole_task_base(&mgr, &id, &repo, "mine.md").await.as_deref(), Some(mine.as_str()), "{eol:?}");
        roll_back_whole_task(&mgr, &id).await;
        assert_eq!(repo.read("mine.md"), mine, "{eol:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn whole_task_dirty_edit_leaves_the_users_lines_out() {
    for eol in EOLS {
        let repo = Checkout::new(eol);
        repo.write("a.txt", "one\ntwo\nthree\nfour\nfive\n");
        repo.commit("init");
        let mine = "MINE\none\ntwo\nthree\nfour\nfive\n";
        repo.write("a.txt", mine);
        let (mgr, id) = task_after(&repo, || repo.write("a.txt", &mine.replace("five", "agent"))).await;

        assert_eq!(whole_task(&mgr, &id).await, [("a.txt".into(), ide_vcs::ChangeKind::Modified, 1, 1)], "{eol:?}");
        assert_eq!(whole_task_base(&mgr, &id, &repo, "a.txt").await.as_deref(), Some(mine), "{eol:?}");
        roll_back_whole_task(&mgr, &id).await;
        assert_eq!(repo.read("a.txt"), mine, "{eol:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn whole_task_untracked_deleted_file_is_listed_and_rolls_back() {
    for eol in EOLS {
        let repo = Checkout::new(eol);
        repo.write("a.txt", "base\n");
        repo.commit("init");
        repo.write("mine.txt", "one\ntwo\n");
        let (mgr, id) = task_after(&repo, || std::fs::remove_file(repo.dir.join("mine.txt")).unwrap()).await;

        assert_eq!(whole_task(&mgr, &id).await, [("mine.txt".into(), ide_vcs::ChangeKind::Deleted, 0, 2)], "{eol:?}");
        assert_eq!(whole_task_base(&mgr, &id, &repo, "mine.txt").await.as_deref(), Some("one\ntwo\n"), "{eol:?}");
        roll_back_whole_task(&mgr, &id).await;
        assert_eq!(repo.read("mine.txt"), "one\ntwo\n", "{eol:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn whole_task_dirty_reverted_files_are_listed_and_roll_back() {
    use ide_vcs::ChangeKind::{Added, Modified};
    for eol in EOLS {
        let repo = Checkout::new(eol);
        repo.write("a.txt", "base\n");
        repo.write("gone.txt", "base\n");
        repo.commit("init");
        repo.write("a.txt", "base\nmine\n");
        std::fs::remove_file(repo.dir.join("gone.txt")).unwrap();
        let (mgr, id) = task_after(&repo, || repo.git(&["checkout", "-q", "--", "."])).await;

        // Git sees nothing: the files are as committed, and the user's own changes are lost.
        assert_eq!(
            whole_task(&mgr, &id).await,
            [("a.txt".into(), Modified, 0, 1), ("gone.txt".into(), Added, 1, 0)],
            "{eol:?}"
        );
        assert_eq!(whole_task_base(&mgr, &id, &repo, "a.txt").await.as_deref(), Some("base\nmine\n"), "{eol:?}");
        assert_eq!(whole_task_base(&mgr, &id, &repo, "gone.txt").await, None, "{eol:?}");
        roll_back_whole_task(&mgr, &id).await;
        assert_eq!(repo.read("a.txt"), "base\nmine\n", "{eol:?}");
        assert!(!repo.dir.join("gone.txt").exists(), "{eol:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn whole_task_back_to_start_lists_nothing() {
    for eol in EOLS {
        let repo = Checkout::new(eol);
        repo.write("a.txt", "base\n");
        repo.commit("init");
        repo.write("a.txt", "mine\n");
        repo.write("new.txt", "mine\n");
        let (mgr, id) = task_after(&repo, || {
            repo.write("a.txt", "agent\n");
            repo.write("new.txt", "agent\n");
        })
        .await;
        assert_eq!(whole_task(&mgr, &id).await.len(), 2, "{eol:?}");
        one_turn(&mgr, &id, Some("Hello"), || {
            repo.write("a.txt", "mine\n");
            repo.write("new.txt", "mine\n");
        })
        .await;
        assert_eq!(whole_task(&mgr, &id).await, [], "{eol:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn whole_task_renamed_file_is_compared_with_its_source_at_the_start() {
    use ide_vcs::ChangeKind::{Added, Modified, Renamed};
    for eol in EOLS {
        let repo = Checkout::new(eol);
        let committed = numbered_lines(20);
        repo.write("old.txt", &committed);
        repo.write("moved.txt", &numbered_lines(40));
        repo.write("dropped.txt", &numbered_lines(60));
        repo.commit("init");
        let mine = format!("{committed}mine\n");
        repo.write("old.txt", &mine);
        // The user's own rename and deletion, before the task.
        repo.git(&["mv", "moved.txt", "renamed.txt"]);
        std::fs::remove_file(repo.dir.join("dropped.txt")).unwrap();
        let (mgr, id) = task_after(&repo, || {
            repo.git(&["mv", "old.txt", "new.txt"]);
            repo.write("new.txt", &mine.replace("line 7\n", "agent\n"));
            repo.write("renamed.txt", &numbered_lines(41));
            // Git takes it for the file the user deleted, moved here.
            repo.write("copy.txt", &numbered_lines(60));
            repo.git(&["add", "copy.txt"]);
        })
        .await;

        let changes = mgr.changes(&id).await.unwrap();
        let rows: Vec<_> =
            changes.iter().map(|c| (c.rel_path.as_str(), c.old_path.as_deref(), c.kind, c.added, c.removed)).collect();
        assert_eq!(
            rows,
            [
                ("copy.txt", None, Added, 60, 0),
                ("new.txt", Some("old.txt"), Renamed, 1, 1),
                ("renamed.txt", None, Modified, 1, 0),
            ],
            "{eol:?}"
        );
        assert_eq!(whole_task_base(&mgr, &id, &repo, "new.txt").await.as_deref(), Some(mine.as_str()), "{eol:?}");
        assert_eq!(whole_task_base(&mgr, &id, &repo, "copy.txt").await, None, "{eol:?}");
        assert_eq!(whole_task_base(&mgr, &id, &repo, "renamed.txt").await, Some(numbered_lines(40)), "{eol:?}");
        roll_back_whole_task(&mgr, &id).await;
        assert_eq!(repo.read("old.txt"), mine, "{eol:?}");
        assert_eq!(repo.read("renamed.txt"), numbered_lines(40), "{eol:?}");
        for gone in ["new.txt", "copy.txt", "moved.txt", "dropped.txt"] {
            assert!(!repo.dir.join(gone).exists(), "{eol:?}: {gone}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn whole_task_grouped_local_changes_are_the_whole_tasks() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("a.txt", "base\n");
    repo.commit("init");
    repo.write("mine.txt", &numbered_lines(10));
    repo.write("lost.txt", "mine\n");
    let (mgr, id) = task_after(&repo, || {
        repo.write("mine.txt", &numbered_lines(10).replace("line 3\n", "agent\n"));
        std::fs::remove_file(repo.dir.join("lost.txt")).unwrap();
    })
    .await;
    let grouped = mgr.grouped_changes(&id).await.unwrap();
    let uncommitted: Vec<_> =
        grouped.uncommitted.into_iter().map(|c| (c.rel_path, c.kind, c.added, c.removed)).collect();
    assert_eq!(
        uncommitted,
        [
            ("lost.txt".into(), ide_vcs::ChangeKind::Deleted, 0, 1),
            ("mine.txt".into(), ide_vcs::ChangeKind::Modified, 1, 1)
        ]
    );
    assert_eq!(uncommitted, whole_task(&mgr, &id).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn whole_task_committed_file_is_listed_again_once_it_changes() {
    for eol in EOLS {
        let repo = Checkout::new(eol);
        repo.write("a.txt", "base\n");
        repo.commit("init");
        repo.write("a.txt", "base\nmine\n");
        repo.write("new.txt", "mine\n");
        repo.write("lost.txt", "mine\n");
        let (mgr, id) = task_after(&repo, || {
            repo.write("a.txt", "base\nmine\nagent\n");
            repo.write("new.txt", "mine\nagent\n");
            repo.commit("keep");
            std::fs::remove_file(repo.dir.join("lost.txt")).unwrap();
            repo.git(&["rm", "-q", "--cached", "lost.txt"]);
            repo.git(&["commit", "-q", "--amend", "-m", "keep"]);
        })
        .await;
        // The commit took the first two; what became of the third is in no commit.
        let lost = ("lost.txt".to_owned(), ide_vcs::ChangeKind::Deleted, 0, 1);
        assert_eq!(whole_task(&mgr, &id).await, std::slice::from_ref(&lost), "{eol:?}");

        one_turn(&mgr, &id, Some("Hello"), || repo.write("a.txt", "base\nmine\nagent\nagain\n")).await;
        assert_eq!(
            whole_task(&mgr, &id).await,
            [("a.txt".into(), ide_vcs::ChangeKind::Modified, 2, 0), lost],
            "{eol:?}"
        );
        // The diff shows what a rollback brings back.
        assert_eq!(whole_task_base(&mgr, &id, &repo, "a.txt").await.as_deref(), Some("base\nmine\n"), "{eol:?}");
        mgr.rollback_changes(&id, None, AgentChangesView::SinceStart).await.unwrap();
        assert_eq!(repo.read("a.txt"), "base\nmine\n", "{eol:?}");
        assert_eq!(repo.read("lost.txt"), "mine\n", "{eol:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn whole_task_regenerated_folders_deleted_by_the_task_are_not_listed() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("a.txt", "base\n");
    repo.commit("init");
    std::fs::create_dir_all(repo.dir.join("node_modules/pkg")).unwrap();
    repo.write("node_modules/pkg/index.js", "dependency\n");
    let (mgr, id) = task_after(&repo, || {
        std::fs::remove_dir_all(repo.dir.join("node_modules")).unwrap();
        repo.write("a.txt", "agent\n");
    })
    .await;
    assert_eq!(whole_task(&mgr, &id).await, [("a.txt".into(), ide_vcs::ChangeKind::Modified, 1, 1)]);
    roll_back_whole_task(&mgr, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn whole_task_nested_repository_files_are_compared_with_the_start() {
    use ide_vcs::ChangeKind::{Deleted, Modified};
    let repo = Checkout::new(Eol::Lf);
    let nested = repo.dir.join("libs/validation");
    std::fs::create_dir_all(&nested).unwrap();
    let inner = Checkout { _tmp: tempfile::tempdir().unwrap(), dir: nested.clone(), eol: Eol::Lf };
    inner.git(&["init", "-q", "-b", "main"]);
    repo.write("libs/validation/tracked.txt", "base\n");
    inner.commit("init");
    repo.write("a.txt", "base\n");
    repo.git(&["add", "a.txt", ".gitignore"]);
    repo.git(&["commit", "-q", "-m", "init"]);
    let mine = numbered_lines(10);
    repo.write("libs/validation/mine.txt", &mine);
    repo.write("libs/validation/lost.txt", "mine\n");
    let (mgr, id) = task_after(&repo, || {
        repo.write("libs/validation/mine.txt", &mine.replace("line 3\n", "agent\n"));
        std::fs::remove_file(nested.join("lost.txt")).unwrap();
    })
    .await;

    assert_eq!(
        whole_task(&mgr, &id).await,
        [("libs/validation/lost.txt".into(), Deleted, 0, 1), ("libs/validation/mine.txt".into(), Modified, 1, 1)]
    );
    let repos: Vec<_> = mgr.changes(&id).await.unwrap().into_iter().map(|c| c.repo).collect();
    assert_eq!(repos, [Some(IpcPath(nested.clone())), Some(IpcPath(nested.clone()))]);
    assert_eq!(whole_task_base(&mgr, &id, &repo, "libs/validation/mine.txt").await, Some(mine.clone()));
    roll_back_whole_task(&mgr, &id).await;
    assert_eq!(repo.read("libs/validation/mine.txt"), mine);
    assert_eq!(repo.read("libs/validation/lost.txt"), "mine\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn whole_task_without_copy_lists_files_without_counts_and_explains_the_diff() {
    use ide_vcs::ChangeKind::{Deleted, Modified};
    let repo = Checkout::new(Eol::Lf);
    repo.write("a.txt", "base\n");
    repo.commit("init");
    repo.write("a.txt", "mine\n");
    repo.write("gone.txt", "mine\n");
    let large = "x".repeat(8 * 1024 * 1024 + 1);
    repo.write("large.txt", &large);
    let (mgr, id) = task_after(&repo, || {
        repo.write("a.txt", "agent\n");
        std::fs::remove_file(repo.dir.join("gone.txt")).unwrap();
        repo.write("large.txt", "agent\n");
    })
    .await;
    assert_eq!(
        whole_task(&mgr, &id).await,
        [("a.txt".into(), Modified, 1, 1), ("gone.txt".into(), Deleted, 0, 1), ("large.txt".into(), Modified, 0, 0)]
    );
    let base = async |rel: &str| mgr.base_text(&id, repo.dir.join(rel), AgentChangesView::SinceStart).await;
    assert!(base("large.txt").await.unwrap_err().message.contains("large.txt"));

    // The copies are gone, as after the task's checkpoint was dropped.
    std::fs::remove_dir_all(repo.dir.join(format!("store/{id}.before"))).unwrap();
    assert_eq!(
        whole_task(&mgr, &id).await,
        [("a.txt".into(), Modified, 0, 0), ("gone.txt".into(), Deleted, 0, 0), ("large.txt".into(), Modified, 0, 0)]
    );
    for rel in ["a.txt", "gone.txt", "large.txt"] {
        assert!(base(rel).await.unwrap_err().message.contains(rel));
    }
    mgr.rollback_changes(&id, None, AgentChangesView::SinceStart).await.unwrap_err();
    assert_eq!(repo.read("a.txt"), "agent\n");
    assert!(!repo.dir.join("gone.txt").exists());
}
