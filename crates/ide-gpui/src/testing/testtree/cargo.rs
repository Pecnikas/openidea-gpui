//! `cargo test` (libtest), its doctests and benchmarks (Criterion), and `cargo nextest`: reading their output and running
//! failed tests again.

use super::*;

static RUNNING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s+Running (?:unittests )?(\S+) \(.+\)$").expect("a valid pattern"));
static DOCTESTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*Doc-tests (\S+)").expect("a valid pattern"));
static TEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^test (.+?) \.\.\. (ok|FAILED|ignored|bench)(?:,.*?|(:.*?))?(?:\s+<([\d.]+s)>)?$")
        .expect("a valid pattern")
});
/// What libtest appends to the name of a test that isn't run plainly; `cargo bench` pads the names to one width before.
static TEST_MODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s*(?: - (?:should panic|compile fail|compile))?$").expect("a valid pattern"));
/// A doctest's name: `src/lib.rs - Inv::new (line 15) - compile`.
static DOCTEST_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.+?) - (.* \(line (\d+)\).*)$").expect("a valid pattern"));
/// criterion: `Benchmarking fib 10: Analyzing`, and the result line, whose name is on a line of its own when long.
static CRITERION_STEP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^Benchmarking (.+?)(?:: (?:Warming up|Collecting|Analyzing).*)?$").expect("a valid pattern")
});
static CRITERION_TIME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\S.*?)?\s+time:\s+\[.+\]").expect("a valid pattern"));
static FAILURE_HEADER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^---- (.+?) (?:stdout|stderr) ----$").expect("a valid pattern"));
pub(super) static PANIC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"panicked at (?:'.*', |".*", )?(\S.*?):(\d+):(\d+)"#).expect("a valid pattern"));
static SUMMARY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;.*?(?:finished in ([\d.]+s))?$",
    )
    .expect("a valid pattern")
});
/// Status, duration, stress iteration, counter, binary id, test name. The status of a last attempt that failed is
/// worded as that of one about to be retried; only its counter has digits (`(3/8)`, not `(───)`).
static NEXTEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^\s*(TRY \d+ [A-Z+]+(?: \d+)?|SKIP|PASS|LEAK|TIMEOUT-PASS|SLOW(?: \+ LEAK|\+TMPASS)?|FLAKY \d+/\d+",
        r"|FAIL(?: \+ LEAK)?|LEAK-FAIL|XFAIL|TIMEOUT|SIG[A-Z\d]+|ABORT(?: SIG \d+)?|FLKY-FL \d+/\d+)",
        r"\s+\[\s*([\d.]+s)?\]\s+(?:\[\s*\d+(?:/\d+)?\]\s+)?(?:\(([^)]*)\)\s+)?(\S+)\s+(.+)$"
    ))
    .expect("a valid pattern")
});
static NEXTEST_PASSED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:(?:TRY \d+ )?PASS|LEAK|TIMEOUT-PASS|SLOW.*|FLAKY.*)$").expect("a valid pattern"));
/// Follows the `TRY 2 PASS` of a test with `flaky-result = "fail"`.
static NEXTEST_FLAKY_FAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*- test configured to fail if flaky$").expect("a valid pattern"));
/// Lines about a test still running, or a setup script: no result, and no output of a failure either.
static NEXTEST_NOTICE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(?:TRY \d+ SLOW|SLOW|TERMINATING|SETUP [A-Z]+)\s+\[").expect("a valid pattern"));
/// nextest's last line: `Summary [   0.032s] 9 tests run: 8 passed, 1 failed, 1 skipped`, `3/8 tests run` after a
/// failure that stopped the run; a stress run counts iterations instead.
static NEXTEST_SUMMARY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*Summary \[\s*([\d.]+)s\]\s+\d+(?:/\d+)? (?:tests? run: (.+)|stress run .+)$")
        .expect("a valid pattern")
});
static NEXTEST_COUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+) (passed|failed|exec failed|timed out)\b").expect("a valid pattern"));

/// `cargo test` (libtest) and `cargo nextest` output, line by line.
#[derive(Default)]
pub struct CargoParser {
    pub(super) suite: Option<String>,
    /// The criterion benchmark being measured.
    pub(super) bench: Option<String>,
    pub(super) failure: Option<Vec<String>>,
    pub(super) totals: (u32, u32, u32, f64),
    /// nextest printed its summary: the failures it repeats after it have no output of their own.
    pub(super) summarised: bool,
    /// The test of nextest's last result line.
    pub(super) reported: Option<Vec<String>>,
}

impl CargoParser {
    /// A test's node: under its file for a doctest, whose name keeps its `::`.
    pub(super) fn path(&self, name: &str) -> Vec<String> {
        if self.suite.as_ref().is_some_and(|s| s.starts_with("Doc-tests "))
            && let Some(m) = DOCTEST_NAME.captures(name)
        {
            return self.suite.iter().cloned().chain([m[1].to_owned(), m[2].to_owned()]).collect();
        }
        let name = TEST_MODE.replace(name, "");
        self.suite.iter().cloned().chain(name.split("::").map(str::to_owned)).collect()
    }

