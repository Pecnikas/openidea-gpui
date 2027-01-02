//! The test results tree of a run. The parser of each framework turns output lines into [`Event`]s, on the host thread
//! that delivers the output, and [`Results`] folds them into a tree, which [`TestPanel`] shows. Parsed here: `cargo
//! test` (libtest) and `cargo nextest`, `go test` (plain), pytest, Gradle and Maven, Jest and Vitest, and Ruby (the
//! host's Minitest reporter, Minitest's verbose output). `swift test` (XCTest and Swift Testing, in `swifttest`),
//! PHPUnit and Pest (`phptests`), `dotnet test` (`dotnettests`).

mod cargo;
mod go;
mod js;
mod jvm;
mod panel;
mod pytest;
mod ruby;

pub use cargo::CargoParser;
use cargo::{rerun_cargo, rerun_failed_doctests};
pub use go::GoParser;
use go::go_args;
pub(crate) use js::append_script_args;
pub use js::{JsParser, js_report, with_report};
use js::{jasmine_args, js_args, js_file_args, mocha_args, playwright_args, rerun_node_test};
use jvm::{GRADLE_VALUE_FLAGS, is_class_name, is_kotest, is_method_in, jvm_args, jvm_test, kotest_pattern};
pub use jvm::{JvmParser, gradle_test_modules};
pub(crate) use jvm::{frame_target, jvm_test_line};
pub use panel::{Launch, TestEvt, TestPanel};
pub use pytest::{PytestParser, pytest_node_id};
use pytest::{is_pytest, py_case_name, pytest_options};
pub use ruby::{RECORD_MARK, RecordFilter, RubyParser, rspec_description};
use ruby::{is_rspec, ruby_args, ruby_verbose};
pub(crate) use ruby::{rake_word, rake_words, shell_quote};

use crate::exec::links::FileTarget;
use crate::exec::targets::JsTestRunner;
use crate::lang::web::jsrecords;
use crate::testing::testcompare::{self, Comparison};
use crate::ui::icons;
use crate::ui::theme::{self, metrics};
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_run::RunConfig;
use parking_lot::Mutex;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

const MAX_OUTPUT_LINES: usize = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Running,
    Passed,
    Failed,
    Skipped,
}

#[derive(Clone, Debug)]
pub enum Event {
    Result {
        path: Vec<String>,
        status: Status,
        ms: Option<f64>,
    },
    SnapshotFailure {
        path: Vec<String>,
    },
    Location {
        path: Vec<String>,
        target: FileTarget,
    },
    Output {
        path: Vec<String>,
        line: String,
    },
    /// The values a failed assertion compared, as the runner reported them.
    Comparison {
        path: Vec<String>,
        comparison: Comparison,
    },
    /// JVM: the test at `path` is a method, run as `[class, method()]` whatever the tree calls it.
    Method {
        path: Vec<String>,
        method: Vec<String>,
    },
    Summary {
        passed: u32,
        failed: u32,
        skipped: u32,
        ms: Option<f64>,
    },
}

#[derive(Default)]
pub struct Node {
    pub name: String,
    pub path: Vec<String>,
    pub children: Vec<usize>,
    pub own: Option<Status>,
    pub ms: Option<f64>,
    pub location: Option<FileTarget>,
    pub output: Vec<String>,
    pub comparison: Option<Comparison>,
}

#[derive(Default)]
pub struct Results {
    pub(crate) nodes: Vec<Node>,
    snapshot_failures: std::collections::BTreeMap<String, Vec<Vec<String>>>,
    pub(crate) roots: Vec<usize>,
    index: HashMap<Vec<String>, usize>,
    summary: Option<(u32, u32, u32, Option<f64>)>,
    /// The classes the reports show to be Kotest specs: their tests rerun by name, not as methods.
    pub kotest: std::collections::BTreeSet<String>,
    /// JVM: the class and the method (`[a.OrderTest$Paid, ships()]`) of the tests known to be methods, by path.
    methods: HashMap<Vec<String>, Vec<String>>,
    pub version: u64,
    pub finished: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub passed: u32,
    pub failed: u32,
    pub skipped: u32,
    pub running: u32,
}

impl Results {
    /// The node at `path`, added with its parents if it is new.
    pub(crate) fn node(&mut self, path: &[String]) -> usize {
        if let Some(&i) = self.index.get(path) {
            return i;
        }
        let i = self.nodes.len();
        self.nodes.push(Node {
            name: match path.last() {
                Some(case) if case.starts_with('[') && path[0].ends_with(".py") => py_case_name(case),
                name => name.cloned().unwrap_or_default(),
            },
            path: path.to_vec(),
            ..Node::default()
        });
        self.index.insert(path.to_vec(), i);
        if path.len() <= 1 {
            self.roots.push(i);
        } else {
            let parent = self.node(&path[..path.len() - 1]);
            self.nodes[parent].children.push(i);
        }
        i
    }

    pub(crate) fn find(&self, path: &[String]) -> Option<usize> {
        self.index.get(path).copied()
    }

    pub fn get(&self, i: usize) -> Option<&Node> {
        self.nodes.get(i)
    }

