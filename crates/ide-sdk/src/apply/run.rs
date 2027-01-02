//! Run configurations and terminals with the selected interpreters and toolchains.

use super::*;

/// Whether `cmd` is a Python executable by its name (`python`, `python3.12`, `python.exe`).
pub fn is_python_command(cmd: &str) -> bool {
    let name = Path::new(cmd).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    name == "python"
        || name == "python3"
        || name.strip_prefix("python3.").is_some_and(|v| v.chars().all(|c| c.is_ascii_digit()))
}

const PY_RUNNERS: [&str; 3] = ["uv", "poetry", "pdm"];

/// The interpreter target or project default; an explicit local choice returns an empty id.
pub fn run_target<'a>(config: &RunConfig, settings: &'a Settings) -> Option<&'a str> {
    let name = ide_run::wrap::program_name(&config.command);
    let target = if matches!(name.as_str(), "php" | "composer" | "phpunit" | "pest")
        || matches!(config.kind.as_str(), "php" | "composer" | "phpunit")
    {
        &settings.languages.php.run_target
    } else if matches!(name.as_str(), "node" | "npm" | "npx" | "pnpm" | "yarn" | "bun")
        || matches!(config.kind.as_str(), "node" | "npm" | "vitest" | "jest" | "mocha")
    {
        &settings.languages.node.run_target
    } else if let Some(target) = settings.languages.python.run_target().filter(|_| is_python_config(config, &name)) {
        // The project interpreter is a run target's: Python runs there.
        return Some(target);
    } else {
        return non_empty(&settings.run.default_target);
    };
    if target == "local" {
        Some("")
    } else if target.is_empty() {
        non_empty(&settings.run.default_target)
    } else {
        Some(target)
    }
}

fn is_python_config(config: &RunConfig, program: &str) -> bool {
    ide_run::is_python_kind(&config.kind) || is_python_command(program)
}

/// Whether the configuration's `JAVA_HOME` is the one Settings choose (the Maven runner JRE,
/// the Gradle JVM) rather than a choice of its own: an IDE-generated build-tool configuration —
/// a Maven goal or Gradle task from the tool window — carries the model's `JAVA_HOME`, which
/// Settings derived when the model was built (IDEA has no JRE field on such a task either).
/// Such a value is derived: Settings win, and [`without_derived`] drops it, so a corrected JDK
/// applies to the next run, also across a restart (#2433). Every other configuration keeps its
/// own `JAVA_HOME`, even one this build cannot parse.
pub(crate) fn java_home_is_derived(c: &RunConfig) -> bool {
    generated_maven_goal(c) || (c.id.starts_with("gradle:task:") && c.extras.params.is_empty())
}

/// Applies the `JAVA_HOME` of `env` (the one Settings resolved) to `c`. A derived value is
/// replaced, also when Settings resolve none (a dead path must not outlive the setting it came
/// from); an explicit `JAVA_HOME` of the configuration still wins.
pub(crate) fn apply_java_home(c: &mut RunConfig, env: &std::collections::BTreeMap<String, String>, derived: bool) {
    match env.get("JAVA_HOME") {
        Some(value) if derived => {
            c.env.insert("JAVA_HOME".into(), value.clone());
        }
        Some(value) => {
            c.env.entry("JAVA_HOME".into()).or_insert_with(|| value.clone());
        }
        None if derived => {
            c.env.remove("JAVA_HOME");
        }
        None => {}
    }
}

/// Points run configurations at the selected toolchains: Python configs use the
/// project interpreter, npm scripts the chosen package manager and Node.js,
/// cargo / go configs the selected toolchain, Maven / Gradle their runner JDK
/// (and Maven the configured home and options), Gleam configs the pinned Gleam, Erlang
/// and rebar3.
pub fn apply_to_run_configs(configs: &mut [RunConfig], root: &Path, s: &Settings) {
    apply_to_run_configs_in(configs, root, None, s)
}

