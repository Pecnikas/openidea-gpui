//! Run targets of a file for the gutter play icons, found with line patterns.

mod js;
mod kotlin;
mod native;
mod ruby;
mod rust;

pub use ide_sdk::cargo::root_package;
pub use js::{
    JsTestRunner, TsRuntime, awaits_node_version, has_jsx, js_name_pattern, js_runner, js_test_package,
    needs_transform, node_type_stripping, node_version_of, package_scripts, script, script_config, script_dir,
    script_in, ts_runtime, warm_node_version, with_node_version,
};
use js::{is_package_json, is_script, js_is_test_file, js_test_config, npm_script_config};
pub(crate) use js::{script_runner, trusted_node_interpreter, warm_project_node_version};
use kotlin::{build_root, gradle_test_task, has_build, kotest, kotlin_file_config};
pub(crate) use kotlin::{file_class, nearest_wrapper};
pub use kotlin::{kotest_filter, kotlin_main_runs_nothing, with_project_jdk};
use native::{cpp, gleam};
pub use native::{gleam_config, is_gleam, is_native, native_config, native_owner, single_file_config};
use ruby::{is_rake_file, is_rake_target, rake, rspec, ruby_config, ruby_shebang};
use rust::{by_folder, code_only, loose_config, rust};
pub use rust::{
    is_loose, loose_whole, nextest, rustc_config, takes_cargo_options, with_cargo_options, with_project_cargo_options,
    with_run_options, with_rust_test_runner,
};

use ide_run::RunConfig;
use regex::Regex;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Main,
    Test,
    Suite,
    /// A request of an `.http` file: the HTTP client sends it.
    Http,
    /// Rust: a `#[bench]` function or a criterion benchmark (`path` its filter), or a whole bench target (no path).
    Bench,
    /// Rust: a code block of a `///` comment; `path` holds its name in rustdoc's output.
    Doctest,
    /// Go: a `//go:generate` directive; its name is the directive's source line.
    Generate,
    /// Docker Compose: `docker compose up` of the service `name`, or of every service when `name` is empty.
    Compose,
    /// A `package.json` script, run with the package manager.
    Script,
    /// A Makefile rule; `name` holds its goals, separated by spaces when the rule has several.
    Make,
    /// A recipe of a justfile.
    Just,
    /// The first block of a Terraform or OpenTofu file; `name` is the command to run in its folder.
    Terraform,
    /// What a build file declares (`buildtargets`): a binary, a command, a task.
    Entry,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub row: u32,
    pub kind: Kind,
    pub name: String,
    /// Rust: the module path of the test.
    pub path: Vec<String>,
}

/// Files above this size are not scanned (generated or minified).
pub const MAX_SCAN: usize = 400_000;

pub(crate) fn ident(rest: &str) -> Option<&str> {
    let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

/// Go: tests, benchmarks, fuzz targets, examples and their subtests in `_test.go` files, `main`, and
/// `//go:generate` directives.
fn go(text: &str, rel: &str) -> Vec<Target> {
    let test_file = rel.ends_with("_test.go");
    crate::lang::go::gotargets::targets(text).into_iter().filter(|t| t.kind != Kind::Test || test_file).collect()
}

pub(crate) fn indent_of(line: &str) -> usize {
    line.chars().take_while(|c| c.is_whitespace()).map(|c| if c == '\t' { 4 } else { 1 }).sum()
}

/// A file in a `test/` or `spec/` folder: where `node --test` and Mocha (`test/`) and Jasmine (`spec/`) look for tests
/// whatever a file's name. Files there without test calls have no targets.
fn in_test_folder(rel: &str) -> bool {
    let mut folders = rel.split('/').rev().skip(1);
    folders.any(|f| matches!(f, "test" | "spec"))
}

fn php(text: &str) -> Vec<Target> {
    // Classes go by their full name, as the results name them.
    let namespace = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("namespace "))
        .map(|n| n.trim_end_matches([';', '{', ' ']))
        .filter(|n| !n.is_empty());
    let tests = ide_host::mcp::phpunit_tests(text).into_iter();
    tests
        .map(|(row, class, method)| {
            let full = namespace.map_or_else(|| class.clone(), |n| format!("{n}\\{class}"));
            match method {
                Some(m) => Target { row, kind: Kind::Test, name: format!("{class}::{m}"), path: vec![full, m] },
                None => Target { row, kind: Kind::Suite, name: class, path: vec![full] },
            }
        })
        .collect()
}

