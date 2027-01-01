use crate::cli::errors::failure;
use crate::cli::index_lock::{INDEX_WRITE_BLOCKED, retryable_index_conflict, run_raw_env_once};
use crate::cli::*;
use ide_core::CancellationToken;
use std::path::Path;
use std::time::{Duration, Instant};

fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    run(dir.path(), &["init", "-q", "-b", "main"], None).unwrap();
    std::fs::write(dir.path().join("file"), "main\n").unwrap();
    run(dir.path(), &["add", "file"], None).unwrap();
    // git started outside an execution scope is restricted and has no signing program, so the
    // user's `commit.gpgsign` must not reach this commit.
    let identity = ["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false"];
    run(dir.path(), &[&identity[..], &["commit", "-qm", "initial"]].concat(), None).unwrap();
    run(dir.path(), &["branch", "other"], None).unwrap();
    dir
}

#[test]
fn switch_retries_until_index_lock_is_released() {
    let dir = repo();
    let lock = dir.path().join(".git/index.lock");
    std::fs::write(&lock, "held").unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        std::fs::remove_file(lock).unwrap();
    });
    let start = Instant::now();
    let result = run(dir.path(), &["switch", "other"], None);
    release.join().unwrap();
    result.unwrap();
    assert!(start.elapsed() >= Duration::from_millis(300));
    assert_eq!(run(dir.path(), &["branch", "--show-current"], None).unwrap().stdout_str().trim(), "other");
}

#[test]
fn unstaging_retries_until_index_lock_is_released() {
    let dir = repo();
    std::fs::write(dir.path().join("new"), "new\n").unwrap();
    run(dir.path(), &["add", "new"], None).unwrap();
    let lock = dir.path().join(".git/index.lock");
    std::fs::write(&lock, "held").unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        std::fs::remove_file(lock).unwrap();
    });
    let result = run(dir.path(), &["--literal-pathspecs", "restore", "--staged", "--", "new"], None);
    release.join().unwrap();
    result.unwrap();
    let staged = run(dir.path(), &["diff", "--cached", "--name-only"], None).unwrap();
    assert_eq!(staged.stdout_str().trim(), "");
    // Restoring files may have changed some of them before it failed, so it is not repeated.
    let out = Output {
        stdout: Vec::new(),
        stderr: b"fatal: Unable to create '/repo/.git/index.lock': File exists.".to_vec(),
        code: Some(128),
    };
    for args in [
        &["restore", "--staged", "--worktree", "--", "a"][..],
        &["restore", "-W", "-S"],
        &["restore", "--", "--staged"],
    ] {
        assert!(!retryable_index_conflict(args, &out), "{args:?}");
    }
}

#[test]
fn staging_a_hunk_waits_until_index_lock_is_released() {
    let dir = repo();
    std::fs::write(dir.path().join("file"), "main\nmore\n").unwrap();
    let patch = "diff --git a/file b/file\n--- a/file\n+++ b/file\n@@ -1,0 +2 @@\n+more\n";
    let holder = hold_index_lock(dir.path(), Duration::from_millis(300), None);
    let result = trusted(dir.path()).stage_patch(patch, &|_| Ok(encoding_rs::UTF_8));
    holder.join().unwrap();
    result.unwrap();
    assert_eq!(run(dir.path(), &["show", ":file"], None).unwrap().stdout_str(), "main\nmore\n");
    // `git apply --cached` itself does not run again after a lock conflict: the patch has no context to
    // tell that the same change was staged meanwhile.
    let args = ["apply", "--cached", "--unidiff-zero", "--whitespace=nowarn", "--recount", "-"];
    let holder = hold_index_lock(dir.path(), Duration::from_millis(300), None);
    let result = run(dir.path(), &args, Some(patch.as_bytes()));
    holder.join().unwrap();
    assert!(result.is_err());
    let out = Output {
        stdout: Vec::new(),
        stderr: b"fatal: Unable to create '/repo/.git/index.lock': File exists.".to_vec(),
        code: Some(128),
    };
    // Applying to the worktree may have changed files before the index lock failed.
    for args in [&["apply", "--index", "-"][..], &["apply", "-"], &["apply", "--", "--cached"]] {
        assert!(!retryable_index_conflict(args, &out), "{args:?}");
    }
}

#[test]
fn persistent_index_lock_returns_original_error_without_removing_lock() {
    let dir = repo();
    let lock = dir.path().join(".git/index.lock");
    std::fs::write(&lock, "held by someone else").unwrap();
    let args = ["switch", "other"];
    let original = run_raw_env_once(dir.path(), &args, None, &[], &CancellationToken::new()).unwrap();
    let start = Instant::now();
    let error = run(dir.path(), &args, None).err().unwrap();
    assert!(start.elapsed() >= Duration::from_secs(2));
    assert!(start.elapsed() < Duration::from_secs(4));
    assert_eq!(error.to_string(), failure(&args, &original.stderr, &original.stdout, original.code).to_string());
    assert_eq!(std::fs::read_to_string(lock).unwrap(), "held by someone else");
    assert_eq!(run(dir.path(), &["branch", "--show-current"], None).unwrap().stdout_str().trim(), "main");
}

