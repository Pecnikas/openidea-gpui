//! The command line and arguments of a debug launch.

use crate::adapter;
use crate::adapter::{AdapterSpec, attach};
use crate::jvm::kotlin_lsp;
use crate::model::LaunchConfig;
use ide_core::{IdeError, IdeResult};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// rdbg (Ruby's debug gem) starts the debuggee itself and ignores `launch`'s program,
/// arguments and environment: they go on its command line after `--` and into its process.
/// In a Bundler project it runs from the bundle, which must have `debug`: the debuggee then
/// loads that version, and the gems rdbg needs (irb is not a default gem from Ruby 3.5).
pub(crate) fn rdbg_command_line(spec: &mut AdapterSpec, config: &LaunchConfig, cwd: &Path) -> IdeResult<()> {
    if config.request != "launch" {
        return Ok(());
    }
    if spec.command == "rdbg"
        && let Some(gemfile) = bundler_gemfile(cwd, &config.env)
    {
        if !bundles_debug(&gemfile) {
            return Err(IdeError::unavailable(format!(
                "the bundle of {} has no `debug` gem. Add `gem \"debug\"` to the Gemfile and run `bundle install`",
                gemfile.display()
            )));
        }
        spec.args.splice(0..0, ["exec".to_owned(), "rdbg".to_owned()]);
        spec.command = "bundle".into();
    }
    spec.env.extend(config.env.iter().map(|(k, v)| (k.clone(), v.clone())));
    spec.args.push("--".into());
    // With only a command, Ruby's exec treats it as shell text. Ruby entry points
    // without arguments go through -S so spaces and metacharacters stay literal.
    if config.program.is_some() && config.args.is_empty() {
        spec.args.extend(["ruby", "-S", "--"].map(str::to_owned));
    }
    spec.args.extend(config.program.iter().cloned());
    spec.args.extend(config.args.iter().cloned());
    Ok(())
}

/// The Gemfile Bundler uses in `dir`: `BUNDLE_GEMFILE`, else the closest `Gemfile` / `gems.rb` from `dir` up.
pub(crate) fn bundler_gemfile(dir: &Path, env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let gemfile = env
        .get("BUNDLE_GEMFILE")
        .cloned()
        .or_else(|| ide_core::process::host_var_os("BUNDLE_GEMFILE").map(|v| v.to_string_lossy().into_owned()));
    match gemfile.filter(|g| !g.is_empty()) {
        Some(gemfile) => Some(dir.join(gemfile)),
        None => dir.ancestors().flat_map(|d| [d.join("gems.rb"), d.join("Gemfile")]).find(|g| g.is_file()),
    }
}

/// Whether the lockfile of `gemfile` lists the `debug` gem.
pub(crate) fn bundles_debug(gemfile: &Path) -> bool {
    let lockfile = if gemfile.file_name().is_some_and(|n| n == "gems.rb") {
        gemfile.with_file_name("gems.locked")
    } else {
        let mut name = gemfile.as_os_str().to_owned();
        name.push(".lock");
        PathBuf::from(name)
    };
    // The bundle's gems are the lines indented by four spaces: `    debug (1.9.2)`.
    std::fs::read_to_string(lockfile).is_ok_and(|text| text.lines().any(|l| l.starts_with("    debug (")))
}

/// The language CodeLLDB formats and evaluates in when the configuration names none: Rust for a
/// program or project of a Cargo package, else C++. Rust formatters can crash it on C++ values.
pub(crate) fn codelldb_language(cwd: &Path, arguments: &Value) -> &'static str {
    let program = arguments.get("program").and_then(Value::as_str).map(PathBuf::from).or_else(|| {
        let pid = arguments.get("pid").and_then(Value::as_u64)?;
        attach::exe_path(u32::try_from(pid).ok()?).map(PathBuf::from)
    });
    let in_cargo_package = |path: &Path| path.ancestors().any(|dir| dir.join("Cargo.toml").is_file());
    if program.is_some_and(|program| in_cargo_package(&cwd.join(program))) || in_cargo_package(cwd) {
        "rust"
    } else {
        "cpp"
    }
}

/// Whether the debugged project depends on the Flutter SDK, so it must go
/// through `flutter debug_adapter` instead of the plain Dart one.
///
/// `dart debug_adapter` cannot start a program that imports `dart:ui`, and only
/// the Flutter adapter answers `hotReload` / `hotRestart`. `dir` is the launch
/// `cwd`; the program's own directory is tried first because a module inside a
/// larger repository has its `pubspec.yaml` above the program, not above `cwd`.
pub(crate) fn is_flutter_project(dir: &Path, program: Option<&Path>) -> bool {
    let mut start: Vec<&Path> = program.and_then(Path::parent).into_iter().collect();
    start.push(dir);
    start
        .iter()
        .filter_map(|d| d.ancestors().take(6).find(|a| a.join("pubspec.yaml").is_file()))
        .filter_map(|root| std::fs::read_to_string(root.join("pubspec.yaml")).ok())
        .any(|s| s.contains("sdk: flutter"))
}

