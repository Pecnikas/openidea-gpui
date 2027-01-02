#[test]
fn typed_input_ends_lines_with_enter() {
    assert_eq!(crate::session::events::as_typed("42\n"), "42\r");
    assert_eq!(crate::session::events::as_typed("a\r\nb\n"), "a\rb\r");
    assert_eq!(crate::session::events::as_typed("no newline"), "no newline");
}

use crate::session::java_debuggee::{kotlin_jvm_args, parse_jdwp_port};
use crate::session::suspension::Suspension;

#[test]
fn a_resume_reply_clears_the_stop_it_was_sent_for() {
    let s = Suspension::default();
    assert!(!s.get());
    s.stopped(Some(1), true);
    let ticket = s.ticket();
    s.resumed(ticket, 1, true);
    assert!(!s.get());
}

#[test]
fn a_stop_after_the_resume_request_keeps_the_session_suspended() {
    let s = Suspension::default();
    s.stopped(Some(1), true);
    let ticket = s.ticket();
    // The next breakpoint's `stopped` event overtakes the reply to `continue`.
    s.continued(Some(1), true);
    s.stopped(Some(1), true);
    s.resumed(ticket, 1, true);
    assert!(s.get());
    // A reply for the new stop still clears it.
    s.resumed(s.ticket(), 1, true);
    assert!(!s.get());
}

#[test]
fn a_reply_after_a_continued_event_changes_nothing() {
    let s = Suspension::default();
    s.stopped(Some(1), true);
    let ticket = s.ticket();
    s.continued(Some(1), true);
    s.resumed(ticket, 1, true);
    assert!(!s.get());
    s.stopped(Some(1), true);
    assert!(s.get());
}

#[test]
fn concurrent_stops_are_never_lost() {
    let s = std::sync::Arc::new(Suspension::default());
    s.stopped(Some(1), true);
    let ticket = s.ticket();
    let stopping = {
        let s = s.clone();
        std::thread::spawn(move || (0..10_000).for_each(|_| s.stopped(Some(1), true)))
    };
    for _ in 0..10_000 {
        s.resumed(ticket, 1, true);
    }
    stopping.join().unwrap();
    // However they interleave, a resume for the old ticket never clears a later stop.
    assert!(s.get());
    assert_eq!(s.ticket(), ticket + 10_000);
}

/// fwcd and java-debug stop a breakpoint's thread alone (`SUSPEND_EVENT_THREAD`): 7, then 8.
fn two_threads_stopped() -> Suspension {
    let s = Suspension::default();
    s.stopped(Some(7), false);
    s.stopped(Some(8), false);
    s
}

#[test]
fn continuing_the_latest_stopped_thread_keeps_the_other_as_a_new_stop() {
    let s = two_threads_stopped();
    let ticket = s.ticket();
    s.continued(Some(8), false);
    assert!(s.get());
    // Objects read on thread 8's stop are stale.
    assert_eq!(s.ticket(), ticket + 1);
    s.continued(Some(7), false);
    assert!(!s.get());
}

#[test]
fn continuing_an_earlier_stopped_thread_keeps_the_latest_stop() {
    let s = two_threads_stopped();
    let ticket = s.ticket();
    s.continued(Some(7), false);
    assert!(s.get());
    assert_eq!(s.ticket(), ticket);
}

#[test]
fn continuing_all_threads_ends_every_stop() {
    let s = two_threads_stopped();
    s.continued(Some(7), true);
    assert!(!s.get());
    let s = two_threads_stopped();
    s.continued(None, false);
    assert!(!s.get());
}

#[test]
fn continuing_a_thread_that_did_not_stop_changes_nothing() {
    let s = two_threads_stopped();
    let ticket = s.ticket();
    s.continued(Some(5), false);
    assert!(s.get());
    assert_eq!(s.ticket(), ticket);
}

#[test]
fn a_step_reply_resumes_its_thread_alone() {
    let s = two_threads_stopped();
    let ticket = s.ticket();
    s.resumed(ticket, 8, false);
    assert!(s.get());
    assert_eq!(s.ticket(), ticket + 1);
    s.resumed(s.ticket(), 7, true);
    assert!(!s.get());
}

