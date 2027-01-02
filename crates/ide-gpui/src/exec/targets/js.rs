//! JavaScript and TypeScript: package scripts, programs, the runtime of a TypeScript file, and the test runner of a package.

use super::*;

pub(super) fn js_is_test_file(rel: &str) -> bool {
    let rel = rel.replace('\\', "/");
    let name = rel.rsplit('/').next().unwrap_or(&rel);
    let stem = ["test", "spec", "cy", "test-d", "spec-d"].iter().any(|k| {
        name.split('.').rev().nth(1) == Some(*k)
            && matches!(name.rsplit('.').next(), Some("js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts"))
    });
    stem || rel.starts_with("__tests__/") || rel.contains("/__tests__/")
}

pub(super) fn is_package_json(rel: &str) -> bool {
    rel.rsplit(['/', '\\']).next() == Some("package.json")
}

/// The scripts of a `package.json`: (row of the key, script name), read from the text so the rows are the editor's.
pub fn package_scripts(text: &str) -> Vec<(u32, String)> {
    enum Open {
        Object { key_next: bool, scripts: bool },
        Array,
    }
    let mut out = Vec::new();
    let mut stack: Vec<Open> = Vec::new();
    let (mut row, mut key, mut scripts_next) = (0u32, None::<(u32, String)>, false);
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\n' => row += 1,
            '"' => {
                let (start, mut s) = (row, String::new());
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => s.extend(chars.next()),
                        '"' => break,
                        '\n' => row += 1,
                        c => s.push(c),
                    }
                }
                if let Some(Open::Object { key_next: true, .. }) = stack.last() {
                    key = Some((start, s));
                }
            }
            ':' => {
                if let (Some((at, name)), Some(Open::Object { key_next, scripts })) = (key.take(), stack.last_mut()) {
                    *key_next = false;
                    if *scripts {
                        out.push((at, name.clone()));
                    }
                    scripts_next = stack.len() == 1 && name == "scripts";
                }
            }
            '{' => stack.push(Open::Object { key_next: true, scripts: std::mem::take(&mut scripts_next) }),
            '[' => {
                scripts_next = false;
                stack.push(Open::Array);
            }
            '}' | ']' => {
                stack.pop();
            }
            ',' => {
                scripts_next = false;
                if let Some(Open::Object { key_next, .. }) = stack.last_mut() {
                    *key_next = true;
                }
            }
            _ => {}
        }
    }
    out
}

/// A JavaScript or TypeScript file that is not a test or a declaration file runs as a script (`Run 'index.ts'`,
/// `Run 'main.js'`). A `.tsx` file counts by its name here; [`script_in`] also asks that it has no JSX.
pub fn script(rel: &str) -> Option<Target> {
    let name = Path::new(rel).file_name()?.to_str()?;
    let ext = Path::new(rel).extension()?.to_str()?;
    let declaration = [".d.ts", ".d.mts", ".d.cts"].iter().any(|d| name.ends_with(d));
    (matches!(ext, "ts" | "mts" | "cts" | "tsx" | "js" | "mjs" | "cjs") && !declaration && !js_is_test_file(rel))
        .then(|| Target { row: 0, kind: Kind::Main, name: name.to_owned(), path: Vec::new() })
}

/// [`script`] for a file whose text is `text`: a `.tsx` file runs as a script only when it has no JSX. A Python file
/// runs too, or its tests do (see [`crate::lang::py::python::whole_file`]).
pub fn script_in(rel: &str, text: &str) -> Option<Target> {
    script(rel)
        .or_else(|| crate::lang::py::python::whole_file(rel, text))
        .filter(|_| !rel.ends_with(".tsx") || !has_jsx(text))
}

/// Whether `text` has a JSX element: a closing tag (`</div`, `</>`), a self-closing one (`/>`) or a fragment (`<>`).
/// Type arguments (`Array<T>`) and comparisons have none of these.
pub fn has_jsx(text: &str) -> bool {
    static JSX: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"</[A-Za-z>]|/>|<>").expect("a valid pattern"));
    text.lines().filter(|l| !l.trim_start().starts_with("//")).any(|l| JSX.is_match(l))
}

