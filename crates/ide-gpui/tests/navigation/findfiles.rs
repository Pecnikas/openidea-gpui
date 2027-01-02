//! Find in Files: the popup, scopes, the preview, tabs and the replace with excluded rows.

use crate::common;

use common::{Rig, rig_fake, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::navigate::search::{DEBOUNCE, FUNCTIONS_AFTER, Scope, SearchPanel};

fn popup_panel(rig: &mut Rig, replacing: bool) -> Entity<SearchPanel> {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.find_in_files(replacing, window, cx)));
    rig.cx.run_until_parked();
    rig.ws.read_with(&rig.cx, |w, cx| w.find_popup().read(cx).panel().clone())
}

fn groups(rig: &Rig, panel: &Entity<SearchPanel>) -> Vec<String> {
    panel.read_with(&rig.cx, |p, _| p.groups().iter().map(|g| g.rel.clone()).collect())
}

#[gpui_kit::test]
fn the_popup_searches_while_typing_and_a_newer_query_wins(cx: &mut TestAppContext) {
    let mut rig =
        rig_with(cx, &[("a.txt", b"one needle\ntwo\nthree\n"), ("sub/b.txt", b"needle\nhay\n"), ("c.md", b"hay\n")]);
    let panel = popup_panel(&mut rig, false);
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.find_popup().read(cx).is_open()));
    rig.cx.simulate_input("needle");
    rig.cx.executor().advance_clock(DEBOUNCE);
    let p = panel.clone();
    rig.until("both files", move |cx| p.read_with(cx, |p, _| p.groups().len() == 2 && !p.is_running()));

    rig.cx.simulate_input("x");
    rig.cx.executor().advance_clock(DEBOUNCE);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(1, cx)));
    let p = panel.clone();
    rig.until("the empty list", move |cx| p.read_with(cx, |p, _| p.groups().is_empty() && !p.is_running()));

    let dir = rig.project().join("sub");
    let input = panel.read_with(&rig.cx, |p, _| p.directory_input().clone());
    rig.cx.update(|window, cx| input.update(cx, |i, cx| i.set_value(dir.display().to_string(), window, cx)));
    let query = panel.read_with(&rig.cx, |p, _| p.query_input().clone());
    rig.cx.update(|window, cx| query.update(cx, |i, cx| i.set_value("needle", window, cx)));
    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.set_scope(Scope::Directory, ide_gpui::navigate::search::Named::Project, cx);
            p.start(window, cx)
        })
    });
    let p = panel.clone();
    rig.until("the directory scope", move |cx| p.read_with(cx, |p, _| p.groups().len() == 1 && !p.is_running()));
    assert!(groups(&rig, &panel)[0].ends_with("sub/b.txt"));

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(1, cx)));
    let p = panel.clone();
    rig.until("the preview", move |cx| p.read_with(cx, |p, _| !p.preview_lines().is_empty()));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.preview_lines()), vec!["needle", "hay"]);
}

#[gpui_kit::test]
fn open_in_find_window_and_usages_make_tabs_and_excluded_rows_stay(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one needle\ntwo needle\n"), ("sub/b.txt", b"needle\n")]);
    rig.trust();
    let popup = popup_panel(&mut rig, true);
    let query = popup.read_with(&rig.cx, |p, _| p.query_input().clone());
    let replace = popup.read_with(&rig.cx, |p, _| p.replace_input().clone());
    rig.cx.update(|window, cx| {
        query.update(cx, |i, cx| i.set_value("needle", window, cx));
        replace.update(cx, |i, cx| i.set_value("pin", window, cx));
    });
    let main = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    rig.cx.update(|window, cx| main.update(cx, |p, cx| p.adopt(&popup, window, cx)));
    let p = main.clone();
    rig.until("the window search", move |cx| p.read_with(cx, |p, _| p.groups().len() == 2 && !p.is_running()));

    // Files are listed as their search ends: head a, hit, hit, head b, hit or head b, hit, head a, hit, hit.
    // Leave out the second hit of a.txt and all of sub/b.txt.
    let a_first = main.read_with(&rig.cx, |p, _| p.groups()[0].rel == "a.txt");
    let (second_hit, other_file) = if a_first { (2, 3) } else { (4, 0) };
    rig.cx.update(|_, cx| {
        main.update(cx, |p, cx| {
            p.toggle_exclude(second_hit, cx);
            p.toggle_exclude(other_file, cx);
        })
    });
    assert_eq!(main.read_with(&rig.cx, |p, _| p.excluded_count()), 2);
    rig.cx.update(|window, cx| main.update(cx, |p, cx| p.replace_all(window, cx)));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Replace", window, cx)));
    let file = rig.project().join("a.txt");
    rig.until("the replacement", move |_| std::fs::read_to_string(&file).unwrap() == "one pin\ntwo needle\n");
    assert_eq!(std::fs::read_to_string(rig.project().join("sub/b.txt")).unwrap(), "needle\n");
    // The list is searched again after the replace and what was left out stays so; usages asked for before it has a result take its place.
    let p = main.clone();
    rig.until("the list after the replace", move |cx| {
        p.read_with(cx, |p, _| p.excluded_count() == 2 && p.groups().len() == 2 && !p.is_running())
    });

    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let places =
        vec![(rig.project().join("a.txt"), ide_core::Range::new(ide_core::Pos::new(1, 4), ide_core::Pos::new(1, 10)))];
    rig.cx.update(|_, cx| intel.update(cx, |i, cx| i.references("Usages of x".into(), places, cx)));
    rig.until("a second tab", |cx| main.read_with(cx, |p, _| p.tab_labels().len() == 2));
    assert_eq!(main.read_with(&rig.cx, |p, _| p.tab_labels()[0].clone()), "Find");
}

