//! node:test, Mocha and Jasmine results: the web's reporter and hooks (`src/features/run/testing/*.js`), loaded
//! through `NODE_OPTIONS`, print a record per finished test (`@@openidea:test@@{…}`, web `records.ts`). The test
//! tree reads the records; the console hides them.

use crate::links::FileTarget;
use crate::testtree::{Event, LineParser, Status};
use base64::Engine as _;
use std::collections::BTreeMap;
use std::sync::LazyLock;

pub const MARK: &str = "@@openidea:test@@";

const NODE_TEST_REPORTER: &str = include_str!("../../../src/features/run/testing/nodeTestReporter.js");
const MOCHA_HOOK: &str = include_str!("../../../src/features/run/testing/mochaHook.js");
const JASMINE_HOOK: &str = include_str!("../../../src/features/run/testing/jasmineHook.js");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runner {
    NodeTest,
    Mocha,
    Jasmine,
}

fn data_url(source: &str) -> String {
    format!("data:text/javascript;base64,{}", base64::engine::general_purpose::STANDARD.encode(source))
}

static REPORTER: LazyLock<String> = LazyLock::new(|| format!("--test-reporter={}", data_url(NODE_TEST_REPORTER)));
static MOCHA: LazyLock<String> = LazyLock::new(|| format!("--import={}", data_url(MOCHA_HOOK)));
static JASMINE: LazyLock<String> = LazyLock::new(|| format!("--import={}", data_url(JASMINE_HOOK)));

fn add_options(env: &mut BTreeMap<String, String>, added: &[&str]) {
    let options = env.get("NODE_OPTIONS").map(String::as_str).unwrap_or_default();
    let joined = std::iter::once(options).chain(added.iter().copied()).filter(|o| !o.is_empty());
    env.insert("NODE_OPTIONS".into(), joined.collect::<Vec<_>>().join(" "));
}

/// `NODE_OPTIONS` with the runner's reporter or hook added once (node:test keeps `spec` for the console, unless the
/// run chose its own reporter).
pub fn with_reporting(runner: Runner, env: &mut BTreeMap<String, String>) {
    let options = env.get("NODE_OPTIONS").cloned().unwrap_or_default();
    match runner {
        Runner::NodeTest => {
            let chosen =
                options.split_whitespace().any(|o| o == "--test-reporter" || o.starts_with("--test-reporter="));
            if !chosen {
                let destination = "--test-reporter-destination=stdout";
                add_options(env, &["--test-reporter=spec", destination, &REPORTER, destination]);
            }
        }
        Runner::Mocha if !options.contains(MOCHA.as_str()) => add_options(env, &[&MOCHA]),
        Runner::Jasmine if !options.contains(JASMINE.as_str()) => add_options(env, &[&JASMINE]),
        _ => {}
    }
}

/// `NODE_OPTIONS` selecting the node:test tests whose full name (describe chain and name, space separated) matches
/// `pattern`, in place of an earlier pattern: a `package.json` script's arguments can't carry it (`node --test`
/// reads options only before its file patterns).
pub fn with_name_pattern(env: &mut BTreeMap<String, String>, pattern: &str) {
    static EARLIER: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r#"(^|\s)--test-name-pattern=(?:"(?:[^"\\]|\\.)*"|\S+)"#).unwrap());
    let options = env.get("NODE_OPTIONS").map(String::as_str).unwrap_or_default();
    let kept = EARLIER.replace_all(options, "").trim().to_owned();
    env.insert("NODE_OPTIONS".into(), kept);
    // NODE_OPTIONS splits at spaces outside double quotes, where a backslash escapes the next character.
    let quoted = format!("\"{}\"", pattern.replace('\\', "\\\\").replace('"', "\\\""));
    add_options(env, &[&format!("--test-name-pattern={quoted}")]);
}

/// The record lines as test events: a result, the declaration line, the failure's message.
#[derive(Default)]
pub struct RecordsParser;

#[derive(serde::Deserialize)]
struct Record {
    path: Vec<String>,
    status: String,
    ms: Option<f64>,
    file: Option<String>,
    line: Option<u32>,
    col: Option<u32>,
    error: Option<String>,
}

impl LineParser for RecordsParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        let Some(at) = line.find(MARK) else { return Vec::new() };
        let Ok(r) = serde_json::from_str::<Record>(&line[at + MARK.len()..]) else { return Vec::new() };
        if r.path.is_empty() {
            return Vec::new();
        }
        let status = match r.status.as_str() {
            "failed" => Status::Failed,
            "skipped" => Status::Skipped,
            _ => Status::Passed,
        };
        let mut events = vec![Event::Result { path: r.path.clone(), status, ms: r.ms }];
        let file = r.file.clone().or_else(|| (r.path.len() > 1).then(|| r.path[0].clone()));
        if let (Some(line), Some(file)) = (r.line, file) {
            let target = FileTarget { path: file, line: Some(line), col: r.col, by_name: false };
            events.push(Event::Location { path: r.path.clone(), target });
        }
        for text in r.error.iter().flat_map(|e| e.lines()) {
            events.push(Event::Output { path: r.path.clone(), line: text.to_owned() });
        }
        events
    }
}