    pub fn apply(&mut self, events: Vec<Event>) {
        if events.is_empty() {
            return;
        }
        self.version += 1;
        for e in events {
            match e {
                Event::Result { path, status, ms } => {
                    let n = self.node(&path);
                    let n = &mut self.nodes[n];
                    if n.own != Some(Status::Failed) || status == Status::Failed {
                        n.own = Some(status);
                    }
                    n.ms = ms.or(n.ms);
                }
                Event::Location { path, target } => {
                    let n = self.node(&path);
                    self.nodes[n].location.get_or_insert(target);
                }
                Event::SnapshotFailure { path } => {
                    if let [file, _, ..] = path.as_slice()
                        && !file.is_empty()
                        && !file.starts_with('-')
                        && Path::new(file).components().all(|c| matches!(c, std::path::Component::Normal(_)))
                    {
                        self.snapshot_failures.entry(file.clone()).or_default().push(path);
                    }
                }
                Event::Output { path, line } => {
                    let n = self.node(&path);
                    let out = &mut self.nodes[n].output;
                    if out.len() < MAX_OUTPUT_LINES {
                        out.push(line);
                    }
                }
                // A test may go on after a failure: the first one's values are kept.
                Event::Comparison { path, comparison } => {
                    let n = self.node(&path);
                    self.nodes[n].comparison.get_or_insert(comparison);
                }
                Event::Method { path, method } => {
                    self.methods.insert(path, method);
                }
                Event::Summary { passed, failed, skipped, ms } => self.summary = Some((passed, failed, skipped, ms)),
            }
        }
    }

    /// The process ended: a test still running did not report.
    pub fn finish(&mut self, code: Option<i32>) {
        self.finished = true;
        self.version += 1;
        for n in &mut self.nodes {
            if n.own == Some(Status::Running) {
                n.own = if n.children.is_empty() {
                    Some(if code == Some(0) { Status::Passed } else { Status::Skipped })
                } else {
                    None
                };
            }
        }
    }

    pub fn status(&self, i: usize) -> Option<Status> {
        let n = &self.nodes[i];
        if n.children.is_empty() {
            return n.own;
        }
        let kids: Vec<Option<Status>> = n.children.iter().map(|&c| self.status(c)).collect();
        if n.own == Some(Status::Failed) || kids.contains(&Some(Status::Failed)) {
            Some(Status::Failed)
        } else if kids.contains(&Some(Status::Running)) {
            Some(Status::Running)
        } else if kids.iter().all(Option::is_none) {
            n.own
        } else if kids.contains(&Some(Status::Passed)) {
            Some(Status::Passed)
        } else {
            Some(Status::Skipped)
        }
    }

    pub fn duration(&self, i: usize) -> Option<f64> {
        let n = &self.nodes[i];
        n.ms.or_else(|| {
            let kids: Vec<f64> = n.children.iter().filter_map(|&c| self.duration(c)).collect();
            (!kids.is_empty()).then(|| kids.iter().sum())
        })
    }

    /// A node's output followed by its descendants': a group shows the output of its tests.
    pub fn output(&self, i: usize) -> Vec<String> {
        let n = &self.nodes[i];
        n.output.iter().cloned().chain(n.children.iter().flat_map(|&c| self.output(c))).collect()
    }

    pub fn counts(&self) -> Counts {
        let mut c = Counts::default();
        for n in self.nodes.iter().filter(|n| n.children.is_empty()) {
            match n.own {
                Some(Status::Passed) => c.passed += 1,
                Some(Status::Failed) => c.failed += 1,
                Some(Status::Skipped) => c.skipped += 1,
                Some(Status::Running) => c.running += 1,
                None => {}
            }
        }
        if let Some((p, f, s, _)) = self.summary {
            (c.passed, c.failed, c.skipped) = (c.passed.max(p), c.failed.max(f), c.skipped.max(s));
        }
        c
    }

    pub fn total_ms(&self) -> Option<f64> {
        self.summary.and_then(|s| s.3).or_else(|| {
            let d: Vec<f64> = self.roots.iter().filter_map(|&r| self.duration(r)).collect();
            (!d.is_empty()).then(|| d.iter().sum())
        })
    }

    /// The last result of a gutter target: failed when any test whose path ends with `path` failed, else passed.
    pub fn state_of(&self, path: &[String]) -> Option<Status> {
        self.state_where(|p| p.ends_with(path) || crate::lang::py::python::pytest_group_of(p, path))
    }

    /// The last result of the tests `covers` accepts: failed when any of them failed, else passed.
    pub fn state_where(&self, covers: impl Fn(&[String]) -> bool) -> Option<Status> {
        let mut passed = false;
        for n in self.nodes.iter().filter(|n| n.children.is_empty() && covers(&n.path)) {
            match n.own {
                Some(Status::Failed) => return Some(Status::Failed),
                Some(Status::Passed) => passed = true,
                _ => {}
            }
        }
        passed.then_some(Status::Passed)
    }

    /// The last result of the Minitest tests whose `Class#method` name `names` matches. Other files have groups of
    /// the same name, so a result located in another file than `file` is not theirs.
    pub fn minitest_state(&self, names: &Regex, file: &Path) -> Option<Status> {
        self.state_where(|path| {
            crate::lang::ruby::minitest::covers(names, path)
                && self
                    .find(path)
                    .and_then(|i| self.nodes[i].location.as_ref())
                    .is_none_or(|at| file.ends_with(&at.path) || Path::new(&at.path).ends_with(file))
        })
    }

    pub fn failed_paths(&self) -> Vec<Vec<String>> {
        self.nodes
            .iter()
            .filter(|n| n.children.is_empty() && n.own == Some(Status::Failed))
            .map(|n| n.path.clone())
            .collect()
    }

