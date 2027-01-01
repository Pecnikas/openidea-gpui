use crate::manager::AgentManager;
use crate::model::{AgentChangesView, AgentEntry, AgentStatus, AgentTask, AgentTurnSummary, Isolation, NewAgentTask};
use crate::task::turn::checkout::{MAX_SUMMARY_BYTES, turn_starts};
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, delete_with_worktree, manager, wait_for};
use ide_core::IpcPath;

use std::path::{Path, PathBuf};
use std::sync::Arc;

#[tokio::test(flavor = "multi_thread")]
async fn rolling_back_restores_the_start_of_the_task_and_keeps_the_users_own_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = dunce::canonicalize(tmp.path()).unwrap();
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(&dir)
            .status()
            .unwrap()
            .success();
        assert!(ok, "{args:?}");
    };
    let write = |rel: &str, text: &str| std::fs::write(dir.join(rel), text).unwrap();
    let read = |rel: &str| std::fs::read_to_string(dir.join(rel)).unwrap();
    git(&["init", "-q", "-b", "main"]);
    write(".gitignore", "store/\nworktrees/\nagents/\nmodels.json\n");
    write("mine.txt", "base\n");
    write("other.txt", "base\n");
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "init"]);
    // The user's own uncommitted edit, before the task starts.
    write("mine.txt", "my edit\n");

    let mgr = manager(&dir, Arc::new(FakeAgent::default()));
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("Hello"),
            provider: "claude".into(),
            config: Vec::new(),
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    // What the agent did, while its turn ran.
    write("mine.txt", "my edit\nand the agent's\n");
    write("other.txt", "agent\n");
    write("new.txt", "agent\n");
    mgr.cancel(&task.id, None).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    // The user's (or another task's) work between turns is not the task's.
    write("later.txt", "mine\n");
    async fn changed(mgr: &AgentManager, id: &str) -> Vec<String> {
        mgr.changes(id).await.unwrap().into_iter().map(|c| c.rel_path).collect()
    }
    assert_eq!(changed(&mgr, &task.id).await, ["mine.txt", "new.txt", "other.txt"]);

    mgr.rollback_changes(&task.id, Some(vec!["other.txt".into()]), AgentChangesView::SinceStart).await.unwrap();
    assert_eq!(read("other.txt"), "base\n");
    assert_eq!(changed(&mgr, &task.id).await, ["mine.txt", "new.txt"]);

    // After a restart, from the saved copy.
    mgr.shutdown();
    let mgr = manager(&dir, Arc::new(FakeAgent::default()));
    mgr.rollback_changes(&task.id, None, AgentChangesView::SinceStart).await.unwrap();
    assert_eq!(read("mine.txt"), "my edit\n", "the user's edit stays");
    assert!(!dir.join("new.txt").exists());
    assert_eq!(read("later.txt"), "mine\n", "not the task's to roll back");
    assert!(changed(&mgr, &task.id).await.is_empty());

    mgr.delete(&task.id, None, false).await.unwrap();
    assert!(!dir.join("store").join(format!("{}.before", task.id)).exists());
}

/// A git repository in a temporary folder, for local tasks whose checkout moves under them.
pub(in crate::tests) struct Checkout {
    pub(super) _tmp: tempfile::TempDir,
    pub(in crate::tests) dir: PathBuf,
    pub(super) eol: Eol,
}

/// How the checkout keeps line endings: as committed, or CRLF on disk with `core.autocrlf`
/// (Git for Windows' default), where the files' bytes never equal the committed blobs.
#[derive(Debug, Clone, Copy)]
pub(in crate::tests) enum Eol {
    Lf,
    Crlf,
}

pub(super) const EOLS: [Eol; 2] = [Eol::Lf, Eol::Crlf];

impl Checkout {
    pub(in crate::tests) fn new(eol: Eol) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = dunce::canonicalize(tmp.path()).unwrap();
        let checkout = Self { _tmp: tmp, dir, eol };
        checkout.git(&["init", "-q", "-b", "main"]);
        let autocrlf = match eol {
            Eol::Lf => "false",
            Eol::Crlf => "true",
        };
        checkout.git(&["config", "core.autocrlf", autocrlf]);
        checkout.write(".gitignore", "store/\nworktrees/\nagents/\nmodels.json\n");
        checkout
    }

    pub(super) fn git(&self, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(&self.dir)
            .status()
            .unwrap()
            .success();
        assert!(ok, "{args:?}");
    }

    pub(in crate::tests) fn commit(&self, message: &str) {
        self.git(&["add", "."]);
        self.git(&["commit", "-q", "-m", message]);
    }

    pub(in crate::tests) fn write(&self, rel: &str, text: &str) {
        let text = match self.eol {
            Eol::Lf => text.to_owned(),
            Eol::Crlf => text.replace('\n', "\r\n"),
        };
        std::fs::write(self.dir.join(rel), text).unwrap();
    }

    /// The file's text with LF line endings (a rollback writes the committed bytes back).
    pub(in crate::tests) fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.dir.join(rel)).unwrap().replace("\r\n", "\n")
    }

    /// A local task, stopped so it can be rolled back.
    async fn task(&self) -> (AgentManager, AgentTask) {
        let mgr = manager(&self.dir, Arc::new(FakeAgent::default()));
        let task = mgr
            .create(NewAgentTask {
                project_root: None,
                prompt: text("Hello"),
                provider: "claude".into(),
                config: Vec::new(),
                isolation: Isolation::Local,
                base: None,
                ..Default::default()
            })
            .await
            .unwrap();
        wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
        mgr.cancel(&task.id, None).unwrap();
        wait_for(&mgr, &task.id, AgentStatus::Ready).await;
        count_every_change(&mgr, &task.id);
        (mgr, task)
    }
}

