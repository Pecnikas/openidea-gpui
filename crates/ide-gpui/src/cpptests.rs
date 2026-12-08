//! C / C++ test runners, as CLion's Google Test, Catch and Doctest configurations, and CTest: their console
//! output (Catch2 v3: its TeamCity reporter) turned into test tree events, the arguments that make them report,
//! the tests declared in a source file and the filters that run some of them (`src/features/run/testing/cpp.ts`).

use crate::links::FileTarget;
use crate::testtree::{Event, LineParser, Status};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CppFramework {
    Gtest,
    Catch2,
    Doctest,
    Ctest,
    /// `meson test`.
    Meson,
}

impl CppFramework {
    /// The host's `test_runner` of a CMake target or of its CTest configuration.
    pub fn from_runner(runner: &str) -> Option<Self> {
        match runner {
            "gtest" => Some(Self::Gtest),
            "catch2" => Some(Self::Catch2),
            "doctest" => Some(Self::Doctest),
            "ctest" => Some(Self::Ctest),
            "meson" => Some(Self::Meson),
            _ => None,
        }
    }
}

/// `path:line` (GCC, Clang) or `path(line)` (MSVC) at the start of a line, then the rest.
static SOURCE_AT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^((?:[A-Za-z]:)?[^:()]*?\.(?:c|cc|cpp|cxx|c\+\+|h|hh|hpp|hxx|ipp|tpp|inl|cu|m|mm))(?::(\d+)|\((\d+)\))",
    )
    .unwrap()
});

struct At {
    path: String,
    line: u32,
    rest: String,
}

fn source_at(line: &str) -> Option<At> {
    let line = line.trim();
    let m = SOURCE_AT.captures(line)?;
    let number = m.get(2).or(m.get(3))?.as_str().parse().ok()?;
    Some(At { path: m[1].to_owned(), line: number, rest: line[m[0].len()..].to_owned() })
}

fn location(path: &[String], at: &At) -> Event {
    let target = FileTarget { path: at.path.clone(), line: Some(at.line), col: None, by_name: false };
    Event::Location { path: path.to_vec(), target }
}

fn result(path: Vec<String>, status: Status, ms: Option<f64>) -> Event {
    Event::Result { path, status, ms }
}

// --- GoogleTest ---

static GTEST_RUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[ RUN {6}\] (.+)$").unwrap());
static GTEST_DONE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\[\s*(OK|FAILED|SKIPPED)\s*\] (.+?)(?:, where .*?)?(?: \((\d+) ms\))?$").unwrap());
static GTEST_PROBLEM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^:\s*(error: )?(Failure|Skipped|error)\b").unwrap());

/// `Suite.Name` (`Prefix/Suite.Name/0` for value-parameterized tests) → `[Suite, Name]`.
fn gtest_path(full: &str) -> Vec<String> {
    match full.find('.') {
        Some(dot) if dot > 0 => vec![full[..dot].to_owned(), full[dot + 1..].to_owned()],
        _ => vec![full.to_owned()],
    }
}

/// GoogleTest's console output: `[ RUN      ] Suite.Name`, its output, then `[       OK ]`, `[  FAILED  ]` or
/// `[  SKIPPED ]`. The summary that lists the failed tests again is left out.
#[derive(Default)]
pub struct GtestParser {
    current: Option<(String, Vec<String>, bool)>,
}

impl LineParser for GtestParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        if let Some(m) = GTEST_RUN.captures(line) {
            let path = gtest_path(&m[1]);
            self.current = Some((m[1].to_owned(), path.clone(), false));
            return vec![result(path, Status::Running, None)];
        }
        let Some((name, path, located)) = self.current.as_mut() else { return Vec::new() };
        if let Some(m) = GTEST_DONE.captures(line)
            && m[2] == **name
        {
            let status = match &m[1] {
                "FAILED" => Status::Failed,
                "SKIPPED" => Status::Skipped,
                _ => Status::Passed,
            };
            let ms = m.get(3).and_then(|d| d.as_str().parse().ok());
            let path = path.clone();
            self.current = None;
            return vec![result(path, status, ms)];
        }
        let mut events = vec![Event::Output { path: path.clone(), line: line.to_owned() }];
        if let Some(at) = source_at(line)
            && !*located
            && GTEST_PROBLEM.is_match(&at.rest)
        {
            *located = true;
            events.push(location(path, &at));
        }
        events
    }

    /// A crash ends the test without a verdict.
    fn end(&mut self) -> Vec<Event> {
        self.current.take().map(|(_, path, _)| vec![result(path, Status::Failed, None)]).unwrap_or_default()
    }
}

// --- TeamCity service messages (Catch2's `--reporter teamcity`) ---