/// The bare launcher (`bundle`) a Ruby configuration's command was resolved from, kept so that applying settings again
/// (at launch, after another Ruby was chosen) starts from it rather than from the Ruby chosen before.
const DERIVED_RUBY_LAUNCHER: &str = "derivedRubyLauncher";

/// The `PATH` applying settings gave a Ruby configuration, for the same reason.
const DERIVED_RUBY_PATH: &str = "derivedRubyPath";

/// Replaces the leading package manager token in a detected npm config's display name
/// (`"bun run dev"` or `"packages/web: bun run dev"`).
fn rewrite_package_manager_name(name: &mut String, old: &str, new: &str) {
    if let Some(rest) = name.strip_prefix(old).and_then(|s| s.strip_prefix(' ')) {
        *name = format!("{new} {rest}");
    } else if let Some((prefix, rest)) = name.rsplit_once(&format!(": {old} ")) {
        *name = format!("{prefix}: {new} {rest}");
    }
}

/// [`apply_to_run_configs`] with an inherited fallback project: a workspace member
/// (`root`) with no Python of its own (no interpreter setting, virtualenv or pin)
/// runs on the primary project's (`fallback`) — the module SDK a member without its
/// own inherits in IDEA. `None` keeps the configuration's own project.
pub fn apply_to_run_configs_in(configs: &mut [RunConfig], root: &Path, fallback: Option<&Path>, s: &Settings) {
    let inherited = fallback.filter(|f| *f != root);
    // An interpreter whose executable is gone is skipped (like PyCharm's "Invalid"
    // SDKs): the run configuration uses the venv / fallback instead of a dead path.
    let explicit_python = setting_path(root, &s.languages.python.interpreter).filter(|p| p.is_file());
    let inherited_python = inherited
        .and_then(|f| setting_path(f, &s.languages.python.interpreter))
        .filter(|p| p.is_file())
        .filter(|_| explicit_python.is_none());
    let pm = non_empty(&s.languages.node.package_manager);
    let php = setting_path(root, &s.languages.php.interpreter);
    let rust = rust_bin(root, s);
    let gopath = setting_path(root, &s.languages.go.gopath);
    let jdk = project_jdk(root, s);
    let mvn = maven_command(root, s);
    let mvn_options = maven_options(root, s);

    // Module-local toolchains, looked up once per owning module and only for the kinds using them.
    let mut toolchains: HashMap<(&'static str, PathBuf), Option<PathBuf>> = HashMap::new();
    let mut toolchain = |tool: &'static str, owner: &Path| {
        toolchains
            .entry((tool, owner.to_path_buf()))
            .or_insert_with(|| {
                // A module outside the project (an external linked build) keeps the project's choices.
                let near = if owner.starts_with(root) { owner } else { root };
                match tool {
                    // A member with no Python of its own runs on the primary project's.
                    "python" => python_interpreter_near(root, Some(near), s)
                        .or_else(|| inherited.and_then(|f| python_interpreter_near(f, Some(f), s))),
                    "node" if non_empty(&s.languages.node.interpreter).is_none() => {
                        node_dir(near, s).or_else(|| node_dir(root, s))
                    }
                    "node" => node_dir(root, s),
                    "go" if non_empty(&s.languages.go.goroot).is_none() => goroot(near, s).or_else(|| goroot(root, s)),
                    "go" => goroot(root, s),
                    "gleam" => pinned::pinned_gleam_dir(near),
                    "erlang" => pinned::pinned_install(near, Tool::Erlang)
                        .and_then(|(dir, _)| pinned::erlang_dir_in_install(&dir)),
                    "rebar3" => pinned::pinned_install(near, Tool::Rebar3)
                        .and_then(|(dir, _)| pinned::rebar3_dir_in_install(&dir)),
                    _ => setting_path(root, &s.languages.ruby.interpreter).or_else(|| ruby_interpreter(near, s)),
                }
            })
            .clone()
    };

    for c in configs.iter_mut() {
        if let Some(pm) = pm
            && c.kind == "npm"
            && c.detected
            && matches!(c.command.as_str(), "npm" | "pnpm" | "yarn" | "bun")
            && c.command != pm
        {
            rewrite_package_manager_name(&mut c.name, &c.command, pm);
            c.command = pm.to_owned();
        }
        if c.extras.target.is_none() {
            c.extras.target = run_target(c, s).map(str::to_owned);
        }
        if c.extras.target.as_deref().is_some_and(|t| t.starts_with("plugin-target:")) {
            continue;
        }
        let owner = ide_run::scope::owner(root, c);
        resolve_run_command(c, root, s);
        let mut path_dirs: Vec<PathBuf> = Vec::new();
        match c.kind.as_str() {
            kind if ide_run::is_python_kind(kind) => {
                let command = Path::new(&c.command);
                let own = !c.detected && command.components().count() > 1 && is_python_command(&c.command);
                let python = if own {
                    let cwd = root.join(c.cwd.as_deref().unwrap_or(Path::new("")));
                    Some(ide_core::project_roots::resolve(&cwd, command))
                } else {
                    toolchain("python", &owner)
                };
                // The member's explicit interpreter, else the inherited one, else the
                // member's own venv / pin.
                if !own && let Some(py) = explicit_python.as_ref().or(inherited_python.as_ref()).or(python.as_ref()) {
                    let runner = PY_RUNNERS.contains(&c.command.as_str());
                    // Options for the runner itself (`uv run --with rich …`, `--no-sync`,
                    // `--project member`) only mean something to it: keep that command (#5874).
                    let runner_options = runner
                        && c.args.first().map(String::as_str) == Some("run")
                        && c.args.get(1).is_some_and(|a| a.starts_with('-'));
                    if c.kind != "pytest" && !runner_options && (runner || is_python_command(&c.command)) {
                        if runner && c.args.first().map(String::as_str) == Some("run") {
                            // `uv run python …` → `<interpreter> …`
                            let skip = if c.args.get(1).is_some_and(|a| is_python_command(a)) { 2 } else { 1 };
                            c.args.drain(..skip.min(c.args.len()));
                        }
                        c.command = py.to_string_lossy().into_owned();
                    } else if c.kind == "pytest" && c.detected {
                        let rest: Vec<String> = match c.args.as_slice() {
                            [run, tool, rest @ ..] if run == "run" && tool == "pytest" => rest.to_vec(),
                            [m, tool, rest @ ..] if m == "-m" && tool == "pytest" => rest.to_vec(),
                            other => other.to_vec(),
                        };
                        c.command = py.to_string_lossy().into_owned();
                        c.args = ["-m".to_owned(), "pytest".to_owned()].into_iter().chain(rest).collect();
                    }
                }
                if let Some(venv) = python.as_deref().and_then(venv_of)
                    && !c.env.contains_key("VIRTUAL_ENV")
                {
                    c.env.insert("VIRTUAL_ENV".into(), venv.to_string_lossy().into_owned());
                    path_dirs.push(venv.join(bin_dir()));
                }
            }
            "npm" | "node" | "deno" | "bun" => {
                // The configuration's own Node interpreter, else the project's.
                let own = c.extras.params.get("nodeInterpreter").and_then(|p| setting_path(root, p));
                if let Some(dir) =
                    own.and_then(|p| p.parent().map(Path::to_path_buf)).or_else(|| toolchain("node", &owner))
                {
                    path_dirs.push(dir);
                }
            }
            "php" | "phpunit" | "composer" => {
                if let Some(php) = &php {
                    if (c.kind == "php" && c.detected || c.kind == "phpunit") && c.command == "php" {
                        c.command = php.to_string_lossy().into_owned();
                    }
                    path_dirs.extend(php.parent().map(Path::to_path_buf));
                }
            }
            "cargo" => {
                if let Some((bin, toolchain)) = &rust {
                    if c.command == "cargo" && bin.join(exe("cargo")).is_file() {
                        c.command = bin.join(exe("cargo")).to_string_lossy().into_owned();
                    }
                    path_dirs.push(bin.clone());
                    if let Some(t) = toolchain {
                        c.env.entry("RUSTUP_TOOLCHAIN".into()).or_insert_with(|| t.clone());
                    }
                }
            }
            "go" => {
                for (key, value) in crate::go::module_environment(root, &s.languages.go.modules) {
                    c.env.entry(key).or_insert(value);
                }
                if let Some(goroot) = &toolchain("go", &owner) {
                    let bin = goroot.join("bin");
                    if c.command == "go" && bin.join(exe("go")).is_file() {
                        c.command = bin.join(exe("go")).to_string_lossy().into_owned();
                    }
                    c.env.entry("GOROOT".into()).or_insert_with(|| goroot.to_string_lossy().into_owned());
                    path_dirs.push(bin);
                }
                if let Some(gopath) = &gopath {
                    c.env.entry("GOPATH".into()).or_insert_with(|| gopath.to_string_lossy().into_owned());
                }
            }
            "gradle" => {
                let build_dir = c.cwd.as_ref().map(|p| root.join(p.as_ref())).unwrap_or_else(|| root.to_path_buf());
                if matches!(c.command.as_str(), "gradle" | "gradle.bat") {
                    c.command = resolve_gradle_command(root, &build_dir, s, false).to_string_lossy().into_owned();
                } else if Path::new(&c.command).file_stem().is_some_and(|name| name == "gradlew")
                    && !(Path::new(&c.command).is_absolute()
                        && Path::new(&c.command).with_file_name("gradle/wrapper/gradle-wrapper.jar").is_file())
                {
                    // The wrapper script of a checkout without its jar: run the unpacked distribution.
                    let wrapper_dir = build_dir.join(Path::new(&c.command).parent().unwrap_or(Path::new("")));
                    let command = resolve_gradle_command(root, &wrapper_dir, s, true);
                    if !command.file_stem().is_some_and(|name| name == "gradlew") {
                        c.command = command.to_string_lossy().into_owned();
                    }
                }
                let env = gradle_build_env(root, &build_dir, &c.command, s, None);
                apply_java_home(c, &env, java_home_is_derived(c));
                crate::kotlin_compiler::add_gradle_args(&mut c.args, root, s);
                add_gradle_installations(c);
                for (key, value) in env {
                    c.env.entry(key).or_insert(value);
                }
            }
            "ruby" | "rake" | "rspec" => {
                // Listed before another Ruby was chosen: back to the bare launcher and no PATH of its own.
                if let Some(name) = c.extras.params.remove(DERIVED_RUBY_LAUNCHER)
                    && Path::new(&c.command).file_name().is_some_and(|n| *n == *exe(&name))
                {
                    c.command = name;
                }
                if let Some(path) = c.extras.params.remove(DERIVED_RUBY_PATH)
                    && c.env.get("PATH") == Some(&path)
                {
                    c.env.remove("PATH");
                }
                if let Some(ruby) = &toolchain("ruby", &owner)
                    && let Some(bin) = crate::ruby::bin_dir_of(ruby)
                {
                    // `ruby`, `bundle`, `rake`, `rspec` of the chosen interpreter when installed
                    // alongside it; the rest (a project `bin/rspec` binstub) stays as is.
                    let name = Path::new(&c.command).file_name().map(|n| n.to_string_lossy().into_owned());
                    if let Some(name) = name
                        && matches!(name.as_str(), "ruby" | "bundle" | "rake" | "rspec" | "gem" | "irb")
                        && !c.command.contains('/')
                        && !c.command.contains('\\')
                    {
                        let exe = bin.join(exe(&name));
                        if exe.is_file() {
                            c.command = exe.to_string_lossy().into_owned();
                            c.extras.params.insert(DERIVED_RUBY_LAUNCHER.into(), name);
                        }
                    }
                    if !c.env.contains_key("PATH") {
                        c.env.insert("PATH".into(), path_with(&[bin.as_path()]));
                        c.extras.params.insert(DERIVED_RUBY_PATH.into(), c.env["PATH"].clone());
                    }
                }
            }
            // `gleam` itself, and the `erl` and `rebar3` it starts.
            "gleam" => path_dirs.extend(["gleam", "erlang", "rebar3"].into_iter().filter_map(|t| toolchain(t, &owner))),
            // JAR Application's default JRE is the project JDK; a chosen JRE is an absolute `java`.
            "kotlin-file" => {
                // kotlinc finds its JVM through JAVA_HOME; a value the configuration sets stays.
                if let Some(jdk) = &jdk {
                    c.env.entry("JAVA_HOME".into()).or_insert_with(|| jdk.home.to_string_lossy().into_owned());
                    let java = crate::java::java_executable(&jdk.home);
                    if c.command == "java" && java.is_file() {
                        c.command = java.to_string_lossy().into_owned();
                    }
                }
            }
            "jar-application" => {
                if let Some(jdk) = &jdk
                    && c.command == "java"
                {
                    let java = crate::java::java_executable(&jdk.home);
                    if java.is_file() {
                        c.command = java.to_string_lossy().into_owned();
                    }
                }
            }
            "tomcat" => {
                if let Some(jdk) = &jdk {
                    c.env.entry("JAVA_HOME".into()).or_insert_with(|| jdk.home.to_string_lossy().into_owned());
                }
            }
            // A JUnit configuration runs the module's own Maven or Gradle command line: it needs
            // that build's environment (its JDK), not another launcher or extra options.
            "junit" => {
                let name = Path::new(&c.command).file_name().map(|n| n.to_string_lossy().to_ascii_lowercase());
                match name.as_deref() {
                    Some(n) if n.starts_with("mvn") => apply_maven_env(c, root, s),
                    Some(n) if n.starts_with("gradle") => {
                        let build_dir =
                            c.cwd.as_ref().map(|p| root.join(p.as_ref())).unwrap_or_else(|| root.to_path_buf());
                        let env = gradle_build_env(root, &build_dir, &c.command, s, None);
                        apply_java_home(c, &env, java_home_is_derived(c));
                        add_gradle_installations(c);
                        for (key, value) in env {
                            c.env.entry(key).or_insert(value);
                        }
                    }
                    _ => {}
                }
            }
            "maven" => {
                apply_maven_env(c, root, s);
                if let Some(mvn) = &mvn
                    && (c.detected
                        || generated_maven_goal(c)
                        || c.id.starts_with("gutter:")
                        || matches!(c.command.as_str(), "mvn" | "mvn.cmd" | "mvn.bat"))
                {
                    c.command = mvn.to_string_lossy().into_owned();
                }
                let additive_profiles = generated_maven_goal(c)
                    && c.id.split_once(".xml:").is_some_and(|(_, goals)| {
                        !goals.split_whitespace().any(|a| maven_option_flag(a) == Some("-P"))
                    });
                add_maven_options(&mut c.args, &mvn_options, additive_profiles);
            }
            _ => {}
        }
        if !path_dirs.is_empty() && !c.env.contains_key("PATH") {
            let dirs: Vec<&Path> = path_dirs.iter().map(PathBuf::as_path).collect();
            c.env.insert("PATH".into(), path_with(&dirs));
        }
    }
}

