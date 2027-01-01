use crate::acp;
use crate::acp::openidea::BACKGROUND_TASKS_UPDATE;
use crate::extensions::memory;
use crate::manager::hooks::SkillsPolicy;
use crate::model::{AgentMemoryOverrides, AgentStatus, Isolation, McpScope, McpServer, NewAgentTask};
use crate::task::session::open::{McpForSession, session_params};
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, manager, until, wait_for};
use ide_core::settings::{
    AgentMemoryMode, AgentMemorySettings, AgentSkillMode, AgentSkillPolicy, AutoMemoryMode, McpTransport,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

#[tokio::test(flavor = "multi_thread")]
async fn per_session_mcp_overrides_filter_session_and_reload_when_idle() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    mgr.set_mcp_servers_hook(Box::new(|| {
        vec![
            McpServer {
                id: "user::github".into(),
                name: "github".into(),
                scope: McpScope::User,
                transport: McpTransport::Stdio,
                enabled: true,
                command: Some("npx".into()),
                args: vec!["gh-mcp".into()],
                env: Vec::new(),
                url: None,
                headers: Vec::new(),
                agents: Vec::new(),
                unapproved: false,
                plugin_id: None,
                plugin_name: None,
            },
            McpServer {
                id: "user::slack".into(),
                name: "slack".into(),
                scope: McpScope::User,
                transport: McpTransport::Stdio,
                enabled: true,
                command: Some("npx".into()),
                args: vec!["slack-mcp".into()],
                env: Vec::new(),
                url: None,
                headers: Vec::new(),
                agents: Vec::new(),
                unapproved: false,
                plugin_id: None,
                plugin_name: None,
            },
        ]
    }));

    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("again"),
            provider: "claude".into(),
            config: Vec::new(),
            isolation: Isolation::Local,
            base: None,
            mcp_overrides: BTreeMap::from([("slack".into(), false)]),
            idle: false,
            skill_overrides: BTreeMap::new(),
            memory_overrides: None,
            ephemeral: false,
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;

    let first_mcp = agent.mcp_calls.lock().last().cloned().unwrap();
    assert_eq!(first_mcp.0, "session/new");
    assert!(first_mcp.1.contains(&"github".to_string()));
    assert!(!first_mcp.1.contains(&"slack".to_string()));

    // Toggle `slack` back on and `github` off while idle -> recycles the resumable session,
    // so the next prompt calls `session/load` with the updated MCP servers.
    let updated =
        mgr.set_mcp_overrides(&task.id, BTreeMap::from([("github".into(), false), ("slack".into(), true)])).unwrap();
    assert_eq!(updated.mcp_overrides.get("github"), Some(&false));
    assert_eq!(updated.mcp_overrides.get("slack"), Some(&true));

    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;

    let reloaded = agent.mcp_calls.lock().last().cloned().unwrap();
    assert_eq!(reloaded.0, "session/load");
    assert!(!reloaded.1.contains(&"github".to_string()));
    assert!(reloaded.1.contains(&"slack".to_string()));

    // A change during a turn whose background task outlives it waits for the turn after that task.
    mgr.prompt(&task.id, text("wait"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Running).await;
    let job = json!([{"task_id": "job", "task_type": "local_bash"}]);
    agent.update("s1", json!({"sessionUpdate": BACKGROUND_TASKS_UPDATE, "tasks": job}));
    let working = || !mgr.task(&task.id).unwrap().state.lock().background_tasks.is_empty();
    until(working).await;
    mgr.set_mcp_overrides(&task.id, BTreeMap::new()).unwrap();
    mgr.cancel(&task.id, None).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    agent.update("s1", json!({"sessionUpdate": BACKGROUND_TASKS_UPDATE, "tasks": []}));
    until(|| !working()).await;
    assert!(!agent.latest().is_closed(), "it may still report on the task");
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(agent.mcp_calls.lock().last().unwrap().1.contains(&"github".to_string()));
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn per_session_memory_overrides_deliver_across_claude_codex_copilot_acp_cursor_and_hermes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(root.join("AGENTS.md"), "# Workspace Rules\nRun vitest first.\n").unwrap();
    std::fs::write(root.join("CLAUDE.local.md"), "Noisy local draft\n").unwrap();

    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(root, agent.clone());
    mgr.set_memory_policy_hook(Box::new({
        let root = root.to_path_buf();
        move || memory::MemoryPolicy {
            user: AgentMemorySettings { auto_memory: AutoMemoryMode::ReadWrite, ..Default::default() },
            workspace: AgentMemorySettings::default(),
            workspace_trusted: true,
            workspace_roots: vec![root.clone()],
        }
    }));

    // 1. Claude task with initial `ReadOnly` + muted `CLAUDE.local.md`, then updated while idle, forked, and deleted.
    let claude_task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("again"),
            provider: "claude".into(),
            config: Vec::new(),
            isolation: Isolation::Local,
            base: None,
            mcp_overrides: BTreeMap::new(),
            skill_overrides: BTreeMap::new(),
            memory_overrides: Some(AgentMemoryOverrides {
                auto_memory: Some(AutoMemoryMode::ReadOnly),
                entries: BTreeMap::from([("claudeWorkspace::CLAUDE.local.md".into(), AgentMemoryMode::Off)]),
            }),
            idle: false,
            ephemeral: false,
        })
        .await
        .unwrap();
    wait_for(&mgr, &claude_task.id, AgentStatus::Ready).await;
    {
        let (method, payload) = agent.memory_calls.lock().last().cloned().unwrap();
        assert_eq!(method, "session/new");
        let mem = payload.unwrap();
        assert_eq!(mem["autoMemory"], "readOnly");
        assert_eq!(mem["claudeAutoMemory"], false);
        assert!(
            mem["claudeMdExcludes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str().is_some_and(|s| s.ends_with("CLAUDE.local.md")))
        );
    }

    // Updating `set_memory_overrides` while idle recycles the session so the next turn reloads (`session/load`) with `Off`.
    let updated = mgr
        .set_memory_overrides(
            &claude_task.id,
            AgentMemoryOverrides { auto_memory: Some(AutoMemoryMode::Off), entries: BTreeMap::new() },
        )
        .unwrap();
    assert_eq!(updated.memory_overrides.as_ref().unwrap().auto_memory, Some(AutoMemoryMode::Off));
    mgr.prompt(&claude_task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &claude_task.id, AgentStatus::Ready).await;
    {
        let (method, payload) = agent.memory_calls.lock().last().cloned().unwrap();
        assert_eq!(method, "session/load");
        assert_eq!(payload.unwrap()["autoMemory"], "off");
    }

    // Forking carries `memory_overrides` onto the forked task and sends `_meta.openidea.memory` on `session/fork`.
    let forked = mgr.fork(&claude_task.id, None).await.unwrap();
    assert_eq!(forked.memory_overrides.as_ref().unwrap().auto_memory, Some(AutoMemoryMode::Off));
    {
        let (method, payload) = agent.memory_calls.lock().last().cloned().unwrap();
        assert_eq!(method, "session/fork");
        assert_eq!(payload.unwrap()["autoMemory"], "off");
    }
    mgr.delete(&claude_task.id, None, false).await.unwrap();
    assert!(!memory::farm_dir(&mgr.shared.paths.store_dir, &claude_task.id).exists());

    // 2. Codex, Copilot, Cursor (ACP), and Hermes (ACP) each receive their normalized `_meta.openidea.memory`.
    for (provider, expected_field) in [
        ("codex", Some("codexUseMemories")),
        ("copilot", Some("copilotEnableMemory")),
        ("cursor", None),
        ("hermes", None),
    ] {
        let t = mgr
            .create(NewAgentTask {
                project_root: None,
                prompt: text("again"),
                provider: provider.into(),
                config: Vec::new(),
                isolation: Isolation::Local,
                base: None,
                mcp_overrides: BTreeMap::new(),
                skill_overrides: BTreeMap::new(),
                memory_overrides: Some(AgentMemoryOverrides {
                    auto_memory: Some(AutoMemoryMode::ReadOnly),
                    entries: BTreeMap::new(),
                }),
                idle: false,
                ephemeral: false,
            })
            .await
            .unwrap();
        wait_for(&mgr, &t.id, AgentStatus::Ready).await;
        let (method, payload) = agent.memory_calls.lock().last().cloned().unwrap();
        assert_eq!(method, "session/new", "provider {provider}");
        let mem = payload.expect("memory delivery present");
        assert_eq!(mem["autoMemory"], "readOnly", "provider {provider}");
        if let Some(field) = expected_field {
            assert!(mem.get(field).is_some(), "provider {provider} missing {field}: {mem}");
        }
    }

    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn per_session_skill_overrides_filter_commands_persist_and_reload_when_idle() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join(".agents/skills/tdd")).unwrap();
    std::fs::write(root.join(".agents/skills/tdd/SKILL.md"), "---\nname: tdd\ndescription: TDD\n---\n").unwrap();
    std::fs::create_dir_all(root.join(".claude/skills/noisy")).unwrap();
    std::fs::write(root.join(".claude/skills/noisy/SKILL.md"), "---\nname: noisy\ndescription: Noisy\n---\n").unwrap();

    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(root, agent.clone());
    mgr.set_skills_policy_hook(Box::new({
        let root = root.to_path_buf();
        move || SkillsPolicy {
            user: BTreeMap::from([("tdd".into(), AgentSkillPolicy { mode: AgentSkillMode::Off })]),
            workspace_roots: vec![root.clone()],
            ..SkillsPolicy::default()
        }
    }));

    // Start task with `tdd` (default off) enabled for this session and `noisy` turned off.
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("again"),
            provider: "claude".into(),
            config: Vec::new(),
            isolation: Isolation::Local,
            base: None,
            mcp_overrides: BTreeMap::new(),
            idle: false,
            skill_overrides: BTreeMap::from([
                ("tdd".into(), AgentSkillMode::Auto),
                ("noisy".into(), AgentSkillMode::Off),
            ]),
            memory_overrides: None,
            ephemeral: false,
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;

    let cmd_names: Vec<String> =
        mgr.commands("claude", Some(&task.id)).await.unwrap().into_iter().map(|c| c.name).collect();
    assert!(cmd_names.contains(&"tdd".to_string()), "{cmd_names:?}");
    assert!(
        !cmd_names.contains(&"noisy".to_string()),
        "`noisy` offered on disk must be stripped when off: {cmd_names:?}"
    );

    // Flip overrides while idle -> recycles resumable session so next turn calls `session/load`.
    let updated = mgr
        .set_skill_overrides(
            &task.id,
            BTreeMap::from([("tdd".into(), AgentSkillMode::Off), ("noisy".into(), AgentSkillMode::Auto)]),
        )
        .unwrap();
    assert_eq!(updated.skill_overrides.get("tdd"), Some(&AgentSkillMode::Off));
    assert_eq!(updated.skill_overrides.get("noisy"), Some(&AgentSkillMode::Auto));

    let cmd_names_after: Vec<String> =
        mgr.commands("claude", Some(&task.id)).await.unwrap().into_iter().map(|c| c.name).collect();
    assert!(!cmd_names_after.contains(&"tdd".to_string()), "{cmd_names_after:?}");
    assert!(cmd_names_after.contains(&"noisy".to_string()), "{cmd_names_after:?}");

    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert_eq!(agent.mcp_calls.lock().last().map(|c| c.0.as_str()), Some("session/load"));
    mgr.shutdown();

    // Persisted task file preserves `skill_overrides` across restart.
    let restored_mgr = manager(root, Arc::new(FakeAgent::default()));
    let restored = restored_mgr.subscribe_as("", Arc::new(|_| {})).into_iter().find(|t| t.id == task.id).unwrap();
    assert_eq!(restored.skill_overrides.get("tdd"), Some(&AgentSkillMode::Off));
    assert_eq!(restored.skill_overrides.get("noisy"), Some(&AgentSkillMode::Auto));
    restored_mgr.shutdown();
}

