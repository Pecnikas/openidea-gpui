use super::{FakeLauncher, Log, Script, config, fake_adapter, harness, recording_owner};
use crate::adapter;
use crate::adapter::{AdapterLauncher, AdapterSpec, LaunchFuture};
use crate::launch::{
    add_flutter_device, bundler_gemfile, bundles_debug, codelldb_language, is_flutter_project, launch_arguments,
    rdbg_command_line,
};
use crate::manager::DebugManager;
use crate::manager::inspect::GODOT_FRAME_TIMEOUT;
#[cfg(unix)]
use crate::model::Breakpoint;
use crate::model::LaunchConfig;
use crate::protocol::{frame_from, variable_from};
use ide_core::IdeEvent;
use ide_core::event::DebugEvent;
use ide_language::LanguageRegistry;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
#[cfg(unix)]
use std::time::Duration;

#[cfg(target_os = "linux")]
#[test]
fn swiftpm_lldb_keeps_aslr_enabled_unless_requested() {
    let mut c = LaunchConfig { adapter: "lldb-dap".into(), ..config() };
    let mut extra = json!({"swiftpm": {"product": "Hello"}});
    c.extra_json = Some(extra.to_string());
    let args = launch_arguments(&c).unwrap();
    assert_eq!(args["disableASLR"], false);
    let setting = "settings set target.disable-aslr false";
    assert_eq!(args["initCommands"], json!([setting]));

    extra["initCommands"] = json!(["version"]);
    c.extra_json = Some(extra.to_string());
    assert_eq!(launch_arguments(&c).unwrap()["initCommands"], json!([setting, "version"]));
    extra["disableASLR"] = true.into();
    c.extra_json = Some(extra.to_string());
    let args = launch_arguments(&c).unwrap();
    assert_eq!(args["disableASLR"], true);
    assert_eq!(args["initCommands"], json!(["version"]));
}

#[cfg(target_os = "linux")]
#[test]
fn native_lldb_launch_keeps_aslr_without_changing_attach_or_other_adapters() {
    let mut c = LaunchConfig { adapter: "lldb-dap".into(), extra_json: None, ..config() };
    let setting = "settings set target.disable-aslr false";
    let args = launch_arguments(&c).unwrap();
    assert_eq!(args["disableASLR"], false);
    assert_eq!(args["initCommands"], json!([setting]));

    c.extra_json = Some(json!({"disableASLR": false, "initCommands": ["version"]}).to_string());
    let args = launch_arguments(&c).unwrap();
    assert_eq!(args["initCommands"], json!([setting, "version"]));

    c.extra_json = Some(json!({"disableASLR": true}).to_string());
    let args = launch_arguments(&c).unwrap();
    assert_eq!(args["disableASLR"], true);
    assert!(args.get("initCommands").is_none());

    c.extra_json = None;
    for (adapter, request) in [("lldb-dap", "attach"), ("codelldb", "launch"), ("gdb", "launch")] {
        c.adapter = adapter.into();
        c.request = request.into();
        let args = launch_arguments(&c).unwrap();
        assert!(args.get("disableASLR").is_none());
        assert!(args.get("initCommands").is_none());
    }
}

#[test]
fn launch_arguments_merge_and_defaults() {
    let mut c = config();
    c.extra_json = None;
    c.args.clear();
    c.env.clear();
    let args = launch_arguments(&c).unwrap();
    assert_eq!(
        args,
        json!({"name": "app", "request": "launch", "type": "debugpy", "program": "/p/a.py", "cwd": "/p"}),
        "`request` is in the arguments, as VS Code sends it"
    );
    c.extra_json = Some("[1]".into());
    assert!(launch_arguments(&c).is_err());
    c.extra_json = Some("{bad".into());
    assert!(launch_arguments(&c).is_err());
}

