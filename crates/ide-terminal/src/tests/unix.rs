use super::*;
use crate::feed::{TerminalChannel, feed};
#[cfg(unix)]
use crate::kill::force_kill_group;
use crate::manager::{Sessions, TerminalManager};
use crate::output::{OUTPUT_HIGH_WATER, OutputState, spawn_pump};
use crate::scrollback;
#[cfg(unix)]
use crate::shell::{available_shells, login_shell};
use crate::shell::{default_shell_path, resolve_shell, shell_title, terminal_env, wsl_shell};
use ide_core::{IdeEvent, IdeResult, SharedSink, TerminalId};
use parking_lot::Mutex;
use std::collections::BTreeMap;
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

static KILL_TRACE: Mutex<Vec<(libc::pid_t, libc::c_int)>> = Mutex::new(Vec::new());
static KILL_TRACE_LOCK: Mutex<()> = Mutex::new(());

pub(crate) fn record_kill(pid: libc::pid_t, sig: libc::c_int) {
    KILL_TRACE.lock().push((pid, sig));
}

fn take_kill_trace() -> Vec<(libc::pid_t, libc::c_int)> {
    std::mem::take(&mut *KILL_TRACE.lock())
}

#[test]
fn output_past_the_byte_budget_blocks_the_producer_until_the_pump_drains() {
    let (feed, receiver) = feed();
    let chunk = vec![b'x'; 16 * 1024];
    let chunk_len = chunk.len();
    let accepted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = accepted.clone();
    let producer = std::thread::spawn(move || {
        // 64 MiB, four times the high-water mark. With no pump draining it, only the
        // budget's worth can be accepted; the producer then blocks.
        for _ in 0..4096 {
            if !feed.0.data(&chunk) {
                break;
            }
            count.fetch_add(chunk.len(), Ordering::Relaxed);
        }
    });
    // Poll instead of sleeping a fixed time: a loaded CI box may schedule the
    // producer late, but it must eventually fill the budget.
    let deadline = Instant::now() + Duration::from_secs(5);
    let pending = loop {
        let pending = receiver.budget.as_ref().unwrap().0.0.lock().pending;
        if pending >= OUTPUT_HIGH_WATER || Instant::now() >= deadline {
            break pending;
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    assert!(pending <= OUTPUT_HIGH_WATER + chunk_len, "{pending}");
    assert!(pending > OUTPUT_HIGH_WATER - chunk_len, "the producer should have filled the budget: {pending}");
    // Closing the feed releases the blocked producer.
    drop(receiver);
    producer.join().unwrap();
    assert!(accepted.load(Ordering::Relaxed) <= OUTPUT_HIGH_WATER + 2 * chunk_len);
}

#[test]
#[ignore = "measurement: the peak of buffered output bytes, issue #3936"]
fn output_backpressure_numbers() {
    let (feed, receiver) = feed();
    let chunk = vec![b'x'; 16 * 1024];
    let accepted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = accepted.clone();
    let producer = std::thread::spawn(move || {
        for _ in 0..4096 {
            if !feed.0.data(&chunk) {
                break;
            }
            count.fetch_add(chunk.len(), Ordering::Relaxed);
        }
    });
    // No pump (no consumer) for this window: measure how much a fast producer can
    // pile up before the budget stops it.
    std::thread::sleep(Duration::from_millis(300));
    let pending = receiver.budget.as_ref().unwrap().0.0.lock().pending;
    drop(receiver);
    producer.join().unwrap();
    println!(
        "peak pending {} bytes ({} MiB) of {} MiB produced",
        pending,
        pending / (1024 * 1024),
        accepted.load(Ordering::Relaxed) / (1024 * 1024)
    );
}

#[cfg(unix)]
#[test]
fn login_shell_reads_the_passwd_entry() {
    let shell = login_shell().expect("passwd entry");
    assert!(shell.starts_with('/'), "{shell}");
}

#[cfg(unix)]
#[test]
fn available_shells_start_with_the_default_and_are_distinct() {
    let shells = available_shells();
    assert_eq!(shells.first(), Some(&default_shell_path()));
    let unique: std::collections::HashSet<_> = shells.iter().collect();
    assert_eq!(unique.len(), shells.len());
}
use std::sync::mpsc::Receiver;

struct Harness {
    manager: TerminalManager,
    sink: SharedSink,
    events: Receiver<IdeEvent>,
}

fn channel_sink() -> (SharedSink, Receiver<IdeEvent>) {
    let (tx, events) = mpsc::channel();
    let tx = Mutex::new(tx);
    let sink: SharedSink = Arc::new(move |e: IdeEvent| {
        let _ = tx.lock().send(e);
    });
    (sink, events)
}

fn harness() -> Harness {
    let (sink, events) = channel_sink();
    Harness { manager: TerminalManager::new(), sink, events }
}

fn sh(script: &str) -> TerminalOptions {
    TerminalOptions {
        cwd: std::env::temp_dir().into(),
        shell: Some("/bin/sh".into()),
        args: vec!["-c".into(), script.into()],
        env: BTreeMap::new(),
        cols: 80,
        rows: 24,
        shell_integration: false,
    }
}

fn spawn_collect(h: &Harness, opts: TerminalOptions) -> (TerminalInfo, Receiver<String>) {
    let (tx, rx) = mpsc::channel();
    let info = h
        .manager
        .spawn(
            opts,
            "test".into(),
            h.sink.clone(),
            Box::new(move |s| {
                let _ = tx.send(s);
            }),
            None,
        )
        .expect("spawn");
    (info, rx)
}

fn wait_exit(h: &Harness, id: TerminalId) -> Option<i32> {
    loop {
        match h.events.recv_timeout(Duration::from_secs(10)).expect("exit event") {
            IdeEvent::TerminalExited { terminal, code } if terminal == id => return code,
            _ => {}
        }
    }
}

fn read_until(rx: &Receiver<String>, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut all = String::new();
    while !all.contains(needle) {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(s) => all.push_str(&s),
            Err(_) => panic!("timed out waiting for {needle:?}; got {all:?}"),
        }
    }
    all
}

#[test]
fn drain_deadline_finishes_the_pump_while_output_keeps_arriving() {
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;

    let id = TerminalId::next();
    let (events_tx, events_rx) = mpsc::channel();
    let sink: SharedSink = Arc::new(move |e: IdeEvent| {
        let _ = events_tx.send(e);
    });
    let output = Arc::new(Mutex::new(OutputState {
        scrollback: scrollback::Scrollback::new(String::new()),
        on_output: Box::new(|_| {}),
    }));
    let exited = Arc::new(AtomicBool::new(false));
    let sessions: Sessions = Arc::new(Mutex::new(HashMap::new()));
    let (feed, feed_receiver) = feed();
    spawn_pump(id, feed_receiver.into_parts(), output, exited, sessions, Arc::new(Mutex::new(sink)), None)
        .expect("pump");
    let flood = feed;
    std::thread::spawn(move || {
        flood.exited(Some(0));
        let chunk = vec![b'y'; 16 * 1024];
        // Saturate the feed before output stops fitting, like a noisy descendant.
        for _ in 0..4096 {
            flood.output(&chunk);
        }
        loop {
            flood.output(&chunk);
        }
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match events_rx.recv_timeout(left) {
            Ok(IdeEvent::TerminalExited { terminal, code }) if terminal == id => {
                assert_eq!(code, Some(0));
                assert!(Instant::now() < deadline, "TerminalExited took longer than 2s");
                return;
            }
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) => panic!("TerminalExited did not arrive within 2s"),
            Err(RecvTimeoutError::Disconnected) => panic!("event channel disconnected"),
        }
    }
}

#[cfg(unix)]
#[test]
fn descendant_output_after_exit_does_not_hold_terminal_open() {
    let h = harness();
    let (info, _output) = spawn_collect(&h, sh("(yes) & exit 0"));
    let deadline = Instant::now() + Duration::from_secs(2);
    let code = wait_exit_bounded(&h, info.id, deadline);
    assert_eq!(code, Some(0), "TerminalExited did not arrive within 2s");
    assert!(Instant::now() < deadline, "TerminalExited arrived only after the drain deadline window");
}

fn wait_exit_bounded(h: &Harness, id: TerminalId, deadline: Instant) -> Option<i32> {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        match h.events.recv_timeout(left.min(Duration::from_millis(50))) {
            Ok(IdeEvent::TerminalExited { terminal, code }) if terminal == id => return code,
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) if Instant::now() >= deadline => return None,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return None,
        }
    }
}