/// Counts every change in the checkout as the task's, as for a task saved before tasks
/// recorded what their turns changed: for tests that change files outside a turn.
pub(in crate::tests) fn count_every_change(mgr: &AgentManager, id: &str) {
    mgr.task(id).unwrap().state.lock().touched = None;
}

pub(in crate::tests) async fn changed(mgr: &AgentManager, id: &str) -> Vec<String> {
    mgr.changes(id).await.unwrap().into_iter().map(|c| c.rel_path).collect()
}

/// Waits until the turn asks for permission, runs `work` (what the agent does), then stops it.
pub(in crate::tests) async fn one_turn(mgr: &AgentManager, id: &str, prompt: Option<&str>, work: impl FnOnce()) {
    if let Some(prompt) = prompt {
        mgr.prompt(id, text(prompt), false).await.unwrap();
    }
    wait_for(mgr, id, AgentStatus::NeedsInput).await;
    work();
    mgr.cancel(id, None).unwrap();
    wait_for(mgr, id, AgentStatus::Ready).await;
}

pub(super) async fn turn_changed(mgr: &AgentManager, id: &str) -> Vec<(String, ide_vcs::ChangeKind, u32, u32)> {
    let changes = mgr.turn_changes(id).await.unwrap();
    changes.into_iter().map(|c| (c.rel_path, c.kind, c.added, c.removed)).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_records_the_summary_of_what_it_changed() {
    let summaries = |mgr: &AgentManager, id: &str| -> Vec<Option<AgentTurnSummary>> {
        let entries = mgr.entries(id, None).unwrap();
        let of =
            |e: &AgentEntry| if let AgentEntry::User { turn_summary, .. } = e { Some(*turn_summary) } else { None };
        entries.iter().filter_map(of).collect()
    };
    for isolation in [Isolation::Local, Isolation::Worktree] {
        let repo = Checkout::new(Eol::Lf);
        repo.write("a.txt", "base\n");
        repo.commit("init");
        let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
        let task = mgr
            .create(NewAgentTask { prompt: text("Hello"), provider: "claude".into(), isolation, ..Default::default() })
            .await
            .unwrap();
        let cwd = task.cwd.0.clone();
        wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
        assert_eq!(summaries(&mgr, &task.id), [None]);
        one_turn(&mgr, &task.id, None, || {
            std::fs::write(cwd.join("a.txt"), "turn 1\n").unwrap();
            std::fs::write(cwd.join("one.txt"), "one\ntwo\n").unwrap();
            std::fs::write(cwd.join("large.txt"), "y\n".repeat(MAX_SUMMARY_BYTES)).unwrap();
        })
        .await;
        let first = Some(AgentTurnSummary { files: 3, added: 3, removed: 1 });
        assert_eq!(summaries(&mgr, &task.id), [first], "{isolation:?}");

        // A turn that changes nothing says nothing, and the earlier one keeps its summary after a restart.
        one_turn(&mgr, &task.id, Some("more"), || {}).await;
        assert_eq!(summaries(&mgr, &task.id), [first, None], "{isolation:?}");
        mgr.shutdown();
        let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
        assert_eq!(summaries(&mgr, &task.id), [first, None], "{isolation:?}");
        mgr.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_lists_what_it_changed_in_a_nested_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let root = base.join("project");
    for repo in [root.clone(), root.join("libs/validation")] {
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        for args in [&["init", "-q", "-b", "main"][..], &["add", "a.txt"], &["commit", "-q", "-m", "init"]] {
            let ok = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(&repo)
                .status()
                .unwrap()
                .success();
            assert!(ok, "{args:?}");
        }
    }
    let mgr = manager(&base.join("ide"), Arc::new(FakeAgent::default()));
    let task = mgr
        .create(NewAgentTask {
            project_root: Some(IpcPath(root.clone())),
            prompt: text("Hello"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    one_turn(&mgr, &task.id, None, || {
        std::fs::write(root.join("a.txt"), "two\n").unwrap();
        std::fs::write(root.join("libs/validation/b.txt"), "new\n").unwrap();
    })
    .await;
    let changed: Vec<(String, Option<IpcPath>)> =
        mgr.changes(&task.id).await.unwrap().into_iter().map(|c| (c.rel_path, c.repo)).collect();
    assert_eq!(
        changed,
        [
            ("a.txt".to_owned(), Some(IpcPath(root.clone()))),
            ("libs/validation/b.txt".to_owned(), Some(IpcPath(root.join("libs/validation")))),
        ]
    );
    mgr.rollback_changes(&task.id, None, AgentChangesView::SinceStart).await.unwrap();
    assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "one\n");
    assert!(!root.join("libs/validation/b.txt").exists());
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_last_turn_of_a_task_spans_nested_repositories() {
    use ide_vcs::ChangeKind::{Added, Modified};
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let root = base.join("project");
    let nested = root.join("libs/validation");
    let git = |repo: &Path, args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(repo)
            .status()
            .unwrap()
            .success();
        assert!(ok, "{args:?}");
    };
    for repo in [&root, &nested] {
        std::fs::create_dir_all(repo).unwrap();
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        git(repo, &["init", "-q", "-b", "main"]);
        git(repo, &["add", "a.txt"]);
        git(repo, &["commit", "-q", "-m", "init"]);
    }
    let mgr = manager(&base.join("ide"), Arc::new(FakeAgent::default()));
    let task = mgr
        .create(NewAgentTask {
            project_root: Some(IpcPath(root.clone())),
            prompt: text("Hello"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    one_turn(&mgr, &task.id, None, || std::fs::write(root.join("a.txt"), "two\n").unwrap()).await;
    one_turn(&mgr, &task.id, Some("more"), || {
        std::fs::write(nested.join("a.txt"), "two\n").unwrap();
        std::fs::write(nested.join("b.txt"), "new\n").unwrap();
        // Committed in the nested repository: still the turn's.
        std::fs::write(nested.join("c.txt"), "committed\n").unwrap();
        git(&nested, &["add", "c.txt"]);
        git(&nested, &["commit", "-q", "-m", "c"]);
    })
    .await;

    // Only the second turn's files, from the nested repository, named from the project.
    assert_eq!(
        turn_changed(&mgr, &task.id).await,
        [
            ("libs/validation/a.txt".into(), Modified, 1, 1),
            ("libs/validation/b.txt".into(), Added, 1, 0),
            ("libs/validation/c.txt".into(), Added, 1, 0),
        ]
    );
    let repos: Vec<_> = mgr.turn_changes(&task.id).await.unwrap().into_iter().map(|c| c.repo).collect();
    assert_eq!(repos, [Some(IpcPath(nested.clone())), Some(IpcPath(nested.clone())), Some(IpcPath(nested.clone()))]);
    let then = mgr.base_text(&task.id, nested.join("a.txt"), AgentChangesView::LastTurn).await.unwrap();
    assert_eq!(then.as_deref(), Some("one\n"));

    mgr.rollback_changes(&task.id, None, AgentChangesView::LastTurn).await.unwrap();
    assert_eq!(std::fs::read_to_string(nested.join("a.txt")).unwrap(), "one\n");
    assert!(!nested.join("b.txt").exists());
    assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "two\n", "the first turn's change stays");
    mgr.shutdown();
}

#[cfg(unix)]
#[tokio::test]
async fn selected_rollback_checks_linked_parents_before_putting_any_file_back() {
    use std::os::unix::fs::symlink;
    let repo = Checkout::new(Eol::Lf);
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir(repo.dir.join("sub")).unwrap();
    repo.write("a.txt", "original\n");
    repo.write("sub/c.txt", "inside\n");
    repo.commit("init");
    let (mgr, task) = repo.task().await;
    repo.write("a.txt", "edited\n");
    std::fs::remove_dir_all(repo.dir.join("sub")).unwrap();
    symlink(outside.path(), repo.dir.join("sub")).unwrap();

    let selected = Some(vec!["a.txt".into(), "sub/c.txt".into()]);
    mgr.rollback_changes(&task.id, selected, AgentChangesView::SinceStart).await.unwrap_err();
    assert_eq!(repo.read("a.txt"), "edited\n");
    assert!(!outside.path().join("c.txt").exists());

    mgr.rollback_changes(&task.id, None, AgentChangesView::SinceStart).await.unwrap();
    assert_eq!(repo.read("a.txt"), "original\n");
    assert_eq!(repo.read("sub/c.txt"), "inside\n");
    assert!(!outside.path().join("c.txt").exists());
    mgr.shutdown();
}

#[cfg(unix)]
#[tokio::test]
async fn rolling_back_a_task_puts_links_back_without_writing_through_them() {
    use std::os::unix::fs::symlink;
    for view in [AgentChangesView::SinceStart, AgentChangesView::LastTurn] {
        let repo = Checkout::new(Eol::Lf);
        repo.write("a.txt", "a\n");
        repo.write("b.txt", "b\n");
        symlink("a.txt", repo.dir.join("link")).unwrap();
        symlink("a.txt", repo.dir.join("gone")).unwrap();
        repo.commit("init");
        // The user's own retargeting, before the task.
        std::fs::remove_file(repo.dir.join("link")).unwrap();
        symlink("b.txt", repo.dir.join("link")).unwrap();
        let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
        let task = mgr
            .create(NewAgentTask {
                prompt: text("Hello"),
                provider: "claude".into(),
                isolation: Isolation::Local,
                ..Default::default()
            })
            .await
            .unwrap();
        one_turn(&mgr, &task.id, None, || {
            for link in ["link", "gone"] {
                std::fs::remove_file(repo.dir.join(link)).unwrap();
            }
            symlink("nowhere", repo.dir.join("link")).unwrap();
        })
        .await;

        mgr.rollback_changes(&task.id, None, view).await.unwrap();

        for (link, target) in [("link", "b.txt"), ("gone", "a.txt")] {
            assert_eq!(std::fs::read_link(repo.dir.join(link)).unwrap(), Path::new(target), "{view:?} {link}");
        }
        for (file, held) in [("a.txt", "a\n"), ("b.txt", "b\n")] {
            assert_eq!(std::fs::read_to_string(repo.dir.join(file)).unwrap(), held, "{view:?} {file}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_last_turn_lists_and_rolls_back_only_its_own_changes() {
    use ide_vcs::ChangeKind::{Added, Deleted, Modified};
    for isolation in [Isolation::Local, Isolation::Worktree] {
        for eol in EOLS {
            let repo = Checkout::new(eol);
            repo.write("a.txt", "base\n");
            repo.write("gone.txt", "base\n");
            repo.write("mine.txt", "base\n");
            repo.commit("init");
            let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
            let task = mgr
                .create(NewAgentTask {
                    prompt: text("Hello"),
                    provider: "claude".into(),
                    isolation,
                    ..Default::default()
                })
                .await
                .unwrap();
            let cwd = task.cwd.0.clone();
            let write = |rel: &str, text: &str| {
                let text = match eol {
                    Eol::Lf => text.to_owned(),
                    Eol::Crlf => text.replace('\n', "\r\n"),
                };
                std::fs::write(cwd.join(rel), text).unwrap();
            };
            let read = |rel: &str| std::fs::read_to_string(cwd.join(rel)).unwrap().replace("\r\n", "\n");
            let case = format!("{isolation:?} {eol:?}");
            assert!(mgr.turn_changes(&task.id).await.unwrap().is_empty(), "{case}: no turn has ended yet");

            one_turn(&mgr, &task.id, None, || {
                write("a.txt", "base\nturn 1\n");
                write("one.txt", "one\n");
            })
            .await;
            // The user's own work between the turns belongs to neither.
            write("mine.txt", "base\nmine\n");
            one_turn(&mgr, &task.id, Some("more"), || {
                write("a.txt", "base\nturn 1\nturn 2\n");
                write("one.txt", "one\ntwo\n");
                write("two.txt", "two\n");
                std::fs::remove_file(cwd.join("gone.txt")).unwrap();
            })
            .await;
            // And after the turn.
            write("later.txt", "mine\n");

            assert_eq!(
                turn_changed(&mgr, &task.id).await,
                [
                    ("a.txt".into(), Modified, 1, 0),
                    ("gone.txt".into(), Deleted, 0, 1),
                    ("one.txt".into(), Modified, 1, 0),
                    ("two.txt".into(), Added, 1, 0),
                ],
                "{case}"
            );
            let turn_base = |rel: &str| {
                let path = cwd.join(rel);
                let mgr = &mgr;
                let id = task.id.clone();
                async move {
                    let text = mgr.base_text(&id, path, AgentChangesView::LastTurn).await.unwrap();
                    text.map(|t| t.replace("\r\n", "\n"))
                }
            };
            assert_eq!(turn_base("a.txt").await.as_deref(), Some("base\nturn 1\n"), "{case}");
            assert_eq!(turn_base("gone.txt").await.as_deref(), Some("base\n"), "{case}");
            assert_eq!(turn_base("two.txt").await, None, "{case}");
            let whole: Vec<String> = changed(&mgr, &task.id).await;
            assert!(["a.txt", "one.txt"].iter().all(|f| whole.iter().any(|w| w == f)), "{case}: {whole:?}");

            // One file, then the rest, after a restart: from the copies saved as the turn started.
            mgr.rollback_changes(&task.id, Some(vec!["one.txt".into()]), AgentChangesView::LastTurn).await.unwrap();
            assert_eq!(read("one.txt"), "one\n", "{case}");
            assert_eq!(turn_changed(&mgr, &task.id).await.len(), 3, "{case}");
            mgr.shutdown();
            let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
            mgr.rollback_changes(&task.id, None, AgentChangesView::LastTurn).await.unwrap();
            assert_eq!(read("a.txt"), "base\nturn 1\n", "{case}");
            assert_eq!(read("gone.txt"), "base\n", "{case}");
            assert!(!cwd.join("two.txt").exists(), "{case}");
            assert_eq!(read("mine.txt"), "base\nmine\n", "{case}: the user's edit between turns stays");
            assert_eq!(read("later.txt"), "mine\n", "{case}: and the one after");
            assert!(mgr.turn_changes(&task.id).await.unwrap().is_empty(), "{case}");
            // The task's own changes from its first turn stay.
            let whole: Vec<String> = changed(&mgr, &task.id).await;
            assert!(["a.txt", "one.txt"].iter().all(|f| whole.iter().any(|w| w == f)), "{case}: {whole:?}");

            delete_with_worktree(&mgr, &task.id).await.unwrap();
            assert!(!repo.dir.join("store").join(format!("{}.turn", task.id)).exists(), "{case}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn rolling_back_to_a_message_puts_back_the_files_as_it_was_sent() {
    for isolation in [Isolation::Local, Isolation::Worktree] {
        let repo = Checkout::new(Eol::Lf);
        repo.write("a.txt", "base\n");
        repo.write("gone.txt", "base\n");
        repo.commit("init");
        let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
        let task = mgr
            .create(NewAgentTask { prompt: text("Hello"), provider: "claude".into(), isolation, ..Default::default() })
            .await
            .unwrap();
        let cwd = task.cwd.0.clone();
        let write = |rel: &str, text: &str| std::fs::write(cwd.join(rel), text).unwrap();
        let read = |rel: &str| std::fs::read_to_string(cwd.join(rel)).ok();
        let case = format!("{isolation:?}");

        one_turn(&mgr, &task.id, None, || write("a.txt", "base\nturn 1\n")).await;
        // The user's own work between the turns.
        write("mine.txt", "mine\n");
        one_turn(&mgr, &task.id, Some("more"), || {
            write("a.txt", "base\nturn 1\nturn 2\n");
            write("two.txt", "two\n");
        })
        .await;
        one_turn(&mgr, &task.id, Some("last"), || {
            write("a.txt", "base\nturn 1\nturn 2\nturn 3\n");
            std::fs::remove_file(cwd.join("gone.txt")).unwrap();
        })
        .await;
        // And after the last one.
        write("later.txt", "later\n");

        // After a restart: the turns' records are kept with the task.
        mgr.shutdown();
        let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
        let undone = mgr.rollback(&task.id, 1, true).await.unwrap().unwrap();
        assert_eq!(undone.text, "more", "{case}");
        assert_eq!(turn_starts(&mgr.entries(&task.id, None).unwrap()).len(), 1, "{case}");
        assert_eq!(read("a.txt").as_deref(), Some("base\nturn 1\n"), "{case}");
        assert_eq!(read("gone.txt").as_deref(), Some("base\n"), "{case}");
        assert_eq!(read("two.txt"), None, "{case}");
        // There before the message was sent.
        assert_eq!(read("mine.txt").as_deref(), Some("mine\n"), "{case}");
        let later = match isolation {
            // In the project's own checkout, a file no turn of the task changed is the user's.
            Isolation::Local => Some("later\n"),
            // In its own worktree, everything changed there since is the task's.
            Isolation::Worktree => None,
        };
        assert_eq!(read("later.txt").as_deref(), later, "{case}");
        assert_eq!(mgr.task(&task.id).unwrap().state.lock().history.turns.len(), 1, "{case}");

        // Without `files` they stay; the first message takes the task back to its start.
        one_turn(&mgr, &task.id, Some("retry"), || write("a.txt", "again\n")).await;
        mgr.rollback(&task.id, 1, false).await.unwrap();
        assert_eq!(read("a.txt").as_deref(), Some("again\n"), "{case}");
        mgr.rollback(&task.id, 0, true).await.unwrap();
        assert_eq!(read("a.txt").as_deref(), Some("base\n"), "{case}");
        assert!(mgr.task(&task.id).unwrap().state.lock().history.turns.is_empty(), "{case}");
        let left = std::fs::read_dir(repo.dir.join("store").join(format!("{}.turn", task.id)));
        assert!(left.map_or(true, |mut d| d.next().is_none()), "{case}: no copies left");
        delete_with_worktree(&mgr, &task.id).await.unwrap();
    }
}

async fn check_first_turn_command_stop(provider: &str) {
    let repo = Checkout::new(Eol::Lf);
    repo.write("a.txt", "before");
    repo.commit("init");
    let agent = Arc::new(FakeAgent { observe_file_on_stop: Some(repo.dir.join("a.txt")), ..Default::default() });
    let mgr = manager(&repo.dir, agent.clone());
    let task = mgr
        .create(NewAgentTask {
            prompt: text("Hello"),
            provider: provider.into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    one_turn(&mgr, &task.id, None, || repo.write("a.txt", "edited")).await;
    agent.calls.lock().clear();
    mgr.rollback(&task.id, 0, true).await.unwrap();
    assert_eq!(repo.read("a.txt"), "before");
    let calls = agent.calls.lock();
    let events: Vec<_> = calls
        .iter()
        .map(String::as_str)
        .filter(|s| *s == "_openidea/stop_with_commands" || s.starts_with("file at stop:"))
        .collect();
    if provider == "claude" {
        assert_eq!(events, ["_openidea/stop_with_commands", "file at stop: edited"]);
    } else {
        assert!(events.is_empty(), "{events:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rollback_to_a_new_session_stops_the_commands_first() {
    check_first_turn_command_stop("claude").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn codex_rollback_to_a_new_session_skips_the_claude_stop_request() {
    check_first_turn_command_stop("codex").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_sent_before_turns_were_recorded_cannot_take_the_files_back() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("a.txt", "base\n");
    repo.commit("init");
    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    let task = mgr
        .create(NewAgentTask { prompt: text("Hello"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    one_turn(&mgr, &task.id, None, || repo.write("a.txt", "base\nturn 1\n")).await;
    one_turn(&mgr, &task.id, Some("more"), || repo.write("a.txt", "base\nturn 1\nturn 2\n")).await;
    one_turn(&mgr, &task.id, Some("last"), || repo.write("a.txt", "base\nturn 1\nturn 2\nturn 3\n")).await;
    // As a task saved with its last turn's record only.
    mgr.task(&task.id).unwrap().state.lock().history.turns[1] = None;
    assert!(mgr.rollback(&task.id, 1, true).await.is_err());
    assert_eq!(turn_starts(&mgr.entries(&task.id, None).unwrap()).len(), 3, "nothing changed");
    assert_eq!(repo.read("a.txt"), "base\nturn 1\nturn 2\nturn 3\n");
    mgr.rollback(&task.id, 2, true).await.unwrap();
    assert_eq!(repo.read("a.txt"), "base\nturn 1\nturn 2\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn rolling_back_to_first_message_without_turn_record_checks_before_changing_anything() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("a.txt", "base\n");
    repo.write("b.txt", "base\n");
    repo.commit("init");
    repo.write("a.txt", "user edit\n");
    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    let task = mgr
        .create(NewAgentTask { prompt: text("Hello"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    one_turn(&mgr, &task.id, None, || {
        repo.write("a.txt", "agent edit\n");
        repo.write("b.txt", "agent edit\n");
    })
    .await;
    {
        let handle = mgr.task(&task.id).unwrap();
        let mut s = handle.state.lock();
        s.history.turns[0] = None;
        s.saved = None;
    }
    assert!(mgr.rollback(&task.id, 0, true).await.is_err());
    assert_eq!(turn_starts(&mgr.entries(&task.id, None).unwrap()).len(), 1, "conversation stays intact");
    assert!(mgr.task(&task.id).unwrap().state.lock().session_id.is_some(), "session stays intact");
    assert_eq!(repo.read("a.txt"), "agent edit\n");
    assert_eq!(repo.read("b.txt"), "agent edit\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn local_turn_rollback_keeps_user_edits_to_other_turns_files_and_reverts_committed_files() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("turn1.txt", "base\n");
    repo.write("turn2.txt", "base\n");
    repo.commit("init");
    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    let task = mgr
        .create(NewAgentTask {
            prompt: text("Hello"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    one_turn(&mgr, &task.id, None, || repo.write("turn1.txt", "turn 1\n")).await;
    one_turn(&mgr, &task.id, Some("more"), || {
        repo.write("turn2.txt", "turn 2\n");
        repo.write("committed.txt", "from turn 2\n");
        repo.git(&["add", "committed.txt"]);
        repo.git(&["commit", "-q", "-m", "turn 2 commit"]);
    })
    .await;
    // User edits a file from turn 1 after turn 2 finishes.
    repo.write("turn1.txt", "turn 1 + user edit\n");

    mgr.rollback(&task.id, 1, true).await.unwrap();
    assert_eq!(repo.read("turn1.txt"), "turn 1 + user edit\n");
    assert_eq!(repo.read("turn2.txt"), "base\n");
    assert!(!repo.dir.join("committed.txt").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn rolling_back_the_whole_task_leaves_the_last_turn_nothing_to_list() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("a.txt", "base\n");
    repo.commit("init");
    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    let task = mgr
        .create(NewAgentTask { prompt: text("Hello"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    one_turn(&mgr, &task.id, None, || repo.write("a.txt", "base\nturn 1\n")).await;
    one_turn(&mgr, &task.id, Some("more"), || repo.write("a.txt", "base\nturn 1\nturn 2\n")).await;
    assert_eq!(turn_changed(&mgr, &task.id).await.len(), 1);
    mgr.rollback_changes(&task.id, None, AgentChangesView::SinceStart).await.unwrap();
    assert_eq!(repo.read("a.txt"), "base\n");
    assert!(mgr.turn_changes(&task.id).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_made_in_the_last_turn_is_among_its_changes() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("a.txt", "base\n");
    repo.commit("init");
    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    let task = mgr
        .create(NewAgentTask {
            prompt: text("Hello"),
            provider: "claude".into(),
            isolation: Isolation::Worktree,
            ..Default::default()
        })
        .await
        .unwrap();
    let cwd = task.cwd.0.clone();
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(&cwd)
            .status()
            .unwrap()
            .success();
        assert!(ok, "{args:?}");
    };
    one_turn(&mgr, &task.id, None, || {
        std::fs::write(cwd.join("a.txt"), "base\nagent\n").unwrap();
        std::fs::write(cwd.join("new.txt"), "new\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "agent"]);
    })
    .await;
    let rel: Vec<String> = mgr.turn_changes(&task.id).await.unwrap().into_iter().map(|c| c.rel_path).collect();
    assert_eq!(rel, ["a.txt", "new.txt"]);
    mgr.rollback_changes(&task.id, None, AgentChangesView::LastTurn).await.unwrap();
    assert_eq!(std::fs::read_to_string(cwd.join("a.txt")).unwrap(), "base\n");
    assert!(!cwd.join("new.txt").exists());
    delete_with_worktree(&mgr, &task.id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn work_uncommitted_by_a_reset_during_a_local_task_is_not_rolled_back() {
    for eol in EOLS {
        let repo = Checkout::new(eol);
        repo.write("a.txt", "base\n");
        repo.write("mine.txt", "base\n");
        repo.commit("init");
        repo.write("mine.txt", "my work\n");
        repo.commit("my work");
        let (mgr, task) = repo.task().await;
        repo.write("a.txt", "agent\n");
        // The user takes the last commit back into the working tree (`git reset --soft`, an
        // undone commit): its changes are the user's, not the agent's.
        repo.git(&["reset", "-q", "--soft", "HEAD~1"]);
        assert_eq!(changed(&mgr, &task.id).await, ["a.txt"], "{eol:?}");

        let base = mgr.base_text(&task.id, repo.dir.join("a.txt"), AgentChangesView::SinceStart).await.unwrap();
        assert_eq!(base.map(|b| b.replace("\r\n", "\n")).as_deref(), Some("base\n"), "{eol:?}");
        mgr.rollback_changes(&task.id, None, AgentChangesView::SinceStart).await.unwrap();
        assert_eq!(repo.read("a.txt"), "base\n", "{eol:?}");
        assert_eq!(repo.read("mine.txt"), "my work\n", "{eol:?}: the user's work survives the rollback");
        assert!(changed(&mgr, &task.id).await.is_empty(), "{eol:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn files_a_mixed_reset_during_a_local_task_leaves_behind_are_not_rolled_back() {
    for eol in EOLS {
        let repo = Checkout::new(eol);
        repo.write("a.txt", "base\n");
        repo.write("mine.txt", "base\n");
        repo.commit("init");
        repo.write("mine.txt", "my work\n");
        repo.write("mine-new.txt", "my new file\n");
        repo.commit("my work");
        let (mgr, task) = repo.task().await;
        repo.write("a.txt", "agent\n");
        // `git reset HEAD~1`: the commit's new file is untracked now, its edit unstaged.
        repo.git(&["reset", "-q", "HEAD~1"]);
        assert_eq!(changed(&mgr, &task.id).await, ["a.txt"], "{eol:?}");

        mgr.rollback_changes(&task.id, None, AgentChangesView::SinceStart).await.unwrap();
        assert_eq!(repo.read("a.txt"), "base\n", "{eol:?}");
        assert_eq!(repo.read("mine.txt"), "my work\n", "{eol:?}");
        assert_eq!(repo.read("mine-new.txt"), "my new file\n", "{eol:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_branch_switched_to_during_a_local_task_is_left_alone() {
    for eol in EOLS {
        let repo = Checkout::new(eol);
        repo.write("a.txt", "base\n");
        repo.write("other.txt", "base\n");
        repo.commit("init");
        repo.git(&["checkout", "-q", "-b", "feature"]);
        repo.write("other.txt", "feature\n");
        repo.write("only-feature.txt", "feature\n");
        repo.commit("feature");
        repo.git(&["checkout", "-q", "main"]);
        repo.write("only-main.txt", "main\n");
        repo.commit("main");
        let (mgr, task) = repo.task().await;
        repo.write("a.txt", "agent\n");
        // The agent's uncommitted edit comes along to a branch that doesn't contain the task's start.
        repo.git(&["checkout", "-q", "feature"]);
        assert_eq!(changed(&mgr, &task.id).await, ["a.txt"], "{eol:?}");

        mgr.rollback_changes(&task.id, None, AgentChangesView::SinceStart).await.unwrap();
        assert_eq!(repo.read("a.txt"), "base\n", "{eol:?}");
        assert_eq!(repo.read("other.txt"), "feature\n", "{eol:?}");
        assert_eq!(repo.read("only-feature.txt"), "feature\n", "{eol:?}");
        assert!(!repo.dir.join("only-main.txt").exists(), "{eol:?}");
        assert!(changed(&mgr, &task.id).await.is_empty(), "{eol:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn commits_made_during_a_local_task_are_kept_by_its_rollback() {
    for eol in EOLS {
        let repo = Checkout::new(eol);
        repo.write("a.txt", "base\n");
        repo.commit("init");
        let (mgr, task) = repo.task().await;
        repo.write("a.txt", "agent\n");
        repo.write("b.txt", "agent\n");
        // The user commits what the agent did to `a.txt` so far: it drops out of the task's changes.
        repo.git(&["add", "a.txt"]);
        repo.git(&["commit", "-q", "-m", "keep"]);
        assert_eq!(changed(&mgr, &task.id).await, ["b.txt"], "{eol:?}");
        repo.write("a.txt", "agent\nagain\n");
        assert_eq!(changed(&mgr, &task.id).await, ["a.txt", "b.txt"], "{eol:?}");

        mgr.rollback_changes(&task.id, None, AgentChangesView::SinceStart).await.unwrap();
        assert_eq!(repo.read("a.txt"), "agent\n", "{eol:?}: back to the commit, not to before it");
        assert!(!repo.dir.join("b.txt").exists(), "{eol:?}");
        assert!(changed(&mgr, &task.id).await.is_empty(), "{eol:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn rolling_back_a_rename_brings_the_old_file_back() {
    for eol in EOLS {
        let repo = Checkout::new(eol);
        repo.write("Old.java", "class Old {}\n");
        repo.write("Case.java", "class Case {}\n");
        repo.commit("init");
        let (mgr, task) = repo.task().await;
        repo.git(&["mv", "Old.java", "New.java"]);
        repo.git(&["mv", "Case.java", "CASE.java"]);
        // Renames list their new path only.
        let listed = changed(&mgr, &task.id).await;
        assert_eq!(listed, ["CASE.java", "New.java"], "{eol:?}");

        mgr.rollback_changes(&task.id, Some(listed), AgentChangesView::SinceStart).await.unwrap();
        assert_eq!(repo.read("Old.java"), "class Old {}\n", "{eol:?}");
        assert!(!repo.dir.join("New.java").exists(), "{eol:?}");
        assert_eq!(repo.read("Case.java"), "class Case {}\n", "{eol:?}");
        let names: Vec<String> = std::fs::read_dir(&repo.dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".java"))
            .collect();
        assert!(!names.contains(&"CASE.java".to_owned()), "{eol:?}: {names:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_group_view_rolls_back_only_uncommitted_files() {
    for eol in EOLS {
        let repo = Checkout::new(eol);
        repo.write("a.txt", "base\n");
        repo.commit("init");
        let (mgr, task) = repo.task().await;
        repo.write("a.txt", "agent\n");
        repo.commit("agent work");
        repo.write("a.txt", "agent\nagain\n");

        let grouped = mgr.grouped_changes(&task.id).await.unwrap();
        assert_eq!(grouped.uncommitted.iter().map(|c| c.rel_path.as_str()).collect::<Vec<_>>(), ["a.txt"], "{eol:?}");
        assert!(grouped.commits.is_empty(), "{eol:?}: local tasks have no commits to group");

        mgr.rollback_changes(&task.id, None, AgentChangesView::Group).await.unwrap();
        assert_eq!(repo.read("a.txt"), "agent\n", "{eol:?}: back to the commit, not to the start");
        assert!(mgr.grouped_changes(&task.id).await.unwrap().uncommitted.is_empty(), "{eol:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_task_in_a_repository_without_commits_lists_and_rolls_back_its_changes() {
    for eol in EOLS {
        let repo = Checkout::new(eol);
        repo.write("mine.txt", "mine\n");
        let (mgr, task) = repo.task().await;
        repo.write("new.txt", "agent\n");
        assert_eq!(changed(&mgr, &task.id).await, ["new.txt"], "{eol:?}");
        assert_eq!(
            mgr.base_text(&task.id, repo.dir.join("new.txt"), AgentChangesView::SinceStart).await.unwrap(),
            None,
            "{eol:?}"
        );

        mgr.rollback_changes(&task.id, None, AgentChangesView::SinceStart).await.unwrap();
        assert!(!repo.dir.join("new.txt").exists(), "{eol:?}");
        assert_eq!(repo.read("mine.txt"), "mine\n", "{eol:?}");
        assert!(changed(&mgr, &task.id).await.is_empty(), "{eol:?}");
    }
}
