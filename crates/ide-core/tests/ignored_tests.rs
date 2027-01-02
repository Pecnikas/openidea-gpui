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
    /// With its modules: `module::inner::name`.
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

/// What ends the raw string that begins in `line` and goes on in the next one.
fn raw_string_left_open(line: &str) -> Option<String> {
    line.match_indices('r').find_map(|(at, _)| {
        let inside_a_word = line[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
        let after = line[at + 1..].trim_start_matches('#');
        let text = after.strip_prefix('"').filter(|_| !inside_a_word)?;
        let end = format!("\"{}", "#".repeat(line.len() - at - 1 - after.len()));
        (!text.contains(&end)).then_some(end)
    })
}

/// The lines of a source file, each with the modules written around it in the file: `outer::inner::`.
fn with_modules(source: &str) -> Vec<(String, &str)> {
    let mut open: Vec<(&str, &str)> = Vec::new();
    let mut lines = Vec::new();
    // The end of the raw string that a line before this one began: its braces are not the file's.
    let mut raw: Option<String> = None;
    for line in source.lines() {
        let text = line.trim();
        let in_raw = raw.is_some();
        let rest = match &raw {
            Some(end) => text.split_once(end.as_str()).map(|(_, rest)| rest),
            None => Some(text),
        };
        if let Some(rest) = rest {
            raw = raw_string_left_open(rest);
        }
        if in_raw {
            lines.push((open.iter().map(|(_, name)| format!("{name}::")).collect(), text));
            continue;
        }
        let indent = &line[..line.len() - line.trim_start().len()];
        if text == "}" && open.last().is_some_and(|(i, _)| *i == indent) {
            open.pop();
        }
        lines.push((open.iter().map(|(_, name)| format!("{name}::")).collect(), text));
        let declared =
            text.strip_suffix(" {").and_then(|t| t.strip_prefix("mod ").or(t.split_once(" mod ").map(|t| t.1)));
        if let Some(name) = declared.filter(|n| n.chars().all(|c| c.is_alphanumeric() || c == '_')) {
            open.push((indent, name));
        }
    }
    lines
}

/// The ignored tests of a source file, each with its reason (empty where it gives none).
fn ignored(source: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let all = with_modules(source);
    let mut lines = all.iter();
    while let Some((_, line)) = lines.next() {
        let Some(attribute) = line.strip_prefix("#[ignore") else { continue };
        let reason = attribute.split_once('"').and_then(|(_, r)| r.rsplit_once('"')).map_or("", |(r, _)| r);
        let Some((modules, name)) = lines.by_ref().find_map(|(m, l)| Some((m, function(l)?))) else { break };
        let Some(metavariable) = name.strip_prefix('$') else {
            found.push((format!("{modules}{name}"), reason.to_owned()));
            continue;
        };
        // `macro_rules! smoke { ($($name:ident: ..` makes a test of each `name: ..` line of its calls.
        let macros = source.lines().filter_map(|l| l.trim().strip_prefix("macro_rules! ")?.split_whitespace().next());
        let calls: Vec<String> = macros.map(|m| format!("{m}! {{")).collect();
        assert!(!calls.is_empty(), "${metavariable} is not of a macro");
        let mut inside = false;
        for (modules, line) in &all {
            if calls.iter().any(|c| line == c) {
                inside = true;
            } else if *line == "}" {
                inside = false;
            } else if inside && let Some((name, _)) = line.split_once(": ") {
                found.push((format!("{modules}{name}"), reason.to_owned()));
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

/// The modules of a file: `a::b::` for `a/b.rs` and `a/b/mod.rs` in `src`, and for `<target>/a/b.rs` in `tests`.
/// `named`: the files that another takes with `#[path = ".."]`, each with that other and the name it gives.
fn file_modules(dir: &Path, file: &Path, named: &BTreeMap<PathBuf, (PathBuf, String)>) -> String {
    if let Some((parent, name)) = named.get(file) {
        return format!("{}{name}::", file_modules(dir, parent, named));
    }
    let in_tests = file.starts_with(dir.join("tests"));
    let base = dir.join(if in_tests { "tests" } else { "src" });
    let relative = file.strip_prefix(base).unwrap().with_extension("");
    let parts = relative.iter().skip(usize::from(in_tests)).map(|p| p.to_string_lossy());
    parts.filter(|p| !matches!(&**p, "mod" | "main" | "lib")).map(|p| format!("{p}::")).collect()
}

/// The files that `files` take with `#[path = ".."]` from the folder of their own or one below it.
fn named_by_path(files: &[PathBuf]) -> BTreeMap<PathBuf, (PathBuf, String)> {
    let mut named = BTreeMap::new();
    for file in files {
        let text = std::fs::read_to_string(file).unwrap();
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        for pair in lines.windows(2) {
            let path = pair[0].strip_prefix("#[path = \"").and_then(|p| p.strip_suffix("\"]"));
            let name = pair[1].strip_prefix("mod ").and_then(|m| m.strip_suffix(';'));
            if let (Some(path), Some(name)) = (path, name)
                && !path.starts_with("..")
            {
                named.insert(file.parent().unwrap().join(path), (file.clone(), name.to_owned()));
            }
        }
    }
    named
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
        let named = named_by_path(&files);
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            let found = ignored(&text);
            let in_lib = file.starts_with(dir.join("src"));
            let target = if in_lib { Some("lib".to_owned()) } else { target(&dir.join("tests"), &file) };
            let Some(target) = target else {
                assert!(found.is_empty(), "no test target has {}", file.display());
                continue;
            };
            let of_file = file_modules(&dir, &file, &named);
            let test = |name: &str| Test {
                package: package.clone(),
                target: target.clone(),
                name: format!("{of_file}{name}"),
            };
            functions.extend(
                with_modules(&text).iter().filter_map(|(modules, l)| Some(test(&format!("{modules}{}", function(l)?)))),
            );
            tests.extend(found.into_iter().map(|(name, reason)| (test(&name), reason)));
        }
    }
    functions.extend(tests.keys().cloned());
    (tests, functions)
}

/// Whether the line `listed` of a list stands for `test`, as `testenv/run.sh` reads it: `*` for every test of the
/// target, `module::*` for those of a module, and a name for the tests whose full name ends in it.
fn stands_for(listed: &Test, test: &Test) -> bool {
    (&listed.package, &listed.target) == (&test.package, &test.target)
        && match listed.name.strip_suffix('*') {
            Some(modules) => test.name.starts_with(modules),
            None => test.name.strip_suffix(&listed.name).is_some_and(|m| m.is_empty() || m.ends_with("::")),
        }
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
            let test = Test { package: package.into(), target: target.into(), name: test.into() };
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
    let mut listed = Vec::new();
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
                source.keys().any(|t| stands_for(&test, t))
            } else {
                functions.iter().any(|f| stands_for(&test, f))
            };
            if !known {
                let what = if not_run { "ignored test" } else { "test" };
                problems.insert(format!("{list}: {test} is no {what}"));
            }
            listed.push((test, list.clone()));
        }
    }
    for (test, reason) in &source {
        let lines: Vec<_> = listed.iter().filter(|(line, _)| stands_for(line, test)).collect();
        // Those that name it, and do not take it with its module.
        let named: Vec<_> =
            lines.iter().filter(|(line, _)| !line.name.ends_with('*')).map(|(_, l)| l.as_str()).collect();
        let is_test = !NOT_TESTS.iter().any(|r| reason.starts_with(r));
        if named.len() > 1 && named.contains(&"not-run.txt") {
            problems.insert(format!("{test} is in {}", named.join(" and ")));
        }
        if reason.is_empty() {
            problems.insert(format!("{test}: #[ignore] without a reason"));
        } else if is_test && lines.is_empty() {
            problems.insert(format!("{test} ({reason}) is in no list of testenv/suites"));
        } else if !is_test && !named.is_empty() {
            problems.insert(format!("{test} ({reason}) is not a test to run, but a list names it"));
        }
    }
    let problems: Vec<String> = problems.into_iter().collect();
    assert!(problems.is_empty(), "{} problems:\n{}", problems.len(), problems.join("\n"));
}