/// Whether run icons are looked for in files like `path`; also scripts without an extension in `bin/` or `exe/`
/// (a Ruby shebang gives them a Run icon).
pub fn has_language(path: &Path) -> bool {
    let name = path.to_string_lossy();
    if is_rake_file(&name)
        || is_package_json(&name)
        || crate::lang::config::makefile::is_makefile(&name)
        || crate::lang::config::justfile::is_justfile(&name)
        || is_native(path)
        || is_gleam(path)
        || ide_buildfiles::compose::is_yaml(path)
        || crate::lang::config::terraform::is_terraform(&name)
        || crate::exec::buildtargets::has_targets(&name)
    {
        return true;
    }
    if path.extension().is_none() {
        return path.parent().and_then(|d| d.file_name()).is_some_and(|d| d == "bin" || d == "exe");
    }
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some(
            "rs" | "go"
                | "py"
                | "js"
                | "jsx"
                | "ts"
                | "tsx"
                | "mjs"
                | "cjs"
                | "mts"
                | "cts"
                | "php"
                | "rb"
                | "java"
                | "groovy"
                | "scala"
                | "kt"
                | "kts"
                | "cs"
                | "http"
                | "rest"
                | "swift"
                | "dart"
        )
    )
}

/// One play icon per request of an `.http` file, on its request line.
fn http(text: &str) -> Vec<Target> {
    ide_http::parse::requests(text)
        .unwrap_or_default()
        .into_iter()
        .map(|r| Target {
            row: r.line,
            kind: Kind::Http,
            name: r.name.unwrap_or_else(|| format!("{} {}", r.method, r.url)),
            path: Vec::new(),
        })
        .collect()
}

/// Compose Up on `services:` and on each service of a Docker Compose file.
fn compose(rel: &str, text: &str) -> Vec<Target> {
    if !ide_buildfiles::compose::is_compose(Path::new(rel), text) {
        return Vec::new();
    }
    ide_buildfiles::compose::targets(text)
        .into_iter()
        .map(|t| Target { row: t.row, kind: Kind::Compose, name: t.service.unwrap_or_default(), path: Vec::new() })
        .collect()
}

/// `rel` with `/` separators: the layouts targets are found by are written with them, also on Windows.
pub(crate) fn slashes(rel: &str) -> std::borrow::Cow<'_, str> {
    if rel.contains('\\') { rel.replace('\\', "/").into() } else { rel.into() }
}

/// [`find`] for the file at `file`: a Rust file no Cargo package owns runs on its own, so it has a `main` target and
/// tests without a module prefix, and no doctests or benchmarks (only Cargo runs those).
pub fn find_at(file: &Path, rel: &str, text: &str) -> Vec<Target> {
    find_as(rel, text, file.extension().is_some_and(|e| e == "rs") && is_loose(file))
}

/// [`find_at`] where `loose` (from [`is_loose`], which reads the disk) is already known.
pub fn find_as(rel: &str, text: &str, loose: bool) -> Vec<Target> {
    if loose && text.len() <= MAX_SCAN {
        let mut found = rust(text, &slashes(rel), true);
        found.retain(|t| !matches!(t.kind, Kind::Bench | Kind::Doctest));
        return found;
    }
    find(rel, text)
}