/// `flutter debug_adapter` passes `toolArgs` on to `flutter run` / `flutter attach`.
pub(crate) fn add_flutter_device(arguments: &mut Value, device: Value) {
    let args = arguments.as_object_mut().map(|o| o.entry("toolArgs").or_insert_with(|| json!([])));
    if let Some(args) = args.and_then(Value::as_array_mut) {
        args.extend([json!("-d"), device]);
    }
}

/// The source a `navigate` tool event points at (1-based there). A `package:` location comes
/// with the file the adapter resolved it to.
pub(crate) fn flutter_navigation(body: &Value) -> Option<ide_core::event::DebugEvent> {
    if body.get("kind")?.as_str()? != "navigate" {
        return None;
    }
    let data = body.get("data")?;
    let uri = data.get("resolvedFileUri").or_else(|| data.get("fileUri"))?.as_str()?;
    let position = |key| data.get(key)?.as_u64().map(|n| n.saturating_sub(1) as u32);
    Some(ide_core::event::DebugEvent::FlutterNavigate {
        path: kotlin_lsp::source_path(uri)?.into(),
        line: position("line")?,
        column: position("column").unwrap_or(0),
    })
}

/// Builds the `launch`/`attach` arguments: our fields first, then `extra_json` merged on top.
pub fn launch_arguments(config: &LaunchConfig) -> IdeResult<Value> {
    // VS Code puts `type`, `request` and `name` in the arguments; js-debug picks launch
    // or attach from `request` there, not from the DAP command.
    let mut args = json!({ "name": config.name, "request": config.request });
    if let Some(t) = adapter::default_type(&config.adapter) {
        args["type"] = t.into();
    }
    if let Some(p) = &config.program {
        args["program"] = p.as_str().into();
    }
    if !config.args.is_empty() {
        args["args"] = json!(config.args);
    }
    if let Some(cwd) = &config.cwd {
        args["cwd"] = json!(cwd);
    }
    if !config.env.is_empty() {
        args["env"] = json!(config.env);
    }
    if let Some(extra) = config.extra_json.as_deref().filter(|e| !e.trim().is_empty()) {
        let extra: Value =
            serde_json::from_str(extra).map_err(|e| IdeError::invalid(format!("invalid launch JSON: {e}")))?;
        let Value::Object(extra) = extra else {
            return Err(IdeError::invalid("launch JSON must be an object"));
        };
        if let Some(obj) = args.as_object_mut() {
            obj.extend(extra);
        }
    }
    // Linux containers often forbid the personality(ADDR_NO_RANDOMIZE) syscall.
    // lldb-dap can request that operation for any native target. Keep ASLR on in
    // both launch settings unless the user explicitly asks for another policy.
    if cfg!(target_os = "linux")
        && config.adapter == "lldb-dap"
        && config.request == "launch"
        && args.get("disableASLR").is_none_or(|value| value == false)
    {
        args["disableASLR"] = false.into();
        let command = "settings set target.disable-aslr false";
        match args.get_mut("initCommands") {
            None => args["initCommands"] = json!([command]),
            Some(Value::Array(commands)) => commands.insert(0, command.into()),
            _ => {}
        }
    }
    Ok(args)
}

/// Placeholder in launch arguments for a free local port, the same one everywhere in a
/// launch: Deno's `--inspect-wait=127.0.0.1:${freePort}` and js-debug's
/// `"attachSimplePort": "${freePort}"` (a `port` / `…Port` attribute that is only the
/// placeholder becomes a number; everything else stays a string, e.g. `env` values).
pub const FREE_PORT_PLACEHOLDER: &str = "${freePort}";

/// Replaces [`FREE_PORT_PLACEHOLDER`] in every string of `value` with `port()` (called once, if used).
pub(crate) fn substitute_free_port(value: &mut Value, port: &mut impl FnMut() -> IdeResult<u16>) -> IdeResult<()> {
    fn walk(v: &mut Value, key: &str, port: &mut dyn FnMut() -> IdeResult<u16>) -> IdeResult<()> {
        match v {
            Value::String(s) if s.contains(FREE_PORT_PLACEHOLDER) => {
                let p = port()?;
                *v = if s == FREE_PORT_PLACEHOLDER && (key == "port" || key.ends_with("Port")) {
                    p.into()
                } else {
                    s.replace(FREE_PORT_PLACEHOLDER, &p.to_string()).into()
                };
            }
            Value::Array(a) => a.iter_mut().try_for_each(|x| walk(x, key, port))?,
            Value::Object(o) => o.iter_mut().try_for_each(|(k, x)| walk(x, k, port))?,
            _ => {}
        }
        Ok(())
    }
    let mut chosen = None;
    walk(value, "", &mut || match chosen {
        Some(p) => Ok(p),
        None => {
            let p = port()?;
            chosen = Some(p);
            Ok(p)
        }
    })
}