pub(super) fn is_script(t: &Target) -> bool {
    t.kind == Kind::Main && t.path.is_empty() && script(&t.name).is_some()
}

fn is_js(rel: &str) -> bool {
    matches!(Path::new(rel).extension().and_then(|e| e.to_str()), Some("js" | "mjs" | "cjs"))
}

/// How a TypeScript file runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TsRuntime {
    /// Node.js strips the types itself (23.6+, 22.18+).
    Node,
    /// Node.js 22.6-22.17 and 23.0-23.5: `--experimental-strip-types`.
    NodeFlag,
    /// The project's (or the PATH's) tsx or ts-node.
    Runner(std::path::PathBuf),
    /// Nothing that runs TypeScript was found: `npx tsx`.
    Npx,
}

/// `node`'s `--version` (`v22.23.5`), whether it strips types: natively, behind the flag, or not at all.
pub fn node_type_stripping(version: &str) -> Option<TsRuntime> {
    let mut parts = version.trim().trim_start_matches('v').split('.').map(|p| p.parse::<u32>().ok());
    let (major, minor) = (parts.next()??, parts.next()??);
    if major > 23 || (major == 23 && minor >= 6) || (major == 22 && minor >= 18) {
        Some(TsRuntime::Node)
    } else if (major == 22 && minor >= 6) || major == 23 {
        Some(TsRuntime::NodeFlag)
    } else {
        None
    }
}

/// Node.js with type stripping first, then tsx and ts-node, then `npx tsx`; a Node version that is unknown counts as one
/// that cannot strip types, and so does a file that needs more than stripping (`transform`, see [`needs_transform`]).
pub fn ts_runtime(
    node: Option<&str>,
    transform: bool,
    tsx: Option<std::path::PathBuf>,
    ts_node: Option<std::path::PathBuf>,
) -> TsRuntime {
    if let Some(strip) = node.filter(|_| !transform).and_then(node_type_stripping) {
        return strip;
    }
    match tsx.or(ts_node) {
        Some(runner) => TsRuntime::Runner(runner),
        None => TsRuntime::Npx,
    }
}

/// Whether `text` holds TypeScript that Node.js rejects when it only strips types: enums, namespaces and modules with a
/// body, parameter properties, `import x = require()` and `export =`.
pub fn needs_transform(text: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?m)^\s*(?:export\s+)?(?:(?:const\s+)?enum\s+[\w$]|(?:namespace|module)\s+[\w$.]+\s*\{",
            r"|import\s+[\w$]+\s*=\s*require\s*\()|^\s*export\s*=",
            r"|\bconstructor\s*\([^)]*\b(?:public|private|protected|readonly|override)\s+[\w$]",
        ))
        .expect("a valid pattern")
    });
    RE.is_match(text)
}

/// How long `node --version` may take (a version manager installing the version a project asks for) before the
/// version counts as unknown and `node` is stopped.
const NODE_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// A pending or finished version probe. A project interpreter change invalidates the previous result.
pub(super) struct NodeProbe {
    interpreter: Option<PathBuf>,
    version: Option<Option<String>>,
}

type NodeVersions = std::collections::HashMap<PathBuf, NodeProbe>;
static NODE_VERSIONS: LazyLock<std::sync::Mutex<NodeVersions>> = LazyLock::new(Default::default);

pub(super) fn node_versions() -> std::sync::MutexGuard<'static, NodeVersions> {
    NODE_VERSIONS.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `node --version` of the Node.js a script started in `dir` runs with: the one the launcher finds on that folder's