#[cfg(unix)]
#[test]
fn switch_does_not_repeat_a_failed_post_checkout_hook() {
    let dir = repo();
    let hook = dir.path().join(".git/hooks/post-checkout");
    std::fs::write(
            &hook,
            "#!/bin/sh\necho ran >> hook-runs\necho \"fatal: Unable to create '$PWD/.git/index.lock': File exists.\" >&2\nexit 128\n",
        )
        .unwrap();
    ide_core::script::make_executable(&hook);
    // Hooks run only in a trusted repository.
    let _scope = crate::cli::execution::ExecutionScope::enter(true);
    let out = run_raw(dir.path(), &["switch", "-q", "other"], None).unwrap();
    assert_eq!(out.code, Some(1), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(std::fs::read_to_string(dir.path().join("hook-runs")).unwrap(), "ran\n");
    assert_eq!(run(dir.path(), &["branch", "--show-current"], None).unwrap().stdout_str().trim(), "other");
}

#[test]
fn retry_requires_a_safe_command_and_the_exact_lock_failure() {
    let mut out = Output {
        stdout: Vec::new(),
        stderr: b"fatal: Unable to create '/repo/.git/index.lock': File exists.\n\nAnother git process".to_vec(),
        code: Some(128),
    };
    for args in [&["switch", "other"][..], &["--literal-pathspecs", "add", "-A", "--"], &["rm"], &["reset"]] {
        assert!(retryable_index_conflict(args, &out));
    }
    for sub in ["merge", "rebase", "stash", "commit", "update-index", "checkout", "restore", "pull", "status"] {
        assert!(!retryable_index_conflict(&[sub], &out));
    }
    assert!(!retryable_index_conflict(&["add", "--patch"], &out));
    assert!(!retryable_index_conflict(&["reset", "--soft"], &out));
    out.code = Some(1); // switch's post-checkout hook can fail after the switch succeeded.
    assert!(!retryable_index_conflict(&["switch"], &out));
    out.code = Some(128);
    for message in [
        "fatal: Unable to create '/repo/.git/HEAD.lock': File exists.",
        "fatal: Unable to create '/repo/.git/index.lock': Permission denied",
        "error: index.lock: File exists",
        "warning: partial work\nfatal: Unable to create '/repo/.git/index.lock': File exists.",
    ] {
        out.stderr = message.as_bytes().to_vec();
        assert!(!retryable_index_conflict(&["switch"], &out));
    }
}

#[test]
fn retries_an_index_the_worktree_scan_keeps_open_on_windows() {
    // Windows cannot rename over `.git/index` while the IDE's own status scan has it
    // open: git then reports a write failure instead of an index.lock conflict.
    let mut out = Output { stdout: Vec::new(), stderr: INDEX_WRITE_BLOCKED.as_bytes().to_vec(), code: Some(128) };
    for args in [
        &["--literal-pathspecs", "reset", "-q", "HEAD", "--", "a.md"][..],
        &["--literal-pathspecs", "add", "-A", "--"],
        &["--literal-pathspecs", "rm", "--cached", "-r", "-q", "--ignore-unmatch", "--"],
    ] {
        assert!(retryable_index_conflict(args, &out), "{args:?}");
    }
    // The worktree may already be updated by switch, and `rm` deletes its files before
    // it writes the index, so neither is repeated.
    out.code = Some(128);
    for args in [&["switch", "other"][..], &["rm"]] {
        assert!(!retryable_index_conflict(args, &out), "{args:?}");
    }
    for sub in ["commit", "merge", "rebase", "update-index", "restore"] {
        assert!(!retryable_index_conflict(&[sub], &out));
    }
    // The same failure with output on stdout is not this message alone; and a
    // different exit code is not git's fatal.
    out.stdout = b"partial".to_vec();
    assert!(!retryable_index_conflict(&["reset"], &out));
    out.stdout.clear();
    out.code = Some(1);
    assert!(!retryable_index_conflict(&["reset"], &out));
}

fn trusted(dir: &Path) -> crate::api::Repo {
    let repo = crate::api::Repo::discover(dir).unwrap().unwrap();
    repo.set_execution_allowed(true);
    repo
}

/// Holds `.git/index.lock` like a writer would, and after `after` releases it, having staged
/// `staged` as `file` meanwhile when given (a `git add` that ran while the IDE waited).
fn hold_index_lock(dir: &Path, after: Duration, staged: Option<&str>) -> std::thread::JoinHandle<()> {
    let git_dir = dir.join(".git");
    let next = git_dir.join("next-index");
    if let Some(staged) = staged {
        let blob = run(dir, &["hash-object", "-w", "--stdin"], Some(staged.as_bytes())).unwrap().stdout_str();
        std::fs::copy(git_dir.join("index"), &next).unwrap();
        let env = [("GIT_INDEX_FILE", next.as_os_str())];
        run_env(dir, &["update-index", "--cacheinfo", "100644", blob.trim(), "file"], None, &env).unwrap();
    }
    let lock = git_dir.join("index.lock");
    std::fs::write(&lock, "held").unwrap();
    std::thread::spawn(move || {
        std::thread::sleep(after);
        if next.exists() {
            std::fs::rename(&next, &lock).unwrap();
            std::fs::rename(&lock, git_dir.join("index")).unwrap();
        } else {
            std::fs::remove_file(lock).unwrap();
        }
    })
}

/// A `git` that takes `delay` seconds to start `apply`, as on a busy machine.
#[cfg(unix)]
fn slow_apply_git(dir: &Path, delay: &str) -> std::path::PathBuf {
    let git = dir.join("slow-git");
    std::fs::write(&git, format!("#!/bin/sh\ncase \" $* \" in *\" apply \"*) sleep {delay};; esac\nexec git \"$@\"\n"))
        .unwrap();
    ide_core::script::make_executable(&git);
    git
}

#[test]
fn a_patch_staged_meanwhile_by_the_lock_holder_is_not_applied_again() {
    let dir = repo();
    std::fs::write(dir.path().join("file"), "main\nmore\n").unwrap();
    let repo = trusted(dir.path());
    // A slow start of git leaves time to release the lock, with the same change staged, between a check of the
    // index and `git apply`.
    #[cfg(unix)]
    let bin = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    repo.set_git_executable(Some(&slow_apply_git(bin.path(), "0.15")));
    let holder = hold_index_lock(dir.path(), Duration::from_millis(300), Some("main\nmore\n"));
    let patch = "diff --git a/file b/file\n--- a/file\n+++ b/file\n@@ -1,0 +2 @@\n+more\n";
    let result = repo.stage_patch(patch, &|_| Ok(encoding_rs::UTF_8));
    holder.join().unwrap();
    assert_eq!(run(dir.path(), &["show", ":file"], None).unwrap().stdout_str(), "main\nmore\n");
    assert_eq!(result.unwrap_err().kind, ide_core::error::ErrorKind::OutOfSync);
}

#[test]
fn staging_hunks_and_staged_text_wait_for_the_index_lock() {
    let dir = repo();
    let path = dir.path().join("file");
    std::fs::write(&path, "main\nmore\n").unwrap();
    let repo = trusted(dir.path());
    let holder = hold_index_lock(dir.path(), Duration::from_millis(300), None);
    let start = Instant::now();
    let result = repo.stage_hunks(&path, "main\nmore\n", &[0], encoding_rs::UTF_8);
    holder.join().unwrap();
    result.unwrap();
    assert!(start.elapsed() >= Duration::from_millis(300));
    assert_eq!(run(dir.path(), &["show", ":file"], None).unwrap().stdout_str(), "main\nmore\n");

    let staged = repo.staged_text(&path, 1024, |_| encoding_rs::UTF_8.into()).unwrap().unwrap();
    let holder = hold_index_lock(dir.path(), Duration::from_millis(300), None);
    let result = repo.save_staged_text(&path, &staged.version, "main\n", |_| encoding_rs::UTF_8.into());
    holder.join().unwrap();
    result.unwrap();
    assert_eq!(run(dir.path(), &["show", ":file"], None).unwrap().stdout_str(), "main\n");
}

#[test]
fn staging_hunks_refuses_an_index_entry_changed_while_waiting_for_the_lock() {
    let dir = repo();
    let path = dir.path().join("file");
    std::fs::write(&path, "main\nmore\n").unwrap();
    let repo = trusted(dir.path());
    let holder = hold_index_lock(dir.path(), Duration::from_millis(300), Some("other\n"));
    let result = repo.stage_hunks(&path, "main\nmore\n", &[0], encoding_rs::UTF_8);
    holder.join().unwrap();
    assert_eq!(run(dir.path(), &["show", ":file"], None).unwrap().stdout_str(), "other\n");
    assert_eq!(result.unwrap_err().kind, ide_core::error::ErrorKind::OutOfSync);

    let staged = repo.staged_text(&path, 1024, |_| encoding_rs::UTF_8.into()).unwrap().unwrap();
    let holder = hold_index_lock(dir.path(), Duration::from_millis(300), Some("main\nmore\n"));
    let result = repo.save_staged_text(&path, &staged.version, "edited\n", |_| encoding_rs::UTF_8.into());
    holder.join().unwrap();
    assert_eq!(run(dir.path(), &["show", ":file"], None).unwrap().stdout_str(), "main\nmore\n");
    assert_eq!(result.unwrap_err().kind, ide_core::error::ErrorKind::OutOfSync);
}
