//! Results of Dart's tests. `dart test` and `flutter test` report as JSON, an event a line, which the console shows as
//! readable lines; Patrol prints a line per test, whatever the platform.

use crate::exec::links::FileTarget;
use crate::testing::testtree::{ANSI, Event, LineParser, Status, drop_flag, escape_regex, unique};
use ide_run::RunConfig;
use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::LazyLock;

const REPORTERS: &[&str] = &["-r", "--reporter", "--machine"];

fn tool(config: &RunConfig) -> &str {
    let name = config.command.rsplit(['/', '\\']).next().unwrap_or_default();
    name.trim_end_matches(".bat").trim_end_matches(".exe")
}

/// `dart test`, `flutter test`, `fvm flutter test` and `patrol test`.
pub fn is_test_run(config: &RunConfig) -> bool {
    let mut words = std::iter::once(tool(config)).chain(config.args.iter().map(String::as_str)).peekable();
    words.next_if_eq(&"fvm");
    matches!(words.next(), Some("dart" | "flutter" | "patrol")) && words.next() == Some("test")
}

pub fn is_patrol(config: &RunConfig) -> bool {
    tool(config) == "patrol" || config.args.first().is_some_and(|a| a == "patrol")
}

fn chosen(config: &RunConfig) -> Option<&str> {
    config.args.iter().enumerate().find_map(|(i, arg)| {
        if arg == "--machine" {
            return Some("json");
        }
        let flag = REPORTERS.iter().find(|r| arg == *r);
        flag.and_then(|_| config.args.get(i + 1).map(String::as_str)).or_else(|| arg.strip_prefix("--reporter="))
    })
}

/// `--reporter json`, unless the run already chose what it prints.
pub fn with_reporter(mut config: RunConfig) -> RunConfig {
    if !is_patrol(&config) && chosen(&config).is_none() {
        let at = config.args.iter().position(|a| a == "test").map_or(0, |i| i + 1);
        config.args.splice(at..at, ["--reporter".to_owned(), "json".to_owned()]);
    }
    config
}

/// Whether the run prints the events that [`Parser`] reads and [`Console`] replaces.
pub fn reports(config: &RunConfig) -> bool {
    is_test_run(config) && !is_patrol(config) && chosen(config) == Some("json")
}

/// The file to debug and the options of the run: the debug adapter starts the tests itself and reads their events.
pub fn debug_args(config: &RunConfig) -> (Option<String>, Vec<String>) {
    let args = drop_flag(&config.args, REPORTERS).into_iter().skip_while(|a| a != "test").skip(1);
    let (files, options): (Vec<_>, Vec<_>) = args.partition(|a| a.ends_with(".dart"));
    (files.into_iter().next(), options)
}

/// The failed tests by their files and names.
pub fn rerun_args(config: &RunConfig, failed: &[&Vec<String>]) -> Option<Vec<String>> {
    let files = unique(failed.iter().map(|p| p[0].clone()).filter(|f| f.ends_with(".dart")));
    if is_patrol(config) {
        let mut args = drop_flag(&config.args, &["-t", "--target"]);
        args.extend(files.into_iter().flat_map(|f| ["--target".to_owned(), f]));
        return Some(args);
    }
    let names = unique(failed.iter().filter(|p| p.len() > 1).map(|p| p[1..].join(" ")));
    let mut args: Vec<String> = drop_flag(&config.args, &["-n", "--name", "-N", "--plain-name"])
        .into_iter()
        .filter(|a| !(a.ends_with("_test.dart") || files.contains(a)))
        .collect();
    args.extend(files);
    if !names.is_empty() && failed.iter().all(|p| p.len() > 1) {
        let names = names.iter().map(|n| escape_regex(n)).collect::<Vec<_>>().join("|");
        args.extend(["--name".into(), format!("^(?:{names})$")]);
    }
    Some(args)
}

