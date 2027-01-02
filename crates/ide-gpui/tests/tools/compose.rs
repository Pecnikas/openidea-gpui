//! Docker Compose files in the editor: Go to Declaration of a service reference, completion of the declared names,
//! and the Compose Up gutter icons, through a real host in a temporary project.

use crate::common;

use common::Rig;
use gpui_kit::component::input::{EditorState, Position};
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use ide_gpui::edit::editor::DocView;
use ide_gpui::edit::paint::decor::MarkKind;
use std::time::Duration;

const COMPOSE: &[u8] = b"services:
  web:
    image: nginx
    depends_on:
      - db
      -\x20
  db:
    image: postgres
  cache:
    image: redis
";

/// The editor's timers run on the test clock.
fn settle(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.update(|window, _| window.refresh());
}

fn open_at(rig: &mut Rig, at: Position) -> (Entity<DocView>, Entity<EditorState>) {
    let file = rig.project().join("docker-compose.yml");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(at, window, cx);
    });
    (view, state)
}

fn caret_line(state: &Entity<EditorState>, cx: &VisualTestContext) -> u32 {
    state.read_with(cx, |s, _| ide_gpui::code::lsp::pos_at(s.text(), s.cursor()).line)
}

#[gpui_kit::test]
fn a_service_reference_goes_to_its_declaration_and_completes_from_the_services(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("docker-compose.yml", COMPOSE)]);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));

    let (_, state) = open_at(&mut rig, Position::new(4, 9));
    rig.cx.dispatch_action(gpui_kit::component::input::GoToDefinition);
    let s = state.clone();
    rig.until("the `db:` line", move |cx| {
        settle(cx);
        caret_line(&s, cx) == 6
    });

    // A new `depends_on` item offers the other services.
    state.update_in(&mut rig.cx, |s, window, cx| s.set_cursor_position(Position::new(5, 8), window, cx));
    rig.cx.simulate_keystrokes("c");
    let s = state.clone();
    rig.until("cache in the list", move |cx| {
        settle(cx);
        s.read_with(cx, |s, _| s.completion_menu_state().items.iter().any(|i| i.label == "cache"))
    });
    rig.cx.simulate_keystrokes("enter");
    let s = state.clone();
    rig.until("the inserted name", move |cx| s.read_with(cx, |s, _| s.text().to_string().contains("      - cache\n")));
}

#[gpui_kit::test]
fn the_gutter_runs_every_service_or_one(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("docker-compose.yml", COMPOSE)]);
    rig.trust();
    let (view, _) = open_at(&mut rig, Position::new(0, 0));
    rig.until("the run icons", |cx| {
        settle(cx);
        view.read_with(cx, |v, _| v.decor.marks.nth(8, 0).is_some())
    });
    let title = |row: u32, rig: &Rig| {
        view.read_with(&rig.cx, |v, _| match v.decor.marks.nth(row, 0).map(|m| m.kind) {
            Some(MarkKind::Run(t)) => Some(ide_gpui::exec::targets::title(&t)),
            _ => None,
        })
    };
    assert_eq!(title(0, &rig).as_deref(), Some("Compose Up (All Services)"));
    assert_eq!(title(1, &rig).as_deref(), Some("Compose Up 'web'"));
    assert_eq!(title(6, &rig).as_deref(), Some("Compose Up 'db'"));
    assert_eq!(title(8, &rig).as_deref(), Some("Compose Up 'cache'"));
    assert_eq!(title(2, &rig), None, "no icon on a service's keys");
}
