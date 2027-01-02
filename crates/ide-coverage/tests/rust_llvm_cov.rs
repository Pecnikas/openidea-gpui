//! Run with Coverage of Cargo configurations with the real cargo-llvm-cov: `cargo test`, `cargo nextest run` and
//! `cargo run` mark the lines of the crate's files as covered or not. Without cargo-llvm-cov the tests return early.

use ide_coverage::{CoveragePrepared, CoverageSuite, InstallCommand, collect, prepare};
use ide_run::RunConfig;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

const LIB: &str = "pub fn add(a: i32, b: i32) -> i32 {
    a + b
}

pub fn unused(a: i32) -> i32 {
    a * 2
}

#[cfg(test)]
mod tests {
    #[test]
    fn adds() {
        assert_eq!(super::add(1, 2), 3);
    }

    #[test]
    fn adds_again() {
        assert_eq!(super::add(2, 2), 4);
    }
}
";

const MAIN: &str = "fn main() {
    println!(\"{}\", calc::add(1, 2));
}
";

/// 0-based lines of `LIB`: the body of `add`, run by the tests and the binary, and the body of `unused`.
const ADD: u32 = 1;
const UNUSED: u32 = 5;

fn tool(args: &[&str]) -> bool {
    Command::new("cargo").args(args).output().is_ok_and(|o| o.status.success())
}

fn project() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")
        .unwrap();
    std::fs::create_dir(root.join("src")).unwrap();
    std::fs::write(root.join("src/lib.rs"), LIB).unwrap();
    std::fs::write(root.join("src/main.rs"), MAIN).unwrap();
    (dir, root)
}