#[test]
fn frame_and_variable_conversion() {
    let f = frame_from(&json!({"id": 1, "name": "f", "line": 1, "column": 1}));
    assert_eq!((f.line, f.column, f.path), (0, 0, None));
    let f = frame_from(&json!({"id": 1, "name": "f", "line": 0, "column": 0, "presentationHint": "label"}));
    assert_eq!((f.line, f.presentation_hint.as_deref()), (0, Some("label")));
    let v = variable_from(&json!({"name": "a", "value": "1", "type": ""}));
    assert_eq!(v.type_name, None);
}

/// Deno under js-debug: the placeholder gets a real port, and js-debug gets the
/// workspace folder its default `outFiles` (TypeScript breakpoints via source maps) need.
#[tokio::test]
async fn js_debug_launch_gets_port_and_workspace_folder() {
    let h = harness(Script::default());
    let config = LaunchConfig {
        name: "main.ts".into(),
        adapter: "js-debug".into(),
        request: "launch".into(),
        program: None,
        args: vec![],
        cwd: Some("/p".into()),
        env: BTreeMap::new(),
        extra_json: Some(
            json!({
                "runtimeExecutable": "deno",
                "runtimeArgs": ["run", "--inspect-wait=127.0.0.1:${freePort}", "main.ts"],
                "attachSimplePort": "${freePort}",
            })
            .to_string(),
        ),
    };
    h.start(config).await.unwrap();
    let launch = h.request("launch")["arguments"].clone();
    let port = launch["attachSimplePort"].as_u64().expect("a number");
    assert!(port > 0);
    assert_eq!(launch["runtimeArgs"][1], format!("--inspect-wait=127.0.0.1:{port}"));
    assert_eq!(launch["__workspaceFolder"], "/p");
    assert_eq!(launch["type"], "pwa-node");
}

/// CodeLLDB treats console input as LLDB commands unless told otherwise: Evaluate Expression
/// and the Debug Console send expressions, so its console evaluates them. A launch
/// configuration that picks a console mode keeps it.
#[tokio::test]
async fn codelldb_console_evaluates_expressions() {
    let launch_with = |extra: Value| async move {
        let h = harness(Script::default());
        let config = LaunchConfig {
            name: "demo".into(),
            adapter: "codelldb".into(),
            request: "launch".into(),
            program: Some("/p/target/debug/demo".into()),
            args: vec![],
            cwd: Some("/p".into()),
            env: BTreeMap::new(),
            extra_json: Some(extra.to_string()),
        };
        h.start(config).await.unwrap();
        h.request("launch")["arguments"].clone()
    };
    let launch = launch_with(json!({})).await;
    assert_eq!(launch["_adapterSettings"]["consoleMode"], "evaluate");
    assert_eq!(launch["sourceLanguages"], json!(["cpp"]));

    let launch =
        launch_with(json!({"_adapterSettings": {"consoleMode": "commands", "showDisassembly": "never"}})).await;
    assert_eq!(launch["_adapterSettings"], json!({"consoleMode": "commands", "showDisassembly": "never"}));
    let launch = launch_with(json!({"_adapterSettings": {"showDisassembly": "never"}})).await;
    assert_eq!(launch["_adapterSettings"], json!({"consoleMode": "evaluate", "showDisassembly": "never"}));
}

/// Rust formatters can crash CodeLLDB on C++ values: only a Cargo package's program gets them.
#[test]
fn codelldb_formats_rust_only_for_a_cargo_package() {
    let dir = tempfile::tempdir().unwrap();
    let (package, game) = (dir.path().join("tool"), dir.path().join("game"));
    std::fs::create_dir_all(package.join("target/debug")).unwrap();
    std::fs::create_dir_all(&game).unwrap();
    std::fs::write(package.join("Cargo.toml"), "").unwrap();
    let program = package.join("target/debug/tool");
    assert_eq!(codelldb_language(&game, &json!({"program": program})), "rust");
    assert_eq!(codelldb_language(dir.path(), &json!({"program": "tool/target/debug/tool"})), "rust");
    assert_eq!(codelldb_language(&package, &json!({"program": "/usr/bin/true"})), "rust");
    assert_eq!(codelldb_language(&game, &json!({"program": game.join("game")})), "cpp");
    assert_eq!(codelldb_language(&game, &json!({})), "cpp");
}