/// `config` as it should be saved: without what [`apply_to_run_configs`] derives from
/// settings, so a configuration read from the run list, edited and saved keeps following
/// Languages & Frameworks instead of freezing today's toolchain (and the IDE's whole
/// `PATH`) into `run.toml`. A value counts as derived when applying settings to the
/// configuration without it produces it again: an environment entry (`PATH`,
/// `VIRTUAL_ENV`, `JAVA_HOME`, `GOROOT`, …) or an absolute command its bare name
/// resolves to (the project interpreter, a toolchain's `cargo` / `go`, Maven's `mvn`).
pub fn without_derived(config: &RunConfig, root: &Path, s: &Settings) -> RunConfig {
    without_derived_in(config, root, None, s)
}

/// [`without_derived`] with the inherited fallback project the configuration runs with
/// (see [`apply_to_run_configs_in`]): a derived command or environment entry is derived
/// only when re-applying settings with the same fallback reproduces it.
pub fn without_derived_in(config: &RunConfig, root: &Path, fallback: Option<&Path>, s: &Settings) -> RunConfig {
    let applied = |c: &RunConfig| {
        let mut c = c.clone();
        apply_to_run_configs_in(std::slice::from_mut(&mut c), root, fallback, s);
        c
    };
    let mut out = config.clone();
    out.extras.params.remove(DERIVED_RUBY_LAUNCHER);
    out.extras.params.remove(DERIVED_RUBY_PATH);
    if out.extras.target.as_deref() == run_target(&out, s) {
        out.extras.target = None;
    }
    // Until nothing changes: some entries are derived only once others are gone
    // (the virtualenv's `PATH` is added only without `VIRTUAL_ENV`). An entry derived before
    // the configuration's own choice (an npm script's Node interpreter) is derived too.
    while let Some(key) = out
        .env
        .iter()
        .find(|(key, value)| {
            // Settings choose the `JAVA_HOME` of a generated build-tool configuration, also when
            // a corrected setting no longer reproduces the value the model froze there (#2433).
            if key.as_str() == "JAVA_HOME" && java_home_is_derived(&out) {
                return true;
            }
            let mut probe = out.clone();
            probe.env.remove(*key);
            let mut plain = probe.clone();
            plain.extras.params.clear();
            applied(&probe).env.get(*key) == Some(*value) || applied(&plain).env.get(*key) == Some(*value)
        })
        .map(|(key, _)| key.clone())
    {
        out.env.remove(&key);
    }
    // Settings › Gradle's and the Kotlin compiler's arguments.
    if out.kind == "gradle" {
        let mut probe = out.clone();
        crate::kotlin_compiler::remove_gradle_args(&mut probe.args, root, s);
        if applied(&probe).args == applied(&out).args {
            out.args = probe.args;
        }
    }
    // Settings › Maven's options, which applying puts back ahead of the goals.
    if out.kind == "maven" {
        let options = maven_options(root, s);
        let mut probe = out.clone();
        let mut prefix = generated_maven_goal(&out).then(|| maven_goal_prefix(&out)).flatten();
        for group in maven_option_groups(&options) {
            if let Some(at) = probe.args.windows(group.len()).position(|w| w == group)
                && prefix.is_none_or(|limit| at + group.len() <= limit)
            {
                probe.args.drain(at..at + group.len());
                if let Some(limit) = &mut prefix {
                    *limit -= group.len();
                }
            }
        }
        if applied(&probe).args == out.args {
            out.args = probe.args;
        }
    }
    let path = Path::new(&config.command);
    // The interpreter chosen in the Python form stays the configuration's own, also while it is
    // the project interpreter: choosing another project interpreter later must not move it.
    let chosen = config.extras.params.get("interpreter").is_some_and(|i| *i == config.command);
    if path.is_absolute()
        && !chosen
        && let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned())
    {
        // Generated configurations name the bare program (`java`), also on Windows where the
        // derived path ends in `java.exe` (`flutter.bat`).
        let bare = name
            .len()
            .checked_sub(4)
            .filter(|&at| name[at..].eq_ignore_ascii_case(".exe") || name[at..].eq_ignore_ascii_case(".bat"))
            .map(|at| &name[..at]);
        for candidate in bare.into_iter().chain([name.as_str()]) {
            let mut probe = out.clone();
            probe.command = candidate.to_owned();
            if applied(&probe).command == config.command {
                out.command = candidate.to_owned();
                break;
            }
        }
    }
    out
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Command run in a new terminal to activate the project virtualenv
/// (Tools › Terminal › "Activate virtualenv"). `shell` must be the resolved PTY shell.
/// An IDE started from a shell with that environment active passes its variables on, but not the
/// prompt and functions, and a login shell or a profile may reset `PATH`: activate there too.
pub fn terminal_activation(root: &Path, s: &Settings, shell: &str) -> Option<String> {
    if !s.languages.python.activate_virtualenv {
        return None;
    }
    let python = python_interpreter(root, s)?;
    let name = shell.rsplit(['/', '\\']).next().unwrap_or(shell);
    let name = Path::new(name).file_stem().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let Some(venv) = venv_of(&python) else {
        return conda_activation(
            &python,
            &name,
            std::env::var_os("CONDA_EXE").map(PathBuf::from),
            crate::discover::conda_exe(),
        );
    };
    let script = |file: &str| venv.join(bin_dir()).join(file);
    let line = match name.as_str() {
        "fish" => format!("source {}", sh_quote(&script("activate.fish").to_string_lossy())),
        "csh" | "tcsh" => format!("source {}", sh_quote(&script("activate.csh").to_string_lossy())),
        "nu" => format!("overlay use {}", sh_quote(&script("activate.nu").to_string_lossy())),
        "pwsh" | "powershell" => format!("& '{}'", script("Activate.ps1").to_string_lossy().replace('\'', "''")),
        "cmd" => format!("\"{}\"", script("activate.bat").to_string_lossy()),
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "mksh" | "ash" => {
            format!("source {}", sh_quote(&script("activate").to_string_lossy()))
        }
        // Not a shell (e.g. `docker exec` in a terminal tab): type nothing.
        _ => return None,
    };
    let target = match name.as_str() {
        "fish" => "activate.fish",
        "csh" | "tcsh" => "activate.csh",
        "nu" => "activate.nu",
        "pwsh" | "powershell" => "Activate.ps1",
        "cmd" => "activate.bat",
        _ => "activate",
    };
    script(target).is_file().then_some(line)
}