#[gpui_kit::test]
fn usages_stay_on_their_code_while_the_file_is_edited(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", "one\ntwo é needle\nneedle\n".as_bytes())]);
    rig.trust();
    let file = rig.project().join("a.txt");
    let (ws, intel, panel) =
        rig.ws.read_with(&rig.cx, |w, _| (rig.ws.clone(), w.intel().clone(), w.search_panel().clone()));
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let w = ws.clone();
    rig.until("the editor", move |cx| w.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let at = |line, col| ide_core::Range::new(ide_core::Pos::new(line, col), ide_core::Pos::new(line, col + 6));
    let places = vec![(file.clone(), at(1, 6)), (file.clone(), at(2, 0))];
    rig.cx.update(|_, cx| intel.update(cx, |i, cx| i.references("Usages of x".into(), places, cx)));
    let p = panel.clone();
    rig.until("the usages", move |cx| p.read_with(cx, |p, _| p.listed_hits().len() == 2 && !p.is_running()));

    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let edit = |rig: &mut Rig, range: std::ops::Range<usize>, text: &str| {
        let edits = [(range, text.to_owned())];
        state.update_in(&mut rig.cx, |s, window, cx| s.edit_atomic(&edits, &[(0..0, false)], window, cx));
        rig.cx.run_until_parked();
    };
    edit(&mut rig, 0..0, "new\nlines\n");
    // Only the text before the match on its line changes.
    let start = "new\nlines\none\ntwo ".len();
    edit(&mut rig, start..start + "é".len(), "");
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "new\nlines\none\ntwo  needle\nneedle\n");
    let lines = panel.read_with(&rig.cx, |p, _| p.listed_hits().iter().map(|h| h.1).collect::<Vec<_>>());
    assert_eq!(lines, [3, 4]);
    rig.cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.select(1, cx);
            p.open_selected(cx);
        })
    });
    rig.cx.run_until_parked();
    let caret = view.read_with(&rig.cx, |v, cx| v.state.read(cx).cursor_position());
    assert_eq!((caret.line, caret.character), (3, 5));
}

/// The end of a replace searches again; it must not do so in the usages the user opened while it ran.
#[gpui_kit::test]
fn usages_opened_while_a_replace_runs_stay(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one needle\n"), ("b.txt", b"x\n")]);
    rig.trust();
    let main = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    let (query, replace) = main.read_with(&rig.cx, |p, _| (p.query_input().clone(), p.replace_input().clone()));
    rig.cx.update(|window, cx| {
        query.update(cx, |i, cx| i.set_value("needle", window, cx));
        replace.update(cx, |i, cx| i.set_value("pin", window, cx));
        main.update(cx, |p, cx| p.start(window, cx));
    });
    let p = main.clone();
    rig.until("the search", move |cx| p.read_with(cx, |p, _| p.groups().len() == 1 && !p.is_running()));

    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let places =
        vec![(rig.project().join("b.txt"), ide_core::Range::new(ide_core::Pos::new(0, 0), ide_core::Pos::new(0, 1)))];
    rig.cx.update(|window, cx| main.update(cx, |p, cx| p.replace_all(window, cx)));
    rig.cx.update(|window, cx| {
        overlay.update(cx, |o, cx| o.choose("Replace", window, cx));
        intel.update(cx, |i, cx| i.references("Usages of x".into(), places, cx));
    });
    let o = overlay.clone();
    rig.until("the end of the replace", move |cx| {
        o.read_with(cx, |o, _| o.notice().is_some_and(|(_, text)| text.starts_with("Replaced 1")))
    });
    let p = main.clone();
    rig.until("the usages", move |cx| p.read_with(cx, |p, _| p.groups().len() == 1 && !p.is_running()));
    assert_eq!(main.read_with(&rig.cx, |p, _| p.title().map(str::to_owned)).as_deref(), Some("Usages of x"));
    assert_eq!(main.read_with(&rig.cx, |p, _| p.tab_count()), 2);
}

#[gpui_kit::test]
fn the_preview_has_syntax_colours_and_the_web_match_colour(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"fn needle() {}\n")]);
    let panel = popup_panel(&mut rig, false);
    rig.cx.simulate_input("needle");
    rig.cx.executor().advance_clock(DEBOUNCE);
    let p = panel.clone();
    rig.until("the hit", move |cx| p.read_with(cx, |p, _| p.groups().len() == 1 && !p.is_running()));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(1, cx)));
    let p = panel.clone();
    rig.until("the preview", move |cx| p.read_with(cx, |p, _| !p.preview_lines().is_empty()));
    let styles = panel.read_with(&rig.cx, |p, _| p.preview_styles());
    assert!(styles[0].iter().any(|(_, s)| s.color.is_some()), "{styles:?}");
    let result = rig.cx.update(|_, cx| ide_gpui::ui::theme::palette(cx).search_result);
    let on_match = |text: &str| {
        styles[0].iter().any(|(r, s)| &"fn needle() {}"[r.clone()] == text && s.background_color == Some(result))
    };
    assert!(on_match("needle"), "the matched word has the background: {:?}", styles[0]);
    assert!(
        styles[0].iter().all(|(r, s)| s.background_color.is_none() || &"fn needle() {}"[r.clone()] == "needle"),
        "{:?}",
        styles[0]
    );
    assert!(styles[0].iter().any(|(_, s)| s.color.is_some()), "syntax colours stay");
}

