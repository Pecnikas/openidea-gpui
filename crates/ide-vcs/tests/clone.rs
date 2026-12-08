//! `clone_with` against real temporary repositories and the Git executable. Its own test binary: the cancel test
//! sets `GIT_SSH_COMMAND` for the whole process.
use ide_core::CancellationToken;
use ide_vcs::{CloneOptions, clone_with};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

/// A bare repository with three commits on `main` and one more on `feature`.
fn upstream(dir: &Path) -> String {
    let work = dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    git(&work, &["init", "-q", "-b", "main"]);
    for i in 0..3 {
        std::fs::write(work.join("a.txt"), format!("{i}\n")).unwrap();
        git(&work, &["add", "."]);
        git(&work, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", &format!("c{i}")]);
    }
    git(&work, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(work.join("b.txt"), "feature\n").unwrap();
    git(&work, &["add", "."]);
    git(&work, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "feature"]);
    let bare = dir.join("up.git");
    git(dir, &["clone", "-q", "--bare", work.to_str().unwrap(), bare.to_str().unwrap()]);
    format!("file://{}", bare.display())
}

#[test]
fn clones_a_branch_shallow() {
    let tmp = tempfile::tempdir().unwrap();
    let url = upstream(tmp.path());
    let dest = tmp.path().join("nested/clone");
    let options = CloneOptions { depth: Some(1), branch: Some("feature".into()), recurse_submodules: true };
    clone_with(&url, &dest, &options, &CancellationToken::new(), &|_| {}).unwrap();
    assert_eq!(git(&dest, &["branch", "--show-current"]).trim(), "feature");
    assert_eq!(git(&dest, &["rev-list", "--count", "HEAD"]).trim(), "1");
    assert!(dest.join("b.txt").exists());
}

#[test]
fn a_failed_clone_keeps_a_folder_it_did_not_create() {
    let tmp = tempfile::tempdir().unwrap();
    let url = upstream(tmp.path());
    let options = CloneOptions { branch: Some("missing".into()), ..Default::default() };
    let dest = tmp.path().join("fresh");
    assert!(clone_with(&url, &dest, &options, &CancellationToken::new(), &|_| {}).is_err());
    assert!(!dest.exists(), "the folder of a failed clone is removed");
    let existing = tmp.path().join("existing");
    std::fs::create_dir(&existing).unwrap();
    assert!(clone_with(&url, &existing, &options, &CancellationToken::new(), &|_| {}).is_err());
    assert!(existing.is_dir(), "a folder that was there before stays");
}

#[test]
fn a_cancelled_clone_removes_its_partial_folder() {
    // The transport hangs after git has created the folder, the way a slow network does.
    unsafe { std::env::set_var("GIT_SSH_COMMAND", "sleep 30;:") };
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("partial");
    let cancel = CancellationToken::new();
    let watcher = {
        let (cancel, git_dir) = (cancel.clone(), dest.join(".git"));
        std::thread::spawn(move || {
            let start = Instant::now();
            while !git_dir.exists() && start.elapsed() < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(20));
            }
            let seen = git_dir.exists();
            cancel.cancel();
            seen
        })
    };
    let start = Instant::now();
    let result = clone_with("ssh://example.invalid/repo.git", &dest, &CloneOptions::default(), &cancel, &|_| {});
    assert!(watcher.join().unwrap(), "git created the folder before the cancel");
    assert_eq!(result.unwrap_err().kind, ide_core::error::ErrorKind::Cancelled);
    assert!(start.elapsed() < Duration::from_secs(20), "the cancel stopped git");
    assert!(!dest.exists(), "the partial folder is removed");
}