/// Events of the JSON reporter, by their `type`.
fn event(line: &str) -> Option<Value> {
    let line = line.trim();
    if !line.starts_with('{') {
        return None;
    }
    let value: Value = serde_json::from_str(line).ok()?;
    let known = matches!(
        value["type"].as_str()?,
        "start" | "suite" | "allSuites" | "group" | "testStart" | "testDone" | "print" | "error" | "debug" | "done"
    );
    known.then_some(value)
}

#[derive(Default)]
pub struct Parser {
    cwd: String,
    suites: HashMap<u64, String>,
    groups: HashMap<u64, String>,
    tests: HashMap<u64, Test>,
}

struct Test {
    path: Vec<String>,
    started: f64,
    /// `loading test/a_test.dart`: shown only when it fails, as the file's own failure.
    loading: bool,
    /// The failure says where it is.
    located: bool,
}

impl Parser {
    fn relative(&self, path: &str) -> String {
        let path = path.strip_prefix("file://").unwrap_or(path).replace('\\', "/");
        let cwd = self.cwd.replace('\\', "/");
        let inside = path.strip_prefix(cwd.trim_end_matches('/')).and_then(|p| p.strip_prefix('/'));
        inside.filter(|_| !cwd.is_empty()).map_or_else(|| path.clone(), str::to_owned)
    }

    fn start(&mut self, event: &Value) -> Vec<Event> {
        let test = &event["test"];
        let (Some(id), Some(name)) = (test["id"].as_u64(), test["name"].as_str()) else { return Vec::new() };
        let file = test["suiteID"].as_u64().and_then(|s| self.suites.get(&s)).cloned().unwrap_or_default();
        let groups = test["groupIDs"].as_array().into_iter().flatten().filter_map(Value::as_u64);
        let loading = test["groupIDs"].as_array().is_none_or(Vec::is_empty);
        let mut path = vec![file.clone()];
        // The name of a group or a test begins with the names of the groups around it.
        let mut before = String::new();
        if !loading {
            let names = groups.filter_map(|g| self.groups.get(&g)).filter(|n| !n.is_empty()).cloned();
            for name in names.chain([name.to_owned()]) {
                let own = name.strip_prefix(before.as_str()).map_or(name.as_str(), str::trim_start);
                path.push(own.to_owned());
                before = name;
            }
        }
        let mut events = Vec::new();
        if !loading {
            events.push(Event::Result { path: path.clone(), status: Status::Running, ms: None });
            // `testWidgets` is declared in Flutter's own code: the root is the user's line.
            let at = |line: &str, column: &str, url: &str| {
                let target = FileTarget {
                    path: self.relative(test[url].as_str()?),
                    line: u32::try_from(test[line].as_u64()?).ok(),
                    col: test[column].as_u64().and_then(|c| u32::try_from(c).ok()),
                    by_name: false,
                };
                target.path.ends_with(".dart").then_some(target)
            };
            if let Some(target) = at("root_line", "root_column", "root_url").or_else(|| at("line", "column", "url")) {
                events.push(Event::Location { path: path.clone(), target });
            }
        }
        let started = event["time"].as_f64().unwrap_or_default();
        self.tests.insert(id, Test { path, started, loading, located: false });
        events
    }

    /// The first frame of the stack in a file of the project: `test/cart_test.dart 11:9   main.<fn>`.
    fn frame(&self, stack: &str) -> Option<FileTarget> {
        static FRAME: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^\s*(\S.*?\.dart) (\d+):(\d+)\s").expect("a valid pattern"));
        stack.lines().find_map(|line| {
            let m = FRAME.captures(line).filter(|m| !m[1].starts_with("package:") && !m[1].starts_with("dart:"))?;
            Some(FileTarget {
                path: self.relative(&m[1]),
                line: m[2].parse().ok(),
                col: m[3].parse().ok(),
                by_name: false,
            })
        })
    }
}

