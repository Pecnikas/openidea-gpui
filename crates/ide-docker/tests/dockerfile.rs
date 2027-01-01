//! The built-in Dockerfile checks against BuildKit itself and against `dockerfile-language-server`, on one set of
//! files (`fixtures/dockerfile/cases.txt`). What those two say is recorded by the scripts in `compare/`.

use ide_docker::dockerfile::{Dockerfile, Problem, Severity};
use serde_json::Value;
use std::path::Path;

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/dockerfile").join(name);
    // Git on Windows checks the files out with CRLF.
    std::fs::read_to_string(path).unwrap().replace("\r\n", "\n")
}

struct Case {
    name: String,
    text: String,
    problems: Vec<Problem>,
}

impl Case {
    fn line(&self, at: usize) -> u64 {
        self.text[..at].matches('\n').count() as u64
    }

    /// Whether a problem of at least `severity` touches the lines `from..=to`, from 0.
    fn has(&self, from: u64, to: u64, severity: Severity) -> bool {
        self.problems
            .iter()
            .any(|p| p.severity >= severity && self.line(p.at.start) <= to && self.line(p.at.end) >= from)
    }

    fn report(&self) -> String {
        let line = |p: &Problem| {
            let at = self.line(p.at.start) + 1;
            format!("  {at}: {:?} {} [{}] {}\n", p.severity, p.code, &self.text[p.at.clone()], p.message)
        };
        format!("{}\n{}", self.name, self.problems.iter().map(line).collect::<String>())
    }
}

fn cases() -> Vec<Case> {
    let text = format!("\n{}", fixture("cases.txt"));
    let parts = text.split("\n=== ").skip(1);
    parts
        .map(|part| {
            let (name, text) = part.split_once('\n').unwrap();
            let text = format!("{}\n", text.trim_end_matches('\n'));
            Case { name: name.to_owned(), problems: Dockerfile::new(&text).problems(None), text }
        })
        .collect()
}

#[test]
fn good_files_have_no_problems() {
    let bad: String =
        cases().iter().filter(|c| c.name.starts_with("ok:") && !c.problems.is_empty()).map(Case::report).collect();
    assert_eq!(bad, "");
}

/// Its rules that are advice about style, not about what the file does.
const ADVICE: [&str; 4] = ["JSONArgsRecommended", "SecretsUsedInArgOrEnv", "FromAsCasing", "InvalidDefaultArgInFrom"];

#[test]
fn errors_are_the_ones_buildkit_stops_at() {
    let recorded: Value = serde_json::from_str(&fixture("buildkit.json")).unwrap();
    let mut wrong = String::new();
    for case in cases() {
        let said =
            recorded.get(&case.name).unwrap_or_else(|| panic!("record {:?} with compare/buildkit.go", case.name));
        let error = said["error"].as_str();
        let ours = case.problems.iter().any(|p| p.severity == Severity::Error);
        // BuildKit counts the line of a second directive from 0.
        let line = said["line"].as_u64().filter(|_| case.name != "escape twice");
        let found = match line {
            Some(line) => case.has(line - 1, line - 1, Severity::Error),
            None => ours,
        };
        // Whether these fail depends on the base image, a later build and `--build-arg`.
        let later = matches!(
            case.name.as_str(),
            "mount without a target" | "onbuild with an unknown instruction" | "an argument with no default in from"
        );
        if error.is_some() != found && !later || (error.is_none() && ours && !later) {
            wrong += &format!("BuildKit: {error:?} at {}\n{}", said["line"], case.report());
        }
        for lint in said["lint"].as_array().into_iter().flatten() {
            let (rule, line) = lint.as_str().unwrap().split_once(':').unwrap();
            let line = line.parse::<u64>().unwrap().saturating_sub(1);
            // A Windows path, and a use of a variable with a default.
            let known = matches!(case.name.as_str(), "ok: backtick escape" | "ok: env forms");
            if !ADVICE.contains(&rule) && !known && !case.has(line.saturating_sub(1), line, Severity::Weak) {
                wrong += &format!("BuildKit: {rule} at {}\n{}", line + 1, case.report());
            }
        }
    }
    assert_eq!(wrong, "");
}

/// What the language server says and is not so: the case, the server's code and why.
const SERVER_IS_WRONG: &[(&str, u64, &str)] = &[
    ("ok: copy everything", 23, "`.` and `..` are folders"),
    ("ok: add from the network", 39, "`--unpack` is a flag of `ADD`"),
    ("two stages with one name", 10, "reported once, at the second stage"),
    ("ok: lower case throughout", 0, "one case throughout is fine for BuildKit"),
];

#[test]
fn everything_the_language_server_finds_is_found() {
    let recorded: Value = serde_json::from_str(&fixture("server.json")).unwrap();
    let (mut missed, mut theirs, mut ours) = (String::new(), 0, 0);
    for case in cases() {
        ours += usize::from(!case.problems.is_empty());
        let said = recorded.get(&case.name).unwrap_or_else(|| panic!("record {:?} with compare/server.mjs", case.name));
        let said = said.as_array().unwrap();
        theirs += usize::from(!said.is_empty());
        for d in said {
            let code = d["code"].as_u64().unwrap();
            if SERVER_IS_WRONG.iter().any(|(name, c, _)| *name == case.name && *c == code) {
                continue;
            }
            let severity = if d["severity"] == 1 { Severity::Warning } else { Severity::Weak };
            if !case.has(d["line"].as_u64().unwrap(), d["end"].as_u64().unwrap(), severity) {
                missed += &format!("server: {} at {}\n{}", d["message"], d["line"], case.report());
            }
        }
    }
    assert_eq!(missed, "");
    assert!(ours > theirs, "files with problems: {ours} here, {theirs} by the server");
}

/// The advice BuildKit gives too is given for the same lines.
#[test]
fn shared_advice_is_the_same_as_buildkits() {
    let recorded: Value = serde_json::from_str(&fixture("buildkit.json")).unwrap();
    for case in cases() {
        let said = &recorded[&case.name];
        // It stops at an error, before the advice; and it gives some on an empty `CMD`, which runs nothing.
        if said["error"].is_string() || case.name == "ok: shell tests are not json" {
            continue;
        }
        for (code, rule) in [("shell-form", "JSONArgsRecommended"), ("secret-in-image", "SecretsUsedInArgOrEnv")] {
            let advice = Dockerfile::new(&case.text).advice();
            let ours: Vec<u64> = advice.iter().filter(|p| p.code == code).map(|p| case.line(p.at.start) + 1).collect();
            let lint = said["lint"].as_array().into_iter().flatten().filter_map(|l| l.as_str()?.split_once(':'));
            let theirs: Vec<u64> = lint.filter(|(r, _)| *r == rule).map(|(_, line)| line.parse().unwrap()).collect();
            assert_eq!(ours, theirs, "{code} in {:?}", case.name);
        }
    }
}

#[test]
fn a_numbered_stage_before_any_from_is_unknown() {
    let problems = Dockerfile::new("COPY --from=3 a b\n").problems(None);
    assert!(problems.iter().any(|p| p.message == "There is no stage yet: a stage starts with `FROM`"), "{problems:?}");
}