/// An adapter that is already listening (java-debug inside jdtls): the client
/// connects over TCP to the `debugServer` port instead of spawning anything.
#[tokio::test]
async fn connects_to_running_debug_server_over_tcp() {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let log: Log = Arc::default();
    let server_log = log.clone();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        fake_adapter(stream, server_log, Script::default()).await;
    });
    let (owner, events) = recording_owner("main");
    let manager = DebugManager::new(Arc::new(LanguageRegistry::from_configs(Vec::new())));
    let config = LaunchConfig {
        name: "App".into(),
        adapter: "java-debug".into(),
        request: "launch".into(),
        program: None,
        args: vec![],
        cwd: Some(std::env::temp_dir().into()),
        env: BTreeMap::new(),
        extra_json: Some(json!({"debugServer": port, "mainClass": "demo.App"}).to_string()),
    };
    let id = manager.start(config, owner).await.unwrap();
    let launch = log.lock().iter().find(|m| m["command"] == "launch").cloned().unwrap();
    assert_eq!(launch["arguments"]["mainClass"], "demo.App");
    assert_eq!(launch["arguments"]["type"], "java");
    assert!(launch["arguments"].get("debugServer").is_none(), "consumed by the client");
    assert_eq!(manager.threads(id).await.unwrap()[0].name, "MainThread");
    manager.stop(id).await.unwrap();
    assert!(manager.sessions(None).is_empty());
    assert!(events.lock().iter().any(|e| matches!(e, IdeEvent::Debug { event: DebugEvent::Started { .. }, .. })));
}

#[tokio::test]
async fn delve_adapter_inherits_the_selected_go_environment() {
    struct CaptureLauncher {
        inner: FakeLauncher,
        env: Arc<Mutex<Vec<(String, String)>>>,
    }
    impl AdapterLauncher for CaptureLauncher {
        fn launch(&self, spec: AdapterSpec, reuse: Option<u16>) -> LaunchFuture {
            *self.env.lock() = spec.env.clone();
            self.inner.launch(spec, reuse)
        }
    }
    let env = Arc::new(Mutex::new(Vec::new()));
    let launcher =
        CaptureLauncher { inner: FakeLauncher { log: Arc::default(), script: Script::default() }, env: env.clone() };
    let manager = DebugManager::with_launcher(Arc::new(LanguageRegistry::from_configs(Vec::new())), Arc::new(launcher));
    let (owner, _) = recording_owner("main");
    let config = LaunchConfig {
        name: "Go".into(),
        adapter: "delve".into(),
        request: "launch".into(),
        program: Some("/project".into()),
        args: vec![],
        cwd: None,
        env: BTreeMap::from([("PATH".into(), "/chosen/go/bin".into()), ("GOROOT".into(), "/chosen/go".into())]),
        extra_json: Some(json!({"mode":"debug"}).to_string()),
    };
    let id = manager.start(config, owner).await.unwrap();
    assert!(env.lock().contains(&("PATH".into(), "/chosen/go/bin".into())));
    assert!(env.lock().contains(&("GOROOT".into(), "/chosen/go".into())));
    manager.stop(id).await.unwrap();
}

/// Go Remote / Python remote: the adapter runs on another machine (`dlv --headless`,
/// `debugpy --listen`); `debugServer: "host:port"` connects there instead of spawning one.
#[tokio::test]
async fn connects_to_remote_debug_server_by_host() {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let log: Log = Arc::default();
    let server_log = log.clone();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        fake_adapter(stream, server_log, Script::default()).await;
    });
    let (owner, _events) = recording_owner("main");
    let manager = DebugManager::new(Arc::new(LanguageRegistry::from_configs(Vec::new())));
    let config = LaunchConfig {
        name: "Remote".into(),
        adapter: "delve".into(),
        request: "attach".into(),
        program: None,
        args: vec![],
        cwd: Some(std::env::temp_dir().into()),
        env: BTreeMap::new(),
        extra_json: Some(
            json!({"debugServer": format!("localhost:{port}"), "mode": "remote", "substitutePath": [{"from": "/src", "to": "/app"}]})
                .to_string(),
        ),
    };
    let id = manager.start(config, owner).await.unwrap();
    let attach = log.lock().iter().find(|m| m["command"] == "attach").cloned().unwrap();
    assert_eq!(attach["arguments"]["mode"], "remote");
    assert_eq!(attach["arguments"]["substitutePath"][0]["to"], "/app");
    assert!(attach["arguments"].get("debugServer").is_none(), "consumed by the client");
    manager.stop(id).await.unwrap();
}

