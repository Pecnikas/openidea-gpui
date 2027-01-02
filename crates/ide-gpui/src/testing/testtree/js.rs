//! Jest and Vitest: their console output, the JSON report, and running failed tests of every JavaScript runner again.

use super::*;

/// What starts the runner's JSON report line on stdout, which the console hides ([`with_report`]).
pub fn js_report(config: &RunConfig) -> Option<&'static str> {
    if framework_of(config) != Some(Framework::Js) {
        return None;
    }
    let args = || config.args.iter().map(String::as_str);
    if args().any(|a| a == "--json") {
        Some(jsrecords::JEST_REPORT)
    } else if args().any(|a| a == "--reporter=json") {
        Some(jsrecords::VITEST_REPORT)
    } else {
        None
    }
}

/// The Jest or Vitest a JS run starts: the gutter's runner, `npx jest …`, or a `package.json` script that is the
/// runner alone (`jest`, `OPENIDEA_FAIL=1 vitest run`), read from the package in the run's folder.
pub(super) fn js_runner(config: &RunConfig, root: Option<&Path>) -> Option<JsTestRunner> {
    if let Some(name) = config.extras.test_runner.as_deref() {
        return JsTestRunner::named(name);
    }
    let program = std::path::Path::new(&config.command).file_stem()?.to_string_lossy().into_owned();
    let mut args = config.args.iter().map(String::as_str);
    let script = match program.as_str() {
        "npx" | "bunx" => return JsTestRunner::named(args.next()?),
        "pnpm" | "yarn" if config.args.first().is_some_and(|a| a == "exec") => {
            return JsTestRunner::named(config.args.get(1)?);
        }
        "npm" | "pnpm" | "yarn" | "bun" => match args.next()? {
            "run" | "run-script" => args.next()?,
            "test" | "t" if program != "bun" => "test",
            _ => return None,
        },
        other => return JsTestRunner::named(other),
    };
    let dir = run_dir(config.cwd.as_deref(), root)?;
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("package.json")).ok()?).ok()?;
    let script = json["scripts"][script].as_str()?;
    // Only a single invocation can receive the reporter options safely.
    if script.contains(['&', '|', ';', '<', '>', '`', '(', '\n', '\r']) {
        return None;
    }
    crate::exec::targets::script_runner(script)
}

/// A Jest or Vitest run prints its own JSON report on stdout for the test tree, the console keeping its usual output:
/// `--json --testLocationInResults` (Jest prints the rest to stderr), `--reporter=default --reporter=json` (Vitest);
/// after `--` for a `package.json` script. `dotnet test` writes a TRX report. `root` is the project's, for a script's
/// package and `global.json`.
pub fn with_report(mut config: RunConfig, root: Option<&std::path::Path>) -> RunConfig {
    if framework_of(&config) == Some(Framework::Dotnet) {
        let dir = run_dir(config.cwd.as_deref(), root);
        return crate::lang::dotnet::dotnettests::with_report(config, dir.as_deref());
    }
    if framework_of(&config) != Some(Framework::Js) || js_report(&config).is_some() {
        return config;
    }
    let extra: &[&str] = match js_runner(&config, root) {
        Some(JsTestRunner::Jest) => &["--json", "--testLocationInResults"],
        Some(JsTestRunner::Vitest) => &["--reporter=default", "--reporter=json"],
        _ => return config,
    };
    config.args = append_script_args(&config.command, &config.args, extra.iter().map(|a| (*a).to_owned()).collect());
    config
}

const PASS_MARKS: &str = "\u{2713}\u{2714}\u{221a}";
const FAIL_MARKS: &str = "\u{2715}\u{00d7}\u{2717}\u{2716}";
const SKIP_MARKS: &str = "\u{25cb}\u{2193}\u{2298}\u{270e}";
const TEST_FILE: &str = r"[^\s>()]+\.(?:[cm]?[jt]sx?|vue|svelte|astro)";

