//! Minitest and RSpec: the records of the host's reporter, Minitest's verbose output, and running failed tests again.

use super::*;

// --- Ruby: the host's reporter records, Minitest's verbose output ---

/// Starts a record of the host's Minitest reporter (`ide-run/src/ruby_reporter`); a JSON object follows on the line.
pub const RECORD_MARK: &str = "@@OPENIDEA@@";

// Spec descriptions keep their spaces and punctuation in both the class and the test name
// (`Stack::#push#test_0001_adds an item`).
static RB_RESULT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.+) = ([\d.]+ s) = ([.FES])$").expect("a valid pattern"));
static RB_STARTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+?)#(\S+) = (.*)$").expect("a valid pattern"));
static RB_SPEC_STARTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.+?)#(test_\d{4,}_.*?) = (.*)$").expect("a valid pattern"));
static RB_SPEC_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.+?)#(test_\d{4,}_.*)$").expect("a valid pattern"));
static RB_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+?)#(\S+)$").expect("a valid pattern"));
/// The result of a test that printed output first, right after that output when it had no newline (`abc0.00 s = .`).
static RB_LATE_RESULT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.*?)(\d{1,6}\.\d\d s) = ([.FES])$").expect("a valid pattern"));
static RB_SECTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*\d+\) (Failure|Error|Skipped):$").expect("a valid pattern"));
/// Where a failure is, after the test's name in the header of its section.
static RB_SECTION_PLACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" \[(.+):(\d+)\]$").expect("a valid pattern"));
static RB_FRAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s+(\S+?):(\d+):in ").expect("a valid pattern"));
static RB_SUMMARY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(\d+) runs, \d+ assertions, (\d+) failures, (\d+) errors, (\d+) skips").expect("a valid pattern")
});
static RB_FINISHED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^Finished in ([\d.]+s)").expect("a valid pattern"));
static RB_TEST_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(test|\w*_\d+)").expect("a valid pattern"));
/// Gems and the standard library never locate a failure.
static RB_LIBRARY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[/\\](?:gems|rubygems|lib[/\\]ruby)[/\\]").expect("a valid pattern"));

/// How `Class#test_name` splits, most certain first: either side may have a `#` of its own. Only a numbered spec has
/// ` = ` in its name; after another test it starts what the test printed.
fn rb_test_path(id: &str) -> Option<Vec<String>> {
    let named = |m: regex::Captures| vec![m[1].to_owned(), m[2].to_owned()];
    if let Some(m) = RB_SPEC_ID.captures(id) {
        return Some(named(m));
    }
    let plain = id.match_indices("#test_").find(|(at, mark)| {
        let name = &id[at + mark.len()..];
        *at > 0 && !name.is_empty() && !name.contains(" = ")
    });
    if let Some((at, _)) = plain {
        return Some(vec![id[..at].to_owned(), id[at + 1..].to_owned()]);
    }
    RB_ID.captures(id).map(named)
}

/// The test a failure section is about and where it failed: `Class#test_name [file:line]:`, without the place for an
/// error. Names and paths may have brackets too, and a name ends early at ` = ` once its test has printed something:
/// the longest reported test the header starts with wins, then the text before the last bracket.
fn rb_section_test(line: &str, reported: &HashSet<Vec<String>>) -> Option<(Vec<String>, Option<FileTarget>)> {
    let header = line.strip_suffix(':')?;
    let split = |end: usize| {
        let place = RB_SECTION_PLACE.captures(&header[end..]).map(|m| target(&m[1], &m[2], None, false));
        rb_test_path(&header[..end]).map(|path| (path, place))
    };
    let mut ends: Vec<usize> = header.match_indices(" [").chain(header.match_indices(" = ")).map(|(i, _)| i).collect();
    ends.sort_unstable();
    let found = std::iter::once(header.len()).chain(ends.into_iter().rev()).filter_map(split);
    let last = header.rfind(" [").filter(|_| RB_SECTION_PLACE.is_match(header)).unwrap_or(header.len());
    found.into_iter().find(|(path, _)| reported.contains(path)).or_else(|| split(last))
}

