//! `cypress run`: the results come from the `teamcity` reporter Cypress ships, and the spec they belong to from the
//! `Running:` line above them. Tests are named `[spec, ...suites, test]`. The console hides the messages.

use crate::exec::links::FileTarget;
use crate::lang::native::cpptests::service_message;
use crate::testing::testtree::{ANSI, Event, LineParser, Status, append_script_args, drop_flag, unique};
use ide_run::RunConfig;
use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;

/// Starts the lines the console hides.
pub const MARK: &str = "##teamcity[";

const REPORTER_FLAGS: &[&str] = &["--reporter", "-r"];

fn option<'a>(args: &'a [String], names: &[&str]) -> Option<&'a str> {
    args.iter().enumerate().find_map(|(i, arg)| {
        names.iter().find_map(|name| {
            if arg == name {
                return args.get(i + 1).map(String::as_str);
            }
            arg.strip_prefix(name)?.strip_prefix('=')
        })
    })
}

/// `--reporter teamcity`, unless the run already chose what it prints.
pub fn with_reporter(mut config: RunConfig) -> RunConfig {
    if option(&config.args, REPORTER_FLAGS).is_none() {
        let extra = ["--reporter", "teamcity"].map(str::to_owned).to_vec();
        config.args = append_script_args(&config.command, &config.args, extra);
    }
    config
}

/// Whether the run prints the messages that [`Parser`] reads.
pub fn reports(config: &RunConfig) -> bool {
    option(&config.args, REPORTER_FLAGS).is_some_and(|r| r == "teamcity")
}

