//! Coverage of `swift test` on `fixtures/swiftpm-app` with the real toolchain; skipped without `swift`.

use ide_coverage::{CoveragePrepared, CoverageReportSpec, collect, prepare};
use ide_run::RunConfig;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find(tool: &str) -> Option<PathBuf> {
    ide_core::process::find_executable(tool, &ide_core::tool_path::search_path())
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name == ".build" || name == ".swiftpm" {
            continue;
        }
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &to.join(&name));
        } else {
            fs::copy(entry.path(), to.join(&name)).unwrap();
        }
    }
}

/// `llvm-cov`, which Xcode keeps off `PATH`.
fn find_llvm_cov() -> Option<PathBuf> {
    find("llvm-cov").or_else(|| {
        let out = Command::new("xcrun").args(["-f", "llvm-cov"]).output().ok().filter(|o| o.status.success())?;
        Some(PathBuf::from(String::from_utf8(out.stdout).ok()?.trim()))
    })
}

/// The test binary SwiftPM builds for the fixture: one per package, or one per test target since Swift 6.4.
fn test_binary(root: &Path) -> PathBuf {
    let out = Command::new("swift").args(["build", "--show-bin-path"]).current_dir(root).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let dir = root.join(text.lines().last().expect("a bin path").trim());
    let names = ["TallyTests", "TallyPackageTests"];
    let built = names.iter().map(|n| (n, dir.join(format!("{n}.xctest")))).find(|(_, bundle)| bundle.exists());
    let (name, bundle) = built.unwrap_or_else(|| panic!("no test bundle in {}", dir.display()));
    if bundle.is_dir() { bundle.join("Contents/MacOS").join(name) } else { bundle }
}

/// Says why the test skips itself, or fails it where tests must not pass without running.
fn skipped(reason: &str) {
    assert!(std::env::var_os("OPENIDEA_TEST_NO_SKIP").is_none(), "{reason}, and the test has to run here");
    // Past the test harness, which keeps what a passing test prints to itself.
    writeln!(std::io::stderr(), "SKIPPED: {reason}").ok();
}

fn llvm_cov(root: &Path, args: &[&str], profdata: &Path) -> String {
    let out = Command::new(find_llvm_cov().expect("llvm-cov next to swift"))
        .args(args)
        .arg("-instr-profile")
        .arg(profdata)
        .arg(test_binary(root))
        .current_dir(root)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// `llvm-cov report`'s line coverage percentage per file, relative to the package.
fn report_percentages(root: &Path, profdata: &Path) -> Vec<(String, f64)> {
    llvm_cov(root, &["report"], profdata)
        .lines()
        .filter_map(|l| {
            let cols: Vec<&str> = l.split_whitespace().collect();
            Some((cols.first()?.to_string(), cols.get(9)?.strip_suffix('%')?.parse().ok()?))
        })
        .collect()
}

/// `llvm-cov export -format=lcov`'s (0-based line, hits) of `file`.
fn lcov_lines(root: &Path, profdata: &Path, file: &Path) -> Vec<(u32, u32)> {
    let text = llvm_cov(root, &["export", "-format=lcov"], profdata);
    let start = format!("SF:{}", file.display());
    text.split("end_of_record")
        .find(|record| record.trim_start().starts_with(&start))
        .unwrap_or_else(|| panic!("{start} in {text}"))
        .lines()
        .filter_map(|l| {
            let (line, hits) = l.strip_prefix("DA:")?.split_once(',')?;
            Some((line.parse::<u32>().ok()? - 1, hits.parse().ok()?))
        })
        .collect()
}

#[test]
fn swift_test_coverage_matches_llvm_cov_report() {
    if find("swift").is_none() || find_llvm_cov().is_none() {
        return skipped("needs swift and llvm-cov");
    }
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap().join("tally");
    copy_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/swiftpm-app"), &root);
    let config = RunConfig {
        id: "swift:test".into(),
        name: "swift test".into(),
        kind: "swiftpm".into(),
        command: "swift".into(),
        args: vec!["test".into(), "--filter".into(), "TallyTests".into()],
        cwd: None,
        env: Default::default(),
        detected: true,
        is_test: true,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    let out = temp.path().join("out");
    fs::create_dir_all(&out).unwrap();
    let CoveragePrepared::Ready { launch, report, .. } = prepare(&root, &config, &out) else {
        panic!("not ready");
    };
    assert_eq!(launch.args, ["test", "--enable-code-coverage", "--filter", "TallyTests"]);
    let CoverageReportSpec::LlvmCov { path, exclude, .. } = &report else { panic!("{report:?}") };
    assert_eq!(exclude, &[ide_core::IpcPath::from(root.join("Tests/TallyTests"))]);
    let ran = Command::new(&launch.command).args(&launch.args).current_dir(&root).output().unwrap();
    assert!(path.exists(), "{}", String::from_utf8_lossy(&ran.stderr));

    let suite = collect(&report).unwrap();
    assert_eq!(suite.runner, "swift test");
    let files: Vec<PathBuf> = suite.files.iter().map(|f| f.path.to_path_buf()).collect();
    assert_eq!(files, [root.join("Sources/Tally/Receipt.swift"), root.join("Sources/Tally/Tally.swift")]);

    // `total`'s body is run by the tests.
    let tally = &suite.files[1];
    let text = fs::read_to_string(root.join("Sources/Tally/Tally.swift")).unwrap();
    let body = text.lines().position(|l| l.contains("prices.reduce(0, +)")).unwrap() as u32;
    assert!(tally.lines.iter().any(|l| l.line == body && l.hits > 0), "{:?}", tally.lines);

    let profdata = path.parent().unwrap().join("default.profdata");
    let reported = report_percentages(&root, &profdata);
    for file in &suite.files {
        let lines: Vec<(u32, u32)> = file.lines.iter().map(|l| (l.line, l.hits)).collect();
        assert_eq!(lines, lcov_lines(&root, &profdata, &file.path), "{}", file.path.display());
        let rel = file.path.strip_prefix(&root).unwrap().to_string_lossy().into_owned();
        let (_, percent) = reported.iter().find(|(f, _)| *f == rel).unwrap_or_else(|| panic!("{rel}: {reported:?}"));
        let ours = 100.0 * f64::from(file.lines_covered) / f64::from(file.lines_total);
        assert!((ours - percent).abs() < 0.01, "{rel}: {ours} vs {percent}");
    }
}
