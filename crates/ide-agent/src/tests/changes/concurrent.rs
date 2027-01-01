use crate::manager::AgentManager;
use crate::model::{AgentChangesView, AgentEntry, AgentEvent, AgentStatus, Isolation, NewAgentTask};
use crate::tests::changes::turns::{Checkout, Eol, changed, one_turn, turn_changed};
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, ShutDown, manager, wait_for};
use ide_core::IpcPath;
use parking_lot::Mutex;
use serde_json::json;

use std::path::PathBuf;
use std::sync::Arc;

pub(in crate::tests) async fn start_local_task(
    mgr: &AgentManager,
    project_root: Option<PathBuf>,
    prompt: &str,
) -> String {
    let id = mgr
        .create(NewAgentTask {
            project_root: project_root.map(IpcPath),
            prompt: text(prompt),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap()
        .id;
    wait_for(mgr, &id, AgentStatus::NeedsInput).await;
    id
}

#[tokio::test(flavor = "multi_thread")]
async fn local_command_does_not_claim_ide_saves_for_rollback() {
    use AgentChangesView::{Group, LastTurn, SinceStart};
    for view in [Some(SinceStart), Some(Group), Some(LastTurn), None] {
        let repo = Checkout::new(Eol::Lf);
        repo.write("pricing.txt", "base\n");
        repo.write("built.txt", "base\n");
        repo.commit("init");
        let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
        let _down = ShutDown(&mgr);
        mgr.set_review_setting_hook(|| false);
        let id = start_local_task(&mgr, None, "build").await;
        mgr.task(&id).unwrap().on_update(
            None,
            &json!({"sessionUpdate":"tool_call", "toolCallId":"build", "kind":"execute", "status":"in_progress"}),
        );
        repo.write("pricing.txt", "draft\n");
        mgr.review_user_saved(&repo.dir.join("pricing.txt"), b"draft\n");
        repo.write("pricing.txt", "mine\n");
        mgr.review_user_saved(&repo.dir.join("pricing.txt"), b"mine\n");
        repo.write("new.txt", "new\n");
        mgr.review_ide_created(&repo.dir.join("new.txt"));
        repo.write("built.txt", "generated\n");
        assert_eq!(turn_changed(&mgr, &id).await.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["built.txt"]);
        mgr.cancel(&id, None).unwrap();
        wait_for(&mgr, &id, AgentStatus::Ready).await;
        assert_eq!(changed(&mgr, &id).await, ["built.txt"]);
        if let Some(view) = view {
            mgr.rollback_changes(&id, None, view).await.unwrap();
        } else {
            mgr.rollback(&id, 0, true).await.unwrap();
        }
        assert_eq!(repo.read("pricing.txt"), "mine\n");
        assert_eq!(repo.read("new.txt"), "new\n");
        assert_eq!(repo.read("built.txt"), "base\n");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_keeps_a_user_save_after_an_explicit_edit_in_the_same_turn() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("shared.txt", "base\n");
    repo.commit("init");
    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    let _down = ShutDown(&mgr);
    let id = start_local_task(&mgr, None, "edit").await;
    one_turn(&mgr, &id, None, || {
        repo.write("shared.txt", "agent\n");
        mgr.task(&id).unwrap().on_update(
            None,
            &json!({"sessionUpdate":"tool_call", "toolCallId":"edit", "kind":"edit", "status":"completed",
                "content":[{"type":"diff","path":"shared.txt","oldText":"base\n","newText":"agent\n"}]}),
        );
        repo.write("shared.txt", "agent\nmine\n");
        mgr.review_user_saved(&repo.dir.join("shared.txt"), b"agent\nmine\n");
    })
    .await;
    assert_eq!(changed(&mgr, &id).await, ["shared.txt"]);
    for view in [AgentChangesView::LastTurn, AgentChangesView::SinceStart] {
        mgr.rollback_changes(&id, None, view).await.unwrap();
        assert_eq!(repo.read("shared.txt"), "agent\nmine\n");
        // All of a list with this file alone is no choice of the file.
        mgr.rollback_all_changes(&id, vec!["shared.txt".into()], view).await.unwrap();
        assert_eq!(repo.read("shared.txt"), "agent\nmine\n");
    }
    mgr.rollback_changes(&id, Some(vec!["shared.txt".into()]), AgentChangesView::SinceStart).await.unwrap();
    assert_eq!(repo.read("shared.txt"), "base\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn local_command_rollback_across_a_user_save_keeps_the_file_even_after_restart() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("shared.txt", "base\n");
    repo.commit("init");
    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    let id = start_local_task(&mgr, None, "first").await;
    one_turn(&mgr, &id, None, || repo.write("shared.txt", "first\n")).await;
    one_turn(&mgr, &id, Some("build"), || {
        repo.write("shared.txt", "mine\n");
        mgr.review_user_saved(&repo.dir.join("shared.txt"), b"mine\n");
        repo.write("generated.txt", "build output\n");
    })
    .await;
    one_turn(&mgr, &id, Some("more"), || {
        mgr.task(&id).unwrap().on_update(
            None,
            &json!({"sessionUpdate":"tool_call", "toolCallId":"third", "kind":"edit", "status":"completed",
                "content":[{"type":"diff","path":"shared.txt","oldText":"mine\n","newText":"third\n"}]}),
        );
        repo.write("shared.txt", "third\n");
    })
    .await;
    mgr.shutdown();
    assert!(mgr.shared.ide_writes.lock().is_empty());
    drop(mgr);

    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    let _down = ShutDown(&mgr);
    let notices = Arc::new(Mutex::new(Vec::new()));
    let sink = notices.clone();
    mgr.subscribe_as(
        "",
        Arc::new(move |event| {
            if let AgentEvent::SavesKept { files, .. } = event {
                sink.lock().extend(files);
            }
        }),
    );
    mgr.rollback_changes(&id, None, AgentChangesView::LastTurn).await.unwrap();
    assert_eq!(repo.read("shared.txt"), "mine\n");
    mgr.rollback_changes(&id, None, AgentChangesView::SinceStart).await.unwrap();
    assert_eq!(repo.read("shared.txt"), "mine\n");
    assert!(!repo.dir.join("generated.txt").exists());
    mgr.rollback(&id, 0, true).await.unwrap();
    assert_eq!(repo.read("shared.txt"), "mine\n");
    assert_eq!(*notices.lock(), ["shared.txt", "shared.txt"]);
    mgr.rollback_changes(&id, Some(vec!["shared.txt".into()]), AgentChangesView::SinceStart).await.unwrap();
    assert_eq!(repo.read("shared.txt"), "base\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_local_task_edits_do_not_appear_in_sibling_task() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("a.txt", "base\n");
    repo.commit("init");
    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    let _down = ShutDown(&mgr);

    let a = start_local_task(&mgr, None, "edit a.txt").await;
    let b = start_local_task(&mgr, None, "inspect repo").await;
    let handle_a = mgr.task(&a).unwrap();
    let handle_b = mgr.task(&b).unwrap();

    handle_a.on_update(
        None,
        &json!({"sessionUpdate":"tool_call", "toolCallId":"edit-a", "kind":"edit",
        "status":"completed", "content":[{"type":"diff","path":"a.txt","oldText":"base\n","newText":"from a\n"}]}),
    );
    repo.write("a.txt", "from a\n");
    handle_b.on_update(
        None,
        &json!({"sessionUpdate":"tool_call", "toolCallId":"cmd-b", "kind":"execute", "status":"completed", "title":"git status"}),
    );
    assert!(mgr.turn_changes(&b).await.unwrap().is_empty());

    mgr.cancel(&a, None).unwrap();
    wait_for(&mgr, &a, AgentStatus::Ready).await;
    mgr.cancel(&b, None).unwrap();
    wait_for(&mgr, &b, AgentStatus::Ready).await;

    assert_eq!(changed(&mgr, &a).await, ["a.txt"]);
    assert_eq!(turn_changed(&mgr, &a).await.len(), 1);
    assert_eq!(changed(&mgr, &b).await, Vec::<String>::new());
    assert!(mgr.turn_changes(&b).await.unwrap().is_empty());
    let AgentEntry::User { turn_summary, .. } = &mgr.entries(&b, None).unwrap()[0] else { panic!() };
    assert_eq!(*turn_summary, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn sibling_finishing_before_concurrent_editor_keeps_only_its_own_files() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("a.txt", "base\n");
    repo.write("b.txt", "base\n");
    repo.commit("init");
    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    let _down = ShutDown(&mgr);

    let a = start_local_task(&mgr, None, "edit a.txt").await;
    let b = start_local_task(&mgr, None, "edit b.txt").await;

    mgr.task(&a).unwrap().on_update(
        None,
        &json!({"sessionUpdate":"tool_call", "toolCallId":"edit-a", "kind":"edit",
        "status":"completed", "content":[{"type":"diff","path":"a.txt","oldText":"base\n","newText":"from a\n"}]}),
    );
    repo.write("a.txt", "from a\n");
    mgr.task(&b).unwrap().on_update(
        None,
        &json!({"sessionUpdate":"tool_call", "toolCallId":"edit-b", "kind":"edit",
        "status":"completed", "content":[{"type":"diff","path":"b.txt","oldText":"base\n","newText":"from b\n"}]}),
    );
    repo.write("b.txt", "from b\n");

    // B finishes while A is still running.
    mgr.cancel(&b, None).unwrap();
    wait_for(&mgr, &b, AgentStatus::Ready).await;
    mgr.cancel(&a, None).unwrap();
    wait_for(&mgr, &a, AgentStatus::Ready).await;

    assert_eq!(changed(&mgr, &b).await, ["b.txt"]);
    assert_eq!(turn_changed(&mgr, &b).await.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["b.txt"]);
    assert_eq!(changed(&mgr, &a).await, ["a.txt"]);
    assert_eq!(turn_changed(&mgr, &a).await.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["a.txt"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_subagent_delete_and_shell_edits_stay_with_owning_task() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("sub.txt", "base\n");
    repo.write("gone.txt", "base\n");
    repo.write("shell.txt", "base\n");
    repo.commit("init");
    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    let _down = ShutDown(&mgr);

    let a = start_local_task(&mgr, None, "run subagent and shell").await;
    let b = start_local_task(&mgr, None, "read only turn").await;
    let handle_a = mgr.task(&a).unwrap();
    let handle_b = mgr.task(&b).unwrap();

    handle_a.on_update(
        None,
        &json!({"sessionUpdate":"subagent_update", "sessionId":"sub-1", "title":"Worker",
        "state":{"state":"running"}}),
    );
    handle_a.on_update(
        Some("sub-1"),
        &json!({"sessionUpdate":"tool_call", "toolCallId":"sub-edit", "kind":"edit",
        "status":"completed", "content":[{"type":"diff","path":"sub.txt","oldText":"base\n","newText":"sub\n"}]}),
    );
    repo.write("sub.txt", "sub\n");
    handle_a.on_update(
        None,
        &json!({"sessionUpdate":"tool_call", "toolCallId":"del-a", "kind":"delete",
        "status":"completed", "locations":[{"path":"gone.txt"}]}),
    );
    std::fs::remove_file(repo.dir.join("gone.txt")).unwrap();
    handle_a.on_update(
        None,
        &json!({"sessionUpdate":"tool_call", "toolCallId":"sh-a", "kind":"execute",
        "status":"completed", "title":"sh -c 'echo hi > shell.txt'"}),
    );
    repo.write("shell.txt", "hi\n");

    handle_b.on_update(
        None,
        &json!({"sessionUpdate":"tool_call", "toolCallId":"read-b", "kind":"read", "status":"completed"}),
    );
    mgr.cancel(&b, None).unwrap();
    wait_for(&mgr, &b, AgentStatus::Ready).await;

    mgr.cancel(&a, None).unwrap();
    wait_for(&mgr, &a, AgentStatus::Ready).await;

    assert_eq!(changed(&mgr, &b).await, Vec::<String>::new());
    assert!(mgr.turn_changes(&b).await.unwrap().is_empty());
    assert_eq!(changed(&mgr, &a).await, ["gone.txt", "shell.txt", "sub.txt"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn location_only_and_failed_edit_tools_do_not_claim_concurrent_shell_writes() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("gone.txt", "base\n");
    repo.write("shell.txt", "base\n");
    repo.commit("init");
    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    let _down = ShutDown(&mgr);

    let a = start_local_task(&mgr, None, "delete gone.txt").await;
    let b = start_local_task(&mgr, None, "run shell").await;
    let handle_a = mgr.task(&a).unwrap();
    let handle_b = mgr.task(&b).unwrap();

    handle_a.on_update(
        None,
        &json!({"sessionUpdate":"tool_call", "toolCallId":"del-a", "kind":"delete",
        "status":"completed", "locations":[{"path":"gone.txt"}]}),
    );
    handle_a.on_update(
        None,
        &json!({"sessionUpdate":"tool_call", "toolCallId":"denied-a", "kind":"edit", "status":"failed"}),
    );
    std::fs::remove_file(repo.dir.join("gone.txt")).unwrap();

    handle_b.on_update(
        None,
        &json!({"sessionUpdate":"tool_call", "toolCallId":"sh-b", "kind":"execute", "status":"completed"}),
    );
    repo.write("shell.txt", "from shell\n");

    mgr.cancel(&a, None).unwrap();
    wait_for(&mgr, &a, AgentStatus::Ready).await;
    mgr.cancel(&b, None).unwrap();
    wait_for(&mgr, &b, AgentStatus::Ready).await;

    assert_eq!(changed(&mgr, &a).await, ["gone.txt"]);
    assert_eq!(changed(&mgr, &b).await, ["shell.txt"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn nested_repo_sibling_sees_parent_workspace_claims() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let root = base.join("project");
    let sub = root.join("libs/validation");
    for repo_dir in [&root, &sub] {
        std::fs::create_dir_all(repo_dir).unwrap();
        std::fs::write(repo_dir.join("a.txt"), "one\n").unwrap();
        for args in [&["init", "-q", "-b", "main"][..], &["add", "a.txt"], &["commit", "-q", "-m", "init"]] {
            let ok = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(repo_dir)
                .status()
                .unwrap()
                .success();
            assert!(ok, "{args:?}");
        }
    }
    let mgr = manager(&base.join("ide"), Arc::new(FakeAgent::default()));
    let _down = ShutDown(&mgr);

    let parent_task = start_local_task(&mgr, Some(root.clone()), "edit nested").await;
    let sub_task = start_local_task(&mgr, Some(sub.clone()), "inspect nested").await;

    mgr.task(&parent_task).unwrap().on_update(
        None,
        &json!({"sessionUpdate":"tool_call", "toolCallId":"edit-sub", "kind":"edit",
        "status":"completed", "content":[{"type":"diff","path":"libs/validation/a.txt","oldText":"one\n","newText":"two\n"}]}),
    );
    std::fs::write(sub.join("a.txt"), "two\n").unwrap();

    // Parent finishes Turn 1 and completes a second read-only turn while sub_task still runs.
    mgr.cancel(&parent_task, None).unwrap();
    wait_for(&mgr, &parent_task, AgentStatus::Ready).await;
    mgr.prompt(&parent_task, text("again"), false).await.unwrap();
    wait_for(&mgr, &parent_task, AgentStatus::Ready).await;

    mgr.cancel(&sub_task, None).unwrap();
    wait_for(&mgr, &sub_task, AgentStatus::Ready).await;

    assert_eq!(changed(&mgr, &parent_task).await, ["libs/validation/a.txt"]);
    assert_eq!(changed(&mgr, &sub_task).await, Vec::<String>::new());
    assert!(mgr.turn_changes(&sub_task).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn sequential_unreported_edit_on_same_file_is_still_attributed_to_later_task() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("shared.txt", "base\n");
    repo.commit("init");
    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    let _down = ShutDown(&mgr);

    let a = start_local_task(&mgr, None, "first edit").await;
    repo.write("shared.txt", "from a\n");
    mgr.cancel(&a, None).unwrap();
    wait_for(&mgr, &a, AgentStatus::Ready).await;
    assert_eq!(changed(&mgr, &a).await, ["shared.txt"]);

    let b = start_local_task(&mgr, None, "second edit").await;
    mgr.task(&b).unwrap().on_update(
        None,
        &json!({"sessionUpdate":"tool_call", "toolCallId":"sh-b", "kind":"execute", "status":"completed"}),
    );
    repo.write("shared.txt", "from b\n");
    mgr.cancel(&b, None).unwrap();
    wait_for(&mgr, &b, AgentStatus::Ready).await;

    assert_eq!(changed(&mgr, &b).await, ["shared.txt"]);
    assert_eq!(turn_changed(&mgr, &b).await.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["shared.txt"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn rolling_back_a_turn_keeps_what_a_concurrent_task_wrote() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("a.txt", "base\n");
    repo.write("b.txt", "base\n");
    repo.commit("init");
    let mgr = manager(&repo.dir, Arc::new(FakeAgent::default()));
    let _down = ShutDown(&mgr);
    let a = start_local_task(&mgr, None, "edit a.txt").await;
    let b = start_local_task(&mgr, None, "edit b.txt").await;
    for (id, file) in [(&a, "a.txt"), (&b, "b.txt")] {
        repo.write(file, "agent\n");
        let edit = json!({"sessionUpdate":"tool_call", "toolCallId":"edit", "kind":"edit", "status":"completed",
            "content":[{"type":"diff","path":file,"oldText":"base\n","newText":"agent\n"}]});
        mgr.task(id).unwrap().on_update(None, &edit);
        mgr.cancel(id, None).unwrap();
        wait_for(&mgr, id, AgentStatus::Ready).await;
    }

    mgr.rollback_changes(&a, None, AgentChangesView::LastTurn).await.unwrap();
    assert_eq!(std::fs::read_to_string(repo.dir.join("a.txt")).unwrap(), "base\n");
    assert_eq!(std::fs::read_to_string(repo.dir.join("b.txt")).unwrap(), "agent\n");
}
