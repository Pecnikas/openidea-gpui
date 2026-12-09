//! Run with Coverage of a Vitest test of `fixtures/ts-app` with the real runner: the run the gutter starts
//! (`npx vitest run tests/cart.test.ts`) asks for the coverage provider, installs it with the suggested command, and
//! the lcov report maps to the TypeScript sources. Needs npm and the npm registry.

use ide_coverage::{CoveragePrepared, collect, prepare};
use ide_run::RunConfig;
use std::path::Path;
use std::process::Command;

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.file_name() == "node_modules" {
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

#[test]
#[ignore = "needs npm and the npm registry"]
fn a_vitest_test_of_the_ts_fixture_reports_the_coverage_of_its_ts_sources() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    copy_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ts-app"), &root);
    let s = |v: &[&str]| v.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    let (installed, log) = run("npm", &s(&["install", "--no-audit", "--no-fund"]), &root);
    assert!(installed, "{log}");
    let config = RunConfig {
        id: "gutter:tests/cart.test.ts:Cart".into(),
        name: "Test Cart".into(),
        kind: "node".into(),
        command: "npx".into(),
        args: s(&["vitest", "run", "tests/cart.test.ts"]),
        cwd: Some(root.clone().into()),
        env: Default::default(),
        detected: false,
        is_test: true,
        debug_adapter: Some("js-debug".into()),
        allow_parallel: false,
        extras: Default::default(),
    };
    let out = root.join(".coverage-out");
    let CoveragePrepared::MissingTool { tool, install: Some(install), .. } = prepare(&root, &config, &out) else {
        panic!("the provider is not installed yet")
    };
    assert_eq!(tool, "@vitest/coverage-v8");
    let cwd = install.cwd.as_ref().map_or(root.clone(), |c| c.to_path_buf());
    let (added, log) = run(&install.command, &install.args, &cwd);
    assert!(added, "{} {:?}: {log}", install.command, install.args);

    let CoveragePrepared::Ready { launch, report, .. } = prepare(&root, &config, &out) else { panic!("not ready") };
    let (passed, log) = run(&launch.command, &launch.args, &root);
    assert!(passed, "{log}");
    let suite = collect(&report).unwrap();
    let cart = suite.files.iter().find(|f| f.path.to_path_buf() == root.join("src/cart.ts")).expect("src/cart.ts");
    assert!(cart.lines_covered > 0 && cart.lines_covered <= cart.lines_total, "{cart:?}");
    assert!(suite.files.iter().all(|f| f.path.to_path_buf().extension().is_some_and(|e| e == "ts")), "{suite:?}");
}