/// `##teamcity[kind name='value' …]`: the kind and its attributes, unescaped.
pub fn service_message(line: &str) -> Option<(String, HashMap<String, String>)> {
    let body = line.trim().strip_prefix("##teamcity[")?.strip_suffix(']')?;
    let (kind, mut rest) = body.split_once(' ').unwrap_or((body, ""));
    let mut attrs = HashMap::new();
    loop {
        rest = rest.trim_start();
        let Some((key, after)) = rest.split_once("='") else { break };
        let mut value = String::new();
        let mut chars = after.char_indices();
        let mut end = None;
        while let Some((i, c)) = chars.next() {
            match c {
                '|' => match chars.next().map(|(_, c)| c) {
                    Some('n') => value.push('\n'),
                    Some('r') => value.push('\r'),
                    Some(c) => value.push(c),
                    None => {}
                },
                '\'' => {
                    end = Some(i + 1);
                    break;
                }
                c => value.push(c),
            }
        }
        attrs.insert(key.trim().to_owned(), value);
        let Some(end) = end else { break };
        rest = &after[end..];
    }
    Some((kind.to_owned(), attrs))
}

/// Catch2 v3's TeamCity reporter: a test per `testStarted`, its verdict by `testFinished`; the failure message
/// carries the test case's `file:line` first and the failed assertion's last.
#[derive(Default)]
pub struct Catch2Parser {
    verdicts: HashMap<String, Status>,
}

impl LineParser for Catch2Parser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        let Some((kind, attrs)) = service_message(line) else { return Vec::new() };
        let Some(name) = attrs.get("name").cloned() else { return Vec::new() };
        let path = vec![name.clone()];
        match kind.as_str() {
            "testStarted" => vec![result(path, Status::Running, None)],
            "testFailed" | "testIgnored" => {
                let failed = kind == "testFailed";
                let status = if failed { Status::Failed } else { Status::Skipped };
                let verdict = self.verdicts.entry(name).or_insert(status);
                if failed {
                    *verdict = Status::Failed;
                }
                let message = attrs.get("message").map(String::as_str).unwrap_or_default();
                let mut events: Vec<Event> = message
                    .lines()
                    .filter(|l| !l.trim().is_empty() && !l.chars().all(|c| c == '.'))
                    .map(|l| Event::Output { path: path.clone(), line: l.to_owned() })
                    .collect();
                let places: Vec<At> =
                    message.lines().filter_map(source_at).filter(|at| at.rest.trim().is_empty()).collect();
                if let Some(at) = places.last() {
                    events.push(location(&path, at));
                }
                events
            }
            "testStdOut" | "testStdErr" => attrs
                .get("out")
                .map(|out| out.lines().map(|l| Event::Output { path: path.clone(), line: l.to_owned() }).collect())
                .unwrap_or_default(),
            "testFinished" => {
                let status = self.verdicts.remove(&name).unwrap_or(Status::Passed);
                let ms = attrs.get("duration").and_then(|d| d.parse().ok());
                vec![result(path, status, ms)]
            }
            _ => Vec::new(),
        }
    }
}

// --- doctest ---

static DOCTEST_RULE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^={20,}$").unwrap());
static DOCTEST_DURATION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d+(?:\.\d+)?) s: (.+)$").unwrap());
static DOCTEST_ERROR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^:\s*(FATAL )?ERROR:").unwrap());

#[derive(Default)]
struct DoctestBlock {
    at: Option<At>,
    suite: Option<String>,
    name: Option<String>,
}

/// doctest's console output with `--duration=true`: a block per test case (`TEST SUITE:`, `TEST CASE:`) holding its
/// failed assertions, then `<seconds> s: <name>` once it ends. Without durations, the tests seen are reported when
/// the run ends.
#[derive(Default)]
pub struct DoctestParser {
    paths: HashMap<String, Vec<String>>,
    order: Vec<String>,
    failed: HashSet<String>,
    finished: HashSet<String>,
    block: Option<DoctestBlock>,
}

impl DoctestParser {
    fn result(&mut self, name: &str, ms: Option<f64>) -> Vec<Event> {
        let Some(path) = self.paths.get(name) else { return Vec::new() };
        if !self.finished.insert(name.to_owned()) {
            return Vec::new();
        }
        let status = if self.failed.contains(name) { Status::Failed } else { Status::Passed };
        vec![result(path.clone(), status, ms)]
    }
}

