//! Customize Main Toolbar: dragging an entry reorders the title bar; Restore Defaults brings back the original order.

use crate::common;

use common::{Rig, rig};
use gpui_kit::{Modifiers, MouseButton, TestAppContext};
use ide_gpui::shell::toolbar;

fn click(rig: &mut Rig, selector: &'static str) {
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}"));
    rig.cx.simulate_click(at.center(), Modifiers::default());
    rig.cx.run_until_parked();
}

fn open_dialog(rig: &mut Rig) {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.customize_main_toolbar(window, cx)));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("customize-toolbar").is_some(), "the dialog is open");
}

fn right_zone(rig: &mut Rig) -> Vec<String> {
    rig.cx.update(|_, cx| {
        let saved = cx.global::<ide_gpui::ui::theme::Setting>().main_toolbar.clone();
        toolbar::layout(saved.as_ref()).right
    })
}

fn drag(rig: &mut Rig, from: &'static str, to: &'static str) {
    let a = rig.cx.debug_bounds(from).unwrap_or_else(|| panic!("{from}")).center();
    let b = rig.cx.debug_bounds(to).unwrap_or_else(|| panic!("{to}"));
    let b = gpui_kit::point(b.center().x, b.top() + gpui_kit::px(2.));
    rig.cx.simulate_mouse_down(a, MouseButton::Left, Modifiers::none());
    rig.cx.simulate_mouse_move(
        a + gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(8.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    rig.cx.simulate_mouse_move(b, MouseButton::Left, Modifiers::none());
    rig.cx.simulate_mouse_up(b, MouseButton::Left, Modifiers::none());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn dragging_an_entry_moves_it_in_the_toolbar_and_restore_defaults_brings_back_the_order(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let default = right_zone(&mut rig);
    assert_eq!(default, [toolbar::BUILD, toolbar::RUN, toolbar::SEARCH]);

    open_dialog(&mut rig);
    // Build Project (right, first) dropped on Search Everywhere (right, third): it goes before it.
    drag(&mut rig, "toolbar-entry-2-0", "toolbar-entry-2-2");
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.toolbar_dialog()).expect("the dialog");
    let order = dialog.read_with(&rig.cx, |d, _| d.layout().right.clone());
    assert_eq!(order, [toolbar::RUN, toolbar::BUILD, toolbar::SEARCH]);
    // Project Widget (left) dropped at the end of the center group.
    drag(&mut rig, "toolbar-entry-0-0", "toolbar-group-end-1");
    let center = dialog.read_with(&rig.cx, |d, _| d.layout().center.clone());
    assert_eq!(center, [toolbar::PROJECT]);
    click(&mut rig, "toolbar-ok");
    rig.cx.run_until_parked();
    assert_eq!(right_zone(&mut rig), [toolbar::RUN, toolbar::BUILD, toolbar::SEARCH], "the title bar follows");
    let ws = rig.ws.clone();
    rig.until("the stored layout", |cx| {
        ws.read_with(cx, |w, _| ide_host::ops::project::settings_get_global(&w.backend().host).appearance.main_toolbar)
            .is_some_and(|t| t.right.first().map(String::as_str) == Some(toolbar::RUN))
    });

    open_dialog(&mut rig);
    click(&mut rig, "toolbar-restore");
    click(&mut rig, "toolbar-ok");
    rig.cx.run_until_parked();
    assert_eq!(right_zone(&mut rig), default);
}

#[gpui_kit::test]
fn entries_can_be_removed_and_added_back(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    open_dialog(&mut rig);
    click(&mut rig, "toolbar-entry-0-1");
    click(&mut rig, "toolbar-remove");
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.toolbar_dialog()).expect("the dialog");
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.layout().left.clone()), [toolbar::PROJECT]);
    click(&mut rig, "toolbar-add");
    click(&mut rig, "toolbar-add-0");
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.layout().left.clone()), [toolbar::PROJECT, toolbar::VCS]);
    click(&mut rig, "toolbar-cancel");
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("customize-toolbar").is_none());
}

#[gpui_kit::test]
fn the_keyboard_selects_moves_removes_and_adds_entries(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    open_dialog(&mut rig);
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.toolbar_dialog()).expect("the dialog");
    let left = |rig: &Rig| dialog.read_with(&rig.cx, |d, _| d.layout().left.clone());
    rig.cx.simulate_keystrokes("alt-down");
    assert_eq!(left(&rig), [toolbar::VCS, toolbar::PROJECT]);
    rig.cx.simulate_keystrokes("up alt-down");
    assert_eq!(left(&rig), [toolbar::PROJECT, toolbar::VCS]);
    rig.cx.simulate_keystrokes("delete");
    assert_eq!(left(&rig), [toolbar::PROJECT]);
    rig.cx.simulate_keystrokes("cmd-n escape");
    assert!(rig.cx.debug_bounds("customize-toolbar").is_some(), "Escape closes the list, not the dialog");
    assert_eq!(left(&rig).len(), 1);
    rig.cx.simulate_keystrokes("cmd-n enter");
    assert_eq!(left(&rig).len(), 2);
}

#[gpui_kit::test]
fn a_separator_is_a_line_between_two_entries(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    assert!(rig.cx.debug_bounds("title-separator").is_none());
    open_dialog(&mut rig);
    click(&mut rig, "toolbar-entry-2-1");
    click(&mut rig, "toolbar-separator");
    click(&mut rig, "toolbar-ok");
    assert_eq!(right_zone(&mut rig), [toolbar::BUILD, toolbar::RUN, "separator:1", toolbar::SEARCH]);
    let line = rig.cx.debug_bounds("title-separator").expect("the line");
    let build = rig.cx.debug_bounds("title-build").expect("Build Project");
    assert!(line.left() > build.right() && line.right() < rig.cx.debug_bounds("title-gear").unwrap().left());
}