    pub fn feed(&mut self, line: &str) -> Vec<Event> {
        let mut out = Vec::new();
        if let Some(m) = RUNNING.captures(line) {
            self.suite = Some(m[1].to_owned());
            self.failure = None;
        } else if let Some(m) = DOCTESTS.captures(line) {
            self.suite = Some(format!("Doc-tests {}", &m[1]));
            self.failure = None;
        } else if let Some(m) = TEST.captures(line) {
            let status = match &m[2] {
                "ok" | "bench" => Status::Passed,
                "FAILED" => Status::Failed,
                _ => Status::Skipped,
            };
            let path = self.path(&m[1]);
            out.push(Event::Result { path: path.clone(), status, ms: m.get(4).and_then(|d| seconds(d.as_str())) });
            if let Some(bench) = m.get(3) {
                out.push(Event::Output { path: path.clone(), line: format!("bench{}", bench.as_str()) });
            }
            // A doctest's panic location is in the code rustdoc generated: its place is the code block.
            let doctest = path.len() == 3 && path[0].starts_with("Doc-tests ");
            if let Some(d) = DOCTEST_NAME.captures(&m[1]).filter(|_| doctest) {
                let target = FileTarget { path: d[1].to_owned(), line: d[3].parse().ok(), col: None, by_name: false };
                out.push(Event::Location { path, target });
            }
        } else if let Some(m) = FAILURE_HEADER.captures(line) {
            self.failure = Some(self.path(&m[1]));
        } else if let Some(m) = SUMMARY.captures(line) {
            self.failure = None;
            let n = |i: usize| m[i].parse::<u32>().unwrap_or(0);
            self.totals.0 += n(1);
            self.totals.1 += n(2);
            self.totals.2 += n(3);
            self.totals.3 += m.get(4).and_then(|d| seconds(d.as_str())).unwrap_or(0.);
            out.push(Event::Summary {
                passed: self.totals.0,
                failed: self.totals.1,
                skipped: self.totals.2,
                ms: Some(self.totals.3),
            });
        } else if let Some(m) = CRITERION_TIME.captures(line) {
            let name = m.get(1).map(|n| n.as_str().trim().to_owned()).or_else(|| self.bench.take());
            if let Some(name) = name {
                let path = self.path(&name);
                out.push(Event::Result { path: path.clone(), status: Status::Passed, ms: None });
                out.push(Event::Output { path, line: line.trim().to_owned() });
            }
            self.bench = None;
        } else if let Some(m) = CRITERION_STEP.captures(line) {
            if self.bench.as_deref() != Some(&m[1]) {
                out.push(Event::Result { path: self.path(&m[1]), status: Status::Running, ms: None });
            }
            self.bench = Some(m[1].to_owned());
        } else if let Some(m) = NEXTEST.captures(line) {
            let status = match &m[1] {
                "SKIP" => Status::Skipped,
                passed if NEXTEST_PASSED.is_match(passed) => Status::Passed,
                _ => Status::Failed,
            };
            let counted = m.get(3).is_some_and(|c| c.as_str().contains(|c: char| c.is_ascii_digit()));
            let will_retry = m[1].starts_with("TRY") && status == Status::Failed && !self.summarised && !counted;
            let path: Vec<String> =
                std::iter::once(m[4].to_owned()).chain(m[5].split("::").map(str::to_owned)).collect();
            // The captured output nextest prints for a failure follows its FAIL line.
            self.failure = (status == Status::Failed && !self.summarised).then(|| path.clone());
            self.reported = Some(path.clone());
            if !will_retry {
                out.push(Event::Result { path, status, ms: m.get(2).and_then(|d| seconds(d.as_str())) });
            }
        } else if NEXTEST_NOTICE.is_match(line) {
            self.failure = None;
        } else if let Some(path) = self.reported.clone().filter(|_| NEXTEST_FLAKY_FAIL.is_match(line)) {
            out.push(Event::Result { path, status: Status::Failed, ms: None });
        } else if let Some(m) = NEXTEST_SUMMARY.captures(line) {
            self.failure = None;
            self.summarised = true;
            let (mut passed, mut failed) = (0u32, 0u32);
            for c in m.get(2).iter().flat_map(|counts| NEXTEST_COUNT.captures_iter(counts.as_str())) {
                let count = if &c[2] == "passed" { &mut passed } else { &mut failed };
                *count = count.saturating_add(c[1].parse().unwrap_or(0));
            }
            // nextest's skipped also counts the tests a name filter left out: only SKIP lines count.
            let ms = m[1].parse::<f64>().ok().map(|s| s * 1000.);
            out.push(Event::Summary { passed, failed, skipped: 0, ms });
        } else if let Some(path) = self.failure.clone() {
            if line.starts_with("failures:") {
                self.failure = None;
            } else {
                if let Some(p) = PANIC.captures(line) {
                    let target = FileTarget {
                        path: p[1].to_owned(),
                        line: p[2].parse().ok(),
                        col: p[3].parse().ok(),
                        by_name: false,
                    };
                    out.push(Event::Location { path: path.clone(), target });
                }
                out.push(Event::Output { path, line: line.to_owned() });
            }
        }
        out
    }
}

