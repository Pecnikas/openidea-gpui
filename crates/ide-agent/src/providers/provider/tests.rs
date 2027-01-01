use super::*;
use crate::model::{AgentCommandReadOnlyReason, AgentSource, CustomAgentInput, GhAuthAccount};
use crate::providers::provider::builtin::{set_builtin_additional_args, set_builtin_command, set_builtin_env};
use crate::providers::provider::custom::{CustomAgent, RegistryRef, import_acp, load, remove_custom, save_custom};
use crate::providers::provider::github::{
    copilot_github_account, parse_gh_auth_status_json, parse_gh_auth_status_text, sanitize_copilot_env_with,
};
use crate::providers::provider::launch::render_shell_command;
use crate::providers::provider::sign_in::{
    builtin_login_args, parse_claude_auth_status, parse_qoder_signed_in, render_login_hint,
};
use ide_ai::SecretStore as EnvSecrets;
use ide_core::IdeResult;
use std::collections::BTreeMap;
use std::path::Path;

#[cfg(unix)]
#[test]
fn node_agent_login_reports_an_unsatisfied_engine_before_starting() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path().join("bin");
    let package = temp.path().join("lib/node_modules/@qoder-ai/qodercli");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(
        package.join("package.json"),
        r#"{"name":"@qoder-ai/qodercli","bin":{"qodercli":"cli.js"},"engines":{"node":">=999999"}}"#,
    )
    .unwrap();
    let entry = package.join("cli.js");
    std::fs::write(&entry, "#!/usr/bin/env node\n").unwrap();
    symlink(&entry, bin.join("qodercli")).unwrap();
    std::fs::write(bin.join("node"), "#!/bin/sh\necho v16.20.2\n").unwrap();
    for executable in [entry, bin.join("node")] {
        ide_core::script::make_executable(&executable);
    }
    std::fs::write(
        temp.path().join("qoder.toml"),
        format!("name = 'Qoder'\ncommand = 'qodercli'\n[env]\nPATH = {:?}\n", bin.to_str().unwrap()),
    )
    .unwrap();

    let error = crate::manager::providers::login_launch_without_project(Some(temp.path()), None, temp.path(), "qoder")
        .unwrap_err();
    assert_eq!(error.kind, ide_core::error::ErrorKind::Unavailable);
    assert!(error.message.contains("Qoder needs Node.js >=999999, found 16.20.2 on PATH"), "{error}");
}
use serde_json::json;

#[test]
fn hermes_is_built_in_over_acp() {
    let spec = builtin_spec("hermes").unwrap();
    assert_eq!(spec.driver, Driver::Acp);
    let info = describe(&spec);
    assert_eq!((info.name.as_str(), info.command.as_str()), ("Hermes Agent", "hermes acp"));
    assert_eq!(info.login_hint.as_deref(), Some("Run `hermes model` in a terminal."));
}

#[test]
fn antigravity_is_built_in_over_acp() {
    let spec = builtin_spec("antigravity-acp").unwrap();
    assert_eq!(spec.driver, Driver::Acp);
    assert!(!is_builtin("antigravity-acp"));
    let info = describe(&spec);
    assert_eq!((info.name.as_str(), info.command.as_str()), ("Google Antigravity", "agy acp"));
    assert_eq!(info.login_hint.as_deref(), Some("Run `agy login` in a terminal."));
    assert!(info.command_editable);
    assert_eq!(info.additional_args, Some(vec![]));
}

#[test]
fn registry_antigravity_does_not_inherit_cli_login_subcommand() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join(if cfg!(windows) { "agy_acp_server.exe" } else { "agy_acp_server.par" });
    std::fs::write(&bin, "#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        ide_core::script::make_executable(&bin);
    }
    CustomAgent {
        name: Some("Google Antigravity".into()),
        base: None,
        driver: Driver::Acp,
        command: bin.to_string_lossy().into_owned(),
        args: Vec::new(),
        additional_args: Vec::new(),
        env: BTreeMap::new(),
        registry: Some(RegistryRef { id: "antigravity-acp".into(), version: "1.5.2".into() }),
    }
    .write(&dir.path().join("antigravity-acp.toml"))
    .unwrap();

    let reg = load(Some(dir.path()), None).into_iter().find(|s| s.id == "antigravity-acp").unwrap();
    assert_eq!(reg.source, AgentSource::Registry { version: "1.5.2".into(), update: None });
    assert_eq!(reg.login_hint, "Sign in with the agent's own command line first.");
    assert_eq!(describe(&reg).login_hint.as_deref(), Some("Sign in with the agent's own command line first."));
    assert!(reg.login_launch(dir.path(), None).is_err());
    let terminal_launch = reg.login_launch(dir.path(), Some(&["--login".into()])).unwrap();
    assert_eq!(terminal_launch.program, bin);
    assert_eq!(terminal_launch.args, ["--login"]);

    std::fs::remove_file(dir.path().join("antigravity-acp.toml")).unwrap();
    let builtin = load(Some(dir.path()), None).into_iter().find(|s| s.id == "antigravity-acp").unwrap();
    assert_eq!(builtin.source, AgentSource::Builtin);
    assert_eq!((builtin.command.as_str(), builtin.args.as_slice()), ("agy", &["acp".to_owned()][..]));
}

#[test]
fn qoder_global_and_cn_editions_are_both_built_in() {
    let info = |id: &str| describe(&load(None, None).into_iter().find(|s| s.id == id).unwrap());
    let (global, cn) = (info("qoder"), info("qodercn"));
    assert_eq!((global.name.as_str(), global.command.as_str()), ("Qoder", "qodercli --acp"));
    assert_eq!((cn.name.as_str(), cn.command.as_str()), ("Qoder CN", "qoderclicn --acp"));
    assert_eq!(global.login_hint.as_deref(), Some("Run `qodercli login` in a terminal."));
}

#[test]
fn qodercn_is_available_without_a_file_and_preserves_existing_customizations() {
    let dir = tempfile::tempdir().unwrap();
    let qodercn = load(None, None).into_iter().find(|s| s.id == "qodercn").unwrap();
    assert_eq!(qodercn.driver, Driver::Acp);
    assert!(!is_unlisted(&qodercn));
    let info = describe(&qodercn);
    assert_eq!(info.name, "Qoder CN");
    assert_eq!(info.command, "qoderclicn --acp");
    assert_eq!(info.source, AgentSource::Builtin);
    assert!(info.command_editable);
    assert_eq!(info.login_hint.as_deref(), Some("Run `qoderclicn login` in a terminal."));

    std::fs::write(
        dir.path().join("qodercn.toml"),
        "command = \"/custom/qoderclicn\"\nargs = [\"--acp\"]\n[env]\nK = \"v\"\n",
    )
    .unwrap();
    let specs = load(Some(dir.path()), None);
    assert_eq!(specs.iter().filter(|s| s.id == "qodercn").count(), 1);
    let custom = specs.iter().find(|s| s.id == "qodercn").unwrap();
    assert_eq!(custom.command, "/custom/qoderclicn");
    assert_eq!(custom.env, [("K".into(), "v".into())]);
    set_builtin_command(dir.path(), None, "qodercn", None).unwrap();
    let reset = load(Some(dir.path()), None).into_iter().find(|s| s.id == "qodercn").unwrap();
    assert_eq!(reset.command, "qoderclicn");
    assert_eq!(reset.args, ["--acp"]);
    assert_eq!(reset.env, custom.env);
}