#[gpui_kit::test]
fn the_search_context_button_limits_the_matches_to_comments(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"// needle\nfn needle() {}\n")]);
    let panel = popup_panel(&mut rig, false);
    rig.cx.simulate_input("needle");
    rig.cx.executor().advance_clock(DEBOUNCE);
    let lines = |p: &SearchPanel| p.groups().iter().flat_map(|g| g.hits.iter().map(|h| h.line)).collect::<Vec<_>>();
    let p = panel.clone();
    rig.until("both lines", move |cx| p.read_with(cx, |p, _| lines(p) == [0, 1] && !p.is_running()));
    rig.cx.update(|window, _| window.refresh());
    let button = rig.cx.debug_bounds("search-context").expect("the Search Context button");
    rig.cx.simulate_click(button.center(), gpui_kit::Modifiers::default());
    rig.cx.executor().advance_clock(DEBOUNCE);
    let p = panel.clone();
    rig.until("the comment only", move |cx| p.read_with(cx, |p, _| lines(p) == [0] && !p.is_running()));
}

#[gpui_kit::test]
fn the_file_mask_checkbox_and_recent_masks_and_pin_window(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"hay\n"), ("c.md", b"hay\n")]);
    let panel = popup_panel(&mut rig, false);
    let (query, include) = panel.read_with(&rig.cx, |p, _| (p.query_input().clone(), p.include_input().clone()));
    rig.cx.update(|window, cx| {
        query.update(cx, |i, cx| i.set_value("hay", window, cx));
        include.update(cx, |i, cx| i.set_value("*.md", window, cx));
        panel.update(cx, |p, cx| p.start(window, cx));
    });
    let p = panel.clone();
    rig.until("the masked search", move |cx| p.read_with(cx, |p, _| p.groups().len() == 1 && !p.is_running()));
    assert_eq!(rig.cx.update(|_, cx| SearchPanel::recent_masks(cx)), ["*.md"]);

    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.toggle_mask(window, cx);
            p.start(window, cx)
        })
    });
    let p = panel.clone();
    rig.until("the unmasked search", move |cx| p.read_with(cx, |p, _| p.groups().len() == 2 && !p.is_running()));

    let popup = rig.ws.read_with(&rig.cx, |w, _| w.find_popup().clone());
    rig.cx.update(|_, cx| popup.update(cx, |p, cx| p.set_pinned(true, cx)));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.open_selected(cx)));
    rig.cx.run_until_parked();
    assert!(popup.read_with(&rig.cx, |p, _| p.is_open()), "a pinned popup stays after opening a result");
    rig.cx.update(|_, cx| popup.update(cx, |p, cx| p.set_pinned(false, cx)));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.open_selected(cx)));
    rig.cx.run_until_parked();
    assert!(!popup.read_with(&rig.cx, |p, _| p.is_open()));
}

#[gpui_kit::test]
fn the_find_form_after_a_usages_list_has_the_query_field_and_typed_text_goes_to_it(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one needle\n")]);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let places =
        vec![(rig.project().join("a.txt"), ide_core::Range::new(ide_core::Pos::new(0, 4), ide_core::Pos::new(0, 10)))];
    rig.cx.update(|_, cx| intel.update(cx, |i, cx| i.references("Usages of x".into(), places, cx)));
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("cmd-shift-f");
    rig.cx.run_until_parked();
    rig.cx.simulate_input("zz");
    let popup = rig.ws.read_with(&rig.cx, |w, cx| w.find_popup().read(cx).panel().clone());
    assert!(popup.read_with(&rig.cx, |p, _| p.title().is_none()));
    let query = popup.read_with(&rig.cx, |p, _| p.query_input().clone());
    assert_eq!(query.read_with(&rig.cx, |q, _| q.value().to_string()), "zz");
}

#[gpui_kit::test]
fn reopening_the_popup_selects_the_old_query(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"needle\n")]);
    let panel = popup_panel(&mut rig, false);
    rig.cx.simulate_input("needle");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.find_popup().update(cx, |p, cx| p.close(window, cx))));
    popup_panel(&mut rig, true);
    rig.cx.simulate_input("x");
    let query = panel.read_with(&rig.cx, |p, cx| p.query_input().read(cx).value().to_string());
    assert_eq!(query, "x");
}

#[gpui_kit::test]
fn the_first_hit_is_previewed_without_a_click(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one needle\ntwo\n")]);
    let panel = popup_panel(&mut rig, false);
    rig.cx.simulate_input("needle");
    rig.cx.executor().advance_clock(DEBOUNCE);
    let p = panel.clone();
    rig.until("the preview", move |cx| p.read_with(cx, |p, _| !p.preview_lines().is_empty()));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.preview_lines()), vec!["one needle", "two"]);
}

