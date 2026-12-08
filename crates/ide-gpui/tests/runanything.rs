//! Run Anything: Enter runs the line that was typed, not a history row that merely resembles it.

mod common;

use common::rig_with;
use gpui_kit::TestAppContext;

#[gpui_kit::test]
fn a_typed_line_is_not_replaced_by_a_similar_history_row(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"a")]);
    rig.trust();
    let (data, root) =
        rig.ws.read_with(&rig.cx, |w, _| (w.backend().dirs.data.clone(), w.project().unwrap().root.clone()));
    let file = ide_gpui::runany::history_file(&data, &root);
    ide_gpui::runany::push_history(&file, "git push --force origin main");
    let chooser = rig.ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.run_anything(window, cx)));
    rig.cx.update(|window, cx| chooser.update(cx, |c, cx| c.set_query("git push", window, cx)));
    assert!(chooser.read_with(&rig.cx, |c, _| c.labels().iter().any(|l| l.contains("--force"))));
    assert_eq!(chooser.read_with(&rig.cx, |c, _| c.selected_label().map(str::to_owned)), None);
}

#[gpui_kit::test]
fn a_row_named_exactly_like_the_typed_line_is_preselected(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"a")]);
    rig.trust();
    let (data, root) =
        rig.ws.read_with(&rig.cx, |w, _| (w.backend().dirs.data.clone(), w.project().unwrap().root.clone()));
    let file = ide_gpui::runany::history_file(&data, &root);
    ide_gpui::runany::push_history(&file, "git push --force origin main");
    ide_gpui::runany::push_history(&file, "git push");
    let chooser = rig.ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.run_anything(window, cx)));
    rig.cx.update(|window, cx| chooser.update(cx, |c, cx| c.set_query("git push", window, cx)));
    assert_eq!(chooser.read_with(&rig.cx, |c, _| c.selected_label().map(str::to_owned)).as_deref(), Some("git push"));
}