static JS_FILE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"^\s*(PASS|FAIL)\s+({TEST_FILE})(?:\s+\(.*\))?\s*$")).expect("a valid pattern")
});
static VITEST_FAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^\s*FAIL\s+({TEST_FILE})\s+>\s+(.+?)\s*$")).expect("a valid pattern"));
static JEST_FAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*\u{25cf} (.+)$").expect("a valid pattern"));
static VITEST_CONSOLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"^(?:stdout|stderr) \| ({TEST_FILE})(?:\s+>\s+(.+?))?\s*$")).expect("a valid pattern")
});
static JS_LOCATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?:\(|\s|^)(?:file://)?((?:/|\.{{0,2}}/?)?{TEST_FILE}):(\d+):(\d+)\)?"))
        .expect("a valid pattern")
});
static JEST_SUMMARY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^Tests:\s+(.+?)\s*$").expect("a valid pattern"));
static VITEST_SUMMARY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*Tests\s+(.+?)\s+\((\d+)\)\s*$").expect("a valid pattern"));
static JS_TIME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(?:Time:|Duration)\s+([\d.]+\s*m?s)").expect("a valid pattern"));
static TRAILING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+\(?(\d+(?:\.\d+)?\s?m?s)\)?\s*$").expect("a valid pattern"));
static FILE_COUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+\((\d+) tests?(?:\s*\|[^)]*)?\)").expect("a valid pattern"));
static FILE_START: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^({TEST_FILE})(\s|$)")).expect("a valid pattern"));
static JS_COUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+) (passed|failed|skipped|todo|pending)").expect("a valid pattern"));
/// Vitest 3+ adds to a duration: `5ms (retry x1) (repeat x2) 12 MB heap used`, `0ms [why it was skipped]`.
static VITEST_NOTES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"( \d+ms)(?: \(retry x\d+\))?(?: \(repeat x\d+\))?(?: \d+ MB heap used)?$").expect("a valid pattern")
});
static VITEST_SKIP_NOTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.* \d+ms) \[.*\]$").expect("a valid pattern"));
static SPLIT_GT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+(?:>|\u{203a})\s+").expect("a valid pattern"));

fn skip_chars(s: &str, n: usize) -> &str {
    s.char_indices().nth(n).map_or("", |(i, _)| &s[i..])
}

pub(super) fn names(text: &str) -> Vec<String> {
    SPLIT_GT.split(text).map(str::to_owned).collect()
}

#[derive(Default)]
pub struct JsParser {
    file: Option<String>,
    describes: Vec<(usize, String)>,
    verbose_block: bool,
    failure: Option<Vec<String>>,
    located: bool,
    console_of: Option<Vec<String>>,
    counts: (u32, u32, u32),
    ms: Option<f64>,
}

impl JsParser {
    pub(super) fn summary(&self) -> Event {
        Event::Summary { passed: self.counts.0, failed: self.counts.1, skipped: self.counts.2, ms: self.ms }
    }

    fn read_counts(&mut self, text: &str) {
        self.counts = (0, 0, 0);
        for m in JS_COUNT.captures_iter(text) {
            let n: u32 = m[1].parse().unwrap_or(0);
            match &m[2] {
                "passed" => self.counts.0 = n,
                "failed" => self.counts.1 = n,
                _ => self.counts.2 += n,
            }
        }
    }

    fn pop_to(&mut self, indent: usize) {
        while self.describes.last().is_some_and(|d| d.0 >= indent) {
            self.describes.pop();
        }
    }

    fn start_failure(&mut self, path: Vec<String>) {
        self.failure = Some(path);
        self.located = false;
    }

    pub(super) fn at(&self, loc: &regex::Captures) -> FileTarget {
        target(&loc[1], &loc[2], Some(&loc[3]), false)
    }
}