#[test]
fn every_builtin_login_hint_yields_the_arguments_sign_in_runs() {
    // Sign In runs the arguments in the hint's backticks: rewording a hint must keep that form.
    for spec in builtins() {
        if matches!(spec.id.as_str(), "claude-acp" | "codex-acp" | "vibe") {
            continue;
        }
        assert!(builtin_login_args(&spec).is_some(), "{}: {}", spec.id, spec.login_hint);
    }
    let args = |id: &str| builtin_login_args(&builtin_spec(id).unwrap()).unwrap();
    // Bare `claude` opens a session that never exits when an account is already signed in.
    assert_eq!(args("claude"), ["auth", "login"]);
    assert_eq!(args("copilot"), ["login"]);
    assert_eq!(args("goose"), ["configure"]);
    assert_eq!(args("hermes"), ["model"]);
    assert_eq!(args("antigravity-acp"), ["login"]);
    // dsh requires an explicit profile; bare `dsh` exits with an error.
    assert_eq!(args("deepseek-harness"), ["--profile", "web"]);
    assert!(args("qwen").is_empty());
}

#[test]
fn login_hints_cover_all_builtin_commands_and_preserve_separate_login_tools() {
    for spec in builtins() {
        let separate = matches!(spec.id.as_str(), "claude-acp" | "codex-acp" | "vibe");
        for windows in [false, true] {
            let program =
                if windows { Path::new(r"C:\Agent Tools\renamed.cmd") } else { Path::new("/agent tools/renamed") };
            let hint = render_login_hint(&spec, program, None, windows);
            if separate {
                assert_eq!(hint, spec.login_hint, "{}", spec.id);
            } else {
                let prefix =
                    if windows { "Run `& 'C:\\Agent Tools\\renamed.cmd'" } else { "Run `'/agent tools/renamed'" };
                assert!(hint.starts_with(prefix), "{}: {hint}", spec.id);
                assert_eq!(
                    render_login_hint(&spec, program, Some(program), windows),
                    spec.login_hint,
                    "a PATH-resolved command stays bare: {}",
                    spec.id
                );
                assert_eq!(render_login_hint(&spec, program, Some(Path::new("/other/install")), windows), hint);
            }
        }
    }
}

#[test]
fn login_programs_quote_shell_metacharacters_and_keep_arguments() {
    let cursor = builtin_spec("cursor").unwrap();
    assert_eq!(
        render_login_hint(&cursor, Path::new("/agent's tools/$cli"), None, false),
        "Run `'/agent'\\''s tools/$cli' login` in a terminal."
    );
    assert_eq!(
        render_login_hint(&cursor, Path::new(r"C:\agent's tools\$cli.cmd"), None, true),
        r"Run `& 'C:\agent''s tools\$cli.cmd' login` in a terminal."
    );
    let opencode = builtin_spec("opencode").unwrap();
    assert_eq!(
        render_login_hint(&opencode, Path::new("/registry/opencode"), None, false),
        "Run `'/registry/opencode' auth login` in a terminal."
    );
    let mut custom = cursor;
    custom.id = "custom".into();
    custom.login_hint = "Sign in with the agent's own command line first.".into();
    assert_eq!(render_login_hint(&custom, Path::new("/custom"), None, false), custom.login_hint);
}

#[test]
fn launch_resolution_uses_the_child_path_and_absolutizes_relative_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let mut cursor = builtin_spec("cursor").unwrap();
    let command = if cfg!(windows) { "cursor-agent.cmd" } else { "cursor-agent" };
    let program = dir.path().join(command);
    std::fs::write(&program, "").unwrap();
    cursor.env.push(("PATH".into(), dir.path().to_string_lossy().into_owned()));
    let resolved = cursor.clone().resolve_for_launch(dir.path());
    assert_eq!(Path::new(&resolved.command), program);
    assert!(resolved.sign_in_message(&[]).contains(&*program.to_string_lossy()));
    cursor.command = format!("tools/{command}");
    let resolved = cursor.resolve_for_launch(dir.path());
    assert_eq!(Path::new(&resolved.command), dir.path().join("tools").join(command));
}

#[test]
fn terminal_login_programs_quote_the_binary_and_each_argument() {
    for (windows, expected) in [
        (false, "'/agent'\\''s tools/$cli' auth login --account 'user name' 'a'\\''b' '$token' ''"),
        (true, "& '/agent''s tools/$cli' auth login --account 'user name' 'a''b' '$token' ''"),
    ] {
        assert_eq!(
            render_shell_command(
                Path::new("/agent's tools/$cli"),
                ["auth", "login", "--account", "user name", "a'b", "$token", ""],
                windows
            ),
            expected
        );
    }
    let mut spec = builtin_spec("cursor").unwrap();
    spec.id = "custom".into();
    spec.source = AgentSource::Registry { version: "1.4.5".into(), update: None };
    spec.login_hint = "Sign in with the agent's own command line first.".into();
    for method in [
        json!({"type": "terminal"}),
        json!({"type": "terminal", "args": ["login", null]}),
        json!({"type": "agent", "args": ["login"]}),
    ] {
        assert_eq!(
            spec.sign_in_message(&[method]),
            "Cursor needs you to sign in. Sign in with the agent's own command line first."
        );
    }
}

#[cfg(unix)]
#[test]
fn registry_login_hint_names_the_installed_executable() {
    let mut spec = builtin_spec("cursor").unwrap();
    spec.command = "/registry path/dist-package/cursor-agent".into();
    assert_eq!(
        describe(&spec).login_hint.as_deref(),
        Some("Run `'/registry path/dist-package/cursor-agent' login` in a terminal.")
    );
}

#[cfg(unix)]
#[test]
fn codex_auto_launch_compares_daemon_and_path_installations() {
    let dir = tempfile::tempdir().unwrap();
    let cli = dir.path().join("cli/codex");
    let home = "codex:home";
    let daemon = dir.path().join(home).join("packages/app-server-daemon/current/bin/codex");
    for (program, version) in [(&cli, "1000.0.0"), (&daemon, "1000.1.0")] {
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(program, format!("#!/bin/sh\necho codex-cli {version}\n")).unwrap();
        ide_core::script::make_executable(program);
    }
    let mut spec = builtin_spec("codex").unwrap();
    spec.env = vec![("CODEX_HOME".into(), home.into()), ("PATH".into(), "cli".into())];
    let launch = spec.clone().resolve_for_launch(dir.path());
    assert_eq!(Path::new(&launch.command), daemon);
    assert_eq!(launch.args, ["app-server"]);
    assert!(
        spec.executables(None, dir.path(), None)
            .installs
            .iter()
            .any(|install| install.auto && Path::new(&install.path) == daemon)
    );

    let mut pinned = spec.clone();
    pinned.command = cli.to_string_lossy().into_owned();
    assert_eq!(Path::new(&pinned.resolve_for_launch(dir.path()).command), cli);

    std::fs::remove_file(daemon).unwrap();
    assert_eq!(Path::new(&spec.resolve_for_launch(dir.path()).command), cli);
}