/// search path.
/// `None` when `node` did not answer in time: that is not an answer to remember.
pub(super) fn ask_node_version(dir: &Path, interpreter: Option<&Path>) -> Option<Option<String>> {
    // Run prepends the project SDK to PATH. In particular .nvmrc can select a Node
    // that still needs --experimental-strip-types even when the global Node does not.
    let mut settings = ide_core::settings::Settings::default();
    if let Some(path) = interpreter {
        settings.languages.node.interpreter = path.to_string_lossy().into_owned();
    }
    let Some(node) = ide_sdk::apply::node_dir(dir, &settings)
        .and_then(|bin| ide_core::process::find_executable("node", bin.as_os_str()))
        .or_else(|| ide_core::process::find_executable("node", &ide_core::tool_path::search_path_in(dir)))
    else {
        return Some(None);
    };
    probe_version(std::process::Command::new(node), dir, NODE_PROBE_TIMEOUT)
}

/// What `command --version` prints (`Some(None)` when it exits with an error), or `None` when it outlives `timeout`.
pub(super) fn probe_version(
    mut command: std::process::Command,
    dir: &Path,
    timeout: std::time::Duration,
) -> Option<Option<String>> {
    const NODE: ide_core::cli_process::CliTool =
        ide_core::cli_process::CliTool::new("node", ide_core::cli_process::Decoding::Utf8Lossy);
    command.arg("--version").current_dir(dir);
    let out = NODE.run(command, timeout, None).ok()?;
    Some(out.success.then(|| out.stdout.trim().to_owned()))
}

/// The Node.js version [`warm_node_version`] found for scripts started in `dir`: `None` until it answered,
/// `Some(None)` when there is no `node` there or it did not answer in time.
pub fn node_version_of(dir: &Path) -> Option<Option<String>> {
    node_versions().get(dir)?.version.clone()
}

pub(super) fn claim_node_version(dir: &Path, interpreter: Option<&Path>) -> bool {
    let mut versions = node_versions();
    if versions.get(dir).is_some_and(|probe| probe.interpreter.as_deref() == interpreter) {
        return false;
    }
    versions.insert(dir.to_path_buf(), NodeProbe { interpreter: interpreter.map(Path::to_owned), version: None });
    true
}

pub(super) fn record_node_version(dir: &Path, interpreter: Option<&Path>, version: Option<String>) {
    if let Some(probe) = node_versions().get_mut(dir)
        && probe.interpreter.as_deref() == interpreter
    {
        probe.version = Some(version);
    }
}

/// The project's configured Node.js, resolved against the project, once it is trusted; `None` while it is not: an
/// untrusted project's configured executable must not be run, even to ask for its version.
pub(crate) fn trusted_node_interpreter(backend: &crate::backend::Backend) -> Option<Option<PathBuf>> {
    let project = backend.local_project()?;
    project.is_trusted().then(|| {
        project.settings.read_effective(|s| ide_sdk::apply::setting_path(&project.root, &s.languages.node.interpreter))
    })
}

pub(crate) fn warm_project_node_version(dir: &Path, backend: &crate::backend::Backend) {
    if let Some(interpreter) = trusted_node_interpreter(backend) {
        warm_node_version_with(dir, interpreter);
    }
}

/// Probes a folder outside an open editor using its version manager or PATH.
pub fn warm_node_version(dir: &Path) {
    warm_node_version_with(dir, None);
}

/// Keep SDK discovery and the subprocess off the UI thread. Ignore a late reply for an old SDK.
fn warm_node_version_with(dir: &Path, interpreter: Option<PathBuf>) {
    if !claim_node_version(dir, interpreter.as_deref()) {
        return;
    }
    let dir = dir.to_path_buf();
    std::thread::spawn(move || {
        if let Some(version) = ask_node_version(&dir, interpreter.as_deref()) {
            record_node_version(&dir, interpreter.as_deref(), version);
        }
    });
}

/// Whether `config` is a generated TypeScript script that runs through `npx tsx`, which it may only have been given
/// because the Node.js version of its folder was not known when it was built. Decided by the configuration alone: the
/// version may arrive at any moment between building it and starting it.
pub fn awaits_node_version(config: &RunConfig) -> bool {
    config.id.starts_with("gutter:")
        && config.kind == "node"
        && config.command == "npx"
        && config.args.first().is_some_and(|a| a == "tsx")
}