impl LineParser for DoctestParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        if DOCTEST_RULE.is_match(line) {
            self.block = Some(DoctestBlock::default());
            return Vec::new();
        }
        if line.starts_with("[doctest]") {
            self.block = None;
            return Vec::new();
        }
        if let Some(m) = DOCTEST_DURATION.captures(line) {
            self.block = None;
            let ms = m[1].parse::<f64>().ok().map(|s| (s * 1_000_000.).round() / 1000.);
            return self.result(&m[2], ms);
        }
        let Some(block) = self.block.as_mut() else { return Vec::new() };
        let Some(name) = block.name.clone() else {
            if let Some(at) = source_at(line).filter(|at| at.rest.trim_start_matches(':').trim().is_empty()) {
                block.at = Some(at);
            } else if let Some(suite) = line.strip_prefix("TEST SUITE: ") {
                block.suite = Some(suite.trim().to_owned());
            } else if let Some(name) = line.strip_prefix("TEST CASE:") {
                let name = name.trim().to_owned();
                block.name = Some(name.clone());
                if !self.paths.contains_key(&name) {
                    let path = match &block.suite {
                        Some(suite) => vec![suite.clone(), name.clone()],
                        None => vec![name.clone()],
                    };
                    let mut events = vec![result(path.clone(), Status::Running, None)];
                    if let Some(at) = &block.at {
                        events.push(location(&path, at));
                    }
                    self.paths.insert(name.clone(), path);
                    self.order.push(name);
                    return events;
                }
            }
            return Vec::new();
        };
        if line.trim().is_empty() {
            return Vec::new();
        }
        let path = self.paths[&name].clone();
        let mut events = vec![Event::Output { path: path.clone(), line: line.to_owned() }];
        if let Some(at) = source_at(line)
            && DOCTEST_ERROR.is_match(&at.rest)
            && self.failed.insert(name)
        {
            events.push(location(&path, &at));
        }
        events
    }

    fn end(&mut self) -> Vec<Event> {
        let names = self.order.clone();
        names.iter().flat_map(|name| self.result(name, None)).collect()
    }
}

// --- CTest ---

static CTEST_START: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*Start\s+\d+: (.+?)\s*$").unwrap());
static CTEST_RESULT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*\d+/\d+ Test\s+#\d+: (.+?) \.+\s*(\**)\s*(.+?)\s+(\d+(?:\.\d+)?) sec\s*$").unwrap()
});
static CTEST_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d+% tests passed|Total Test time)").unwrap());

/// CTest's progress lines (`1/3 Test #1: name ....   Passed    0.01 sec`), each test a leaf; with
/// `--output-on-failure`, the output printed after a failed test goes to that test.
#[derive(Default)]
pub struct CtestParser {
    failed_output: Option<Vec<String>>,
}

impl LineParser for CtestParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        if let Some(m) = CTEST_START.captures(line) {
            self.failed_output = None;
            return vec![result(vec![m[1].to_owned()], Status::Running, None)];
        }
        if let Some(m) = CTEST_RESULT.captures(line) {
            let path = vec![m[1].to_owned()];
            let verdict = &m[3];
            // `Not Run (Disabled)` and `Skipped` (`SKIP_RETURN_CODE`) are skips; `Not Run` alone is a missing
            // executable.
            let status = if verdict.starts_with("Passed") {
                Status::Passed
            } else if verdict.starts_with("Skipped") || verdict.starts_with("Not Run (Disabled)") {
                Status::Skipped
            } else {
                Status::Failed
            };
            let ms = m[4].parse::<f64>().ok().map(|s| (s * 1000.).round());
            let mut events = Vec::new();
            if status == Status::Failed {
                events.push(Event::Output { path: path.clone(), line: verdict.to_owned() });
                self.failed_output = Some(path.clone());
            } else {
                self.failed_output = None;
            }
            events.push(result(path, status, ms));
            return events;
        }
        if CTEST_END.is_match(line) {
            self.failed_output = None;
        }
        self.failed_output.clone().map(|path| vec![Event::Output { path, line: line.to_owned() }]).unwrap_or_default()
    }
}

// --- meson test ---

static MESON_RESULT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*\d+/\d+\s+(\S.*?)\s+(OK|FAIL|SKIP|TIMEOUT|ERROR|EXPECTEDFAIL|UNEXPECTEDPASS|INTERRUPT)\s+(\d+(?:\.\d+)?)s\b")
        .unwrap()
});

/// `meson test`'s result lines (`2/3 hello:fails   FAIL   0.01s   exit status 1`), a leaf per test under its
/// project; with `--print-errorlogs`, the log printed after a failed test goes to that test. The summary of
/// failures at the end repeats results already shown.
#[derive(Default)]
pub struct MesonParser {
    failed_output: Option<Vec<String>>,
    summary: bool,
}

