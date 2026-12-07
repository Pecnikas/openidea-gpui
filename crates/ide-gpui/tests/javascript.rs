//! JavaScript through the real `node`: Run Context Configuration of a file. Skipped when `node` is not on PATH.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::run::Run;

fn has(tool: &str) -> bool {
    std::process::Command::new(tool).arg("--version").output().is_ok_and(|o| o.status.success())
}

fn open(rig: &mut Rig, name: &str) {
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
}

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

fn output(rig: &Rig, run: &Entity<Run>) -> String {
    run.read_with(&rig.cx, |r, cx| r.view(0).map(|v| v.read(cx).text()).unwrap_or_default())
}

#[gpui_kit::test]
fn ctrl_shift_r_runs_the_javascript_file_with_node_from_its_package(cx: &mut TestAppContext) {
    if !has("node") {
        eprintln!("skipped: no node on PATH");
        return;
    }
    let files: &[(&str, &[u8])] = &[
        ("web/package.json", br#"{"name": "web", "type": "module"}"#),
        (
            "web/src/main.js",
            b"import { basename } from 'node:path';\nconsole.log(`hello from ${basename(process.cwd())}`);\nprocess.exit(4);\n",
        ),
    ];
    let mut rig = rig_with(cx, files);
    rig.trust();
    open(&mut rig, "web/src/main.js");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let target = view.read_with(&rig.cx, |v, cx| v.context_target(cx)).expect("the file is runnable");
    assert_eq!(ide_gpui::targets::title(&target), "Run 'main.js'");

    rig.cx.simulate_keystrokes("ctrl-shift-r");
    let run = run(&rig);
    let r = run.clone();
    rig.until("the exit", |cx| r.read_with(cx, |r, _| r.exit_code(0).is_some()));
    assert_eq!(run.read_with(&rig.cx, |r, _| r.exit_code(0).unwrap()), Some(4));
    let shown = output(&rig, &run);
    assert!(shown.contains("hello from web"), "runs from the package folder: {shown}");
}

#[gpui_kit::test]
fn a_package_json_script_runs_from_its_line_as_the_detected_configuration(cx: &mut TestAppContext) {
    if !has("npm") {
        eprintln!("skipped: no npm on PATH");
        return;
    }
    let package = "{\n  \"name\": \"web\",\n  \"scripts\": {\n    \"hello\": \"node -e \\\"console.log('hi from ' + process.cwd().split('/').pop())\\\"\",\n    \"fail\": \"exit 3\"\n  }\n}\n";
    let files: &[(&str, &[u8])] =
        &[("package.json", br#"{"name": "top", "private": true}"#), ("web/package.json", package.as_bytes())];
    let mut rig = rig_with(cx, files);
    rig.trust();
    let run = run(&rig);
    let r = run.clone();
    rig.until("the detected scripts", |cx| r.read_with(cx, |r, _| r.configs().iter().any(|c| c.id == "npm:web:hello")));
    open(&mut rig, "web/package.json");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let v = view.clone();
    rig.until("the script icons", |cx| v.read_with(cx, |v, _| v.decor.marks.run_rows().len() == 2));
    assert_eq!(view.read_with(&rig.cx, |v, _| v.decor.marks.run_rows()), [3, 4]);

    // The caret on the `hello` line: Run Context Configuration runs that script.
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = package.find("\"hello\"").unwrap();
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(at..at, cx)));
    let target = view.read_with(&rig.cx, |v, cx| v.context_target(cx)).unwrap();
    assert_eq!(ide_gpui::targets::title(&target), "Run 'hello'");
    rig.cx.simulate_keystrokes("ctrl-shift-r");
    let r = run.clone();
    rig.until("the exit", |cx| r.read_with(cx, |r, _| r.exit_code(0).is_some()));
    let shown = output(&rig, &run);
    assert!(shown.contains("hi from web"), "runs in the package folder: {shown}");
    let name = run.read_with(&rig.cx, |r, _| r.tab_config(0).map(|c| (c.id.clone(), c.name.clone())));
    assert_eq!(name, Some(("npm:web:hello".into(), "web: npm run hello".into())), "the detected configuration ran");
    let v = view.clone();
    rig.until("the passed icon", |cx| {
        v.read_with(cx, |v, _| v.decor.marks.run_state(3) == Some(ide_gpui::testtree::Status::Passed))
    });
}