#[gpui_kit::test]
fn the_find_window_keeps_its_list_above_the_preview(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one needle\ntwo needle\n"), ("sub/b.txt", b"needle\n")]);
    rig.trust();
    let popup = popup_panel(&mut rig, false);
    rig.cx.simulate_input("needle");
    rig.cx.executor().advance_clock(DEBOUNCE);
    let main = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    rig.cx.update(|window, cx| main.update(cx, |p, cx| p.adopt(&popup, window, cx)));
    let p = main.clone();
    rig.until("the window search", move |cx| p.read_with(cx, |p, _| p.groups().len() == 2 && !p.is_running()));
    rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| {
            w.find_popup().update(cx, |p, cx| p.close(window, cx));
            w.open_tool(ide_gpui::shell::workspace::ToolId::Search, window, cx)
        })
    });
    rig.cx.update(|_, cx| main.update(cx, |p, cx| p.select(1, cx)));
    let p = main.clone();
    rig.until("the preview", move |cx| p.read_with(cx, |p, _| !p.preview_lines().is_empty()));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let head = rig.cx.debug_bounds("search-head").expect("the first file row is drawn");
    let preview = rig.cx.debug_bounds("search-preview").expect("the preview is drawn");
    assert!(head.size.height > gpui_kit::px(0.) && head.bottom() <= preview.top(), "{head:?} {preview:?}");
}

#[gpui_kit::test]
fn the_usages_window_filters_read_and_write_accesses(cx: &mut TestAppContext) {
    use ide_core::{Pos, Range};
    use ide_lsp::types::ReferenceAccess::{Read, Write};
    let mut rig = rig_with(cx, &[("a.txt", b"x = 1\nuse(x)\nplain x\n")]);
    let main = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let at = |line| Range::new(Pos::new(line, 0), Pos::new(line, 1));
    let places = (0..3).map(|l| (rig.project().join("a.txt"), at(l))).collect();
    rig.cx.update(|_, cx| {
        intel.update(cx, |i, cx| {
            i.references_classified("Usages of x".into(), places, None, vec![Some(Write), Some(Read), None], cx)
        })
    });
    let p = main.clone();
    rig.until("the usages", move |cx| p.read_with(cx, |p, _| p.listed_hits().len() == 3));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let read = rig.cx.debug_bounds("show-read-access").expect("the read button").center();
    rig.cx.simulate_click(read, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
    let lines = |rig: &Rig| main.read_with(&rig.cx, |p, _| p.listed_hits().iter().map(|h| h.1).collect::<Vec<_>>());
    assert_eq!(lines(&rig), [0, 2], "read accesses are hidden, the unclassified one stays");
    let write = rig.cx.debug_bounds("show-write-access").expect("the write button").center();
    rig.cx.simulate_click(write, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
    assert_eq!(lines(&rig), [1, 2], "the last button cannot be turned off: read comes back");
}

fn usages(rig: &mut Rig, places: Vec<(std::path::PathBuf, u32)>) -> Entity<SearchPanel> {
    use ide_core::{Pos, Range};
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let main = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let n = places.len();
    let places = places.into_iter().map(|(p, l)| (p, Range::new(Pos::new(l, 0), Pos::new(l, 1)))).collect();
    rig.cx.update(|_, cx| {
        rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::shell::workspace::ToolId::Search, cx));
        intel.update(cx, |i, cx| i.references_classified("Usages of x".into(), places, None, Vec::new(), cx))
    });
    let p = main.clone();
    rig.until("the usages", move |cx| p.read_with(cx, |p, _| p.listed_hits().len() == n));
    main
}

#[gpui_kit::test]
fn the_usages_window_says_how_many_there_are_and_shows_five_rows_beside_the_preview(cx: &mut TestAppContext) {
    let text = "x\n".repeat(20);
    let mut rig = rig_with(cx, &[("a.txt", text.as_bytes())]);
    let file = rig.project().join("a.txt");
    let main = usages(&mut rig, (0..20).map(|l| (file.clone(), l)).collect());
    let p = main.clone();
    rig.until("the preview", move |cx| p.read_with(cx, |p, _| !p.preview_lines().is_empty()));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert_eq!(main.read_with(&rig.cx, |p, _| p.status()), "Usages of x: 20 in 1 files");
    assert!(rig.cx.debug_bounds("usages-count").is_some());
    let preview = rig.cx.debug_bounds("search-preview").expect("the preview").top();
    let head = rig.cx.debug_bounds("search-head").expect("the file row");
    let rows = (preview - head.top()) / head.size.height;
    assert!(rows >= 4.5, "{rows} rows at the default height");
}

