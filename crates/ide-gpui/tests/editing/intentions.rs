//! The context actions of `ide_language`'s registry, from Alt+Enter to the changed text.

use crate::common;

use common::{Rig, rig_with};
use gpui_kit::component::input::EditorState;
use gpui_kit::{Entity, TestAppContext};

/// `marked` (the caret at `|`) in an editor on `name`.
fn open(cx: &mut TestAppContext, name: &str, marked: &str) -> (Rig, Entity<EditorState>) {
    let caret = marked.find('|').expect("a caret");
    let mut rig = rig_with(cx, &[(name, marked.replacen('|', "", 1).as_bytes())]);
    rig.trust();
    let state = show(&mut rig, name, caret);
    (rig, state)
}

/// The file `name` in an editor, the caret at `caret`.
fn show(rig: &mut Rig, name: &str, caret: usize) -> Entity<EditorState> {
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let file = dunce::canonicalize(rig.project()).unwrap().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(caret..caret, cx);
        s.focus(window, cx);
    });
    state
}

/// Alt+Enter, then the action called `title`.
fn run(rig: &mut Rig, state: &Entity<EditorState>, title: &str) {
    let at = |s: &EditorState| s.code_action_menu_state().items.iter().position(|i| i.action.title == title);
    rig.cx.simulate_keystrokes("alt-enter");
    // The actions wait for the host to have the text.
    rig.until_clocked(title, |cx| state.read_with(cx, |s, _| at(s).is_some()));
    for _ in 0..state.read_with(&rig.cx, |s, _| at(s)).unwrap() {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
}

fn text(rig: &Rig, state: &Entity<EditorState>) -> String {
    state.read_with(&rig.cx, |s, _| s.text().to_string())
}

#[gpui_kit::test]
fn alt_enter_sorts_the_properties_of_a_json_object(cx: &mut TestAppContext) {
    let (mut rig, state) = open(cx, "a.json", "{\n  \"b\": 1,\n  |\"a\": 2\n}\n");
    run(&mut rig, &state, "Sort properties alphabetically");
    assert_eq!(text(&rig, &state), "{\n  \"a\": 2,\n  \"b\": 1\n}\n");
    assert_eq!(state.read_with(&rig.cx, |s, _| s.cursor()), 4, "the caret goes with its property");
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" });
    assert_eq!(text(&rig, &state), "{\n  \"b\": 1,\n  \"a\": 2\n}\n");
}

#[gpui_kit::test]
fn alt_enter_on_a_number_writes_it_in_another_base(cx: &mut TestAppContext) {
    let (mut rig, state) = open(cx, "a.ts", "f(|255);\n");
    run(&mut rig, &state, "Convert to hex");
    assert_eq!(text(&rig, &state), "f(0xff);\n");
}

#[gpui_kit::test]
fn alt_enter_on_a_colour_converts_it(cx: &mut TestAppContext) {
    let (mut rig, state) = open(cx, "a.scss", "a { color: |#f00; }\n");
    run(&mut rig, &state, "Convert color to rgb()");
    assert_eq!(text(&rig, &state), "a { color: rgb(255, 0, 0); }\n");
}

/// Generate offers the table of contents, Alt+Enter does not.
#[gpui_kit::test]
fn generate_in_markdown_writes_a_table_of_contents(cx: &mut TestAppContext) {
    let (mut rig, state) = open(cx, "a.md", "# One\n|\n## Two\n");
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-n" } else { "alt-insert" });
    let listed = |s: &EditorState| s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect();
    rig.until_clocked("the entry", |cx| {
        state.read_with(cx, |s, _| -> Vec<String> { listed(s) }) == ["Table of Contents"]
    });
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state), "# One\n<!-- TOC -->\n* [One](#one)\n  * [Two](#two)\n<!-- TOC -->\n## Two\n");
}