/// A loopback port nothing listens on until `listen` is called on the socket, and that no parallel
/// test can bind meanwhile. A port picked by binding to 0 and closing the listener can be taken
/// by another test before the code under test connects to it.
pub(super) fn reserved_port() -> (tokio::net::TcpSocket, u16) {
    // Without SO_REUSEADDR, which every `TcpListener::bind` sets: no other socket may bind it.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind(([127, 0, 0, 1], 0).into()).unwrap();
    let port = socket.local_addr().unwrap().port();
    (socket, port)
}

/// An editor that starts listening on the reserved port after `delay` and serves one session.
#[cfg(unix)]
pub(super) fn fake_editor(socket: tokio::net::TcpSocket, delay: Duration, log: Log) {
    tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        let listener = socket.listen(1).unwrap();
        let (stream, _) = listener.accept().await.unwrap();
        // Closed once its session is accepted, so a later start finds no editor open.
        drop(listener);
        fake_adapter(stream, log, Script::default()).await;
    });
}

#[tokio::test]
async fn a_reserved_port_cannot_be_taken_by_a_parallel_test() {
    let (_socket, port) = reserved_port();
    assert!(tokio::net::TcpListener::bind(("127.0.0.1", port)).await.is_err(), "port {port} is still free to bind");
}

fn godot_registry(port: u16, command: &str, args: &[&str]) -> Arc<LanguageRegistry> {
    let lang = ide_language::LanguageConfig {
        id: ide_core::LanguageId::new("gdscript"),
        name: "GDScript".into(),
        extensions: vec!["gd".into()],
        filenames: vec![],
        first_line: None,
        line_comment: None,
        block_comment: None,
        indent: None,
        ui_mode: None,
        framework_ui_modes: Vec::new(),
        framework_files: Vec::new(),
        formatter: None,
        scratch_template: None,
        rainbow_brackets: Default::default(),
        editing: Default::default(),
        tree_sitter: None,
        language_servers: vec![],
        debugger: Some(ide_language::DebuggerConfig {
            adapter: "godot".into(),
            command: command.into(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            transport: "tcp".into(),
            connect: Some(format!("127.0.0.1:{port}")),
            install_hint: Some("Open the project in the Godot editor".into()),
            resolve_lazy_variables: false,
            pinned: None,
        }),
    };
    Arc::new(LanguageRegistry::from_configs(vec![lang]))
}

pub(super) fn godot_launch(project: &std::path::Path) -> LaunchConfig {
    LaunchConfig {
        name: "Main Scene".into(),
        adapter: "godot".into(),
        request: "launch".into(),
        program: None,
        args: vec![],
        cwd: Some(project.to_path_buf().into()),
        env: BTreeMap::new(),
        extra_json: Some(json!({"project": project, "scene": "main"}).to_string()),
    }
}

/// Godot's debug adapter runs inside the editor (port 6006): an open editor is
/// used as is, nothing is started.
#[tokio::test]
async fn godot_connects_to_the_editor_adapter() {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let log: Log = Arc::default();
    let server_log = log.clone();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        fake_adapter(stream, server_log, Script::default()).await;
    });
    let (owner, _events) = recording_owner("main");
    let manager = DebugManager::new(godot_registry(port, "openidea-no-such-godot", &[]));
    let project = std::env::temp_dir();
    let id = manager.start(godot_launch(&project), owner).await.unwrap();
    let launch = log.lock().iter().find(|m| m["command"] == "launch").cloned().unwrap();
    assert_eq!(launch["arguments"]["scene"], "main");
    assert_eq!(launch["arguments"]["project"], json!(std::fs::canonicalize(&project).unwrap()));
    assert!(log.lock().iter().any(|m| m["command"] == "configurationDone"));
    manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn godot_without_editor_or_executable_says_what_to_do() {
    let (_no_editor, port) = reserved_port();
    let (owner, _events) = recording_owner("main");
    let manager = DebugManager::new(godot_registry(port, "openidea-no-such-godot", &[]));
    let err = manager.start(godot_launch(&std::env::temp_dir()), owner).await.unwrap_err();
    assert_eq!(err.kind, ide_core::error::ErrorKind::Unavailable);
    assert!(err.message.contains("Open the project in the Godot editor"), "{}", err.message);
}