/// [`script_config`] again with the Node.js version of the folder of `config` (see [`awaits_node_version`]), asked for
/// when it is not known yet. Blocks for the probe: call it off the UI thread. A probe that times out leaves `config`.
pub fn with_node_version(config: RunConfig, interpreter: Option<PathBuf>) -> RunConfig {
    let rebuilt = || {
        let package = config.cwd.as_ref()?.to_path_buf();
        let rel = config.id.strip_prefix("gutter:")?.strip_suffix(&format!(":{}", config.name))?;
        let version = match node_version_of(&package) {
            Some(version) => version,
            None => {
                claim_node_version(&package, interpreter.as_deref());
                let version = ask_node_version(&package, interpreter.as_deref())?;
                record_node_version(&package, interpreter.as_deref(), version.clone());
                version
            }
        };
        script_config_with(&script(rel)?, &package.join(config.args.last()?), rel, None, version)
    };
    if awaits_node_version(&config) { rebuilt().unwrap_or(config) } else { config }
}

/// The folder a TypeScript file at `rel` runs from: that of its nearest `package.json` in the project, else its own.
pub fn script_dir<'a>(file: &'a Path, rel: &str) -> Option<&'a Path> {
    let dir = file.parent()?;
    let depth = Path::new(rel).components().count();
    Some(file.ancestors().skip(1).take(depth).find(|d| d.join("package.json").is_file()).unwrap_or(dir))
}

/// Runs a JavaScript file with `node` and a TypeScript file from [`script_dir`] with the runtime of [`ts_runtime`]: the Node.js version known for that
/// folder (it never waits for [`warm_node_version`]), whether `text` (else the file's) needs more than stripping types,
/// and the project's tsx or ts-node (`node_modules/.bin`, as the platform names them).
pub fn script_config(target: &Target, file: &Path, rel: &str, text: Option<&str>) -> Option<RunConfig> {
    let node = node_version_of(script_dir(file, rel)?).flatten();
    script_config_with(target, file, rel, text, node)
}

fn script_config_with(
    target: &Target,
    file: &Path,
    rel: &str,
    text: Option<&str>,
    node: Option<String>,
) -> Option<RunConfig> {
    let package = script_dir(file, rel)?;
    let root = file.ancestors().nth(Path::new(rel).components().count())?;
    let mut arg = file.strip_prefix(package).ok()?.to_string_lossy().into_owned();
    // `node -demo.ts` reads an option.
    if arg.starts_with('-') {
        arg = format!("./{arg}");
    }
    let read;
    let text = match text {
        Some(text) => text,
        None => {
            read = std::fs::read_to_string(file).unwrap_or_default();
            &read
        }
    };
    let bin = |name: &str| ide_run::wrap::node_bin(name, package, root);
    // Node's type stripping does not take `.tsx` files.
    let node = node.filter(|_| !rel.ends_with(".tsx"));
    let runtime = if is_js(rel) {
        TsRuntime::Node
    } else {
        ts_runtime(node.as_deref(), needs_transform(text), bin("tsx"), bin("ts-node"))
    };
    let (command, args) = match runtime {
        TsRuntime::Node => ("node".to_owned(), vec![arg]),
        TsRuntime::NodeFlag => ("node".to_owned(), vec!["--experimental-strip-types".to_owned(), arg]),
        TsRuntime::Runner(path) => (path.to_string_lossy().into_owned(), vec![arg]),
        TsRuntime::Npx => ("npx".to_owned(), vec!["tsx".to_owned(), arg]),
    };
    Some(RunConfig {
        id: format!("gutter:{rel}:{}", target.name),
        name: target.name.clone(),
        kind: "node".into(),
        command,
        args,
        cwd: Some(package.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: Some("js-debug".into()),
        allow_parallel: false,
        extras: Default::default(),
    })
}

/// The test runner of a JavaScript or TypeScript test file: its own `node:test` import, else what its package names
/// (see [`package_runner`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsTestRunner {
    Vitest,
    Jest,
    NodeTest,
    Mocha,
    Jasmine,
    Playwright,
    Cypress,
    Bun,
}

