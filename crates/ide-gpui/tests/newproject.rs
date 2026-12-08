//! File › New Project: a generator creates the project, which opens; a generator whose program is missing says so
//! and cannot create.

mod common;

use common::rig_with;
use gpui_kit::{Modifiers, TestAppContext};

fn click(rig: &mut common::Rig, selector: String) {
    let selector: &'static str = Box::leak(selector.into_boxed_str());
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    rig.cx.simulate_click(at, Modifiers::default());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn a_generator_creates_and_opens_the_project_and_missing_programs_are_listed(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.new_project(window, cx)));
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.new_project_dialog().cloned()).expect("the dialog");

    // A generator that needs a program this machine lacks lists it and cannot create.
    let ids: Vec<String> = dialog.read_with(&rig.cx, |d, _| d.generators.iter().map(|g| g.id.clone()).collect());
    let candidates: Vec<String> = ids
        .iter()
        .filter(|id| {
            ide_scaffold::requirements(id, &Default::default()).is_ok_and(|reqs| reqs.iter().any(|r| !r.satisfied))
        })
        .cloned()
        .collect();
    let mut listed = candidates.is_empty();
    for id in candidates {
        // The list scrolls, so a generator below its fold is selected without a click.
        rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.select_id(&id, window, cx)));
        let d = dialog.clone();
        rig.until("the requirements", |cx| d.read_with(cx, |d, _| d.requirements.is_some()));
        let Some(program) = dialog.read_with(&rig.cx, |d, _| d.missing().first().map(|r| r.program.clone())) else {
            continue;
        };
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        let selector: &'static str = Box::leak(format!("np-req-{program}").into_boxed_str());
        assert!(rig.cx.debug_bounds(selector).is_some(), "{program} is listed");
        listed = true;
        break;
    }
    assert!(listed, "a generator whose program is missing says so");

    // Empty Project: name and location, Create, and the window opens it.
    click(&mut rig, "np-gen-empty".into());
    let location = rig.dir.path().join("made");
    std::fs::create_dir_all(&location).unwrap();
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.set_name("demo", window, cx);
            d.set_location(&location.display().to_string(), window, cx);
        })
    });
    click(&mut rig, "np-create".into());
    let ws = rig.ws.clone();
    let want = location.join("demo");
    rig.until("the new project", |cx| {
        ws.read_with(cx, |w, _| {
            w.new_project_dialog().is_none() && w.project().is_some_and(|p| p.root.ends_with("made/demo"))
        })
    });
    assert!(want.is_dir());
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.project().is_some_and(|p| p.trusted)), "a created project is trusted");
}

#[gpui_kit::test]
fn the_welcome_screen_shows_the_new_project_dialog(cx: &mut TestAppContext) {
    use gpui_kit::{AppContext as _, VisualTestContext, WindowOptions};
    use ide_gpui::backend::{Backend, Dirs};
    use ide_gpui::workspace::Workspace;
    cx.executor().allow_parking();
    let dir = tempfile::Builder::new().prefix("gpui-test-").tempdir().unwrap();
    let base = dir.path().to_path_buf();
    let (handle, ws) = cx.update(|cx| {
        gpui_kit::init(cx);
        Backend::init(cx, Dirs::under(&base)).unwrap();
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| cx.new(|cx| Workspace::new(None, window, cx)))
            .unwrap()
    });
    let mut rig = common::Rig { dir, ws, cx: VisualTestContext::from_window(handle, cx) };
    click(&mut rig, "welcome-new-project".into());
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.new_project_dialog().is_some()));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("np-gen-empty").is_some(), "the generator list is on screen");
}