fn config(root: &Path, args: &[&str]) -> RunConfig {
    RunConfig {
        id: "t".into(),
        name: args.join(" "),
        kind: "cargo".into(),
        command: "cargo".into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        cwd: Some(root.to_path_buf().into()),
        env: BTreeMap::new(),
        detected: true,
        is_test: args.contains(&"test"),
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

fn run(command: &str, args: &[String], cwd: &Path, env: &BTreeMap<String, String>) -> (bool, String) {
    // `cargo test` points `CARGO` at its own toolchain's cargo; cargo-llvm-cov would follow it past a `+toolchain`.
    let mut command = Command::new(command);
    // Nextest tells the nextest below it the profile of this run, which the project does not have.
    for (name, _) in std::env::vars_os().filter(|(name, _)| name.to_string_lossy().starts_with("NEXTEST")) {
        command.env_remove(name);
    }
    let out = command.args(args).current_dir(cwd).env_remove("CARGO").envs(env).output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

/// Runs what `prepare` planned for `config` and reads its report.
fn covered(root: &Path, config: &RunConfig) -> (Vec<String>, CoverageSuite) {
    let out = tempfile::tempdir().unwrap();
    let (launch, report) = match prepare(root, config, out.path()) {
        CoveragePrepared::Ready { launch, report, .. } => (launch, report),
        other => panic!("{}: {other:?}", config.name),
    };
    assert_eq!(launch.env.get("CARGO_LLVM_COV_SETUP").map(String::as_str), Some("no"));
    let (ok, text) = run(&launch.command, &launch.args, root, &launch.env);
    assert!(ok, "{} {:?}: {text}", launch.command, launch.args);
    (launch.args.clone(), collect(&report).unwrap())
}

fn hits(suite: &CoverageSuite, root: &Path, line: u32) -> Option<u32> {
    let lib = root.join("src/lib.rs");
    let file = suite.files.iter().find(|f| AsRef::<Path>::as_ref(&f.path) == lib).expect("src/lib.rs in the report");
    file.lines.iter().find(|l| l.line == line).map(|l| l.hits)
}

#[test]
fn cargo_test_nextest_and_run_with_coverage_mark_covered_and_uncovered_lines() {
    if !tool(&["llvm-cov", "--version"]) {
        return ide_core::needs::skipped("cargo-llvm-cov", "cargo-llvm-cov is not installed");
    }
    let (_dir, root) = project();
    let mut configs = vec![config(&root, &["test", "--lib"]), config(&root, &["run", "--bin", "calc"])];
    if tool(&["nextest", "--version"]) {
        configs.push(config(&root, &["nextest", "run", "--lib"]));
    } else {
        eprintln!("no cargo-nextest: its configuration is not run");
    }
    for config in &configs {
        let (args, suite) = covered(&root, config);
        println!("cargo {}: {args:?}", config.name);
        assert_eq!(suite.runner, "cargo-llvm-cov");
        let add = hits(&suite, &root, ADD).unwrap_or_default();
        assert!(add > 0, "{}: add() is run", config.name);
        assert_eq!(hits(&suite, &root, UNUSED), Some(0), "{}: unused() is not", config.name);
        if config.args[0] == "test" {
            assert_eq!(add, 2, "both tests call add()");
        }
        if config.args[0] == "nextest" {
            assert!(!args[3..].contains(&"run".to_owned()), "nextest's `run` is not a test filter: {args:?}");
        }
    }
}

/// A rustup toolchain on this machine without the llvm-tools-preview component, if any.
fn toolchain_without_llvm_tools() -> Option<String> {
    let list = Command::new("rustup").args(["toolchain", "list"]).output().ok()?;
    String::from_utf8_lossy(&list.stdout).lines().filter_map(|l| l.split_whitespace().next()).map(str::to_owned).find(
        |name| {
            let libdir = Command::new("rustc").arg(format!("+{name}")).args(["--print", "target-libdir"]).output();
            libdir.is_ok_and(|o| {
                let bin = Path::new(String::from_utf8_lossy(&o.stdout).trim()).parent().map(|d| d.join("bin"));
                o.status.success() && bin.is_some_and(|b| !b.join("llvm-cov").exists())
            })
        },
    )
}

/// Adds llvm-tools-preview to a toolchain that lacks it, and removes it again: run on purpose, with `--ignored`.
#[test]
#[ignore = "installs a rustup component into a toolchain without llvm-tools-preview (then removes it)"]
fn a_toolchain_without_llvm_tools_asks_for_the_component_and_runs_once_it_is_added() {
    if !tool(&["llvm-cov", "--version"]) {
        return ide_core::needs::skipped("cargo-llvm-cov", "cargo-llvm-cov is not installed");
    }
    let Some(name) = toolchain_without_llvm_tools() else {
        return ide_core::needs::skipped(
            "toolchain-without-llvm-tools",
            "every rustup toolchain has llvm-tools-preview",
        );
    };
    let (_dir, root) = project();
    let config = config(&root, &[&format!("+{name}"), "test", "--lib"]);
    let out = tempfile::tempdir().unwrap();
    let install = match prepare(&root, &config, out.path()) {
        CoveragePrepared::MissingTool { tool, message, install: Some(install) } => {
            println!("{tool}: {message} {} {:?}", install.command, install.args);
            assert_eq!(tool, "llvm-tools-preview");
            install
        }
        other => panic!("{other:?}"),
    };
    let InstallCommand { command, args, .. } = &install;
    assert_eq!(
        (command.as_str(), &args[..3]),
        ("rustup", &["component", "add", "llvm-tools-preview"].map(String::from)[..])
    );
    assert_eq!(&args[3..], ["--toolchain", name.as_str()]);
    let (ok, text) = run(command, args, &root, &BTreeMap::new());
    struct Remove(String);
    impl Drop for Remove {
        fn drop(&mut self) {
            let _ = Command::new("rustup")
                .args(["component", "remove", "llvm-tools-preview", "--toolchain", &self.0])
                .status();
        }
    }
    let _remove = Remove(name.clone());
    assert!(ok, "{text}");

    // The next run needs nothing more.
    let (_, suite) = covered(&root, &config);
    assert_eq!(hits(&suite, &root, ADD), Some(2));
    assert_eq!(hits(&suite, &root, UNUSED), Some(0));
}