/// Check RegExp tries the literal on a sample, and closing it writes the edited expression as one undo step.
#[gpui_kit::test]
fn check_regexp_tries_a_literal_and_writes_the_edit_back(cx: &mut TestAppContext) {
    let (mut rig, state) = open(cx, "a.js", "x = /a|b/g.test(y);\n");
    let source = "x = /ab/g.test(y);\n";
    assert_eq!(text(&rig, &state), source);
    let shown = state.clone();
    let check = rig
        .cx
        .update(|window, cx| ide_gpui::lang::web::checkregexp::open(&shown, "javascript", 5, window, cx))
        .unwrap();
    rig.cx.run_until_parked();
    rig.cx.simulate_input("xaby");
    let result = |rig: &Rig| check.read_with(&rig.cx, |c, _| c.result.clone());
    rig.cx.run_until_parked();
    let part = ide_gpui::lang::web::checkregexp::Check::Match { text: "ab".into(), whole: false };
    assert_eq!(result(&rig), Some(part));
    let field = check.read_with(&rig.cx, |c, _| c.source.clone());
    field.update_in(&mut rig.cx, |f, window, cx| f.focus(window, cx));
    rig.cx.simulate_keystrokes("end");
    rig.cx.simulate_input("+/");
    rig.cx.run_until_parked();
    assert_eq!(result(&rig), Some(ide_gpui::lang::web::checkregexp::Check::NoMatch));
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state), "x = /ab+\\//g.test(y);\n");
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" });
    assert_eq!(text(&rig, &state), source);
}

#[gpui_kit::test]
fn alt_enter_on_a_regular_expression_offers_the_check(cx: &mut TestAppContext) {
    let (mut rig, state) = open(cx, "a.ts", "x = /a|b/g;\n");
    run(&mut rig, &state, "Check RegExp");
    assert_eq!(text(&rig, &state), "x = /ab/g;\n");
    rig.cx.simulate_input("ab");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state), "x = /ab/g;\n", "the dialog has the focus");
}

/// The messages of the problems in the open file once they are `expected`.
fn marked(rig: &mut Rig, expected: &[&str]) {
    let ws = rig.ws.clone();
    let messages = |cx: &gpui_kit::VisualTestContext| {
        ws.read_with(cx, |w, cx| {
            let path = w.active_editor(cx).unwrap().read(cx).path.clone();
            w.intel().read(cx).diagnostics_for(&path).iter().map(|d| d.message.clone()).collect::<Vec<_>>()
        })
    };
    rig.until("the problems", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(400));
        messages(cx) == expected
    });
}

#[gpui_kit::test]
fn a_php_problem_is_marked_and_fixed(cx: &mut TestAppContext) {
    let (mut rig, state) = open(cx, "a.php", "<?php\narray_|push($a, $b);\n");
    marked(&mut rig, &["Only one element in 'array_push'"]);
    run(&mut rig, &state, "Replace with array append");
    assert_eq!(text(&rig, &state), "<?php\n$a[] = $b;\n");
    marked(&mut rig, &[]);
}

#[gpui_kit::test]
fn an_html_problem_is_marked_and_fixed(cx: &mut TestAppContext) {
    let (mut rig, state) = open(cx, "a.html", "<p><im|g src=\"a.png\"></p>\n");
    marked(&mut rig, &["Missing required 'alt' attribute"]);
    run(&mut rig, &state, "Insert required attribute 'alt'");
    assert_eq!(text(&rig, &state), "<p><img src=\"a.png\" alt=\"\"></p>\n");
    marked(&mut rig, &[]);
}

#[gpui_kit::test]
fn an_alias_of_what_it_is_in_is_marked(cx: &mut TestAppContext) {
    let (mut rig, _state) = open(cx, "a.yaml", "a: &a|\n  b: *a\n");
    marked(&mut rig, &["Alias can't be recursive"]);
}

