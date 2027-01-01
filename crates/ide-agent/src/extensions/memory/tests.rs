use super::*;
use crate::extensions::memory::discover::discover_memories;
use crate::extensions::memory::edit::{create_memory, delete_memory, promote_memory, reset_provider_memory};
use crate::extensions::memory::hermes_config::{read_hermes_config_memory_mode, write_hermes_config_memory_mode};
use crate::extensions::memory::stage::stage;
use crate::model::{
    AgentMemoryCreateTarget, AgentMemoryKind, AgentMemoryOrigin, AgentMemoryOverrides, AgentMemorySource,
    CreateAgentMemoryInput, McpScope, PromoteAgentMemoryInput,
};
use ide_core::settings::{AgentMemoryEntryPolicy, AgentMemoryMode, AgentMemorySettings, AutoMemoryMode};
use std::collections::BTreeMap;
use std::path::Path;

fn write(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

#[test]
fn discovers_multi_agent_memories_normalizes_globs_and_deduplicates_imports_and_symlinks() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("repo");
    let home = tmp.path().join("home");

    write(&ws.join("AGENTS.md"), "# Repo Rules\nAlways run targeted tests first.\n");
    // Thin `@AGENTS.md` wrapper in `CLAUDE.md` collapses onto `AGENTS.md`.
    write(&ws.join("CLAUDE.md"), "@AGENTS.md\n");
    write(&ws.join(".claude/rules/api.md"), "---\npaths:\n  - \"crates/**/*.rs\"\n---\nValidate all RPC arguments.\n");
    write(
        &ws.join(".github/instructions/ts.instructions.md"),
        "---\ndescription: \"TypeScript UI standards\"\napplyTo: \"src/**/*.ts, src/**/*.tsx\"\n---\nUse CSS modules.\n",
    );
    write(
        &ws.join(".cursor/rules/react.mdc"),
        "---\ndescription: React conventions\nglobs: src/features/**/*.tsx\nalwaysApply: false\n---\nPrefer named exports.\n",
    );
    write(&ws.join("GEMINI.md"), "Use concise summaries.\n");
    write(&ws.join("packages/sub/AGENTS.md"), "Subpackage build note.\n");

    // Claude auto-memory + near-cap `MEMORY.md`
    let escaped = crate::native::claude::history::escape(&dunce::canonicalize(&ws).unwrap());
    let claude_mem = home.join(".claude/projects").join(escaped).join("memory");
    let long_index = (0..205).map(|i| format!("- item {i}")).collect::<Vec<_>>().join("\n");
    write(&claude_mem.join("MEMORY.md"), &long_index);
    write(
        &claude_mem.join("feedback_tests.md"),
        "---\ntype: feedback\ndescription: Run targeted vitest first\n---\nAvoid running full suite on single-file edits.\n",
    );

    // Codex auto-memory + Hermes profile memory + Gemini user instructions
    write(&home.join(".codex/memories/MEMORY.md"), "Codex consolidated index\n");
    write(&home.join(".codex/memories/rollout_summaries/r1.md"), "Rollout 1 summary\n");
    write(&home.join(".hermes/profile.yaml"), "display_name: default\n");
    write(&home.join(".hermes/memories/MEMORY.md"), "Hermes agent note\n");
    write(&home.join(".hermes/memories/USER.md"), "Hermes user profile\n");
    write(&home.join(".gemini/GEMINI.md"), "\x1b[31mPrefer dark mode mocks\x1b[0m\n");

    let found = discover_memories(std::slice::from_ref(&ws), Some(&home));

    // `CLAUDE.md` collapsed onto `AGENTS.md`
    let agents_md = found.iter().find(|e| e.id == "workspace::AGENTS.md").unwrap();
    assert!(agents_md.also_in.contains(&AgentMemorySource::ClaudeWorkspace));
    assert!(!found.iter().any(|e| e.id == "claudeWorkspace::CLAUDE.md"));

    // Glob normalization across Claude (`paths`), Copilot (`applyTo`), and Cursor (`globs`)
    let claude_rule = found.iter().find(|e| e.id == "claudeWorkspace::.claude/rules/api.md").unwrap();
    assert_eq!(claude_rule.kind, AgentMemoryKind::Rule);
    assert_eq!(claude_rule.paths, ["crates/**/*.rs"]);

    let copilot_rule =
        found.iter().find(|e| e.id == "githubWorkspace::.github/instructions/ts.instructions.md").unwrap();
    assert_eq!(copilot_rule.paths, ["src/**/*.ts", "src/**/*.tsx"]);
    assert_eq!(copilot_rule.description, "TypeScript UI standards");

    let cursor_rule = found.iter().find(|e| e.id == "cursorWorkspace::.cursor/rules/react.mdc").unwrap();
    assert_eq!(cursor_rule.kind, AgentMemoryKind::Rule);
    assert_eq!(cursor_rule.paths, ["src/features/**/*.tsx"]);

    // Monorepo subpackage discovered
    assert!(found.iter().any(|e| e.id == "workspace::packages/sub/AGENTS.md"));

    // Claude `MEMORY.md` cap warning & feedback category
    let claude_idx = found.iter().find(|e| e.id == "claudeAuto::MEMORY.md").unwrap();
    assert!(!claude_idx.valid);
    assert!(claude_idx.warnings.iter().any(|w| w.contains("exceeds Claude Code's startup limit")));
    let feedback = found.iter().find(|e| e.id == "claudeAuto::feedback_tests.md").unwrap();
    assert_eq!(feedback.category.as_deref(), Some("feedback"));
    assert!(feedback.writable);

    // ANSI stripped on the user's Gemini instructions
    let personal = found.iter().find(|e| e.id == "geminiUser::GEMINI.md").unwrap();
    assert_eq!(personal.description, "Prefer dark mode mocks");

    // Codex & Hermes discovered
    assert!(found.iter().any(|e| e.id == "codexAuto::MEMORY.md"));
    assert!(found.iter().any(|e| e.id == "hermesAuto::USER.md"));
}