impl LineParser for JsParser {
    fn feed(&mut self, raw: &str) -> Vec<Event> {
        let mut events = Vec::new();
        let line = raw.trim_end();
        if let Some(path) = self.console_of.clone() {
            if line.is_empty() {
                self.console_of = None;
            } else {
                events.push(Event::Output { path, line: raw.to_owned() });
            }
            return events;
        }
        if let Some(m) = VITEST_CONSOLE.captures(line) {
            let mut path = vec![m[1].to_owned()];
            path.extend(m.get(2).map(|r| names(r.as_str())).unwrap_or_default());
            self.console_of = Some(path);
            return events;
        }
        if let Some(m) = JS_FILE.captures(line) {
            self.file = Some(m[2].to_owned());
            self.describes.clear();
            self.verbose_block = true;
            self.failure = None;
            events.push(result(
                vec![m[2].to_owned()],
                if &m[1] == "PASS" { Status::Passed } else { Status::Failed },
                None,
            ));
            return events;
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with('\u{23af}') {
            self.failure = None;
            return events;
        }
        if let Some(m) = VITEST_FAIL.captures(line) {
            let mut path = vec![m[1].to_owned()];
            path.extend(names(&m[2]));
            events.push(result(path.clone(), Status::Failed, None));
            self.start_failure(path);
            return events;
        }
        if let Some(m) = JEST_SUMMARY.captures(line).or_else(|| VITEST_SUMMARY.captures(line)) {
            self.read_counts(&m[1]);
            events.push(self.summary());
            self.failure = None;
            return events;
        }
        if let Some(m) = JS_TIME.captures(line) {
            self.ms = duration_ms(&m[1]);
            events.push(self.summary());
            return events;
        }
        let indent = line.chars().count() - trimmed.chars().count();
        let mark = trimmed.chars().next();
        let second_is_space = trimmed.chars().nth(1) == Some(' ');
        let status = mark.filter(|_| second_is_space).and_then(|c| {
            if PASS_MARKS.contains(c) {
                Some(Status::Passed)
            } else if FAIL_MARKS.contains(c) {
                Some(Status::Failed)
            } else if SKIP_MARKS.contains(c) {
                Some(Status::Skipped)
            } else {
                None
            }
        });
        let trailing = |body: &str| TRAILING.captures(body).and_then(|m| duration_ms(&m[1]));
        if matches!(mark, Some('\u{276f}' | '\u{2192}')) {
            let body = &*VITEST_NOTES.replace(skip_chars(trimmed, 2), "$1");
            if let Some(path) = self.failure.as_ref().filter(|_| !self.located)
                && let Some(loc) = JS_LOCATION.captures(body)
            {
                events.push(Event::Location { path: path.clone(), target: self.at(&loc) });
                self.located = true;
                return events;
            }
            if let Some(f) = FILE_START.captures(body).filter(|_| FILE_COUNT.is_match(body)) {
                self.file = Some(f[1].to_owned());
                events.push(result(vec![f[1].to_owned()], Status::Failed, trailing(body)));
                return events;
            }
            static SUITE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+?) \(\d+\)$").expect("a valid pattern"));
            if let Some(s) = SUITE.captures(body).filter(|_| self.file.is_some() && self.failure.is_none()) {
                self.pop_to(indent);
                self.describes.push((indent, s[1].to_owned()));
                return events;
            }
            if let Some(path) = self.failure.clone() {
                events.push(Event::Output { path, line: raw.to_owned() });
            }
            return events;
        }
        if let Some(status) = status {
            let notes = if status == Status::Skipped { &VITEST_SKIP_NOTE } else { &VITEST_NOTES };
            let mut body = notes.replace(skip_chars(trimmed, 2), "$1").into_owned();
            let ms = trailing(&body);
            body = TRAILING.replace(&body, "").into_owned();
            if let Some(f) = FILE_START.captures(&body) {
                let rest = &body[f[1].len()..];
                let file = f[1].to_owned();
                if let Some(sub) =
                    rest.strip_prefix(char::is_whitespace).and_then(|r| r.trim_start().strip_prefix("> "))
                {
                    let mut path = vec![file];
                    path.extend(names(sub.trim()));
                    events.push(result(path, status, ms));
                } else {
                    self.file = Some(file.clone());
                    self.describes.clear();
                    events.push(result(vec![file], status, ms));
                }
                return events;
            }
            body = FILE_COUNT.replace(&body, "").into_owned();
            self.pop_to(indent);
            let mut path: Vec<String> = self.file.iter().cloned().collect();
            path.extend(self.describes.iter().map(|d| d.1.clone()));
            path.extend(names(&body));
            events.push(result(path, status, ms));
            return events;
        }
        if let Some(m) = JEST_FAIL.captures(line) {
            let parts: Vec<String> = m[1].split(" \u{203a} ").map(str::trim).map(str::to_owned).collect();
            if parts[0] == "Test suite failed to run" {
                if let Some(f) = self.file.clone() {
                    self.start_failure(vec![f]);
                }
            } else {
                let mut path: Vec<String> = self.file.iter().cloned().collect();
                path.extend(parts);
                events.push(result(path.clone(), Status::Failed, None));
                self.start_failure(path);
            }
            self.verbose_block = false;
            return events;
        }
        if self.verbose_block && self.file.is_some() && !trimmed.is_empty() && indent > 0 && self.failure.is_none() {
            self.pop_to(indent);
            self.describes.push((indent, trimmed.to_owned()));
            return events;
        }
        if self.verbose_block && trimmed.is_empty() {
            self.verbose_block = false;
        }
        if let Some(path) = self.failure.clone() {
            events.push(Event::Output { path: path.clone(), line: raw.to_owned() });
            if !self.located && !line.contains("node_modules") {
                let frame = line.split_whitespace().any(|w| w == "at") || trimmed.starts_with('\u{276f}');
                if let Some(loc) = JS_LOCATION.captures(line).filter(|_| frame) {
                    self.located = true;
                    events.push(Event::Location { path, target: self.at(&loc) });
                }
            }
        }
        events
    }
}

