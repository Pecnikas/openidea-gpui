//! The filters in the settings of nextest name test binaries and modules that exist. nextest refuses the whole file, and
//! runs nothing, when it does not know a binary; a module it does not know just loses its settings.

use std::collections::BTreeSet;
use std::path::Path;

const SETTINGS: [&str; 2] = [".config/nextest.toml", "testenv/nextest.toml"];

/// The arguments of `name(..)` in a filter.
fn arguments<'a>(filter: &'a str, name: &str) -> Vec<&'a str> {
    let call = format!("{name}(");
    let starts = filter.match_indices(&call).filter(|(at, _)| {
        !filter[..*at].ends_with(|c: char| c.is_alphanumeric() || c == '_') // `binary(` is not in `my_binary(`
    });
    starts
        .filter_map(|(at, _)| {
            let rest = &filter[at + call.len()..];
            let end = if rest.starts_with('/') { rest.find("/)")? + 1 } else { rest.find(')')? };
            Some(&rest[..end])
        })
        .collect()
}

/// The modules at the start of `/^(a|b)::/` or `/^a::b::/`. Not those that are patterns themselves.
fn modules(argument: &str) -> Vec<&str> {
    let Some((first, _)) = argument.strip_prefix("/^").and_then(|a| a.split_once("::")) else { return Vec::new() };
    let first = first.strip_prefix('(').and_then(|f| f.strip_suffix(')')).unwrap_or(first);
    first.split('|').filter(|m| m.chars().all(|c| c.is_alphanumeric() || c == '_')).collect()
}

/// The names of the Rust files below `dir`, `a/mod.rs` and `a/main.rs` as `a`.
fn files(dir: &Path, into: &mut BTreeSet<String>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, into);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let whole_folder = path.ends_with("mod.rs") || path.ends_with("main.rs");
            let named = if whole_folder { path.parent().unwrap() } else { &path };
            into.insert(named.file_stem().unwrap().to_string_lossy().into_owned());
        }
    }
}

/// The test binaries of a crate: `tests/a.rs` and `tests/a/main.rs`.
fn binaries(tests: &Path) -> BTreeSet<String> {
    let paths = std::fs::read_dir(tests).into_iter().flatten().map(|e| e.unwrap().path());
    let is_binary = |p: &std::path::PathBuf| p.extension().is_some_and(|e| e == "rs") || p.join("main.rs").is_file();
    paths.filter(is_binary).map(|p| p.file_stem().unwrap().to_string_lossy().into_owned()).collect()
}

/// What is wrong in the settings `text`. `binaries`: as `crate::name`.
fn check(text: &str, binaries: &BTreeSet<String>, files: &BTreeSet<String>) -> Vec<String> {
    let mut problems = Vec::new();
    for filter in text.lines().filter_map(|l| l.trim().strip_prefix("filter = ")) {
        for argument in arguments(filter, "binary") {
            let name = argument.strip_prefix('=').unwrap_or(argument);
            if !binaries.iter().any(|b| b.split_once("::").is_some_and(|(_, b)| b == name)) {
                problems.push(format!("binary({argument}): no test binary has this name"));
            }
        }
        for argument in arguments(filter, "binary_id") {
            if !binaries.contains(argument.strip_prefix('=').unwrap_or(argument)) {
                problems.push(format!("binary_id({argument}): no test binary has this name"));
            }
        }
        for module in arguments(filter, "test").into_iter().flat_map(modules) {
            if !files.contains(module) {
                problems.push(format!("test(/^{module}::/): no module has this name"));
            }
        }
    }
    problems
}

#[test]
fn the_filters_name_binaries_and_modules_that_exist() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (mut names, mut sources) = (BTreeSet::new(), BTreeSet::new());
    for entry in std::fs::read_dir(root.join("crates")).unwrap() {
        let dir = entry.unwrap().path();
        let package = dir.file_name().unwrap().to_string_lossy();
        names.extend(binaries(&dir.join("tests")).into_iter().map(|b| format!("{package}::{b}")));
        files(&dir.join("src"), &mut sources);
        files(&dir.join("tests"), &mut sources);
    }
    let mut problems = Vec::new();
    for settings in SETTINGS {
        let text = std::fs::read_to_string(root.join(settings)).unwrap();
        assert!(text.contains("\nfilter = "), "{settings} has no filter this test can read");
        problems.extend(check(&text, &names, &sources).into_iter().map(|p| format!("{settings}: {p}")));
    }
    assert!(problems.is_empty(), "{} problems:\n{}", problems.len(), problems.join("\n"));
}

#[test]
fn a_name_that_is_gone_is_found() {
    let set = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<BTreeSet<_>>();
    let text = r#"
filter = "test(/^(kept|moved|rust_[a-z]+)::/) | binary(=sql) | binary(old)"
filter = 'package(=a) & test(/^gone::tests::/) | binary_id(a::sql) | binary_id(b::sql) | binary(/^sql/)'
"#;
    let problems = check(text, &set(&["a::sql"]), &set(&["kept", "sql"]));
    let of = |p: &String| p.split_once(": ").unwrap().0.to_owned();
    assert_eq!(
        problems.iter().map(of).collect::<Vec<_>>(),
        ["binary(old)", "test(/^moved::/)", "binary(/^sql/)", "binary_id(b::sql)", "test(/^gone::/)"]
    );
}