/// Whether the spec at `path`, relative to the folder `dir` of the configuration, is a component test: Cypress looks
/// for those everywhere but among the end-to-end specs, once `cypress.config.*` has a `component` section.
pub fn is_component(dir: &Path, path: &str) -> bool {
    static COMPONENT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^\s*component\s*:\s*\{|[{,]\s*component\s*:\s*\{").expect("a valid pattern"));
    if path.starts_with("cypress/e2e/") {
        return false;
    }
    let mut configs = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let config = configs.find(|e| e.file_name().to_string_lossy().starts_with("cypress.config."));
    config.and_then(|c| std::fs::read_to_string(c.path()).ok()).is_some_and(|text| COMPONENT.is_match(&text))
}

/// The specs of the failed tests, whole: Cypress selects no single test.
pub fn rerun_args(config: &RunConfig, failed: &[&Vec<String>]) -> Option<Vec<String>> {
    let specs = unique(failed.iter().map(|p| p[0].clone()));
    let given = option(&config.args, &["--spec", "-s"]);
    // `Running:` names a spec by the part of its path that tells it from the others; the run's own argument has the rest.
    let specs: Vec<String> = specs
        .into_iter()
        .map(|spec| {
            let whole = given.into_iter().flat_map(|g| g.split(',')).find(|g| g.ends_with(&spec));
            whole.map_or_else(|| if spec.contains('/') { spec.clone() } else { format!("**/{spec}") }, str::to_owned)
        })
        .collect();
    if specs.is_empty() {
        return None;
    }
    let kept = drop_flag(&config.args, &["--spec", "-s"]);
    Some(append_script_args(&config.command, &kept, vec!["--spec".into(), specs.join(",")]))
}

#[derive(Default)]
pub struct Parser {
    /// The spec the run was started with, when it is one file.
    given: Option<String>,
    spec: Option<String>,
    suites: Vec<String>,
    /// The last test that started, and how it ended when that is known already.
    open: Option<(Vec<String>, Option<Status>)>,
}

impl Parser {
    pub fn of(config: &RunConfig) -> Self {
        let given = option(&config.args, &["--spec", "-s"]).filter(|s| !s.contains([',', '*', '{']));
        Self { given: given.map(str::to_owned), ..Self::default() }
    }

    fn path(&self, name: &str) -> Vec<String> {
        self.spec.iter().chain(&self.suites).cloned().chain([name.to_owned()]).collect()
    }

    fn started(&mut self, spec: &str) {
        let whole = self.given.as_deref().filter(|g| g.ends_with(spec));
        self.spec = Some(whole.unwrap_or(spec).to_owned());
        self.suites.clear();
        self.open = None;
    }
}

/// The first frame in the user's own code: `at Context.eval (webpack:///./cypress/e2e/cart.cy.ts:12:22)`.
fn failure_at(details: &str) -> Option<FileTarget> {
    static FRAME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:webpack://(?:/|[^/]*/)(?:\./)?|\()([^\s():]+\.[cm]?[jt]sx?):(\d+):(\d+)")
            .expect("a valid pattern")
    });
    details.lines().find_map(|line| {
        let m = FRAME.captures(line).filter(|m| !m[1].contains("node_modules") && !m[1].contains("__cypress"))?;
        let path = m[1].trim_start_matches("./").to_owned();
        Some(FileTarget { path, line: m[2].parse().ok(), col: m[3].parse().ok(), by_name: false })
    })
}

impl LineParser for Parser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        static RUNNING: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^\s*Running:\s+(\S.*?)\s+\(\d+ of \d+\)\s*$").expect("a valid pattern"));
        let plain = ANSI.replace_all(line, "");
        if let Some(m) = RUNNING.captures(&plain) {
            self.started(&m[1]);
            return Vec::new();
        }
        let Some((kind, a)) = plain.find(MARK).and_then(|at| service_message(&plain[at..])) else { return Vec::new() };
        let name = a.get("name").cloned().unwrap_or_default();
        let mut events = Vec::new();
        match kind.as_str() {
            "testSuiteStarted" => self.suites.push(name),
            "testSuiteFinished" => {
                if self.suites.last() == Some(&name) {
                    self.suites.pop();
                }
            }
            "testStarted" => {
                let path = self.path(&name);
                events.push(Event::Result { path: path.clone(), status: Status::Running, ms: None });
                self.open = Some((path, None));
            }
            "testFailed" | "testIgnored" => {
                let failed = kind == "testFailed";
                let path = self.path(&name);
                let status = if failed { Status::Failed } else { Status::Skipped };
                events.push(Event::Result { path: path.clone(), status, ms: None });
                if failed {
                    let details = a.get("details").or_else(|| a.get("message")).map_or("", String::as_str);
                    if let Some(target) = failure_at(details) {
                        events.push(Event::Location { path: path.clone(), target });
                    }
                    let output = details.lines().map(|l| Event::Output { path: path.clone(), line: l.to_owned() });
                    events.extend(output);
                }
                self.open = Some((path, Some(status)));
            }
            "testFinished" => {
                // The time of a test that failed comes with its end.
                let ms = a.get("duration").and_then(|d| d.parse().ok());
                let status = match self.open.take() {
                    Some((path, None)) => Some((path, Status::Passed)),
                    Some((path, Some(Status::Failed))) if ms.is_some() => Some((path, Status::Failed)),
                    _ => None,
                };
                events.extend(status.map(|(path, status)| Event::Result { path, status, ms }));
            }
            _ => {}
        }
        events
    }

    /// The browser crashed inside a test.
    fn end(&mut self) -> Vec<Event> {
        let died = self.open.take().filter(|(_, ended)| ended.is_none());
        died.map(|(path, _)| Event::Result { path, status: Status::Failed, ms: None }).into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `mocha-teamcity-reporter` 3.0.0, the one Cypress ships, prints, below Cypress's own heading.
    const RUN: &str = r"  Running:  cart.cy.ts                                                                      (1 of 2)
##teamcity[testSuiteStarted name='cart' flowId='12191']
##teamcity[testStarted name='adds' captureStandardOutput='true' flowId='12191']
##teamcity[testFinished name='adds' duration='7' flowId='12191']
##teamcity[testSuiteStarted name='coupons |[x|]' flowId='12191']
##teamcity[testStarted name='fails |'here|'' captureStandardOutput='true' flowId='12191']
##teamcity[testFailed name='fails |'here|'' message='no || way' details='AssertionError: no || way|n    at Context.eval (webpack:///./cypress/e2e/cart.cy.ts:12:22)' captureStandardOutput='true' flowId='12191']
##teamcity[testFinished name='fails |'here|'' duration='0' flowId='12191']
##teamcity[testIgnored name='later' message='later' flowId='12191']
##teamcity[testFinished name='later' flowId='12191']
##teamcity[testSuiteFinished name='coupons |[x|]' duration='2' flowId='12191']
##teamcity[testSuiteFinished name='cart' duration='3' flowId='12191']
  Running:  login.cy.ts                                                                     (2 of 2)
##teamcity[testStarted name='hangs' captureStandardOutput='true' flowId='12191']";

    fn config(args: &[&str]) -> RunConfig {
        let value = serde_json::json!({"id": "c", "name": "c", "kind": "cypress", "command": "npx", "args": args,
            "env": {}, "detected": false, "isTest": true, "allowParallel": false});
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn results_are_named_by_spec_suites_and_test() {
        let mut parser = Parser::of(&config(&["cypress", "run", "--spec", "cypress/e2e/cart.cy.ts"]));
        let mut events: Vec<Event> = RUN.lines().flat_map(|l| parser.feed(l)).collect();
        events.extend(parser.end());
        let results: Vec<(String, Status, Option<f64>)> = events
            .iter()
            .filter_map(|e| match e {
                Event::Result { path, status, ms } if *status != Status::Running => {
                    Some((path.join(" > "), *status, *ms))
                }
                _ => None,
            })
            .collect();
        let spec = "cypress/e2e/cart.cy.ts";
        assert_eq!(
            results,
            [
                (format!("{spec} > cart > adds"), Status::Passed, Some(7.)),
                (format!("{spec} > cart > coupons [x] > fails 'here'"), Status::Failed, None),
                (format!("{spec} > cart > coupons [x] > fails 'here'"), Status::Failed, Some(0.)),
                (format!("{spec} > cart > coupons [x] > later"), Status::Skipped, None),
                ("login.cy.ts > hangs".to_owned(), Status::Failed, None),
            ]
        );
        let at = events.iter().find_map(|e| if let Event::Location { target, .. } = e { Some(target) } else { None });
        let at = at.expect("where it failed");
        assert_eq!((at.path.as_str(), at.line, at.col), (spec, Some(12), Some(22)));
    }

    #[test]
    fn a_rerun_takes_the_specs_of_the_failed_tests() {
        let failed = [vec!["cypress/e2e/cart.cy.ts".to_owned(), "a".into()], vec!["login.cy.ts".into(), "b".into()]];
        let failed: Vec<&Vec<String>> = failed.iter().collect();
        let args = rerun_args(&config(&["cypress", "run", "--spec", "cypress/e2e/*.cy.ts", "--headed"]), &failed);
        assert_eq!(args.unwrap(), ["cypress", "run", "--headed", "--spec", "cypress/e2e/cart.cy.ts,**/login.cy.ts"]);
    }

    #[test]
    fn the_reporter_is_added_once_and_a_chosen_one_stays() {
        let args = |args: &[&str]| with_reporter(config(args)).args;
        assert_eq!(args(&["cypress", "run"]), ["cypress", "run", "--reporter", "teamcity"]);
        assert_eq!(args(&["cypress", "run", "--reporter=junit"]), ["cypress", "run", "--reporter=junit"]);
        assert!(
            reports(&with_reporter(config(&["cypress", "run"])))
                && !reports(&config(&["cypress", "run", "-r", "spec"]))
        );
    }
}