#[test]
fn ignored_tests_are_read_from_the_source() {
    // Not as attributes, which the test above would read.
    let source = r###"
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

mod inner {
    pub(crate) mod deep {
        #[test]
        @ignore = "slow"]
        fn nested() {
            let program = r#"
    }
}
"#;
        }
    }

    @ignore = "slow"]
    #[test]
    fn less_deep() {}
}

@ignore]
#[test]
fn bare() {}
"###
    .replace('@', "#[");
    let found = ignored(&source);
    let found: Vec<(&str, &str)> = found.iter().map(|(n, r)| (n.as_str(), r.as_str())).collect();
    assert_eq!(
        found,
        [
            ("java", "builds"),
            ("go", "builds"),
            ("with_a_reason", "needs \\\"gopls\\\""),
            ("inner::deep::nested", "slow"),
            ("inner::less_deep", "slow"),
            ("bare", "")
        ]
    );
}

#[test]
fn a_raw_string_goes_on_in_the_next_line() {
    assert_eq!(raw_string_left_open("let a = r##\"fn main() {").as_deref(), Some("\"##"));
    assert_eq!(raw_string_left_open("let a = r\"{").as_deref(), Some("\""));
    for line in ["call(\"number\");", "let a = r#\"{}\"#;", "r#type(", "let a = b;"] {
        assert_eq!(raw_string_left_open(line), None, "{line}");
    }
}

#[test]
fn a_line_stands_for_the_tests_that_the_suite_runs() {
    let test = |name: &str| Test { package: "p".into(), target: "t".into(), name: name.into() };
    let full = test("everything::every_click::at_a_breakpoint");
    for line in ["*", "everything::*", "everything::every_click::*", "at_a_breakpoint", "every_click::at_a_breakpoint"]
    {
        assert!(stands_for(&test(line), &full), "{line}");
    }
    for line in ["everything::at_a_breakpoint", "breakpoint", "every_click::*", "every::*", "other::*"] {
        assert!(!stands_for(&test(line), &full), "{line}");
    }
    assert!(!stands_for(&Test { target: "lib".into(), ..full.clone() }, &full));
}

#[test]
fn a_file_stands_for_its_modules() {
    let of = |file: &str| {
        let taken = (PathBuf::from("crate/tests/area/part.rs"), "own_name".to_owned());
        let named = BTreeMap::from([(PathBuf::from("crate/tests/area/other/file.rs"), taken)]);
        file_modules(Path::new("crate"), &Path::new("crate").join(file), &named)
    };
    assert_eq!(of("src/lib.rs"), "");
    assert_eq!(of("src/a/b.rs"), "a::b::");
    assert_eq!(of("src/a/mod.rs"), "a::");
    assert_eq!(of("tests/alone.rs"), "");
    assert_eq!(of("tests/area/main.rs"), "");
    assert_eq!(of("tests/area/part.rs"), "part::");
    assert_eq!(of("tests/area/other/file.rs"), "part::own_name::");
}
