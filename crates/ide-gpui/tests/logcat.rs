//! The Logcat window against a fake `adb` (`tests/data/adb/fake-adb`): the recorded `devices -l` and `logcat` output
//! go through the real `ide-android` code, and the fake's process shows whether a stream was stopped.

mod common;

use common::{Rig, rig};
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use ide_android::{LogcatLevel, LogcatLine};
use ide_gpui::logcat::{LogcatPanel, MAX_LINES, Status};
use ide_gpui::workspace::ToolId;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// The fake adb's folder; `ide-android` finds adb once per process, so every test of this file shares it.
fn fake() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap().keep();
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/adb");
        for entry in std::fs::read_dir(&data).unwrap() {
            let entry = entry.unwrap();
            std::fs::copy(entry.path(), dir.join(entry.file_name())).unwrap();
        }
        // SAFETY: set once, before any adb lookup, by the first test that gets here.
        unsafe { std::env::set_var("OPENIDEA_ADB", dir.join("fake-adb")) };
        dir
    })
}

/// The tests share the fake's files: one at a time.
fn lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = fake();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name == "calls" || name.ends_with(".pid") || name.ends_with(".exit") {
            std::fs::remove_file(path).unwrap();
        }
    }
    guard
}

fn alive(pid: u32) -> bool {
    ide_core::process::process_alive(pid)
}

/// The pid of the fake's `logcat` for `serial`, once it runs.
fn stream_pid(rig: &mut Rig, serial: &str) -> u32 {
    let file = fake().join(format!("logcat-{serial}.pid"));
    rig.until("the logcat process", |_| file.exists());
    std::fs::read_to_string(&file).unwrap().trim().parse().unwrap()
}

fn gone(pid: u32) {
    let end = Instant::now() + Duration::from_secs(10);
    while alive(pid) {
        assert!(Instant::now() < end, "adb logcat {pid} still runs");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn open(rig: &mut Rig) -> Entity<LogcatPanel> {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_tool(ToolId::Logcat, window, cx)));
    rig.cx.run_until_parked();
    rig.ws.read_with(&rig.cx, |w, _| w.logcat())
}

fn line(n: usize) -> LogcatLine {
    LogcatLine {
        time: "12-08 10:00:00.000".into(),
        pid: 7,
        tid: 7,
        level: LogcatLevel::Info,
        tag: "T".into(),
        message: format!("line {n}"),
    }
}

#[gpui_kit::test]
fn the_window_lists_the_devices_and_shows_the_log_of_the_first_online_one(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = rig(cx);
    let panel = open(&mut rig);
    let p = panel.clone();
    rig.until("the devices", move |cx| p.read_with(cx, |p, _| !p.devices().is_empty()));
    let devices: Vec<(String, String)> =
        panel.read_with(&rig.cx, |p, _| p.devices().iter().map(|d| (d.serial.clone(), d.state.clone())).collect());
    assert_eq!(
        devices,
        [
            ("0a1b2c3d".to_owned(), "device".to_owned()),
            ("emulator-5554".to_owned(), "device".to_owned()),
            ("R58M42ABCDE".to_owned(), "unauthorized".to_owned()),
        ],
        "online devices first, then by serial"
    );
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.serial().map(str::to_owned)), Some("0a1b2c3d".to_owned()));
    let p = panel.clone();
    rig.until("the phone's lines", move |cx| p.read_with(cx, |p, _| p.lines().len() == 2));

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(Some("emulator-5554".into()), cx)));
    let p = panel.clone();
    rig.until("the emulator's lines", move |cx| p.read_with(cx, |p, _| p.lines().len() == 14));
    let lines = panel.read_with(&rig.cx, |p, _| p.shown());
    assert!(lines.iter().all(|l| !l.message.contains("hello from the phone")), "another device's lines are cleared");
    assert_eq!(lines[0].level, LogcatLevel::Unknown);
    assert_eq!(lines[0].message, "--------- beginning of main");
    let created = &lines[5];
    assert_eq!((created.pid, created.tid, created.level), (4242, 4242, LogcatLevel::Info));
    assert_eq!((created.tag.as_str(), created.message.as_str()), ("MainActivity", "onCreate: savedInstanceState=null"));
    let fatal = lines.last().unwrap();
    assert_eq!((fatal.level, fatal.tag.as_str()), (LogcatLevel::Fatal, "libc"));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.status().clone()), Status::Running);

    let calls = std::fs::read_to_string(fake().join("calls")).unwrap();
    assert!(calls.lines().any(|c| c == "devices -l"), "{calls}");
    assert!(calls.lines().any(|c| c == "-s emulator-5554 logcat -v threadtime -T 200"), "{calls}");
}

#[gpui_kit::test]
fn another_device_or_closing_the_window_stops_adb_logcat(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = rig(cx);
    let panel = rig.cx.update(|_, cx| cx.new(LogcatPanel::new));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(Some("emulator-5554".into()), cx)));
    let first = stream_pid(&mut rig, "emulator-5554");
    assert!(alive(first));

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(Some("0a1b2c3d".into()), cx)));
    gone(first);
    let second = stream_pid(&mut rig, "0a1b2c3d");
    let p = panel.clone();
    rig.until("the phone's lines", move |cx| p.read_with(cx, |p, _| p.lines().len() == 2));

    drop(panel);
    // Entities are released when the app next flushes its effects.
    rig.cx.update(|_, _| {});
    rig.cx.run_until_parked();
    gone(second);
}

#[gpui_kit::test]
fn a_stream_that_fails_says_why(cx: &mut TestAppContext) {
    let _guard = lock();
    std::fs::write(fake().join("logcat-emulator-5554.exit"), "error: device offline\n").unwrap();
    let mut rig = rig(cx);
    let panel = rig.cx.update(|_, cx| cx.new(LogcatPanel::new));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(Some("emulator-5554".into()), cx)));
    let p = panel.clone();
    rig.until("the failure", move |cx| p.read_with(cx, |p, _| matches!(p.status(), Status::Stopped(_))));
    assert_eq!(
        panel.read_with(&rig.cx, |p, _| p.status().clone()),
        Status::Stopped("adb logcat on emulator-5554 stopped: error: device offline".into())
    );
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.lines().len()), 14, "what came before the failure stays");
}

#[gpui_kit::test]
fn pause_holds_lines_back_clear_empties_and_the_buffer_keeps_the_newest(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = rig(cx);
    let panel = rig.cx.update(|_, cx| cx.new(LogcatPanel::new));
    let append = |rig: &mut Rig, range: std::ops::Range<usize>| {
        rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.append(range.map(line).collect(), cx)));
    };
    append(&mut rig, 0..3);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_paused(true, cx)));
    append(&mut rig, 3..5);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.shown().len()), 3, "paused: the new lines wait");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_paused(false, cx)));
    let shown = panel.read_with(&rig.cx, |p, _| p.shown());
    assert_eq!(
        shown.iter().map(|l| l.message.as_str()).collect::<Vec<_>>(),
        ["line 0", "line 1", "line 2", "line 3", "line 4"]
    );

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.clear(cx)));
    assert!(panel.read_with(&rig.cx, |p, _| p.shown().is_empty()));

    append(&mut rig, 0..MAX_LINES + 2_500);
    let lines = panel.read_with(&rig.cx, |p, _| p.lines());
    assert_eq!(lines.len(), MAX_LINES);
    assert_eq!(lines[0].message, "line 2500");
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.shown().len()), MAX_LINES);
}