impl LineParser for Parser {
    fn set_cwd(&mut self, cwd: &str) {
        self.cwd = cwd.to_owned();
    }

    fn feed(&mut self, line: &str) -> Vec<Event> {
        let Some(event) = event(line) else { return Vec::new() };
        let text = |key: &str| event[key].as_str().unwrap_or_default();
        let mut events = Vec::new();
        match text("type") {
            "suite" => {
                if let (Some(id), Some(path)) = (event["suite"]["id"].as_u64(), event["suite"]["path"].as_str()) {
                    self.suites.insert(id, self.relative(path));
                }
            }
            "group" => {
                if let (Some(id), Some(name)) = (event["group"]["id"].as_u64(), event["group"]["name"].as_str()) {
                    self.groups.insert(id, name.to_owned());
                }
            }
            "testStart" => events = self.start(&event),
            kind @ ("print" | "error" | "testDone") => {
                let Some(id) = event["testID"].as_u64() else { return events };
                let Some(test) = self.tests.get(&id) else { return events };
                let path = test.path.clone();
                let output = |text: &str| -> Vec<Event> {
                    text.lines().map(|l| Event::Output { path: path.clone(), line: l.to_owned() }).collect()
                };
                match kind {
                    "print" if !test.loading => events = output(text("message")),
                    "print" => {}
                    "error" => {
                        events = output(text("error"));
                        events.extend(output(text("stackTrace")));
                        let target = self.frame(text("stackTrace")).filter(|_| !test.located);
                        if let Some(target) = target {
                            events.push(Event::Location { path, target });
                            self.tests.entry(id).and_modify(|t| t.located = true);
                        }
                    }
                    _ => {
                        let passed = text("result") == "success";
                        let status = match (passed, event["skipped"] == true) {
                            (true, true) => Status::Skipped,
                            (true, false) => Status::Passed,
                            (false, _) => Status::Failed,
                        };
                        let ms = event["time"].as_f64().map(|now| now - test.started);
                        // `tearDownAll` and the like are hidden while they pass.
                        let shown = !(test.loading && passed) && !(passed && event["hidden"] == true);
                        if shown {
                            events.push(Event::Result { path, status, ms });
                        }
                        self.tests.remove(&id);
                    }
                }
            }
            _ => {}
        }
        events
    }

    /// The app on the device died inside a test.
    fn end(&mut self) -> Vec<Event> {
        let died = self.tests.drain().filter(|(_, t)| !t.loading);
        died.map(|(_, t)| Event::Result { path: t.path, status: Status::Failed, ms: None }).collect()
    }
}

/// What the console shows of a run that reports as JSON: a line per test, what it printed and why it failed.
#[derive(Default)]
pub struct Console {
    pending: String,
    names: HashMap<u64, (String, f64, bool)>,
    counts: [usize; 3],
}

impl Console {
    pub fn filter(&mut self, text: &str) -> String {
        let mut out = String::new();
        for part in text.split_inclusive('\n') {
            self.pending.push_str(part);
            if part.ends_with('\n') {
                let line = std::mem::take(&mut self.pending);
                out.push_str(&self.line(&line));
            } else if !self.pending.trim_start().starts_with(['{', '[']) {
                // No event: it is shown as it comes.
                out.push_str(&std::mem::take(&mut self.pending));
            }
        }
        out
    }

    pub fn flush(&mut self) -> String {
        let rest = std::mem::take(&mut self.pending);
        self.line(&rest)
    }

