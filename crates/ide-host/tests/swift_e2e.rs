//! Swift Package Manager projects with the real toolchain (`swift` on `PATH`); skipped without it.

mod common;

use ide_build::compile::{BuildEvent, BuildKind, BuildSystem};
use ide_core::RequestId;
use ide_core::Severity;
use ide_host::{Host, ops};
use std::fs;
use std::path::{Path, PathBuf};

fn has_swift() -> bool {
    ide_core::process::find_executable("swift", &ide_core::tool_path::search_path()).is_some()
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

/// A copy of `fixtures/swiftpm-app` opened as the window `main`.
fn open_package(base: &Path) -> (Host, PathBuf) {
    let root = base.join("tally");
    copy_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/swiftpm-app"), &root);
    let host = Host::new(common::host_config(base));
    host.trust.decide(&root, true, false).unwrap();
    host.open_project("main", &root).unwrap();
    (host, root)
}

async fn build(host: &Host, kind: BuildKind) -> ide_build::compile::BuildResult {
    ops::build::build_run(
        host,
        "main",
        kind,
        None,
        None,
        RequestId::next(),
        Vec::new(),
        ops::Channel::new(|_: BuildEvent| {}),
    )
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn build_project_reports_swiftc_errors_at_their_line() {
    if !has_swift() {
        eprintln!("skipped: needs swift");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(temp.path()).unwrap();
    let (host, root) = open_package(&base);
    let receipt = root.join("Sources/Tally/Receipt.swift");
    let good = fs::read_to_string(&receipt).unwrap();
    let line = good.lines().position(|l| l.contains("public init()")).unwrap();
    let bad = good.replace("    public init() {}", "    public init() {}\n    var count: Int = \"two\"");
    fs::write(&receipt, &bad).unwrap();

    let built = build(&host, BuildKind::Build).await;
    assert_eq!(built.system, BuildSystem::SwiftPm);
    assert!(!built.success);
    let errors: Vec<_> = built.messages.iter().filter(|m| m.severity == Severity::Error).collect();
    assert_eq!(errors.len(), 1, "{:?}", built.messages);
    assert_eq!(errors[0].text, "cannot convert value of type 'String' to specified type 'Int'");
    assert_eq!(errors[0].path.as_deref(), Some(receipt.as_path()));
    let range = errors[0].range.unwrap();
    // 0-based line, UTF-16 column of the string literal.
    assert_eq!((range.start.line, range.start.col), (line as u32 + 1, 21));

    fs::write(&receipt, &good).unwrap();
    let built = build(&host, BuildKind::Rebuild).await;
    assert!(built.success, "{:?}", built.messages);
    assert!(built.messages.is_empty(), "{:?}", built.messages);
    assert!(root.join(".build/debug").exists());
    host.shutdown().await;
}