    /// `path` as a rerun takes it: a JVM method by its class and `name()`, any other test as it is.
    pub fn rerun_path(&self, path: Vec<String>) -> Vec<String> {
        match self.methods.get(&path) {
            Some(method) if !path.first().is_some_and(|class| self.kotest.contains(class)) => method.clone(),
            _ => path,
        }
    }

    /// Each file gets its own name filter so tests with the same titles in other files keep their snapshots. Vitest
    /// selects files by part of their path (case aside), so a file whose path is part of another's of the run (`a.test.ts`
    /// of `data.test.ts`) is refused: that file's snapshots would change too.
    fn snapshot_runs(&self, config: &RunConfig) -> Result<std::collections::VecDeque<RunConfig>, String> {
        let Some(report) = js_report(config).filter(|_| self.finished && !self.snapshot_failures.is_empty()) else {
            return Ok(Default::default());
        };
        if report != jsrecords::JEST_REPORT {
            let files: Vec<String> = self.roots.iter().filter_map(|&r| self.nodes[r].path.first()).cloned().collect();
            for failed in self.snapshot_failures.keys() {
                let part = failed.to_lowercase();
                let others: Vec<&str> = files
                    .iter()
                    .filter(|f| *f != failed && f.to_lowercase().contains(&part))
                    .map(String::as_str)
                    .collect();
                if !others.is_empty() {
                    return Err(format!(
                        "Snapshots were not updated: Vitest selects test files by part of their path, so updating {failed} \
                         would also update {}.",
                        others.join(", ")
                    ));
                }
            }
        }
        Ok(self
            .snapshot_failures
            .values()
            .filter_map(|paths| {
                let failed: Vec<&Vec<String>> = paths.iter().filter(|p| !p.is_empty()).collect();
                Some(RunConfig { args: js_file_args(config, &failed)?, ..config.clone() })
            })
            .collect())
    }

    /// Visible rows in tree order: (node, depth). Groups hide when none of their tests pass the filters.
    pub fn rows(&self, show_passed: bool, show_ignored: bool, collapsed: &HashSet<usize>) -> Vec<(usize, usize)> {
        fn keep(r: &Results, i: usize, sp: bool, si: bool) -> bool {
            let n = &r.nodes[i];
            if n.children.is_empty() {
                (sp || n.own != Some(Status::Passed)) && (si || n.own != Some(Status::Skipped))
            } else {
                // A suite whose set-up or tear-down failed shows even when all its tests are hidden.
                n.own == Some(Status::Failed) || n.children.iter().any(|&c| keep(r, c, sp, si))
            }
        }
        fn walk(
            r: &Results,
            i: usize,
            depth: usize,
            sp: bool,
            si: bool,
            collapsed: &HashSet<usize>,
            out: &mut Vec<(usize, usize)>,
        ) {
            if !keep(r, i, sp, si) {
                return;
            }
            out.push((i, depth));
            if !collapsed.contains(&i) {
                for &c in &r.nodes[i].children {
                    walk(r, c, depth + 1, sp, si, collapsed, out);
                }
            }
        }
        let mut out = Vec::new();
        for &r in &self.roots {
            walk(self, r, 0, show_passed, show_ignored, collapsed, &mut out);
        }
        out
    }

    pub fn groups(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.nodes.len()).filter(|&i| !self.nodes[i].children.is_empty())
    }
}

/// `850 ms`, `1.25 s`, `2 m 5 s`.
pub fn format_duration(ms: f64) -> String {
    if ms < 1000. {
        return format!("{} ms", ms.round());
    }
    if ms < 60_000. {
        let text = format!("{:.*}", if ms < 10_000. { 2 } else { 1 }, ms / 1000.);
        return format!("{} s", text.trim_end_matches('0').trim_end_matches('.'));
    }
    let s = (ms / 1000.).round() as u64;
    format!("{} m {} s", s / 60, s % 60)
}

fn seconds(text: &str) -> Option<f64> {
    text.trim_end_matches('s').parse::<f64>().ok().map(|s| (s * 1000.).round())
}
pub(crate) static ANSI: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\x1b\[[0-9;]*[A-Za-z]").expect("a valid pattern"));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Framework {
    Cargo,
    Go,
    Pytest,
    Jvm,
    /// ScalaTest, MUnit and JUnit tests run through sbt.
    Sbt,
    Js,
    /// `node --test`, Mocha, Jasmine and Playwright: read from the records of the IDE's reporter (`jsrecords`).
    NodeTest,
    Mocha,
    Jasmine,
    Playwright,
    /// Read from the messages of its `teamcity` reporter (`crate::lang::web::cypress`).
    Cypress,
    /// `dart test` and `flutter test`, read from their JSON reporter.
    Dart,
    Patrol,
    /// `python -m unittest` / `-m doctest` through the IDE's reporters (`crate::lang::py::python::RecordsParser`).
    Records,
    Ruby,
    Swift,
    Xcode,
    Cpp(crate::lang::native::cpptests::CppFramework),
    /// PHPUnit and Pest.
    Php,
    Dotnet,
    /// The Unity Test Runner: its results come as events of the Editor (`run::unity`), not from the output.
    Unity,
}