pub(super) fn js_args(config: &RunConfig, failed: &[&Vec<String>]) -> Option<Vec<String>> {
    let (mut extra, names) = files_and_names(failed)?;
    let dashes = config.args.iter().position(|a| a == "--");
    let flags = ["-t", "--testNamePattern"];
    let args = match dashes {
        None => drop_flag(&config.args, &flags),
        Some(i) => config.args[..i]
            .iter()
            .cloned()
            .chain(["--".to_owned()])
            .chain(drop_flag(&config.args[i + 1..], &flags))
            .collect(),
    };
    extra.retain(|file| !args.contains(file));
    if !names.is_empty() {
        extra.extend(["-t".to_owned(), js_names_pattern(config, failed)]);
    }
    Some(append_script_args(&config.command, &args, extra))
}

/// Jest 30's options that take a value (`jest --help`), aliases included.
const JEST_VALUE_FLAGS: &str = "-c --config -w --maxWorkers -t --testNamePattern --env --testEnvironment --cacheDirectory \
    --changedSince --collectCoverageFrom --coverageDirectory --coverageProvider --coverageThreshold --filter \
    --globalSetup --globalTeardown --globals --haste --maxConcurrency --moduleNameMapper --notifyMode \
    --openHandlesTimeout --outputFile --preset --prettierPath --resolver --rootDir --runner --seed --shard \
    --testEnvironmentOptions --testFailureExitCode --testResultsProcessor --testRunner --testSequencer --testTimeout \
    --transform --workerGracefulExitTimeout";

/// Jest's array options, which take every argument up to the next option.
const JEST_ARRAY_FLAGS: &str = "--coveragePathIgnorePatterns --coverageReporters --ignoreProjects --moduleDirectories \
    --moduleFileExtensions --modulePathIgnorePatterns --modulePaths --projects --reporters --roots --selectProjects \
    --setupFiles --setupFilesAfterEnv --snapshotSerializers --testMatch --testPathIgnorePatterns --testPathPatterns \
    --testRegex --transformIgnorePatterns --unmockedModulePathPatterns --watchPathIgnorePatterns";

/// Vitest 5's options that take a value (`vitest --help`), optional ones (`--changed [since]`) and nested ones included.
const VITEST_VALUE_FLAGS: &str = "-c -p -r -t -u --api --attachmentsDir --bail --browser --changed --config \
    --configLoader --diff --dir --environment --exclude --execArgv --experimental --fsModuleCachePath --hookTimeout \
    --inspect --inspectBrk --listTags --maxConcurrency --maxWorkers --mergeReports --mode --outputFile --pool --project \
    --repeats --reporter --retry --root --sequence --shard --silent --slowTestThreshold --tagsFilter --teardownTimeout \
    --testNamePattern --testTimeout --update --vmMemoryLimit --browser.connectTimeout --browser.detailsPanelPosition \
    --browser.locators --browser.name --browser.trace --browser.traceView.mode --coverage.changed \
    --coverage.customProviderModule --coverage.exclude --coverage.htmlDir --coverage.ignoreClassMethods \
    --coverage.include --coverage.processingConcurrency --coverage.provider --coverage.reporter \
    --coverage.reportsDirectory --coverage.thresholds.autoUpdate --coverage.thresholds.branches \
    --coverage.thresholds.functions --coverage.thresholds.lines --coverage.thresholds.perFile \
    --coverage.thresholds.statements --coverage.watermarks.branches --coverage.watermarks.functions \
    --coverage.watermarks.lines --coverage.watermarks.statements --diff.aAnnotation --diff.aIndicator \
    --diff.bAnnotation --diff.bIndicator --diff.commonIndicator --diff.contextLines \
    --diff.emptyFirstOrLastLinePlaceholder --diff.maxDepth --diff.truncateAnnotation --diff.truncateThreshold \
    --expect.poll.interval --expect.poll.timeout --experimental.importDurations.limit \
    --experimental.importDurations.print --experimental.importDurations.thresholds.danger \
    --experimental.importDurations.thresholds.warn --experimental.vcsProvider --retry.condition --retry.count \
    --retry.delay --sequence.hooks --sequence.seed --sequence.setupFiles --typecheck.checker --typecheck.spawnTimeout \
    --typecheck.tsconfig";