impl LineParser for MesonParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        if self.summary {
            return Vec::new();
        }
        if line.trim() == "Summary of Failures:" {
            self.summary = true;
            return Vec::new();
        }
        if let Some(m) = MESON_RESULT.captures(line) {
            let path: Vec<String> = match m[1].split_once(':') {
                Some((project, name)) => vec![project.to_owned(), name.trim().to_owned()],
                None => vec![m[1].to_owned()],
            };
            let status = match &m[2] {
                "OK" | "EXPECTEDFAIL" => Status::Passed,
                "SKIP" => Status::Skipped,
                _ => Status::Failed,
            };
            let ms = m[3].parse::<f64>().ok().map(|s| (s * 1000.).round());
            self.failed_output = (status == Status::Failed).then(|| path.clone());
            return vec![result(path, status, ms)];
        }
        let Some(path) = self.failed_output.clone() else { return Vec::new() };
        // The separators around the log, and the environment line, are meson's own.
        let ornament = line.trim().chars().all(|c| matches!(c, '―' | '✀' | ' ')) || line.starts_with(">>> ");
        if ornament || line.trim().is_empty() {
            return Vec::new();
        }
        let mut events = Vec::new();
        if let Some(at) = source_at(line) {
            events.push(location(&path, &at));
        }
        events.push(Event::Output { path, line: line.to_owned() });
        events
    }
}

pub fn parser(framework: CppFramework) -> Box<dyn LineParser> {
    match framework {
        CppFramework::Gtest => Box::<GtestParser>::default(),
        CppFramework::Catch2 => Box::<Catch2Parser>::default(),
        CppFramework::Doctest => Box::<DoctestParser>::default(),
        CppFramework::Ctest => Box::<CtestParser>::default(),
        CppFramework::Meson => Box::<MesonParser>::default(),
    }
}

// --- launching ---

static DOCTEST_DURATION_ARG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^--?(dt-)?(d|duration)(=|$)").unwrap());

/// The arguments that make a test executable report what the parser reads.
pub fn reporting_args(framework: CppFramework, args: &[String]) -> Vec<String> {
    let mut args = args.to_vec();
    match framework {
        CppFramework::Catch2
            if !args.iter().any(|a| a == "-r" || a == "--reporter" || a.starts_with("--reporter=")) =>
        {
            args.extend(["--reporter".to_owned(), "teamcity".to_owned()]);
        }
        CppFramework::Doctest if !args.iter().any(|a| DOCTEST_DURATION_ARG.is_match(a)) => {
            args.push("--duration=true".to_owned());
        }
        _ => {}
    }
    args
}

/// A test declared in C / C++ source, as the gutter shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declaration {
    /// 0-based line.
    pub line: u32,
    /// `[Suite, Name]` (GoogleTest), `[name]` (Catch2, doctest).
    pub path: Vec<String>,
    pub macro_name: String,
}

static GTEST_DECL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(TEST|TEST_F|TEST_P|TYPED_TEST|TYPED_TEST_P|FRIEND_TEST)\s*\(\s*(\w+)\s*,\s*(\w+)\s*\)").unwrap()
});
static CASE_DECL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"^\s*(TEST_CASE|SCENARIO|TEST_CASE_METHOD|TEMPLATE_TEST_CASE|DOCTEST_TEST_CASE)\s*\(\s*(?:[\w:]+\s*,\s*)?"((?:[^"\\]|\\.)*)""#,
    )
    .unwrap()
});
static ESCAPED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\(.)").unwrap());

/// `TEST(Suite, Name)` and the like, and `TEST_CASE("name")`, in `content`.
pub fn declarations(content: &str) -> Vec<Declaration> {
    let mut out = Vec::new();
    for (line, text) in content.lines().enumerate() {
        let line = line as u32;
        if let Some(g) = GTEST_DECL.captures(text) {
            if &g[1] != "FRIEND_TEST" {
                out.push(Declaration {
                    line,
                    path: vec![g[2].to_owned(), g[3].to_owned()],
                    macro_name: g[1].to_owned(),
                });
            }
            continue;
        }
        if let Some(c) = CASE_DECL.captures(text) {
            let name = ESCAPED.replace_all(&c[2], "$1").into_owned();
            let name = if &c[1] == "SCENARIO" { format!("Scenario: {name}") } else { name };
            out.push(Declaration { line, path: vec![name], macro_name: c[1].to_owned() });
        }
    }
    out
}