#[test]
fn a_thread_stopping_again_before_its_resume_reply_stays_stopped() {
    let s = two_threads_stopped();
    let ticket = s.ticket();
    // Thread 7's step ends, and its `stopped` event overtakes the reply to `next`.
    s.stopped(Some(7), false);
    s.resumed(ticket, 7, false);
    s.continued(Some(8), false);
    assert!(s.get());
}

#[test]
fn a_stop_of_every_thread_ends_with_any_resume() {
    let s = Suspension::default();
    s.stopped(Some(7), false);
    s.stopped(Some(8), true);
    s.continued(Some(8), false);
    assert!(!s.get());
    // A stop without a thread.
    s.stopped(None, false);
    s.resumed(s.ticket(), 5, false);
    assert!(!s.get());
}

#[test]
fn synthetic_continued_is_suppressed_when_a_newer_stop_or_continued_already_landed() {
    let emit_if_resumed = |s: &Suspension, ticket, thread, all| {
        let mut emitted = false;
        s.resumed_and_emit(ticket, thread, all, || emitted = true);
        emitted
    };

    // Normal step without an adapter `continued` event emits a synthetic one.
    let s = Suspension::default();
    s.stopped(Some(1), true);
    assert!(emit_if_resumed(&s, s.ticket(), 1, false));

    // Next `stopped` (all-threads or single-thread) overtakes the reply: no synthetic `continued`.
    for next_all in [true, false] {
        let s = Suspension::default();
        s.stopped(Some(1), true);
        let ticket = s.ticket();
        s.stopped(Some(1), next_all);
        assert!(!emit_if_resumed(&s, ticket, 1, false), "next_all={next_all}");
        assert!(s.get());
    }

    // Adapter's own `continued` event already ended the stop: no duplicate synthetic `continued`.
    let s = Suspension::default();
    s.stopped(Some(1), true);
    let ticket = s.ticket();
    s.continued(Some(1), true);
    assert!(!emit_if_resumed(&s, ticket, 1, true));

    // Multi-thread: thread 7 steps while thread 9 stops alone -> thread 7 still emits `continued(all=false)`.
    let s = two_threads_stopped();
    let ticket = s.ticket();
    s.stopped(Some(9), false);
    assert!(emit_if_resumed(&s, ticket, 7, false));
    assert!(s.get());

    // Multi-thread: `continue(all=true)` while thread 9 stops alone -> suppressed so thread 9 stays paused.
    let s = two_threads_stopped();
    let ticket = s.ticket();
    s.stopped(Some(9), false);
    assert!(!emit_if_resumed(&s, ticket, 7, true));
    assert!(s.get());
}