#[test]
fn broken_imports_ignore_markdown_code_fences_and_inline_spans() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path();
    write(&ws.join("docs/real.md"), "Real doc\n");
    write(
        &ws.join("CLAUDE.md"),
        "See @docs/real.md and `@docs/inline-ignored.md`.\n```md\n@docs/fence-ignored.md\n```\nAlso @docs/missing.md\n",
    );
    let found = discover_memories(&[ws.to_path_buf()], None);
    let entry = found.iter().find(|e| e.id == "claudeWorkspace::CLAUDE.md").unwrap();
    assert_eq!(entry.warnings, ["Unresolved `@docs/missing.md` import"]);
}

/// A file size limit stands in for a full disk. It holds for a whole process, so the write
/// runs in one of its own.
#[test]
#[cfg(unix)]
fn a_failed_write_leaves_the_hermes_config_as_it_was() {
    const HOME: &str = "OPENIDEA_TEST_HERMES_CONFIG_HOME";
    let test = "extensions::memory::tests::a_failed_write_leaves_the_hermes_config_as_it_was";

    if let Some(home) = std::env::var_os(HOME) {
        write_hermes_config_memory_mode(&Path::new(&home).join(".hermes"), AutoMemoryMode::Off).unwrap_err();
        return;
    }

    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join(".hermes/config.yaml");
    // As long as the limit allows where a block is 1 KB (512 bytes elsewhere): turning memory
    // off makes it longer.
    let mut before = String::from("memory:\n  memory_enabled: true\nmodel:\n  default: ");
    before.push_str(&"m".repeat(8 * 1024 - before.len() - 1));
    before.push('\n');
    write(&config, &before);

    let run = std::process::Command::new("sh")
        .args(["-c", r#"trap "" XFSZ; ulimit -f 8; exec "$0" --exact "$1""#])
        .arg(std::env::current_exe().unwrap())
        .arg(test)
        .env(HOME, tmp.path())
        .output()
        .unwrap();

    let output = String::from_utf8_lossy(&run.stdout);
    assert!(output.contains("1 passed"), "{output}");
    assert!(std::fs::read_to_string(&config).unwrap() == before, "config.yaml changed");
    assert_eq!(std::fs::read_dir(config.parent().unwrap()).unwrap().count(), 1, "no copy left behind");
}

#[test]
fn a_hermes_config_that_is_not_utf8_is_not_replaced() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join(".hermes/config.yaml");
    let before = b"# caf\xe9\nmodel:\n  default: hermes\n";
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, before).unwrap();

    write_hermes_config_memory_mode(&tmp.path().join(".hermes"), AutoMemoryMode::Off).unwrap_err();
    assert_eq!(std::fs::read(&config).unwrap(), before);
}

