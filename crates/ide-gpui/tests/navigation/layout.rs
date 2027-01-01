//! Dragged sizes survive hiding a tool window; the branch popup closes the way popups do.

use crate::common;

use common::{Rig, rig};
use gpui_kit::{MouseButton, MouseDownEvent, TestAppContext, point, px};
use ide_gpui::shell::workspace::ToolId;

fn size_of(rig: &Rig, bottom: bool, index: usize) -> f32 {
    rig.ws.read_with(&rig.cx, |w, cx| {
        let (side, below) = w.splits();
        f32::from(if bottom { below } else { side }.read(cx).sizes()[index])
    })
}

fn drag(rig: &mut Rig, bottom: bool, index: usize, size: f32) {
    let state = rig.ws.read_with(&rig.cx, |w, _| if bottom { w.splits().1.clone() } else { w.splits().0.clone() });
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.resize_panel(index, px(size), window, cx)));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn the_bottom_and_side_sizes_are_kept_while_hidden(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Terminal, cx)));
    rig.cx.run_until_parked();
    assert!((size_of(&rig, true, 1) - 220.).abs() < 1., "default height {}", size_of(&rig, true, 1));
    drag(&mut rig, true, 1, 400.);
    drag(&mut rig, false, 0, 340.);
    assert!((size_of(&rig, true, 1) - 400.).abs() < 1.);
    assert!((size_of(&rig, false, 0) - 340.).abs() < 1.);

    for tool in [ToolId::Terminal, ToolId::Project] {
        rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.toggle_tool(tool, cx)));
        rig.cx.run_until_parked();
        rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.toggle_tool(tool, cx)));
        rig.cx.run_until_parked();
    }
    assert!((size_of(&rig, true, 1) - 400.).abs() < 1., "height after hide/show {}", size_of(&rig, true, 1));
    assert!((size_of(&rig, false, 0) - 340.).abs() < 1., "width after hide/show {}", size_of(&rig, false, 0));
}

fn git(rig: &Rig, args: &[&str]) {
    common::git_cli(&rig.project(), args);
}

#[gpui_kit::test]
fn the_branch_popup_closes_on_escape_and_on_a_click_outside(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    std::fs::write(rig.project().join("a.txt"), "a\n").unwrap();
    git(&rig, &["init", "-q"]);
    git(&rig, &["add", "."]);
    git(&rig, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "first"]);
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.git_bar().clone());
    let b = bar.clone();
    rig.until("the repository", |cx| b.read_with(cx, |b, cx| b.git().read(cx).branch_name().is_some()));
    rig.cx.run_until_parked();

    rig.cx.update(|_, cx| bar.update(cx, |b, cx| b.toggle(cx)));
    rig.cx.run_until_parked();
    assert!(bar.read_with(&rig.cx, |b, _| b.is_open()));
    rig.cx.simulate_keystrokes("escape");
    assert!(!bar.read_with(&rig.cx, |b, _| b.is_open()), "escape closes it");

    rig.cx.update(|_, cx| bar.update(cx, |b, cx| b.toggle(cx)));
    rig.cx.run_until_parked();
    rig.cx.simulate_event(MouseDownEvent {
        position: point(px(900.), px(600.)),
        button: MouseButton::Left,
        modifiers: Default::default(),
        click_count: 1,
        first_mouse: false,
    });
    assert!(!bar.read_with(&rig.cx, |b, _| b.is_open()), "a click outside closes it");
}

#[gpui_kit::test]
fn a_drag_where_the_gaps_meet_resizes_both_tool_windows(cx: &mut TestAppContext) {
    use gpui_kit::Modifiers;
    let mut rig = rig(cx);
    assert!(rig.cx.debug_bounds("resize-corner-left").is_none(), "no corner without a bottom tool window");
    rig.cx.update(|_, cx| {
        rig.ws.update(cx, |w, cx| {
            w.show_tool(ToolId::Terminal, cx);
            w.show_tool(ToolId::Database, cx);
        })
    });
    for _ in 0..3 {
        rig.cx.run_until_parked();
        rig.cx.update(|window, _| window.refresh());
    }
    let sizes = |rig: &Rig| [size_of(rig, false, 0), size_of(rig, false, 2), size_of(rig, true, 1)];
    let mut drag = |corner: &'static str, dx: f32, dy: f32| {
        let before = sizes(&rig);
        let from = rig.cx.debug_bounds(corner).unwrap_or_else(|| panic!("{corner} is not shown")).center();
        let to = from + point(px(dx), px(dy));
        rig.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
        rig.cx.simulate_mouse_move(from + point(px(dx / 2.), px(dy / 2.)), MouseButton::Left, Modifiers::default());
        rig.cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
        rig.cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
        rig.cx.run_until_parked();
        let after = sizes(&rig);
        [0, 1, 2].map(|i| (after[i] - before[i]).round())
    };
    assert_eq!(drag("resize-corner-left", 40., -30.), [40., 0., 30.]);
    assert_eq!(drag("resize-corner-right", -24., 20.), [0., 24., -20.]);
}