fn click(rig: &mut Rig, name: &'static str, button: gpui_kit::MouseButton) {
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(name).unwrap_or_else(|| panic!("no {name}")).center();
    rig.cx.simulate_mouse_down(at, button, gpui_kit::Modifiers::none());
    rig.cx.simulate_mouse_up(at, button, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
}

const LEFT: gpui_kit::MouseButton = gpui_kit::MouseButton::Left;
const RIGHT: gpui_kit::MouseButton = gpui_kit::MouseButton::Right;

#[gpui_kit::test]
fn usages_are_limited_to_production_or_test_sources_and_can_leave_out_imports(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("app.ts", b"import { x } from './x'\nx()\n"), ("app.test.ts", b"x()\n")]);
    let (app, test) = (rig.project().join("app.ts"), rig.project().join("app.test.ts"));
    let main = usages(&mut rig, vec![(app.clone(), 0), (app, 1), (test, 0)]);
    let listed = |rig: &Rig| main.read_with(&rig.cx, |p, _| p.listed_hits());
    let (import, call, tested) = (("app.ts".to_owned(), 0), ("app.ts".to_owned(), 1), ("app.test.ts".to_owned(), 0));
    click(&mut rig, "usages-scope", LEFT);
    click(&mut rig, "search-recent-1", LEFT);
    assert_eq!(listed(&rig), [import.clone(), call.clone()], "production files");
    click(&mut rig, "show-import-statements", LEFT);
    assert_eq!(listed(&rig), std::slice::from_ref(&call));
    click(&mut rig, "usages-scope", LEFT);
    click(&mut rig, "search-recent-2", LEFT);
    assert_eq!(listed(&rig), std::slice::from_ref(&tested), "test files");
    click(&mut rig, "usages-scope", LEFT);
    click(&mut rig, "search-recent-0", LEFT);
    assert_eq!(listed(&rig), [tested.clone(), call.clone()]);
    click(&mut rig, "show-import-statements", LEFT);
    assert_eq!(listed(&rig), [tested, import, call]);
}

#[gpui_kit::test]
fn the_usages_rows_jump_to_source_and_autoscroll_follows_the_arrow_keys(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x 0\nx 1\nx 2\n")]);
    let a = rig.project().join("a.txt");
    usages(&mut rig, vec![(a.clone(), 0), (a.clone(), 1), (a, 2)]);
    // Rows: the file, then its three usages.
    click(&mut rig, "search-hit-2", RIGHT);
    click(&mut rig, "search-recent-2", LEFT);
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let line = |rig: &Rig| view.read_with(&rig.cx, |v, cx| v.cursor(cx).line);
    assert_eq!(line(&rig), 1, "Jump to Source");

    click(&mut rig, "search-hit-2", RIGHT);
    rig.cx.simulate_keystrokes("escape down");
    rig.cx.run_until_parked();
    assert_eq!(line(&rig), 1, "off by default");
    click(&mut rig, "search-options", LEFT);
    click(&mut rig, "search-recent-0", LEFT);
    click(&mut rig, "search-hit-2", RIGHT);
    rig.cx.simulate_keystrokes("escape down");
    rig.cx.run_until_parked();
    assert_eq!(line(&rig), 2);
    rig.cx.simulate_keystrokes("up up");
    rig.cx.run_until_parked();
    assert_eq!(line(&rig), 0, "the keyboard stays in the list");
}

#[gpui_kit::test]
fn the_results_are_exported_to_a_text_file_as_they_are_shown(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("main.txt", b"total\n"), ("src/cart.txt", b"a\n  return total\nb\ntotal = total\n")]);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::shell::workspace::ToolId::Search, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    let query = panel.read_with(&rig.cx, |p, _| p.query_input().clone());
    rig.cx.update(|window, cx| {
        query.update(cx, |q, cx| q.set_value("total", window, cx));
        panel.update(cx, |p, cx| p.start(window, cx));
    });
    let p = panel.clone();
    rig.until("the results", move |cx| p.read_with(cx, |p, _| !p.is_running() && p.listed_hits().len() == 3));
    let hits = panel.read_with(&rig.cx, |p, _| p.listed_hits());
    let row = 1 + hits.iter().position(|h| h.1 == 1).unwrap() + usize::from(hits[0].0 == "main.txt");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.toggle_exclude(row, cx)));
    let out = rig.dir.path().join("out.txt");
    click(&mut rig, "search-options", LEFT);
    click(&mut rig, "search-recent-1", LEFT);
    let target = out.clone();
    rig.cx.simulate_new_path_selection(move |_| Some(target));
    rig.until("the file", |_| std::fs::read_to_string(&out).is_ok_and(|t| !t.is_empty()));
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(text.starts_with("total\n3 matches in 2 files\n"), "{text}");
    assert!(text.contains("    main.txt  (1 match)\n        1  total\n"), "{text}");
    assert!(text.contains("    cart.txt  src  (2 matches)\n        4  total = total\n"), "{text}");
}

#[gpui_kit::test]
fn the_recent_searches_can_be_cleared(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"needle\n")]);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::shell::workspace::ToolId::Search, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    let query = panel.read_with(&rig.cx, |p, _| p.query_input().clone());
    rig.cx.update(|window, cx| {
        query.update(cx, |q, cx| q.set_value("needle", window, cx));
        panel.update(cx, |p, cx| p.start(window, cx));
    });
    click(&mut rig, "search-history", LEFT);
    assert!(rig.cx.debug_bounds("search-recent-0").is_some(), "the search is remembered");
    click(&mut rig, "search-recent-18446744073709551615", LEFT);
    click(&mut rig, "search-history", LEFT);
    assert!(rig.cx.debug_bounds("search-recent-0").is_none(), "the history is empty");
}

#[gpui_kit::test]
fn the_preview_wraps_a_long_line_of_a_file_the_editor_wraps(cx: &mut TestAppContext) {
    let long = format!("needle {}\n", "word ".repeat(400));
    let mut rig = rig_with(cx, &[("a.md", long.as_bytes()), ("a.rs", long.as_bytes())]);
    let height = |rig: &mut Rig, file: &str| {
        let path = rig.project().join(file);
        usages(rig, vec![(path, 0)]);
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        rig.cx.debug_bounds("search-preview-hit").expect("the hit's line").size.height
    };
    let plain = height(&mut rig, "a.rs");
    assert!(height(&mut rig, "a.md") > plain * 2., "Markdown is soft-wrapped by default");
}