#[test]
fn policy_resolution_enforces_workspace_trust_and_precedence() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let home = tmp.path().join("home");
    write(&ws.join("AGENTS.md"), "Workspace instructions\n");
    write(&home.join(".claude/CLAUDE.md"), "User memory\n");

    let entries = discover_memories(std::slice::from_ref(&ws), Some(&home));

    let mut ws_settings = AgentMemorySettings { auto_memory: AutoMemoryMode::ReadWrite, ..Default::default() };
    // Untrusted workspace tries to turn user memory `Always` on (ignored!) and another `Off` (honored).
    ws_settings.entries.insert(
        "claudeUser::CLAUDE.md".into(),
        AgentMemoryEntryPolicy { mode: AgentMemoryMode::Always, agents: Vec::new() },
    );

    let untrusted = MemoryPolicy {
        user: AgentMemorySettings::default(),
        workspace: ws_settings.clone(),
        workspace_trusted: false,
        workspace_roots: vec![ws.clone()],
    };
    let cat = resolve_catalog(entries.clone(), None, &untrusted, Some(&home));
    // Workspace entry locked `Off` by Trust
    let ws_state = cat.entries.iter().find(|s| s.entry.id == "workspace::AGENTS.md").unwrap();
    assert_eq!((ws_state.mode, ws_state.origin), (AgentMemoryMode::Off, AgentMemoryOrigin::Trust));
    // Untrusted workspace could NOT escalate `claudeUser::CLAUDE.md` or `autoMemory`
    let user_state = cat.entries.iter().find(|s| s.entry.id == "claudeUser::CLAUDE.md").unwrap();
    assert_eq!((user_state.mode, user_state.origin), (AgentMemoryMode::Auto, AgentMemoryOrigin::None));
    assert_eq!(cat.auto_memory, AutoMemoryMode::Inherit);

    // Session override wins in a trusted workspace
    let trusted = MemoryPolicy { workspace_trusted: true, ..untrusted };
    let session = AgentMemoryOverrides {
        auto_memory: Some(AutoMemoryMode::ReadOnly),
        entries: BTreeMap::from([("workspace::AGENTS.md".into(), AgentMemoryMode::Off)]),
    };
    let cat2 = resolve_catalog(entries, Some(&session), &trusted, Some(&home));
    assert_eq!((cat2.auto_memory, cat2.auto_memory_origin), (AutoMemoryMode::ReadOnly, AgentMemoryOrigin::Session));
    let ws_state2 = cat2.entries.iter().find(|s| s.entry.id == "workspace::AGENTS.md").unwrap();
    assert_eq!((ws_state2.mode, ws_state2.origin), (AgentMemoryMode::Off, AgentMemoryOrigin::Session));
}