/// Godot answers `scopes` before the game has sent the frame to the editor and refuses its variables until then:
/// they are asked for again, for a limited time. Other adapters mean their refusal.
#[tokio::test]
async fn godot_is_asked_again_for_variables_it_does_not_have_yet() {
    for (adapter, refused, asked) in [("godot", 3, 4), ("godot", usize::MAX, 0), ("codelldb", 1, 1)] {
        let log: Log = Arc::default();
        let (owner, _events) = recording_owner("main");
        let script = Script { refuse_variables: refused, ..Script::default() };
        let manager = DebugManager::with_launcher(
            godot_registry(1, "godot", &[]),
            Arc::new(FakeLauncher { log: log.clone(), script }),
        );
        let config = LaunchConfig { adapter: adapter.into(), ..godot_launch(&std::env::temp_dir()) };
        let id = manager.start(config, owner).await.unwrap();
        let answer = tokio::time::timeout(GODOT_FRAME_TIMEOUT * 5, manager.variables(id, 100)).await.unwrap();
        assert_eq!(answer.is_ok(), refused == 3, "{adapter}, {refused}: {answer:?}");
        let sent = log.lock().iter().filter(|m| m["command"] == "variables").count();
        assert!(asked == 0 || sent == asked, "{adapter}: {sent} requests");
        manager.stop(id).await.unwrap();
    }
}

/// No editor open: the command (a headless editor) is started for the project and
/// the client connects once it listens; the started process ends with the session.
#[cfg(unix)]
#[tokio::test]
async fn godot_starts_a_headless_editor_when_none_is_open() {
    let (editor, port) = reserved_port();
    let log: Log = Arc::default();
    fake_editor(editor, Duration::from_millis(300), log.clone());
    let (owner, _events) = recording_owner("main");
    // `sleep` stands in for `godot --headless --editor --path ${root} …`.
    let manager = DebugManager::new(godot_registry(port, "sleep", &["30"]));
    let id = manager.start(godot_launch(&std::env::temp_dir()), owner).await.unwrap();
    assert!(log.lock().iter().any(|m| m["command"] == "launch"));
    manager.stop(id).await.unwrap();
}

/// Godot never stops at a breakpoint given through a symlinked path (it maps scripts
/// to `res://` by its resolved project path): breakpoints and `project` go out resolved.
#[cfg(unix)]
#[tokio::test]
async fn godot_gets_resolved_paths() {
    let real = std::env::temp_dir().join(format!("openidea-godot-real-{}", std::process::id()));
    let link = std::env::temp_dir().join(format!("openidea-godot-link-{}", std::process::id()));
    std::fs::create_dir_all(&real).unwrap();
    std::fs::write(real.join("player.gd"), "extends Node\n").unwrap();
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let real = std::fs::canonicalize(&real).unwrap();

    let log: Log = Arc::default();
    let (owner, _events) = recording_owner("main");
    let manager = DebugManager::with_launcher(
        godot_registry(1, "godot", &[]),
        Arc::new(FakeLauncher { log: log.clone(), script: Script::default() }),
    );
    let bp = Breakpoint { line: 0, condition: None, hit_condition: None, log_message: None, enabled: true };
    manager.set_breakpoints("main", link.join("player.gd"), vec![bp]).await.unwrap();
    let id = manager.start(godot_launch(&link), owner).await.unwrap();
    let sent = log.lock().iter().find(|m| m["command"] == "setBreakpoints").cloned().unwrap();
    assert_eq!(sent["arguments"]["source"]["path"], json!(real.join("player.gd")));
    let launch = log.lock().iter().find(|m| m["command"] == "launch").cloned().unwrap();
    assert_eq!(launch["arguments"]["project"], json!(real));
    manager.stop(id).await.unwrap();
    std::fs::remove_file(&link).ok();
    std::fs::remove_dir_all(&real).ok();
}