fn rb_status(mark: &str) -> Status {
    match mark {
        "." => Status::Passed,
        "S" => Status::Skipped,
        _ => Status::Failed,
    }
}

/// `TESTOPTS=-v` / a trailing `-v` unless the run chose its verbosity (web `rubyVerbose`).
pub(super) fn ruby_verbose(mut config: RunConfig) -> RunConfig {
    static VERBOSE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(^|\s)(-v|--verbose)(\s|$)").expect("a valid pattern"));
    if config.kind == "rake" {
        match config.args.iter().position(|a| a.starts_with("TESTOPTS=")) {
            None => config.args.push("TESTOPTS=-v".into()),
            Some(at) if !VERBOSE.is_match(&config.args[at]["TESTOPTS=".len()..]) => config.args[at].push_str(" -v"),
            Some(_) => {}
        }
    } else if !config.args.iter().any(|a| a == "-v" || a == "--verbose") {
        config.args.push("-v".into());
    }
    config
}

/// One reporter record (`minitest_reporter.rb`): `t` is start, result or summary.
#[derive(serde::Deserialize, Default)]
#[serde(default)]
pub(super) struct Record {
    t: String,
    c: Option<String>,
    n: Option<String>,
    /// The test's path when it is not `[class, name]` (RSpec's example groups and example).
    p: Option<Vec<String>>,
    s: Option<String>,
    /// Seconds.
    d: Option<f64>,
    f: Option<String>,
    l: Option<u32>,
    /// Where a failed test failed.
    af: Option<String>,
    al: Option<u32>,
    m: Option<String>,
    runs: Option<u32>,
    failures: Option<u32>,
    errors: Option<u32>,
    skips: Option<u32>,
    passed: Option<u32>,
}

fn seconds_ms(d: Option<f64>) -> Option<f64> {
    d.map(|d| (d * 1_000_000.).round() / 1000.)
}

/// The most a reporter record may hold: a test's path is nested groups, a record one line of JSON.
const MAX_RECORD: usize = 1 << 20;
const MAX_PATH_DEPTH: usize = 64;

/// Only a supported record at the end of a line consumes the marker and its newline.
/// Programs can also print the marker literally.
pub(super) fn ruby_record(line: &str) -> Option<(usize, Record)> {
    line.match_indices(RECORD_MARK).find_map(|(at, _)| {
        let json = &line[at + RECORD_MARK.len()..];
        if json.len() > MAX_RECORD {
            return None;
        }
        let r: Record = serde_json::from_str(json).ok()?;
        let path = match &r.p {
            Some(p) => !p.is_empty() && p.len() <= MAX_PATH_DEPTH,
            None => r.c.is_some() && r.n.is_some(),
        };
        let valid = match r.t.as_str() {
            "summary" => r.runs.is_some() || r.passed.is_some(),
            "group" | "start" => path,
            "result" => path && r.s.is_some(),
            _ => false,
        };
        valid.then_some((at, r))
    })
}