impl LineParser for CargoParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        CargoParser::feed(self, line)
    }
}

const CARGO_TARGETS: [&str; 11] = [
    "--doc",
    "--lib",
    "--bin",
    "--bins",
    "--test",
    "--tests",
    "--example",
    "--examples",
    "--bench",
    "--benches",
    "--all-targets",
];

fn is_doctest(p: &[String]) -> bool {
    p.len() == 3 && p[0].starts_with("Doc-tests ")
}

/// The filter that reruns a doctest: rustdoc splits its test arguments at whitespace, so the whole name
/// (`src/lib.rs - Inv::speak (line 38)`) would be five filters, `-` among them matching every doctest. Its item
/// (`Inv::speak`) is one word; a crate-level doctest goes by its file.
pub(super) fn doctest_filter(p: &[String]) -> String {
    let item = p[2].split("(line").next().unwrap_or("").split_whitespace().next().unwrap_or("");
    if item.is_empty() { p[1].split_whitespace().next().unwrap_or("").to_owned() } else { item.to_owned() }
}

/// `config.args` split at `--`.
fn cargo_parts(config: &RunConfig) -> (Vec<String>, Vec<String>) {
    match config.args.iter().position(|a| a == "--") {
        Some(i) => {
            (config.args[..i].to_vec(), config.args[i + 1..].iter().filter(|a| *a != "--exact").cloned().collect())
        }
        None => (config.args.clone(), Vec::new()),
    }
}

/// A `rustc --test` binary runs the failed tests by name: its output has no `Running` line, so a path is the name.
fn rerun_rustc(config: &RunConfig, failed: &[&Vec<String>]) -> Option<RunConfig> {
    let mut names: Vec<String> = failed.iter().map(|p| p.join("::")).collect();
    names.sort();
    names.dedup();
    let args: Vec<String> = names.into_iter().chain(["--exact".to_owned()]).collect();
    (args.len() > 1).then(|| RunConfig { args, ..config.clone() })
}

pub(super) fn rerun_cargo(config: &RunConfig, failed: Vec<&Vec<String>>) -> Option<RunConfig> {
    if config.kind == "rustc" {
        return rerun_rustc(config, &failed);
    }
    let doctests: Vec<String> = unique(failed.iter().filter(|p| is_doctest(p)).map(|p| doctest_filter(p)));
    let mut names: Vec<String> = failed
        .iter()
        .filter(|p| !p[0].starts_with("Doc-tests "))
        .map(|p| match p.len() {
            1 => p.join("::"),
            _ => p[1..].join("::"),
        })
        .collect();
    names.sort();
    names.dedup();
    let (mut before, rest) = cargo_parts(config);
    let chose = before.iter().any(|a| CARGO_TARGETS.contains(&a.as_str()));
    if names.is_empty() {
        // Only doctests failed: only the doctests are built and run again, when no target was chosen.
        if doctests.is_empty() {
            return None;
        }
        if !chose {
            before.push("--doc".into());
        }
        let args = before.into_iter().chain(["--".to_owned()]).chain(rest).chain(doctests).collect();
        return Some(RunConfig { args, ..config.clone() });
    }
    // Doctests failed too: they run again afterwards (`rerun_failed_doctests`), as `--exact` would match none of
    // them and applies to every test binary of one cargo run.
    if !doctests.is_empty() && !chose {
        before.push("--tests".into());
    }
    before.retain(|a| a != "--doc");
    let args = before.into_iter().chain(["--".to_owned()]).chain(rest).chain(names).chain(["--exact".to_owned()]);
    Some(RunConfig { args: args.collect(), ..config.clone() })
}

/// The second run of a Rerun Failed in which both doctests and other Rust tests failed: the doctests, by item.
pub(super) fn rerun_failed_doctests(config: &RunConfig, failed: &[Vec<String>]) -> Option<RunConfig> {
    if framework_of(config)? != Framework::Cargo
        || !failed.iter().any(|p| !p.is_empty() && !p[0].starts_with("Doc-tests "))
    {
        return None;
    }
    let doctests = unique(failed.iter().filter(|p| is_doctest(p)).map(|p| doctest_filter(p)));
    if doctests.is_empty() {
        return None;
    }
    let (mut before, rest) = cargo_parts(config);
    before.retain(|a| !CARGO_TARGETS.contains(&a.as_str()));
    before.push("--doc".into());
    let args = before.into_iter().chain(["--".to_owned()]).chain(rest).chain(doctests).collect();
    Some(RunConfig { args, ..config.clone() })
}
