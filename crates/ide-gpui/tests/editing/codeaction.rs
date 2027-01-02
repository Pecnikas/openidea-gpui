//! A quick fix chosen from the lightbulb list is applied once, as one undo step.

use crate::common;

use common::rig_fake;
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::{App, Entity, Result, SharedString, Task, TestAppContext, Window};
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

#[gpui_kit::test]
fn alt_enter_then_enter_applies_the_fix_once_and_undoes_in_one_step(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let text = |cx: &gpui_kit::VisualTestContext| view.read_with(cx, |v, cx| v.text(cx));
    rig.cx.simulate_keystrokes("alt-enter");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.until("the list", |cx| state.read_with(cx, |s, _| s.code_action_menu_state().open));
    rig.cx.simulate_keystrokes("enter");
    rig.until("the fix", |cx| text(cx) == "_let value = 1;\n");
    let end = std::time::Instant::now() + std::time::Duration::from_millis(500);
    rig.until("the time to pass", |_| std::time::Instant::now() >= end);
    assert_eq!(text(&rig.cx), "_let value = 1;\n");
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("the undo", |cx| text(cx) == "let value = 1;\n");
    let end = std::time::Instant::now() + std::time::Duration::from_millis(300);
    rig.until("the time to pass", |_| std::time::Instant::now() >= end);
    assert_eq!(text(&rig.cx), "let value = 1;\n");
}

#[gpui_kit::test]
fn the_fix_list_is_a_ui_font_row_of_the_web_height(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("alt-enter");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.until("the list", |cx| state.read_with(cx, |s, _| s.code_action_menu_state().open));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let row = rig.cx.debug_bounds("code-action-0").expect("the first row");
    assert_eq!(row.size.height, gpui_kit::px(24.));
}

#[gpui_kit::test]
fn the_fix_list_is_as_wide_as_its_longest_bold_title(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let item = |title: &str, preferred: bool| gpui_kit::component::input::CodeActionItem {
        provider_id: "t".into(),
        action: lsp_types::CodeAction { title: title.into(), is_preferred: Some(preferred), ..Default::default() },
    };
    let items = vec![item("Fix", false), item("Replace the whole expression with a constant", true)];
    state.update(&mut rig.cx, |s, cx| s.present_code_actions(items, cx));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let row = rig.cx.debug_bounds("code-action-0").expect("the first row");
    assert!(row.size.width > gpui_kit::px(250.), "{:?}", row.size.width);

    // Fewer characters can take more room.
    let (wide, narrow) = ("WWWWWWWWWWWWWWWWWWWW", "iiiiiiiiiiiiiiiiiiiiiiiiii");
    let mut width = |titles: &[&str]| {
        let items = titles.iter().map(|t| item(t, false)).collect();
        state.update(&mut rig.cx, |s, cx| s.present_code_actions(items, cx));
        rig.cx.run_until_parked();
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        rig.cx.debug_bounds("code-action-0").expect("the first row").size.width
    };
    let alone = width(&[wide]);
    assert!(width(&[wide, narrow]) >= alone, "the widest title fits");
}

#[gpui_kit::test]
fn alt_shift_enter_applies_the_preferred_fix_without_the_list(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.simulate_keystrokes("alt-shift-enter");
    rig.until("the fix", |cx| view.read_with(cx, |v, cx| v.text(cx)) == "_let value = 1;\n");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    assert!(!state.read_with(&rig.cx, |s, _| s.code_action_menu_state().open));
}

/// A provider with a fixed list, which notes the action it is asked to perform.
struct Listed {
    name: &'static str,
    /// Its actions, or why it has none.
    actions: Actions,
    performed: Rc<RefCell<Vec<String>>>,
}

impl CodeActionProvider for Listed {
    fn id(&self) -> SharedString {
        self.name.into()
    }

    fn code_actions(
        &self,
        _: Entity<EditorState>,
        _: Range<usize>,
        _: &mut Window,
        _: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        Task::ready(self.actions.clone().map_err(|why| ide_core::IdeError::unavailable(why).into()))
    }

