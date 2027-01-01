use super::write;
use crate::BuildModel;
#[cfg(unix)]
use crate::compile::BuildEvent;
use crate::compile::output::OutputMessages;
use crate::compile::plans::plan;
use crate::compile::runner::run;
use crate::compile::{BuildKind, BuildStep, BuildSystem};
#[cfg(unix)]
use crate::process;
#[cfg(unix)]
use crate::process::Stream;
use ide_core::{CancellationToken, Pos, Range, Severity};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::Mutex;
#[cfg(unix)]
use std::time::{Duration, Instant};

#[test]
fn xcodebuild_messages_once_per_build() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("Warn.swift");
    std::fs::write(&file, "func f() -> Int {\n    var count = 1\n    return count\n}\n").unwrap();
    let mut x = OutputMessages::xcodebuild(tmp.path(), tmp.path());
    let warning = format!("{}:2:9: warning: variable 'count' was never mutated", file.display());
    let mut out = Vec::new();
    // One copy per architecture, then the linker's per-architecture lists.
    for line in [
        warning.as_str(),
        "SwiftCompile normal arm64 Compiling\\ Warn.swift",
        warning.as_str(),
        "Undefined symbols for architecture x86_64:",
        "  \"_sym\", referenced from:",
        "ld: symbol(s) not found for architecture x86_64",
        "Undefined symbols for architecture arm64:",
        "  \"_sym\", referenced from:",
    ] {
        out.extend(x.feed(false, line));
    }
    out.extend(x.finish());
    assert_eq!(out.len(), 2, "{out:?}");
    assert_eq!(out[0].path.clone().map(PathBuf::from), Some(file));
    // `count`, 0-based, underlined.
    assert_eq!(out[0].range, Some(Range::new(Pos::new(1, 8), Pos::new(1, 13))));
    assert_eq!((out[1].path.is_none(), out[1].text.as_str()), (true, "Undefined symbols\n\"_sym\", referenced from:"));
}

#[test]
fn xcodebuild_messages_stop_at_the_build_result() {
    let tmp = tempfile::tempdir().unwrap();
    let mut x = OutputMessages::xcodebuild(tmp.path(), tmp.path());
    let mut out = Vec::new();
    // An Xcode run configuration's output: the build, then the app's own console.
    for line in [
        "/p/Demo/Demo.xcodeproj: Demo: ld: warning: Could not find or use auto-linked framework 'UIUtilities'",
        "** BUILD SUCCEEDED **",
        "error: request failed",
        "warning: low memory",
        "Demo/ContentView.swift:12: Fatal error: Unexpectedly found nil while unwrapping an Optional value",
    ] {
        out.extend(x.feed(false, line));
    }
    out.extend(x.finish());
    let texts: Vec<_> = out.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["Could not find or use auto-linked framework 'UIUtilities'"]);
}

#[cfg(unix)]
#[test]
fn xcodebuild_paths_through_a_symlink_map_to_the_project() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("Demo");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("A.swift"), "let x = y\n").unwrap();
    let link = tmp.path().join("link");
    std::os::unix::fs::symlink(&root, &link).unwrap();
    let mut x = OutputMessages::xcodebuild(&root, &root);
    x.feed(false, &format!("{}/A.swift:1:9: error: cannot find 'y' in scope", link.display()));
    let out = x.finish();
    assert_eq!(out[0].path.clone().map(PathBuf::from), Some(root.join("A.swift")));
}

#[test]
fn makefile_and_meson_projects_build_with_their_tools() {
    let tmp = tempfile::tempdir().unwrap();
    let plan_of = |root: &Path, kind| {
        plan(root, &BuildModel::default(), kind, None, None, None, &CancellationToken::new()).unwrap()
    };
    let make = tmp.path().join("make");
    write(&make, "Makefile", "all:\n");
    let built = plan_of(&make, BuildKind::Rebuild);
    assert_eq!(built.system, BuildSystem::Make);
    assert_eq!(built.steps.len(), 1);
    assert_eq!(built.steps[0].display().split(" -j").next(), Some("make -w -B"));

    let meson = tmp.path().join("meson");
    write(&meson, "meson.build", "project('a', 'c')\n");
    write(&meson, "Makefile", "all:\n");
    let built = plan_of(&meson, BuildKind::Build);
    assert_eq!(built.system, BuildSystem::Meson);
    let commands: Vec<String> = built.steps.iter().map(BuildStep::display).collect();
    assert_eq!(commands, ["meson setup build", "meson compile -C build"]);
    write(&meson, "build/meson-info/intro-targets.json", "[]");
    let commands: Vec<String> = plan_of(&meson, BuildKind::Rebuild).steps.iter().map(BuildStep::display).collect();
    assert_eq!(commands, ["meson compile -C build --clean", "meson compile -C build"]);
}