impl JsTestRunner {
    pub(crate) fn named(name: &str) -> Option<Self> {
        let name = name.rsplit(['/', '\\']).next()?;
        match name.strip_suffix(".cmd").or_else(|| name.strip_suffix(".exe")).unwrap_or(name) {
            "vitest" => Some(Self::Vitest),
            "jest" => Some(Self::Jest),
            "mocha" | "_mocha" => Some(Self::Mocha),
            "jasmine" => Some(Self::Jasmine),
            "node-test" => Some(Self::NodeTest),
            "playwright" => Some(Self::Playwright),
            "cypress" => Some(Self::Cypress),
            _ => None,
        }
    }
}

fn command_runner(command: &str) -> Option<JsTestRunner> {
    let mut words = command.split_whitespace();
    let program = words
        .find(|t| !t.contains('=') && !matches!(*t, "cross-env" | "env" | "npx" | "pnpm" | "yarn" | "bunx" | "exec"))?;
    if matches!(program.rsplit('/').next(), Some("node" | "tsx")) {
        return words.take_while(|o| o.starts_with('-')).any(|o| o == "--test").then_some(JsTestRunner::NodeTest);
    }
    match JsTestRunner::named(program)? {
        // `playwright install`, `cypress open`: no run of the tests.
        JsTestRunner::Playwright if words.next() != Some("test") => None,
        JsTestRunner::Cypress if words.next() != Some("run") => None,
        runner => Some(runner),
    }
}

/// For the gutter even a compound script (`tsc && mocha`) identifies the package's runner.
pub(crate) fn script_runner(script: &str) -> Option<JsTestRunner> {
    script.split(['&', '|', ';', '\n', '\r']).find_map(command_runner)
}

/// The test runner a package declares: its `test` script, its dependencies, a `jest` key or the runner's config file
/// (Vitest also reads `vite.config.*` with a `test` section).
fn package_runner(dir: &Path) -> Option<JsTestRunner> {
    let json: serde_json::Value =
        std::fs::read_to_string(dir.join("package.json")).ok().and_then(|t| serde_json::from_str(&t).ok())?;
    if let Some(runner) = json["scripts"]["test"].as_str().and_then(script_runner) {
        return Some(runner);
    }
    let depends = |name: &str| ["dependencies", "devDependencies"].iter().any(|d| json[d].get(name).is_some());
    let names: Vec<String> = std::fs::read_dir(dir)
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    let config = |prefix: &str| names.iter().any(|n| n.starts_with(prefix));
    let vite_test = names.iter().filter(|n| n.starts_with("vite.config.")).any(|n| {
        std::fs::read_to_string(dir.join(n)).is_ok_and(|t| t.lines().any(|l| l.trim_start().starts_with("test:")))
    });
    if depends("vitest") || config("vitest.config.") || config("vitest.workspace.") || vite_test {
        Some(JsTestRunner::Vitest)
    } else if depends("jest") || json.get("jest").is_some() || config("jest.config.") {
        Some(JsTestRunner::Jest)
    } else if depends("mocha") || config(".mocharc") {
        Some(JsTestRunner::Mocha)
    } else if depends("jasmine") || dir.join("spec/support/jasmine.json").is_file() {
        Some(JsTestRunner::Jasmine)
    } else if config("playwright.config.") {
        Some(JsTestRunner::Playwright)
    } else if config("vite.config.") && dir.ancestors().any(|d| d.join("node_modules/.bin/vitest").is_file()) {
        Some(JsTestRunner::Vitest)
    } else {
        None
    }
}