/// Without a mark the fix is still a context action; a level in the profile marks the code.
#[gpui_kit::test]
fn a_silent_inspection_offers_its_fix_and_a_level_marks_it(cx: &mut TestAppContext) {
    let (mut rig, state) = open(cx, "a.ts", "const a = { b|: b };\n");
    marked(&mut rig, &[]);
    run(&mut rig, &state, "Replace with shorthand property");
    assert_eq!(text(&rig, &state), "const a = { b };\n");
    run(&mut rig, &state, "Expand shorthand property");
    assert_eq!(text(&rig, &state), "const a = { b: b };\n");
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|_, cx| {
        let set = backend.call(cx, |host, w| async move {
            let on = r#"{"builtin:js-shorthand-object-property":{"severity":"warning"}}"#;
            let global = ide_workspace::SettingsScope::Global;
            ide_host::ops::project::settings_set(&host, &w, global, "inspections.default".into(), on.into()).map(drop)
        });
        set.detach()
    });
    marked(&mut rig, &["Property can be replaced with shorthand"]);
}

#[gpui_kit::test]
fn alt_enter_converts_python_code(cx: &mut TestAppContext) {
    let (mut rig, state) = open(cx, "a.py", "x = [i |for i in y]\n");
    run(&mut rig, &state, "Convert list comprehension to for loop");
    assert_eq!(text(&rig, &state), "x = []\nfor i in y:\n    x.append(i)\n");
}

#[gpui_kit::test]
fn alt_enter_copies_the_content_of_a_python_string(cx: &mut TestAppContext) {
    let source = "x = 'a\\tb|'\n";
    let (mut rig, state) = open(cx, "a.py", source);
    run(&mut rig, &state, "Copy string literal content to clipboard");
    let copied = rig.cx.update(|_, cx| cx.read_from_clipboard()).and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some("a\tb"));
    assert_eq!(text(&rig, &state), source.replace('|', ""));
}

/// Converts `total` of `shop.py`, whose one usage is `usage` in another file, and gives both files.
fn convert_to_property(cx: &mut TestAppContext, usage: &str) -> (Rig, String, String) {
    let shop = "class Order:\n    def total(self):  # //refs use.py:1:6\n        return 1\n";
    let code = format!("from shop import order\norder.{usage}\n");
    let files: &[(&str, &[u8])] = &[("shop.py", shop.as_bytes()), ("use.py", code.as_bytes())];
    let (mut rig, _) = common::rig_fake_with(cx, files, common::fake_python);
    let state = show(&mut rig, "shop.py", shop.find("total").unwrap());
    let use_file = rig.project().join("use.py");
    run(&mut rig, &state, "Convert method to property");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the change or why not", |cx| {
        overlay.read_with(cx, |o, _| o.notice().is_some()) || state.read_with(cx, |s, _| *s.text() != shop)
    });
    let written = || std::fs::read_to_string(&use_file).unwrap();
    if state.read_with(&rig.cx, |s, _| *s.text() != shop) {
        rig.until("the other file", |_| written() != code);
    }
    let shown = text(&rig, &state);
    (rig, shown, written())
}

#[gpui_kit::test]
fn a_python_method_becomes_a_property_with_its_calls(cx: &mut TestAppContext) {
    let (_rig, shop, code) = convert_to_property(cx, "total()");
    assert!(shop.starts_with("class Order:\n    @property\n    def total(self):"), "{shop}");
    assert_eq!(code, "from shop import order\norder.total\n");
}

#[gpui_kit::test]
fn a_python_method_that_is_passed_around_stays_one(cx: &mut TestAppContext) {
    let (rig, shop, code) = convert_to_property(cx, "total");
    assert!(shop.starts_with("class Order:\n    def total(self):"), "{shop}");
    assert_eq!(code, "from shop import order\norder.total\n");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let why = overlay.read_with(&rig.cx, |o, _| o.notice().unwrap().1.clone());
    assert!(why.contains("'total'") && why.contains("use.py:2"), "{why}");
}