#[test]
fn stages_per_driver_delivery_for_claude_codex_copilot_and_hermes() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let home = tmp.path().join("home");
    let farm = tmp.path().join("farm");

    write(&ws.join("AGENTS.md"), "Shared workspace rule\n");
    write(&ws.join("CLAUDE.md"), "Claude-specific rule\n");
    write(&ws.join("CLAUDE.local.md"), "Noisy local note\n");
    write(
        &ws.join(".github/instructions/ipc.instructions.md"),
        "---\napplyTo: \"crates/**/*.rs\"\n---\nUse async IPC for disk ops.\n",
    );
    write(&home.join(".gemini/GEMINI.md"), "Keep PRs focused.\n");
    write(&home.join(".hermes/profile.yaml"), "display_name: default\n");

    let entries = discover_memories(std::slice::from_ref(&ws), Some(&home));
    let session = AgentMemoryOverrides {
        auto_memory: Some(AutoMemoryMode::ReadOnly),
        entries: BTreeMap::from([
            ("claudeWorkspace::CLAUDE.local.md".into(), AgentMemoryMode::Off),
            // `Always` delivers another agent's files to every agent, path scope dropped.
            ("githubWorkspace::.github/instructions/ipc.instructions.md".into(), AgentMemoryMode::Always),
            ("geminiUser::GEMINI.md".into(), AgentMemoryMode::Always),
        ]),
    };
    let policy = MemoryPolicy { workspace_roots: vec![ws.clone()], workspace_trusted: true, ..Default::default() };
    let cat = resolve_catalog(entries, Some(&session), &policy, Some(&home));

    // 1. Claude delivery
    let claude = stage(&farm, "claude", &cat.entries, AutoMemoryMode::ReadOnly, &ws, Some(&home)).unwrap();
    assert_eq!(claude.claude_auto_memory, Some(false));
    assert_eq!(claude.claude_instruction_files.as_deref(), Some("claude-md-and-agents-md"));
    assert!(claude.claude_md_excludes.iter().any(|p| p.ends_with("CLAUDE.local.md")));
    assert!(claude.claude_add_dir.is_some());
    assert!(claude.claude_additional_dirs_claude_md);
    let staged_rule =
        std::fs::read_to_string(farm.join(".claude/rules/githubworkspace-github-instructions-ipc-instructions-md.md"))
            .unwrap();
    assert_eq!(staged_rule, "Use async IPC for disk ops.\n");
    assert!(farm.join(".claude/rules/geminiuser-gemini-md.md").is_file());

    // 2. Codex delivery
    let codex = stage(&farm, "codex", &cat.entries, AutoMemoryMode::ReadOnly, &ws, Some(&home)).unwrap();
    assert_eq!(codex.codex_use_memories, Some(true));
    assert_eq!(codex.codex_generate_memories, Some(false));
    assert!(codex.codex_developer_instructions.as_deref().unwrap().contains("Keep PRs focused."));

    // 3. Copilot delivery
    let copilot = stage(&farm, "copilot", &cat.entries, AutoMemoryMode::ReadOnly, &ws, Some(&home)).unwrap();
    assert_eq!(copilot.copilot_enable_memory, Some(true));
    assert!(copilot.copilot_exclude_store_memory);
    let copilot_message = copilot.copilot_system_message.as_deref().unwrap();
    assert!(copilot_message.contains("Keep PRs focused."));
    // Copilot reads `.github/instructions` natively: not repeated in the system message.
    assert!(!copilot_message.contains("Use async IPC"));

    // 4. Hermes delivery updates config.yaml
    let _ = stage(&farm, "hermes", &cat.entries, AutoMemoryMode::Off, &ws, Some(&home)).unwrap();
    assert_eq!(read_hermes_config_memory_mode(&home.join(".hermes")), Some(AutoMemoryMode::Off));
}

#[test]
fn creating_a_rule_keeps_the_existing_file() {
    use AgentMemoryCreateTarget::{AgentsMd, ClaudeRule, CopilotInstruction, CursorRule};

    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let home = tmp.path().join("home");
    let create = |scope, target, name: &str| {
        let input = CreateAgentMemoryInput {
            scope,
            target,
            name: name.into(),
            description: None,
            paths: Vec::new(),
            content: "new text".into(),
        };
        create_memory(&input, Some(&ws), Some(&home))
    };

    for (scope, target, existing) in [
        (McpScope::Workspace, ClaudeRule, ws.join(".claude/rules/testing.md")),
        (McpScope::User, ClaudeRule, home.join(".claude/rules/testing.md")),
        (McpScope::Workspace, CopilotInstruction, ws.join(".github/instructions/testing.instructions.md")),
        (McpScope::Workspace, CursorRule, ws.join(".cursor/rules/testing.mdc")),
    ] {
        write(&existing, "mine");

        let error = create(scope, target, "testing").unwrap_err();
        assert!(error.contains("already exists"), "{error}");
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "mine");

        let created = create(scope, target, "testing-2").unwrap();
        assert!(std::fs::read_to_string(created).unwrap().contains("new text"));
    }

    write(&ws.join("AGENTS.md"), "mine");
    create(McpScope::Workspace, AgentsMd, "").unwrap();
    assert_eq!(std::fs::read_to_string(ws.join("AGENTS.md")).unwrap(), "mine\n\nnew text\n");
}