#[test]
fn errors_of_a_recursive_make_point_into_the_folder_it_entered() {
    let search = ide_core::tool_path::search_path();
    let found = |tool| ide_core::process::find_executable(tool, &search).is_some();
    if !found("make") || !found("cc") {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "Makefile", "all:\n\t$(MAKE) -C lib\n");
    write(root, "lib/Makefile", "util.o: util.c\n\t$(CC) -c util.c\n");
    write(root, "lib/util.c", "int twice(int x) { return 2 * x }\n");
    let built = plan(root, &BuildModel::default(), BuildKind::Build, None, None, None, &CancellationToken::new());
    let result = run(root, &built.unwrap(), &CancellationToken::new(), &|_| {}).unwrap();
    assert!(!result.success);
    let error = result.messages.iter().find(|m| m.severity == Severity::Error).expect("a compiler error");
    let path: PathBuf = error.path.clone().unwrap().into();
    assert_eq!(dunce::canonicalize(path).unwrap(), dunce::canonicalize(root.join("lib/util.c")).unwrap());
    assert_eq!(error.range.unwrap().start.line, 0);
}

/// Builds the Makefile project in `root`, with the output of `last` read only after all of the other
/// stream, and returns the files of its messages relative to `root`.
#[cfg(unix)]
fn made_files(root: &Path, last: Stream) -> Vec<(PathBuf, u32)> {
    let built = plan(root, &BuildModel::default(), BuildKind::Build, None, None, None, &CancellationToken::new());
    process::READ_LAST.set(Some(last));
    let printed = Mutex::new((String::new(), String::new()));
    let result = run(root, &built.unwrap(), &CancellationToken::new(), &|e| {
        if let BuildEvent::Output { text, stderr } = e {
            let mut printed = printed.lock().unwrap();
            if stderr { &mut printed.1 } else { &mut printed.0 }.push_str(&text);
        }
    });
    process::READ_LAST.set(None);
    let (stdout, stderr) = printed.into_inner().unwrap();
    assert!(stdout.contains("Entering directory") && !stdout.contains("error:"), "{stdout}");
    assert!(stderr.contains("error:") && !stderr.contains("Entering directory"), "{stderr}");
    let real = dunce::canonicalize(root).unwrap();
    let mut files: Vec<(PathBuf, u32)> = result
        .unwrap()
        .messages
        .iter()
        .filter_map(|m| {
            let path = dunce::canonicalize(m.path.as_ref()?).expect("the message names a file");
            Some((path.strip_prefix(&real).unwrap().to_path_buf(), m.range?.start.line))
        })
        .collect();
    files.sort();
    files
}

#[cfg(unix)]
fn has_make_and_cc() -> bool {
    let search = ide_core::tool_path::search_path();
    ["make", "cc"].iter().all(|tool| ide_core::process::find_executable(tool, &search).is_some())
}

#[cfg(unix)]
#[test]
fn a_make_error_points_into_its_folder_whichever_stream_is_read_first() {
    if !has_make_and_cc() {
        return;
    }
    for same_name in [false, true] {
        for last in [Stream::Stdout, Stream::Stderr] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            write(root, "Makefile", "all:\n\t$(MAKE) -C lib\n");
            write(root, "lib/Makefile", "util.o: util.c\n\t$(CC) -c util.c\n");
            write(root, "lib/util.c", "\nint twice(int x) { return 2 * x }\n");
            if same_name {
                write(root, "util.c", "\nint other(void);\n");
            }
            let files = made_files(root, last);
            assert_eq!(files, [("lib/util.c".into(), 1)], "{last:?} read last, same name: {same_name}");
        }
    }
}