/// The console side: what a run prints, without the records (from the mark to the end of its line; Jasmine's
/// progress dots share a line with them). A chunk may end inside a record, or inside the mark.
#[derive(Default)]
pub struct RecordFilter {
    held: String,
}

impl RecordFilter {
    pub fn filter(&mut self, text: &str) -> String {
        let mut rest = std::mem::take(&mut self.held) + text;
        let mut out = String::new();
        loop {
            let Some(at) = rest.find(MARK) else { break };
            out.push_str(&rest[..at]);
            match rest[at..].find('\n') {
                Some(end) => rest = rest[at + end + 1..].to_owned(),
                None => {
                    self.held = rest[at..].to_owned();
                    return out;
                }
            }
        }
        let start = (1..MARK.len().min(rest.len() + 1))
            .rev()
            .map(|n| rest.len() - n)
            .find(|&i| rest.is_char_boundary(i) && MARK.starts_with(&rest[i..]))
            .unwrap_or(rest.len());
        out.push_str(&rest[..start]);
        self.held = rest[start..].to_owned();
        out
    }

    /// What is held back when the run ends: the start of a line that turned out not to be a record.
    pub fn finish(&mut self) -> String {
        let held = std::mem::take(&mut self.held);
        if held.starts_with(MARK) { String::new() } else { held }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_becomes_a_result_a_location_and_the_failure() {
        let line = r#"@@openidea:test@@{"path":["test/a.test.js","inventory","ships"],"status":"failed","ms":1.5,"line":11,"col":5,"error":"AssertionError: 1 !== 2\n    at x"}"#;
        let events = RecordsParser.feed(line);
        let path: Vec<String> = ["test/a.test.js", "inventory", "ships"].map(String::from).to_vec();
        assert!(
            matches!(&events[0], Event::Result { path: p, status: Status::Failed, ms: Some(ms) } if *p == path && *ms == 1.5)
        );
        assert!(matches!(&events[1], Event::Location { target, .. }
            if target.path == "test/a.test.js" && target.line == Some(11) && target.col == Some(5)));
        let output: Vec<&str> = events
            .iter()
            .filter_map(|e| if let Event::Output { line, .. } = e { Some(line.as_str()) } else { None })
            .collect();
        assert_eq!(output, ["AssertionError: 1 !== 2", "    at x"]);
        assert!(RecordsParser.feed("  ✔ counts received stock (0.6ms)").is_empty());
        assert!(RecordsParser.feed("@@openidea:test@@{not json").is_empty());
    }

    #[test]
    fn the_console_hides_records_split_across_chunks() {
        let mut f = RecordFilter::default();
        let mut shown = String::new();
        let run = "  ✔ adds\n@@openidea:test@@{\"path\":[\"a\"]}\n.@@openidea:test@@{\"path\":[\"b\"]}\n.done @@\n";
        for chunk in run.as_bytes().chunks(7) {
            shown += &f.filter(std::str::from_utf8(chunk).unwrap_or_else(|_| unreachable!()));
        }
        shown += &f.finish();
        assert_eq!(shown, "  ✔ adds\n..done @@\n");
        let mut f = RecordFilter::default();
        assert_eq!(f.filter("prompt: @@open"), "prompt: ");
        assert_eq!(f.finish(), "@@open");
    }

    #[test]
    fn node_options_get_the_reporter_once_and_one_name_pattern() {
        let mut env = BTreeMap::from([("NODE_OPTIONS".to_owned(), "--max-old-space-size=512".to_owned())]);
        with_reporting(Runner::NodeTest, &mut env);
        with_reporting(Runner::NodeTest, &mut env);
        let options = env["NODE_OPTIONS"].clone();
        assert!(
            options.starts_with("--max-old-space-size=512 --test-reporter=spec --test-reporter-destination=stdout")
        );
        assert_eq!(options.matches("--test-reporter=data:text/javascript;base64,").count(), 1);
        with_name_pattern(&mut env, "^a \"b\"$");
        with_name_pattern(&mut env, "^inventory shipping");
        let options = &env["NODE_OPTIONS"];
        assert!(options.ends_with(" --test-name-pattern=\"^inventory shipping\""), "{options}");
        assert_eq!(options.matches("--test-name-pattern").count(), 1);
        let mut own = BTreeMap::from([("NODE_OPTIONS".to_owned(), "--test-reporter=tap".to_owned())]);
        with_reporting(Runner::NodeTest, &mut own);
        assert_eq!(own["NODE_OPTIONS"], "--test-reporter=tap");
        let mut env = BTreeMap::new();
        with_reporting(Runner::Mocha, &mut env);
        with_reporting(Runner::Mocha, &mut env);
        assert_eq!(env["NODE_OPTIONS"].matches("--import=data:").count(), 1);
    }
}