/// The search window with the results of `query` and `with` in its replace field.
fn replacing(rig: &mut Rig, query: &str, with: &str, files: usize) -> Entity<SearchPanel> {
    rig.trust();
    let main = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    let (find, replace) = main.read_with(&rig.cx, |p, _| (p.query_input().clone(), p.replace_input().clone()));
    rig.cx.update(|window, cx| {
        find.update(cx, |i, cx| i.set_value(query, window, cx));
        replace.update(cx, |i, cx| i.set_value(with, window, cx));
        main.update(cx, |p, cx| {
            p.set_options(true, true, false);
            p.start(window, cx)
        });
    });
    let p = main.clone();
    rig.until("the search", move |cx| p.read_with(cx, |p, _| p.groups().len() == files && !p.is_running()));
    main
}

fn confirm_replace(rig: &mut Rig, panel: &Entity<SearchPanel>, notice: &'static str) {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.replace_all(window, cx)));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Replace", window, cx)));
    rig.until(notice, move |cx| {
        overlay.read_with(cx, |o, _| o.notice().is_some_and(|(_, text)| text.starts_with(notice)))
    });
    let p = panel.clone();
    rig.until("the search after it", move |cx| p.read_with(cx, |p, _| !p.is_running()));
}

#[gpui_kit::test]
fn an_excluded_match_moved_by_a_replacement_stays_excluded(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"needle one\nneedle two\nneedle three\n")]);
    let panel = replacing(&mut rig, "needle", r"x\nneedle", 1);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.toggle_exclude(2, cx)));
    let file = rig.project().join("a.txt");
    confirm_replace(&mut rig, &panel, "Replaced 2 matches in 1 files");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "x\nneedle one\nneedle two\nx\nneedle three\n");
    // The new lines moved the excluded match from line 1 to line 2.
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.excluded_count()), 1);
    let replace = panel.read_with(&rig.cx, |p, _| p.replace_input().clone());
    rig.cx.update(|window, cx| replace.update(cx, |i, cx| i.set_value("pin", window, cx)));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.replace_all(window, cx)));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Replace", window, cx)));
    rig.until("the second replacement", move |_| {
        std::fs::read_to_string(&file).unwrap() == "x\npin one\nneedle two\nx\npin three\n"
    });
}

#[gpui_kit::test]
fn a_match_that_is_no_longer_where_it_was_found_is_not_replaced(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"needle one\nneedle two\nend\n"), ("b.txt", b"needle\n")]);
    let panel = replacing(&mut rig, "needle", "pin", 2);
    let file = rig.project().join("a.txt");
    // Line 1 holds another match now.
    std::fs::write(&file, "new\nneedle one\nneedle two\nend\n").unwrap();
    confirm_replace(&mut rig, &panel, "Replaced 1 matches in 1 files, 2 skipped because the file changed");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "new\nneedle one\nneedle two\nend\n");
    assert_eq!(std::fs::read_to_string(rig.project().join("b.txt")).unwrap(), "pin\n");
}

#[gpui_kit::test]
fn a_popup_row_names_the_function_its_match_is_in(cx: &mut TestAppContext) {
    let mut rig =
        rig_with(cx, &[("a.py", b"needle = 1\ndef outer():\n    def inner():\n        needle()\n    needle()\n")]);
    let panel = popup_panel(&mut rig, false);
    rig.cx.simulate_input("needle");
    rig.cx.executor().advance_clock(DEBOUNCE);
    let p = panel.clone();
    rig.until("the matches", move |cx| p.read_with(cx, |p, _| p.groups().len() == 1 && !p.is_running()));
    rig.cx.run_until_parked();
    rig.cx.executor().advance_clock(FUNCTIONS_AFTER);
    let p = panel.clone();
    rig.until("the functions", move |cx| p.read_with(cx, |p, _| p.function_of(0, 1).is_some()));
    let names =
        panel.read_with(&rig.cx, |p, _| (0..3).map(|h| p.function_of(0, h).map(str::to_owned)).collect::<Vec<_>>());
    assert_eq!(names, [None, Some("inner".to_owned()), Some("outer".to_owned())]);
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("search-function-2").is_some(), "the row shows it");
    assert!(rig.cx.debug_bounds("search-function-1").is_none(), "a match outside any function has none");
}