/// Escapes the characters a Catch2 test spec or a doctest filter would read as syntax.
fn escape_spec(name: &str, special: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if special.contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

const CATCH2_SPECIAL: &str = "\\,[]*\"~";
const DOCTEST_SPECIAL: &str = "\\,*?";

/// The arguments that run only `test` of a `framework` executable.
pub fn filter(framework: CppFramework, test: &Declaration) -> Vec<String> {
    let first = test.path.first().map(String::as_str).unwrap_or_default();
    match framework {
        CppFramework::Gtest => {
            let Some(second) = test.path.get(1) else { return Vec::new() };
            // Value-parameterized: `Prefix/Suite.Name/Param`; typed: `Suite/Type.Name`; type-parameterized:
            // `Prefix/Suite/Type.Name`.
            let pattern = match test.macro_name.as_str() {
                "TEST_P" => format!("*{first}.{second}/*"),
                "TYPED_TEST_P" => format!("*/{first}/*.{second}"),
                "TYPED_TEST" => format!("{first}/*.{second}"),
                _ => format!("{first}.{second}"),
            };
            vec![format!("--gtest_filter={pattern}")]
        }
        CppFramework::Catch2 => {
            let spec = escape_spec(first, CATCH2_SPECIAL);
            // TEMPLATE_TEST_CASE("name", …, int, float) registers `name - int`, `name - float`.
            vec![if test.macro_name == "TEMPLATE_TEST_CASE" { format!("{spec} - *") } else { spec }]
        }
        CppFramework::Doctest => vec![format!("--test-case={}", escape_spec(first, DOCTEST_SPECIAL))],
        CppFramework::Ctest | CppFramework::Meson => Vec::new(),
    }
}

// --- rerun failed ---

/// Catch2 options that take a value: a word after them is not a test spec.
const CATCH2_VALUED: &[&str] = &[
    "-r",
    "--reporter",
    "-o",
    "--out",
    "-c",
    "--section",
    "-x",
    "--abortx",
    "-d",
    "--durations",
    "-D",
    "--min-duration",
    "-w",
    "--warn",
    "-v",
    "--verbosity",
    "--order",
    "--rng-seed",
    "--colour-mode",
    "--shard-count",
    "--shard-index",
    "--benchmark-samples",
    "--benchmark-resamples",
    "--benchmark-confidence-interval",
    "--benchmark-warmup-time",
];

fn without(args: &[String], drop: impl Fn(&str) -> bool, valued: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if valued.contains(&a.as_str()) {
            out.push(a.clone());
            out.extend(it.next().cloned());
        } else if !drop(a) {
            out.push(a.clone());
        }
    }
    out
}

fn regex_escape(s: &str) -> String {
    s.chars().fold(String::new(), |mut out, c| {
        if ".*+?^${}()|[]\\".contains(c) {
            out.push('\\');
        }
        out.push(c);
        out
    })
}

