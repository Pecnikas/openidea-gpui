//! Every `#[ignore]`d test of the workspace is run by a suite of `testenv/` or stands in `testenv/suites/not-run.txt`
//! with the reason why nothing runs it, so that none is forgotten.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Reasons of tests that are not meant to be run with the others, by their first words.
const NOT_TESTS: [&str; 2] = ["measurement: ", "helper process"];

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Test {
    package: String,
    /// `lib`, or the name of the file in `tests/`.
    target: String,
    /// Without its modules: the lists name them, the source does not.
    name: String,
}

impl std::fmt::Display for Test {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {} {}", self.package, self.target, self.name)
    }
}

/// The name that `line` declares as a function: `async fn name(`.
fn function(line: &str) -> Option<&str> {
    let (before, rest) = line.split_once("fn ")?;
    let declares = before.split_whitespace().all(|w| matches!(w, "pub" | "async" | "unsafe") || w.starts_with("pub("));
    declares.then(|| rest.split(['(', '<']).next().unwrap_or(rest).trim())
}

/// The ignored tests of a source file, each with its reason (empty where it gives none).
fn ignored(source: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut lines = source.lines().map(str::trim).peekable();
    while let Some(line) = lines.next() {
        let Some(attribute) = line.strip_prefix("#[ignore") else { continue };
        let reason = attribute.split_once('"').and_then(|(_, r)| r.rsplit_once('"')).map_or("", |(r, _)| r);
        let Some(name) = lines.by_ref().find_map(function) else { break };
        let Some(metavariable) = name.strip_prefix('$') else {
            found.push((name.to_owned(), reason.to_owned()));
            continue;
        };
        // `macro_rules! smoke { ($($name:ident: ..` makes a test of each `name: ..` line of its calls.
        let macros = source.lines().filter_map(|l| l.trim().strip_prefix("macro_rules! ")?.split_whitespace().next());
        let calls: Vec<String> = macros.map(|m| format!("{m}! {{")).collect();
        assert!(!calls.is_empty(), "${metavariable} is not of a macro");
        let mut inside = false;
        for line in source.lines() {
            if calls.iter().any(|c| line == c) {
                inside = true;
            } else if line == "}" {
                inside = false;
            } else if inside && let Some((name, _)) = line.trim().split_once(": ") {
                found.push((name.to_owned(), reason.to_owned()));
            }
        }
    }
    found
}

fn rust_files(dir: &Path, into: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, into);
        } else if path.extension().is_some_and(|e| e == "rs") {
            into.push(path);
        }
    }
}

/// The test target of a file in `tests/`: `a.rs`, `a/main.rs`, or a module of either, which another target may take
/// with `#[path = "a/b.rs"]`. None for a module several targets share, such as `common`.
fn target(tests: &Path, file: &Path) -> Option<String> {
    let relative = file.strip_prefix(tests).unwrap();
    let first = Path::new(relative.components().next().unwrap().as_os_str()).file_stem().unwrap().to_string_lossy();
    if relative.components().count() == 1
        || tests.join(format!("{first}.rs")).is_file()
        || tests.join(&*first).join("main.rs").is_file()
    {
        return Some(first.into_owned());
    }
    let attribute = format!("#[path = \"{}\"]", relative.to_string_lossy().replace('\\', "/"));
    let mut targets = Vec::new();
    rust_files(tests, &mut targets);
    let target = targets.iter().find(|t| std::fs::read_to_string(t).unwrap().contains(&attribute));
    Some(target?.file_stem().unwrap().to_string_lossy().into())
}

/// The ignored tests of every crate with their reasons, and all functions.
fn in_source(crates: &Path) -> (BTreeMap<Test, String>, BTreeSet<Test>) {
    let (mut tests, mut functions) = (BTreeMap::new(), BTreeSet::new());
    for entry in std::fs::read_dir(crates).unwrap() {
        let dir = entry.unwrap().path();
        let package = dir.file_name().unwrap().to_string_lossy().into_owned();
        let mut files = Vec::new();
        rust_files(&dir.join("src"), &mut files);
        rust_files(&dir.join("tests"), &mut files);
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            let found = ignored(&text);
            let in_lib = file.starts_with(dir.join("src"));
            let target = if in_lib { Some("lib".to_owned()) } else { target(&dir.join("tests"), &file) };
            let Some(target) = target else {
                assert!(found.is_empty(), "no test target has {}", file.display());
                continue;
            };
            functions.extend(text.lines().filter_map(|l| function(l.trim())).map(|name| Test {
                package: package.clone(),
                target: target.clone(),
                name: name.into(),
            }));
            for (name, reason) in found {
                tests.insert(Test { package: package.clone(), target: target.clone(), name }, reason);
            }
        }
    }
    functions.extend(tests.keys().cloned());
    (tests, functions)
}