#[test]
fn root_and_address_placeholders() {
    let args: Vec<String> = ["--path", "${root}", "--dap-port", "${port}"].iter().map(|s| s.to_string()).collect();
    let args = adapter::substitute_port(&adapter::substitute_root(&args, std::path::Path::new("/g")), 6010);
    assert_eq!(args, ["--path", "/g", "--dap-port", "6010"]);
    assert_eq!(adapter::parse_address("127.0.0.1:6006"), Some(("127.0.0.1".into(), 6006)));
    assert_eq!(adapter::parse_address("[::1]:6006"), Some(("::1".into(), 6006)));
    assert_eq!(adapter::parse_address("6006"), None);
}

#[test]
fn flutter_projects_are_found_from_the_program_or_the_working_directory() {
    let root = std::env::temp_dir().join(format!("openidea-flutter-{}", std::process::id()));
    let app = root.join("app");
    let tool = root.join("tool");
    std::fs::create_dir_all(app.join("lib")).unwrap();
    std::fs::create_dir_all(tool.join("bin")).unwrap();
    std::fs::write(app.join("pubspec.yaml"), "name: app\ndependencies:\n  flutter:\n    sdk: flutter\n").unwrap();
    std::fs::write(tool.join("pubspec.yaml"), "name: tool\ndependencies:\n  args: ^2.0.0\n").unwrap();
    assert!(is_flutter_project(&app, None));
    assert!(is_flutter_project(&root, Some(&app.join("lib/main.dart"))));
    assert!(!is_flutter_project(&tool, Some(&tool.join("bin/main.dart"))));
    assert!(!is_flutter_project(&root, None));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn the_flutter_device_follows_the_tool_arguments() {
    let mut arguments = json!({ "toolArgs": ["--flavor", "dev"] });
    add_flutter_device(&mut arguments, json!("macos"));
    assert_eq!(arguments["toolArgs"], json!(["--flavor", "dev", "-d", "macos"]));
    let mut arguments = json!({});
    add_flutter_device(&mut arguments, json!("chrome"));
    assert_eq!(arguments["toolArgs"], json!(["-d", "chrome"]));
}

#[test]
fn rdbg_runs_the_debuggee_after_its_options_with_the_configuration_environment() {
    let dir = tempfile::tempdir().unwrap();
    let rdbg = adapter::find_config(&LanguageRegistry::from_configs(Vec::new()), "rdbg").unwrap();
    let config = LaunchConfig {
        adapter: "rdbg".into(),
        program: Some("ruby".into()),
        args: ["-Ilib", "app with spaces.rb", "$(touch sentinel); literal"].map(String::from).to_vec(),
        env: BTreeMap::from([("RAILS_ENV".into(), "test".into())]),
        extra_json: None,
        ..config()
    };
    let mut spec = adapter::resolve(&rdbg, dir.path().into());
    rdbg_command_line(&mut spec, &config, dir.path()).unwrap();
    assert_eq!(spec.command, "rdbg");
    assert_eq!(
        spec.args,
        ["-O", "--port", "${port}", "-c", "--", "ruby", "-Ilib", "app with spaces.rb", "$(touch sentinel); literal"]
    );
    assert!(spec.env.contains(&("RAILS_ENV".into(), "test".into())));
}

#[test]
fn rdbg_runs_from_a_bundle_that_has_debug_and_refuses_one_without() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    std::fs::create_dir_all(app.join("lib")).unwrap();
    std::fs::write(app.join("Gemfile"), "source \"https://rubygems.org\"\n").unwrap();
    // A dependency of another gem is not a gem of the bundle.
    std::fs::write(app.join("Gemfile.lock"), "GEM\n  specs:\n    irb (1.14.0)\n      debug (>= 1)\n").unwrap();
    let rdbg = adapter::find_config(&LanguageRegistry::from_configs(Vec::new()), "rdbg").unwrap();
    let config = LaunchConfig {
        adapter: "rdbg".into(),
        program: Some("bundle".into()),
        args: ["exec", "rspec"].map(String::from).to_vec(),
        extra_json: None,
        ..config()
    };
    let mut spec = adapter::resolve(&rdbg, app.clone());
    let err = rdbg_command_line(&mut spec, &config, &app).unwrap_err();
    assert!(err.message.contains("gem \"debug\""), "{}", err.message);

    std::fs::write(app.join("Gemfile.lock"), "GEM\n  specs:\n    debug (1.9.2)\n      irb (~> 1.10)\n").unwrap();
    // From a subdirectory too: Bundler finds the Gemfile above it.
    for cwd in [app.clone(), app.join("lib")] {
        let mut spec = adapter::resolve(&rdbg, cwd.clone());
        rdbg_command_line(&mut spec, &config, &cwd).unwrap();
        assert_eq!(spec.command, "bundle");
        assert_eq!(spec.args, ["exec", "rdbg", "-O", "--port", "${port}", "-c", "--", "bundle", "exec", "rspec"]);
    }
}