#[test]
fn session_params_name_the_servers_off() {
    let mcp = McpForSession { servers: vec![json!({ "name": "docs" })], off: vec!["github".into()] };
    let params = session_params("/p", &mcp, None, None, &[]);
    assert_eq!(params["cwd"], "/p");
    assert_eq!(params["mcpServers"][0]["name"], "docs");
    assert_eq!(params["_meta"]["openidea"]["mcpServersOff"], json!(["github"]));
    let none = McpForSession { servers: Vec::new(), off: Vec::new() };
    assert!(session_params("/p", &none, None, None, &[]).get("_meta").is_none());
}

#[test]
fn session_params_offer_the_workspace_roots() {
    let none = McpForSession { servers: Vec::new(), off: Vec::new() };
    let params = session_params("/w/api", &none, None, None, &["/w/web".to_owned()]);
    assert_eq!(params["additionalDirectories"], json!(["/w/web"]));
    assert!(session_params("/w/api", &none, None, None, &[]).get("additionalDirectories").is_none());
}

#[tokio::test]
async fn workspace_roots_go_to_agents_that_take_them() {
    let tmp = tempfile::tempdir().unwrap();
    let [api, web, worktree] = ["api", "web", "worktree"].map(|d| tmp.path().join(d));
    for d in [&api, &web, &worktree] {
        std::fs::create_dir_all(d).unwrap();
    }
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let hook_roots = [api.clone(), web.clone(), web.clone()];
    mgr.set_workspace_roots_hook(Arc::new(move || hook_roots.to_vec()));
    let init = |capabilities: Value| acp::Negotiated {
        generation: 1,
        capabilities,
        agent_info: None,
        auth_methods: Vec::new(),
        meta: None,
    };
    let takes = init(json!({ "sessionCapabilities": { "additionalDirectories": {} } }));
    let web = dunce::canonicalize(&web).unwrap().to_string_lossy().into_owned();
    assert_eq!(mgr.shared.additional_directories(&takes, &api, None), vec![web.clone()]);
    // A task in a worktree of `api` isn't offered the project's own checkout.
    assert_eq!(mgr.shared.additional_directories(&takes, &worktree, Some(&api)), vec![web]);
    assert!(mgr.shared.additional_directories(&init(json!({})), &api, None).is_empty());
}