/// The arguments that run only the `failed` tests again, in place of the run's own filter.
pub fn rerun_args(framework: CppFramework, args: &[String], failed: &[&Vec<String>]) -> Option<Vec<String>> {
    let mut names: Vec<String> = Vec::new();
    for path in failed {
        let name = match framework {
            CppFramework::Gtest => path.join("."),
            CppFramework::Meson => path.join(":"),
            _ => path.last()?.clone(),
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    if names.is_empty() {
        return None;
    }
    let mut out;
    match framework {
        CppFramework::Gtest => {
            out = without(args, |a| a.starts_with("--gtest_filter="), &[]);
            out.push(format!("--gtest_filter={}", names.join(":")));
        }
        CppFramework::Catch2 => {
            out = without(args, |a| !a.starts_with('-'), CATCH2_VALUED);
            let specs: Vec<String> = names.iter().map(|n| escape_spec(n, CATCH2_SPECIAL)).collect();
            out.push(specs.join(","));
        }
        CppFramework::Doctest => {
            let filters = ["--test-case=", "-tc=", "--dt-test-case=", "--dt-tc="];
            out = without(args, |a| filters.iter().any(|f| a.starts_with(f)), &[]);
            let cases: Vec<String> = names.iter().map(|n| escape_spec(n, DOCTEST_SPECIAL)).collect();
            out.push(format!("--test-case={}", cases.join(",")));
        }
        CppFramework::Ctest => {
            let mut kept = Vec::new();
            let mut it = args.iter();
            while let Some(a) = it.next() {
                if a == "-R" || a == "--tests-regex" {
                    it.next();
                } else if !a.starts_with("--tests-regex=") {
                    kept.push(a.clone());
                }
            }
            out = kept;
            let alternatives: Vec<String> = names.iter().map(|n| regex_escape(n)).collect();
            out.extend(["-R".to_owned(), format!("^({})$", alternatives.join("|"))]);
        }
        CppFramework::Meson => {
            // `meson test [options] [tests]`: the tests named before go, the options stay.
            const VALUED: &[&str] = &["-C", "--suite", "--no-suite", "--setup", "--num-processes", "-t"];
            const MORE_VALUED: &[&str] = &["--timeout-multiplier", "--wrapper", "--repeat", "--test-args"];
            let mut kept = Vec::new();
            let mut it = args.iter().enumerate();
            while let Some((i, a)) = it.next() {
                if i == 0 && a == "test" || a.starts_with('-') {
                    kept.push(a.clone());
                    if VALUED.contains(&a.as_str()) || MORE_VALUED.contains(&a.as_str()) {
                        kept.extend(it.next().map(|(_, v)| v.clone()));
                    }
                }
            }
            out = kept;
            out.extend(names.iter().cloned());
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testtree::Results;

    fn parse(framework: CppFramework, text: &str) -> Results {
        let mut parser = parser(framework);
        let mut results = Results::default();
        for line in text.lines() {
            results.apply(parser.feed(line));
        }
        results.apply(parser.end());
        results
    }

    fn own(r: &Results, path: &[&str]) -> Option<Status> {
        let path: Vec<String> = path.iter().map(|s| s.to_string()).collect();
        (0..).map_while(|i| r.get(i)).find(|n| n.path == path).and_then(|n| n.own)
    }

    fn node<'a>(r: &'a Results, path: &[&str]) -> &'a crate::testtree::Node {
        let path: Vec<String> = path.iter().map(|s| s.to_string()).collect();
        (0..).map_while(|i| r.get(i)).find(|n| n.path == path).unwrap()
    }

    const GTEST: &str = "Running main() from ./googletest/src/gtest_main.cc
[==========] Running 5 tests from 3 test suites.
[----------] 3 tests from Math
[ RUN      ] Math.Adds
[       OK ] Math.Adds (0 ms)
[ RUN      ] Math.Fails
some output
/src/gt.cpp:6: Failure
Expected equality of these values:
  1 + 1
    Which is: 2
  3

[  FAILED  ] Math.Fails (3 ms)
[ RUN      ] Math.Skips
/src/gt.cpp:8: Skipped
later

[  SKIPPED ] Math.Skips (0 ms)
[ RUN      ] Nums/Param.Even/1
/src/gt.cpp:12: Failure
[  FAILED  ] Nums/Param.Even/1, where GetParam() = 3 (0 ms)
[ RUN      ] Crash.Aborts
[==========] 5 tests from 3 test suites ran. (0 ms total)
[  FAILED  ] 2 tests, listed below:
[  FAILED  ] Math.Fails
";

    #[test]
    fn googletest_output_becomes_suites_and_tests_with_the_failed_assertion() {
        let r = parse(CppFramework::Gtest, GTEST);
        assert_eq!(own(&r, &["Math", "Adds"]), Some(Status::Passed));
        assert_eq!(own(&r, &["Math", "Fails"]), Some(Status::Failed));
        assert_eq!(own(&r, &["Math", "Skips"]), Some(Status::Skipped));
        assert_eq!(own(&r, &["Nums/Param", "Even/1"]), Some(Status::Failed));
        // A crash ends the run without a verdict.
        assert_eq!(own(&r, &["Crash", "Aborts"]), Some(Status::Failed));
        let fails = node(&r, &["Math", "Fails"]);
        assert_eq!(fails.ms, Some(3.));
        assert_eq!(fails.location.as_ref().map(|t| (t.path.as_str(), t.line)), Some(("/src/gt.cpp", Some(6))));
        assert!(fails.output.iter().any(|l| l == "some output"), "{:?}", fails.output);
        assert_eq!(r.counts().failed, 3);
    }

    const CATCH2: &str = "##teamcity[testSuiteStarted name='ct']
##teamcity[testStarted name='adds, with |[comma|]']
##teamcity[testFinished name='adds, with |[comma|]' duration='0']
##teamcity[testStarted name='fails']
##teamcity[testFailed name='fails' message='/src/ct.cpp:4|n........|n|n/src/ct.cpp:6|nexpression failed|n  CHECK( x == 2 )|nwith expansion:|n  1 == 2|n']
##teamcity[testFinished name='fails' duration='2']
##teamcity[testStarted name='skips']
##teamcity[testIgnored name='skips' message='/src/ct.cpp:8|n........|n|n/src/ct.cpp:8|nexplicit skip with message:|n  \"later\"']
##teamcity[testFinished name='skips' duration='1']
##teamcity[testStarted name='sized - int']
##teamcity[testFinished name='sized - int' duration='0']
##teamcity[testSuiteFinished name='ct']";

    #[test]
    fn catch2_teamcity_messages_become_tests_located_at_the_failed_assertion() {
        let r = parse(CppFramework::Catch2, CATCH2);
        assert_eq!(own(&r, &["adds, with [comma]"]), Some(Status::Passed));
        assert_eq!(own(&r, &["fails"]), Some(Status::Failed));
        assert_eq!(own(&r, &["skips"]), Some(Status::Skipped));
        assert_eq!(own(&r, &["sized - int"]), Some(Status::Passed));
        let fails = node(&r, &["fails"]);
        assert_eq!(fails.location.as_ref().map(|t| t.line), Some(Some(6)));
        assert!(fails.output.iter().any(|l| l.contains("CHECK( x == 2 )")), "{:?}", fails.output);
        assert_eq!(fails.ms, Some(2.));
    }

    const DOCTEST: &str = "[doctest] doctest version is \"2.4.11\"
===============================================================================
/src/dt.cpp:4:
TEST SUITE: calc
TEST CASE:  adds

0.000005 s: adds
===============================================================================
/src/dt.cpp:5:
TEST SUITE: calc
TEST CASE:  fails

/src/dt.cpp:5: ERROR: CHECK( 1 + 1 == 3 ) is NOT correct!
  values: CHECK( 2 == 3 )

0.000072 s: fails
===============================================================================
/src/dt.cpp:7:
TEST CASE:  free

0.000003 s: free
===============================================================================
[doctest] test cases: 3 | 2 passed | 1 failed | 0 skipped";

    #[test]
    fn doctest_blocks_become_suites_and_cases() {
        let r = parse(CppFramework::Doctest, DOCTEST);
        assert_eq!(own(&r, &["calc", "adds"]), Some(Status::Passed));
        assert_eq!(own(&r, &["calc", "fails"]), Some(Status::Failed));
        assert_eq!(own(&r, &["free"]), Some(Status::Passed));
        let fails = node(&r, &["calc", "fails"]);
        assert_eq!(fails.location.as_ref().map(|t| t.line), Some(Some(5)));
        assert!(fails.output.iter().any(|l| l.contains("values: CHECK( 2 == 3 )")));
        // Without durations, the cases seen are reported when the run ends.
        let r = parse(CppFramework::Doctest, &DOCTEST.replace("0.000005 s: adds", ""));
        assert_eq!(own(&r, &["calc", "adds"]), Some(Status::Passed));
    }

    const CTEST: &str = "Test project /b
    Start 1: Math.Adds
1/4 Test #1: Math.Adds ........................   Passed    0.00 sec
    Start 2: Math.Fails
2/4 Test #2: Math.Fails .......................***Failed    0.02 sec
[ RUN      ] Math.Fails
/src/gt.cpp:6: Failure
    Start 3: Math.Skips
3/4 Test #3: Math.Skips .......................***Skipped   0.00 sec
    Start 4: missing
4/4 Test #4: missing ..........................***Not Run   0.00 sec

50% tests passed, 2 tests failed out of 4
";

    #[test]
    fn ctest_progress_lines_become_one_leaf_per_test() {
        let r = parse(CppFramework::Ctest, CTEST);
        assert_eq!(own(&r, &["Math.Adds"]), Some(Status::Passed));
        assert_eq!(own(&r, &["Math.Fails"]), Some(Status::Failed));
        assert_eq!(own(&r, &["Math.Skips"]), Some(Status::Skipped));
        assert_eq!(own(&r, &["missing"]), Some(Status::Failed));
        let fails = node(&r, &["Math.Fails"]);
        assert_eq!(fails.ms, Some(20.));
        assert!(fails.output.iter().any(|l| l.contains("gt.cpp:6: Failure")), "{:?}", fails.output);
        assert!(!node(&r, &["missing"]).output.iter().any(|l| l.contains("tests passed")));
    }

    #[test]
    fn the_reporting_arguments_are_added_once() {
        let s = |v: &[&str]| v.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        assert_eq!(reporting_args(CppFramework::Catch2, &s(&["x"])), s(&["x", "--reporter", "teamcity"]));
        assert_eq!(reporting_args(CppFramework::Catch2, &s(&["-r", "junit"])), s(&["-r", "junit"]));
        assert_eq!(reporting_args(CppFramework::Doctest, &[]), s(&["--duration=true"]));
        assert_eq!(reporting_args(CppFramework::Doctest, &s(&["-d"])), s(&["-d"]));
        assert_eq!(reporting_args(CppFramework::Gtest, &[]), s(&[]));
    }

    #[test]
    fn declarations_and_their_filters() {
        let source = r#"TEST(Math, Adds) {}
TEST_F(Fix, Works) {}
TEST_P(Param, Even) {}
TYPED_TEST(Typed, Sizes) {}
TYPED_TEST_P(TypedP, Sizes) {}
  FRIEND_TEST(Math, Adds);
TEST_CASE("adds, with [comma] \"quoted\"", "[math]") {}
SCENARIO("vectors grow") {}
TEMPLATE_TEST_CASE("sized", "", int, long) {}
TEST_CASE_METHOD(Fixture, "uses the fixture") {}
"#;
        let found = declarations(source);
        let paths: Vec<(u32, Vec<String>)> = found.iter().map(|d| (d.line, d.path.clone())).collect();
        let p = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            paths,
            vec![
                (0, p(&["Math", "Adds"])),
                (1, p(&["Fix", "Works"])),
                (2, p(&["Param", "Even"])),
                (3, p(&["Typed", "Sizes"])),
                (4, p(&["TypedP", "Sizes"])),
                (6, p(&["adds, with [comma] \"quoted\""])),
                (7, p(&["Scenario: vectors grow"])),
                (8, p(&["sized"])),
                (9, p(&["uses the fixture"])),
            ]
        );
        let gtest: Vec<Vec<String>> = found[..5].iter().map(|d| filter(CppFramework::Gtest, d)).collect();
        assert_eq!(
            gtest,
            vec![
                p(&["--gtest_filter=Math.Adds"]),
                p(&["--gtest_filter=Fix.Works"]),
                p(&["--gtest_filter=*Param.Even/*"]),
                p(&["--gtest_filter=Typed/*.Sizes"]),
                p(&["--gtest_filter=*/TypedP/*.Sizes"]),
            ]
        );
        assert_eq!(filter(CppFramework::Catch2, &found[5]), p(&[r#"adds\, with \[comma\] \"quoted\""#]));
        assert_eq!(filter(CppFramework::Catch2, &found[7]), p(&["sized - *"]));
        let case = Declaration { line: 0, path: p(&["a, b*"]), macro_name: "TEST_CASE".into() };
        assert_eq!(filter(CppFramework::Doctest, &case), p(&[r"--test-case=a\, b\*"]));
    }

    #[test]
    fn rerun_replaces_the_runs_own_filter_with_the_failed_tests() {
        let p = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (a, b) = (p(&["Math", "Fails"]), p(&["Nums/Param", "Even/1"]));
        assert_eq!(
            rerun_args(CppFramework::Gtest, &p(&["--gtest_filter=Math.*", "--x"]), &[&a, &b]),
            Some(p(&["--x", "--gtest_filter=Math.Fails:Nums/Param.Even/1"]))
        );
        let (c, d) = (p(&["fails"]), p(&["with, comma"]));
        assert_eq!(
            rerun_args(CppFramework::Catch2, &p(&["[math]", "--reporter", "teamcity"]), &[&c, &d]),
            Some(p(&["--reporter", "teamcity", r"fails,with\, comma"]))
        );
        let e = p(&["calc", "fails"]);
        assert_eq!(
            rerun_args(CppFramework::Doctest, &p(&["--test-case=x", "--duration=true"]), &[&e]),
            Some(p(&["--duration=true", "--test-case=fails"]))
        );
        let (f, g) = (p(&["Math.Fails"]), p(&["a+b"]));
        assert_eq!(
            rerun_args(CppFramework::Ctest, &p(&["--test-dir", "build", "-R", "Math"]), &[&f, &g]),
            Some(p(&["--test-dir", "build", "-R", r"^(Math\.Fails|a\+b)$"]))
        );
        assert_eq!(rerun_args(CppFramework::Gtest, &[], &[]), None);
        let h = p(&["hello", "fails"]);
        assert_eq!(
            rerun_args(CppFramework::Meson, &p(&["test", "-C", "build", "--print-errorlogs", "hello:old"]), &[&h]),
            Some(p(&["test", "-C", "build", "--print-errorlogs", "hello:fails"]))
        );
    }

    const MESON: &str = "ninja: no work to do.
1/3 hello:passes  OK              0.01s
2/3 hello:skipped SKIP            0.01s   exit status 77
3/3 hello:fails   FAIL            0.01s   exit status 1
>>> MALLOC_PERTURB_=57 /b/build/check
――――――――――――― ✀  ―――――――――――――
stderr:
check.c:1: expected 2, got 3
――――――――――――――――――――――――――――


Summary of Failures:

3/3 hello:fails   FAIL            0.01s   exit status 1

Ok:                1
Fail:              1
";

    #[test]
    fn meson_results_become_leaves_under_their_project() {
        let r = parse(CppFramework::Meson, MESON);
        assert_eq!(own(&r, &["hello", "passes"]), Some(Status::Passed));
        assert_eq!(own(&r, &["hello", "skipped"]), Some(Status::Skipped));
        assert_eq!(own(&r, &["hello", "fails"]), Some(Status::Failed));
        let fails = node(&r, &["hello", "fails"]);
        assert_eq!(fails.ms, Some(10.));
        assert_eq!(fails.output, ["stderr:", "check.c:1: expected 2, got 3"]);
    }
}