/// Whether `arg` is one of `flags`, spelled in camelCase or kebab-case as both runners take.
fn js_flag_in(flags: &str, arg: &str) -> bool {
    let name = arg.trim_start_matches('-');
    let mut camel = arg[..arg.len() - name.len()].to_owned();
    let mut upper = false;
    for c in name.chars() {
        match c {
            '-' => upper = true,
            c if upper => {
                camel.extend(c.to_uppercase());
                upper = false;
            }
            c => camel.push(c),
        }
    }
    flags.split_ascii_whitespace().any(|f| f == camel)
}

/// [`js_args`] for the failed tests of one file alone, as `-u` needs: the run's own file filters would add their
/// files (the filters are alternatives), so they go, and Jest takes the file as an exact path. Vitest has no exact
/// form: it matches the path, folders included, as part of the file's path.
pub(super) fn js_file_args(config: &RunConfig, failed: &[&Vec<String>]) -> Option<Vec<String>> {
    let (files, names) = files_and_names(failed)?;
    let jest = js_report(config)? == jsrecords::JEST_REPORT;
    let args = &config.args;
    let first = |n: usize| args.get(n).map(String::as_str);
    let mut start = match args.iter().position(|a| a == "--") {
        Some(i) => i + 1,
        None => match std::path::Path::new(&config.command).file_stem().and_then(|s| s.to_str()) {
            Some("npx" | "bunx") => 1,
            Some("pnpm" | "yarn") if first(0) == Some("exec") => 2,
            Some("npm" | "pnpm" | "yarn" | "bun") if matches!(first(0), Some("run" | "run-script")) => 2,
            Some("npm" | "pnpm" | "yarn" | "bun") => 1,
            _ => 0,
        },
    };
    if !jest && matches!(first(start), Some("run" | "watch" | "dev" | "related" | "bench")) {
        start += 1;
    }
    let start = start.min(args.len());
    let (values, arrays) = if jest { (JEST_VALUE_FLAGS, JEST_ARRAY_FLAGS) } else { (VITEST_VALUE_FLAGS, "") };
    let (mut value, mut array) = (false, false);
    let options = drop_flag(&args[start..], &["-t", "--testNamePattern", "--testPathPattern", "--testPathPatterns"])
        .into_iter()
        .filter(|a| {
            if a.starts_with('-') {
                (value, array) = (js_flag_in(values, a), js_flag_in(arrays, a));
                return true;
            }
            std::mem::take(&mut value) || array
        });
    let kept: Vec<String> = args[..start].iter().cloned().chain(options).collect();
    let mut extra: Vec<String> = jest.then(|| "--runTestsByPath".to_owned()).into_iter().chain(files).collect();
    if !names.is_empty() {
        extra.extend(["-t".to_owned(), js_names_pattern(config, failed)]);
    }
    Some(append_script_args(&config.command, &kept, extra))
}

/// The `-t` pattern of the failed tests' full names. Vitest 5 joins the names of the describe blocks by " > ",
/// earlier versions and Jest by a space.
fn js_names_pattern(config: &RunConfig, failed: &[&Vec<String>]) -> String {
    let vitest = match js_report(config) {
        Some(report) => report != jsrecords::JEST_REPORT,
        None => std::iter::once(&config.command).chain(&config.args).any(|a| a.contains("vitest")),
    };
    let separator = if vitest { " (?:> )?" } else { " " };
    let names = failed.iter().filter(|p| p.len() > 1);
    let names = names.map(|p| p[1..].iter().map(|n| escape_regex(n)).collect::<Vec<_>>().join(separator));
    format!("^(?:{})$", unique(names).join("|"))
}