/// The runner a test file names itself, whatever its package runs the other tests with: what it imports `test` from,
/// and Cypress by the name or the folder of its specs.
fn own_runner(file: &Path, text: &str) -> Option<JsTestRunner> {
    let imports = |module: &str| ['\'', '"'].iter().any(|q| text.contains(&format!("{q}{module}{q}")));
    let name = file.file_name()?.to_string_lossy();
    let cypress =
        name.contains(".cy.") || file.components().any(|c| c.as_os_str() == "cypress") && text.contains("cy.");
    if cypress {
        Some(JsTestRunner::Cypress)
    } else if imports("node:test") {
        Some(JsTestRunner::NodeTest)
    } else if imports("bun:test") {
        Some(JsTestRunner::Bun)
    } else if imports("vitest") {
        Some(JsTestRunner::Vitest)
    } else if imports("@playwright/test") || imports("playwright/test") {
        Some(JsTestRunner::Playwright)
    } else {
        None
    }
}

/// The configuration of `runner` in the folder, which reads it from where it is started.
fn configuration(dir: &Path, runner: JsTestRunner) -> Option<PathBuf> {
    let prefix = match runner {
        JsTestRunner::Playwright => "playwright.config.",
        JsTestRunner::Cypress => "cypress.config.",
        _ => return None,
    };
    let mut entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries.find(|e| e.file_name().to_string_lossy().starts_with(prefix)).map(|e| e.path())
}

/// Whether the Playwright configuration in `dir` looks for its tests in a folder of its own that holds `file`: the
/// test may take `test` from fixtures of the project instead of Playwright.
fn in_playwrights_folder(dir: &Path, file: &Path) -> bool {
    static FOLDER: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r#"\btestDir\s*:\s*["'`]([^"'`$]+)["'`]"#).expect("a valid pattern"));
    let Some(config) = configuration(dir, JsTestRunner::Playwright) else { return false };
    let text = std::fs::read_to_string(config).unwrap_or_default();
    let mut folders = FOLDER.captures_iter(&text).map(|m| m[1].trim_start_matches("./").trim_matches('/').to_owned());
    folders.any(|folder| !matches!(folder.as_str(), "" | ".") && file.starts_with(dir.join(folder)))
}

/// Where a JS/TS test runs and with what: a file that names its runner ([`own_runner`]) runs from the folder with the
/// runner's configuration, else from its package; otherwise the nearest package above it (inside the project) that
/// has a test runner, else the nearest package, else the project; the runner the package declares, else Vitest when
/// one is installed above the file, else Jest.
pub fn js_test_package(file: &Path, rel: &str) -> Option<(PathBuf, JsTestRunner)> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let depth = Path::new(rel).components().count();
    let above: Vec<&Path> = if ide_core::host_path::is_absolute(rel, file) {
        file.ancestors().skip(1).collect()
    } else {
        file.ancestors().skip(1).take(depth).collect()
    };
    if let Some(runner) = own_runner(file, &text) {
        let configured = above.iter().copied().find(|d| configuration(d, runner).is_some());
        let declares = |d: &&Path| runner == JsTestRunner::Vitest && package_runner(d) == Some(runner);
        let dir = configured.or_else(|| above.iter().copied().find(declares)).or_else(|| script_dir(file, rel))?;
        return Some((dir.to_path_buf(), runner));
    }
    if let Some(dir) = above.iter().find(|d| in_playwrights_folder(d, file)) {
        return Some((dir.to_path_buf(), JsTestRunner::Playwright));
    }
    let packages = above.iter().filter(|d| d.join("package.json").is_file());
    if let Some((dir, runner)) = packages.clone().find_map(|d| Some((*d, package_runner(d)?))) {
        return Some((dir.to_path_buf(), runner));
    }
    let dir = packages.copied().next().or(above.last().copied())?;
    let vitest = file.ancestors().any(|d| d.join("node_modules/.bin/vitest").is_file());
    Some((dir.to_path_buf(), if vitest { JsTestRunner::Vitest } else { JsTestRunner::Jest }))
}

