use crate::model::{
    AgentConfigChoice, AgentEntry, AgentPrompt, AgentQuestion, AgentQuestionOption, AgentStatus, Isolation,
    NewAgentTask,
};
use crate::task::config;
use crate::tests::{FakeAgent, manager, wait_for};
use serde_json::{Value, json};
use std::sync::Arc;

pub(in crate::tests) fn text(t: &str) -> AgentPrompt {
    AgentPrompt { text: t.into(), ..AgentPrompt::default() }
}

pub(super) fn asynchronous_question() -> Value {
    json!({"sessionUpdate":"user_question","id":"call-1","title":"Which?",
        "questions":[{"answerKey":"q1","question":"Which?","options":[]}]})
}

#[tokio::test(flavor = "multi_thread")]
async fn async_question_answers_join_the_turn_and_skipping_does_not_cancel_it() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent { session_steering: true, ..Default::default() });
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
    let handle = mgr.task(&task.id).unwrap();
    handle.on_update(Some("s1"), &asynchronous_question());
    assert!(mgr.answer_question(&task.id, "call-1", Some("{}".into())).await.is_err());
    handle.live.lock().as_mut().unwrap().capabilities.steer = false;
    assert!(mgr.answer_question(&task.id, "call-1", Some(r#"{"q1":["One"]}"#.into())).await.is_err());
    assert!(handle.state.lock().task.queue.is_empty());
    assert_eq!(handle.state.lock().task.status, AgentStatus::Running);
    handle.live.lock().as_mut().unwrap().capabilities.steer = true;
    mgr.answer_question(&task.id, "call-1", Some(r#"{"q1":["One"]}"#.into())).await.unwrap();
    assert_eq!(handle.state.lock().task.status, AgentStatus::Running);
    assert!(
        agent.calls.lock().iter().any(|call| call.starts_with("_session/steering ") && call.contains("questionItemId"))
    );
    assert!(!agent.calls.lock().iter().any(|call| call == "session/cancel"));
    assert!(mgr.answer_question(&task.id, "call-1", None).await.is_err());
    let mut question = asynchronous_question();
    question["id"] = json!("call-2");
    handle.on_update(Some("s1"), &question);
    mgr.answer_question(&task.id, "call-2", None).await.unwrap();
    assert!(
        matches!(mgr.entries(&task.id, None).unwrap().last(), Some(AgentEntry::Question { chosen: Some(chosen), .. }) if chosen == "Skipped")
    );
    assert_eq!(handle.state.lock().task.status, AgentStatus::Running);
    mgr.cancel(&task.id, None).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn async_questions_can_be_answered_after_the_turn_ends() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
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
    mgr.task(&task.id).unwrap().on_update(Some("s1"), &asynchronous_question());
    mgr.answer_question(&task.id, "call-1", Some(r#"{"q1":["One"]}"#.into())).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(
        mgr.entries(&task.id, None)
            .unwrap()
            .iter()
            .any(|entry| matches!(entry, AgentEntry::Question { chosen: Some(answer), .. } if answer == "Which?: One"))
    );
    let entries = mgr.entries(&task.id, None).unwrap();
    assert!(
        entries.iter().any(|entry| matches!(entry, AgentEntry::User { text, .. } if text.contains("questionItemId")))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn claude_questions_keep_the_answer_object_as_the_option_id() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("ask"),
            provider: "codex".into(),
            config: vec![],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    let question = mgr
        .entries(&task.id, None)
        .unwrap()
        .iter()
        .find_map(|e| match e {
            AgentEntry::Permission { id, title, questions, .. } => {
                assert_eq!(title, "AskUserQuestion");
                assert_eq!(questions.len(), 2);
                assert_eq!(questions[0].question, "Which layout?");
                assert!(!questions[0].multi_select);
                assert_eq!(questions[1].question, "Which checks?");
                assert!(questions[1].multi_select);
                Some(*id)
            }
            _ => None,
        })
        .unwrap();
    let reply = json!({"Which layout?": ["List"], "Which checks?": ["Disk", "GPU temps"]}).to_string();
    mgr.respond(&task.id, question, Some(reply.clone())).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert_eq!(*agent.permission_replies.lock(), [json!({"outcome": {"outcome": "selected", "optionId": reply}})]);

    let entries = mgr.entries(&task.id, None).unwrap();
    assert!(
        entries
            .iter()
            .any(|e| matches!(e, AgentEntry::Permission { chosen: Some(c), .. } if c == "List; Disk, GPU temps")),
        "{entries:?}"
    );
}

/// Qwen Code asks its questions as `_meta.qwenQuestions` with Submit/Cancel options; the
/// card answers with `answers` keyed by question index beside the Submit option's id.
#[tokio::test(flavor = "multi_thread")]
async fn qwen_questions_answer_by_index_beside_the_submit_option() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("qwen ask"),
            provider: "codex".into(),
            config: vec![],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    let (id, title, questions) = mgr
        .entries(&task.id, None)
        .unwrap()
        .iter()
        .find_map(|e| match e {
            AgentEntry::Permission { id, title, questions, .. } => Some((*id, title.clone(), questions.clone())),
            _ => None,
        })
        .unwrap();
    assert_eq!(title, "Which database?", "the first question, not the request's own title");
    assert_eq!(
        questions,
        vec![
            AgentQuestion {
                answer_key: None,
                header: "Database".into(),
                question: "Which database?".into(),
                multi_select: false,
                options: vec![
                    AgentQuestionOption { label: "Postgres".into(), description: "Relational".into(), preview: None },
                    AgentQuestionOption { label: "Redis".into(), description: "Key-value".into(), preview: None },
                ],
            },
            AgentQuestion {
                answer_key: None,
                header: "Caches".into(),
                question: "Which caches?".into(),
                multi_select: true,
                options: vec![
                    AgentQuestionOption { label: "Disk".into(), description: String::new(), preview: None },
                    AgentQuestionOption { label: "Memory".into(), description: String::new(), preview: None },
                ],
            },
        ]
    );
    let reply = json!({"Which database?": ["Postgres"], "Which caches?": ["Disk", "Memory"]}).to_string();
    mgr.respond(&task.id, id, Some(reply)).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;

    let entries = mgr.entries(&task.id, None).unwrap();
    let expected = format!("answered selected proceed_once {}", json!({"0": "Postgres", "1": "Disk, Memory"}));
    assert!(entries.iter().any(|e| matches!(e, AgentEntry::Agent { text, .. } if text == &expected)), "{entries:?}");
    assert!(
        entries
            .iter()
            .any(|e| matches!(e, AgentEntry::Permission { chosen: Some(c), .. } if c == "Postgres; Disk, Memory")),
        "{entries:?}"
    );
}

/// A skipped Qwen question cancels the request: qwen-code reads the answers it expects
/// only beside a chosen option, and `reject` is none of the options it offered.
#[tokio::test(flavor = "multi_thread")]
async fn skipped_qwen_questions_cancel_the_request() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("qwen ask"),
            provider: "codex".into(),
            config: vec![],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    let id = mgr
        .entries(&task.id, None)
        .unwrap()
        .iter()
        .find_map(|e| match e {
            AgentEntry::Permission { id, questions, .. } if !questions.is_empty() => Some(*id),
            _ => None,
        })
        .unwrap();
    mgr.respond(&task.id, id, Some("reject".into())).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;

    let entries = mgr.entries(&task.id, None).unwrap();
    assert!(
        entries.iter().any(|e| matches!(e, AgentEntry::Agent { text, .. } if text == "answered cancelled none null")),
        "{entries:?}"
    );
    assert!(
        entries.iter().any(|e| matches!(e, AgentEntry::Permission { chosen: Some(c), .. } if c == "Cancelled")),
        "{entries:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_resolves_the_open_permission_and_delete_forgets_the_task() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("do it"),
            provider: "codex".into(),
            config: vec![],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    mgr.cancel(&task.id, None).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let entries = mgr.entries(&task.id, None).unwrap();
    assert!(entries.iter().any(|e| matches!(e, AgentEntry::Permission { chosen: Some(c), .. } if c == "Cancelled")));
    assert!(matches!(entries.last(), Some(AgentEntry::Agent { text, .. }) if text == "chose none"));
    assert_eq!(mgr.task(&task.id).unwrap().state.lock().task.model.as_deref(), Some("big"), "the agent's default");

    mgr.delete(&task.id, None, false).await.unwrap();
    assert!(mgr.entries(&task.id, None).is_err());
    assert!(!tmp.path().join("store").join(format!("{}.json", task.id)).exists());
    assert!(
        mgr.create(NewAgentTask {
            project_root: None,
            prompt: text(" "),
            provider: "codex".into(),
            config: vec![],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .is_err()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_form_is_answered_declined_or_cancelled_even_when_approvals_are_bypassed() {
    let accept = json!({"strategy": ["bold"], "tests": ["true"]}).to_string();
    for (reply, said, chosen) in [
        (
            Some(accept.as_str()),
            r#"form {"action":"accept","content":{"strategy":"bold","tests":true}}"#,
            "Strategy: Aggressive; Run tests: yes",
        ),
        (Some("decline"), r#"form {"action":"decline"}"#, "Decline"),
        (None, r#"form {"action":"cancel"}"#, "Cancelled"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
        let task = mgr
            .create(NewAgentTask {
                project_root: None,
                prompt: text("form"),
                provider: "cursor".into(),
                config: vec![AgentConfigChoice { id: config::CURSOR_APPROVAL.into(), value: "bypass".into() }],
                isolation: Isolation::Local,
                base: None,
                ..Default::default()
            })
            .await
            .unwrap();
        wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
        let (id, form) = mgr
            .entries(&task.id, None)
            .unwrap()
            .into_iter()
            .find_map(|entry| match entry {
                AgentEntry::Permission { id, title, form: Some(form), chosen: None, .. }
                    if title == "How should I refactor?" =>
                {
                    Some((id, form))
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(form.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["strategy", "tests"]);
        mgr.respond(&task.id, id, reply.map(str::to_owned)).unwrap();
        wait_for(&mgr, &task.id, AgentStatus::Ready).await;
        let entries = mgr.entries(&task.id, None).unwrap();
        assert!(entries.iter().any(|e| matches!(e, AgentEntry::Agent { text, .. } if text == said)), "{entries:?}");
        assert!(
            entries.iter().any(|e| matches!(e, AgentEntry::Permission { chosen: Some(c), .. } if c == chosen)),
            "{entries:?}"
        );
        mgr.shutdown();
    }
}

/// claude-agent-acp asks `AskUserQuestion` as a form: it is shown as the question card, one
/// question at a time, and the card's answers fill the form (#7359).
#[tokio::test(flavor = "multi_thread")]
async fn a_question_tool_form_is_asked_as_questions() {
    let answers = json!({"question_0": ["Grid", "with thumbnails"], "question_1": ["Disk", "GPU"]}).to_string();
    for (reply, said) in [
        (
            answers.as_str(),
            r#"form {"action":"accept","content":{"question_0":"Grid","question_0_custom":"with thumbnails","question_1":["Disk","GPU"]}}"#,
        ),
        ("reject", r#"form {"action":"decline"}"#),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
        let task = mgr
            .create(NewAgentTask {
                project_root: None,
                prompt: text("question form"),
                provider: "cursor".into(),
                isolation: Isolation::Local,
                base: None,
                ..Default::default()
            })
            .await
            .unwrap();
        wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
        let (id, questions) = mgr
            .entries(&task.id, None)
            .unwrap()
            .into_iter()
            .find_map(|entry| match entry {
                AgentEntry::Permission { id, questions, form: None, chosen: None, .. } if !questions.is_empty() => {
                    Some((id, questions))
                }
                _ => None,
            })
            .unwrap();
        let asked: Vec<_> =
            questions.iter().map(|q| (q.answer_key.as_deref(), q.question.as_str(), q.multi_select)).collect();
        assert_eq!(asked, [(Some("question_0"), "Which layout?", false), (Some("question_1"), "Which checks?", true)]);
        mgr.respond(&task.id, id, Some(reply.to_owned())).unwrap();
        wait_for(&mgr, &task.id, AgentStatus::Ready).await;
        let entries = mgr.entries(&task.id, None).unwrap();
        assert!(entries.iter().any(|e| matches!(e, AgentEntry::Agent { text, .. } if text == said)), "{entries:?}");
        mgr.shutdown();
    }
}
