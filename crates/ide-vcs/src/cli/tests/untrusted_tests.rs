use crate::cli::*;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    assert!(Command::new("git").current_dir(dir).args(args).status().unwrap().success(), "git {args:?}");
}

/// #8604: a repository Git doesn't trust made `git diff --cached` fail with the usage of
/// `git diff --no-index`; the error now carries Git's own explanation and fix.
#[test]
fn a_diff_in_an_untrusted_repository_reports_why() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    std::fs::write(root.join("f"), "a").unwrap();
    git(root, &["add", "f"]);
    git(root, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "i"]);
    let args = ["diff", "--cached", "--name-status", "-z", "HEAD", "--"];
    assert!(run_env(root, &args, None, &[]).is_ok());

    // A system or user `safe.directory = *`, as on GitHub's runners, would trust it anyway.
    let other_owner = [
        ("GIT_TEST_ASSUME_DIFFERENT_OWNER", std::ffi::OsStr::new("1")),
        ("GIT_CONFIG_NOSYSTEM", std::ffi::OsStr::new("1")),
        ("GIT_CONFIG_GLOBAL", std::ffi::OsStr::new("/dev/null")),
    ];
    let Err(error) = run_env(root, &args, None, &other_owner) else { panic!("the diff succeeded") };
    let message = error.message;
    assert!(message.contains("dubious ownership") && message.contains("safe.directory"), "{message}");
    assert!(!message.contains("--no-index"), "{message}");

    // Comparing two paths on purpose keeps its own result.
    std::fs::write(root.join("g"), "b").unwrap();
    let out = run_raw_env(root, &["diff", "--no-ext-diff", "--no-index", "--", "f", "g"], None, &other_owner).unwrap();
    assert_eq!(out.code, Some(1), "{}", String::from_utf8_lossy(&out.stderr));
}
