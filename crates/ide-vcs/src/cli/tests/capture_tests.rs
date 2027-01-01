use crate::cli::capture::capture_command;
use ide_core::{CancellationToken, IdeError};
use std::process::Command;
use std::time::{Duration, Instant};

fn sh(script: &str) -> Command {
    let mut cmd = Command::new("sh");
    cmd.args(["-c", script]);
    cmd
}

#[test]
fn a_cancelled_capture_kills_a_long_running_child() {
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        trigger.cancel();
    });
    let start = Instant::now();
    let error = capture_command(sh("sleep 60"), None, &cancel, usize::MAX, "sh").err().unwrap();
    canceller.join().unwrap();
    assert_eq!(error.to_string(), IdeError::cancelled().to_string());
    assert!(start.elapsed() < Duration::from_secs(30));
}

#[test]
fn cancelling_before_the_start_spawns_nothing() {
    let cancel = CancellationToken::new();
    cancel.cancel();
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("ran");
    let mut cmd = sh(r#"touch "$1""#);
    cmd.arg("sh").arg(&marker);
    assert!(capture_command(cmd, None, &cancel, usize::MAX, "sh").is_err());
    assert!(!marker.exists());
}

#[test]
fn megabytes_on_both_streams_are_captured_whole() {
    // Both pipes fill at once: a wait that stopped draining one while blocked on the other,
    // or on the exit, would deadlock here.
    const SIZE: usize = 6_000_000;
    let script = format!("(yes e | head -c {SIZE} >&2) & yes o | head -c {SIZE}; wait; exit 3");
    let out = capture_command(sh(&script), None, &CancellationToken::new(), usize::MAX, "sh").unwrap();
    assert_eq!((out.stdout.len(), out.stderr.len()), (SIZE, SIZE));
    assert!(out.stdout.chunks(2).all(|c| c.starts_with(b"o")));
    assert!(out.stderr.chunks(2).all(|c| c.starts_with(b"e")));
    assert_eq!(out.code, Some(3));
}

#[test]
fn exit_status_and_both_streams_are_preserved() {
    let out =
        capture_command(sh("echo out; echo err >&2; exit 7"), None, &CancellationToken::new(), 1 << 20, "sh").unwrap();
    assert_eq!((out.stdout, out.stderr, out.code), (b"out\n".to_vec(), b"err\n".to_vec(), Some(7)));
}

#[test]
fn stdin_reaches_the_child() {
    let out = capture_command(sh("cat"), Some(b"piped"), &CancellationToken::new(), 1 << 20, "sh").unwrap();
    assert_eq!(out.stdout, b"piped");
}

#[test]
fn output_over_the_limit_stops_the_child() {
    let start = Instant::now();
    let error = capture_command(sh("yes"), None, &CancellationToken::new(), 1000, "sh").err().unwrap();
    assert!(error.to_string().contains("exceeds 1000 bytes"), "{error}");
    assert!(start.elapsed() < Duration::from_secs(30));
}

#[test]
fn a_child_that_closes_its_pipes_but_keeps_running_is_still_cancellable() {
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        trigger.cancel();
    });
    let start = Instant::now();
    let error = capture_command(sh("exec >&- 2>&-; sleep 60"), None, &cancel, usize::MAX, "sh").err().unwrap();
    canceller.join().unwrap();
    assert_eq!(error.to_string(), IdeError::cancelled().to_string());
    assert!(start.elapsed() < Duration::from_secs(30));
}