pub(super) fn from_record(r: Record) -> Vec<Event> {
    if r.t == "summary" {
        let failed = r.failures.unwrap_or(0).saturating_add(r.errors.unwrap_or(0));
        let skipped = r.skips.unwrap_or(0);
        let passed = r.passed.unwrap_or_else(|| r.runs.unwrap_or(0).saturating_sub(failed.saturating_add(skipped)));
        return vec![Event::Summary { passed, failed, skipped, ms: seconds_ms(r.d) }];
    }
    let path = match (r.p, r.c, r.n) {
        (Some(p), ..) if !p.is_empty() && p.len() <= MAX_PATH_DEPTH => p,
        (Some(_), ..) => return Vec::new(),
        (None, Some(c), Some(n)) => vec![c, n],
        _ => return Vec::new(),
    };
    let mut events = Vec::new();
    // A node keeps its first location: the test's own line is sent with its result, unless it failed somewhere.
    let (file, line) = match (r.t.as_str(), r.s.as_deref()) {
        ("start", _) => {
            events.push(result(path.clone(), Status::Running, None));
            (None, None)
        }
        ("result", Some(s)) => {
            let status = match s {
                "passed" => Status::Passed,
                "skipped" | "pending" => Status::Skipped,
                _ => Status::Failed,
            };
            events.push(result(path.clone(), status, seconds_ms(r.d)));
            let message = r.m.unwrap_or_default();
            events.extend(message.lines().map(|l| Event::Output { path: path.clone(), line: l.to_owned() }));
            if status == Status::Failed && r.af.is_some() { (r.af, r.al) } else { (r.f, r.l) }
        }
        // An RSpec example group: its line.
        ("group", _) => (r.f, r.l),
        _ => (None, None),
    };
    if let (Some(f), Some(l)) = (file, line) {
        events.push(Event::Location { path, target: target(&f, &l.to_string(), None, false) });
    }
    events
}

/// The console side of the reporter: a record ends with its own newline, so what the line held before the marker
/// (Minitest's progress dot) is all the console shows of it. Output arrives in chunks, which may split a record.
#[derive(Default)]
pub struct RecordFilter {
    /// A possible marker or record split across chunks.
    held: String,
}

impl RecordFilter {
    pub fn filter(&mut self, text: &str) -> String {
        let mut out = String::new();
        for part in text.split_inclusive('\n') {
            self.held.push_str(part);
            if part.ends_with('\n') {
                let end = ruby_record(&self.held).map_or(self.held.len(), |(at, _)| at);
                out.push_str(&self.held[..end]);
                self.held.clear();
                continue;
            }
            if self.held.len() > MAX_LINE {
                out.push_str(&self.held);
                self.held.clear();
                continue;
            }
            let at = self.held.find(RECORD_MARK).unwrap_or_else(|| {
                let keep = (1..RECORD_MARK.len()).rev().find(|&n| self.held.ends_with(&RECORD_MARK[..n]));
                self.held.len() - keep.unwrap_or(0)
            });
            out.push_str(&self.held[..at]);
            self.held.drain(..at);
        }
        out
    }

    /// A final marker prefix without a record is ordinary console output.
    pub fn flush(&mut self) -> String {
        let mut rest = std::mem::take(&mut self.held);
        if let Some((at, _)) = ruby_record(&rest) {
            rest.truncate(at);
        }
        rest
    }
}

#[derive(Default)]
struct RbSection {
    path: Option<Vec<String>>,
    located: bool,
    expect_test: bool,
}

/// Ruby test runs (web `rubyParser`): the host reporter's records when there are any, else Minitest's `-v` lines.
#[derive(Default)]
pub struct RubyParser {
    records: bool,
    /// A test whose result line has not been printed yet: its own output came first.
    pending: Option<Vec<String>>,
    /// `pending` has a result, but text before it: the test may have printed that line, with its real one to come.
    unsure: bool,
    seen: HashSet<Vec<String>>,
    section: Option<RbSection>,
    finished: Option<f64>,
}

