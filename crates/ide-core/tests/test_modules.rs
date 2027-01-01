//! Every Rust file in a `tests/` folder is compiled into some test binary. One that no `mod` names is skipped by the
//! compiler without a word, and its tests with it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Folders of `tests/` whose files are data for the tests, Rust files among them.
const DATA: [&str; 3] = ["fixtures", "data", "testdata"];

fn rust_files(dir: &Path, into: &mut BTreeSet<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if !DATA.iter().any(|d| path.ends_with(d)) {
                rust_files(&path, into);
            }
        } else if path.extension().is_some_and(|e| e == "rs") {
            into.insert(path);
        }
    }
}

/// Whether the condition of a `#[cfg(..)]` holds on one of the systems the tests run on.
fn possible(condition: &str) -> bool {
    ["linux", "macos", "windows"].iter().any(|os| holds(condition, os))
}

/// What it does not know, such as a feature, does not hold.
fn holds(condition: &str, os: &str) -> bool {
    let condition = condition.trim();
    let inside = |name: &str| {
        let list = condition.strip_prefix(name)?.trim_start().strip_prefix('(')?.strip_suffix(')')?;
        let (mut parts, mut depth, mut start) = (Vec::new(), 0, 0);
        for (at, c) in list.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                ',' if depth == 0 => {
                    parts.push(&list[start..at]);
                    start = at + 1;
                }
                _ => {}
            }
        }
        parts.push(&list[start..]);
        Some(parts.into_iter().filter(|p| !p.trim().is_empty()).collect::<Vec<_>>())
    };
    if let Some(parts) = inside("any") {
        return parts.iter().any(|p| holds(p, os));
    }
    if let Some(parts) = inside("all") {
        return parts.iter().all(|p| holds(p, os));
    }
    if let Some(parts) = inside("not") {
        return parts.iter().all(|p| !holds(p, os));
    }
    match condition {
        "test" => true,
        "unix" => os != "windows",
        "windows" => os == "windows",
        _ => condition.replace(' ', "") == format!("target_os=\"{os}\""),
    }
}

/// The modules a source file declares in files of their own: the name, its `#[path]`, and its `#[cfg]`.
fn modules(source: &str) -> Vec<(String, Option<String>, Option<String>)> {
    let (mut found, mut path, mut cfg) = (Vec::new(), None, None);
    for line in source.lines().map(str::trim) {
        if let Some(value) = line.strip_prefix("#[path = \"").and_then(|l| l.strip_suffix("\"]")) {
            path = Some(value.to_owned());
        } else if let Some(value) = line.strip_prefix("#[cfg(").and_then(|l| l.strip_suffix(")]")) {
            cfg = Some(value.to_owned());
        } else if !line.starts_with("#[") && !line.starts_with("//") {
            let declared = line.strip_prefix("pub ").unwrap_or(line).strip_prefix("mod ");
            if let Some(name) = declared.and_then(|d| d.strip_suffix(';')) {
                found.push((name.to_owned(), path.take(), cfg.take()));
            }
            (path, cfg) = (None, None);
        }
    }
    found
}

/// Adds `file` and the files of its modules. `root`: whether its modules are next to it, as those of `main.rs`.
fn follow(file: &Path, root: bool, reached: &mut BTreeSet<PathBuf>, problems: &mut Vec<String>) {
    if !reached.insert(file.to_owned()) {
        return;
    }
    let folder = file.parent().unwrap();
    let source = std::fs::read_to_string(file).unwrap();
    let whole = source.lines().filter_map(|l| l.strip_prefix("#![cfg(")?.strip_suffix(")]"));
    problems.extend(whole.filter(|c| !possible(c)).map(|c| format!("{}: #![cfg({c})] holds nowhere", file.display())));
    for (name, path, cfg) in modules(&source) {
        let below = if root { folder.to_owned() } else { folder.join(file.file_stem().unwrap()) };
        let places = match path {
            Some(path) => vec![folder.join(path)],
            None => vec![below.join(format!("{name}.rs")), below.join(&name).join("mod.rs")],
        };
        // None exists for a `mod` in a string, such as the source of a sample project.
        let Some(place) = places.into_iter().find(|p| p.is_file()) else { continue };
        let place = dunce::canonicalize(place).unwrap();
        if let Some(cfg) = cfg.filter(|c| !possible(c)) {
            problems.push(format!("{}: `mod {name};` is behind #[cfg({cfg})], which holds nowhere", file.display()));
        }
        let root = place.file_name().is_some_and(|f| f == "mod.rs");
        follow(&place, root, reached, problems);
    }
}