/// The tests of a list: `<crate> <target> <test> ..` in each line that is not empty or a comment.
fn in_list(path: &Path) -> Vec<(Test, String)> {
    let text = std::fs::read_to_string(path).unwrap();
    let lines = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#'));
    lines
        .map(|line| {
            let mut words = line.splitn(4, ' ');
            let mut word = || words.next().unwrap_or_else(|| panic!("{}: {line}", path.display()));
            let (package, target, test) = (word(), word(), word());
            let name = test.rsplit("::").next().unwrap();
            let test = Test { package: package.into(), target: target.into(), name: name.into() };
            (test, words.next().unwrap_or_default().to_owned())
        })
        .collect()
}

#[test]
fn every_ignored_test_belongs_to_a_suite_or_says_why_nothing_runs_it() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (source, functions) = in_source(&root.join("crates"));
    let suites = root.join("testenv/suites");
    let mut problems = BTreeSet::new();
    let mut listed = BTreeMap::new();
    for entry in std::fs::read_dir(&suites).unwrap() {
        let path = entry.unwrap().path();
        let list = path.file_name().unwrap().to_string_lossy().into_owned();
        let not_run = list == "not-run.txt";
        if !not_run && !list.ends_with(".tests") {
            continue;
        }
        for (test, rest) in in_list(&path) {
            if not_run && !rest.starts_with("# ") {
                problems.insert(format!("{list}: {test} gives no reason (`# why`)"));
            }
            let known = if not_run {
                source.contains_key(&test)
            } else if test.name == "*" {
                functions.iter().any(|f| (&f.package, &f.target) == (&test.package, &test.target))
            } else {
                functions.contains(&test)
            };
            if !known {
                let what = if not_run { "ignored test" } else { "test" };
                problems.insert(format!("{list}: {test} is no {what}"));
            }
            if let Some(other) = listed.insert(test.clone(), list.clone())
                && (not_run || other == "not-run.txt")
            {
                problems.insert(format!("{test} is in {other} and {list}"));
            }
        }
    }
    for (test, reason) in &source {
        let whole_target = Test { name: "*".into(), ..test.clone() };
        let in_a_list = listed.contains_key(test) || listed.contains_key(&whole_target);
        let is_test = !NOT_TESTS.iter().any(|r| reason.starts_with(r));
        if reason.is_empty() {
            problems.insert(format!("{test}: #[ignore] without a reason"));
        } else if is_test && !in_a_list {
            problems.insert(format!("{test} ({reason}) is in no list of testenv/suites"));
        } else if !is_test && listed.contains_key(test) {
            problems.insert(format!("{test} ({reason}) is not a test to run, but a list names it"));
        }
    }
    let problems: Vec<String> = problems.into_iter().collect();
    assert!(problems.is_empty(), "{} problems:\n{}", problems.len(), problems.join("\n"));
}

#[test]
fn ignored_tests_are_read_from_the_source() {
    // Not as attributes, which the test above would read.
    let source = r##"
macro_rules! smoke {
    ($($name:ident: $generator:literal;)*) => {
        $(
            #[test]
            @ignore = "builds"]
            fn $name() {}
        )*
    };
}

smoke! {
    java: "java";
    go: "go";
}

#[test]
@ignore = "needs \"gopls\""]
pub(crate) async fn with_a_reason<T>() {}

#[test]
#[cfg_attr(windows, ignore = "Unix paths")]
fn run_elsewhere() {}

@ignore]
#[test]
fn bare() {}
"##
    .replace('@', "#[");
    let found = ignored(&source);
    let found: Vec<(&str, &str)> = found.iter().map(|(n, r)| (n.as_str(), r.as_str())).collect();
    assert_eq!(found, [("java", "builds"), ("go", "builds"), ("with_a_reason", "needs \\\"gopls\\\""), ("bare", "")]);
}