#[cfg(unix)]
#[test]
fn blocked_input_returns_promptly_and_kill_does_not_wait_for_it() {
    let h = harness();
    let (info, output) = spawn_collect(&h, sh("stty raw -echo; printf READY; exec sleep 60"));
    read_until(&output, "READY");
    let started = Instant::now();
    h.manager.write(info.id, &"x".repeat(512 * 1024)).unwrap();
    h.manager.write(info.id, "\u{3}").unwrap();
    assert!(started.elapsed() < Duration::from_millis(250));
    std::thread::sleep(Duration::from_millis(50));
    let started = Instant::now();
    h.manager.kill(info.id).unwrap();
    assert!(started.elapsed() < Duration::from_millis(250));
    wait_exit(&h, info.id);
    assert!(h.manager.write(info.id, "later").is_err());
}

#[cfg(unix)]
#[test]
fn input_keeps_large_pastes_and_following_keystrokes_in_order() {
    let h = harness();
    let (info, output) = spawn_collect(&h, sh("stty raw -echo; printf READY; sleep 1; exec cat"));
    read_until(&output, "READY");
    let paste = "abé".repeat(128 * 1024);
    let started = Instant::now();
    h.manager.write(info.id, &paste).unwrap();
    h.manager.write(info.id, "END-OF-INPUT").unwrap();
    assert!(started.elapsed() < Duration::from_millis(250));
    let actual = read_until(&output, "END-OF-INPUT");
    h.manager.kill(info.id).unwrap();
    assert_eq!(actual, format!("{paste}END-OF-INPUT"));
}