impl LineParser for RubyParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        self.feed_from(false, line)
    }

    fn feed_from(&mut self, stderr: bool, line: &str) -> Vec<Event> {
        if !stderr && let Some((_, record)) = ruby_record(line) {
            self.records = true;
            return from_record(record);
        }
        let mut events = Vec::new();
        if self.records {
            return events;
        }
        if let Some(m) = RB_SUMMARY.captures(line) {
            self.section = None;
            let n = |i: usize| m[i].parse::<u32>().unwrap_or(0);
            let (runs, failures, errors, skips) = (n(1), n(2), n(3), n(4));
            let failed = failures.saturating_add(errors);
            let passed = runs.saturating_sub(failed.saturating_add(skips));
            events.push(Event::Summary { passed, failed, skipped: skips, ms: self.finished });
            return events;
        }
        if let Some(m) = RB_FINISHED.captures(line) {
            self.finished = duration_ms(&m[1]);
            self.pending = None;
            return events;
        }
        if RB_SECTION.is_match(line) {
            self.section = Some(RbSection { expect_test: true, ..RbSection::default() });
            return events;
        }
        if let Some(section) = &mut self.section {
            if section.expect_test {
                section.expect_test = false;
                if let Some((path, place)) = rb_section_test(line, &self.seen) {
                    events.push(Event::Output { path: path.clone(), line: line.to_owned() });
                    if let Some(target) = place {
                        section.located = true;
                        events.push(Event::Location { path: path.clone(), target });
                    }
                    section.path = Some(path);
                    return events;
                }
            }
            if let Some(path) = section.path.clone() {
                events.push(Event::Output { path: path.clone(), line: line.to_owned() });
                // An error names no `[file:line]` in its header: its first frame outside the libraries is the place.
                if let Some(frame) = RB_FRAME.captures(line).filter(|f| !section.located && !RB_LIBRARY.is_match(&f[1]))
                {
                    section.located = true;
                    events.push(Event::Location { path, target: target(&frame[1], &frame[2], None, false) });
                }
            }
            return events;
        }
        if let Some(m) = RB_RESULT.captures(line)
            && let Some(path) = rb_test_path(&m[1])
        {
            self.seen.insert(path.clone());
            events.push(result(path, rb_status(&m[3]), duration_ms(&m[2])));
            self.pending = None;
            return events;
        }
        let mut printed = line;
        let started = RB_SPEC_STARTED.captures(line).filter(|m| !m[1].contains(" = "));
        if let Some(m) = started.or_else(|| RB_STARTED.captures(line)).filter(|m| RB_TEST_NAME.is_match(&m[2])) {
            let path = vec![m[1].to_owned(), m[2].to_owned()];
            self.seen.insert(path.clone());
            events.push(result(path.clone(), Status::Running, None));
            (self.pending, self.unsure) = (Some(path), false);
            printed = m.get(3).map_or("", |t| t.as_str());
            if printed.is_empty() {
                return events;
            }
        }
        let Some(path) = self.pending.clone() else { return events };
        if let Some(m) = RB_LATE_RESULT.captures(printed) {
            self.unsure = !m[1].is_empty();
            if self.unsure {
                events.push(Event::Output { path: path.clone(), line: m[1].to_owned() });
            } else {
                self.pending = None;
            }
            events.push(result(path, rb_status(&m[3]), duration_ms(&m[2])));
        } else if !printed.is_empty() || !self.unsure {
            // The blank line before the summary is not the last test's.
            events.push(Event::Output { path, line: printed.to_owned() });
        }
        events
    }
}

/// RSpec's full description of an example from its path: a part starting with `#`, `.` or `::` follows the one
/// before it without a space (`Shelf::Book#classic? is true`), as RSpec builds it.
pub fn rspec_description(path: &[String]) -> String {
    let mut out = String::new();
    for part in path {
        if !out.is_empty() && !(part.starts_with('#') || part.starts_with('.') || part.starts_with("::")) {
            out.push(' ');
        }
        out.push_str(part);
    }
    out
}

pub(crate) fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// One word of the command Rake runs through a shell (`TESTOPTS`, `SPEC_OPTS`): as it is when the shell reads it
/// literally, else quoted for the platform's shell (`sh`, or `cmd` through Ruby on Windows).
pub(crate) fn rake_word(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "_-+=:#/.,@%^".contains(c)) {
        s.to_owned()
    } else if cfg!(windows) {
        format!("\"{}\"", s.replace('"', "\\\""))
    } else {
        shell_quote(s)
    }
}