static GO_TEST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bgo\s+test\b").expect("a valid pattern"));
static JS_TOOL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(jest|vitest|npm|pnpm|yarn|bun|npx|deno)\b").expect("a valid pattern"));
static JVM_TOOL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(gradlew?|mvnw?)\b").expect("a valid pattern"));
static SBT_TOOL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(^|[/\\\s])sbtx?(\.cmd|\.bat|\.sh)?(\s|$)").expect("a valid pattern"));
static PYTEST_TOOL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bpytest\b").expect("a valid pattern"));
static NODE_TEST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(^|[\s/\\])(node|tsx)(\.exe)?(\s+-\S*)*\s+--test(\s|$)").expect("a valid pattern"));
static MOCHA: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(^|[\s/\\])_?mocha(\.cmd|\.js)?(\s|$)").expect("a valid pattern"));
static PLAYWRIGHT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(^|[\s/\\])playwright(\.cmd|\.js)?\s+test(\s|$)").expect("a valid pattern"));
static CYPRESS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(^|[\s/\\])cypress(\.cmd)?\s+run(\s|$)").expect("a valid pattern"));
static JASMINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(^|[\s/\\])jasmine(\.cmd|\.js)?(\s|$)").expect("a valid pattern"));

/// The test framework of a run.
pub fn framework_of(config: &RunConfig) -> Option<Framework> {
    let cmd = std::iter::once(config.command.as_str())
        .chain(config.args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ");
    if config.kind == "xcode-test" {
        return Some(Framework::Xcode);
    }
    if config.kind == crate::exec::run::unity::TEST {
        return Some(Framework::Unity);
    }
    if crate::lang::native::swifttest::is_test_run(config) {
        return Some(Framework::Swift);
    }
    if crate::lang::php::phptests::is_test_run(config) {
        return Some(Framework::Php);
    }
    if crate::lang::dotnet::dotnettests::is_test_run(config) {
        return Some(Framework::Dotnet);
    }
    if crate::lang::mobile::flutter::darttests::is_test_run(config) {
        let patrol = crate::lang::mobile::flutter::darttests::is_patrol(config);
        return Some(if patrol { Framework::Patrol } else { Framework::Dart });
    }
    let runner =
        config.extras.test_runner.as_deref().and_then(crate::lang::native::cpptests::CppFramework::from_runner);
    let ctest = std::path::Path::new(&config.command).file_stem().is_some_and(|s| s == "ctest");
    if let Some(f) = runner.or(ctest.then_some(crate::lang::native::cpptests::CppFramework::Ctest)) {
        return Some(Framework::Cpp(f));
    }
    // A `package.json` script names its runner only in package.json: detection records it.
    let js_runner = config.extras.test_runner.as_deref();
    if js_runner == Some("node-test") || NODE_TEST.is_match(&cmd) {
        return Some(Framework::NodeTest);
    }
    if js_runner == Some("mocha") || MOCHA.is_match(&cmd) {
        return Some(Framework::Mocha);
    }
    if js_runner == Some("jasmine") || JASMINE.is_match(&cmd) {
        return Some(Framework::Jasmine);
    }
    if js_runner == Some("playwright") || PLAYWRIGHT.is_match(&cmd) {
        return Some(Framework::Playwright);
    }
    if js_runner == Some("cypress") || config.kind == "cypress" || CYPRESS.is_match(&cmd) {
        return Some(Framework::Cypress);
    }
    match config.kind.as_str() {
        "cargo" => return Some(Framework::Cargo),
        // A `rustc --test` binary prints libtest's output, as `cargo test` relays it.
        "rustc" => return config.is_test.then_some(Framework::Cargo),
        "npm" | "deno" | "bun" => return Some(Framework::Js),
        "pytest" => return Some(Framework::Pytest),
        // `go run`, `go generate` and `go mod` run no tests.
        "go" if config
            .args
            .first()
            .is_some_and(|a| matches!(a.as_str(), "run" | "generate" | "mod" | "work" | "get")) =>
        {
            return None;
        }
        "go" => return Some(Framework::Go),
        "gradle" | "maven" | "junit" => return Some(Framework::Jvm),
        "sbt" => return Some(Framework::Sbt),
        "unittest" | "doctest" => return Some(Framework::Records),
        "python" if crate::lang::py::python::reports_records(config) => return Some(Framework::Records),
        "ruby" | "rake" | "rspec" => return Some(Framework::Ruby),
        // Builds, installs and starts an app: Gradle runs no tests there.
        "android" => return None,
        // A script or a module is a program; what follows a script are its own arguments.
        "python" if !cmd.contains("manage.py test") => {
            let mut own = config.args.iter().take_while(|a| !a.ends_with(".py"));
            let pytest = config.is_test || is_pytest(&config.command) || own.any(|a| is_pytest(a));
            return pytest.then_some(Framework::Pytest);
        }
        _ => {}
    }
    if cmd.contains("cargo") && cmd.split_whitespace().any(|a| matches!(a, "test" | "nextest" | "t")) {
        Some(Framework::Cargo)
    } else if JS_TOOL.is_match(&cmd) {
        Some(Framework::Js)
    } else if PYTEST_TOOL.is_match(&cmd) {
        Some(Framework::Pytest)
    } else if GO_TEST.is_match(&cmd) {
        Some(Framework::Go)
    } else if SBT_TOOL.is_match(&cmd) {
        Some(Framework::Sbt)
    } else if JVM_TOOL.is_match(&cmd) {
        Some(Framework::Jvm)
    } else {
        None
    }
}

/// `go test` prints a line per test only with `-v`; without it a passing package is the only node in the tree.
/// Minitest likewise (`TESTOPTS=-v` through Rake): the verbose lines are what a run without the host's reporter
/// (a terminal, an old Minitest) is read from. Catch2 reports through its TeamCity reporter and doctest with durations.
pub fn with_reporting(mut config: RunConfig) -> RunConfig {
    match framework_of(&config) {
        Some(Framework::Pytest) => return crate::lang::py::python::pytest_verbose(config),
        Some(Framework::Records) => return crate::lang::py::python::with_reporter(config),
        Some(Framework::Ruby) if config.is_test && !is_rspec(&config) => return ruby_verbose(config),
        Some(Framework::Php) => return crate::lang::php::phptests::with_teamcity(config),
        Some(Framework::Cypress) => return crate::lang::web::cypress::with_reporter(config),
        Some(Framework::Dart) => return crate::lang::mobile::flutter::darttests::with_reporter(config),
        _ => {}
    }
    if framework_of(&config) == Some(Framework::Swift) {
        return crate::lang::native::swifttest::with_event_stream(config);
    }
    if let Some(Framework::Cpp(f)) = framework_of(&config) {
        config.args = crate::lang::native::cpptests::reporting_args(f, &config.args);
        return config;
    }
    if let Some(runner) = records_runner(&config) {
        jsrecords::with_reporting(runner, &mut config.env);
    }
    let go_test = framework_of(&config) == Some(Framework::Go) && config.args.first().is_some_and(|a| a == "test");
    let tool_args = config.args.iter().take_while(|a| !matches!(a.as_str(), "-args" | "--args" | "--"));
    let verbose = |a: &String| {
        let a = a.strip_prefix('-').filter(|a| a.starts_with('-')).unwrap_or(a);
        a == "-v" || a == "-json" || a.starts_with("-v=")
    };
    if go_test && !tool_args.clone().any(verbose) {
        config.args.insert(1, "-v".into());
    }
    // Gradle skips an up-to-date test task, and the Kotest filters are environment, no task input:
    // a test run cleans its test tasks' results first and bypasses the build cache, so its tests always run.
    let gradle = framework_of(&config) == Some(Framework::Jvm)
        && std::path::Path::new(&config.command)
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("gradle"));
    if gradle && (config.is_test || config.args.iter().any(|a| a == "--tests")) {
        let mut args = Vec::with_capacity(config.args.len() + 1);
        for (i, arg) in config.args.iter().enumerate() {
            let (module, name) = arg.rsplit_once(':').unwrap_or(("", arg));
            let task = !arg.starts_with('-') && !(i > 0 && GRADLE_VALUE_FLAGS.contains(&config.args[i - 1].as_str()));
            if task && (name == "test" || name.ends_with("Test")) && !name.starts_with("clean") {
                let mut chars = name.chars();
                let upper: String = chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default();
                let clean = if arg.contains(':') { format!("{module}:clean{upper}") } else { format!("clean{upper}") };
                if !config.args.contains(&clean) {
                    args.push(clean);
                }
            }
            args.push(arg.clone());
        }
        let kotest = config.env.keys().any(|k| k.starts_with("kotest_filter_"));
        if kotest && !args.iter().any(|a| a == "--no-build-cache") {
            args.push("--no-build-cache".into());
        }
        config.args = args;
    }
    config
}