#[test]
fn program_sessions_never_fall_back_to_another_executable_or_cwd() {
    let h = harness();
    let mut options = sh("exit 0");
    options.shell = None;
    assert!(h.manager.spawn_program(options, "test".into(), h.sink.clone(), Box::new(|_| {}), None).is_err());
    let mut options = sh("exit 0");
    options.shell = Some("sh".into());
    assert!(h.manager.spawn_program(options, "test".into(), h.sink.clone(), Box::new(|_| {}), None).is_err());
    let mut options = sh("exit 0");
    options.cwd = std::env::temp_dir().join(format!("openidea-missing-{}", std::process::id())).into();
    assert!(!options.cwd.exists());
    assert!(h.manager.spawn_program(options, "test".into(), h.sink.clone(), Box::new(|_| {}), None).is_err());
    assert!(h.manager.list().is_empty());
}

#[test]
fn output_and_exit_code() {
    let h = harness();
    let (info, rx) = spawn_collect(&h, sh("printf 'hello \\344\\270\\255\\346\\226\\207\\n'; exit 3"));
    assert_eq!(info.title, "sh");
    assert!(info.pid.is_some());
    assert_eq!(wait_exit(&h, info.id), Some(3));
    let out: String = rx.try_iter().collect();
    assert!(out.contains("hello 中文"), "{out:?}");
    assert!(h.manager.list().iter().all(|t| t.id != info.id));
}

#[test]
fn env_is_applied() {
    let h = harness();
    let mut opts = sh("printf '%s|%s|%s' \"$TERM\" \"$TERM_PROGRAM\" \"$OPENIDEA_X\"");
    opts.env.insert("OPENIDEA_X".into(), "42".into());
    let (info, rx) = spawn_collect(&h, opts);
    assert_eq!(wait_exit(&h, info.id), Some(0));
    let out: String = rx.try_iter().collect();
    assert!(out.contains("xterm-256color|OpenIDEA|42"), "{out:?}");
}