/// What is wrong in the `tests/` folder of a crate.
fn check(tests: &Path) -> Vec<String> {
    let (mut files, mut reached, mut problems) = (BTreeSet::new(), BTreeSet::new(), Vec::new());
    rust_files(tests, &mut files);
    for file in &files {
        let depth = file.strip_prefix(tests).unwrap().components().count();
        if depth == 1 || depth == 2 && file.ends_with("main.rs") {
            follow(file, true, &mut reached, &mut problems);
        }
    }
    for file in files.difference(&reached) {
        // A test may compile a file by itself, as a program.
        let quoted = format!("{}\"", file.file_name().unwrap().to_string_lossy());
        if reached.iter().any(|r| std::fs::read_to_string(r).unwrap().contains(&quoted)) {
            continue;
        }
        let (folder, name) = (file.parent().unwrap(), file.file_stem().unwrap().to_string_lossy());
        let main = folder.join("main.rs");
        problems.push(if main.is_file() {
            format!("{} is in no test binary: add `mod {name};` to {}", file.display(), main.display())
        } else {
            format!("{} is in no test binary: no `mod` names it", file.display())
        });
    }
    problems
}

#[test]
fn every_test_file_is_in_a_test_binary() {
    let crates = dunce::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("..")).unwrap();
    let mut problems = Vec::new();
    for entry in std::fs::read_dir(crates).unwrap() {
        problems.extend(check(&entry.unwrap().path().join("tests")));
    }
    problems.sort();
    assert!(problems.is_empty(), "{} problems:\n{}", problems.len(), problems.join("\n"));
}

#[test]
fn a_file_no_module_names_is_found() {
    let dir = tempfile::tempdir().unwrap();
    let tests = dunce::canonicalize(dir.path()).unwrap();
    let write = |name: &str, text: &str| {
        let file = tests.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    };
    write("alone.rs", "mod common;\nconst PROGRAM: &str = \"common/program.rs\";\n");
    write("common/program.rs", "");
    write("common/mod.rs", "pub mod deep;\n");
    write("common/deep.rs", "");
    write("fixtures/sample.rs", "");
    write("vcs/main.rs", "#[path = \"../common/mod.rs\"]\nmod common;\n\nmod git;\n#[cfg(unix)]\nmod svn;\n");
    write("vcs/git.rs", "#[path = \"git/helper.rs\"]\nmod helper;\n");
    write("vcs/git/helper.rs", "");
    write("vcs/svn.rs", "");
    assert_eq!(check(&tests), Vec::<String>::new());

    write("vcs/forgotten.rs", "");
    write("new/first.rs", "");
    write("vcs/never.rs", "");
    write("vcs/git.rs", "#![cfg(any())]\n#[path = \"git/helper.rs\"]\nmod helper;\n");
    write("vcs/main.rs", "mod git;\n#[cfg(unix)]\nmod svn;\n#[cfg(all(unix, windows))]\nmod never;\n");
    let problems = check(&tests).join("\n");
    assert!(problems.contains("add `mod forgotten;` to"), "{problems}");
    assert!(problems.contains("first.rs is in no test binary: no `mod` names it"), "{problems}");
    assert!(problems.contains("`mod never;` is behind #[cfg(all(unix, windows))]"), "{problems}");
    assert!(problems.contains("git.rs: #![cfg(any())] holds nowhere"), "{problems}");
    assert_eq!(problems.lines().count(), 4, "{problems}");
}

#[test]
fn conditions_hold_on_some_system_or_on_none() {
    for condition in ["unix", "windows", "not(unix)", "target_os = \"linux\"", "any(windows, target_os = \"macos\")"] {
        assert!(possible(condition), "{condition}");
    }
    for condition in ["any()", "all(unix, windows)", "not(any(unix, windows))", "feature = \"gone\""] {
        assert!(!possible(condition), "{condition}");
    }
}
