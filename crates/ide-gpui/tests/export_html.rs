//! File › Export to HTML….

mod common;

use common::rig_with;
use gpui_kit::TestAppContext;

#[gpui_kit::test]
fn the_selection_is_exported_and_an_existing_file_asks_first(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"// one\nfn two() {}\n")]);
    let file = rig.project().join("a.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, _, cx| s.set_selected_range(7..18, cx));

    let mut export = |selection: bool| {
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.export_to_html(window, cx)));
        rig.cx.run_until_parked();
        let dialog = ws.read_with(&rig.cx, |w, _| w.export_html_dialog()).expect("the dialog");
        dialog.update_in(&mut rig.cx, |d, window, cx| {
            assert!(d.selection, "a selection is what is exported by default");
            d.selection = selection;
            d.options.open_in_browser = false;
            d.export(window, cx);
        });
        let target = dialog.read_with(&rig.cx, |d, cx| d.target(cx)).unwrap();
        drop(dialog);
        let done = ws.clone();
        rig.until("the file", |cx| {
            cx.update(|_, _| ());
            done.read_with(cx, |w, _| w.export_html_dialog().is_none())
        });
        target
    };
    let target = export(true);
    assert!(target.ends_with("exportToHTML/a.rs.html"), "{}", target.display());
    let part = std::fs::read_to_string(&target).unwrap();
    assert!(part.contains("counter-reset: line 1;") && !part.contains("// one"), "{part}");
    assert!(part.contains("<span style=\"color: #"), "the text has its colours: {part}");
    export(false);
    assert!(std::fs::read_to_string(&target).unwrap().contains("// one"));
}

#[gpui_kit::test]
fn the_project_view_exports_a_page_per_file(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[
        ("src/a.rs", b"fn one() {}\n"),
        ("src/in/b.txt", b"two\n"),
        ("src/pic.png", b"\x89PNG\0\0"),
        ("src/skip.log", b"no\n"),
        ("src/.gitignore", b"*.log\n"),
        ("c.txt", b"three\n"),
    ];
    let mut rig = common::rig_prepared(cx, files, false, |project| {
        let out = std::process::Command::new("git").args(["init", "-q"]).current_dir(project).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    });
    let root = rig.project();
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let picked = vec![root.join("src"), root.join("c.txt")];
    let export = |rig: &mut common::Rig| {
        let dialog = tree.update_in(&mut rig.cx, |t, window, cx| t.export_pages(picked.clone(), window, cx)).unwrap();
        dialog.update_in(&mut rig.cx, |d, window, cx| d.export(window, cx));
        dialog
    };
    drop(export(&mut rig));
    let out = root.join("exportToHTML");
    rig.until("the last page", |_| common::holds(&out.join("c.txt.html"), |page| page.ends_with("</html>\n")));
    let page = std::fs::read_to_string(out.join("src/a.rs.html")).unwrap();
    assert!(page.contains("one") && page.contains("<span style=\"color: #"), "the text has its colours: {page}");
    assert!(out.join("src/in/b.txt.html").exists());
    assert!(!out.join("src/pic.png.html").exists() && !out.join("src/skip.log.html").exists());

    std::fs::write(out.join("c.txt.html"), "kept").unwrap();
    let again = export(&mut rig);
    let d = again.clone();
    rig.until("the question", move |cx| d.read_with(cx, |d, _| d.existing() == 4));
    assert_eq!(std::fs::read_to_string(out.join("c.txt.html")).unwrap(), "kept");
    again.update_in(&mut rig.cx, |d, window, cx| d.export(window, cx));
    rig.until("the page again", |_| std::fs::read_to_string(out.join("c.txt.html")).unwrap().contains("three"));
}
