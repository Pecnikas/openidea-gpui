//! The Hierarchy tool window: type and call hierarchy through the fake language server.

use crate::common;

use common::{Rig, rig_fake, rig_with};
use gpui_kit::component::input::Position;
use gpui_kit::{Modifiers, TestAppContext};

const SOURCE: &[u8] = b"class Base\nclass Child < Base\nfn helper()\nfn caller()\n  helper()\n";

fn wait(rig: &mut Rig, what: &str, mut done: impl FnMut(&mut gpui_kit::VisualTestContext) -> bool) {
    rig.until_clocked(what, |cx| {
        cx.update(|window, _| window.refresh());
        done(cx)
    });
}

#[gpui_kit::test]
fn ctrl_h_and_ctrl_alt_h_fill_the_window_and_a_click_opens_the_hit(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", SOURCE)]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    wait(&mut rig, "the outline", |cx| view.read_with(cx, |v, _| v.decor.outline.len() == 4));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = |rig: &mut Rig, row: u32| {
        state.update_in(&mut rig.cx, |s, window, cx| {
            s.focus(window, cx);
            s.set_cursor_position(Position::new(row, 0), window, cx);
        });
        rig.cx.run_until_parked();
    };
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.hierarchy());
    let rows = |rig: &mut Rig| rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.rows(cx)));

    at(&mut rig, 0);
    rig.cx.simulate_keystrokes("ctrl-h");
    wait(&mut rig, "the subtypes", |cx| cx.update(|_, cx| panel.update(cx, |p, cx| p.rows(cx).len() == 2)));
    assert_eq!(rows(&mut rig), ["Base", "Child"]);

    at(&mut rig, 2);
    rig.cx.simulate_keystrokes("ctrl-alt-h");
    wait(&mut rig, "the callers", |cx| cx.update(|_, cx| panel.update(cx, |p, cx| p.rows(cx).len() == 2)));
    assert_eq!(rows(&mut rig), ["helper", "caller"]);
    assert!(rig.cx.debug_bounds("stripe-Hierarchy").is_some(), "the right stripe shows the button once used");

    at(&mut rig, 0);
    let row = rig.cx.debug_bounds("hierarchy-row-caller").expect("the caller row").center();
    rig.cx.simulate_click(row, Modifiers::default());
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.cursor(cx).line), 4, "the call site opens");
}

#[gpui_kit::test]
fn the_rows_stay_on_their_code_while_the_file_is_edited(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", SOURCE)]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    wait(&mut rig, "the outline", |cx| view.read_with(cx, |v, _| v.decor.outline.len() == 4));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(Position::new(2, 0), window, cx);
    });
    rig.cx.run_until_parked();
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.hierarchy());
    let callers = |cx: &mut gpui_kit::VisualTestContext| {
        cx.update(|_, cx| panel.update(cx, |p, cx| p.rows(cx) == ["helper", "caller"]))
    };
    rig.cx.simulate_keystrokes("ctrl-alt-h");
    wait(&mut rig, "the callers", callers);

    state.update_in(&mut rig.cx, |s, window, cx| {
        s.edit_atomic(&[(0..0, "one\ntwo\n".to_owned())], &[(0..0, false)], window, cx)
    });
    rig.cx.run_until_parked();
    let row = rig.cx.debug_bounds("hierarchy-row-caller").expect("the caller row").center();
    rig.cx.simulate_click(row, Modifiers::default());
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.cursor(cx).line), 6, "the call site moved down");
    panel.update_in(&mut rig.cx, |p, window, cx| p.refresh(window, cx));
    wait(&mut rig, "the callers of the same function", callers);
}

const FAMILY: &[u8] = b"class Base\n  fn run()\nclass Zed < Base\n  fn run()\nclass Alpha < Base\n  fn other()\n";