/// The prefix of the conda environment `python` belongs to (it holds `conda-meta/`).
pub fn conda_env_prefix(python: &Path) -> Option<PathBuf> {
    crate::discover::conda_env_home(python).filter(|env| env.join("conda-meta").is_dir())
}

/// `conda activate <prefix>` for a conda interpreter, as PyCharm does for a Conda project
/// interpreter: conda envs have no activate script of their own, and the shells' conda hook
/// comes from the installation (the env itself for `base`, the parent of `envs/`, else
/// `CONDA_EXE` or the `conda` on PATH). `name` is the shell's lowercased file stem.
fn conda_activation(python: &Path, name: &str, conda_exe: Option<PathBuf>, on_path: Option<PathBuf>) -> Option<String> {
    let env = crate::discover::conda_env_home(python).filter(|env| env.join("conda-meta").is_dir())?;
    let is_base = |dir: &Path| dir.join("condabin").is_dir();
    // `<base>/bin/conda`, `<base>/condabin/conda[.bat]`, `<base>\Scripts\conda.exe`.
    let base_of = |exe: PathBuf| exe.parent()?.parent().map(Path::to_path_buf).filter(|b| is_base(b));
    let base = Some(env.clone())
        .filter(|e| is_base(e))
        .or_else(|| {
            env.parent()
                .filter(|p| p.file_name().is_some_and(|n| n == "envs"))?
                .parent()
                .map(Path::to_path_buf)
                .filter(|b| is_base(b))
        })
        .or_else(|| conda_exe.and_then(base_of))
        .or_else(|| on_path.and_then(base_of))?;
    let prefix = env.to_string_lossy();
    let conda = if cfg!(windows) { base.join("Scripts").join("conda.exe") } else { base.join("bin").join("conda") };
    let posix = |hook: &str| {
        conda.is_file().then(|| {
            format!(
                "eval \"$({} shell.{hook} hook)\" && conda activate {}",
                sh_quote(&conda.to_string_lossy()),
                sh_quote(&prefix)
            )
        })
    };
    match name {
        "cmd" => {
            let bat = base.join("condabin").join("conda.bat");
            bat.is_file().then(|| format!("call \"{}\" activate \"{prefix}\"", bat.display()))
        }
        "pwsh" | "powershell" => {
            let hook = base.join("shell").join("condabin").join("conda-hook.ps1");
            let quote = |s: &str| format!("'{}'", s.replace('\'', "''"));
            hook.is_file().then(|| format!("& {}; conda activate {}", quote(&hook.to_string_lossy()), quote(&prefix)))
        }
        "bash" => posix("bash"),
        "zsh" => posix("zsh"),
        "sh" | "dash" | "ksh" | "mksh" | "ash" => posix("posix"),
        "fish" => conda.is_file().then(|| {
            format!(
                "{} shell.fish hook | source; and conda activate {}",
                sh_quote(&conda.to_string_lossy()),
                sh_quote(&prefix)
            )
        }),
        _ => None,
    }
}

