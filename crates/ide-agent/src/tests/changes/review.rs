use crate::manager::AgentManager;
use crate::model::{AgentChangesView, AgentEntry, AgentStatus, NewAgentTask};
use crate::review::Origin;
use crate::task::now_ms;
use crate::task::requests::PendingRequest;
use crate::task::turn::checkout::unreported_writes;
use crate::tests::changes::turns::{Checkout, EOLS, Eol};
use crate::tests::turn::questions::text;
use crate::tests::*;
use serde_json::json;
#[cfg(unix)]
use std::collections::BTreeSet;

#[cfg(unix)]
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
#[cfg(unix)]
use std::time::Duration;

async fn start(mgr: &AgentManager) -> String {
    mgr.set_review_setting_hook(|| true);
    let task = mgr
        .create(NewAgentTask { prompt: text("edit"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    wait_for(mgr, &task.id, AgentStatus::NeedsInput).await;
    mode(mgr, &task.id, "acceptEdits");
    task.id
}

fn mode(mgr: &AgentManager, id: &str, value: &str) {
    let task = mgr.task(id).unwrap();
    task.on_update(
        None,
        &json!({"sessionUpdate":"config_option_update", "configOptions":[{
            "id":"mode","category":"mode","type":"select","currentValue":value,
            "options":[{"value":"default"},{"value":"plan"},{"value":"acceptEdits"},{"value":"bypassPermissions"}]
        }]}),
    );
}

fn setup() -> (Checkout, AgentManager) {
    let repo = Checkout::new(Eol::Lf);
    repo.write("a", "old\ngap\nlast\n");
    repo.write("b", "old\n");
    repo.commit("initial");
    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    (repo, mgr)
}

fn write(repo: &Checkout, mgr: &AgentManager, name: &str, after: &str) {
    let before = repo.read(name);
    repo.write(name, after);
    mgr.review_edit(&repo.dir.join(name), Origin::AgentTool, &before, after);
}

async fn finish(mgr: &AgentManager, id: &str) {
    mgr.cancel(id, None).unwrap();
    wait_for(mgr, id, AgentStatus::Ready).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_review_foreign_writes_missing_call_time() {
    let (repo, mgr) = setup();
    let id = start(&mgr).await;
    let task = mgr.task(&id).unwrap();
    task.on_update(
        None,
        &json!({"sessionUpdate":"tool_call", "toolCallId":"command",
            "kind":"execute", "title":"Write", "status":"completed"}),
    );
    {
        let mut state = task.state.lock();
        let entries = &mut state.history.conversation.main.entries;
        let call = entries
            .iter_mut()
            .find_map(|entry| match entry {
                AgentEntry::Tool { id, started_ms, .. } if id == "command" => Some(started_ms),
                _ => None,
            })
            .unwrap();
        *call = None;
        assert!(unreported_writes(entries, Some(now_ms())).is_none());
    }
    repo.write("b", "changed\n");
    finish(&mgr, &id).await;
    assert_eq!(mgr.review_hunks(&repo.dir.join("b")).unwrap().hunks[0].old_text, "old\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagents_edit_card_vouches_for_the_new_file() {
    let (repo, mgr) = setup();
    let id = start(&mgr).await;
    let task = mgr.task(&id).unwrap();
    task.on_update(
            None,
            &json!({"sessionUpdate": "subagent_update", "sessionId": "c1", "title": "Explore", "state": {"state": "running"}}),
        );
    task.on_update(
        Some("c1"),
        &json!({"sessionUpdate": "tool_call", "toolCallId": "sub-edit", "kind": "edit", "title": "Write",
            "status": "completed", "locations": [{"path": repo.dir.join("made")}]}),
    );
    repo.write("made", "agent\n");
    finish(&mgr, &id).await;
    let files = mgr.review_files();
    assert_eq!(files.len(), 1);
    assert!(!files[0].unconfirmed);
}

#[tokio::test(flavor = "multi_thread")]
async fn mode_switch_empty_reply_reapplies_the_selected_mode() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("a", "base\n");
    repo.commit("initial");
    let agent = Arc::new(FakeAgent { report_plan_before_config_reply: true, ..Default::default() });
    let mgr = manager(&repo.dir, agent.clone());
    let id = start(&mgr).await;
    mode(&mgr, &id, "plan");
    mgr.set_config(&id, "mode", "acceptEdits".into()).await.unwrap();
    assert!(agent.calls.lock().contains(&"session/set_config_option \"acceptEdits\"".to_owned()));
    write(&repo, &mgr, "a", "changed\n");
    assert_eq!(mgr.review_files().len(), 1);
    finish(&mgr, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn undo_is_exact_where_git_converts_line_endings() {
    for eol in EOLS {
        let repo = Checkout::new(eol);
        repo.write("a", "old\nlast\n");
        repo.commit("initial");
        let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
        let id = start(&mgr).await;
        let path = repo.dir.join("a");
        repo.write("a", "new\nlast\n");
        mgr.review_edit(&path, Origin::AgentTool, "old\nlast\n", "new\nlast\n");
        assert!(mgr.review_hunks(&path).unwrap().exact, "{eol:?}");
        finish(&mgr, &id).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn revoked_trust_stops_the_agents_without_running_git() {
    let (repo, mgr) = setup();
    let id = start(&mgr).await;
    write(&repo, &mgr, "a", "agent\ngap\nlast\n");
    mgr.task(&id).unwrap().on_update(
        None,
        &json!({"sessionUpdate":"openidea_background_tasks", "tasks":[{"task_id":"job","task_type":"shell"}]}),
    );
    assert_eq!(mgr.review_files().len(), 1);
    let ran = Arc::new(AtomicU32::new(0));
    mgr.set_git_executable_hook(Arc::new({
        let ran = ran.clone();
        move || {
            ran.fetch_add(1, Ordering::SeqCst);
            None
        }
    }));
    mgr.set_repo_trust_hook(Arc::new(|_| false));
    mgr.shutdown();
    assert_eq!(ran.load(Ordering::SeqCst), 0);
    assert_eq!(mgr.shared.review.records(), 0);
}

/// The Git processes of a reviewed turn that changes `files` files and makes as many, and of
/// the commit that takes them.
#[cfg(unix)]
async fn git_launches(files: usize) -> Vec<String> {
    use std::os::unix::fs::PermissionsExt;
    // With `core.autocrlf` the committed bytes are not the checkout's: Git converts them.
    let repo = Checkout::new(Eol::Crlf);
    let names: Vec<_> = (0..files).map(|i| format!("f{i}")).collect();
    for name in &names {
        repo.write(name, "old\n");
    }
    repo.commit("initial");
    let tools = tempfile::tempdir().unwrap();
    let (git, log) = (tools.path().join("git"), tools.path().join("log"));
    std::fs::write(&git, format!("#!/bin/sh\necho \"$*\" >> '{}'\nexec git \"$@\"\n", log.display())).unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    mgr.set_git_executable_hook(Arc::new(move || Some(git.clone())));
    let id = start(&mgr).await;
    mgr.task(&id).unwrap().on_update(
        None,
        &json!({"sessionUpdate":"tool_call", "toolCallId":"command",
            "kind":"execute", "title":"Write", "status":"in_progress"}),
    );
    for name in &names {
        repo.write(name, "new\n");
        repo.write(&format!("made-{name}"), "new\n");
    }
    std::fs::write(&log, "").unwrap();
    finish(&mgr, &id).await;
    assert_eq!(mgr.review_files().len(), 2 * files);
    repo.commit("the user's");
    assert!(mgr.review_files().is_empty());
    std::fs::read_to_string(&log).unwrap().lines().map(str::to_owned).collect()
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn git_processes_do_not_grow_with_the_number_of_files() {
    let few = git_launches(2).await;
    let many = git_launches(20).await;
    assert!(many.iter().any(|line| line.contains("cat-file")), "{many:#?}");
    assert!(many.len() <= few.len() + 2, "{} for 2 files, {} for 20: {many:#?}", few.len(), many.len());
}

/// The project's `git status` runs as a process that keeps its answer until it is let through:
/// what a test does meanwhile comes after the repository was read and before that is used.
#[cfg(unix)]
struct HeldStatus {
    dir: tempfile::TempDir,
    let_through: std::cell::RefCell<BTreeSet<PathBuf>>,
}

#[cfg(unix)]
impl HeldStatus {
    fn new(repo: &Checkout, mgr: &AgentManager) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let git = dir.path().join("git");
        let script = r#"#!/bin/sh
case " $* " in *' status '*) ;; *) exec git "$@" ;; esac
asked=${0%/*}/asked-$$
git "$@" > "$asked.out"
code=$?
: > "$asked"
tries=0
while [ -e "$asked" ] && [ ! -e "$asked.go" ] && [ $tries -lt 3000 ]; do sleep 0.01; tries=$((tries + 1)); done
cat "$asked.out"
exit $code
"#;
        std::fs::write(&git, script).unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        crate::worktree::CLI_STATUS.lock().push(ide_vcs::Repo::discover(&repo.dir).unwrap().unwrap().root().to_owned());
        mgr.set_git_executable_hook(Arc::new(move || Some(git.clone())));
        Self { dir, let_through: Default::default() }
    }

    /// Runs `work`, calling `meanwhile` each time the status is being read. Returns how often.
    async fn during<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
        mut meanwhile: impl FnMut(),
    ) -> (T, usize) {
        let work = tokio::spawn(work);
        let mut times = 0;
        while !work.is_finished() {
            let asked: Vec<_> = std::fs::read_dir(self.dir.path())
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.extension().is_none() && !path.ends_with("git"))
                .filter(|path| self.let_through.borrow_mut().insert(path.clone()))
                .collect();
            for path in asked {
                meanwhile();
                times += 1;
                std::fs::write(path.with_extension("go"), "").unwrap();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        (work.await.unwrap(), times)
    }
}

/// What Save does for review, given up on after a while.
#[cfg(unix)]
fn save(mgr: &Arc<AgentManager>, path: &Path, text: &str) {
    let (done, saved) = std::sync::mpsc::channel();
    let (mgr, path, text) = (mgr.clone(), path.to_owned(), text.to_owned());
    std::thread::spawn(move || {
        std::fs::write(&path, &text).unwrap();
        mgr.review_edit(&path, Origin::Save, "", &text);
        mgr.review_user_saved(&path, text.as_bytes());
        let _ = done.send(());
    });
    saved.recv_timeout(Duration::from_secs(5)).expect("a save waits for the repository to be read");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_save_does_not_wait_for_the_repository_to_be_read() {
    let (repo, mgr) = setup();
    repo.write("mine", "mine\n");
    repo.commit("mine");
    let mgr = Arc::new(mgr);
    let _down = ShutDown(&mgr);
    let id = start(&mgr).await;
    write(&repo, &mgr, "a", "agent\ngap\nlast\n");
    mgr.task(&id).unwrap().on_update(
        None,
        &json!({"sessionUpdate":"tool_call", "toolCallId":"command",
            "kind":"execute", "title":"Write", "status":"in_progress"}),
    );
    let held = HeldStatus::new(&repo, &mgr);
    let mine = repo.dir.join("mine");
    for (full, name) in [(false, "b"), (true, "made")] {
        repo.write(name, "agent\n");
        let (path, count) = (repo.dir.join(name), mgr.review_files().len() + 1);
        let work = {
            let mgr = mgr.clone();
            async move {
                mgr.shared.review_changed(&[path], full);
                until(|| tokio::task::block_in_place(|| mgr.review_files().len()) == count).await;
            }
        };
        let ((), times) = held.during(work, || save(&mgr, &mine, "mine\n")).await;
        assert!(times > 0, "full: {full}");
        assert_eq!(mgr.review_files().len(), count, "full: {full}");
    }
    let work = {
        let (mgr, id) = (mgr.clone(), id.clone());
        async move { finish(&mgr, &id).await }
    };
    let ((), times) = held.during(work, || save(&mgr, &mine, "mine\n")).await;
    assert!(times > 0);
    assert_eq!(mgr.review_files().len(), 3);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn what_is_saved_while_a_turn_starts_is_the_users() {
    for waiting in [false, true] {
        let (repo, mgr) = setup();
        let mgr = Arc::new(mgr);
        let _down = ShutDown(&mgr);
        // The next turn is on review from its very start: the mode stays.
        let id = start(&mgr).await;
        if waiting {
            write(&repo, &mgr, "a", "agent\ngap\nlast\n");
        }
        finish(&mgr, &id).await;
        assert_eq!(mgr.observing_review(), waiting);
        let held = HeldStatus::new(&repo, &mgr);
        let work = {
            let (mgr, id) = (mgr.clone(), id.clone());
            async move {
                mgr.prompt(&id, text("ask"), false).await.unwrap();
                wait_for(&mgr, &id, AgentStatus::NeedsInput).await;
            }
        };
        let (mut n, mut last, mut under_way) = (0, String::new(), false);
        let ((), times) = held
            .during(work, || {
                n += 1;
                last = format!("the user's {n}\n");
                save(&mgr, &repo.dir.join("b"), &last);
                under_way = mgr.shared.review_under_way();
            })
            .await;
        assert!(times > 1, "the checkpoint and the start each read it");
        assert!(under_way, "an exit while the turn starts has to end it");
        mgr.task(&id).unwrap().on_update(
            None,
            &json!({"sessionUpdate":"tool_call", "toolCallId":"command",
                "kind":"execute", "title":"Write", "status":"in_progress"}),
        );
        repo.write("b", "agent\n");
        let work = {
            let mgr = mgr.clone();
            async move { finish(&mgr, &id).await }
        };
        held.during(work, || {}).await;
        let hunks = mgr.review_hunks(&repo.dir.join("b")).unwrap().hunks;
        assert_eq!(hunks[0].old_text, last, "waiting: {waiting}");
    }
}

fn counting_git(mgr: &AgentManager) -> Arc<AtomicU32> {
    let ran = Arc::new(AtomicU32::new(0));
    mgr.set_git_executable_hook(Arc::new({
        let ran = ran.clone();
        move || {
            ran.fetch_add(1, Ordering::SeqCst);
            None
        }
    }));
    ran
}

#[tokio::test(flavor = "multi_thread")]
async fn option_off_what_an_undo_left_to_remember_costs_nothing() {
    let (repo, mgr) = setup();
    let ran = counting_git(&mgr);
    // What a turn runs Git for without review.
    let plain = start_with_option_off(&mgr).await;
    repo.write("b", "plain\n");
    finish(&mgr, &plain).await;
    let without_review = ran.swap(0, Ordering::SeqCst);
    let id = start(&mgr).await;
    write(&repo, &mgr, "a", "agent\ngap\nlast\n");
    finish(&mgr, &id).await;
    // Undo, from the editor.
    repo.write("a", "old\ngap\nlast\n");
    mgr.review_edit(&repo.dir.join("a"), Origin::User, "agent\ngap\nlast\n", "old\ngap\nlast\n");
    assert!(mgr.review_files().is_empty());
    mgr.set_review_setting_hook(|| false);
    mgr.review_setting_changed();
    // What makes every document copy its text for review.
    assert!(!mgr.observing_review());
    // Typing elsewhere copies nothing.
    assert!(!mgr.watches_review(&repo.dir.join("b")));
    assert!(mgr.watches_review(&repo.dir.join("a")));
    ran.store(0, Ordering::SeqCst);
    let next = start_with_option_off(&mgr).await;
    repo.write("b", "unreviewed\n");
    finish(&mgr, &next).await;
    assert_eq!(ran.load(Ordering::SeqCst), without_review);
    // Cmd/Ctrl+Z brings the change back to wait.
    repo.write("a", "agent\ngap\nlast\n");
    mgr.review_edit(&repo.dir.join("a"), Origin::User, "old\ngap\nlast\n", "agent\ngap\nlast\n");
    until(|| mgr.review_files().len() == 1).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn option_off_a_background_command_is_not_recorded() {
    let (repo, mgr) = setup();
    let _ = &repo;
    let id = start_with_option_off(&mgr).await;
    let ran = counting_git(&mgr);
    mgr.task(&id).unwrap().on_update(
        None,
        &json!({"sessionUpdate":"openidea_background_tasks", "tasks":[{"task_id":"job","task_type":"shell"}]}),
    );
    assert!(!mgr.shared.review_under_way());
    mgr.shutdown();
    assert_eq!(ran.load(Ordering::SeqCst), 0);
}

async fn start_with_option_off(mgr: &AgentManager) -> String {
    mgr.set_review_setting_hook(|| false);
    let task = mgr
        .create(NewAgentTask { prompt: text("edit"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    wait_for(mgr, &task.id, AgentStatus::NeedsInput).await;
    mode(mgr, &task.id, "acceptEdits");
    task.id
}

#[tokio::test(flavor = "multi_thread")]
async fn option_off_a_turn_keeps_no_review_record_until_it_is_switched_on() {
    let (repo, mgr) = setup();
    let id = start_with_option_off(&mgr).await;
    // Making the record is what looks for repositories and runs Git.
    assert_eq!(mgr.shared.review.records(), 0, "a record was made with the option off");
    write(&repo, &mgr, "a", "unreviewed\ngap\nlast\n");
    repo.write("b", "unreviewed\n");
    mgr.set_review_setting_hook(|| true);
    mgr.review_setting_changed();
    assert!(mgr.review_files().is_empty());
    write(&repo, &mgr, "a", "unreviewed\ngap\nreviewed\n");
    // A command under way vouches for what no edit card names.
    mgr.task(&id).unwrap().on_update(
        None,
        &json!({"sessionUpdate":"tool_call", "toolCallId":"command",
            "kind":"execute", "title":"Write", "status":"in_progress"}),
    );
    repo.write("b", "reviewed\n");
    repo.write("made", "agent\n");
    finish(&mgr, &id).await;
    assert_eq!(mgr.review_hunks(&repo.dir.join("a")).unwrap().hunks[0].old_text, "last\n");
    assert_eq!(mgr.review_hunks(&repo.dir.join("b")).unwrap().hunks[0].old_text, "unreviewed\n");
    assert_eq!(mgr.review_files().len(), 3);
}

/// The mode arrives while the start of the turn is being recorded, and the agent writes before that mode is taken
/// in.
#[tokio::test(flavor = "multi_thread")]
async fn a_mode_reported_while_the_turn_starts_does_not_replace_its_record() {
    let (repo, mgr) = setup();
    let id = start_with_option_off(&mgr).await;
    mgr.set_review_setting_hook(|| true);
    let task = mgr.task(&id).unwrap();
    let (looked, waiting) = std::sync::mpsc::channel();
    let (go, resume) = std::sync::mpsc::channel::<()>();
    mgr.shared.review.on_join(move || {
        looked.send(()).unwrap();
        let _ = resume.recv();
    });
    let reporting = {
        let task = task.clone();
        tokio::task::spawn_blocking(move || {
            let next = task.state.lock().snapshot();
            task.shared.review_mode(&task.id, task.shared.reviewed(&next));
        })
    };
    tokio::task::spawn_blocking(move || waiting.recv().unwrap()).await.unwrap();
    task.review_turn(true).await;
    task.on_update(
        None,
        &json!({"sessionUpdate":"tool_call", "toolCallId":"command",
            "kind":"execute", "title":"Write", "status":"in_progress"}),
    );
    repo.write("a", "agent\ngap\nlast\n");
    drop(go);
    reporting.await.unwrap();
    finish(&mgr, &id).await;
    assert_eq!(mgr.review_files().len(), 1);
    assert_eq!(mgr.review_hunks(&repo.dir.join("a")).unwrap().hunks[0].old_text, "old\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn option_off_a_task_begun_before_a_reviewed_one_is_not_reviewed() {
    let (repo, mgr) = setup();
    let first = start_with_option_off(&mgr).await;
    repo.write("b", "unreviewed\n");
    mode(&mgr, &first, "default");
    let second = start(&mgr).await;
    assert!(mgr.review_files().is_empty());
    finish(&mgr, &second).await;
    finish(&mgr, &first).await;
    assert!(mgr.review_files().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn option_off_a_plan_reply_leaves_the_mode_to_the_agent() {
    let (repo, mgr) = setup();
    let _ = &repo;
    let id = start_with_option_off(&mgr).await;
    mode(&mgr, &id, "plan");
    let task = mgr.task(&id).unwrap();
    let (reply, answer) = std::sync::mpsc::channel();
    task.permissions.lock().insert(999, PendingRequest { session: None, rpc_id: None, explicit: true, reply });
    let current = || {
        let config = task.state.lock().task.config.clone();
        config.iter().find(|o| o.id == "mode").and_then(|o| o.current.clone())
    };
    mgr.respond(&id, 999, Some("plan-accept-edits".into())).unwrap();
    assert_eq!(answer.recv_timeout(std::time::Duration::from_secs(10)).unwrap().as_deref(), Some("plan-accept-edits"));
    assert_eq!(current().as_deref(), Some("plan"));
    finish(&mgr, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mode_switch_plan_accept_bypass_default_and_toggle() {
    let (repo, mgr) = setup();
    repo.write("a", "old\ngap\nmiddle\ngap\nlast\n");
    let id = start(&mgr).await;
    mode(&mgr, &id, "plan");
    write(&repo, &mgr, "a", "plan\ngap\nmiddle\ngap\nlast\n");
    mode(&mgr, &id, "acceptEdits");
    write(&repo, &mgr, "a", "edit\ngap\nmiddle\ngap\nlast\n");
    mode(&mgr, &id, "bypassPermissions");
    write(&repo, &mgr, "a", "edit\ngap\nbypass\ngap\nlast\n");
    mode(&mgr, &id, "default");
    write(&repo, &mgr, "a", "edit\ngap\nbypass\ngap\nother\n");
    mode(&mgr, &id, "bypassPermissions");
    mgr.set_review_setting_hook(|| false);
    mgr.review_setting_changed();
    write(&repo, &mgr, "b", "other\n");
    let hunks = mgr.review_hunks(&repo.dir.join("a")).unwrap().hunks;
    assert_eq!(hunks.iter().map(|h| h.old_text.as_str()).collect::<Vec<_>>(), ["plan\n", "middle\n"]);
    assert_eq!(mgr.review_files().len(), 1);
    finish(&mgr, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn shared_two_tasks_and_deletion_keep_the_first_base() {
    let (repo, mgr) = setup();
    let first = start(&mgr).await;
    write(&repo, &mgr, "a", "first\ngap\nlast\n");
    finish(&mgr, &first).await;
    let second = start(&mgr).await;
    write(&repo, &mgr, "a", "second\ngap\nlast\n");
    finish(&mgr, &second).await;
    mgr.delete(&first, None, false).await.unwrap();
    mgr.delete(&second, None, false).await.unwrap();
    assert_eq!(mgr.review_files().len(), 1);
    assert_eq!(mgr.review_hunks(&repo.dir.join("a")).unwrap().hunks[0].old_text, "old\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_of_a_kept_edit_leaves_the_file_out_of_the_queue() {
    // The chat's rollback of the turn, then the Changes tab's of the file.
    for chat in [true, false] {
        let (repo, mgr) = setup();
        let id = start(&mgr).await;
        write(&repo, &mgr, "b", "changed\n");
        let file = mgr.review_files().remove(0);
        let keep = crate::review::AgentReviewKeep { path: file.path, revision: file.revision, hunk: None };
        assert!(mgr.review_keep(&[keep]).is_empty());
        finish(&mgr, &id).await;
        if chat {
            mgr.rollback(&id, 0, true).await.unwrap();
        } else {
            mgr.rollback_changes(&id, Some(vec!["b".into()]), AgentChangesView::LastTurn).await.unwrap();
        }
        assert_eq!(repo.read("b"), "old\n", "chat: {chat}");
        assert!(mgr.review_files().is_empty(), "chat: {chat}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_card_selected_file_changes_and_all() {
    for view in [AgentChangesView::LastTurn, AgentChangesView::Group, AgentChangesView::SinceStart] {
        let (repo, mgr) = setup();
        let id = start(&mgr).await;
        write(&repo, &mgr, "a", "first\ngap\nlast\n");
        write(&repo, &mgr, "b", "second\n");
        finish(&mgr, &id).await;
        assert_eq!(mgr.review_files().len(), 2);
        mgr.rollback_changes(&id, Some(vec!["a".into()]), view).await.unwrap();
        let files = mgr.review_files();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path.0, repo.dir.join("b"));
        mgr.rollback_changes(&id, None, view).await.unwrap();
        assert!(mgr.review_files().is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_turn_keeps_previous_hunks() {
    let (repo, mgr) = setup();
    let id = start(&mgr).await;
    write(&repo, &mgr, "a", "first\ngap\nlast\n");
    finish(&mgr, &id).await;
    mgr.prompt(&id, text("ask"), false).await.unwrap();
    wait_for(&mgr, &id, AgentStatus::NeedsInput).await;
    mode(&mgr, &id, "acceptEdits");
    write(&repo, &mgr, "a", "first\ngap\nsecond\n");
    finish(&mgr, &id).await;
    assert_eq!(mgr.review_files()[0].hunks, 2);
    mgr.rollback(&id, 1, true).await.unwrap();
    assert_eq!(mgr.review_files()[0].hunks, 1);
    assert_eq!(mgr.review_hunks(&repo.dir.join("a")).unwrap().hunks[0].start, 0);
}
