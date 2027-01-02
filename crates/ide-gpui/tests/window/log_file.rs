//! The log file a bug report asks for: what was logged and why the process ended are in it, whoever else writes to it.

#[cfg(unix)]
use crate::common;
use ide_gpui::app::log;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const DATA: &str = "OPENIDEA_TEST_LOG_DATA";
const ROLE: &str = "OPENIDEA_TEST_LOG_ROLE";
/// Together more than one file holds, and less than two.
const WRITERS: usize = 3;
const RECORDS: usize = 9_000;

fn data() -> std::path::PathBuf {
    std::env::var_os(DATA).expect("started by a test of this file").into()
}

/// What `main` does with the log, and then what the test asks for.
#[test]
#[ignore = "helper process, not a test: an app that logs"]
fn app() {
    log::init();
    log::open(&data());
    log::start_writer();
    let role = std::env::var(ROLE).unwrap();
    match role.as_str() {
        "panic" => {
            tracing::info!(target: "ide_host::project", "opened the project");
            tracing::info!("a record of another program");
            tracing::warn!("cannot fetch https://me:hunter2@example.com/r.git");
            tracing::warn!(target: ide_core::redact::PROGRAM_OUTPUT, "let prompt = 1;");
            tracing::debug!("a detail");
            log_dependency();
            std::panic::catch_unwind(|| panic!("caught")).ok();
            tracing::info!(target: "ide_gpui", "the last record");
            // As in a callback of the system: the panic cannot unwind and ends the process.
            extern "C" fn callback() {
                panic!("the window is gone");
            }
            callback();
        }
        writer => {
            for n in 0..RECORDS {
                tracing::info!(target: "ide_gpui", "writer {writer} record {n:06} {}", "x".repeat(200));
                if n % 1000 == 0 {
                    log::flush();
                }
            }
            log::flush();
        }
    }
}

fn log_dependency() {
    tracing::info!(target: "hyper::proto", "a request");
    tracing::warn!(target: "sqlx::query", "select 'hunter2'");
}

/// The full name of the helper `name` of this file, as `--exact` takes it.
fn helper(name: &str) -> String {
    format!("{}::{name}", module_path!().split_once("::").unwrap().1)
}

fn start(data: &Path, role: &str, rust_log: Option<&str>) -> std::process::Child {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--ignored", "--exact", &helper("app")]).env(DATA, data).env(ROLE, role).env_remove("RUST_LOG");
    if let Some(filter) = rust_log {
        command.env("RUST_LOG", filter);
    }
    command.stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap()
}

fn read(data: &Path, name: &str) -> String {
    std::fs::read_to_string(data.join("logs").join(name)).unwrap()
}