#[cfg(test)]
mod conda_activation_tests {
    use super::*;

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }

    /// A conda prefix with its interpreter where conda puts it on this OS.
    fn prefix(dir: &Path) -> PathBuf {
        std::fs::create_dir_all(dir.join("conda-meta")).unwrap();
        let python = if cfg!(windows) { dir.join("python.exe") } else { dir.join("bin").join("python") };
        touch(&python);
        python
    }

    #[test]
    fn conda_envs_activate_through_the_installations_shell_hooks() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("miniconda3");
        let base_python = prefix(&base);
        std::fs::create_dir_all(base.join("condabin")).unwrap();
        let conda = if cfg!(windows) { base.join("Scripts").join("conda.exe") } else { base.join("bin").join("conda") };
        touch(&conda);
        let bat = base.join("condabin").join("conda.bat");
        touch(&bat);
        let hook = base.join("shell").join("condabin").join("conda-hook.ps1");
        touch(&hook);
        let env = base.join("envs").join("agent-gateway");
        let python = prefix(&env);
        let q = |p: &Path| sh_quote(&p.to_string_lossy());

        assert_eq!(
            conda_activation(&python, "zsh", None, None).unwrap(),
            format!("eval \"$({} shell.zsh hook)\" && conda activate {}", q(&conda), q(&env))
        );
        assert_eq!(
            conda_activation(&python, "cmd", None, None).unwrap(),
            format!("call \"{}\" activate \"{}\"", bat.display(), env.display())
        );
        assert_eq!(
            conda_activation(&python, "powershell", None, None).unwrap(),
            format!("& '{}'; conda activate '{}'", hook.display(), env.display())
        );
        assert_eq!(
            conda_activation(&python, "fish", None, None).unwrap(),
            format!("{} shell.fish hook | source; and conda activate {}", q(&conda), q(&env))
        );
        assert_eq!(conda_activation(&python, "nu", None, None), None, "no conda hook for this shell");
        assert!(conda_activation(&base_python, "bash", None, None).unwrap().ends_with(&q(&base)), "base itself");

        // A `--prefix` env elsewhere finds the installation through CONDA_EXE or PATH.
        let elsewhere = tmp.path().join("project").join(".conda");
        let python = prefix(&elsewhere);
        assert_eq!(conda_activation(&python, "bash", None, None), None);
        let line = conda_activation(&python, "bash", Some(conda.clone()), None).unwrap();
        assert!(line.ends_with(&format!("conda activate {}", q(&elsewhere))), "{line}");
        assert!(conda_activation(&python, "cmd", None, Some(bat.clone())).is_some());

        // Not a conda prefix.
        let plain = tmp.path().join("python");
        touch(&plain.join("bin").join("python"));
        assert_eq!(conda_activation(&plain.join("bin").join("python"), "bash", Some(conda), None), None);
    }
}