    fn perform_code_action(
        &self,
        _: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        _: &mut Window,
        _: &mut App,
    ) -> Task<Result<()>> {
        self.performed.borrow_mut().push(format!("{}: {}", self.name, action.title));
        Task::ready(Ok(()))
    }
}

fn listed(title: &str, kind: &str, preferred: bool) -> lsp_types::CodeAction {
    let kind = Some(kind.to_owned().into());
    lsp_types::CodeAction { title: title.into(), kind, is_preferred: Some(preferred), ..Default::default() }
}

type Actions = std::result::Result<Vec<lsp_types::CodeAction>, &'static str>;

/// A tab whose actions come from a `server` and, after it, from `ours`, and what they are asked to perform.
fn listing(
    cx: &mut TestAppContext,
    server: Actions,
    ours: Actions,
) -> (common::Rig, Entity<EditorState>, Rc<RefCell<Vec<String>>>) {
    let (mut rig, _) = rig_fake(cx, &[("a.txt", b"let value = 1;\n")]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let performed = Rc::<RefCell<Vec<String>>>::default();
    state.update(&mut rig.cx, |s, _| {
        let provider = |name, actions| Rc::new(Listed { name, actions, performed: performed.clone() });
        s.lsp_mut().code_action_providers = vec![provider("server", server), provider("ours", ours)];
    });
    (rig, state, performed)
}

/// Returns what the list shows after alt-enter and what alt-enter, Enter and then alt-shift-enter perform.
fn shown_and_performed(
    cx: &mut TestAppContext,
    server: Vec<lsp_types::CodeAction>,
    ours: Vec<lsp_types::CodeAction>,
) -> (Vec<String>, Vec<String>) {
    let (mut rig, state, performed) = listing(cx, Ok(server), Ok(ours));
    rig.cx.simulate_keystrokes("alt-enter");
    rig.until("the list", |cx| state.read_with(cx, |s, _| s.code_action_menu_state().open));
    let titles = state
        .read_with(&rig.cx, |s, _| s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect());
    rig.cx.simulate_keystrokes("enter");
    rig.until("the chosen action", |_| performed.borrow().len() == 1);
    rig.cx.simulate_keystrokes("alt-shift-enter");
    rig.until("the first fix", |_| performed.borrow().len() == 2);
    let performed = performed.borrow().clone();
    (titles, performed)
}

#[gpui_kit::test]
fn a_fix_of_ours_comes_before_the_other_actions_of_the_server(cx: &mut TestAppContext) {
    let (titles, performed) = shown_and_performed(
        cx,
        vec![
            listed("Suppress", "quickfix", false),
            listed("Organize imports", "source.organizeImports", false),
            listed("Extract to local variable", "refactor.extract", false),
        ],
        vec![listed("Inject language", "refactor.rewrite", false), listed("Change to 2.0.20", "quickfix", true)],
    );
    assert_eq!(
        titles,
        ["Change to 2.0.20", "Suppress", "Organize imports", "Extract to local variable", "Inject language"]
    );
    assert_eq!(performed, ["ours: Change to 2.0.20"; 2]);
}

#[gpui_kit::test]
fn the_servers_preferred_fix_stays_first_when_ours_is_not_preferred(cx: &mut TestAppContext) {
    let (titles, performed) = shown_and_performed(
        cx,
        vec![listed("Import the class", "quickfix", true), listed("Organize imports", "source.organizeImports", false)],
        vec![listed("Ignore the problem", "quickfix", false)],
    );
    assert_eq!(titles, ["Import the class", "Ignore the problem", "Organize imports"]);
    assert_eq!(performed, ["server: Import the class"; 2]);
}

/// alt-shift-enter where nothing is a quick fix: it performs nothing and says `message`.
fn nothing_to_fix(cx: &mut TestAppContext, server: Actions, message: &str) {
    let intention = listed("Flip 'if-else'", "refactor.rewrite", true);
    let (mut rig, _, performed) = listing(cx, server, Ok(vec![intention]));
    rig.cx.simulate_keystrokes("alt-shift-enter");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("an answer", |cx| {
        !performed.borrow().is_empty() || overlay.read_with(cx, |o, _| o.log().iter().any(|n| n.text == message))
    });
    assert_eq!(*performed.borrow(), Vec::<String>::new());
}

#[gpui_kit::test]
fn an_intention_is_not_applied_as_a_quick_fix(cx: &mut TestAppContext) {
    let server = Ok(vec![listed("Organize imports", "source.organizeImports", false)]);
    nothing_to_fix(cx, server, "No quick fixes available");
}

#[gpui_kit::test]
fn without_a_quick_fix_the_error_of_a_provider_is_shown(cx: &mut TestAppContext) {
    nothing_to_fix(cx, Err("the server is still starting"), "the server is still starting");
}

/// Generate leaves its filter for the list it is about to open; a quick fix asked for before that takes none of it.
#[gpui_kit::test]
fn a_quick_fix_right_after_generate_is_a_quick_fix(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.update(|window, cx| {
        window.dispatch_action(Box::new(ide_gpui::code::lsp::GenerateCode), cx);
        window.dispatch_action(Box::new(ide_gpui::code::lsp::ApplyQuickFix), cx);
    });
    rig.until("the fix", |cx| view.read_with(cx, |v, cx| v.text(cx)) == "_let value = 1;\n");
}

/// A chosen action that cannot run says so: the editor would only close the list.
#[gpui_kit::test]
fn an_action_that_fails_says_why(cx: &mut TestAppContext) {
    let (mut rig, _) = common::rig_fake(cx, &[("refused.fk", b"let value = 1;\n")]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let file = rig.project().join("refused.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    let mut asked = None::<std::time::Instant>;
    rig.until_clocked("the list", |cx| {
        if asked.is_none_or(|t| t.elapsed() > std::time::Duration::from_secs(3)) {
            cx.simulate_keystrokes("alt-enter");
            asked = Some(std::time::Instant::now());
        }
        state.read_with(cx, |s, _| {
            let m = s.code_action_menu_state();
            m.open && m.items.iter().any(|i| i.action.title == "Refused fix")
        })
    });
    rig.cx.simulate_keystrokes("enter");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until_clocked("the reason", |cx| {
        overlay.read_with(cx, |o, _| {
            o.log().iter().any(|n| n.text.starts_with("Cannot apply \u{201c}Refused fix\u{201d}: no language server"))
        })
    });
}

/// WebStorm's intentions sit among the servers' actions and use the file's own indentation.
#[gpui_kit::test]
fn alt_enter_on_an_if_offers_the_javascript_intentions(cx: &mut TestAppContext) {
    let source = "function f(a) {\n    if (a && b) {\n        x();\n    }\n}\n";
    let mut rig = common::rig_with(cx, &[("a.ts", source.as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let file = rig.project().join("a.ts");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let caret = source.find("&&").unwrap();
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(caret..caret, cx);
        s.focus(window, cx);
    });
    rig.cx.simulate_keystrokes("alt-enter");
    let titles = |cx: &gpui_kit::VisualTestContext| -> Vec<String> {
        state.read_with(cx, |s, _| s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect())
    };
    let wanted = "Split into 2 'if' statements";
    rig.until("the intentions", |cx| titles(cx).iter().any(|t| t == wanted));
    let morgan = titles(&rig.cx).iter().filter(|t| *t == "Replace '&&' with '||'").count();
    assert_eq!(morgan, 1, "{:?}", titles(&rig.cx));
    for _ in 0..titles(&rig.cx).iter().position(|t| t == wanted).unwrap() {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    let expected = "function f(a) {\n    if (a) {\n        if (b) {\n            x();\n        }\n    }\n}\n";
    rig.until("the split", |cx| view.read_with(cx, |v, cx| v.text(cx)) == expected);
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("the undo", |cx| view.read_with(cx, |v, cx| v.text(cx)) == source);
}