/// A file size limit stands in for a full disk. It holds for a whole process, so the writes
/// run in one of their own.
#[test]
#[cfg(unix)]
fn a_failed_write_leaves_agents_md_as_it_was() {
    const DIR: &str = "OPENIDEA_TEST_AGENTS_MD_DIR";
    let test = "extensions::memory::tests::a_failed_write_leaves_agents_md_as_it_was";
    let paths = |dir: &Path| (dir.join("ws"), dir.join("home"));

    if let Some(dir) = std::env::var_os(DIR) {
        let (ws, home) = paths(Path::new(&dir));
        for scope in [McpScope::Workspace, McpScope::User] {
            let input = CreateAgentMemoryInput {
                scope,
                target: AgentMemoryCreateTarget::AgentsMd,
                name: String::new(),
                description: None,
                paths: Vec::new(),
                content: "new text ".repeat(8192),
            };
            create_memory(&input, Some(&ws), Some(&home)).unwrap_err();
        }
        let input =
            PromoteAgentMemoryInput { source_id: "claudeAuto::long.md".into(), heading: None, remove_source: true };
        let found = discover_memories(std::slice::from_ref(&ws), Some(&home));
        let error = promote_memory(&input, &found, &ws).unwrap_err();
        assert!(!error.contains("not found"), "{error}");
        return;
    }

    let tmp = tempfile::tempdir().unwrap();
    let (ws, home) = paths(tmp.path());
    let files = [ws.join("AGENTS.md"), home.join(".codex/AGENTS.md")];
    for file in &files {
        write(file, "mine\n");
    }
    let escaped = crate::native::claude::history::escape(&dunce::canonicalize(&ws).unwrap());
    let note = home.join(".claude/projects").join(escaped).join("memory/long.md");
    write(&note, &"a long note ".repeat(8192));

    let run = std::process::Command::new("sh")
        .args(["-c", r#"trap "" XFSZ; ulimit -f 8; exec "$0" --exact "$1""#])
        .arg(std::env::current_exe().unwrap())
        .arg(test)
        .env(DIR, tmp.path())
        .output()
        .unwrap();

    let output = String::from_utf8_lossy(&run.stdout);
    assert!(output.contains("1 passed"), "{output}");
    for file in &files {
        assert!(std::fs::read_to_string(file).unwrap() == "mine\n", "{} changed", file.display());
        assert_eq!(std::fs::read_dir(file.parent().unwrap()).unwrap().count(), 1, "no copy left behind");
    }
    assert!(note.exists());
}

#[test]
fn create_promote_delete_and_reset_roundtrip() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&ws).unwrap();

    // Reject path traversal in a new rule's name
    assert!(
        create_memory(
            &CreateAgentMemoryInput {
                scope: McpScope::Workspace,
                target: AgentMemoryCreateTarget::ClaudeRule,
                name: "../evil".into(),
                description: None,
                paths: Vec::new(),
                content: "bad".into(),
            },
            Some(&ws),
            Some(&home),
        )
        .is_err()
    );

    // Simulate Claude auto-memory note and promote it into `AGENTS.md` with source cleanup
    let escaped = crate::native::claude::history::escape(&dunce::canonicalize(&ws).unwrap());
    let note_path = home.join(".claude/projects").join(escaped).join("memory/feedback_lint.md");
    write(&note_path, "---\ntype: feedback\n---\nRun `pnpm lint` before pushing.\n");

    let found = discover_memories(std::slice::from_ref(&ws), Some(&home));
    let promoted = promote_memory(
        &PromoteAgentMemoryInput {
            source_id: "claudeAuto::feedback_lint.md".into(),
            heading: Some("Verification".into()),
            remove_source: true,
        },
        &found,
        &ws,
    )
    .unwrap();
    assert_eq!(promoted, ws.join("AGENTS.md"));
    assert!(!note_path.exists());
    let agents_text = std::fs::read_to_string(ws.join("AGENTS.md")).unwrap();
    assert!(agents_text.contains("## Verification\n\nRun `pnpm lint` before pushing."));

    // Curated `AGENTS.md` refuses `delete_memory`
    let found2 = discover_memories(std::slice::from_ref(&ws), Some(&home));
    assert!(delete_memory("workspace::AGENTS.md", &found2).is_err());

    // Provider reset clears Codex memories
    write(&home.join(".codex/memories/MEMORY.md"), "stale\n");
    assert_eq!(reset_provider_memory("codex", std::slice::from_ref(&ws), Some(&home)).unwrap(), 1);
    assert!(!home.join(".codex/memories/MEMORY.md").exists());
}

fn set_auto_memory_dir(home: &Path, dir: &str) {
    write(&home.join(".claude/settings.json"), &serde_json::json!({ "autoMemoryDirectory": dir }).to_string());
}