#[test]
fn launch_metadata_distinguishes_defaults_overrides_and_read_only_agents() {
    let dir = tempfile::tempdir().unwrap();
    let list = || load(Some(dir.path()), None).iter().map(describe).collect::<Vec<_>>();
    let defaults = list();
    let codex = defaults.iter().find(|p| p.id == "codex").unwrap();
    assert_eq!(codex.program, "codex");
    assert_eq!(codex.default_program.as_deref(), Some("codex"));
    assert_eq!(codex.args, ["app-server"]);
    assert_eq!(codex.default_args, codex.args);
    assert_eq!(codex.command, "codex app-server");
    assert_eq!(codex.login_hint.as_deref(), Some("Run `codex login` in a terminal."));
    assert!(!codex.command_overridden);
    assert!(codex.command_editable);
    for p in &defaults {
        assert_eq!(p.source, AgentSource::Builtin);
        assert!(p.default_program.is_some());
        assert_eq!(p.command_editable, !uses_package_runner(&p.program));
        assert_eq!(
            p.command_read_only_reason,
            uses_package_runner(&p.program).then_some(AgentCommandReadOnlyReason::PackageRunner)
        );
    }
    set_builtin_command(dir.path(), None, "codex", Some("/path with spaces/codex")).unwrap();
    let overridden = list().into_iter().find(|p| p.id == "codex").unwrap();
    assert_eq!(overridden.program, "/path with spaces/codex");
    assert_eq!(overridden.args, codex.args);
    assert_eq!(overridden.default_program, codex.default_program);
    assert!(overridden.command_overridden && overridden.command_editable);
    assert_eq!(overridden.source, AgentSource::Builtin);
    set_builtin_command(dir.path(), None, "codex", Some("codex")).unwrap();
    assert!(!list().iter().find(|p| p.id == "codex").unwrap().command_overridden);
    std::fs::write(
        dir.path().join("gemini.toml"),
        "command = \"/registry/gemini\"\n[registry]\nid = \"gemini\"\nversion = \"1.0\"\n",
    )
    .unwrap();
    let registry = list().into_iter().find(|p| p.id == "gemini").unwrap();
    assert_eq!(registry.default_program.as_deref(), Some("gemini"));
    assert!(!registry.command_editable);
    assert_eq!(registry.command_read_only_reason, Some(AgentCommandReadOnlyReason::Registry));
    assert!(matches!(registry.source, AgentSource::Registry { .. }));
    std::fs::write(dir.path().join("mine.toml"), "command = \"mine\"\n").unwrap();
    let custom = list().into_iter().find(|p| p.id == "mine").unwrap();
    assert_eq!(custom.default_program, None);
    assert_eq!(custom.command_read_only_reason, Some(AgentCommandReadOnlyReason::CustomAgent));
}

#[test]
fn custom_agents_extend_and_override_the_builtins() {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
    write("mine.toml", "name = \"Mine\"\ncommand = \"/opt/mine\"\nargs = [\"acp\"]\n[env]\nK = \"v\"\n");
    write("gemini.toml", "command = \"gemini\"\nargs = [\"--acp\"]\n");
    write("broken.toml", "nope = 1\n");
    let specs = load(Some(dir.path()), None);
    let mine = specs.iter().find(|s| s.id == "mine").unwrap();
    assert_eq!((mine.name.as_str(), mine.command.as_str()), ("Mine", "/opt/mine"));
    assert_eq!(mine.env, vec![("K".to_owned(), "v".to_owned())]);
    let gemini = specs.iter().find(|s| s.id == "gemini").unwrap();
    assert_eq!((gemini.name.as_str(), gemini.args.as_slice()), ("gemini", &["--acp".to_owned()][..]));
    assert!(!specs.iter().any(|s| s.id == "broken"));
    assert_eq!(specs.iter().filter(|s| s.id == "claude").count(), 1);
    assert!(!installed("/definitely/not/here"));
    assert!(installed("sh"));
}

#[test]
fn installed_with_env_resolves_executables_on_provider_path() {
    let dir = tempfile::tempdir().unwrap();
    let name = if cfg!(windows) { "fake-agent.cmd" } else { "fake-agent" };
    let exe = dir.path().join(name);
    std::fs::write(&exe, "").unwrap();
    #[cfg(unix)]
    {
        ide_core::script::make_executable(&exe);
    }
    assert!(!installed("fake-agent"));
    let env = vec![("PATH".to_owned(), dir.path().to_string_lossy().into_owned())];
    assert!(installed_with_env("fake-agent", &env));
}

#[test]
fn set_builtin_env_writes_and_clears_the_environment() {
    let dir = tempfile::tempdir().unwrap();
    let env = BTreeMap::from([("CLAUDE_CODE_ENTRYPOINT".to_owned(), "openidea".to_owned())]);
    set_builtin_env(dir.path(), None, "claude", env.clone()).unwrap();
    let claude = load(Some(dir.path()), None).into_iter().find(|s| s.id == "claude").unwrap();
    assert_eq!(claude.env, vec![("CLAUDE_CODE_ENTRYPOINT".to_owned(), "openidea".to_owned())]);
    assert_eq!(describe(&claude).env, env);
    // The command override and the environment are kept independently.
    set_builtin_command(dir.path(), None, "claude", Some("/opt/claude")).unwrap();
    set_builtin_command(dir.path(), None, "claude", None).unwrap();
    assert!(dir.path().join("claude.toml").is_file());
    set_builtin_env(dir.path(), None, "claude", BTreeMap::new()).unwrap();
    assert!(!dir.path().join("claude.toml").exists());
    set_builtin_env(dir.path(), None, "not-a-builtin", env).unwrap_err();
}

#[test]
fn additional_args_append_and_reset_without_replacing_agent_file_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let omp = || load(Some(root), None).into_iter().find(|spec| spec.id == "omp").unwrap();
    assert_eq!(describe(&omp()).additional_args, Some(vec![]));
    set_builtin_additional_args(root, None, "omp", vec!["--extra".into()]).unwrap();
    assert_eq!(omp().args, ["acp", "--extra"]);
    set_builtin_additional_args(root, None, "omp", vec![]).unwrap();
    assert!(!root.join("omp.toml").exists());

    let file = root.join("omp.toml");
    std::fs::write(
        &file,
        "name = \"My OMP\"\ncommand = \"/opt/my tools/omp\"\nargs = [\"acp\", \"--manual\"]\n[env]\nKEEP = \"value\"\n",
    )
    .unwrap();
    let original = omp();
    let extra = vec!["--label".into(), "two words".into(), String::new()];
    set_builtin_additional_args(root, None, "omp", extra.clone()).unwrap();
    let configured = omp();
    assert_eq!(configured.args, ["acp", "--manual", "--label", "two words", ""]);
    assert_eq!(describe(&configured).additional_args, Some(extra));
    set_builtin_additional_args(root, None, "omp", vec![]).unwrap();
    assert_eq!(omp(), original);
}

#[test]
fn additional_args_cannot_modify_managed_or_non_acp_launches() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("gemini.toml"),
        "command = \"gemini\"\nargs = [\"--experimental-acp\"]\n[registry]\nid = \"gemini\"\nversion = \"1\"\n",
    )
    .unwrap();
    std::fs::write(root.join("mine.toml"), "command = \"mine\"\n").unwrap();
    std::fs::write(root.join("omp.toml"), "command = \"omp\"\ndriver = \"codex\"\n").unwrap();
    let before = load(Some(root), None);
    for id in ["gemini", "mine", "omp", "codex", "claude-acp"] {
        let spec = before.iter().find(|spec| spec.id == id).unwrap();
        assert!(describe(spec).additional_args.is_none());
        assert!(set_builtin_additional_args(root, None, id, vec!["--extra".into()]).is_err());
    }
    assert_eq!(load(Some(root), None), before);
}