/// The targets of `text`, a file at `rel` (relative to the project); empty for languages without any.
pub fn find(rel: &str, text: &str) -> Vec<Target> {
    if text.len() > MAX_SCAN {
        return Vec::new();
    }
    let rel = &*slashes(rel);
    if is_rake_file(rel) {
        return rake(text);
    }
    if is_package_json(rel) {
        return package_scripts(text)
            .into_iter()
            .map(|(row, name)| Target { row, kind: Kind::Script, name, path: Vec::new() })
            .collect();
    }
    if crate::lang::config::makefile::is_makefile(rel) {
        return crate::lang::config::makefile::rules(text)
            .into_iter()
            .map(|(row, name)| Target { row, kind: Kind::Make, name, path: Vec::new() })
            .collect();
    }
    if crate::lang::config::justfile::is_justfile(rel) {
        return crate::lang::config::justfile::targets(text);
    }
    if ide_buildfiles::compose::is_yaml(Path::new(rel)) {
        return compose(rel, text);
    }
    if crate::lang::config::terraform::is_terraform(rel) {
        return crate::lang::config::terraform::targets(text);
    }
    if crate::exec::buildtargets::has_targets(rel) {
        return crate::exec::buildtargets::targets(rel, text);
    }
    match Path::new(rel).extension().and_then(|e| e.to_str()) {
        Some("rs") => rust(text, rel, false),
        Some("go") => go(text, rel),
        Some("py") => crate::lang::py::python::targets(text),
        Some("js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts")
            if js_is_test_file(rel) || in_test_folder(rel) =>
        {
            crate::lang::web::jstargets::targets(text)
        }
        Some("php") if rel.ends_with("Test.php") || rel.starts_with("test") || rel.contains("/test") => php(text),
        Some("rb") if rel.ends_with("_spec.rb") => rspec(text),
        Some("rb")
            if rel.ends_with("_test.rb")
                || rel.contains("test_")
                || rel.starts_with("test")
                || rel.contains("/test") =>
        {
            crate::lang::ruby::minitest::targets(text)
        }
        Some("rb") | None if ruby_shebang(text) => {
            vec![Target { row: 0, kind: Kind::Main, name: "main".into(), path: Vec::new() }]
        }
        Some("java") => crate::lang::jvm::jvmtargets::targets(text, false),
        Some("scala") => crate::lang::jvm::scala::targets(text),
        Some("groovy") => {
            let mut found = crate::lang::jvm::spock::targets(text);
            let rows: Vec<u32> = found.iter().map(|t| t.row).collect();
            let junit = crate::lang::jvm::jvmtargets::targets(text, false)
                .into_iter()
                .filter(|t| t.kind != Kind::Main && !rows.contains(&t.row));
            found.extend(junit);
            found.sort_by_key(|t| t.row);
            found
        }
        Some("kt") if text.contains("io.kotest") => {
            let mut found = kotest(text);
            let rows: Vec<u32> = found.iter().map(|t| t.row).collect();
            found.extend(
                crate::lang::jvm::jvmtargets::targets(text, true).into_iter().filter(|t| !rows.contains(&t.row)),
            );
            found.sort_by_key(|t| t.row);
            found
        }
        // A `main` in a script is no entry point: the script itself runs.
        Some("kts") => {
            let name = rel.rsplit('/').next().unwrap_or(rel).to_owned();
            let main = Target { row: 0, kind: Kind::Main, name, path: Vec::new() };
            std::iter::once(main)
                .chain(crate::lang::jvm::jvmtargets::targets(text, true).into_iter().filter(|t| t.kind != Kind::Main))
                .collect()
        }
        Some("kt") => crate::lang::jvm::jvmtargets::targets(text, true),
        Some("cs") => crate::lang::dotnet::csharptargets::targets(text),
        Some("http" | "rest") => http(text),
        Some("gleam") => gleam(text, rel),
        Some("swift") => crate::lang::native::swift::targets(text, rel),
        Some("dart") => crate::lang::mobile::flutter::darttargets::targets(text, rel),
        Some("c" | "cc" | "cpp" | "cxx" | "c++") => cpp(text),
        _ => Vec::new(),
    }
}

pub fn label(t: &Target) -> String {
    match t.kind {
        Kind::Main if is_script(t) || is_rake_target(t) || t.name != "main" => t.name.clone(),
        Kind::Main => "main".into(),
        Kind::Generate => "go generate".into(),
        Kind::Compose if t.name.is_empty() => "All Services".into(),
        _ => t.name.clone(),
    }
}

