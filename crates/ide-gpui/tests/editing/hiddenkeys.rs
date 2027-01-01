//! Menu shortcuts of the editor do nothing while a text field or a prompt has the focus.

use crate::common;

use common::{Rig, rig_with};
use gpui_kit::{Action as _, TestAppContext};
use ide_gpui::edit::actions::DuplicateLine;
use ide_gpui::ui::prompt::{Choice, Prompt};

fn setup(cx: &mut TestAppContext, input: Option<&str>) -> Rig {
    let mut rig = rig_with(cx, &[("a.txt", b"foo\n")]);
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| {
        let prompt = Prompt {
            title: "Drop commit?".into(),
            body: String::new(),
            input: input.map(str::to_owned),
            choices: vec![Choice::cancel()],
        };
        overlay.update(cx, |o, cx| o.ask(prompt, window, cx))
    });
    rig.cx.run_until_parked();
    rig
}

fn duplicate(rig: &mut Rig) -> String {
    rig.cx.update(|window, cx| window.dispatch_action(DuplicateLine.boxed_clone(), cx));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    view.read_with(&rig.cx, |v, cx| v.text(cx))
}

#[gpui_kit::test]
fn a_menu_shortcut_does_not_edit_the_editor_from_a_prompt(cx: &mut TestAppContext) {
    let mut rig = setup(cx, None);
    assert_eq!(duplicate(&mut rig), "foo\n");
}

#[gpui_kit::test]
fn a_menu_shortcut_does_not_edit_the_editor_from_a_text_field(cx: &mut TestAppContext) {
    let mut rig = setup(cx, Some("message"));
    assert_eq!(duplicate(&mut rig), "foo\n");
}