#[gpui_kit::test]
fn the_settings_of_find_usages_decide_what_is_listed(cx: &mut TestAppContext) {
    // The server knows one usage: the start of the file asked about.
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"word one\nword two\n"), ("notes.md", b"the word\nwords\n")]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the editor", move |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let focus = |rig: &mut Rig, at: usize| {
        state.update_in(&mut rig.cx, |s, window, cx| {
            s.focus(window, cx);
            s.set_selected_range(at..at, cx);
        });
        rig.cx.run_until_parked();
    };
    let open = |rig: &mut Rig, checks: &[&'static str]| {
        rig.cx.update(|window, cx| {
            window.dispatch_action(Box::new(ide_gpui::navigate::usagesettings::FindUsagesSettings), cx);
        });
        rig.cx.run_until_parked();
        for name in checks {
            rig.cx.update(|window, _| window.refresh());
            rig.cx.run_until_parked();
            let row = rig.cx.debug_bounds(name).expect("the check box");
            let at = gpui_kit::point(row.left() + gpui_kit::px(8.), row.center().y);
            rig.cx.simulate_click(at, gpui_kit::Modifiers::none());
        }
    };
    let main = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());

    focus(&mut rig, 10);
    open(&mut rig, &["usages-text"]);
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert_eq!(rig.asked("textDocument/references"), 0, "Escape does not search");

    open(&mut rig, &["usages-text"]);
    rig.cx.simulate_keystrokes("enter");
    let p = main.clone();
    rig.until("the usages", move |cx| p.read_with(cx, |p, _| p.listed_hits().len() == 2));
    let listed = main.read_with(&rig.cx, |p, _| p.listed_hits());
    assert_eq!(listed, [("a.fk".to_owned(), 0), ("notes.md".to_owned(), 0)], "code is the server's to answer for");

    focus(&mut rig, 10);
    open(&mut rig, &["usages-text", "usages-skip"]);
    rig.cx.simulate_keystrokes("enter");
    let s = state.clone();
    rig.until("the only usage", move |cx| s.read_with(cx, |s, _| s.cursor() == 0));
    assert_eq!(main.read_with(&rig.cx, |p, _| p.listed_hits().len()), 2, "the list before stays");
}

#[gpui_kit::test]
fn usages_are_listed_while_the_server_searches_on(cx: &mut TestAppContext) {
    let (mut rig, log) = common::rig_fake(cx, &[("a.fk", b"use(x) //stream\nx = 1\nx = 2\nx = 3\n")]);
    let write = |name: &str| std::fs::write(format!("{}.{name}", log.display()), "").unwrap();
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let focus = view.read_with(&rig.cx, |v, cx| gpui_kit::Focusable::focus_handle(v.state.read(cx), cx));
    rig.cx.update(|window, cx| {
        focus.focus(window, cx);
        window.dispatch_action(Box::new(ide_gpui::code::lsp::FindReferences), cx);
    });
    let main = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    let lines = |cx: &gpui_kit::VisualTestContext| -> Vec<u32> {
        main.read_with(cx, |p, _| p.listed_hits().iter().map(|h| h.1).collect())
    };
    rig.until("the first usage", |cx| lines(cx) == [2]);
    assert!(main.read_with(&rig.cx, |p, _| p.is_running() && p.status().contains("searching")));
    write("refs_more");
    rig.until("the second usage", |cx| lines(cx) == [1, 2]);
    // The selection stays on the usage it was on, though another one is listed above it now.
    assert_eq!(main.read_with(&rig.cx, |p, _| p.selected_place().map(|(_, pos)| pos.line)), Some(2));
    assert_eq!(main.read_with(&rig.cx, |p, _| p.tab_count()), 0);
    write("refs_done");
    rig.until("all usages", |cx| lines(cx) == [1, 2, 3]);
    let p = main.clone();
    rig.until("the end of the search", |cx| !p.read_with(cx, |p, _| p.is_running()));
}

#[gpui_kit::test]
fn usages_of_a_search_that_broke_off_stay_and_are_marked_incomplete(cx: &mut TestAppContext) {
    let (mut rig, log) = common::rig_fake(cx, &[("a.fk", b"use(x) //stream\nx = 1\nx = 2\nx = 3\n")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let focus = view.read_with(&rig.cx, |v, cx| gpui_kit::Focusable::focus_handle(v.state.read(cx), cx));
    rig.cx.update(|window, cx| {
        focus.focus(window, cx);
        window.dispatch_action(Box::new(ide_gpui::code::lsp::FindReferences), cx);
    });
    let p = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    let list = |cx: &mut gpui_kit::VisualTestContext| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let noted = cx.debug_bounds("usages-incomplete").is_some();
        p.read_with(cx, |p, _| (p.listed_hits().len(), p.is_running(), noted))
    };
    rig.until("the first usage", |cx| list(cx) == (1, true, false));
    let cut = format!("{}.refs_cut", log.display());
    std::fs::write(&cut, "").unwrap();
    rig.until("the notice", |cx| list(cx) == (1, false, true));
    // Asked again, the search goes through.
    std::fs::remove_file(cut).unwrap();
    for name in ["refs_more", "refs_done"] {
        std::fs::write(format!("{}.{name}", log.display()), "").unwrap();
    }
    let rerun = rig.cx.debug_bounds("rerun-usages").expect("the Rerun button").center();
    rig.cx.simulate_click(rerun, gpui_kit::Modifiers::none());
    rig.until("all usages", |cx| list(cx) == (3, false, false));
}

#[gpui_kit::test]
fn cancel_ends_a_search_for_usages_and_keeps_those_listed(cx: &mut TestAppContext) {
    let (mut rig, log) = common::rig_fake(cx, &[("a.fk", b"use(x) //stream\nx = 1\nx = 2\nx = 3\n")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let focus = view.read_with(&rig.cx, |v, cx| gpui_kit::Focusable::focus_handle(v.state.read(cx), cx));
    rig.cx.update(|window, cx| {
        focus.focus(window, cx);
        window.dispatch_action(Box::new(ide_gpui::code::lsp::FindReferences), cx);
    });
    let main = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    let p = main.clone();
    rig.until("the first usage", |cx| p.read_with(cx, |p, _| p.listed_hits().len() == 1));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let cancel = rig.cx.debug_bounds("cancel-usages").expect("the Cancel button").center();
    rig.cx.simulate_click(cancel, gpui_kit::Modifiers::none());
    for name in ["refs_more", "refs_done"] {
        std::fs::write(format!("{}.{name}", log.display()), "").unwrap();
    }
    let p = main.clone();
    rig.until("the end of the search", |cx| !p.read_with(cx, |p, _| p.is_running()));
    rig.cx.run_until_parked();
    assert_eq!(main.read_with(&rig.cx, |p, _| p.listed_hits().len()), 1);
}

#[gpui_kit::test]
fn results_follow_the_edits_of_an_open_file_and_replace_there(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"head\nold needle\nneedle two\n")]);
    rig.trust();
    let file = rig.project().join("a.txt");
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let w = ws.clone();
    rig.until("the editor", move |cx| w.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let panel = replacing(&mut rig, "needle", "pin", 1);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.toggle_exclude(1, cx)));

    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(gpui_kit::component::input::Position::new(0, 0), window, cx);
        s.focus(window, cx);
    });
    rig.cx.simulate_input("x\ny\n");
    let lines = |cx: &gpui_kit::VisualTestContext| {
        panel.read_with(cx, |p, _| p.groups()[0].hits.iter().map(|h| h.line).collect::<Vec<_>>())
    };
    rig.until("the moved results", |cx| lines(cx) == [3, 4]);
    // The replace leaves a file alone whose text the host does not have yet.
    rig.until("the text at the host", |cx| view.read_with(cx, |v, _| v.sync_state(v.sync_len()) == Some(true)));
    confirm_replace(&mut rig, &panel, "Replaced 1 ");
    let v = view.clone();
    rig.until("the replacement", |cx| v.read_with(cx, |v, cx| v.text(cx)) == "x\ny\nhead\nold needle\npin two\n");
}