/// The words of a `TESTOPTS` / `SPEC_OPTS` value, as the shell Rake runs them through reads them.
pub(crate) fn rake_words(s: &str) -> Vec<String> {
    ide_run::import::split_args(s)
}

/// RSpec reruns its failed examples by their full descriptions (`-e`, which matches a part of one); the run's own
/// example and line filters go, the files and folders stay. `rake spec` takes them in `SPEC_OPTS`, through a shell.
fn rspec_args(config: &RunConfig, failed: &[&Vec<String>]) -> Option<Vec<String>> {
    let names = unique(failed.iter().map(|p| rspec_description(p)));
    if names.is_empty() {
        return None;
    }
    if config.kind == "rake" {
        let mut args: Vec<String> = config.args.iter().filter(|a| !a.starts_with("SPEC_OPTS=")).cloned().collect();
        let opts = names.iter().map(|n| format!("-e {}", shell_quote(n))).collect::<Vec<_>>().join(" ");
        args.push(format!("SPEC_OPTS={opts}"));
        return Some(args);
    }
    // `spec/a_spec.rb:12` (a gutter run) keeps its file, so the rerun stays in it.
    static LOCATION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\.rb((:\d+)+|\[[\d:,]+\])$").expect("a valid pattern"));
    let mut args: Vec<String> = Vec::new();
    for a in drop_flag(&config.args, &["-e", "--example", "-E", "--example-matches"]) {
        let a = match LOCATION.find(&a) {
            Some(m) => format!("{}.rb", &a[..m.start()]),
            None => a,
        };
        if !args.contains(&a) {
            args.push(a);
        }
    }
    args.extend(names.into_iter().flat_map(|n| ["-e".to_owned(), n]));
    Some(args)
}

pub(super) fn is_rspec(config: &RunConfig) -> bool {
    config.kind == "rspec" || (config.kind == "rake" && config.args.iter().any(|a| a == "spec" || a.ends_with(":spec")))
}

/// Minitest's `--name=` (one argument: rake's loader would `require` the value of `-n x`), through `TESTOPTS=` for Rake.
pub(super) fn ruby_args(config: &RunConfig, failed: &[&Vec<String>]) -> Option<Vec<String>> {
    if is_rspec(config) {
        return rspec_args(config, failed);
    }
    let tests = unique(failed.iter().filter(|p| p.len() == 2).map(|p| escape_regex(&format!("{}#{}", p[0], p[1]))));
    // One test is named exactly (`Class#test_x`), unless its name needs escaping.
    if tests.is_empty() {
        return None;
    }
    let name = match tests.as_slice() {
        [one] if !one.contains('\\') => format!("--name={one}"),
        _ => format!("--name=/^({})$/", tests.join("|")),
    };
    let is_name = |a: &str| a.starts_with("--name=") || a.starts_with("-n");
    let mut args: Vec<String> = Vec::new();
    let mut it = config.args.iter();
    while let Some(a) = it.next() {
        if a == "-n" || a == "--name" {
            it.next();
        } else if !is_name(a) {
            args.push(a.clone());
        }
    }
    if config.kind == "rake" {
        // Rake's TestTask runs Ruby through a shell, which would split a name at its spaces and read its quotes,
        // `|`, `(` and `$`: each word goes quoted.
        let opts = args.iter().position(|a| a.starts_with("TESTOPTS="));
        let mut words: Vec<String> = Vec::new();
        if let Some(i) = opts {
            let old = rake_words(&args.remove(i)["TESTOPTS=".len()..]);
            let mut it = old.into_iter();
            while let Some(o) = it.next() {
                if o == "-n" || o == "--name" {
                    it.next();
                } else if !is_name(&o) {
                    words.push(o);
                }
            }
        }
        words.push(name);
        args.push(format!("TESTOPTS={}", words.iter().map(|w| rake_word(w)).collect::<Vec<_>>().join(" ")));
    } else {
        args.push(name);
    }
    Some(args)
}