/// Gives `opts` the home folder `home`, for zsh too. Ubuntu's `/etc/zsh/zshrc` sets up completion, which asks a question
/// before the first prompt where others may write to one of its folders, as on GitHub's runners; not with this variable.
#[cfg(unix)]
fn set_home(opts: &mut TerminalOptions, home: &Path) {
    for key in ["HOME", "ZDOTDIR"] {
        opts.env.insert(key.into(), home.to_string_lossy().into_owned());
    }
    opts.env.insert("skip_global_compinit".into(), "1".into());
}

/// Whether `shell`, such as `/bin/zsh`, is there; says so where the test has to skip itself.
#[cfg(unix)]
fn has_shell(shell: &str) -> bool {
    let found = Path::new(shell).exists();
    if !found {
        let name = shell.rsplit('/').next().unwrap();
        ide_core::needs::skipped(name, &format!("there is no {shell}"));
    }
    found
}

#[cfg(unix)]
fn check_activation(shell: &str) {
    if !has_shell(shell) {
        return;
    }
    let home =
        std::env::temp_dir().join(format!("openidea-activation-{}-{}", std::process::id(), shell.replace('/', "")));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("activate me"), "export VIRTUAL_ENV=/test/env\necho activation-output >&2\n").unwrap();
    let h = harness();
    let mut opts = sh("");
    opts.shell = Some(shell.into());
    opts.args = vec!["-i".into()];
    opts.cwd = home.clone().into();
    opts.shell_integration = true;
    set_home(&mut opts, &home);
    let (tx, rx) = mpsc::channel();
    let info = h
        .manager
        .spawn_shell(
            opts,
            Some("source './activate me'"),
            "test".into(),
            h.sink.clone(),
            Box::new(move |chunk| {
                let _ = tx.send(chunk);
            }),
        )
        .unwrap();
    let first = read_until(&rx, "\x1b]133;B\x07");
    h.manager.write(info.id, "history\n").unwrap();
    let history = read_until(&rx, "\x1b]133;B\x07");
    h.manager.write(info.id, "exit\n").unwrap();
    wait_exit(&h, info.id);
    assert!(first.contains("VIRTUAL_ENV=/test/env\x07"), "{shell}: {first:?}");
    assert_eq!(first.matches("activation-output").count(), 1, "{shell}: {first:?}");
    assert!(!first.contains("activate me"), "{shell}: {first:?}");
    assert!(!history.contains("activate me"), "{shell}: {history:?}");
    std::fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[test]
fn activation_precedes_the_first_prompt_of_bash_without_echo_or_history() {
    check_activation("/bin/bash");
}

#[cfg(unix)]
#[test]
fn activation_precedes_the_first_prompt_of_zsh_without_echo_or_history() {
    check_activation("/bin/zsh");
}

#[cfg(unix)]
#[test]
fn bash_integration_reports_cwd() {
    if !has_shell("/bin/bash") {
        return;
    }
    let h = harness();
    let home = std::env::temp_dir();
    let mut opts = sh("");
    opts.shell = Some("/bin/bash".into());
    opts.args = Vec::new();
    opts.shell_integration = true;
    opts.env.insert("HOME".into(), home.to_string_lossy().into_owned());
    let (info, rx) = spawn_collect(&h, opts);
    h.manager.write(info.id, "cd / && exit\n").unwrap();
    let out = read_until(&rx, "\x1b]7;file://");
    let _ = wait_exit(&h, info.id);
    let rest: String = rx.try_iter().collect();
    assert!(format!("{out}{rest}").contains("\x1b]7;file://"), "{out:?}");
}