#[test]
fn registry_copilot_allows_only_the_github_account_override() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("copilot.toml");
    CustomAgent {
        name: Some("GitHub Copilot".into()),
        base: None,
        driver: Driver::Acp,
        command: "/tools/copilot".into(),
        args: vec!["--acp".into()],
        additional_args: Vec::new(),
        env: BTreeMap::from([("REGISTRY_SETTING".into(), "kept".into())]),
        registry: Some(RegistryRef { id: "copilot".into(), version: "1.0.0".into() }),
    }
    .write(&file)
    .unwrap();

    set_builtin_env(
        dir.path(),
        None,
        "copilot",
        BTreeMap::from([
            ("REGISTRY_SETTING".into(), "kept".into()),
            (COPILOT_GITHUB_ACCOUNT_ENV.into(), "alice-work".into()),
        ]),
    )
    .unwrap();
    let spec = load(Some(dir.path()), None).into_iter().find(|spec| spec.id == "copilot").unwrap();
    assert_eq!(copilot_github_account(&spec.env).as_deref(), Some("alice-work"));

    set_builtin_env(dir.path(), None, "copilot", BTreeMap::from([("REGISTRY_SETTING".into(), "changed".into())]))
        .unwrap_err();
}

#[test]
fn launch_metadata_never_passes_the_github_account_control_to_copilot() {
    let mut spec = builtin_spec("copilot").unwrap();
    spec.env.push((COPILOT_GITHUB_ACCOUNT_ENV.into(), "alice-work".into()));
    let resolved = spec.resolve_for_launch(Path::new("."));
    assert!(resolved.env.iter().all(|(name, _)| name != COPILOT_GITHUB_ACCOUNT_ENV));
}

#[test]
fn a_leading_tilde_in_the_environment_is_the_home_folder() {
    let home = crate::manager::home_dir().unwrap();
    let mut spec = builtin_spec("claude").unwrap();
    for (name, value) in [("A", "~/.claude-work"), ("B", "~"), ("C", "a~/b"), ("D", "~user/x"), ("E", "/abs")] {
        spec.env.push((name.into(), value.into()));
    }
    let resolved = spec.resolve_for_launch(Path::new("."));
    let value = |name: &str| resolved.env.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone()).unwrap();
    assert_eq!(value("A"), home.join(".claude-work").to_string_lossy());
    assert_eq!(value("B"), home.to_string_lossy());
    assert_eq!((value("C"), value("D"), value("E")), ("a~/b".into(), "~user/x".into(), "/abs".into()));
}

#[test]
fn acp_adapters_of_native_agents_are_unlisted_until_customized() {
    let dir = tempfile::tempdir().unwrap();
    let unlisted = |dir: &Path| load(Some(dir), None).into_iter().filter(is_unlisted).map(|s| s.id).collect::<Vec<_>>();
    assert_eq!(unlisted(dir.path()), ["claude-acp", "codex-acp"]);
    set_builtin_env(dir.path(), None, "codex-acp", BTreeMap::from([("A".to_owned(), "1".to_owned())])).unwrap();
    assert_eq!(unlisted(dir.path()), ["claude-acp"]);
}

#[test]
fn set_builtin_command_overrides_and_clears_a_builtin() {
    let dir = tempfile::tempdir().unwrap();
    set_builtin_command(dir.path(), None, "not-a-builtin", Some("/x")).unwrap_err();
    set_builtin_command(dir.path(), None, "claude", Some("/opt/claude")).unwrap();
    let claude = load(Some(dir.path()), None).into_iter().find(|s| s.id == "claude").unwrap();
    assert_eq!((claude.command.as_str(), claude.driver), ("/opt/claude", Driver::Claude));
    assert!(claude.args.is_empty());
    // A registry install is neither overwritten nor removed by a command override.
    let path = dir.path().join("codex.toml");
    CustomAgent {
        name: None,
        base: None,
        driver: Driver::Acp,
        command: "amp".into(),
        args: vec![],
        additional_args: Vec::new(),
        env: BTreeMap::new(),
        registry: Some(RegistryRef { id: "amp-acp".into(), version: "1.0.0".into() }),
    }
    .write(&path)
    .unwrap();
    set_builtin_command(dir.path(), None, "codex", Some("/x")).unwrap_err();
    set_builtin_command(dir.path(), None, "codex", None).unwrap_err();
    assert!(path.exists());
    // Clearing (twice) returns the built-in to auto-detection.
    set_builtin_command(dir.path(), None, "claude", None).unwrap();
    set_builtin_command(dir.path(), None, "claude", None).unwrap();
    assert!(!dir.path().join("claude.toml").exists());
    assert_eq!(load(Some(dir.path()), None).iter().find(|s| s.id == "claude").unwrap().command, "claude");
}

#[test]
fn set_builtin_command_preserves_other_customizations_on_save_and_reset() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("claude.toml");
    for field in ["name", "driver", "args", "env", "unnamed"] {
        let mut agent = CustomAgent {
            name: Some("Claude Code".into()),
            base: None,
            driver: Driver::Claude,
            command: "/old/claude".into(),
            args: vec![],
            additional_args: Vec::new(),
            env: BTreeMap::new(),
            registry: None,
        };
        match field {
            "name" => agent.name = Some("My Claude".into()),
            "driver" => agent.driver = Driver::Acp,
            "args" => agent.args.push("--verbose".into()),
            "env" => {
                agent.env.insert("K".into(), "v".into());
            }
            "unnamed" => agent.name = None,
            _ => unreachable!(),
        }
        agent.write(&path).unwrap();

        set_builtin_command(dir.path(), None, "claude", Some("/new/claude")).unwrap();
        agent.command = "/new/claude".into();
        assert_eq!(CustomAgent::read(&path).unwrap(), agent, "{field}");

        set_builtin_command(dir.path(), None, "claude", None).unwrap();
        agent.command = "claude".into();
        assert_eq!(CustomAgent::read(&path).unwrap(), agent, "{field}");
    }
}

#[test]
fn resetting_a_command_only_override_removes_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("codex.toml");
    std::fs::write(
        &path,
        "name = \"Codex\"\ndriver = \"codex\"\ncommand = \"/custom/codex\"\nargs = [\"app-server\"]\n",
    )
    .unwrap();

    set_builtin_command(dir.path(), None, "codex", None).unwrap();

    assert!(!path.exists());
    assert_eq!(
        load(Some(dir.path()), None).into_iter().find(|s| s.id == "codex").unwrap(),
        builtin_spec("codex").unwrap()
    );
}

#[test]
fn agent_files_round_trip_with_their_registry_table() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agents").join("amp-acp.toml");
    let agent = CustomAgent {
        name: Some("Amp".into()),
        base: None,
        driver: Driver::Acp,
        command: "/data/agents/tools/amp-acp/0.10.0/amp-acp".into(),
        args: vec!["acp".into()],
        additional_args: Vec::new(),
        env: BTreeMap::from([("K".to_owned(), "v".to_owned())]),
        registry: Some(RegistryRef { id: "amp-acp".into(), version: "0.10.0".into() }),
    };
    agent.write(&path).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("[registry]") && !text.contains("driver"), "{text}");
    assert_eq!(CustomAgent::read(&path).unwrap(), agent);
    let spec = load(Some(path.parent().unwrap()), None).into_iter().find(|s| s.id == "amp-acp").unwrap();
    assert_eq!(spec.source, AgentSource::Registry { version: "0.10.0".into(), update: None });
    assert!(toml::from_str::<CustomAgent>("command = \"x\"\n[registry]\nid = \"x\"\n").is_err());
}