/// The runner of a JS/TS test file at `file`, whatever the project's depth.
pub fn js_runner(file: &Path) -> Option<JsTestRunner> {
    js_test_package(file, &file.to_string_lossy()).map(|(_, runner)| runner)
}

/// The name filter of a test or suite: its full name (the describe chain and the name, joined by `separator`, a
/// pattern) as a regular expression, `test.each` placeholders (`%s`, `$name`, `$user.name`) matching anything.
pub fn js_name_pattern(target: &Target, separator: &str) -> String {
    static PLACEHOLDER: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"%[sdifjo#p]|\\\$\\\{[^}]*\\\}|\\\$\w+(?:\\\.\w+)*").expect("a valid pattern")
    });
    let names = target.path.iter().map(|name| crate::testing::testtree::escape_regex(name));
    let names = names.map(|name| PLACEHOLDER.replace_all(&name, ".*").into_owned());
    let pattern = names.collect::<Vec<_>>().join(separator);
    // A NUL can't be passed in an argument, nor a line break to npm's `.cmd` script on Windows.
    let pattern = pattern.chars().fold(String::new(), |mut out, c| {
        if c.is_control() {
            out.push_str(&format!("\\x{:02x}", c as u32))
        } else {
            out.push(c)
        }
        out
    });
    if target.kind == Kind::Suite { format!("^{pattern}") } else { format!("^{pattern}$") }
}

/// Playwright matches a test's project, file, describe chain, name and tags, joined by spaces.
fn playwright_pattern(target: &Target) -> String {
    let names = js_name_pattern(target, " ");
    let names = names.trim_start_matches('^').trim_end_matches('$');
    if target.kind == Kind::Suite { format!(" {names} ") } else { format!(" {names}( @.*)?$") }
}

/// A JS/TS test, suite or file, run from its package folder with the path relative to it. Vitest and Jest take the
/// test's name pattern as `-t` and run a suite's whole file; Vitest type test files (`*.test-d.ts`) run with `--typecheck`.
/// node:test, Mocha, Jasmine and Playwright select by name and report through the IDE's reporter (`jsrecords`);
/// Cypress runs the whole spec.
/// Debugged with js-debug, which attaches to the runner's workers.
pub(super) fn js_test_config(target: &Target, file: &Path, rel: &str) -> Option<RunConfig> {
    let (dir, runner) = js_test_package(file, rel)?;
    let path = file.strip_prefix(&dir).ok()?.to_string_lossy().replace('\\', "/");
    let name = file.file_name()?.to_string_lossy();
    let typecheck = name.contains(".test-d.") || name.contains(".spec-d.");
    let mut env = BTreeMap::new();
    let (command, args, test_runner) = match runner {
        JsTestRunner::NodeTest => {
            crate::lang::web::jsrecords::with_name_pattern(&mut env, &js_name_pattern(target, " "));
            ("node", vec!["--test".to_owned(), path], "node-test")
        }
        JsTestRunner::Mocha => {
            ("npx", vec!["mocha".to_owned(), path, "--grep".into(), js_name_pattern(target, " ")], "mocha")
        }
        JsTestRunner::Jasmine => {
            ("npx", vec!["jasmine".to_owned(), path, format!("--filter={}", js_name_pattern(target, " "))], "jasmine")
        }
        JsTestRunner::Playwright => {
            let mut args = vec!["playwright".to_owned(), "test".into(), path];
            if !target.path.is_empty() {
                args.extend(["-g".into(), playwright_pattern(target)]);
            }
            ("npx", args, "playwright")
        }
        // Cypress runs whole specs: it has no name filter of its own.
        JsTestRunner::Cypress => {
            let mut args = vec!["cypress".to_owned(), "run".into(), "--spec".into(), path];
            if crate::lang::web::cypress::is_component(&dir, &args[3]) {
                args.push("--component".into());
            }
            ("npx", args, "cypress")
        }
        JsTestRunner::Bun => {
            // Without `./` the path is a pattern for the names of files.
            ("bun", vec!["test".to_owned(), format!("./{path}"), "-t".into(), js_name_pattern(target, " ")], "bun")
        }
        JsTestRunner::Vitest | JsTestRunner::Jest => {
            let vitest = runner == JsTestRunner::Vitest;
            let mut args = if vitest { vec!["vitest".to_owned(), "run".into()] } else { vec!["jest".to_owned()] };
            if vitest && typecheck {
                args.push("--typecheck".into());
            }
            args.push(path);
            if target.kind == Kind::Test {
                // Vitest 5 joins the names by " > ", earlier versions and Jest by a space.
                let separator = if vitest { " (?:> )?" } else { " " };
                args.extend(["-t".into(), js_name_pattern(target, separator)]);
            }
            ("npx", args, if vitest { "vitest" } else { "jest" })
        }
    };
    let extras = ide_run::RunExtras { test_runner: Some(test_runner.to_owned()), ..Default::default() };
    let browser = runner == JsTestRunner::Cypress;
    Some(RunConfig {
        id: format!("gutter:{rel}:{}", target.name),
        name: format!("Test {}", target.name),
        kind: if runner == JsTestRunner::Bun {
            "bun"
        } else if browser {
            "cypress"
        } else {
            "node"
        }
        .into(),
        command: command.into(),
        args,
        cwd: Some(dir.into()),
        env,
        detected: false,
        is_test: true,
        // Cypress runs the tests in a browser of its own, and Bun is not Node.js: js-debug reaches neither.
        debug_adapter: (!browser && runner != JsTestRunner::Bun).then(|| "js-debug".into()),
        allow_parallel: false,
        extras,
    })
}

