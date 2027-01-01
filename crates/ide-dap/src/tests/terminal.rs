#[cfg(unix)]
use super::Harness;
use super::{Script, config, harness};
use ide_core::IdeEvent;
use ide_core::event::DebugEvent;
#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
#[tokio::test]
async fn run_in_terminal_spawns_debuggee() {
    let h = harness(Script {
        run_in_terminal: Some(vec!["sh".into(), "-c".into(), "echo from-debuggee".into()]),
        ..Script::default()
    });
    h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Output { category, output } if category == "stdout" && output.contains("from-debuggee")))
        .await;
    let response =
        h.log.lock().iter().find(|m| m["type"] == "response" && m["command"] == "runInTerminal").cloned().unwrap();
    assert_eq!(response["success"], true);
    assert!(response["body"]["processId"].as_u64().unwrap() > 0);
}

#[cfg(unix)]
fn exits(h: &Harness) -> Vec<(i32, Option<i32>)> {
    h.events
        .lock()
        .iter()
        .filter_map(|e| match e {
            IdeEvent::Debug { event: DebugEvent::Exited { code, signal }, .. } => Some((*code, *signal)),
            _ => None,
        })
        .collect()
}

/// java-analyzer runs the JVM through `runInTerminal` and sends only `terminated` when it ends:
/// the console reports the program's real exit code, as the Run console does (#11802).
#[cfg(unix)]
#[tokio::test]
async fn run_in_terminal_program_exit_is_reported_without_exited_event() {
    let h = harness(Script {
        run_in_terminal: Some(vec!["sh".into(), "-c".into(), "exit 3".into()]),
        end_after_launch: Some((Duration::from_millis(300), None)),
        ..Script::default()
    });
    h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Terminated)).await;
    assert_eq!(exits(&h), [(3, None)]);
}

/// Stop: java-analyzer's `terminate` ends the JVM with exit code 0 and the adapter sends
/// `terminated`, possibly before the program has been reaped.
#[cfg(unix)]
#[tokio::test]
async fn stop_reports_run_in_terminal_program_exit() {
    let h = harness(Script {
        run_in_terminal: Some(vec!["sh".into(), "-c".into(), "sleep 0.5; exit 0".into()]),
        ..Script::default()
    });
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::ProgramInput)).await;
    h.manager.stop(id).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Terminated)).await;
    assert_eq!(exits(&h), [(0, None)]);
}

/// An adapter that reports the exit itself (CodeLLDB) gets no second exit line.
#[cfg(unix)]
#[tokio::test]
async fn run_in_terminal_program_exit_is_not_reported_twice() {
    let h = harness(Script {
        run_in_terminal: Some(vec!["sh".into(), "-c".into(), "exit 0".into()]),
        end_after_launch: Some((Duration::from_millis(300), Some(3))),
        ..Script::default()
    });
    h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Terminated)).await;
    assert_eq!(exits(&h), [(3, None)]);
}

/// The debug console answers a terminal's cursor position query: ConPTY asks one before it runs
/// the program at all (Windows debuggees never started), and programs that lay out a prompt ask too.
#[tokio::test]
async fn run_in_terminal_answers_cursor_position_queries() {
    #[cfg(unix)]
    let program = vec![
        "sh".into(),
        "-c".into(),
        r"stty -echo -icanon min 6; printf '\033[6n'; reply=$(dd bs=6 count=1 2>/dev/null); stty sane; case $reply in *'[1;1R') echo answered;; esac".into(),
    ];
    #[cfg(windows)]
    let program = vec!["cmd".into(), "/c".into(), "echo answered".into()];
    let h = harness(Script { run_in_terminal: Some(program), ..Script::default() });
    h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Output { output, .. } if output.contains("answered"))).await;
    let output: String = h
        .events
        .lock()
        .iter()
        .filter_map(|e| match e {
            IdeEvent::Debug { event: DebugEvent::Output { output, .. }, .. } => Some(output.clone()),
            _ => None,
        })
        .collect();
    assert!(!output.contains("\x1b[6n"), "{output:?}");
}

#[test]
fn cursor_position_queries_are_taken_out_of_the_output() {
    use crate::session::{partial_cursor_query, take_cursor_queries};
    assert_eq!(take_cursor_queries(b"a\x1b[6nb\x1b[6n"), (b"ab".to_vec(), 2));
    assert_eq!(take_cursor_queries(b"\x1b[0mtext"), (b"\x1b[0mtext".to_vec(), 0));
    assert_eq!(partial_cursor_query(b"text\x1b["), 2);
    assert_eq!(partial_cursor_query(b"text\x1b[6"), 3);
    assert_eq!(partial_cursor_query(b"text\x1b[0m"), 0);
    assert_eq!(partial_cursor_query(b"text"), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn run_in_terminal_program_reads_typed_input() {
    let h = harness(Script {
        // CodeLLDB's launcher asks to clear the terminal; the console keeps its output.
        run_in_terminal: Some(vec![
            "sh".into(),
            "-c".into(),
            "[ -t 0 ] && echo 'name?' && read name && echo \"hello $name\"".into(),
            "--clear-screen".into(),
        ]),
        ..Script::default()
    });
    let session = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::ProgramInput)).await;
    h.wait_event(|e| matches!(e, DebugEvent::Output { output, .. } if output.contains("name?"))).await;
    h.manager.send_input(session, "Bob\n").unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Output { output, .. } if output.contains("hello Bob"))).await;
    let output: String = h
        .events
        .lock()
        .iter()
        .filter_map(|e| match e {
            IdeEvent::Debug { event: DebugEvent::Output { category, output }, .. } if category == "stdout" => {
                Some(output.clone())
            }
            _ => None,
        })
        .collect();
    assert!(!output.contains('\r'), "{output:?}");
    h.manager.stop(session).await.unwrap();
    assert!(h.manager.send_input(session, "x\n").is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn blocked_program_input_does_not_hold_up_shutdown() {
    let h = harness(Script {
        run_in_terminal: Some(vec!["sh".into(), "-c".into(), "stty raw -echo; printf READY; exec sleep 60".into()]),
        ..Script::default()
    });
    let session = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Output { output, .. } if output.contains("READY"))).await;
    let started = std::time::Instant::now();
    h.manager.send_input(session, &"x".repeat(512 * 1024)).unwrap();
    assert!(started.elapsed() < std::time::Duration::from_millis(250));
    h.manager.stop(session).await.unwrap();
    assert!(h.manager.send_input(session, "later").is_err());
}