fn custom_input(id: &str) -> CustomAgentInput {
    CustomAgentInput {
        id: id.into(),
        name: "Mine".into(),
        base: None,
        command: "/opt/mine".into(),
        args: vec!["acp".into()],
        env: BTreeMap::from([("K".to_owned(), "v".to_owned())]),
    }
}

#[test]
fn custom_agents_save_list_and_remove() {
    let dir = tempfile::tempdir().unwrap();
    save_custom(dir.path(), None, &custom_input("mine")).unwrap();
    let mine = load(Some(dir.path()), None).into_iter().find(|s| s.id == "mine").unwrap();
    assert_eq!((mine.name.as_str(), mine.command.as_str()), ("Mine", "/opt/mine"));
    assert_eq!(mine.env, vec![("K".to_owned(), "v".to_owned())]);
    assert_eq!(mine.source, AgentSource::Custom);
    remove_custom(dir.path(), None, "mine").unwrap();
    assert!(!load(Some(dir.path()), None).iter().any(|s| s.id == "mine"));
    remove_custom(dir.path(), None, "mine").unwrap_err();
}

#[test]
fn custom_agents_refuse_builtin_registry_and_bad_ids() {
    let dir = tempfile::tempdir().unwrap();
    save_custom(dir.path(), None, &custom_input("claude")).unwrap_err();
    save_custom(dir.path(), None, &custom_input("../evil")).unwrap_err();
    save_custom(dir.path(), None, &custom_input("")).unwrap_err();
    let mut empty_command = custom_input("mine");
    empty_command.command = "  ".into();
    save_custom(dir.path(), None, &empty_command).unwrap_err();
    save_custom(dir.path(), None, &custom_input("mine")).unwrap();
    save_custom(dir.path(), None, &custom_input("mine")).unwrap_err();
    remove_custom(dir.path(), None, "claude").unwrap_err();
    // An id that isn't a plain file stem never reaches outside the agents directory.
    let outside = dir.path().join("outside.toml");
    std::fs::write(&outside, "command = \"/bin/sh\"\n").unwrap();
    let agents = dir.path().join("agents");
    std::fs::create_dir(&agents).unwrap();
    remove_custom(&agents, None, "../outside").unwrap_err();
    assert!(outside.exists());
    std::fs::write(
        dir.path().join("amp-acp.toml"),
        "command = \"/registry/amp\"\n[registry]\nid = \"amp-acp\"\nversion = \"1.0\"\n",
    )
    .unwrap();
    save_custom(dir.path(), None, &custom_input("amp-acp")).unwrap_err();
    remove_custom(dir.path(), None, "amp-acp").unwrap_err();
}

#[derive(Default)]
struct MemorySecrets(parking_lot::Mutex<BTreeMap<String, String>>);

impl EnvSecrets for MemorySecrets {
    fn get(&self, key: &str) -> Option<String> {
        self.0.lock().get(key).cloned()
    }
    fn set(&self, key: &str, value: &str) -> IdeResult<()> {
        self.0.lock().insert(key.to_owned(), value.to_owned());
        Ok(())
    }
    fn delete(&self, key: &str) {
        self.0.lock().remove(key);
    }
    fn keys(&self, prefix: &str) -> Vec<String> {
        self.0.lock().keys().filter(|k| k.starts_with(prefix)).cloned().collect()
    }
}

#[test]
fn model_services_survive_reload_without_changing_legacy_launch_settings() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = MemorySecrets::default();
    let s = Some(&secrets as &dyn EnvSecrets);
    set_builtin_env(dir.path(), s, "claude", BTreeMap::from([("ANTHROPIC_MODEL".into(), "old".into())])).unwrap();
    let copy = CustomAgentInput {
        base: Some("claude".into()),
        command: String::new(),
        args: Vec::new(),
        ..custom_input("work")
    };
    save_custom(dir.path(), s, &copy).unwrap();
    let load_specs = || {
        let mut specs = load(Some(dir.path()), s);
        crate::providers::model_services::attach(&secrets, &mut specs);
        specs
    };
    let original = load_specs();
    assert!(original.iter().all(|spec| spec.service.is_none()));
    secrets.set("model-services/v1", &serde_json::json!({
            "revision":"old","services":[{"id":"service","name":"My service","protocol":"anthropic",
            "baseUrl":"https://example.org","model":"new","agents":["claude","work"],"apiKey":"test-only","hasKey":true}]
        }).to_string()).unwrap();
    let specs = load_specs();
    for spec in specs.iter().filter(|spec| spec.base_id() == "claude") {
        assert_eq!(spec.env, original.iter().find(|other| other.id == spec.id).unwrap().env);
        let launch = spec.clone().with_model_service().unwrap();
        assert!(launch.env.contains(&("ANTHROPIC_MODEL".into(), "new".into())));
        assert!(launch.env.contains(&("ANTHROPIC_API_KEY".into(), "test-only".into())));
    }
    remove_custom(dir.path(), s, "work").unwrap();
    save_custom(dir.path(), s, &copy).unwrap();
    assert!(load_specs().iter().find(|spec| spec.id == "work").unwrap().service.is_none());
}

#[test]
fn environment_values_go_to_the_secrets_and_the_files_keep_the_names() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = MemorySecrets::default();
    let s = Some(&secrets as &dyn EnvSecrets);
    let env = BTreeMap::from([("API_KEY".to_owned(), "v-91f".to_owned()), ("A/B".to_owned(), String::new())]);
    set_builtin_env(dir.path(), s, "claude", env.clone()).unwrap();
    save_custom(dir.path(), s, &CustomAgentInput { env: env.clone(), ..custom_input("mine") }).unwrap();
    for id in ["claude", "mine"] {
        let text = std::fs::read_to_string(dir.path().join(format!("{id}.toml"))).unwrap();
        assert!(text.contains("API_KEY") && !text.contains("v-91f"), "{text}");
        let spec = load(Some(dir.path()), s).into_iter().find(|p| p.id == id).unwrap();
        assert_eq!(describe(&spec).env, env);
    }
    assert_eq!(secrets.keys("agent/"), ["agent/claude/env/API_KEY", "agent/mine/env/API_KEY"]);

    set_builtin_command(dir.path(), s, "claude", Some("/opt/claude")).unwrap();
    assert_eq!(secrets.get("agent/claude/env/API_KEY").as_deref(), Some("v-91f"));
    set_builtin_env(dir.path(), s, "claude", BTreeMap::from([("OTHER".to_owned(), "x".to_owned())])).unwrap();
    assert_eq!(secrets.keys("agent/claude/"), ["agent/claude/env/OTHER"]);
    set_builtin_command(dir.path(), s, "claude", None).unwrap();
    set_builtin_env(dir.path(), s, "claude", BTreeMap::new()).unwrap();
    remove_custom(dir.path(), s, "mine").unwrap();
    assert_eq!(secrets.keys("agent/"), Vec::<String>::new());
}

#[test]
fn values_written_in_agent_files_move_to_the_secrets_unless_installed_from_the_registry() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = MemorySecrets::default();
    let s = Some(&secrets as &dyn EnvSecrets);
    std::fs::write(dir.path().join("mine.toml"), "command = \"/opt/mine\"\n[env]\nK = \"v-91f\"\nS = \"\"\n").unwrap();
    secrets.set("agent/mine/env/S", "saved").unwrap();
    let registry = "command = \"/registry/amp\"\n[env]\nR = \"1\"\n[registry]\nid = \"amp-acp\"\nversion = \"1.0\"\n";
    std::fs::write(dir.path().join("amp-acp.toml"), registry).unwrap();
    let specs = load(Some(dir.path()), s);
    assert_eq!(
        specs.iter().find(|p| p.id == "mine").unwrap().env,
        [("K".to_owned(), "v-91f".to_owned()), ("S".to_owned(), "saved".to_owned())]
    );
    assert!(!std::fs::read_to_string(dir.path().join("mine.toml")).unwrap().contains("v-91f"));
    assert_eq!(secrets.keys("agent/"), ["agent/mine/env/K", "agent/mine/env/S"]);
    assert_eq!(std::fs::read_to_string(dir.path().join("amp-acp.toml")).unwrap(), registry);
}