#[gpui_kit::test]
fn the_preview_edits_the_document_of_the_open_file_and_f4_opens_the_source_at_its_caret(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x 0\nx 1\nx 2\n"), ("b.txt", b"x b\n")]);
    rig.trust();
    let (a, b) = (rig.project().join("a.txt"), rig.project().join("b.txt"));
    let panel = usages(&mut rig, vec![(a.clone(), 0), (a.clone(), 1), (b.clone(), 0)]);
    let shown = |path: std::path::PathBuf| {
        let panel = panel.clone();
        move |cx: &mut gpui_kit::VisualTestContext| {
            panel.read_with(cx, |p, cx| p.editor_preview().unwrap().read(cx).view(&path).cloned())
        }
    };
    click(&mut rig, "search-hit-2", RIGHT);
    rig.cx.simulate_keystrokes("escape");
    let first = shown(a.clone());
    rig.until_clocked("the editor of the preview", |cx| first(cx).is_some());
    let view = first(&mut rig.cx).unwrap();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.cursor(cx).line), 1, "on the selected usage");
    let marked = panel.read_with(&rig.cx, |p, cx| p.editor_preview().unwrap().read(cx).marked(cx));
    assert_eq!(marked, vec![4..5]);
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).is_none()), "no tab is opened for it");

    // Typing goes to the document, not to the list, and the results follow it.
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.simulate_input("new\n");
    rig.until("the results below the typed line", |cx| panel.read_with(cx, |p, _| p.listed_hits()[1].1) == 2);
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.cursor(cx).line), 2, "the caret stays where it was typing");
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "x 0\nx 1\nx 2\n", "unsaved");

    rig.cx.simulate_keystrokes("f4");
    let ws = rig.ws.clone();
    rig.until("the source", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.run_until_parked();
    let tab = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    assert_eq!(tab.read_with(&rig.cx, |v, cx| (v.text(cx), v.cursor(cx).line)), ("x 0\nnew\nx 1\nx 2\n".into(), 2));

    // F4 right after typing: the tab has not got the text yet.
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| s.insert("more\n", window, cx));
        window.dispatch_action(Box::new(ide_gpui::navigate::search::ResultOpen), cx);
    });
    let found = |cx: &gpui_kit::VisualTestContext| tab.read_with(cx, |v, cx| (v.text(cx), v.cursor(cx).line));
    rig.until("the typed line in the tab", |cx| found(cx).0.contains("more"));
    rig.until("the caret", |cx| found(cx).1 != 2);
    assert_eq!(found(&rig.cx), ("x 0\nnew\nmore\nx 1\nx 2\n".into(), 3));
    // Another file takes the place of the first.
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(4, cx)));
    let second = shown(b);
    rig.until_clocked("the other file", |cx| second(cx).is_some());
}

#[gpui_kit::test]
fn a_long_line_stays_in_its_row(cx: &mut TestAppContext) {
    let line = format!("needle {}\n", "and more words ".repeat(40));
    let mut rig = rig_with(cx, &[("a.txt", line.as_bytes())]);
    let panel = popup_panel(&mut rig, false);
    rig.cx.simulate_input("needle");
    rig.cx.executor().advance_clock(DEBOUNCE);
    rig.until("the match", move |cx| panel.read_with(cx, |p, _| p.groups().len() == 1 && !p.is_running()));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let row = rig.cx.debug_bounds("search-hit-1").expect("the row");
    let text = rig.cx.debug_bounds("search-hit-text-1").expect("its text");
    assert!(text.top() >= row.top() && text.bottom() <= row.bottom(), "{text:?} leaves {row:?}");
}