#[gpui_kit::test]
fn the_method_hierarchy_marks_the_classes_and_a_level_can_be_sorted_and_scoped(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", FAMILY)]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    wait(&mut rig, "the outline", |cx| view.read_with(cx, |v, _| v.decor.outline.len() == 6));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(Position::new(1, 5), window, cx);
    });
    rig.cx.run_until_parked();
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.hierarchy());
    rig.cx.simulate_keystrokes("ctrl-shift-h");
    let want = [("Base", "defines run"), ("Zed", "defines run"), ("Alpha", "inherits run")]
        .map(|(name, mark)| (name.to_owned(), Some(mark.to_owned())));
    wait(&mut rig, "the marked classes", |cx| cx.update(|_, cx| panel.update(cx, |p, cx| p.marks(cx) == want)));

    let rows = |rig: &mut Rig| rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.rows(cx)));
    let click = |rig: &mut Rig, id: &'static str| {
        let at = rig.cx.debug_bounds(id).unwrap_or_else(|| panic!("{id}")).center();
        rig.cx.simulate_click(at, Modifiers::default());
        rig.cx.run_until_parked();
    };
    click(&mut rig, "hierarchy-sort");
    assert_eq!(rows(&mut rig), ["Base", "Alpha", "Zed"]);

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_scope("Tests".into(), cx)));
    assert_eq!(rows(&mut rig), ["Base"], "no test file among them");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_scope("Current File".into(), cx)));
    assert_eq!(rows(&mut rig), ["Base", "Alpha", "Zed"]);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_scope("removed from the settings".into(), cx)));
    assert_eq!(rows(&mut rig).len(), 3, "a scope that is gone hides nothing");
}

#[gpui_kit::test]
fn a_class_of_an_installed_python_package_shows_its_subclasses_and_bases(cx: &mut TestAppContext) {
    const LIB: &str = ".venv/lib/python3.13";
    let models = format!("{LIB}/site-packages/core/models.py");
    let vendor = format!("{LIB}/site-packages/vendor/chat.py");
    let abc = format!("{LIB}/abc.py");
    let mut rig = rig_with(
        cx,
        &[
            (&models, b"from abc import ABC\n\nclass Chat(ABC):\n    pass\n"),
            (&vendor, b"from core.models import Chat\n\nclass Vendor(Chat):\n    pass\n"),
            (&abc, b"class ABC:\n    pass\n"),
            (".venv/bin/python", b""),
            (".venv/Scripts/python.exe", b""),
            (".venv/pyvenv.cfg", b"home = /nowhere\n"),
            ("other.py", b"class Chat:\n    pass\nclass Unrelated(Chat):\n    pass\n"),
        ],
    );
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.hierarchy());
    let file = rig.project().join(&models);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    wait(&mut rig, "the text", |cx| state.read_with(cx, |s, _| s.text().len() > 0));
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(Position::new(2, 8), window, cx);
    });
    rig.cx.run_until_parked();

    rig.cx.simulate_keystrokes("ctrl-h");
    wait(&mut rig, "the subtypes", |cx| cx.update(|_, cx| panel.update(cx, |p, cx| p.rows(cx) == ["Chat", "Vendor"])));

    let up = rig.cx.debug_bounds("hierarchy-up").expect("the Supertypes button").center();
    rig.cx.simulate_click(up, Modifiers::default());
    wait(&mut rig, "the supertypes", |cx| cx.update(|_, cx| panel.update(cx, |p, cx| p.rows(cx) == ["Chat", "ABC"])));
}

/// The servers without a type hierarchy still know the class a parameter's annotation names.
#[gpui_kit::test]
fn an_annotation_shows_the_hierarchy_of_the_class_it_names(cx: &mut TestAppContext) {
    let source = b"class Base:\n    pass\nclass Child(Base):\n    pass\ndef f(x: Child):  # //def 2:6\n    pass\n";
    let (mut rig, _) = common::rig_fake_with(cx, &[("app.py", source)], common::fake_python);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.hierarchy());
    let file = rig.project().join("app.py");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    wait(&mut rig, "the text", |cx| state.read_with(cx, |s, _| s.text().len() > 0));
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(Position::new(4, 10), window, cx);
    });
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("ctrl-h");
    wait(&mut rig, "the subtypes", |cx| cx.update(|_, cx| panel.update(cx, |p, cx| p.rows(cx) == ["Child"])));
    let up = rig.cx.debug_bounds("hierarchy-up").expect("the Supertypes button").center();
    rig.cx.simulate_click(up, Modifiers::default());
    wait(&mut rig, "the supertypes", |cx| cx.update(|_, cx| panel.update(cx, |p, cx| p.rows(cx) == ["Child", "Base"])));
}