#[test]
fn acp_json_imports_servers_and_skips_collisions() {
    let dir = tempfile::tempdir().unwrap();
    save_custom(dir.path(), None, &custom_input("taken")).unwrap();
    let outcomes = import_acp(
        dir.path(),
        None,
        r#"{"agent_servers": {
                "My Agent!": {"command": "/opt/agent", "args": ["--acp"], "env": {"K": "v"}},
                "taken": {"command": "/opt/taken"},
                "claude": {"command": "/opt/claude"},
                "!!!": {"command": "/opt/noname"},
                "silent": {"args": []}
            }}"#,
    )
    .unwrap();
    let saved: Vec<&str> = outcomes.iter().filter(|o| o.saved).map(|o| o.id.as_str()).collect();
    assert_eq!(saved, ["my-agent"]);
    assert!(outcomes.iter().filter(|o| !o.saved).all(|o| !o.reason.is_empty()));
    let mine = load(Some(dir.path()), None).into_iter().find(|s| s.id == "my-agent").unwrap();
    assert_eq!((mine.name.as_str(), mine.command.as_str()), ("My Agent!", "/opt/agent"));
    assert_eq!(mine.source, AgentSource::Custom);
    import_acp(dir.path(), None, "not json").unwrap_err();
    assert!(import_acp(dir.path(), None, "{}").unwrap().is_empty());
}

#[test]
fn sanitizes_classic_pats_and_ambient_tokens_while_preserving_explicit_agent_env() {
    let lookup = |k: &str| match k {
        "GITHUB_TOKEN" => Some("ghp_classic_pat_123".into()),
        "GH_TOKEN" => Some("gho_oauth_token_456".into()),
        _ => None,
    };
    assert_eq!(sanitize_copilot_env_with(&[], false, lookup), vec![("GITHUB_TOKEN".into(), String::new())]);
    assert_eq!(
        sanitize_copilot_env_with(&[], true, lookup),
        vec![("GH_TOKEN".into(), String::new()), ("GITHUB_TOKEN".into(), String::new())]
    );
    let explicit = vec![("GH_TOKEN".into(), "github_pat_custom".into())];
    assert_eq!(
        sanitize_copilot_env_with(&explicit, true, lookup),
        vec![("GITHUB_TOKEN".into(), String::new()), ("GH_TOKEN".into(), "github_pat_custom".into())]
    );
}

#[test]
fn parses_gh_auth_status_json_and_text_without_ambient_token_entries() {
    let raw = r#"{
            "hosts": {
                "github.com": [
                    {"state": "failed", "active": true, "login": "bad", "tokenSource": "GITHUB_TOKEN"},
                    {"state": "success", "active": true, "login": "alice", "tokenSource": "keyring"},
                    {"state": "success", "active": false, "login": "alice-work", "tokenSource": "keyring"},
                    {"state": "success", "active": false, "login": "env_user", "tokenSource": "GH_TOKEN"}
                ],
                "ghe.example.com": [
                    {"state": "success", "active": true, "login": "corp", "tokenSource": "keyring"}
                ]
            }
        }"#;
    assert_eq!(
        parse_gh_auth_status_json(raw),
        Some(vec![
            GhAuthAccount { login: "alice".into(), active: true },
            GhAuthAccount { login: "alice-work".into(), active: false },
        ])
    );

    let text = "\
github.com
  ✓ Logged in to github.com account env_user (GH_TOKEN)
  - Active account: true
  ✓ Logged in to github.com account alice (keyring)
  - Active account: false
  ✓ Logged in to github.com account alice-work (keyring)
  - Active account: true
";
    assert_eq!(
        parse_gh_auth_status_text(text),
        vec![
            GhAuthAccount { login: "alice".into(), active: false },
            GhAuthAccount { login: "alice-work".into(), active: true },
        ]
    );
}

#[test]
fn login_launch_resolves_paths_with_spaces_and_clears_ambient_copilot_tokens() {
    let dir = tempfile::tempdir().unwrap();
    let app_support = dir.path().join("Application Support/copilot");
    std::fs::create_dir_all(&app_support).unwrap();
    let bin = app_support.join(if cfg!(windows) { "copilot.cmd" } else { "copilot" });
    std::fs::write(&bin, "#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        ide_core::script::make_executable(&bin);
    }
    let mut spec = builtin_spec("copilot").unwrap();
    spec.command = bin.to_string_lossy().into_owned();
    spec.source = AgentSource::Registry { version: "1.0.115".into(), update: None };
    let launch = spec.login_launch(dir.path(), None).unwrap();
    assert_eq!(launch.program, bin);
    assert_eq!(launch.args, ["login"]);
    assert_eq!(launch.env.get("GITHUB_TOKEN").map(String::as_str), Some(""));
    assert_eq!(launch.env.get("GH_TOKEN").map(String::as_str), Some(""));
    assert_eq!(launch.env.get("COPILOT_GITHUB_TOKEN").map(String::as_str), Some(""));

    let enterprise = spec.login_launch_with_host(dir.path(), None, Some(" Example.GHE.COM/ ")).unwrap();
    assert_eq!(enterprise.args, ["login", "--host", "https://example.ghe.com"]);
    assert_eq!(enterprise.env.get("GITHUB_TOKEN").map(String::as_str), Some(""));
    assert!(spec.login_launch_with_host(dir.path(), None, Some("https://github.com")).is_err());
    assert!(spec.login_launch_with_host(dir.path(), None, Some("http://example.ghe.com")).is_err());
}

#[cfg(unix)]
#[test]
fn executables_offer_the_managed_install_and_each_one_on_path() {
    let dir = tempfile::tempdir().unwrap();
    let write = |path: &Path, version: &str| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("#!/bin/sh\necho {version}\n")).unwrap();
        ide_core::script::make_executable(path);
    };
    let managed = dir.path().join("managed/bin/claude");
    let (old, new) = (dir.path().join("old/claude"), dir.path().join("new/claude"));
    write(&managed, "3.0.1");
    write(&old, "1.0.0");
    write(&new, "2.0.0");
    let path = std::env::join_paths([old.parent().unwrap(), new.parent().unwrap()]).unwrap();
    let mut spec = builtin_spec("claude").unwrap();
    spec.managed_cli = Some(managed.to_string_lossy().into_owned());
    spec.env = vec![
        ("PATH".into(), path.to_string_lossy().into_owned()),
        ("CLAUDE_CONFIG_DIR".into(), "/home/me/.claude 4".into()),
    ];
    let found = spec.executables(Some(managed.clone()), dir.path(), None);
    let ours: Vec<_> = found
        .installs
        .iter()
        .filter(|i| i.path.starts_with(&*dir.path().to_string_lossy()))
        .map(|i| (i.path.as_str(), i.version.as_deref(), i.managed, i.auto))
        .collect();
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let (managed_s, old_s, new_s) = (s(&managed), s(&old), s(&new));
    assert_eq!(
        ours,
        [
            (managed_s.as_str(), Some("3.0.1"), true, true),
            (old_s.as_str(), Some("1.0.0"), false, false),
            (new_s.as_str(), Some("2.0.0"), false, false),
        ]
    );
    assert_eq!(found.login_program.as_deref(), Some(managed_s.as_str()));
    let serialized = serde_json::to_string(&found).unwrap();
    assert!(!serialized.contains("CLAUDE_CONFIG_DIR"));
    assert!(!serialized.contains("/home/me/.claude 4"));
}