    fn line(&mut self, line: &str) -> String {
        if line.trim_start().starts_with("[{\"event\":\"test.") {
            return String::new();
        }
        let Some(event) = event(line) else { return line.to_owned() };
        let text = |key: &str| event[key].as_str().unwrap_or_default();
        let id = event["testID"].as_u64();
        let indented = |text: &str| text.trim_end().lines().map(|l| format!("    {l}\n")).collect::<String>();
        match text("type") {
            "testStart" => {
                let test = &event["test"];
                let loading = test["groupIDs"].as_array().is_none_or(Vec::is_empty);
                let name = test["name"].as_str().unwrap_or_default().to_owned();
                let started = event["time"].as_f64().unwrap_or_default();
                if let Some(id) = test["id"].as_u64() {
                    self.names.insert(id, (name, started, loading));
                }
                String::new()
            }
            "print" => format!("{}\n", text("message")),
            "error" => {
                let name = id.and_then(|id| self.names.get(&id)).map_or("", |n| n.0.as_str());
                let (error, stack) = (indented(text("error")), indented(text("stackTrace")));
                format!("\u{2717} {name}\n{error}{stack}")
            }
            "testDone" => {
                let Some((name, started, loading)) = id.and_then(|id| self.names.remove(&id)) else {
                    return String::new();
                };
                let skipped = event["skipped"] == true;
                let passed = text("result") == "success";
                let count = if !passed {
                    1
                } else if skipped {
                    2
                } else {
                    0
                };
                if event["hidden"] == true || loading && passed {
                    return String::new();
                }
                self.counts[count] += 1;
                let ms = event["time"].as_f64().unwrap_or_default() - started;
                match count {
                    // Its error is above.
                    1 => String::new(),
                    2 => format!("\u{25cb} {name}\n"),
                    _ => format!("\u{2713} {name} ({ms:.0} ms)\n"),
                }
            }
            "done" => {
                let [passed, failed, skipped] = self.counts;
                format!("\n{passed} passed, {failed} failed, {skipped} skipped\n")
            }
            _ => String::new(),
        }
    }
}

/// Patrol's lines: `🧪 name`, then `✅ signs in (patrol_test/app_test.dart) (12s)` or `❌ …` with the error below it,
/// and `⏩ name` for one that is skipped.
#[derive(Default)]
pub struct PatrolParser {
    failed: Option<Vec<String>>,
}

impl LineParser for PatrolParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        static DONE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^\s*([✅❌⏩])\s+(.*?)(?:\s+\(([^()]+\.dart)\))?(?:\s+\((\d+)s\))?\s*$")
                .expect("a valid pattern")
        });
        // What a test logs, its steps and the summary.
        const OWN: [char; 6] = ['🧪', '📝', '⏳', '📊', '⏱', '✓'];
        let plain = ANSI.replace_all(line, "");
        if let Some(m) = DONE.captures(&plain) {
            self.failed = None;
            // The summary: `✅ Successful: 3`.
            if ["Successful:", "Failed:", "Skipped:"].iter().any(|s| m[2].starts_with(s)) {
                return Vec::new();
            }
            let status = match &m[1] {
                "✅" => Status::Passed,
                "❌" => Status::Failed,
                _ => Status::Skipped,
            };
            let mut path: Vec<String> = m.get(3).map(|f| f.as_str().to_owned()).into_iter().collect();
            let name = &m[2];
            // A skipped test keeps its file before the name, as `folder.app_test`.
            match name.split_once(' ').filter(|(file, _)| path.is_empty() && file.ends_with("_test")) {
                Some((file, own)) => path.extend([format!("{}.dart", file.replace('.', "/")), own.to_owned()]),
                None => path.push(name.to_owned()),
            }
            let ms = m.get(4).and_then(|s| s.as_str().parse::<f64>().ok()).map(|s| s * 1000.);
            if status == Status::Failed {
                self.failed = Some(path.clone());
            }
            return vec![Event::Result { path, status, ms }];
        }
        if plain.trim().is_empty() || plain.trim_start().starts_with(OWN) || plain.starts_with("Test summary:") {
            self.failed = None;
            return Vec::new();
        }
        let output = self.failed.iter().map(|path| Event::Output { path: path.clone(), line: plain.to_string() });
        output.collect()
    }
}

#[cfg(test)]
#[path = "darttests_tests.rs"]
mod tests;
