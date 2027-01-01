//! Rerun right after a session ended, while its program still takes a moment to exit, against a fake lldb-dap.
//! One test in this file: it changes `PATH` of the process.
#![cfg(unix)]

use crate::common;

use gpui_kit::TestAppContext;
use ide_run::RunConfig;
use std::path::Path;
use std::time::Duration;

/// Runs until the file `leave-<pid>` appears.
const PROGRAM: &str = "fn main() {
    let leave = format!(\"{}/leave-{}\", std::env::var(\"FAKE_DAP_DIR\").unwrap(), std::process::id());
    for _ in 0..6000 {
        if std::path::Path::new(&leave).exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}
";

fn launched(dir: &Path) -> Vec<String> {
    let names = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned());
    names.filter_map(|n| n.strip_prefix("launched-").map(str::to_owned)).collect()
}

#[gpui_kit::test]
fn a_rerun_waits_for_the_program_of_the_ended_session_instead_of_asking(cx: &mut TestAppContext) {
    let bin = tempfile::tempdir().unwrap();
    let state = bin.path().join("state");
    std::fs::create_dir(&state).unwrap();
    let script = include_str!("../common/fake_lldb_dap.py");
    ide_core::script::write_executable_script(&bin.path().join("lldb-dap"), script);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::iter::once(bin.path().to_path_buf()).chain(std::env::split_paths(&path));
    // SAFETY: set before the app and its threads start, by the only test of this process.
    unsafe {
        std::env::set_var("PATH", std::env::join_paths(dirs).unwrap());
        std::env::set_var("FAKE_DAP_DIR", &state);
    }

    let manifest = b"[package]\nname = \"slowexit\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    let mut rig = common::rig_with(cx, &[("Cargo.toml", manifest), ("src/main.rs", PROGRAM.as_bytes())]);
    rig.trust();
    let config = RunConfig {
        id: "test:cargo".into(),
        name: "slowexit".into(),
        kind: "cargo".into(),
        command: "cargo".into(),
        args: ["run", "--target-dir", "target"].map(str::to_owned).to_vec(),
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: Some("lldb-dap".into()),
        allow_parallel: false,
        extras: Default::default(),
    };
    let dbg = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    let d = dbg.clone();
    rig.until("the first session", |cx| {
        assert_eq!(d.read_with(cx, |d, _| d.message().map(str::to_owned)), None);
        !launched(&state).is_empty() && d.read_with(cx, |d, _| d.is_live() && d.can_rerun())
    });
    let [first] = &launched(&state)[..] else { panic!("{:?}", launched(&state)) };

    // The adapter goes, and the session with it; the program stays a little longer.
    std::fs::write(state.join(format!("end-{first}")), "").unwrap();
    let d = dbg.clone();
    rig.until("the session to end", |cx| d.read_with(cx, |d, _| !d.is_live()));
    assert!(ide_core::process::process_alive(first.parse().unwrap()), "the program still runs");
    // Pressed twice: the second press changes nothing while the first one waits.
    for _ in 0..2 {
        rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.rerun(cx)));
        rig.settle(Duration::from_secs(1));
        assert!(dbg.read_with(&rig.cx, |d, _| d.is_starting()), "the window says that a session starts");
    }
    let asked = rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).title().map(|t| t.to_string()));
    assert_eq!(asked, None, "Rerun asked about the program of the ended session");
    assert_eq!(launched(&state).len(), 1, "the program is rebuilt only once it is gone");

    std::fs::write(state.join(format!("leave-{first}")), "").unwrap();
    let d = dbg.clone();
    rig.until("the session again", |cx| launched(&state).len() == 2 && d.read_with(cx, |d, _| d.is_live()));
    rig.settle(Duration::from_secs(1));
    assert_eq!(launched(&state).len(), 2, "one session for the two presses");
    for pid in launched(&state) {
        std::fs::write(state.join(format!("leave-{pid}")), "").unwrap();
        std::fs::write(state.join(format!("end-{pid}")), "").unwrap();
    }
    let d = dbg.clone();
    rig.until("the second session to end", |cx| d.read_with(cx, |d, _| !d.is_live()));
}