fn write_agent(dir: &Path, id: &str, text: &str) {
    std::fs::write(dir.join(format!("{id}.toml")), text).unwrap();
}

fn spec_of(dir: &Path, id: &str) -> Option<ProviderSpec> {
    load(Some(dir), None).into_iter().find(|s| s.id == id)
}

#[test]
fn instances_inherit_the_base_launch_whatever_the_file_order() {
    let dir = tempfile::tempdir().unwrap();
    let instance = "base = \"claude\"\nname = \"Claude Work\"\n[env]\nCLAUDE_CONFIG_DIR = \"/home/me/.claude-work\"\n";
    // `a-claude` sorts before the base's own file, `z-claude` after it.
    write_agent(dir.path(), "a-claude", instance);
    write_agent(dir.path(), "z-claude", instance);
    write_agent(
        dir.path(),
        "claude",
        "name = \"Claude Code\"\ndriver = \"claude\"\ncommand = \"/opt/claude\"\n[env]\nB = \"1\"\n",
    );
    let builtin = builtin_spec("claude").unwrap();
    for id in ["a-claude", "z-claude"] {
        let spec = spec_of(dir.path(), id).unwrap();
        assert_eq!((spec.driver, spec.command.as_str()), (Driver::Claude, "/opt/claude"), "{id}");
        assert_eq!(spec.args, builtin.args);
        assert_eq!(spec.env, [("CLAUDE_CONFIG_DIR".to_owned(), "/home/me/.claude-work".to_owned())]);
        assert_eq!(spec.login_hint, builtin.login_hint);
        assert_eq!(
            (&spec.source, spec.base.as_deref(), spec.base_id()),
            (&AgentSource::Custom, Some("claude"), "claude")
        );
        assert_eq!(spec.name, "Claude Work");
    }
    std::fs::remove_file(dir.path().join("claude.toml")).unwrap();
    assert_eq!(spec_of(dir.path(), "a-claude").unwrap().command, "claude");
}

#[test]
fn instances_follow_their_base_in_the_list() {
    let dir = tempfile::tempdir().unwrap();
    write_agent(dir.path(), "z-claude", "base = \"claude\"\n");
    write_agent(dir.path(), "a-claude", "base = \"claude\"\n");
    write_agent(dir.path(), "codex-2", "base = \"codex\"\n");
    write_agent(dir.path(), "mine", "command = \"/opt/mine\"\n");
    let ids: Vec<String> = load(Some(dir.path()), None).into_iter().map(|s| s.id).collect();
    let at = |id: &str| ids.iter().position(|i| i == id).unwrap();
    assert_eq!((at("a-claude"), at("z-claude")), (at("claude") + 1, at("claude") + 2));
    assert_eq!(at("codex-2"), at("codex") + 1);
    assert_eq!(at("mine"), ids.len() - 1);
}

#[test]
fn an_instance_with_its_own_command_keeps_it() {
    let dir = tempfile::tempdir().unwrap();
    write_agent(
        dir.path(),
        "codex-2",
        "base = \"codex\"\ndriver = \"codex\"\ncommand = \"/opt/codex2\"\nargs = [\"app-server\", \"-v\"]\n",
    );
    write_agent(dir.path(), "codex", "driver = \"codex\"\ncommand = \"/opt/codex\"\nargs = [\"app-server\"]\n");
    let spec = spec_of(dir.path(), "codex-2").unwrap();
    assert_eq!((spec.driver, spec.command.as_str()), (Driver::Codex, "/opt/codex2"));
    assert_eq!(spec.args, ["app-server", "-v"]);
    assert_eq!(spec.base.as_deref(), Some("codex"));
    assert_eq!(spec.login_hint, builtin_spec("codex").unwrap().login_hint);
}

#[test]
fn invalid_instances_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    write_agent(dir.path(), "unknown-base", "base = \"nope\"\n");
    write_agent(dir.path(), "first", "base = \"claude\"\n");
    write_agent(dir.path(), "chained", "base = \"first\"\n");
    write_agent(dir.path(), "codex", "base = \"claude\"\n");
    write_agent(dir.path(), "no-command", "name = \"Nothing\"\n");
    let specs = load(Some(dir.path()), None);
    let ids: Vec<&str> = specs.iter().filter(|s| s.source != AgentSource::Builtin).map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["first"]);
    assert_eq!(specs.iter().find(|s| s.id == "codex").unwrap(), &builtin_spec("codex").unwrap());
}

#[test]
fn save_custom_writes_instances() {
    let dir = tempfile::tempdir().unwrap();
    let instance = |id: &str, base: &str| CustomAgentInput {
        base: Some(base.into()),
        command: String::new(),
        args: Vec::new(),
        ..custom_input(id)
    };
    save_custom(dir.path(), None, &instance("work", "claude")).unwrap();
    let text = std::fs::read_to_string(dir.path().join("work.toml")).unwrap();
    assert!(text.contains("base = \"claude\"") && !text.contains("command") && !text.contains("driver"), "{text}");
    let spec = spec_of(dir.path(), "work").unwrap();
    assert_eq!((spec.driver, spec.command.as_str(), spec.base.as_deref()), (Driver::Claude, "claude", Some("claude")));

    save_custom(dir.path(), None, &CustomAgentInput { command: "/opt/codex".into(), ..instance("own", "codex") })
        .unwrap();
    let own = spec_of(dir.path(), "own").unwrap();
    assert_eq!((own.driver, own.command.as_str()), (Driver::Codex, "/opt/codex"));

    save_custom(dir.path(), None, &instance("work", "claude")).unwrap_err();
    save_custom(dir.path(), None, &instance("other", "nope")).unwrap_err();
    save_custom(dir.path(), None, &instance("other", "work")).unwrap_err();
    save_custom(dir.path(), None, &instance("codex", "claude")).unwrap_err();
    save_custom(dir.path(), None, &CustomAgentInput { args: vec!["x".into()], ..instance("other", "claude") })
        .unwrap_err();
    assert!(!dir.path().join("other.toml").exists());
}

#[test]
fn instances_describe_their_base() {
    let dir = tempfile::tempdir().unwrap();
    write_agent(dir.path(), "work", "base = \"claude\"\n");
    save_custom(dir.path(), None, &custom_input("mine")).unwrap();
    let info = |id: &str| describe(&spec_of(dir.path(), id).unwrap());
    let work = info("work");
    assert_eq!(work.base.as_deref(), Some("claude"));
    assert!(!work.can_duplicate && !work.can_check_cli_update && !work.command_editable);
    assert_eq!(work.command_read_only_reason, Some(AgentCommandReadOnlyReason::CustomAgent));
    assert_eq!(work.login_hint.as_deref(), Some("Run `claude auth login` in a terminal."));
    let claude = info("claude");
    assert!(claude.can_duplicate && claude.base.is_none());
    let mine = info("mine");
    assert!(!mine.can_duplicate && mine.base.is_none());
}