/// On a call, the hierarchy is the called method's, not that of the method around the caret.
#[gpui_kit::test]
fn the_method_hierarchy_follows_the_call_at_the_caret(cx: &mut TestAppContext) {
    let source =
        b"class Base\n  fn run()\nclass Zed < Base\n  fn run()\nclass Other\n  fn walk()\n    run() //def 1:5\n";
    let (mut rig, _) = rig_fake(cx, &[("a.fk", source)]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    wait(&mut rig, "the outline", |cx| view.read_with(cx, |v, _| v.decor.outline.len() == 6));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(Position::new(6, 5), window, cx);
    });
    rig.cx.run_until_parked();
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.hierarchy());
    rig.cx.simulate_keystrokes("ctrl-shift-h");
    let want =
        [("Base", "defines run"), ("Zed", "defines run")].map(|(name, mark)| (name.to_owned(), Some(mark.to_owned())));
    wait(&mut rig, "the classes with run", |cx| cx.update(|_, cx| panel.update(cx, |p, cx| p.marks(cx) == want)));
}

#[gpui_kit::test]
fn expand_all_loads_every_level_and_collapse_all_closes_them(cx: &mut TestAppContext) {
    let source = b"class Base\nclass One < Base\nclass Two < One\nclass Three < Two\nclass Other < Base\n";
    let (mut rig, _) = rig_fake(cx, &[("a.fk", source)]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    wait(&mut rig, "the outline", |cx| view.read_with(cx, |v, _| v.decor.outline.len() == 5));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.run_until_parked();
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.hierarchy());
    rig.cx.simulate_keystrokes("ctrl-h");
    wait(&mut rig, "the subtypes", |cx| cx.update(|_, cx| panel.update(cx, |p, cx| p.rows(cx).len() == 3)));

    let click = |rig: &mut Rig, id: &'static str| {
        let at = rig.cx.debug_bounds(id).unwrap_or_else(|| panic!("{id}")).center();
        rig.cx.simulate_click(at, Modifiers::default());
    };
    click(&mut rig, "hierarchy-expand");
    let want = ["Base", "One", "Two", "Three", "Other"];
    wait(&mut rig, "every level", |cx| cx.update(|_, cx| panel.update(cx, |p, cx| p.rows(cx) == want)));
    click(&mut rig, "hierarchy-collapse");
    wait(&mut rig, "the root alone", |cx| cx.update(|_, cx| panel.update(cx, |p, cx| p.rows(cx) == ["Base"])));
}

#[gpui_kit::test]
fn type_hierarchy_opens_only_with_a_type_and_works_on_a_file_of_the_project_view(cx: &mut TestAppContext) {
    use ide_gpui::shell::workspace::ToolId;
    let (mut rig, _) =
        rig_fake(cx, &[("a.fk", SOURCE), ("b.fk", b"class Other\nclass Below < Other\n"), ("c.txt", b"x\n")]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let text = rig.project().join("c.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(text, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let state =
        rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap().read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.simulate_keystrokes("ctrl-h");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    wait(&mut rig, "the note", |cx| {
        overlay.read_with(cx, |o, _| o.log().iter().any(|e| e.text.starts_with("No type at the caret")))
    });
    let open = |rig: &Rig| {
        let (left, right, ..) = rig.ws.read_with(&rig.cx, |w, _| w.open_tools());
        [left, right].contains(&Some(ToolId::Hierarchy))
    };
    assert!(!open(&rig) && rig.cx.debug_bounds("stripe-Hierarchy").is_none(), "the window stays closed");

    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let file = rig.project().join("b.fk");
    rig.cx.update(|window, cx| {
        tree.update(cx, |t, cx| {
            t.select(file, cx);
            let focus = gpui_kit::Focusable::focus_handle(t, cx);
            window.focus(&focus, cx);
        })
    });
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("ctrl-h");
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.hierarchy());
    let rows = |cx: &mut gpui_kit::VisualTestContext| cx.update(|_, cx| panel.update(cx, |p, cx| p.rows(cx)));
    wait(&mut rig, "the subtypes", |cx| rows(cx).len() == 2);
    assert_eq!(rows(&mut rig.cx), ["Other", "Below"]);
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.refresh(window, cx)));
    assert!(rows(&mut rig.cx).is_empty());
    wait(&mut rig, "the subtypes again", |cx| rows(cx).len() == 2);
}