#[test]
#[cfg(unix)]
fn reset_leaves_files_behind_links() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let outside = tmp.path().join("outside");
    let deeper = tmp.path().join("deeper");
    let notes = home.join("notes");
    set_auto_memory_dir(&home, "~/notes");
    write(&notes.join("MEMORY.md"), "note\n");
    write(&notes.join("topics/a.md"), "note\n");
    write(&outside.join("keep.md"), "keep\n");
    write(&outside.join("target.md"), "keep\n");
    write(&deeper.join("deep.md"), "keep\n");
    symlink(&deeper, outside.join("deeper")).unwrap();
    symlink(&outside, notes.join("linked")).unwrap();
    symlink(notes.join("linked"), notes.join("chained")).unwrap();
    symlink(&outside, notes.join("topics/nested")).unwrap();
    symlink(outside.join("target.md"), notes.join("target.md")).unwrap();

    assert_eq!(reset_provider_memory("claude", &[], Some(&home)).unwrap(), 3);
    for gone in ["MEMORY.md", "topics/a.md", "target.md"] {
        assert!(notes.join(gone).symlink_metadata().is_err(), "{gone} should be deleted");
    }
    for kept in [outside.join("keep.md"), outside.join("target.md"), deeper.join("deep.md")] {
        assert!(kept.is_file(), "{} should be kept", kept.display());
    }

    let codex = home.join(".codex/memories");
    write(&codex.join("MEMORY.md"), "note\n");
    symlink(&outside, codex.join("linked")).unwrap();
    assert_eq!(reset_provider_memory("codex", &[], Some(&home)).unwrap(), 1);
    assert!(outside.join("keep.md").is_file() && outside.join("target.md").is_file());

    // The memory folder itself may be a link: the notes live where it leads.
    let shared = tmp.path().join("shared");
    write(&shared.join("MEMORY.md"), "note\n");
    std::fs::remove_dir_all(&notes).unwrap();
    symlink(&shared, &notes).unwrap();
    assert_eq!(reset_provider_memory("claude", &[], Some(&home)).unwrap(), 1);
    assert!(!shared.join("MEMORY.md").exists());

    // An empty folder is not an error.
    assert_eq!(reset_provider_memory("claude", &[], Some(&home)).unwrap(), 0);
}

#[test]
fn reset_refuses_the_home_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&ws).unwrap();
    let escaped = crate::native::claude::history::escape(&dunce::canonicalize(&ws).unwrap());
    let files = [
        home.join("README.md"),
        home.join("docs/a.md"),
        home.join(".claude/projects").join(escaped).join("memory/note.md"),
    ];
    for file in &files {
        write(file, "keep\n");
    }

    // The home folder itself and a folder above it.
    for dir in ["~/".to_owned(), tmp.path().to_string_lossy().into_owned()] {
        set_auto_memory_dir(&home, &dir);
        let result = reset_provider_memory("claude", std::slice::from_ref(&ws), Some(&home));
        assert!(result.is_err(), "{dir}: {result:?}");
        assert!(files.iter().all(|f| f.is_file()), "{dir}");
    }
}

#[test]
#[cfg(unix)]
fn reset_refuses_the_home_folder_under_another_spelling() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    write(&home.join("README.md"), "keep\n");
    let link = tmp.path().join("link");
    symlink(&home, &link).unwrap();

    let mut spellings = vec![link.clone()];
    // A case-insensitive volume (the macOS default) opens the same folder under this name.
    let upper = tmp.path().join("HOME");
    if upper.is_dir() {
        spellings.push(upper);
    }
    for dir in &spellings {
        set_auto_memory_dir(&home, &dir.to_string_lossy());
        let result = reset_provider_memory("claude", &[], Some(&home));
        assert!(result.is_err(), "{}: {result:?}", dir.display());
        assert!(home.join("README.md").is_file(), "{}", dir.display());
    }

    // The home folder handed in through a link, the setting naming it directly.
    set_auto_memory_dir(&home, &home.to_string_lossy());
    assert!(reset_provider_memory("claude", &[], Some(&link)).is_err());
    assert!(home.join("README.md").is_file());

    // Codex's folder linking to the home folder.
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    symlink(&home, home.join(".codex/memories_v2")).unwrap();
    write(&home.join(".codex/memories/MEMORY.md"), "note\n");
    assert!(reset_provider_memory("codex", &[], Some(&home)).is_err());
    assert!(home.join("README.md").is_file() && home.join(".codex/memories/MEMORY.md").is_file());
}