#[test]
fn a_panic_that_ends_the_process_is_in_the_file_after_all_that_was_logged() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = start(tmp.path(), "panic", None);
    let id = app.id();
    assert!(!app.wait().unwrap().success());
    let log = read(tmp.path(), "openidea.log");
    let at = |text: &str| log.find(text).unwrap_or_else(|| panic!("no {text:?} in\n{log}"));
    assert!(at(" INFO ide_host::project: opened the project") < at(" INFO ide_gpui: the last record"));
    assert!(at("the last record") < at(":\nthe window is gone\n"));
    assert!(log.lines().next().unwrap().contains(&format!("Z [{id}]  INFO ide_gpui::app::log: OpenIDEA ")), "{log}");
    assert!(at("cannot fetch https://<REDACTED>@example.com/r.git") < at("panicked at"));
    let caught = at(":\ncaught\n");
    let last = at(":\nthe window is gone\n");
    assert!(caught < last);
    let head = log[..last].lines().next_back().unwrap();
    assert!(head.contains(" ERROR panic: thread '") && head.contains("log_file.rs:"), "{head}");
    assert!(log[last..].contains("0: "), "no backtrace:\n{log}");
    for left_out in ["hunter2", "let prompt", "a detail", "a request", "a record of another program"] {
        assert!(!log.contains(left_out), "{left_out} in\n{log}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(tmp.path().join("logs/openidea.log")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn rust_log_decides_what_the_file_holds() {
    let tmp = tempfile::tempdir().unwrap();
    start(tmp.path(), "panic", Some("debug")).wait().unwrap();
    let log = read(tmp.path(), "openidea.log");
    for asked in ["let prompt", "a detail", "a request"] {
        assert!(log.contains(asked), "no {asked} in\n{log}");
    }
}

#[test]
fn several_processes_share_the_file_and_lose_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let writers: Vec<_> = (0..WRITERS).map(|n| start(tmp.path(), &n.to_string(), None)).collect();
    for mut writer in writers {
        assert!(writer.wait().unwrap().success());
    }
    let (new, old) = (read(tmp.path(), "openidea.log"), read(tmp.path(), "openidea.log.old"));
    let limit = (5 << 20) + (WRITERS << 20);
    assert!(new.len() <= limit && old.len() <= limit, "{} {}", new.len(), old.len());
    let both = old + &new;
    for writer in 0..WRITERS {
        let records: Vec<usize> = both
            .lines()
            .filter_map(|l| l.split_once(&format!("writer {writer} record ")))
            .map(|(_, rest)| rest[..6].parse().unwrap())
            .collect();
        assert!(records.iter().copied().eq(0..RECORDS), "writer {writer}: {} records", records.len());
    }
}

/// The app opens a project whose `.envrc` fails; `direnv` is the one that the test put on `PATH`.
#[cfg(unix)]
#[gpui_kit::test]
#[ignore = "helper process, not a test: an app whose direnv fails"]
fn app_with_direnv(cx: &mut gpui_kit::TestAppContext) {
    log::init();
    log::open(&data());
    log::start_writer();
    let mut rig = common::rig_with(cx, &[(".envrc", b"export A=1\n")]);
    rig.trust();
    let file = data().join("logs/openidea.log");
    rig.until("direnv", |_| {
        log::flush();
        std::fs::read_to_string(&file).is_ok_and(|log| log.contains("direnv failed in "))
    });
}

#[cfg(unix)]
#[test]
fn what_a_failing_program_prints_is_not_in_the_file() {
    let run = |rust_log: Option<&str>| {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        ide_core::script::write_executable_script(
            &bin.join("direnv"),
            "#!/bin/sh\necho 'the password of the database is hunter2' >&2\nexit 7\n",
        );
        let path = std::env::join_paths(
            std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())),
        )
        .unwrap();
        let mut app = Command::new(std::env::current_exe().unwrap());
        app.args(["--ignored", "--exact", &helper("app_with_direnv")]).env(DATA, tmp.path()).env("PATH", path);
        match rust_log {
            Some(filter) => app.env("RUST_LOG", filter),
            None => app.env_remove("RUST_LOG"),
        };
        let out = app.output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
        read(tmp.path(), "openidea.log")
    };
    let log = run(None);
    assert!(log.contains("direnv exited with exit status: 7 in ") && log.contains("direnv failed in "), "{log}");
    assert!(!log.contains("hunter2"), "{log}");
    assert!(run(Some("info")).contains("hunter2"), "RUST_LOG asks for it");
}

/// The program itself: its first record is there even where no window can open.
#[test]
fn the_app_writes_the_file() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = Command::new(env!("CARGO_BIN_EXE_openidea-gpui"))
        .env("OPENIDEA_GPUI_DATA_DIR", tmp.path().join("data"))
        .env("OPENIDEA_GPUI_CONFIG_DIR", tmp.path().join("config"))
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("RUST_LOG")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let file = tmp.path().join("data/logs/openidea.log");
    let limit = Instant::now() + Duration::from_secs(60);
    while !file.exists() && Instant::now() < limit {
        std::thread::sleep(Duration::from_millis(50));
    }
    app.kill().ok();
    app.wait().unwrap();
    let log = std::fs::read_to_string(&file).unwrap_or_default();
    assert!(log.contains("INFO ide_gpui::app::log: OpenIDEA "), "{log:?}");
}