/// A `package.json` script the way run detection names it (`ide-run` `push_scripts`): `npm:<script>` at the
/// project root, `npm:<folder>:<script>` below it, `npm:<member>:<script>` in a workspace member, so a detected
/// configuration and its gutter run are the same configuration. `rel` is the file's path inside the project.
pub(super) fn npm_script_config(target: &Target, file: &Path, rel: &str) -> Option<RunConfig> {
    let dir = file.parent()?;
    let depth = Path::new(rel).components().count();
    let root = if ide_core::host_path::is_absolute(rel, file) { dir } else { file.ancestors().nth(depth)? };
    let folder = dir.strip_prefix(root).ok()?;
    let pm = ide_core::project_roots::package_manager(dir);
    let prefix = if folder.as_os_str().is_empty() {
        None
    } else {
        let label = ide_core::ipc_path::to_ipc(folder);
        // A workspace member is named after its package, prefixed by its workspace's folder below the root.
        let workspace = dir
            .ancestors()
            .skip(1)
            .take_while(|d| d.starts_with(root))
            .find(|d| ide_core::project_roots::node_workspace_members(d).iter().any(|m| m == dir));
        Some(match workspace {
            Some(ws) => {
                let name = std::fs::read(file)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                    .and_then(|v| v.get("name")?.as_str().map(str::to_owned))
                    .unwrap_or(label);
                match ws.strip_prefix(root).ok().filter(|w| !w.as_os_str().is_empty()) {
                    Some(w) => format!("{}:{name}", ide_core::ipc_path::to_ipc(w)),
                    None => name,
                }
            }
            None => label,
        })
    };
    let script = &target.name;
    let (id, name) = match &prefix {
        Some(p) => (format!("npm:{p}:{script}"), format!("{p}: {pm} run {script}")),
        None => (format!("npm:{script}"), format!("{pm} run {script}")),
    };
    let cwd = (!folder.as_os_str().is_empty()).then(|| folder.to_path_buf());
    let extras = ide_run::RunExtras { module: cwd.as_deref().map(ide_core::ipc_path::to_ipc), ..Default::default() };
    Some(RunConfig {
        id,
        name,
        kind: "npm".into(),
        command: pm.into(),
        args: vec!["run".into(), script.clone()],
        cwd: cwd.map(Into::into),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: Some("js-debug".into()),
        allow_parallel: false,
        extras,
    })
}
