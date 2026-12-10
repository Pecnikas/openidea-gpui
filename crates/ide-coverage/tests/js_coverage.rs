//! Run with Coverage of plain JavaScript with the real tools, on a copy of `fixtures/js-app`: a Node.js run through
//! c8, and a Jest test run (the gutter's `npx jest <file>` and the `npm run test` script) through Jest's own coverage.
//! Each prepared command runs and its lcov report is read back for the fixture's files. Needs npm and the npm
//! registry.

use ide_coverage::{CoveragePrepared, CoverageSuite, collect, prepare};
use ide_run::RunConfig;
use std::path::Path;
use std::process::Command;

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if matches!(entry.file_name().to_str(), Some("node_modules" | "package-lock.json")) {
            continue;
        }
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn run(command: &str, args: &[String], cwd: &Path) -> (bool, String) {
    let out = Command::new(command).args(args).current_dir(cwd).output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|a| a.to_string()).collect()
}

fn config(kind: &str, command: &str, args: &[&str], root: &Path) -> RunConfig {
    RunConfig {
        id: "c".into(),
        name: "coverage".into(),
        kind: kind.into(),
        command: command.into(),
        args: strings(args),
        cwd: Some(root.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: kind != "node" || command == "npx",
        debug_adapter: Some("js-debug".into()),
        allow_parallel: false,
        extras: Default::default(),
    }
}

/// Prepares `config` with coverage into `out`, runs the prepared command and reads its report: the command, its
/// arguments and the report.
fn covered(root: &Path, config: &RunConfig, out: &str) -> (String, Vec<String>, CoverageSuite) {
    let out = root.join(out);
    std::fs::create_dir_all(&out).unwrap();
    let prepared = prepare(root, config, &out);
    let CoveragePrepared::Ready { launch, report, .. } = prepared else { panic!("not ready: {prepared:?}") };
    let (ok, log) = run(&launch.command, &launch.args, root);
    assert!(ok, "{} {:?}: {log}", launch.command, launch.args);
    (launch.command.clone(), launch.args.clone(), collect(&report).unwrap())
}

/// The covered and total lines of `rel` in the report.
fn lines(suite: &CoverageSuite, root: &Path, rel: &str) -> (u32, u32) {
    let file = suite.files.iter().find(|f| f.path.to_path_buf() == root.join(rel));
    let file = file.unwrap_or_else(|| panic!("{rel} in {:?}", suite.files.iter().map(|f| &f.path).collect::<Vec<_>>()));
    (file.lines_covered, file.lines_total)
}

#[test]
#[ignore = "needs npm and the npm registry"]
fn c8_and_jest_report_the_coverage_of_the_plain_javascript_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    copy_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/js-app"), &root);
    let (installed, log) = run("npm", &strings(&["install", "--no-audit", "--no-fund"]), &root);
    assert!(installed, "{log}");
    let (added, log) = run("npm", &strings(&["install", "--no-save", "--no-audit", "--no-fund", "c8"]), &root);
    assert!(added, "{log}");

    // `node src/main.js` through the project's c8.
    let (command, args, suite) = covered(&root, &config("node", "node", &["src/main.js"], &root), "c8-out");
    assert_eq!(Path::new(&command), root.join("node_modules/.bin/c8"));
    assert_eq!(args[0], "--reporter=lcov");
    assert_eq!(args[3..], ["node", "src/main.js"]);
    let (covered_lines, total) = lines(&suite, &root, "src/main.js");
    assert!(covered_lines > 0 && covered_lines < total, "the unused helper is not covered: {covered_lines}/{total}");
    let (covered_lines, _) = lines(&suite, &root, "src/ledger.js");
    assert!(covered_lines > 0);

    // The gutter's Jest run of the test file.
    let gutter = config("node", "npx", &["jest", "test/ledger.test.js"], &root);
    let (command, args, suite) = covered(&root, &gutter, "jest-out");
    assert_eq!(command, "npx");
    let out = root.join("jest-out").to_string_lossy().into_owned();
    let expected = ["--coverage", "--coverageReporters=lcov", &format!("--coverageDirectory={out}")];
    assert_eq!(args, [&["jest", "test/ledger.test.js"][..], &expected[..]].concat());
    for rel in ["src/ledger.js", "src/money.js"] {
        let (covered_lines, total) = lines(&suite, &root, rel);
        assert!(covered_lines > 0 && covered_lines <= total, "{rel}: {covered_lines}/{total}");
    }
    assert!(!suite.files.iter().any(|f| f.path.to_path_buf() == root.join("src/main.js")), "Jest never loads main.js");

    // The `test` script (`jest`) runs the project's Jest binary with the coverage arguments.
    let (command, args, suite) = covered(&root, &config("npm", "npm", &["run", "test"], &root), "npm-out");
    assert_eq!(Path::new(&command), root.join("node_modules/.bin/jest"));
    assert_eq!(args[0], "--coverage");
    assert!(lines(&suite, &root, "src/ledger.js").0 > 0);
}