pub fn title(t: &Target) -> String {
    if is_rake_target(t) {
        return format!("Run 'rake {}'", t.name);
    }
    match t.kind {
        Kind::Main if is_script(t) || t.name != "main" => format!("Run '{}'", t.name),
        Kind::Main => "Run 'main'".into(),
        Kind::Generate => "Run 'go generate'".into(),
        Kind::Suite => format!("Run tests of '{}'", t.name),
        Kind::Test | Kind::Http | Kind::Script | Kind::Make | Kind::Just | Kind::Terraform | Kind::Entry => {
            format!("Run '{}'", t.name)
        }
        Kind::Bench if t.path.is_empty() => format!("Run benchmarks of '{}'", t.name),
        Kind::Bench => format!("Run benchmark '{}'", t.name),
        Kind::Doctest => format!("Run doctest '{}'", t.name),
        Kind::Compose => ide_buildfiles::compose::title(Some(t.name.as_str()).filter(|n| !n.is_empty())),
    }
}

/// Whether the target can be debugged: rustdoc builds and runs a doctest itself, and `go generate` runs commands, without
/// an executable to debug.
pub fn debuggable(t: &Target) -> bool {
    !matches!(t.kind, Kind::Doctest | Kind::Generate | Kind::Compose | Kind::Make | Kind::Just | Kind::Terraform)
}

/// Whether the gutter offers Debug: the target has an executable and `config` names a debugger or runs on the JVM agent.
pub fn can_debug(t: &Target, config: &RunConfig) -> bool {
    debuggable(t)
        && (config.debug_adapter.is_some()
            || crate::lang::jvm::jvmagent::debuggable(config)
            || crate::lang::jvm::java::javarun::needs_resolve(config))
}

/// An Application configuration for the class of a `main`: the module's classpath is resolved at launch.
fn main_config(target: &Target, file: &Path, project: &Path, module_dir: &Path) -> Option<RunConfig> {
    let class = if target.path.len() > 1 {
        file_class(&target.path[0], file, None)?
    } else {
        target.path.first().filter(|c| !c.is_empty())?.clone()
    };
    let module = module_dir.strip_prefix(project).ok()?.to_string_lossy().into_owned();
    let name = class.rsplit('.').next().unwrap_or(&class).to_owned();
    let extras = ide_run::RunExtras { module: Some(module.clone()), ..Default::default() };
    Some(RunConfig {
        id: format!("application:{module}:{class}"),
        name,
        kind: "application".into(),
        command: "java".into(),
        args: vec!["-cp".into(), crate::exec::runtypes::CLASSPATH.into(), class],
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras,
    })
}

/// The configuration that runs `target`; `file` is the absolute path, `rel` the one inside the project.
pub fn config(target: &Target, file: &Path, rel: &str) -> Option<RunConfig> {
    config_in(target, file, rel, None)
}

/// A run point of a file as an MCP client sees it: its 0-based row and what it starts.
pub struct RunPoint {
    pub row: u32,
    pub name: String,
    pub config: RunConfig,
}

/// The run points of `text`, or the one enclosing the 0-based row `at`: the test method or `main` around it, else its
/// class.
pub fn run_points(file: &Path, rel: &str, text: &str, at: Option<u32>) -> Vec<RunPoint> {
    let found = find_at(file, rel, text);
    let point =
        |t: &Target| Some(RunPoint { row: t.row, name: t.name.clone(), config: config_in(t, file, rel, Some(text))? });
    let Some(at) = at else { return found.iter().filter_map(point).collect() };
    let lines: Vec<&str> = text.lines().collect();
    // An annotation belongs to the declaration under it.
    let below = lines.iter().skip(at as usize).take_while(|l| l.trim_start().starts_with('@')).count() as u32;
    let row = match found.iter().any(|t| t.row == at) {
        true => at,
        false => at + below,
    };
    let encloses = |t: &&Target| t.row <= row && row <= block_end(&lines, t.row);
    found.iter().rev().find(encloses).and_then(point).into_iter().collect()
}