/// Whether a run's output has tests this module can read.
pub fn recognised(config: &RunConfig) -> bool {
    match framework_of(config) {
        Some(Framework::Cargo) if config.kind == "rustc" => true,
        Some(Framework::Cargo) => {
            let cmd = std::iter::once(config.command.as_str()).chain(config.args.iter().map(String::as_str));
            cmd.into_iter().any(|a| matches!(a, "test" | "nextest" | "t" | "bench"))
        }
        // A Ruby script or `rake build` has no tests.
        Some(Framework::Ruby) => config.is_test,
        other => other.is_some(),
    }
}

/// The runner whose results come as records (`jsrecords`), whose lines the console hides.
pub fn records_runner(config: &RunConfig) -> Option<jsrecords::Runner> {
    match framework_of(config)? {
        Framework::NodeTest => Some(jsrecords::Runner::NodeTest),
        Framework::Mocha => Some(jsrecords::Runner::Mocha),
        Framework::Jasmine => Some(jsrecords::Runner::Jasmine),
        Framework::Playwright => Some(jsrecords::Runner::Playwright),
        _ => None,
    }
}

pub trait LineParser: Send {
    /// The folder the run works in (absolute), for a parser whose input names files absolutely.
    fn set_cwd(&mut self, _cwd: &str) {}
    fn feed(&mut self, line: &str) -> Vec<Event>;
    /// A line of stdout or stderr; most parsers read both.
    fn feed_from(&mut self, _stderr: bool, line: &str) -> Vec<Event> {
        self.feed(line)
    }
    fn end(&mut self) -> Vec<Event> {
        Vec::new()
    }
}

/// For results that do not come from the output.
struct NoParser;

impl LineParser for NoParser {
    fn feed(&mut self, _: &str) -> Vec<Event> {
        Vec::new()
    }
}

pub fn parser_for(config: &RunConfig) -> Box<dyn LineParser> {
    parser_in(config, config.cwd.as_ref().map(|c| c.0.to_path_buf()))
}