/// Real shells `cd` into folders whose names hold URL syntax (`#`, `?`, `%`), a space or
/// non-ASCII letters: the integration prints them percent-encoded in the OSC 7 URL, and the
/// session's working directory is the folder.
#[cfg(unix)]
fn check_folders_named_with_url_characters(shell: &str) {
    if !has_shell(shell) {
        return;
    }
    let root =
        std::env::temp_dir().join(format!("openidea-osc7-test-{}-{}", std::process::id(), shell.replace('/', "")));
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let folders = [
        ("C#/Demo", "/C%23/Demo"),
        ("what?", "/what%3F"),
        ("100% done", "/100%25%20done"),
        ("caf\u{e9} \u{4e2d}\u{6587}", "/caf%C3%A9%20%E4%B8%AD%E6%96%87"),
    ];
    for (name, _) in folders {
        std::fs::create_dir_all(root.join(name)).unwrap();
    }
    let mut wrong = Vec::new();
    let h = harness();
    let mut opts = sh("");
    opts.shell = Some(shell.into());
    opts.args = Vec::new();
    opts.shell_integration = true;
    set_home(&mut opts, &home);
    let (info, rx) = spawn_collect(&h, opts);
    read_until(&rx, "\x1b]133;B\x07");
    for (name, encoded) in folders {
        let dir = root.join(name).to_string_lossy().into_owned();
        h.manager.write(info.id, &format!("cd '{dir}'\n")).unwrap();
        let out = read_until(&rx, "\x1b]133;B\x07");
        let url = out.rsplit_once("\x1b]7;").and_then(|(_, rest)| rest.split_once('\x07')).map(|(url, _)| url);
        let cwd = h.manager.list_key("test").first().map(|s| s.cwd.clone());
        if !url.is_some_and(|url| url.ends_with(encoded)) || cwd.as_deref() != Some(dir.as_str()) {
            wrong.push(format!("{shell} {name:?}: url {url:?}, session cwd {cwd:?}"));
        }
    }
    h.manager.write(info.id, "exit\n").unwrap();
    let _ = wait_exit(&h, info.id);
    let _ = std::fs::remove_dir_all(&root);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[cfg(unix)]
#[test]
fn bash_integration_reports_folders_named_with_url_characters() {
    check_folders_named_with_url_characters("/bin/bash");
}

#[cfg(unix)]
#[test]
fn zsh_integration_reports_folders_named_with_url_characters() {
    check_folders_named_with_url_characters("/bin/zsh");
}

/// Shell integration in a real shell: OSC 133 B after the prompt, the Python environment at
/// each prompt, and the key Run Highlighted Command clears the line with, in emacs and vi
/// command mode (where Ctrl-E Ctrl-U would not), so the next Enter runs nothing.
#[cfg(unix)]
fn check_prompt_integration(shell: &str, vi: &str) {
    if !has_shell(shell) {
        return;
    }
    let home = std::env::temp_dir().join(format!("openidea-prompt-test-{}-{}", std::process::id(), vi.len()));
    std::fs::create_dir_all(&home).unwrap();
    for vi_mode in [false, true] {
        let h = harness();
        let mut opts = sh("");
        opts.shell = Some(shell.into());
        opts.args = Vec::new();
        opts.shell_integration = true;
        set_home(&mut opts, &home);
        opts.env.insert("VIRTUAL_ENV".into(), "/tmp/openidea-venv".into());
        let (info, rx) = spawn_collect(&h, opts);
        let mut out = read_until(&rx, "\x1b]133;B\x07");
        if vi_mode {
            h.manager.write(info.id, &format!("{vi}\n")).unwrap();
            out += &read_until(&rx, "\x1b]133;B\x07");
        }
        h.manager.write(info.id, "echo RAN_$((40+2))").unwrap();
        std::thread::sleep(Duration::from_millis(300));
        if vi_mode {
            h.manager.write(info.id, "\x1b").unwrap();
            std::thread::sleep(Duration::from_millis(300));
        }
        h.manager.write(info.id, "\x1b[9999~").unwrap();
        std::thread::sleep(Duration::from_millis(300));
        h.manager.write(info.id, "\n").unwrap();
        std::thread::sleep(Duration::from_millis(300));
        h.manager.write(info.id, "exit\n").unwrap();
        let _ = wait_exit(&h, info.id);
        out.extend(rx.try_iter());
        assert!(out.contains("\x1b]133;OpenIDEA;Env;VIRTUAL_ENV=/tmp/openidea-venv\x07"), "{shell}: {out:?}");
        assert!(!out.contains("RAN_42"), "{shell} (vi: {vi_mode}) ran the cleared line: {out:?}");
    }
    let _ = std::fs::remove_dir_all(&home);
}

#[cfg(unix)]
#[test]
fn bash_integration_marks_the_prompt_and_clears_the_line() {
    check_prompt_integration("/bin/bash", "set -o vi");
}

/// A user `PROMPT_COMMAND` ending in "; " (`history -a; $PROMPT_COMMAND` with the variable
/// empty) used to leave "; ;" once the integration appended to it: a syntax error at every
/// prompt, and no OSC 133 B.
#[cfg(unix)]
#[test]
fn bash_integration_survives_a_trailing_semicolon_in_prompt_command() {
    if !has_shell("/bin/bash") {
        return;
    }
    let home = std::env::temp_dir().join(format!("openidea-prompt-command-test-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    // Login shells read .bash_profile, the others .bashrc.
    for rc in [".bashrc", ".bash_profile"] {
        std::fs::write(home.join(rc), "PROMPT_COMMAND=\"history -a; \"\n").unwrap();
    }
    let h = harness();
    let mut opts = sh("");
    opts.shell = Some("/bin/bash".into());
    opts.args = Vec::new();
    opts.shell_integration = true;
    opts.env.insert("HOME".into(), home.to_string_lossy().into_owned());
    let (info, rx) = spawn_collect(&h, opts);
    let mut out = read_until(&rx, "\x1b]133;B\x07");
    h.manager.write(info.id, "exit\n").unwrap();
    let _ = wait_exit(&h, info.id);
    out.extend(rx.try_iter());
    assert!(!out.contains("syntax error"), "{out:?}");
    let _ = std::fs::remove_dir_all(&home);
}

#[cfg(unix)]
#[test]
fn zsh_integration_marks_the_prompt_and_clears_the_line() {
    check_prompt_integration("/bin/zsh", "bindkey -v");
}

#[test]
fn write_echo_round_trip() {
    let h = harness();
    let mut opts = sh("exec cat");
    opts.shell = Some("/bin/sh".into());
    let (info, rx) = spawn_collect(&h, opts);
    h.manager.write(info.id, "ping é\n").unwrap();
    read_until(&rx, "ping é");
    h.manager.write(info.id, "\u{4}").unwrap();
    assert_eq!(wait_exit(&h, info.id), Some(0));
}

#[test]
fn resize_is_visible_to_child() {
    let h = harness();
    let (info, rx) = spawn_collect(&h, sh("read _; stty size"));
    h.manager.resize(info.id, 132, 40).unwrap();
    assert_eq!(h.manager.size(info.id).unwrap(), (132, 40));
    h.manager.write(info.id, "\n").unwrap();
    read_until(&rx, "40 132");
    assert_eq!(wait_exit(&h, info.id), Some(0));
}

#[test]
fn kill_terminates_and_emits_exit() {
    let h = harness();
    let (info, _rx) = spawn_collect(&h, sh("sleep 30"));
    assert!(h.manager.list().iter().any(|t| t.id == info.id));
    h.manager.kill(info.id).unwrap();
    assert!(h.manager.list().iter().all(|t| t.id != info.id));
    let start = Instant::now();
    let _ = wait_exit(&h, info.id);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(h.manager.write(info.id, "x").is_err());
    assert!(h.manager.kill(info.id).is_err());
}

#[test]
fn busy_while_a_command_runs_in_the_foreground() {
    let h = harness();
    let mut opts = sh("");
    opts.args = vec!["-i".into()];
    opts.env.insert("PS1".into(), "$ ".into());
    opts.env.insert("ENV".into(), "/dev/null".into());
    let (info, _rx) = spawn_collect(&h, opts);
    let wait_for = |want: bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while h.manager.is_busy(info.id).unwrap() != want {
            assert!(Instant::now() < deadline, "is_busy never became {want}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait_for(false);
    h.manager.write(info.id, "sleep 30\n").unwrap();
    wait_for(true);
    h.manager.write(info.id, "\u{3}").unwrap();
    wait_for(false);
    h.manager.write(info.id, "exit\n").unwrap();
    let _ = wait_exit(&h, info.id);
    assert!(h.manager.is_busy(info.id).is_err());
}

#[test]
fn large_output_is_batched_and_complete() {
    let h = harness();
    let (info, rx) =
        spawn_collect(&h, sh("i=0; while [ $i -lt 2000 ]; do printf '%05d-\\342\\224\\200\\n' $i; i=$((i+1)); done"));
    assert_eq!(wait_exit(&h, info.id), Some(0));
    let chunks: Vec<String> = rx.try_iter().collect();
    let all: String = chunks.concat();
    assert!(!all.contains('\u{FFFD}'));
    assert!(all.contains("01999-─"), "tail missing");
    assert!(chunks.len() < 2000, "output was not batched: {} chunks", chunks.len());
}

#[test]
fn exit_event_goes_to_the_spawners_sink_only() {
    let h = harness();
    let (other_sink, other_events) = channel_sink();
    let (mine, _rx) = spawn_collect(&h, sh("exit 1"));
    let theirs = h.manager.spawn(sh("exit 2"), "other".into(), other_sink, Box::new(|_| {}), None).expect("spawn");
    match h.events.recv_timeout(Duration::from_secs(10)).expect("exit event") {
        IdeEvent::TerminalExited { terminal, code } => assert_eq!((terminal, code), (mine.id, Some(1))),
        e => panic!("unexpected {e:?}"),
    }
    match other_events.recv_timeout(Duration::from_secs(10)).expect("exit event") {
        IdeEvent::TerminalExited { terminal, code } => assert_eq!((terminal, code), (theirs.id, Some(2))),
        e => panic!("unexpected {e:?}"),
    }
    std::thread::sleep(Duration::from_millis(100));
    assert!(h.events.try_recv().is_err() && other_events.try_recv().is_err(), "no cross delivery");
}

#[test]
fn reattach_keeps_the_program_exit_hook_and_rebinds_the_event_sink() {
    let h = harness();
    let (completion, completed) = mpsc::channel();
    let info = h
        .manager
        .spawn_program(
            sh("read _; exit 7"),
            "test".into(),
            h.sink.clone(),
            Box::new(|_| {}),
            Some(Arc::new(move |code| {
                let _ = completion.send(code);
            })),
        )
        .unwrap();
    let (sink, events) = channel_sink();
    h.manager.reattach(info.id, "test", 80, 24, sink, Box::new(|_| {})).unwrap();
    h.manager.write(info.id, "\n").unwrap();

    match events.recv_timeout(Duration::from_secs(10)).expect("exit event after reattach") {
        IdeEvent::TerminalExited { terminal, code } => assert_eq!((terminal, code), (info.id, Some(7))),
        e => panic!("unexpected {e:?}"),
    }
    assert_eq!(completed.try_recv(), Ok(Some(7)));
    assert!(h.events.try_recv().is_err(), "exit delivered to the old sink");
}

#[test]
fn wsl_folder_gets_the_distro_shell_unless_one_is_chosen() {
    let mut o = sh("true");
    o.shell = None;
    o.args = vec![];
    let (distro, linux_path) = ("Debian-12", "/srv/app");
    let want = (ide_core::wsl::EXE.to_owned(), vec!["-d".into(), distro.into(), "--cd".into(), linux_path.into()]);
    for host in ["wsl.localhost", "wsl$"] {
        o.cwd = PathBuf::from(format!(r"\\{host}\{distro}{}", linux_path.replace('/', r"\"))).into();
        assert_eq!(wsl_shell(&o), Some(want.clone()), "{host}");
    }
    o.shell = Some("pwsh.exe".into());
    assert_eq!(wsl_shell(&o), None);
    o.shell = None;
    o.cwd = PathBuf::from("/tmp").into();
    assert_eq!(wsl_shell(&o), None);
}

#[test]
fn shell_resolution() {
    let (shell, args) = resolve_shell(Some("/bin/zsh"), &[]);
    assert_eq!((shell.as_str(), args), ("/bin/zsh", vec!["-l".to_owned()]));
    let (_, args) = resolve_shell(Some("/usr/bin/python3"), &[]);
    assert!(args.is_empty());
    for configured in [None, Some(""), Some(" \t ")] {
        let (shell, args) = resolve_shell(configured, &[]);
        assert_eq!(shell, default_shell_path());
        assert_eq!(args, vec!["-l".to_owned()]);
    }
    assert_eq!(resolve_shell(Some(" /bin/bash "), &["-i".into()]), ("/bin/bash".into(), vec!["-i".into()]));
    assert_eq!(shell_title("C:\\Program Files\\PowerShell\\7\\pwsh.exe"), "pwsh");
    let env = terminal_env(&BTreeMap::from([("TERM".into(), "dumb".into())]));
    assert_eq!(env["TERM"], "dumb");
    assert_eq!(env["COLORTERM"], "truecolor");
}

#[derive(Default)]
struct FakeChannel {
    log: Arc<Mutex<Vec<String>>>,
}

impl TerminalChannel for FakeChannel {
    fn write(&self, data: &[u8]) -> IdeResult<()> {
        self.log.lock().push(format!("write {}", String::from_utf8_lossy(data)));
        Ok(())
    }
    fn resize(&self, cols: u16, rows: u16) -> IdeResult<()> {
        self.log.lock().push(format!("resize {cols}x{rows}"));
        Ok(())
    }
    fn close(&self) {
        self.log.lock().push("close".into());
    }
}

#[test]
fn attached_channel_gets_input_and_resizes_and_reports_output_and_exit() {
    let h = harness();
    let channel = FakeChannel::default();
    let log = channel.log.clone();
    let (feed, rx) = feed();
    let (tx, output) = mpsc::channel();
    let info = h
        .manager
        .attach(
            "host".into(),
            (80, 24),
            Box::new(channel),
            rx,
            "test".into(),
            h.sink.clone(),
            Box::new(move |s| {
                let _ = tx.send(s);
            }),
        )
        .unwrap();
    assert_eq!((info.title.as_str(), info.pid), ("host", None));
    assert!(!h.manager.is_busy(info.id).unwrap());
    h.manager.write(info.id, "ls\r").unwrap();
    h.manager.resize(info.id, 120, 40).unwrap();
    assert_eq!(h.manager.size(info.id).unwrap(), (120, 40));
    // A character split across two chunks arrives whole.
    feed.output("pr\u{e9}".as_bytes().split_at(3).0);
    feed.output(&"pr\u{e9}mpt".as_bytes()[3..]);
    assert_eq!(read_until(&output, "mpt"), "pr\u{e9}mpt");
    feed.exited(Some(3));
    assert_eq!(wait_exit(&h, info.id), Some(3));
    assert!(!h.manager.contains(info.id));
    assert_eq!(*log.lock(), ["write ls\r", "resize 120x40"]);
}

#[test]
fn killing_an_attached_channel_hangs_it_up() {
    let h = harness();
    let channel = FakeChannel::default();
    let log = channel.log.clone();
    let (feed, rx) = feed();
    let info = h
        .manager
        .attach("host".into(), (80, 24), Box::new(channel), rx, "test".into(), h.sink.clone(), Box::new(|_| {}))
        .unwrap();
    h.manager.kill(info.id).unwrap();
    assert_eq!(*log.lock(), ["close"]);
    drop(feed);
    assert_eq!(wait_exit(&h, info.id), None);
}

/// After the shell is reaped its process group is gone. Escalation must not
/// SIGKILL the bare pid: that id may already belong to another process.
#[test]
fn force_kill_does_not_signal_a_pid_after_its_group_is_gone() {
    use std::os::unix::process::CommandExt;
    let mut cmd = std::process::Command::new("true");
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    cmd.process_group(0);
    let mut child = cmd.spawn().expect("true");
    let pid = child.id() as i32;
    child.wait().expect("reap group leader");
    let _trace_guard = KILL_TRACE_LOCK.lock();
    let _ = take_kill_trace();
    force_kill_group(pid);
    let trace = take_kill_trace();
    let bare: Vec<_> = trace.iter().copied().filter(|(target, _)| *target == pid).collect();
    assert!(bare.is_empty(), "force_kill_group signaled pid {pid} after its process group was gone: {trace:?}");
    assert!(
        trace.iter().any(|(target, sig)| *target == -pid && *sig == libc::SIGKILL),
        "force_kill_group should still signal the process group: {trace:?}"
    );
}