/// A `main.c` in `a`, `b` and `c`, each with its error on a line of its own.
#[cfg(unix)]
fn write_files_of_the_same_name(root: &Path) {
    for (dir, line) in [("a", 1), ("b", 2), ("c", 3)] {
        let code = format!("{}\tint {dir} = 1 +;\n", "\n".repeat(line));
        write(root, &format!("{dir}/main.c"), &code);
    }
}

#[cfg(unix)]
#[test]
fn parallel_makes_with_files_of_the_same_name_keep_their_errors_apart() {
    if !has_make_and_cc() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "Makefile", "all: a b c\na b c:\n\t-$(MAKE) -C $@\n.PHONY: all a b c\n");
    write_files_of_the_same_name(root);
    // `cat` writes the message at once. clang does so in many small pieces, which the parallel jobs can mix within
    // a line until no message is left to read; whole lines that are mixed have a test of their own below.
    let compile = "main.o: main.c\n\t$(CC) -c main.c 2>printed || { cat printed >&2; false; }\n";
    for dir in ["a", "b", "c"] {
        write(root, &format!("{dir}/Makefile"), compile);
    }
    // One job at a time still prints all three with `-k`: the order of the folders does not matter.
    for last in [Stream::Stdout, Stream::Stderr] {
        let files = made_files(root, last);
        let expected = [("a/main.c".into(), 1), ("b/main.c".into(), 2), ("c/main.c".into(), 3)];
        assert_eq!(files, expected, "{last:?} read last");
    }
}

#[cfg(unix)]
#[test]
fn mixed_lines_of_parallel_makes_go_to_the_folder_that_has_the_source_line() {
    if !has_make_and_cc() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "Makefile", "all: a b c\n\t@cat printed >&2; false\na b c:\n\t@$(MAKE) -C $@\n.PHONY: all a b c\n");
    write_files_of_the_same_name(root);
    for dir in ["a", "b", "c"] {
        write(root, &format!("{dir}/Makefile"), "all:\n\techo built\n");
    }
    // `a` stands for the message of a/main.c, `A` for the source line below it, `?` for one mixed up with another.
    for order in ["abcABC", "abcCBA", "cabBCA", "baABcC", "cbaBAC", "b?acAC", "ba?Ac?"] {
        let line = |c: char| match c {
            'a'..='c' => format!("main.c:{}:13: error: expected expression\n", c as u32 - 'a' as u32 + 2),
            'A'..='C' => {
                let (dir, line) = (c.to_ascii_lowercase(), c as u32 - 'A' as u32 + 2);
                format!("    {line} |         int {dir} = 1 +;\n      |                    ^\n")
            }
            _ => "    3    2 |  | i        nint t\n".to_owned(),
        };
        write(root, "printed", &order.chars().map(line).collect::<String>());
        for last in [Stream::Stdout, Stream::Stderr] {
            let files = made_files(root, last);
            let expected = [("a/main.c".into(), 1), ("b/main.c".into(), 2), ("c/main.c".into(), 3)];
            assert_eq!(files, expected, "{order}, {last:?} read last");
        }
    }
}

#[cfg(unix)]
#[test]
fn stopping_make_keeps_the_error_that_still_waits_for_its_folder() {
    if !has_make_and_cc() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "Makefile", "all:\n\t@echo 'gone.c:1:1: error: lost' >&2; echo '    1 | gone' >&2; sleep 60\n");
    let built = plan(root, &BuildModel::default(), BuildKind::Build, None, None, None, &CancellationToken::new());
    let (cancel, messages) = (CancellationToken::new(), Mutex::new(Vec::new()));
    let started = Instant::now();
    let result = run(root, &built.unwrap(), &cancel, &|e| match e {
        BuildEvent::Output { text, stderr: true } if text.contains("1 | gone") => cancel.cancel(),
        BuildEvent::Message { message } => messages.lock().unwrap().push(message.text),
        _ => {}
    });
    assert_eq!(result.unwrap_err().kind, ide_core::error::ErrorKind::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(30), "took {:?}", started.elapsed());
    assert_eq!(*messages.lock().unwrap(), ["lost"]);
}