#[test]
fn rdbg_commands_without_arguments_are_ruby_entry_points_not_shell_text() {
    let dir = tempfile::tempdir().unwrap();
    let rdbg = adapter::find_config(&LanguageRegistry::from_configs(Vec::new()), "rdbg").unwrap();
    for program in ["rspec", "/app with spaces/bin/rake", "$(touch sentinel); literal"] {
        let config =
            LaunchConfig { adapter: "rdbg".into(), program: Some(program.into()), args: Vec::new(), ..config() };
        let mut spec = adapter::resolve(&rdbg, dir.path().into());
        rdbg_command_line(&mut spec, &config, dir.path()).unwrap();
        assert_eq!(&spec.args[4..], ["--", "ruby", "-S", "--", program]);
    }
}

#[test]
fn rdbg_remote_attach_does_not_check_the_local_bundle_or_append_a_program() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Gemfile"), "").unwrap();
    let rdbg = adapter::find_config(&LanguageRegistry::from_configs(Vec::new()), "rdbg").unwrap();
    let config = LaunchConfig { adapter: "rdbg".into(), request: "attach".into(), ..config() };
    let mut spec = adapter::resolve(&rdbg, dir.path().into());
    let args = spec.args.clone();
    rdbg_command_line(&mut spec, &config, dir.path()).unwrap();
    assert_eq!(spec.command, "rdbg");
    assert_eq!(spec.args, args);
}

#[test]
fn bundler_prefers_gems_rb_when_both_gemfiles_exist() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["Gemfile", "gems.rb"] {
        std::fs::write(dir.path().join(name), "").unwrap();
    }
    assert_eq!(bundler_gemfile(dir.path(), &BTreeMap::new()), Some(dir.path().join("gems.rb")));
}

#[test]
fn bundler_gemfile_and_lockfile_follow_bundle_gemfile_and_gems_rb() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("gems")).unwrap();
    let none = BTreeMap::new();
    assert_eq!(bundler_gemfile(root, &none), None);
    std::fs::write(root.join("gems/gems.rb"), "").unwrap();
    std::fs::write(root.join("gems/gems.locked"), "GEM\n  specs:\n    debug (1.9.2)\n").unwrap();
    let gems_rb = bundler_gemfile(&root.join("gems"), &none).unwrap();
    assert_eq!(gems_rb, root.join("gems/gems.rb"));
    assert!(bundles_debug(&gems_rb));
    let env = BTreeMap::from([("BUNDLE_GEMFILE".into(), "gems/gems.rb".into())]);
    assert_eq!(bundler_gemfile(root, &env), Some(gems_rb));
}
