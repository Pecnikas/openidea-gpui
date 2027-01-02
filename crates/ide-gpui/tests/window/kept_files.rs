//! A damaged file that a store moved aside is named in a window, once.

use crate::common;
use common::*;
use gpui_kit::TestAppContext;
use ide_core::user_file::keep_damaged;
use std::collections::BTreeMap;

#[gpui_kit::test]
fn a_window_names_a_damaged_file_and_where_it_is_kept(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let damage = |name: &str| {
        let file = dir.path().join(name);
        std::fs::write(&file, "{").unwrap();
        let aside = keep_damaged::<BTreeMap<String, String>>(&file).unwrap().unwrap();
        let (file, aside) = (file.display(), aside.display());
        format!("{file} is damaged and could not be loaded. It is kept as {aside}.")
    };
    // One before anybody listens, one before there is a window, one while it is open.
    let mut expected = vec![damage("start.json")];
    cx.update(ide_gpui::shell::workspace::watch_kept_files);
    expected.push(damage("loading.json"));
    let mut rig = rig_with(cx, &[("a.txt", b"a\n")]);
    expected.push(damage("later.json"));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let folder = dir.path().display().to_string();
    let shown = |cx: &mut gpui_kit::VisualTestContext| {
        let all = overlay.read_with(cx, |o, _| o.balloons().iter().map(|b| b.text.to_string()).collect::<Vec<_>>());
        // Other tests of this process damage files too.
        let mut own: Vec<_> = all.into_iter().filter(|t| t.contains(&folder)).collect();
        own.sort();
        own
    };
    expected.sort();
    rig.until("the notices", |cx| shown(cx) == expected);
}
