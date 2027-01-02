//! The tools that list and read devices, and their line streams handed over in batches:
//! logcat is far too chatty for one message a line.

use ide_core::cli_process::{CarriageReturn, CliTool, Decoding, Poll, Stream, keep_stderr_line};
use ide_core::{CancellationToken, IdeResult};
use std::process::Command;
use std::time::{Duration, Instant};

pub(crate) const ADB: CliTool = CliTool::new("adb", Decoding::ToolOutput).with_args_in_log();
/// `xcrun simctl`, named in its own errors (macOS only).
pub(crate) const XCRUN: CliTool = CliTool::new("xcrun", Decoding::ToolOutput);

fn flush<T>(batch: &mut Vec<T>, on_batch: &mut dyn FnMut(Vec<T>)) {
    if !batch.is_empty() {
        on_batch(std::mem::take(batch));
    }
}

/// Runs `cmd`, parsing every stdout line with `parse` and handing the results to
/// `on_batch` — as soon as `max` are ready, or once the oldest waiting line is `idle`
/// old, so neither a quiet nor a steady stream holds lines back. Stderr is kept as a
/// tail for the error message. Returns whether the child exited successfully.
pub(crate) fn stream_batched<T>(
    tool: CliTool,
    cmd: Command,
    cancel: &CancellationToken,
    idle: Duration,
    max: usize,
    mut parse: impl FnMut(&str) -> Option<T>,
    on_batch: &mut dyn FnMut(Vec<T>),
) -> IdeResult<(bool, Vec<String>)> {
    let mut lines = tool.lines(cmd, cancel, CarriageReturn::Dropped)?;
    let mut stderr_tail: Vec<String> = Vec::new();
    let mut batch: Vec<T> = Vec::with_capacity(max);
    // When the first line of the waiting batch arrived.
    let mut since = Instant::now();
    loop {
        let wait = if batch.is_empty() { idle } else { idle.saturating_sub(since.elapsed()) };
        match lines.poll(cancel, wait)? {
            Poll::Line(Stream::Stdout, line) => {
                if let Some(item) = parse(&line) {
                    if batch.is_empty() {
                        since = Instant::now();
                    }
                    batch.push(item);
                    if batch.len() >= max || since.elapsed() >= idle {
                        flush(&mut batch, on_batch);
                    }
                }
            }
            Poll::Line(Stream::Stderr, line) => {
                if !line.trim().is_empty() {
                    keep_stderr_line(&mut stderr_tail, line);
                }
            }
            Poll::Closed => {}
            Poll::Timeout => flush(&mut batch, on_batch),
            Poll::Finished => break,
        }
    }
    flush(&mut batch, on_batch);
    Ok((lines.finish(cancel)?.success(), stderr_tail))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use ide_core::error::ErrorKind;
    use ide_core::process::process_alive;

    #[test]
    fn a_steady_stream_is_handed_over_while_it_runs() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "for i in $(seq 1 20); do echo $i; sleep 0.02; done"]);
        let mut sizes = Vec::new();
        let (ok, _) = stream_batched(
            ADB,
            cmd,
            &CancellationToken::new(),
            Duration::from_millis(60),
            300,
            |line| Some(line.to_owned()),
            &mut |batch| sizes.push(batch.len()),
        )
        .unwrap();
        assert!(ok);
        assert_eq!(sizes.iter().sum::<usize>(), 20);
        assert!(sizes.len() >= 3, "lines arriving every 20 ms waited for the end: {sizes:?}");
    }

    const LONG: Duration = Duration::from_secs(30);

    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        cmd
    }

    /// A script that records its pid in `name`'s file, then runs `rest`.
    fn recording_pid(name: &str, rest: &str) -> (Command, std::path::PathBuf) {
        let file = std::env::temp_dir().join(format!("openidea-process-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        (sh(&format!("echo $$ > '{0}.tmp' && mv '{0}.tmp' '{0}'; {rest}", file.display())), file)
    }

    fn recorded_pid(file: &std::path::Path) -> u32 {
        let pid = std::fs::read_to_string(file).unwrap().trim().parse().unwrap();
        let _ = std::fs::remove_file(file);
        pid
    }

    fn assert_gone(pid: u32) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while process_alive(pid) {
            assert!(Instant::now() < deadline, "process {pid} survived");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Runs `script` batched by `max` lines (a long `idle`, so only `max` and the end flush),
    /// parsing stdout lines unless they are `skip`.
    fn batches(script: &str, max: usize) -> (bool, Vec<Vec<String>>, Vec<String>) {
        let mut batches = Vec::new();
        let (ok, tail) = stream_batched(
            ADB,
            sh(script),
            &CancellationToken::new(),
            LONG,
            max,
            |line| (line != "skip").then(|| line.to_owned()),
            &mut |batch| batches.push(batch),
        )
        .unwrap();
        (ok, batches, tail)
    }

    #[test]
    fn a_batch_is_handed_over_as_soon_as_max_lines_are_ready() {
        let (ok, batches, _) = batches("printf '1\\n2\\n3\\n4\\n5\\n'", 2);
        assert!(ok);
        assert_eq!(batches, [vec!["1", "2"], vec!["3", "4"], vec!["5"]]);
    }

    #[test]
    fn lines_the_parser_rejects_are_dropped() {
        let (_, batches, _) = batches("printf '1\\nskip\\n2\\n'", 10);
        assert_eq!(batches, [vec!["1", "2"]]);
    }

    #[test]
    fn carriage_returns_are_dropped_not_split_on_and_line_ends_are_trimmed() {
        let (_, batches, _) = batches("printf 'a\\r\\nb\\rc  \\n\\n\\nd'", 10);
        assert_eq!(batches, [vec!["a", "bc", "d"]]);
    }

    #[test]
    fn a_stream_replaces_invalid_utf8() {
        let (_, batches, _) = batches("printf 'a\\377b\\n'", 10);
        assert_eq!(batches, [vec!["a\u{FFFD}b"]]);
    }

    #[test]
    fn a_stream_reports_the_exit_status() {
        assert!(batches("exit 0", 10).0);
        assert!(!batches("exit 2", 10).0);
    }

    #[test]
    fn stderr_is_not_parsed_and_its_last_twenty_non_blank_lines_are_kept() {
        let (_, batches, tail) =
            batches("echo '   ' >&2; i=1; while [ $i -le 25 ]; do echo e$i >&2; i=$((i+1)); done; echo out", 10);
        assert_eq!(batches, [vec!["out"]]);
        let expected: Vec<String> = (6..=25).map(|i| format!("e{i}")).collect();
        assert_eq!(tail, expected);
    }

    #[test]
    fn a_stream_cancelled_before_it_starts_does_not_spawn() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = stream_batched(
            ADB,
            Command::new("/nonexistent/openidea-adb"),
            &cancel,
            LONG,
            10,
            |line| Some(line.to_owned()),
            &mut |_| {},
        )
        .err()
        .unwrap();
        assert_eq!(err.kind, ErrorKind::Cancelled);
        assert_eq!(err.message, "cancelled");
    }

    #[test]
    fn a_stream_cancelled_while_running_fails_and_the_child_is_killed() {
        let (cmd, file) = recording_pid("adb-stream-cancel", "echo started; exec sleep 30");
        let cancel = CancellationToken::new();
        let err = stream_batched(ADB, cmd, &cancel, LONG, 1, |line| Some(line.to_owned()), &mut |_| cancel.cancel())
            .err()
            .unwrap();
        assert_eq!(err.kind, ErrorKind::Cancelled);
        assert_eq!(err.message, "cancelled");
        assert_gone(recorded_pid(&file));
    }

    #[test]
    fn a_missing_program_cannot_be_streamed() {
        let err = stream_batched(
            ADB,
            Command::new("/nonexistent/openidea-adb"),
            &CancellationToken::new(),
            LONG,
            10,
            |line| Some(line.to_owned()),
            &mut |_| {},
        )
        .err()
        .unwrap();
        assert_eq!(err.kind, ErrorKind::Unavailable);
        assert_eq!(err.message, "could not run adb: No such file or directory (os error 2)");
    }
}