/// The parser of a run that works in `dir`.
pub fn parser_in(config: &RunConfig, dir: Option<PathBuf>) -> Box<dyn LineParser> {
    match framework_of(config) {
        Some(Framework::Go) => Box::<GoParser>::default(),
        Some(Framework::Pytest) => Box::<PytestParser>::default(),
        Some(Framework::Jvm) => Box::<JvmParser>::default(),
        Some(Framework::Sbt) => Box::<crate::lang::jvm::sbttest::SbtParser>::default(),
        Some(Framework::Js) if js_report(config).is_some() => {
            let flag = config.args.iter().rposition(|a| a == "-t" || a == "--testNamePattern");
            let inline = config.args.iter().rev().find_map(|a| a.strip_prefix("--testNamePattern="));
            let filter = flag.and_then(|i| config.args.get(i + 1)).map(String::as_str).or(inline);
            Box::new(jsrecords::ReportParser::new(filter))
        }
        Some(Framework::Js) => Box::<JsParser>::default(),
        Some(Framework::NodeTest | Framework::Mocha | Framework::Jasmine | Framework::Playwright) => {
            Box::<jsrecords::RecordsParser>::default()
        }
        Some(Framework::Cypress) => Box::new(crate::lang::web::cypress::Parser::of(config)),
        Some(Framework::Dart) => Box::<crate::lang::mobile::flutter::darttests::Parser>::default(),
        Some(Framework::Patrol) => Box::<crate::lang::mobile::flutter::darttests::PatrolParser>::default(),
        Some(Framework::Records) => Box::<crate::lang::py::python::RecordsParser>::default(),
        Some(Framework::Ruby) => Box::<RubyParser>::default(),
        Some(Framework::Xcode) => Box::new(crate::exec::run::xcresult::Console),
        Some(Framework::Swift) => Box::new(crate::lang::native::swifttest::TestParser::new(dir)),
        Some(Framework::Cpp(f)) => crate::lang::native::cpptests::parser(f),
        Some(Framework::Php) => Box::<crate::lang::php::phptests::PhpParser>::default(),
        Some(Framework::Dotnet) => Box::<crate::lang::dotnet::dotnettests::TrxParser>::default(),
        Some(Framework::Unity) => Box::new(NoParser),
        _ => Box::<CargoParser>::default(),
    }
}

/// `1.2 s`, `(5 ms)`, `0.00s`, `1m 3s` in milliseconds.
pub fn duration_ms(text: &str) -> Option<f64> {
    static PART: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(\d+(?:\.\d+)?)\s*(ms|s|sec|m|min)\b").expect("a valid pattern"));
    let mut total = None;
    for m in PART.captures_iter(text.trim_matches(['(', ')', ' '])) {
        let v: f64 = m[1].parse().ok()?;
        *total.get_or_insert(0.) += match &m[2] {
            "ms" => v,
            "m" | "min" => v * 60_000.,
            _ => v * 1000.,
        };
    }
    total.map(|t: f64| (t * 1000.).round() / 1000.)
}

fn target(path: &str, line: &str, col: Option<&str>, by_name: bool) -> FileTarget {
    FileTarget { path: path.to_owned(), line: line.parse().ok(), col: col.and_then(|c| c.parse().ok()), by_name }
}

fn result(path: Vec<String>, status: Status, ms: Option<f64>) -> Event {
    Event::Result { path, status, ms }
}

pub(crate) fn drop_flag(args: &[String], flags: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if flags.contains(&a.as_str()) {
            it.next();
        } else if !flags.iter().any(|f| a.strip_prefix(f).is_some_and(|r| r.starts_with('='))) {
            out.push(a.clone());
        }
    }
    out
}

pub(crate) fn unique(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for i in items {
        if !out.contains(&i) {
            out.push(i);
        }
    }
    out
}

