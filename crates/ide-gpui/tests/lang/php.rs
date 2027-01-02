//! PHP in the editor.

use crate::common;

use common::{rig_fake_with, rig_with, toml_str};
use gpui_kit::TestAppContext;

#[gpui_kit::test]
fn alt_enter_on_a_string_replaces_its_quotes(cx: &mut TestAppContext) {
    let source = "<?php\n$a = 'say \"hi\"';\n";
    let mut rig = rig_with(cx, &[("a.php", source.as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    rig.trust();
    let file = dunce::canonicalize(rig.project()).unwrap().join("a.php");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let caret = source.find("hi").unwrap() + 1;
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(caret..caret, cx);
        s.focus(window, cx);
    });
    rig.cx.simulate_keystrokes("alt-enter");
    let titles = |s: &gpui_kit::component::input::EditorState| -> Vec<String> {
        s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect()
    };
    let s = state.clone();
    rig.until("the intention", |cx| s.read_with(cx, |s, _| titles(s).iter().any(|t| t == "Replace quotes")));
    for _ in 0..state.read_with(&rig.cx, |s, _| titles(s).iter().position(|t| t == "Replace quotes")).unwrap() {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    let (text, cursor) = state.read_with(&rig.cx, |s, _| (s.text().to_string(), s.cursor()));
    assert_eq!(text, "<?php\n$a = \"say \\\"hi\\\"\";\n");
    assert_eq!(&text[cursor..=cursor], "i", "the caret stays in front of the same character");
}

#[gpui_kit::test]
fn the_keywords_no_server_lists_are_completed_where_they_fit(cx: &mut TestAppContext) {
    let source = "<?php\ntry { a(); } \n";
    let mut rig = rig_with(cx, &[("a.php", source.as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let file = dunce::canonicalize(rig.project()).unwrap().join("a.php");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let caret = source.len() - 1;
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(caret..caret, cx);
        s.focus(window, cx);
    });
    rig.cx.simulate_input("fin");
    let s = state.clone();
    rig.until_clocked("finally", move |cx| {
        s.read_with(cx, |s, _| {
            let menu = s.completion_menu_state();
            menu.open && menu.items.iter().any(|i| i.label == "finally")
        })
    });
}

/// Phoxite and the other servers answer nothing on the tag.
#[gpui_kit::test]
fn go_to_declaration_on_inherit_doc_goes_to_the_super_method(cx: &mut TestAppContext) {
    let source = concat!(
        "<?php\nclass Base\n{\n    /** Runs. */\n    public function run(): void {}\n}\n\n",
        "class Derived extends Base\n{\n    /** {@inheritDoc} */\n    public function run(): void {}\n}\n",
    );
    let (mut rig, _) = rig_fake_with(cx, &[("a.php", source.as_bytes())], |root| {
        let fake = toml_str(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/common/fake_ls.py"));
        std::fs::create_dir_all(root.join(".openidea")).unwrap();
        let server = format!("[languageServers.intelephense]\ncommand = \"python3\"\nargs = [{fake}]\n");
        std::fs::write(root.join(".openidea/settings.toml"), server).unwrap();
    });
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let file = dunce::canonicalize(rig.project()).unwrap().join("a.php");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let caret = source.find("inheritDoc").unwrap() + 2;
    let mut asked = std::time::Instant::now() - std::time::Duration::from_secs(60);
    let base = source.find("run").unwrap();
    rig.until("the super method", |cx| {
        // The server may not have started yet.
        if asked.elapsed() > std::time::Duration::from_secs(2) {
            state.update_in(cx, |s, window, cx| {
                s.set_selected_range(caret..caret, cx);
                s.focus(window, cx);
            });
            cx.simulate_keystrokes("cmd-b");
            asked = std::time::Instant::now();
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(20));
        state.read_with(cx, |s, _| s.cursor() == base)
    });
}