/// The files of `failed` (records start with the file) and the full names of its tests (describe chain and name).
fn files_and_names(failed: &[&Vec<String>]) -> Option<(Vec<String>, Vec<String>)> {
    let files = unique(failed.iter().map(|p| p[0].clone()));
    let names = unique(failed.iter().filter(|p| p.len() > 1).map(|p| p[1..].join(" ")));
    (!files.is_empty()).then_some((files, names))
}

fn any_of(names: &[String]) -> String {
    names.iter().map(|n| escape_regex(n)).collect::<Vec<_>>().join("|")
}

/// `args` with `extra` appended, after `--` when `command` runs a `package.json` script (`npm run test -- …`).
pub(crate) fn append_script_args(command: &str, args: &[String], extra: Vec<String>) -> Vec<String> {
    let base = std::path::Path::new(command).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let script = base == "npm"
        || (base == "pnpm" && args.first().is_none_or(|a| a != "exec"))
        || (matches!(base.as_str(), "yarn" | "bun") && args.first().is_some_and(|a| a == "run"));
    let mut out = args.to_vec();
    if script && !args.iter().any(|a| a == "--") {
        out.push("--".into());
    }
    out.extend(extra);
    out
}

/// node:test: the failed files narrow the run, the names go through `NODE_OPTIONS` (`jsrecords::with_name_pattern`).
pub(super) fn rerun_node_test(config: &RunConfig, failed: &[&Vec<String>]) -> Option<RunConfig> {
    let (files, names) = files_and_names(failed)?;
    let mut env = config.env.clone();
    if !names.is_empty() {
        jsrecords::with_name_pattern(&mut env, &format!("^(?:{})$", any_of(&names)));
    }
    // A file named again would run twice: the failed files replace the run's own.
    let kept: Vec<String> = config.args.iter().filter(|a| !files.contains(a)).cloned().collect();
    Some(RunConfig { args: append_script_args(&config.command, &kept, files), env, ..config.clone() })
}

/// Playwright's `-g` matches the project, file, describe chain, name and tags of a test, joined by spaces. A run with
/// several projects has the project (`[chromium]`) below the file: the pattern leaves it out.
pub(super) fn playwright_args(config: &RunConfig, failed: &[&Vec<String>]) -> Option<Vec<String>> {
    let files = unique(failed.iter().map(|p| p[0].clone()));
    let project = |n: &String| n.starts_with('[') && n.ends_with(']');
    let names = failed.iter().map(|p| p[1..].iter().skip_while(|n| project(n)).cloned().collect::<Vec<_>>().join(" "));
    let names = unique(names.filter(|n| !n.is_empty()));
    let flags = ["-g", "--grep"];
    let base: Vec<String> =
        drop_flag(&config.args, &flags).into_iter().filter(|a| !files.contains(a) && a != "--last-failed").collect();
    let mut extra = files;
    // A file that failed as a whole has no test to name.
    if !names.is_empty() && failed.iter().all(|p| p.len() > 1) {
        extra.extend(["-g".to_owned(), format!(" (?:{})( @.*)?$", any_of(&names))]);
    }
    Some(append_script_args(&config.command, &base, extra))
}

/// Mocha's `--grep` matches a test's full title: its describe chain and name, space separated.
pub(super) fn mocha_args(config: &RunConfig, failed: &[&Vec<String>]) -> Option<Vec<String>> {
    let (files, names) = files_and_names(failed)?;
    let flags = ["-g", "--grep", "-f", "--fgrep"];
    let base: Vec<String> = drop_flag(&config.args, &flags).into_iter().filter(|a| !files.contains(a)).collect();
    let mut extra = files;
    if !names.is_empty() {
        extra.extend(["--grep".to_owned(), format!("^(?:{})$", any_of(&names))]);
    }
    Some(append_script_args(&config.command, &base, extra))
}

/// Jasmine's `--filter=` matches a spec's full name; a failed suite (`afterAll`) has no spec of its name: its name
/// followed by a space matches its specs.
pub(super) fn jasmine_args(config: &RunConfig, failed: &[&Vec<String>]) -> Option<Vec<String>> {
    let (files, names) = files_and_names(failed)?;
    let base: Vec<String> = drop_flag(&config.args, &["--filter"]).into_iter().filter(|a| !files.contains(a)).collect();
    let mut extra = files;
    if !names.is_empty() {
        extra.push(format!("--filter=^(?:{})(?: |$)", any_of(&names)));
    }
    Some(append_script_args(&config.command, &base, extra))
}
