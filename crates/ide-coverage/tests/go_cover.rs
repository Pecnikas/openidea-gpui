//! Run with Coverage of a Go test with the real `go` tool: the cover profile maps to the package's files,
//! line by line, and the package percentage matches what `go test -cover` prints. Without `go` on the
//! search path the tests return early.

use ide_coverage::{CoveragePrepared, CoverageReportSpec, collect, go_packages, prepare};
use ide_run::RunConfig;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

const CALC: &str = "package calc

func Add(a, b int) int {
	return a + b
}

func Sign(n int) int {
	if n < 0 {
		return -1
	}
	return 1
}

func Unused() int {
	x := 1
	x++
	return x
}
";

const TEST: &str = "package calc

import \"testing\"

func TestAdd(t *testing.T) {
	if Add(1, 2) != 3 {
		t.Fatal(\"add\")
	}
	if Sign(3) != 1 {
		t.Fatal(\"sign\")
	}
}
";

fn go() -> bool {
    Command::new("go").arg("version").output().is_ok_and(|o| o.status.success())
}

#[test]
fn a_go_test_run_with_coverage_marks_lines_and_reports_the_package_percentage() {
    if !go() {
        return eprintln!("skipped: no go");
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("go.mod"), "module example.com/m\n\ngo 1.21\n").unwrap();
    std::fs::create_dir(root.join("calc")).unwrap();
    std::fs::write(root.join("calc/calc.go"), CALC).unwrap();
    std::fs::write(root.join("calc/calc_test.go"), TEST).unwrap();
    let config = RunConfig {
        id: "t".into(),
        name: "TestAdd".into(),
        kind: "go".into(),
        command: "go".into(),
        args: vec!["test".into(), "-run".into(), "^TestAdd$".into()],
        cwd: Some(root.join("calc").into()),
        env: BTreeMap::new(),
        detected: true,
        is_test: true,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    let out = tempfile::tempdir().unwrap();
    let CoveragePrepared::Ready { launch, report, .. } = prepare(&root, &config, out.path()) else {
        panic!("not ready")
    };
    let run = Command::new(&launch.command).args(&launch.args).current_dir(root.join("calc")).output().unwrap();
    let printed = String::from_utf8_lossy(&run.stdout).into_owned();
    assert!(run.status.success(), "{printed}");

    let suite = collect(&report).unwrap();
    let calc = suite.files.iter().find(|f| f.path.as_ref() as &Path == root.join("calc/calc.go")).expect("calc.go");
    let hits = |n: u32| calc.lines.iter().find(|l| l.line == n).map(|l| l.hits);
    assert!(hits(3).is_some_and(|h| h > 0), "return a + b ran");
    assert_eq!(hits(8), Some(0), "return -1 did not run");
    assert_eq!(hits(14), Some(0), "x := 1 in Unused did not run");

    let CoverageReportSpec::GoProfile { path, module, module_dir } = &report else { panic!("{report:?}") };
    let packages = go_packages(&std::fs::read_to_string(path).unwrap(), module, module_dir);
    assert_eq!(packages.len(), 1);
    assert_eq!(
        (packages[0].package.as_str(), packages[0].dir.as_path()),
        ("example.com/m/calc", root.join("calc").as_path())
    );
    let expected = format!("coverage: {:.1}% of statements", packages[0].percent());
    assert!(printed.contains(&expected), "{expected} in:\n{printed}");

    // A second run writes a fresh profile: the report reads only that run's data.
    std::fs::write(root.join("calc/calc_test.go"), TEST.replace("Sign(3) != 1", "Sign(-3) != -1")).unwrap();
    let again = Command::new(&launch.command).args(&launch.args).current_dir(root.join("calc")).status().unwrap();
    assert!(again.success());
    let suite = collect(&report).unwrap();
    let calc = suite.files.iter().find(|f| f.path.as_ref() as &Path == root.join("calc/calc.go")).unwrap();
    assert!(calc.lines.iter().find(|l| l.line == 8).is_some_and(|l| l.hits > 0), "return -1 ran in the second run");
}
