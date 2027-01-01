use crate::remote::clone::{CloneOptions, WslCloneTarget, clone_args, wsl_clone_target};
use std::path::Path;

fn options(depth: Option<u32>, branch: Option<&str>, recurse_submodules: bool) -> CloneOptions {
    CloneOptions { depth, branch: branch.map(str::to_owned), recurse_submodules }
}

#[test]
fn a_clone_into_a_wsl_share_runs_in_that_distro() {
    assert_eq!(
        wsl_clone_target(Path::new(r"\\wsl.localhost\Ubuntu-24.04\home\me\code\app")),
        Some(WslCloneTarget {
            distro: "Ubuntu-24.04".into(),
            cwd: "/home/me/code".into(),
            dest: "/home/me/code/app".into(),
        })
    );
    assert_eq!(
        wsl_clone_target(Path::new("//wsl$/Debian/app")),
        Some(WslCloneTarget { distro: "Debian".into(), cwd: "/".into(), dest: "/app".into() })
    );
    assert_eq!(wsl_clone_target(Path::new(r"C:\code\app")), None);
    assert_eq!(wsl_clone_target(Path::new(r"\\server\share\app")), None);
    assert_eq!(wsl_clone_target(Path::new(r"\\wsl.localhost\Ubuntu")), None);
    assert_eq!(wsl_clone_target(Path::new(r"\\wsl.localhost\-x\app")), None);
}

fn none() -> String {
    "core.hooksPath=/none".into()
}

#[test]
fn builds_full_and_shallow_clone_commands() {
    assert_eq!(
        clone_args(none(), "https://example.test/repo.git", "/tmp/repo", &options(None, Some(" "), false)).unwrap(),
        ["-c", "core.hooksPath=/none", "clone", "--progress", "--", "https://example.test/repo.git", "/tmp/repo"]
    );
    assert_eq!(
        clone_args(none(), "https://example.test/repo.git", "/tmp/repo", &options(Some(3), Some("dev"), true)).unwrap(),
        [
            "-c",
            "core.hooksPath=/none",
            "clone",
            "--progress",
            "--recurse-submodules",
            "--depth",
            "3",
            "--branch",
            "dev",
            "--",
            "https://example.test/repo.git",
            "/tmp/repo",
        ]
    );
    assert!(clone_args(none(), "https://example.test/repo.git", "/tmp/repo", &options(Some(0), None, true)).is_err());
    let injected = options(None, Some("--upload-pack=x"), false);
    assert!(clone_args(none(), "https://example.test/repo.git", "/tmp/repo", &injected).is_err());
}
