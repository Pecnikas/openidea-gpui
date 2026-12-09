//! TypeScript project errors from a real `tsc` on `fixtures/ts-app`: Build › Build Project and
//! Problems › TypeScript Project Errors (`tsc --watch`).
//! Runs on request (`-- --ignored`) with `tsc` on PATH (`npm i -g typescript`, the version in
//! `.github/tool-versions.env`); without it the tests return.
#![cfg(unix)]

mod common;

use common::{Rig, rig_prepared};
use gpui_kit::TestAppContext;
use ide_gpui::workspace::ToolId;
use std::path::Path;
use std::time::{Duration, Instant};

const BROKEN: &str = "\nexport const broken: number = \"not a number\";\n";

fn tsc() -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join("tsc")).find(|p| p.is_file())
}

/// Copies the fixture's sources and manifests: its own `node_modules` (when its dependencies are installed) stays.
fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name() == "node_modules" {
            continue;
        }
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A trusted copy of `fixtures/ts-app` whose `src/cart.ts` ends with a type error, with the tsc on PATH as the
/// project's own (`node_modules/.bin/tsc`); `None` without tsc.
fn broken_app(cx: &mut TestAppContext) -> Option<Rig> {
    let Some(tsc) = tsc() else {
        eprintln!("tsc is not on PATH: skipped");
        return None;
    };
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ts-app");
    let mut rig = rig_prepared(cx, &[], false, |project| {
        copy_dir(&fixture, project);
        let cart = project.join("src/cart.ts");
        let text = std::fs::read_to_string(&cart).unwrap();
        std::fs::write(cart, text + BROKEN).unwrap();
        std::fs::create_dir_all(project.join("node_modules/.bin")).unwrap();
        std::os::unix::fs::symlink(std::fs::canonicalize(&tsc).unwrap(), project.join("node_modules/.bin/tsc"))
            .unwrap();
    });
    rig.trust();
    Some(rig)
}

/// The 0-based line of the type error in `src/cart.ts`.
fn broken_line(rig: &Rig) -> u32 {
    let text = std::fs::read_to_string(rig.project().join("src/cart.ts")).unwrap();
    text.lines().position(|l| l.contains("export const broken")).unwrap() as u32
}

fn click(rig: &mut Rig, id: &str) {
    let id: &'static str = Box::leak(id.to_owned().into_boxed_str());
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    let at = rig.cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}")).center();
    rig.cx.simulate_click(at, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
}

fn wait_for(rig: &mut Rig, what: &str, secs: u64, mut done: impl FnMut(&mut Rig) -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !done(rig) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The `tsc` problems of `file` the Problems window knows, as 0-based lines.
fn tsc_lines(rig: &Rig, file: &Path) -> Vec<u32> {
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    intel.read_with(&rig.cx, |i, _| {
        i.files()
            .into_iter()
            .filter(|(f, _)| f == file)
            .flat_map(|(_, items)| items)
            .filter(|d| d.source.as_deref() == Some("tsc"))
            .map(|d| d.range.start.line)
            .collect()
    })
}

#[gpui_kit::test]
#[ignore = "needs tsc"]
fn build_project_lists_the_type_error_and_a_click_opens_its_line(cx: &mut TestAppContext) {
    let Some(mut rig) = broken_app(cx) else { return };
    let line = broken_line(&rig);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Build, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.build().clone());
    click(&mut rig, "build-run");
    let p = panel.clone();
    wait_for(&mut rig, "the build to end", 120, move |rig| {
        p.read_with(&rig.cx, |p, _| p.status().is_some_and(|s| s.contains("failed")))
    });
    let messages = panel.read_with(&rig.cx, |p, _| p.messages().to_vec());
    let error = messages
        .iter()
        .find(|m| m.path.as_ref().is_some_and(|f| f.ends_with("src/cart.ts")))
        .unwrap_or_else(|| panic!("no message of src/cart.ts in {messages:#?}"));
    assert_eq!(error.range.map(|r| r.start.line), Some(line), "{error:?}");
    assert_eq!(error.code.as_deref(), Some("TS2322"), "{error:?}");
    let files = panel.read_with(&rig.cx, |p, _| {
        p.files().into_iter().map(|(f, errors, _)| (f.to_path_buf(), errors)).collect::<Vec<_>>()
    });
    let row = files.iter().position(|(f, _)| f.ends_with("src/cart.ts")).expect("the file row of src/cart.ts");
    // Rows: the root, then each file followed by its messages (the files above are unfolded).
    let above: usize = files[..row].iter().map(|(_, n)| 1 + n).sum();
    click(&mut rig, &format!("build-row-{}", 1 + above + 1));
    let ws = rig.ws.clone();
    rig.until("src/cart.ts at the error", move |cx| {
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| {
                let v = v.read(cx);
                v.path.ends_with("src/cart.ts") && v.state.read(cx).cursor_position().line == line
            })
        })
    });
}

#[gpui_kit::test]
#[ignore = "needs tsc"]
fn the_problems_toggle_lists_the_errors_of_files_that_are_not_open(cx: &mut TestAppContext) {
    let Some(mut rig) = broken_app(cx) else { return };
    let line = broken_line(&rig);
    let cart = rig.project().join("src/cart.ts");
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Problems, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.problems());
    assert!(!panel.read_with(&rig.cx, |p, _| p.tsc_watch()), "off by default");
    click(&mut rig, "problems-options");
    click(&mut rig, "problems-menu-5");
    let p = panel.clone();
    wait_for(&mut rig, "the setting", 10, move |rig| p.read_with(&rig.cx, |p, _| p.tsc_watch()));
    let file = cart.clone();
    wait_for(&mut rig, "the tsc error of src/cart.ts", 120, move |rig| tsc_lines(rig, &file).contains(&line));
    let saved = std::fs::read_to_string(rig.project().join(".openidea/settings.toml")).unwrap_or_default();
    assert!(saved.contains("watchProblems = true"), "a project setting:\n{saved}");

    click(&mut rig, "problems-options");
    click(&mut rig, "problems-menu-5");
    let file = cart.clone();
    wait_for(&mut rig, "the tsc errors to clear", 10, move |rig| tsc_lines(rig, &file).is_empty());
    assert!(!panel.read_with(&rig.cx, |p, _| p.tsc_watch()));
}