#[test]
fn concurrent_stop_and_resume_never_emit_continued_after_the_new_stop() {
    for _ in 0..200 {
        let s = std::sync::Arc::new(Suspension::default());
        let log = std::sync::Arc::new(parking_lot::Mutex::new(Vec::<&'static str>::new()));
        s.stopped(Some(1), true);
        let ticket = s.ticket();
        let s2 = s.clone();
        let log2 = log.clone();
        let stop = std::thread::spawn(move || {
            s2.stopped(Some(1), false);
            s2.emit_synced(|| log2.lock().push("stopped"));
        });
        s.resumed_and_emit(ticket, 1, false, || log.lock().push("continued"));
        stop.join().unwrap();
        let events = log.lock().clone();
        assert!(events == ["continued", "stopped"] || events == ["stopped"], "unexpected order: {events:?}");
    }
}

#[test]
fn kotlin_launch_starts_attach_listener_first() {
    assert_eq!(
        kotlin_jvm_args(vec!["-Xmx1g".into()], false),
        vec!["-XX:+StartAttachListener".to_string(), "-Xmx1g".into()]
    );
    assert_eq!(
        kotlin_jvm_args(vec!["-XX:+DisableAttachMechanism".into()], false),
        vec!["-XX:+DisableAttachMechanism".to_string()]
    );
}

#[test]
fn kotlin_launch_on_windows_gets_no_attach_listener() {
    assert_eq!(kotlin_jvm_args(vec!["-Xmx1g".into()], true), vec!["-Xmx1g".to_string()]);
}

#[test]
fn reads_the_port_the_jvm_chose() {
    assert_eq!(parse_jdwp_port("Listening for transport dt_socket at address: 51234"), Some(51234));
    assert_eq!(parse_jdwp_port("Listening for transport dt_socket at address: 127.0.0.1:51234"), Some(51234));
    assert_eq!(parse_jdwp_port("Listening for transport dt_socket at address: [::1]:51234"), Some(51234));
    assert_eq!(parse_jdwp_port("unrelated output"), None);
}

/// js-debug polls the `runInTerminal` pid with `kill(pid, 0)`; an unreaped zombie answers it as
/// a live process and keeps the session open after the program ends.
#[cfg(unix)]
#[test]
fn a_terminal_program_is_reaped_when_it_exits() {
    use ide_core::pty::native_pty_system;
    use portable_pty::{CommandBuilder, PtySize};
    let pair = native_pty_system().openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 }).unwrap();
    let mut cmd = CommandBuilder::new("/bin/sh");
    cmd.args(["-c", "exit 0"]);
    let child = pair.slave.spawn_command(cmd).unwrap();
    let pid = child.process_id().unwrap() as libc::pid_t;
    let exit = crate::session::terminal::ProgramExit::default();
    crate::session::terminal::reap_on_exit(child, exit.clone());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while exit.get().is_none() {
        assert!(std::time::Instant::now() < deadline, "program was not reaped");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // SAFETY: signal 0 only checks whether the process exists.
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
}

#[test]
fn java_analyzer_long_windows_classpath_is_shortened_to_pathing_jar() {
    let dir = tempfile::tempdir().unwrap();
    let short_cp = vec![r"C:\app\target\classes".to_owned()];
    let mut short_args = serde_json::json!({
        "javaExec": r"E:\software\Java\jdk1.8.0_431\bin\java.exe",
        "mainClass": "com.example.App",
        "classPaths": short_cp,
        "vmArgs": ["-Dspring.output.ansi.enabled=always"],
        "args": [],
    });
    assert!(
        crate::session::java_debuggee::shorten_java_analyzer_classpath_with(
            &mut short_args,
            dir.path(),
            true,
            dir.path()
        )
        .unwrap()
        .is_none()
    );
    assert_eq!(short_args["classPaths"].as_array().unwrap().len(), 1);

    let many: Vec<String> = (0..500)
        .map(|i| format!(r"C:\Users\dev\.m2\repository\org\springframework\boot\dep-{i:04}\dep-{i:04}.jar"))
        .collect();
    let mut long_args = serde_json::json!({
        "javaExec": r"E:\software\Java\jdk1.8.0_431\bin\java.exe",
        "mainClass": "com.example.App",
        "classPaths": many,
        "vmArgs": ["-Dspring.output.ansi.enabled=always"],
        "args": [],
    });
    let jar = crate::session::java_debuggee::shorten_java_analyzer_classpath_with(
        &mut long_args,
        dir.path(),
        true,
        dir.path(),
    )
    .unwrap()
    .expect("long Windows classpath must be shortened into a pathing jar");
    assert!(jar.is_file());
    let replaced = long_args["classPaths"].as_array().unwrap();
    assert_eq!(replaced.len(), 1);
    assert_eq!(replaced[0].as_str().unwrap(), jar.to_string_lossy());

    // The configuration's choice: None and @argfile leave the line to java-analyzer, a JAR
    // manifest is made even for a short classpath.
    for (choice, shortened) in [("none", false), ("argfile", false), ("jarmanifest", true)] {
        let classpath = if shortened { short_cp.clone() } else { many.clone() };
        let mut args = serde_json::json!({ "mainClass": "com.example.App", "classPaths": classpath, "shortenCommandLine": choice });
        let jar = crate::session::java_debuggee::shorten_java_analyzer_classpath_with(
            &mut args,
            dir.path(),
            true,
            dir.path(),
        )
        .unwrap();
        assert_eq!(jar.is_some(), shortened, "{choice}");
        assert_eq!(args["classPaths"].as_array().unwrap().len() == 1, shortened || classpath.len() == 1, "{choice}");
    }
}
