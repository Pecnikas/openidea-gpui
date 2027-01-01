use crate::model::{AgentEntry, AgentSource, AgentStatus, Isolation, NewAgentTask};
use crate::providers::provider;
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, manager, wait_for};
use ide_jsonrpc::codes;
use serde_json::json;

use std::sync::Arc;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn authentication_failures_name_the_session_executable_at_start_and_during_prompts() {
    for auth_on_new in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let agent = Arc::new(FakeAgent { auth_on_new, ..Default::default() });
        let mgr = manager(tmp.path(), agent);
        let program = tmp.path().join("Agent Tools").join("renamed-cursor.cmd");
        mgr.shared.providers.write().iter_mut().find(|s| s.id == "cursor").unwrap().command =
            program.to_string_lossy().into_owned();
        let task = mgr
            .create(NewAgentTask {
                project_root: None,
                prompt: text("again"),
                provider: "cursor".into(),
                config: vec![],
                isolation: Isolation::Local,
                base: None,
                ..Default::default()
            })
            .await
            .unwrap();
        if !auth_on_new {
            wait_for(&mgr, &task.id, AgentStatus::Ready).await;
            // A settings change must not redirect guidance for the already running process.
            mgr.shared.providers.write().iter_mut().find(|s| s.id == "cursor").unwrap().command =
                "different-cursor".into();
            mgr.prompt(&task.id, text("auth"), false).await.unwrap();
        }
        wait_for(&mgr, &task.id, AgentStatus::Failed).await;
        let entries = mgr.entries(&task.id, None).unwrap();
        let error = entries
            .iter()
            .find_map(|e| match e {
                AgentEntry::Error { message, .. } => Some(message),
                _ => None,
            })
            .expect("authentication error");
        assert!(error.starts_with("Cursor needs you to sign in. Run `"), "{error}");
        assert!(error.contains(&*program.to_string_lossy()), "{error}");
        assert!(error.ends_with(" login` in a terminal.\n\nAuthentication required"), "{error}");
        mgr.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_in_errors_preserve_details_and_leave_unrelated_errors_unchanged() {
    for auth_on_new in [true, false] {
        for (code, message, sign_in) in [
            (-32000, "This Google account is not eligible for this agent.", true),
            (codes::INTERNAL_ERROR, "Authentication failed: token expired for account alice.", true),
            (codes::INTERNAL_ERROR, "UNAUTHORIZED: account refused", true),
            (codes::INTERNAL_ERROR, "You are not logged in to this installation.", true),
            (codes::INTERNAL_ERROR, "Please sign in with your work account.", true),
            (codes::INTERNAL_ERROR, "Missing author field", false),
            (codes::INTERNAL_ERROR, "Unknown authority in configuration", false),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let agent =
                Arc::new(FakeAgent { auth_on_new, request_error: Some((code, message.into())), ..Default::default() });
            let mgr = manager(tmp.path(), agent);
            let task = mgr
                .create(NewAgentTask {
                    project_root: None,
                    prompt: text("again"),
                    provider: "cursor".into(),
                    config: vec![],
                    isolation: Isolation::Local,
                    base: None,
                    ..Default::default()
                })
                .await
                .unwrap();
            if !auth_on_new {
                wait_for(&mgr, &task.id, AgentStatus::Ready).await;
                mgr.prompt(&task.id, text("auth"), false).await.unwrap();
            }
            wait_for(&mgr, &task.id, AgentStatus::Failed).await;
            let entries = mgr.entries(&task.id, None).unwrap();
            let error = entries
                .iter()
                .find_map(|e| match e {
                    AgentEntry::Error { message, .. } => Some(message),
                    _ => None,
                })
                .unwrap();
            if sign_in {
                assert!(error.starts_with("Cursor needs you to sign in. Run `"), "{error}");
                assert!(error.ends_with(&format!("\n\n{message}")), "{error}");
            } else {
                assert_eq!(error, message);
            }
            mgr.shutdown();
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn registry_sign_in_errors_use_the_advertised_terminal_login() {
    for terminal in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let agent = Arc::new(FakeAgent {
            auth_on_new: true,
            request_error: Some((-32000, "This account is not eligible.".into())),
            auth_methods: vec![json!({"type": if terminal { "terminal" } else { "agent" },
                "id": "cli", "name": "CLI", "args": ["auth", "login"]})],
            ..Default::default()
        });
        let mgr = manager(tmp.path(), agent);
        let program = tmp.path().join("Registry Tools").join("antigravity.cmd");
        let mut spec = provider::builtin_spec("cursor").unwrap();
        spec.id = "antigravity".into();
        spec.name = "Google Antigravity".into();
        spec.command = program.to_string_lossy().into_owned();
        spec.source = AgentSource::Registry { version: "1.4.5".into(), update: None };
        spec.login_hint = "Sign in with the agent's own command line first.".into();
        mgr.shared.providers.write().push(spec);
        let task = mgr
            .create(NewAgentTask {
                project_root: None,
                prompt: text("again"),
                provider: "antigravity".into(),
                config: vec![],
                isolation: Isolation::Local,
                base: None,
                ..Default::default()
            })
            .await
            .unwrap();
        wait_for(&mgr, &task.id, AgentStatus::Failed).await;
        let entries = mgr.entries(&task.id, None).unwrap();
        let error = entries
            .iter()
            .find_map(|e| match e {
                AgentEntry::Error { message, .. } => Some(message),
                _ => None,
            })
            .unwrap();
        assert!(error.starts_with("Google Antigravity needs you to sign in. "), "{error}");
        if terminal {
            assert!(error.contains(&*program.to_string_lossy()), "{error}");
            assert!(error.contains(" auth login` in a terminal."), "{error}");
        } else {
            assert!(error.contains("Sign in with the agent's own command line first."), "{error}");
        }
        assert!(error.ends_with("\n\nThis account is not eligible."), "{error}");
        mgr.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn authenticates_and_retries_session_setup_once_on_auth_error() {
    let tmp = tempfile::tempdir().unwrap();
    let methods = vec![
        json!({"id": "cli_login", "_meta": {"terminal-auth": {"command": "copilot", "args": ["login"]}}}),
        json!({"id": "github_oauth", "name": "GitHub OAuth"}),
    ];
    let agent = Arc::new(FakeAgent {
        auth_on_new: true,
        authenticate_method: Some("github_oauth".into()),
        request_error: Some((-32000, "Authentication required".into())),
        auth_methods: methods.clone(),
        ..Default::default()
    });
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("again"),
            provider: "copilot".into(),
            config: vec![],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert_eq!(
        agent
            .calls
            .lock()
            .iter()
            .filter(|c| c.starts_with("session/") || c.starts_with("authenticate"))
            .collect::<Vec<_>>(),
        ["session/new", "authenticate", "authenticate github_oauth", "session/new", "session/prompt"],
    );

    // Resuming after an IDE restart also authenticates once and retries `session/load`.
    mgr.shutdown();
    let agent2 = Arc::new(FakeAgent {
        auth_on_load: true,
        auth_on_new: true,
        authenticate_method: Some("github_oauth".into()),
        request_error: Some((-32000, "Authentication required".into())),
        auth_methods: methods.clone(),
        ..Default::default()
    });
    let mgr2 = manager(tmp.path(), agent2.clone());
    mgr2.prompt(&task.id, text("again"), false).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    wait_for(&mgr2, &task.id, AgentStatus::Ready).await;
    assert_eq!(
        agent2
            .calls
            .lock()
            .iter()
            .filter(|c| c.starts_with("session/") || c.starts_with("authenticate"))
            .collect::<Vec<_>>(),
        ["session/load", "authenticate", "authenticate github_oauth", "session/load", "session/prompt"],
    );

    // If `authenticate` fails during `session/load`, the sign-in error stands: no new session replaces it.
    mgr2.shutdown();
    let agent3 = Arc::new(FakeAgent {
        auth_on_load: true,
        auth_on_new: true,
        request_error: Some((-32000, "Authentication required".into())),
        auth_methods: methods,
        ..Default::default()
    });
    let mgr3 = manager(tmp.path(), agent3.clone());
    mgr3.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr3, &task.id, AgentStatus::Failed).await;
    assert_eq!(
        agent3
            .calls
            .lock()
            .iter()
            .filter(|c| c.starts_with("session/") || c.starts_with("authenticate"))
            .collect::<Vec<_>>(),
        ["session/load", "authenticate"],
    );
    mgr3.shutdown();
}
