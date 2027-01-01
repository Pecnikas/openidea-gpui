use crate::cli::*;
use ide_core::CancellationToken;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn pid_alive(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

fn read_pid(path: &Path) -> Option<i32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn kill_pid(pid: i32) {
    unsafe {
        libc::kill(pid, libc::SIGKILL);
    }
}

/// A mutating `git commit` whose `pre-commit` hook never returns must stop, and the hook
/// (and a child it started) must not be left running. The wait is bounded so cargo cannot hang.
#[test]
fn a_hung_commit_is_stopped_and_does_not_leave_the_child_running() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    run(root, &["init", "-q", "-b", "main"], None).unwrap();
    std::fs::write(root.join("file"), "one\n").unwrap();
    run(root, &["add", "file"], None).unwrap();
    let identity = ["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false"];
    run(root, &[&identity[..], &["commit", "-qm", "initial"]].concat(), None).unwrap();
    std::fs::write(root.join("file"), "two\n").unwrap();
    run(root, &["add", "file"], None).unwrap();

    let hook_pid = root.join("hook.pid");
    let sleep_pid = root.join("sleep.pid");
    let hook = root.join(".git/hooks/pre-commit");
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\necho $$ > '{}'\nsleep 120 &\necho $! > '{}'\nwait\n",
            hook_pid.display(),
            sleep_pid.display()
        ),
    )
    .unwrap();
    ide_core::script::make_executable(&hook);

    let cancel = CancellationToken::new();
    let (tx, rx) = mpsc::channel();
    let commit_root = root.to_path_buf();
    let commit_cancel = cancel.clone();
    std::thread::spawn(move || {
        let _scope = crate::cli::execution::ExecutionScope::enter(true);
        let result = run_env_cancellable(
            &commit_root,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "hang",
            ],
            None,
            &[],
            &commit_cancel,
        );
        let _ = tx.send(result);
    });

    let started = Instant::now();
    while !hook_pid.exists() || !sleep_pid.exists() {
        assert!(started.elapsed() < Duration::from_secs(5), "the pre-commit hook never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    let hook = read_pid(&hook_pid).expect("hook pid");
    let sleeper = read_pid(&sleep_pid).expect("sleep pid");

    std::thread::sleep(Duration::from_secs(2));
    cancel.cancel();

    let outcome = rx.recv_timeout(Duration::from_secs(8));
    let elapsed = started.elapsed();
    if outcome.is_err() {
        kill_pid(hook);
        kill_pid(sleeper);
    }
    let result = outcome.unwrap_or_else(|_| panic!("hung commit still running after {elapsed:?}"));
    assert!(result.is_err(), "a hung commit must not succeed");
    assert!(elapsed < Duration::from_secs(8), "commit took {elapsed:?}");

    let gone_deadline = Instant::now() + Duration::from_secs(2);
    while (pid_alive(hook) || pid_alive(sleeper)) && Instant::now() < gone_deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!pid_alive(hook), "pre-commit hook {hook} still running");
    assert!(!pid_alive(sleeper), "hook child {sleeper} still running");
}