/// The last row of the declaration at `row`: where its braces close, or its expression body ends.
fn block_end(lines: &[&str], row: u32) -> u32 {
    let (mut depth, mut opened) = (0i32, false);
    for (n, line) in lines.iter().enumerate().skip(row as usize) {
        for c in code_only(line).chars() {
            match c {
                '{' => (depth, opened) = (depth + 1, true),
                '}' => depth -= 1,
                _ => {}
            }
            if opened && depth == 0 {
                return n as u32;
            }
        }
        if !opened && depth < 0 {
            return row;
        }
    }
    if opened { lines.len() as u32 } else { row }
}

/// [`config`] where a Python file's classification, and what a TypeScript script needs to run, read `text` (the open
/// buffer) instead of the saved file.
pub fn config_in(target: &Target, file: &Path, rel: &str, text: Option<&str>) -> Option<RunConfig> {
    let rel = &*slashes(rel);
    if target.kind == Kind::Generate {
        let saved = text.is_none().then(|| std::fs::read_to_string(file).ok()).flatten();
        let directives = match text.or(saved.as_deref()) {
            Some(text) => crate::lang::go::golang::directive_run(text, target.row as usize, &target.name)?,
            None => vec![target.name.as_str()],
        };
        return crate::lang::go::golang::generate(file, crate::lang::go::golang::Scope::File, &directives);
    }
    if target.kind == Kind::Script {
        return npm_script_config(target, file, rel);
    }
    if target.kind == Kind::Make {
        return crate::lang::config::makefile::config(target.name.split(' ').next()?, file, rel);
    }
    if target.kind == Kind::Just {
        return crate::lang::config::justfile::config(&target.name, file, rel);
    }
    if target.kind == Kind::Terraform {
        return crate::lang::config::terraform::config(target, file, rel);
    }
    if target.kind == Kind::Entry {
        return crate::exec::buildtargets::config(target, file, rel);
    }
    if target.kind == Kind::Compose {
        return ide_buildfiles::compose::config(file, rel, Some(target.name.as_str()).filter(|n| !n.is_empty()));
    }
    let dir = file.parent()?;
    if rel.ends_with(".swift") {
        return crate::lang::native::swift::config(target, file, rel);
    }
    if rel.ends_with(".dart") {
        return crate::lang::mobile::flutter::darttargets::config(target, file, rel, text);
    }
    let mut command_override = None::<String>;
    let mut env = std::collections::BTreeMap::new();
    let mut own_root = None::<PathBuf>;
    let mut sbt = None;
    if rel.ends_with(".scala") {
        let saved = text.is_none().then(|| std::fs::read_to_string(file).ok()).flatten();
        let text = text.or(saved.as_deref())?;
        sbt = crate::lang::jvm::scala::sbt_run(target, file, rel, text).transpose().ok()?;
        if sbt.is_none() && !crate::lang::jvm::scala::selectable(target, text) {
            return None;
        }
    }
    let (kind, command, args, test, cwd): (&str, &str, Vec<String>, bool, Option<&Path>) =
        match Path::new(rel).extension().map_or(Some(""), |e| e.to_str())? {
            "rs" if is_loose(file) => return loose_config(target, file, rel),
            "rs" => match target.kind {
                Kind::Main => ("cargo", "cargo", vec!["run".to_owned()], false, None),
                Kind::Suite => {
                    ("cargo", "cargo", vec!["test".into(), "--".into(), target.path.join("::") + "::"], true, None)
                }
                Kind::Test | Kind::Generate => (
                    "cargo",
                    "cargo",
                    vec!["test".into(), "--".into(), target.path.join("::"), "--exact".into()],
                    true,
                    None,
                ),
                Kind::Http | Kind::Compose | Kind::Script | Kind::Make | Kind::Just | Kind::Terraform | Kind::Entry => {
                    return None;
                }
                Kind::Bench => {
                    let mut args = vec!["bench".to_owned()];
                    if !target.path.is_empty() {
                        args.extend(["--".into(), target.path.join("::"), "--exact".into()]);
                    }
                    ("cargo", "cargo", args, true, None)
                }
                // rustdoc splits its test arguments at whitespace: the doctest's item (`price` of `price (line 5)`)
                // is the one word that selects it; a crate-level doctest goes by its file.
                Kind::Doctest => {
                    let item = target.name.split(" (line").next().unwrap_or("").trim();
                    let filter = if item.is_empty() || item.contains(char::is_whitespace) {
                        Path::new(rel).file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())
                    } else {
                        item.to_owned()
                    };
                    let args = vec!["test".into(), "--doc".into(), "--".into(), filter];
                    ("cargo", "cargo", args, true, None)
                }
            },
            "go" => match target.kind {
                Kind::Main => ("go", "go", vec!["run".into(), ".".into()], false, Some(dir)),
                _ => {
                    let args = [vec!["test".to_owned()], crate::lang::go::gotargets::selection(target)].concat();
                    ("go", "go", args, true, Some(dir))
                }
            },
            "py" => {
                let text = text.map_or_else(|| std::fs::read_to_string(file).unwrap_or_default(), str::to_owned);
                return crate::lang::py::python::target_config(target, file, rel, &text);
            }
            "ts" | "mts" | "cts" | "tsx" | "js" | "mjs" | "cjs" if is_script(target) => {
                return script_config(target, file, rel, text);
            }
            "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts" => return js_test_config(target, file, rel),
            "php" => {
                // PHPUnit reads its options up to the first path.
                let mut args = vec!["vendor/bin/phpunit".to_owned()];
                if target.kind == Kind::Test {
                    args.extend([
                        "--filter".into(),
                        crate::lang::php::phptests::method_filter(&target.path[0], &target.path[1]),
                    ]);
                }
                args.push(rel.to_owned());
                ("phpunit", "php", args, true, None)
            }
            "rb" | "" | "rake" => {
                let (kind, command, args, test, root) = ruby_config(target, file, rel)?;
                own_root = Some(root);
                command_override = Some(command);
                (kind, "ruby", args, test, None)
            }
            "scala" if sbt.is_some() => {
                let (root, task) = sbt?;
                command_override = Some(ide_build::sbt::launcher(&root));
                own_root = Some(root);
                ("sbt", "sbt", vec![task], true, None)
            }
            "java" | "groovy" | "scala" | "kt" | "kts" => {
                let Some(root) = build_root(file) else {
                    let standalone = !rel.ends_with(".java")
                        && !rel.ends_with(".gradle.kts")
                        && target.kind == Kind::Main
                        && !has_build(file);
                    return if standalone { kotlin_file_config(target, file, rel, text) } else { None };
                };
                let class = target.path.first()?;
                // A Kotest spec runs as a class; Kotest itself picks the tests from `kotest_filter_*`. A JUnit class
                // beside a spec in the same file stays a JUnit one.
                let source = rel.ends_with(".kt").then(|| std::fs::read_to_string(file).ok()).flatten();
                let spec = source.is_some_and(|t| {
                    t.contains("io.kotest") && kotest(&t).iter().any(|k| k.path.first() == Some(class))
                });
                if spec {
                    env.insert("kotest_filter_specs".to_owned(), class.clone());
                    if target.path.len() > 1 {
                        env.insert("kotest_filter_tests".to_owned(), kotest_filter(&target.path[1..]));
                    }
                }
                let selector = |separator: char, filter: fn(&str) -> String| match target.kind {
                    Kind::Test if !spec => format!("{class}{separator}{}", filter(&target.path[1])),
                    _ => class.clone(),
                };
                let project = if ide_core::host_path::is_absolute(rel, file) {
                    // The caller knows no project folder: the top of the build is the best guess.
                    let top = |d: &&Path| crate::lang::jvm::build::is_gradle_root(d);
                    file.ancestors().filter(top).last().unwrap_or(root)
                } else {
                    file.ancestors().nth(Path::new(rel).components().count()).unwrap_or(root)
                };
                if target.kind == Kind::Main {
                    return main_config(target, file, project, root);
                }
                if root.join("pom.xml").exists() {
                    // The nearest mvnw inside the project; the host swaps in the configured Maven (`apply.rs`).
                    command_override = nearest_wrapper(file, project, root, "mvnw");
                    (
                        "maven",
                        "mvn",
                        vec!["test".into(), format!("-Dtest={}", selector('#', crate::lang::jvm::spock::maven_filter))],
                        true,
                        Some(root),
                    )
                } else {
                    // The build is the nearest settings.gradle* above the file, the wrapper the nearest
                    // gradlew at or above it inside the project; the module's own task runs from the build.
                    let build = file
                        .ancestors()
                        .take_while(|d| d.starts_with(project))
                        .find(|d| crate::lang::jvm::build::is_gradle_root(d))
                        .unwrap_or(root);
                    command_override = nearest_wrapper(file, project, build, "gradlew");
                    let module: String = root
                        .strip_prefix(build)
                        .map(|m| m.components().map(|c| format!(":{}", c.as_os_str().to_string_lossy())).collect())
                        .unwrap_or_default();
                    let test = gradle_test_task(root, file).unwrap_or_else(|| "test".into());
                    let task = if module.is_empty() { test } else { format!("{module}:{test}") };
                    (
                        "gradle",
                        "gradle",
                        vec![task, "--tests".into(), selector('.', crate::lang::jvm::spock::gradle_filter)],
                        true,
                        Some(build),
                    )
                }
            }
            "cs" => {
                let class = target.path.first()?;
                let root = file.ancestors().nth(Path::new(rel).components().count());
                if let Some(config) = root.and_then(|r| crate::exec::run::unity::test_config(r, file, &target.path)) {
                    let (id, name) = (format!("gutter:{rel}:{}", target.name), format!("Test {}", target.name));
                    return Some(RunConfig { id, name, ..config });
                }
                let filter = match target.kind {
                    Kind::Test => format!("FullyQualifiedName={class}.{}", target.path[1]),
                    _ => format!("FullyQualifiedName~{class}"),
                };
                ("dotnet", "dotnet", vec!["test".into(), "--filter".into(), filter], true, Some(dir))
            }
            _ => return None,
        };
    let mut args = args;
    if kind == "cargo" {
        let mut above = file.ancestors().skip(1).take(Path::new(rel).components().count());
        let owner = above.find_map(|dir| Some((dir, root_package(dir)?)));
        let selected = match owner.as_ref().and_then(|(dir, _)| file.strip_prefix(dir).ok()) {
            Some(_) if target.kind == Kind::Doctest => None,
            Some(own) => ide_buildfiles::cargotargets::of_file(owner.as_ref()?.0, &slashes(&own.to_string_lossy()))
                .or_else(|| by_folder(file, rel, target.kind)),
            // No manifest on disk: the folder's name says it.
            None => by_folder(file, rel, target.kind),
        };
        let mut select: Vec<String> = Vec::new();
        if let Some((_, package)) = &owner {
            select.extend(["-p".to_owned(), package.clone()]);
        }
        if let Some(selected) = selected {
            select.extend(selected.args);
            if !selected.features.is_empty() {
                select.extend(["--features".to_owned(), selected.features.join(",")]);
            }
        }
        args.splice(1..1, select);
    }
    Some(RunConfig {
        id: format!("gutter:{rel}:{}", target.name),
        name: format!("{} {}", if test { "Test" } else { "Run" }, target.name),
        kind: kind.into(),
        command: command_override.unwrap_or_else(|| command.into()),
        args,
        cwd: own_root.or_else(|| cwd.map(Path::to_path_buf)).map(Into::into),
        env,
        detected: false,
        is_test: test,
        debug_adapter: match kind {
            "go" => Some("delve".to_owned()),
            "cargo" => Some("codelldb".to_owned()),
            "dotnet" => Some("netcoredbg".to_owned()),
            "ruby" | "rake" | "rspec" => Some("rdbg".to_owned()),
            _ => None,
        },
        allow_parallel: false,
        extras: Default::default(),
    })
}

#[cfg(test)]
mod tests;