#[cfg(unix)]
#[test]
fn instances_sign_in_with_their_own_environment() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("claude");
    std::fs::write(&bin, "#!/bin/sh\n").unwrap();
    ide_core::script::make_executable(&bin);
    write_agent(dir.path(), "claude", &format!("driver = \"claude\"\ncommand = {:?}\n", bin.to_string_lossy()));
    write_agent(dir.path(), "work", "base = \"claude\"\n[env]\nCLAUDE_CONFIG_DIR = \"/home/me/.claude-work\"\n");
    let spec = spec_of(dir.path(), "work").unwrap();
    assert!(spec.can_sign_in(dir.path(), None));
    let launch = spec.login_launch(dir.path(), None).unwrap();
    assert_eq!(launch.program, bin);
    assert_eq!(launch.args, ["auth", "login"]);
    assert_eq!(launch.env.get("CLAUDE_CONFIG_DIR").map(String::as_str), Some("/home/me/.claude-work"));
}

#[test]
fn qoder_status_requires_an_explicit_sign_in_flag() {
    assert_eq!(parse_qoder_signed_in(br#"{"logged_in":true,"username":"example"}"#), Some(true));
    assert_eq!(parse_qoder_signed_in(br#"{"logged_in":false}"#), Some(false));
    for unknown in ["", "not logged in", "{}", r#"{"logged_in":"false"}"#] {
        assert_eq!(parse_qoder_signed_in(unknown.as_bytes()), None);
    }
}

#[test]
fn qoder_status_uses_the_configured_sign_in_program_and_environment() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join(if cfg!(windows) { "local cli.cmd" } else { "local cli" });
    #[cfg(windows)]
        std::fs::write(
            &bin,
            "@echo off\r\nif not \"%~1 %~2 %~3\"==\"status -o json\" exit /b 2\r\necho {\"logged_in\":%TEST_SIGNED_IN%}\r\n",
        )
        .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(
            &bin,
            "#!/bin/sh\n[ \"$*\" = 'status -o json' ] || exit 2\nprintf '{\"logged_in\":%s}' \"$TEST_SIGNED_IN\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut spec = builtin_spec("qodercn").unwrap();
    spec.command = bin.to_string_lossy().into_owned();
    spec.env = vec![("TEST_SIGNED_IN".into(), "true".into()), ("PATH".into(), dir.path().display().to_string())];
    let found = spec.executables(None, dir.path(), None);
    assert_eq!(found.login_program.as_deref(), bin.to_str());
    assert_eq!(found.signed_in, Some(true));
}

#[test]
fn claude_auth_status_needs_only_the_signed_in_flag() {
    let parse = |text: &str| parse_claude_auth_status(text.as_bytes()).map(|s| (s.signed_in, s.email, s.organization));
    assert_eq!(
        parse(r#"{"loggedIn": true, "email": "alice@example.com", "orgName": "Example"}"#),
        Some((true, Some("alice@example.com".into()), Some("Example".into())))
    );
    assert_eq!(parse(r#"{"loggedIn": true, "authMethod": "api_key", "email": null}"#), Some((true, None, None)));
    assert_eq!(parse(r#"{"loggedIn": true, "email": " ", "orgName": 1}"#), Some((true, None, None)));
    assert_eq!(parse(r#"{"loggedIn": false}"#), Some((false, None, None)));
    for unknown in ["", "Not logged in", "[]", r#"{"email": "alice@example.com"}"#, r#"{"loggedIn": "yes"}"#] {
        assert!(parse(unknown).is_none(), "{unknown}");
    }
}

#[cfg(unix)]
#[test]
fn claude_auth_status_asks_the_agents_own_executable_and_environment() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("claude");
    std::fs::write(
        &bin,
        "#!/bin/sh\n[ \"$*\" = \"auth status\" ] || exit 2\n\
             printf '{\"loggedIn\": true, \"email\": \"%s\"}' \"$CLAUDE_CONFIG_DIR\"\nexit \"${STATUS_EXIT:-0}\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let command = format!("command = {:?}\n", bin.to_string_lossy());
    write_agent(dir.path(), "claude", &format!("driver = \"claude\"\n{command}"));
    write_agent(dir.path(), "work", "base = \"claude\"\n[env]\nCLAUDE_CONFIG_DIR = \"/work\"\n");
    write_agent(
        dir.path(),
        "failing",
        "base = \"claude\"\n[env]\nCLAUDE_CONFIG_DIR = \"/work\"\nSTATUS_EXIT = \"1\"\n",
    );
    write_agent(dir.path(), "qwen", &format!("driver = \"acp\"\n{command}"));
    let status = |id: &str| spec_of(dir.path(), id).unwrap().claude_auth_status(dir.path());
    let work = status("work").expect("status");
    assert!(work.signed_in);
    assert_eq!(work.email.as_deref(), Some("/work"));
    assert!(status("failing").is_none(), "a non-zero exit is unknown");
    assert!(status("qwen").is_none(), "only Claude Code is asked");
}

#[cfg(unix)]
#[test]
fn describe_with_login_uses_terminal_auth_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("mine");
    std::fs::write(&bin, "#!/bin/sh\n").unwrap();
    ide_core::script::make_executable(&bin);
    let mut input = custom_input("mine");
    input.command = bin.to_string_lossy().into_owned();
    input.args = Vec::new();
    save_custom(dir.path(), None, &input).unwrap();
    let spec = spec_of(dir.path(), "mine").unwrap();
    assert!(!describe(&spec).can_sign_in);
    assert!(describe_with_login(&spec, dir.path(), Some(&["login".to_owned()])).can_sign_in);
}

#[test]
fn instance_environment_is_set_and_forgotten_through_the_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = MemorySecrets::default();
    let s = Some(&secrets as &dyn EnvSecrets);
    let instance = CustomAgentInput {
        base: Some("copilot".into()),
        command: String::new(),
        args: Vec::new(),
        env: BTreeMap::new(),
        ..custom_input("copilot-work")
    };
    save_custom(dir.path(), s, &instance).unwrap();
    let env = BTreeMap::from([
        (COPILOT_GITHUB_ACCOUNT_ENV.to_owned(), "octo-work".to_owned()),
        ("COPILOT_HOME".to_owned(), "/home/me/.copilot-work".to_owned()),
    ]);
    set_builtin_env(dir.path(), s, "copilot-work", env.clone()).unwrap();
    let text = std::fs::read_to_string(dir.path().join("copilot-work.toml")).unwrap();
    assert!(text.contains("base = \"copilot\"") && !text.contains("octo-work"), "{text}");
    let spec = load(Some(dir.path()), s).into_iter().find(|p| p.id == "copilot-work").unwrap();
    assert_eq!(describe(&spec).env, env);
    assert_eq!(copilot_github_account(&spec.env).as_deref(), Some("octo-work"));
    assert!(load(Some(dir.path()), s).iter().find(|p| p.id == "copilot").unwrap().env.is_empty());

    save_custom(dir.path(), s, &custom_input("mine")).unwrap();
    set_builtin_env(dir.path(), s, "mine", env.clone()).unwrap_err();
    write_agent(dir.path(), "bad-base", "base = \"nope\"\n");
    set_builtin_env(dir.path(), s, "bad-base", env).unwrap_err();
    assert!(secrets.keys("agent/bad-base/").is_empty());
    remove_custom(dir.path(), s, "copilot-work").unwrap();
    assert!(!dir.path().join("copilot-work.toml").exists());
    assert!(secrets.keys("agent/copilot-work/").is_empty());
}
