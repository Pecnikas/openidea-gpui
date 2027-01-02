//! What the editor knows of iOS projects without a language server: accessibility identifiers between a UI test and the
//! app, completion in a `Fastfile`, and the run icons of its lanes.

use crate::common;

use common::{Rig, rig_with};
use gpui_kit::component::input::EditorState;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use ide_gpui::edit::editor::DocView;

const VIEW: &str = "import SwiftUI\n\nstruct LoginView: View {\n    var body: some View {\n        Button(\"Log in\") {}\n            .accessibilityIdentifier(\"login.button\")\n    }\n}\n";
const TEST: &str = "import XCTest\n\nfinal class LoginTests: XCTestCase {\n    func testLogin() {\n        let app = XCUIApplication()\n        app.buttons[\"login.button\"].tap()\n    }\n}\n";
const FASTFILE: &str = "lane :beta do\n  sc\nend\n";

const FILES: &[(&str, &[u8])] = &[
    ("App/LoginView.swift", VIEW.as_bytes()),
    ("AppUITests/LoginTests.swift", TEST.as_bytes()),
    ("fastlane/Fastfile", FASTFILE.as_bytes()),
];

/// Opens `path` with the caret right after the first `after`.
fn open(cx: &mut TestAppContext, path: &str, after: &str) -> (Rig, Entity<DocView>, Entity<EditorState>) {
    let mut rig = rig_with(cx, FILES);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    rig.trust();
    let file = rig.project().join(path);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let view = opened(&mut rig, path);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        let text = s.text().to_string();
        let at = text.find(after).expect("the place of the caret") + after.len();
        s.set_selected_range(at..at, cx);
        s.focus(window, cx);
    });
    (rig, view, state)
}

fn opened(rig: &mut Rig, path: &str) -> Entity<DocView> {
    let ws = rig.ws.clone();
    let end = path.to_owned();
    rig.until_clocked(path, |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with(&end)))
    });
    rig.cx.run_until_parked();
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

fn labels(state: &Entity<EditorState>, cx: &VisualTestContext) -> Vec<String> {
    state.read_with(cx, |s, _| s.completion_menu_state().items.iter().map(|i| i.label.clone()).collect())
}

#[gpui_kit::test]
fn an_identifier_of_a_ui_test_leads_to_the_view_and_back(cx: &mut TestAppContext) {
    let (mut rig, ..) = open(cx, "AppUITests/LoginTests.swift", "buttons[\"login");
    rig.cx.simulate_keystrokes(common::GO_TO_DECLARATION);
    let view = opened(&mut rig, "App/LoginView.swift");
    let row = VIEW.lines().position(|l| l.contains("accessibilityIdentifier")).unwrap() as u32;
    rig.until_clocked("the modifier", |cx| view.read_with(cx, |v, cx| v.cursor(cx).line == row));
    rig.cx.simulate_keystrokes(common::GO_TO_DECLARATION);
    opened(&mut rig, "AppUITests/LoginTests.swift");
}

#[gpui_kit::test]
fn the_identifiers_of_the_app_complete_in_a_ui_test(cx: &mut TestAppContext) {
    let (mut rig, _, state) = open(cx, "AppUITests/LoginTests.swift", "buttons[\"lo");
    rig.cx.simulate_keystrokes("ctrl-space");
    rig.until_clocked("the identifier", |cx| labels(&state, cx).iter().any(|l| l == "login.button"));
}

#[gpui_kit::test]
fn actions_and_their_options_complete_in_a_fastfile(cx: &mut TestAppContext) {
    let (mut rig, view, state) = open(cx, "fastlane/Fastfile", "  sc");
    assert_eq!(view.read_with(&rig.cx, |v, _| v.language.clone()), "ruby");
    rig.cx.simulate_keystrokes("ctrl-space");
    rig.until_clocked("the actions", |cx| labels(&state, cx).iter().any(|l| l == "scan"));
    rig.cx.simulate_keystrokes("escape");
    rig.cx.simulate_input("an(dev");
    rig.cx.simulate_keystrokes("ctrl-space");
    rig.until_clocked("the options", |cx| labels(&state, cx).iter().any(|l| l == "devices"));
    assert!(!labels(&state, &rig.cx).iter().any(|l| l == "scan"), "an option stands here, and no action");
}