pub fn escape_regex(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if ".*+?^${}()|[]\\".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The configuration that runs only `failed` tests again, in the filter syntax of the run's framework.
pub fn rerun_failed(config: &RunConfig, failed: &[Vec<String>]) -> Option<RunConfig> {
    rerun_failed_in(config, failed, &Default::default())
}

/// [`rerun_failed`], where the tests of the `kotest` classes rerun through Kotest's own filters: the first of
/// [`rerun_failed_runs`].
pub fn rerun_failed_in(
    config: &RunConfig,
    failed: &[Vec<String>],
    kotest: &std::collections::BTreeSet<String>,
) -> Option<RunConfig> {
    rerun_failed_runs(config, failed, kotest).into_iter().next()
}

/// The runs that rerun `failed`, one after the other. Kotest's filters name specs and tests apart, so specs whose
/// failed tests differ go in runs of their own (else spec A would run B's failed test too); the first run also
/// takes the other tests.
pub fn rerun_failed_runs(
    config: &RunConfig,
    failed: &[Vec<String>],
    kotest: &std::collections::BTreeSet<String>,
) -> Vec<RunConfig> {
    if !matches!(framework_of(config), Some(Framework::Jvm)) {
        // Failed doctests next to other Rust tests rerun afterwards, in a `--doc` run of their own.
        let doctests = rerun_failed_doctests(config, failed);
        return rerun_failed_once(config, failed, kotest).into_iter().chain(doctests).collect();
    }
    let (specs, mut first): (Vec<&Vec<String>>, Vec<&Vec<String>>) =
        failed.iter().filter(|p| !p.is_empty()).partition(|p| is_kotest(config, p, kotest));
    // Spec classes by the set of their failed tests' patterns, in the order they failed.
    let mut groups: Vec<(std::collections::BTreeSet<String>, Vec<String>)> = Vec::new();
    for class in unique(specs.iter().map(|p| p[0].clone())) {
        let patterns = specs.iter().filter(|p| p[0] == class).map(|p| kotest_pattern(p)).collect();
        match groups.iter_mut().find(|g| g.0 == patterns) {
            Some(g) => g.1.push(class),
            None => groups.push((patterns, vec![class])),
        }
    }
    let mut runs = Vec::new();
    for (_, classes) in &groups {
        first.extend(specs.iter().filter(|p| classes.contains(&p[0])));
        let paths: Vec<Vec<String>> = std::mem::take(&mut first).into_iter().cloned().collect();
        runs.extend(rerun_failed_once(config, &paths, kotest));
    }
    if groups.is_empty() {
        let paths: Vec<Vec<String>> = first.into_iter().cloned().collect();
        runs.extend(rerun_failed_once(config, &paths, kotest));
    }
    runs
}

fn rerun_failed_once(
    config: &RunConfig,
    failed: &[Vec<String>],
    kotest: &std::collections::BTreeSet<String>,
) -> Option<RunConfig> {
    let failed: Vec<&Vec<String>> = failed.iter().filter(|p| !p.is_empty()).collect();
    let args = match framework_of(config)? {
        Framework::Cargo => return rerun_cargo(config, failed),
        Framework::Unity => return crate::exec::run::unity::with_tests(config, &failed),
        Framework::Go => go_args(&config.args, &failed)?,
        Framework::Pytest => {
            let ids = unique(failed.iter().map(|p| pytest_node_id(p)));
            pytest_options(&drop_flag(&config.args, &["-k"])).into_iter().chain(ids).collect()
        }
        Framework::Jvm => {
            let (args, env) = jvm_args(config, &failed, kotest)?;
            return Some(RunConfig { args, env, ..config.clone() });
        }
        Framework::Sbt => crate::lang::jvm::sbttest::rerun_args(&config.args, &failed)?,
        Framework::Js => js_args(config, &failed)?,
        Framework::NodeTest => return rerun_node_test(config, &failed),
        Framework::Mocha => mocha_args(config, &failed)?,
        Framework::Jasmine => jasmine_args(config, &failed)?,
        Framework::Playwright => playwright_args(config, &failed)?,
        Framework::Cypress => crate::lang::web::cypress::rerun_args(config, &failed)?,
        Framework::Dart | Framework::Patrol => crate::lang::mobile::flutter::darttests::rerun_args(config, &failed)?,
        Framework::Records => crate::lang::py::python::rerun_args(&config.args, &failed)?,
        Framework::Ruby => ruby_args(config, &failed)?,
        Framework::Xcode => crate::exec::run::xcresult::rerun_args(&config.args, &failed)?,
        Framework::Swift => crate::lang::native::swifttest::rerun_args(&config.args, &failed)?,
        Framework::Cpp(f) => crate::lang::native::cpptests::rerun_args(f, &config.args, &failed)?,
        Framework::Php => crate::lang::php::phptests::rerun_args(&config.command, &config.args, &failed)?,
        Framework::Dotnet => crate::lang::dotnet::dotnettests::rerun_args(&config.args, &failed)?,
    };
    Some(RunConfig { args, ..config.clone() })
}

/// The folder a run works in: its own (relative to the project), else the project's.
pub fn run_dir(cwd: Option<&Path>, root: Option<&Path>) -> Option<PathBuf> {
    match (cwd, root) {
        (Some(cwd), Some(root)) => Some(ide_core::host_path::join(root, cwd)),
        (Some(cwd), None) => Some(cwd.to_path_buf()),
        (None, root) => root.map(Path::to_path_buf),
    }
}

/// What the host thread that delivers a run's output keeps: the unfinished line of each stream, the parser and the
/// results.
pub struct Shared {
    pub name: String,
    pub cwd: String,
    /// stdout's and stderr's unfinished lines: a line of one is never completed by the other.
    pending: [String; 2],
    /// A stream whose unfinished line grew past [`MAX_LINE`]: the rest of that line is dropped.
    dropping: [bool; 2],
    parser: Box<dyn LineParser>,
    pub results: Results,
    wake: UnboundedSender<()>,
}

/// The longest unfinished line the test tree keeps: a longer one is dropped up to its end.
pub const MAX_LINE: usize = crate::lang::native::swifttest::MAX_RECORD;

pub type Feed = Arc<Mutex<Shared>>;

/// The kind of the configuration an imported report shows in place of a run's.
pub(crate) const IMPORTED: &str = "imported-tests";

/// Whether the results come from a file: nothing ran, so nothing can be rerun.
pub(crate) fn imported(config: &RunConfig) -> bool {
    config.kind == IMPORTED
}

impl Shared {
    pub fn new(config: &RunConfig) -> (Feed, futures::channel::mpsc::UnboundedReceiver<()>) {
        Self::in_dir(config, config.cwd.as_deref())
    }

    /// A feed for a run that works in `dir` (its own folder, else the project's).
    pub fn in_dir(config: &RunConfig, dir: Option<&Path>) -> (Feed, futures::channel::mpsc::UnboundedReceiver<()>) {
        let (wake, rx) = unbounded();
        let cwd = dir.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let mut parser = parser_in(config, dir.map(Path::to_path_buf));
        parser.set_cwd(&cwd);
        (
            Arc::new(Mutex::new(Self {
                name: config.name.clone(),
                cwd,
                pending: Default::default(),
                dropping: [false; 2],
                parser,
                results: Results::default(),
                wake,
            })),
            rx,
        )
    }

    /// The folder the run works in, against which its results' files are relative.
    pub fn set_cwd(&mut self, cwd: String) {
        self.parser.set_cwd(&cwd);
        self.cwd = cwd;
    }

    /// Results that do not come from the output.
    pub(crate) fn apply(&mut self, events: Vec<Event>) {
        self.results.apply(events);
        self.wake.unbounded_send(()).ok();
    }

    /// Output of the run's stdout.
    pub fn push(&mut self, text: &str) {
        self.push_from(false, text)
    }

    /// A complete event-file record, separate from either output stream's unfinished line.
    #[cfg(any(windows, test))]
    pub(crate) fn push_record(&mut self, line: &str) {
        self.results.apply(self.parser.feed(line));
        self.wake.unbounded_send(()).ok();
    }

    pub fn push_from(&mut self, stderr: bool, text: &str) {
        let s = usize::from(stderr);
        let text = ANSI.replace_all(text, "");
        let mut rest = text.as_ref();
        let mut events = Vec::new();
        while let Some(at) = rest.find('\n') {
            if std::mem::take(&mut self.dropping[s]) {
                self.pending[s].clear();
            } else {
                self.pending[s].push_str(&rest[..at]);
                let line = std::mem::take(&mut self.pending[s]);
                events.extend(self.parser.feed_from(stderr, line.trim_end_matches('\r')));
            }
            rest = &rest[at + 1..];
        }
        if !self.dropping[s] {
            self.pending[s].push_str(rest);
            if self.pending[s].len() > MAX_LINE {
                self.pending[s] = String::new();
                self.dropping[s] = true;
            }
        }
        self.results.apply(events);
        self.wake.unbounded_send(()).ok();
    }

    /// Flush libtest's last line and keep its results for the following rustdoc process.
    pub(crate) fn continue_cargo(&mut self, exit: i32) {
        self.finish(Some(exit));
        self.results.finished = false;
        let (passed, failed, skipped, ms) = self.results.summary.unwrap_or_default();
        self.parser = Box::new(CargoParser {
            totals: (passed, failed, skipped, ms.unwrap_or_default()),
            ..CargoParser::default()
        });
    }

    pub fn finish(&mut self, code: Option<i32>) {
        let mut events = Vec::new();
        for (stderr, rest) in std::mem::take(&mut self.pending).into_iter().enumerate() {
            events.extend(self.parser.feed_from(stderr == 1, rest.trim_end()));
        }
        self.dropping = [false; 2];
        events.extend(self.parser.end());
        self.results.apply(events);
        self.results.finish(code);
        self.wake.unbounded_send(()).ok();
    }
}

impl Shared {
    /// The tests of the XML reports that the log did not name (Gradle's log lists only the failed ones).
    pub fn add_reports(&mut self, cases: Vec<ide_run::junit::TestCaseReport>) {
        use ide_run::junit::TestCaseStatus;
        let mut events = Vec::new();
        for case in cases {
            if case.output.as_deref().is_some_and(|o| o.contains("io.kotest.engine.")) {
                self.results.kotest.insert(case.class_name.clone());
            }
            let method =
                (case.method || is_method_in(&case)).then(|| vec![case.class_name.clone(), format!("{}()", case.name)]);
            let logged = self.logged_as(&case);
            if !logged.is_empty() {
                let known = logged.into_iter().filter_map(|path| Some(Event::Method { path, method: method.clone()? }));
                events.extend(known);
                continue;
            }
            let path = vec![case.class_name, case.name];
            let status = match case.status {
                TestCaseStatus::Passed => Status::Passed,
                TestCaseStatus::Failed => Status::Failed,
                TestCaseStatus::Skipped => Status::Skipped,
            };
            events.push(result(path.clone(), status, case.duration_ms));
            events.extend(method.map(|method| Event::Method { path: path.clone(), method }));
            let text = [case.message, case.output, case.stdout].into_iter().flatten().collect::<Vec<_>>().join("\n");
            events.extend(text.lines().map(|l| Event::Output { path: path.clone(), line: l.to_owned() }));
        }
        self.results.apply(events);
        self.wake.unbounded_send(()).ok();
    }

    /// The paths Gradle's log gave the test `case` reports: under its simple class name, a nested test also with the
    /// containers (`Spec > context > test`) that the report leaves out.
    fn logged_as(&self, case: &ide_run::junit::TestCaseReport) -> Vec<Vec<String>> {
        let names = [case.name.clone(), format!("{}()", case.name)];
        let simple = case.class_name.rsplit('.').next().unwrap_or(&case.class_name);
        let nested: Vec<&str> = simple.split('$').collect();
        let invocations = |name: &str| ide_run::junit::method_name(name).len() < name.len();
        let holds = |containers: &[String]| {
            // Only a Kotest test and an invocation of a method have more containers than their classes; an old Gradle
            // logs a nested class as one, `OrderTest$Paid`.
            (!case.method || containers.len() == nested.len() || containers.iter().any(|c| c.contains('$')))
                && (containers.iter().any(|c| *c == case.class_name || c == simple)
                    // `OrderTest$Paid` as `OrderTest > Paid`, or as `OrderTest > when paid` with a display name.
                    || nested.len() > 1
                        && containers.len() >= nested.len()
                        && containers[0] == nested[0]
                        && containers.iter().zip(&nested).skip(1).all(|(c, n)| {
                            c == n || !is_class_name(c) && !invocations(c)
                        }))
        };
        let tests = self.results.nodes.iter().filter(|n| n.children.is_empty());
        tests
            .filter(|n| n.path.split_last().is_some_and(|(last, containers)| names.contains(last) && holds(containers)))
            .map(|n| n.path.clone())
            .collect()
    }
}

actions!(testtree, [ExpandAll, CollapseAll, UpdateSnapshots, ToggleNavigateWithSingleClick]);

#[cfg(test)]
mod tests;
