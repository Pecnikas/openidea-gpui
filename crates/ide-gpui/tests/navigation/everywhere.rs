//! Search Everywhere: tabs, sections, streaming text results, actions.

use crate::common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::navigate::everywhere::{Everywhere, Sec, Tab};

fn show(rig: &mut Rig) -> Entity<Everywhere> {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.search_everywhere(Tab::All, window, cx)));
    rig.cx.run_until_parked();
    rig.ws.read_with(&rig.cx, |w, _| w.everywhere().clone())
}

#[gpui_kit::test]
fn typing_fills_sections_and_a_command_picks_a_tab(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("needle.txt", b"say needle here\n"), ("other.txt", b"nothing\n")]);
    let e = show(&mut rig);
    assert!(e.read_with(&rig.cx, |e, _| e.is_open()));
    rig.cx.simulate_input("needle");
    let probe = e.clone();
    rig.until("file and text results", |cx| {
        probe.read_with(cx, |e, _| !e.entries(Sec::Files).is_empty() && !e.entries(Sec::Text).is_empty())
    });
    e.read_with(&rig.cx, |e, _| {
        assert_eq!(e.entries(Sec::Files)[0].label, "needle.txt");
        assert_eq!(e.entries(Sec::Text)[0].label, "say needle here");
        assert_eq!(e.titles()[0..2], ["Files", "Text"]);
    });

    rig.cx.update(|window, cx| e.update(cx, |e, cx| e.input().clone().update(cx, |i, cx| i.set_value("", window, cx))));
    rig.cx.simulate_input("/actions go to");
    rig.cx.run_until_parked();
    e.read_with(&rig.cx, |e, _| {
        assert_eq!(e.tab(), Tab::Actions);
        let labels: Vec<_> = e.entries(Sec::Actions).iter().map(|a| a.label.as_str()).collect();
        assert!(labels.contains(&"Go to Class"), "{labels:?}");
        assert!(e.entries(Sec::Files).is_empty());
    });
}

#[gpui_kit::test]
fn find_action_lists_extract_interface_and_extract_superclass(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    let e = show(&mut rig);
    rig.cx.simulate_input("/actions extract");
    rig.cx.run_until_parked();
    e.read_with(&rig.cx, |e, _| {
        let labels: Vec<_> = e.entries(Sec::Actions).iter().map(|a| a.label.as_str()).collect();
        for name in ["Extract Interface", "Extract Superclass"] {
            assert!(labels.contains(&name), "{labels:?}");
        }
    });
}

/// No menu of the menu bar has them; they are offered when the editor had the keyboard.
#[gpui_kit::test]
fn find_action_lists_the_refactorings_of_the_editor(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    let found = |rig: &mut Rig| {
        let e = show(rig);
        ["Pull Members Up", "Push Members Down", "Safe Delete", "Inline"].map(|name| {
            rig.cx.update(|window, cx| {
                e.update(cx, |e, cx| e.input().clone().update(cx, |i, cx| i.set_value("", window, cx)))
            });
            rig.cx.simulate_input(&format!("/actions {name}"));
            rig.cx.run_until_parked();
            e.read_with(&rig.cx, |e, _| e.entries(Sec::Actions).iter().any(|a| a.label == name))
        })
    };
    assert_eq!(found(&mut rig), [false; 4], "nothing to refactor");
    let e = rig.ws.read_with(&rig.cx, |w, _| w.everywhere().clone());
    rig.cx.update(|window, cx| e.update(cx, |e, cx| e.close(window, cx)));

    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.run_until_parked();
    assert_eq!(found(&mut rig), [true; 4]);
}

#[gpui_kit::test]
fn a_slash_lists_commands_and_choosing_one_switches_the_tab(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("needle.txt", b"x\n")]);
    let e = show(&mut rig);
    assert!(rig.cx.debug_bounds("se-hint").is_some(), "the All tab says how to see the commands");
    rig.cx.simulate_input("/fi");
    rig.cx.run_until_parked();
    e.read_with(&rig.cx, |e, _| {
        let labels: Vec<_> = e.entries(Sec::Commands).iter().map(|c| (c.label.as_str(), c.detail.as_str())).collect();
        assert_eq!(labels, [("/files", "Files")]);
        assert!(e.entries(Sec::Files).is_empty());
    });
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    e.read_with(&rig.cx, |e, _| {
        assert_eq!(e.tab(), Tab::Files);
        assert!(e.entries(Sec::Commands).is_empty());
    });
    assert!(rig.cx.debug_bounds("se-hint").is_none());
}

#[gpui_kit::test]
fn choosing_a_file_opens_it(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("needle.txt", b"say needle here\n")]);
    let e = show(&mut rig);
    rig.cx.simulate_input("/files needle");
    let probe = e.clone();
    rig.until("the file", |cx| probe.read_with(cx, |e, _| !e.entries(Sec::Files).is_empty()));
    rig.cx.update(|window, cx| e.update(cx, |e, cx| e.choose(0, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    assert!(!e.read_with(&rig.cx, |e, _| e.is_open()));
}

#[gpui_kit::test]
fn the_funnel_of_the_files_tab_leaves_out_a_file_type(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("note.txt", b"x\n"), ("note.md", b"x\n")]);
    let e = show(&mut rig);
    rig.cx.simulate_input("/files note");
    let probe = e.clone();
    rig.until("both files", |cx| probe.read_with(cx, |e, _| e.entries(Sec::Files).len() == 2));
    let click = |rig: &mut Rig, selector: &'static str| {
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center();
        rig.cx.simulate_click(at, gpui_kit::Modifiers::none());
        rig.cx.run_until_parked();
    };
    click(&mut rig, "se-filter");
    click(&mut rig, "se-filter-row-0");
    assert!(e.read_with(&rig.cx, |e, _| e.is_open()), "the click on the popup row went through to the result under it");
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs().is_empty()));
    let probe = e.clone();
    rig.until("only the text file", |cx| probe.read_with(cx, |e, _| e.entries(Sec::Files).len() == 1));
    e.read_with(&rig.cx, |e, cx| {
        assert_eq!(e.entries(Sec::Files)[0].label, "note.txt");
        assert!(e.filter_active(cx));
    });
}

#[gpui_kit::test]
fn an_action_row_shows_its_shortcut(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"a\n")]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    show(&mut rig);
    rig.cx.simulate_input("/actions go to class");
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("entry-keys").is_some(), "Go to Class shows its shortcut");
}

#[gpui_kit::test]
fn cmd_shift_a_opens_search_everywhere_on_actions(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"a\n")]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    rig.cx.simulate_keystrokes("cmd-shift-a");
    rig.cx.run_until_parked();
    let e = rig.ws.read_with(&rig.cx, |w, _| w.everywhere().clone());
    e.read_with(&rig.cx, |e, _| {
        assert!(e.is_open());
        assert_eq!(e.tab(), Tab::Actions);
    });
}

#[gpui_kit::test]
fn the_preview_button_shows_the_lines_of_the_selected_file(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("needle.txt", b"say needle here\nsecond\n")]);
    let e = show(&mut rig);
    rig.cx.simulate_input("/files needle");
    let probe = e.clone();
    rig.until("the file", |cx| probe.read_with(cx, |e, _| !e.entries(Sec::Files).is_empty()));
    rig.cx.update(|window, _| window.refresh());
    let at = rig.cx.debug_bounds("se-preview").expect("the preview button").center();
    rig.cx.simulate_click(at, gpui_kit::Modifiers::none());
    let probe = e.clone();
    rig.until("the preview", |cx| probe.read_with(cx, |e, _| !e.preview_lines().is_empty()));
    assert_eq!(e.read_with(&rig.cx, |e, _| e.preview_lines()), vec!["say needle here", "second"]);
}

#[gpui_kit::test]
fn the_endpoints_tab_lists_the_routes_of_the_project_and_enter_opens_the_handler(cx: &mut TestAppContext) {
    let java = "@RestController\n@RequestMapping(\"/api\")\nclass Menu {\n    @GetMapping(\"/menu/{id}\")\n    String one() { return \"\"; }\n}\n";
    let mut rig = rig_with(cx, &[("src/Menu.java", java.as_bytes()), ("src/Plain.java", b"class Plain {}\n")]);
    rig.trust();
    let e = show(&mut rig);
    rig.cx.simulate_input("/endpoints menu");
    assert!(
        e.read_with(&rig.cx, |e, _| e.entries(Sec::Endpoints).is_empty()),
        "the list waits for the typing to pause"
    );
    rig.cx.run_until_parked();
    rig.cx.executor().advance_clock(std::time::Duration::from_millis(200));
    let probe = e.clone();
    // The query starts over when the project's index changes, after another pause.
    rig.until_clocked("the endpoint", |cx| probe.read_with(cx, |e, _| !e.entries(Sec::Endpoints).is_empty()));
    e.read_with(&rig.cx, |e, _| {
        assert_eq!(e.tab(), Tab::Endpoints);
        assert_eq!(e.entries(Sec::Endpoints)[0].label, "GET /api/menu/{id}");
        assert!(e.entries(Sec::Endpoints)[0].detail.starts_with("Menu.one"));
    });
    rig.cx.simulate_keystrokes("enter");
    let ws = rig.ws.clone();
    rig.until("the handler file", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
}

#[gpui_kit::test]
fn a_trailing_slash_lists_only_the_matching_folders(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("app/widgets/needle.txt", b"widgets\n"), ("widgets.txt", b"widgets\n")]);
    let e = show(&mut rig);
    let labels = |e: &Everywhere| -> Vec<(String, &'static str)> {
        e.entries(Sec::Files).iter().map(|f| (f.label.clone(), f.icon)).collect()
    };
    rig.cx.simulate_input("widgets");
    let probe = e.clone();
    rig.until("the files", |cx| {
        probe.read_with(cx, |e, _| labels(e).iter().any(|l| l.0 == "widgets.txt") && !e.entries(Sec::Text).is_empty())
    });
    rig.cx.simulate_input("/");
    let probe = e.clone();
    rig.until("the folder", |cx| probe.read_with(cx, |e, _| labels(e) == [("widgets".to_owned(), "folder")]));
    assert!(e.read_with(&rig.cx, |e, _| e.entries(Sec::Text).is_empty()), "folders only");

    rig.cx.simulate_keystrokes("enter");
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let folder = rig.project().join("app/widgets");
    rig.until("the folder in the tree", |cx| tree.read_with(cx, |t, _| t.selected() == Some(folder.as_path())));
}

/// A stored (uncompressed) zip holding empty files with these names.
fn empty_zip(names: &[&str]) -> Vec<u8> {
    let (mut local, mut central) = (Vec::new(), Vec::new());
    for name in names {
        let offset = local.len() as u32;
        let size = (name.len() as u16).to_le_bytes();
        local.extend(
            [b"PK\x03\x04\x0a\0\0\0\0\0\0\0\x21\0".as_slice(), &[0; 12], &size, &[0; 2], name.as_bytes()].concat(),
        );
        central.extend([b"PK\x01\x02\x0a\0\x0a\0\0\0\0\0\0\0\x21\0".as_slice(), &[0; 12], &size, &[0; 12]].concat());
        central.extend([offset.to_le_bytes().as_slice(), name.as_bytes()].concat());
    }
    let count = (names.len() as u16).to_le_bytes();
    let (at, len) = ((local.len() as u32).to_le_bytes(), (central.len() as u32).to_le_bytes());
    [local, central, [b"PK\x05\x06\0\0\0\0".as_slice(), &count, &count, &len, &at, &[0; 2]].concat()].concat()
}

#[gpui_kit::test]
fn files_with_non_project_items_list_the_entries_of_library_archives(cx: &mut TestAppContext) {
    let jar = empty_zip(&["com/acme/Gadget.class", "gadget.properties"]);
    let mut rig = rig_with(cx, &[("gadget.txt", b"x\n"), ("lib/acme.jar", &jar)]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let e = show(&mut rig);
    let root = ide_vfs::archive_root(&rig.project().join("lib/acme.jar"));
    rig.cx.update(|window, cx| {
        e.update(cx, |e, cx| {
            e.set_libraries(vec![root]);
            e.set_tab(Tab::Files, window, cx);
        })
    });
    let labels = |e: &Everywhere| e.entries(Sec::Files).iter().map(|f| f.label.clone()).collect::<Vec<_>>();
    rig.cx.simulate_input("gadget");
    let probe = e.clone();
    rig.until("the project's file", |cx| probe.read_with(cx, |e, _| labels(e) == ["gadget.txt"]));
    rig.cx.simulate_keystrokes("alt-n");
    let probe = e.clone();
    rig.until("the library's entries", |cx| {
        probe.read_with(cx, |e, _| labels(e) == ["gadget.txt", "gadget.properties", "Gadget.class"])
    });
    let row = rig.cx.debug_bounds("se-non-project").expect("the checkbox").center();
    rig.cx.simulate_click(row, gpui_kit::Modifiers::none());
    let probe = e.clone();
    rig.until("the project only", |cx| probe.read_with(cx, |e, _| labels(e) == ["gadget.txt"]));
}

#[gpui_kit::test]
fn a_file_with_a_line_and_column_opens_there(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("needle.txt", b"one\ntwo\nthree\n")]);
    let e = show(&mut rig);
    rig.cx.simulate_input("\"needle.txt\":2:3");
    let probe = e.clone();
    rig.until("the file", |cx| probe.read_with(cx, |e, _| !e.entries(Sec::Files).is_empty()));
    let at = e.read_with(&rig.cx, |e, _| e.entries(Sec::Files)[0].pos);
    assert_eq!(at, Some(ide_core::Pos::new(1, 2)));
    rig.cx.simulate_keystrokes("enter");
    let ws = rig.ws.clone();
    rig.until("the caret", |cx| {
        let at = ws.read_with(cx, |w, cx| w.active_editor(cx).map(|v| v.read(cx).cursor(cx)));
        at.is_some_and(|p| (p.line, p.character) == (1, 2))
    });
}

#[gpui_kit::test]
fn an_arithmetic_query_shows_its_result_first_and_enter_copies_it(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    let e = show(&mut rig);
    rig.cx.simulate_input("1024 * 4");
    rig.cx.run_until_parked();
    assert_eq!(e.read_with(&rig.cx, |e, _| e.result().map(str::to_owned)).as_deref(), Some("4096"));
    assert!(rig.cx.debug_bounds("calculator-result").is_some());
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert_eq!(rig.cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("4096"));
    assert!(!e.read_with(&rig.cx, |e, _| e.is_open()));
}

#[gpui_kit::test]
fn a_pasted_path_outside_the_project_is_listed_first_and_opens_at_its_line(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("plan.md", b"inside\n")]);
    let notes = rig.dir.path().join("my notes");
    std::fs::create_dir(&notes).unwrap();
    let file = notes.join("plan.md");
    std::fs::write(&file, "one\ntwo\n").unwrap();
    let url = url::Url::from_file_path(&file).unwrap().to_string();
    let e = show(&mut rig);
    let query = |rig: &mut Rig, text: String| {
        let e = e.clone();
        rig.cx.update(|window, cx| {
            e.update(cx, |e, cx| e.input().clone().update(cx, |i, cx| i.set_value("", window, cx)))
        });
        rig.cx.simulate_input(&text);
    };
    for text in [file.display().to_string(), url, format!("{}:2", file.display())] {
        query(&mut rig, text.clone());
        let (probe, file) = (e.clone(), file.clone());
        rig.until(&text, |cx| {
            probe.read_with(cx, |e, _| e.entries(Sec::Files).first().is_some_and(|f| f.path == file))
        });
    }
    rig.cx.simulate_keystrokes("enter");
    let ws = rig.ws.clone();
    rig.until("the caret in the file", |cx| {
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| v.read(cx).path == file && v.read(cx).cursor(cx).line == 1)
        })
    });

    let e = show(&mut rig);
    rig.cx.simulate_input(&notes.join("gone.md").display().to_string());
    rig.settle(std::time::Duration::from_millis(300));
    assert!(e.read_with(&rig.cx, |e, _| e.entries(Sec::Files).is_empty()));
}

#[gpui_kit::test]
fn a_name_typed_in_the_wrong_keyboard_layout_is_found(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("main.txt", b"x\n"), ("ьфшт.txt", b"x\n")]);
    let e = show(&mut rig);
    rig.cx.simulate_keystrokes("m->ь a->ф i->ш n->т");
    let probe = e.clone();
    let labels = |e: &Everywhere| e.entries(Sec::Files).iter().map(|f| f.label.clone()).collect::<Vec<_>>();
    rig.until("both files, the name as typed first", |cx| {
        probe.read_with(cx, |e, _| labels(e) == ["ьфшт.txt", "main.txt"])
    });
}

#[gpui_kit::test]
fn files_with_non_project_items_list_the_files_of_library_folders(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("gadget.txt", b"x\n")]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let library = rig.dir.path().join("site-packages");
    std::fs::create_dir_all(library.join("acme")).unwrap();
    std::fs::write(library.join("acme/gadget.py"), "").unwrap();
    let e = show(&mut rig);
    let project = rig.project();
    rig.cx.update(|window, cx| {
        e.update(cx, |e, cx| {
            // The project itself, as a library folder in it that is not excluded.
            e.set_libraries(vec![library.clone(), project]);
            e.set_tab(Tab::Files, window, cx);
        })
    });
    rig.cx.simulate_input("gadget");
    rig.cx.simulate_keystrokes("alt-n");
    let probe = e.clone();
    rig.until("the library's file, and the project's once", |cx| {
        probe.read_with(cx, |e, _| {
            let labels: Vec<_> = e.entries(Sec::Files).iter().map(|f| f.label.as_str()).collect();
            labels == ["gadget.txt", "gadget.py"]
        })
    });
}

#[gpui_kit::test]
fn a_search_starts_with_the_one_line_selected_in_the_editor(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"say needle here\nmore\n")]);
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.run_until_parked();
    let state = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap().read_with(&rig.cx, |v, _| v.state.clone());
    let mut query = |range: std::ops::Range<usize>| {
        state.update_in(&mut rig.cx, |s, window, cx| {
            s.focus(window, cx);
            s.set_selected_range(range, cx);
        });
        let e = show(&mut rig);
        let everywhere = e.read_with(&rig.cx, |e, cx| e.input().read(cx).value().to_string());
        rig.cx.simulate_input("z");
        let typed = e.read_with(&rig.cx, |e, cx| e.input().read(cx).value().to_string());
        assert_eq!(typed, "z", "typing replaces it");
        rig.cx.update(|window, cx| e.update(cx, |e, cx| e.close(window, cx)));
        rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.find_in_files(false, window, cx)));
        rig.cx.run_until_parked();
        let popup = rig.ws.read_with(&rig.cx, |w, _| w.find_popup().clone());
        let panel = popup.read_with(&rig.cx, |p, _| p.panel().clone());
        let find = panel.read_with(&rig.cx, |p, cx| p.query_input().read(cx).value().to_string());
        rig.cx.update(|window, cx| popup.update(cx, |p, cx| p.close(window, cx)));
        (everywhere, find)
    };
    assert_eq!(query(4..10), ("needle".into(), "needle".into()));
    assert_eq!(query(4..18), (String::new(), "needle".into()), "two lines are no query");
}

#[test]
fn a_query_that_ends_with_a_separator_looks_for_folders() {
    use ide_gpui::navigate::everywhere::directories;
    assert_eq!(directories(Tab::All, "src/"), Some("src"));
    assert_eq!(directories(Tab::Files, "src\\"), cfg!(windows).then_some("src"));
}

#[gpui_kit::test]
fn tab_moves_through_the_tabs_and_keeps_the_query(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let e = show(&mut rig);
    rig.cx.simulate_input("a");
    let tab = |rig: &Rig| e.read_with(&rig.cx, |e, cx| (e.tab(), e.input().read(cx).value().to_string()));
    rig.cx.simulate_keystrokes("tab tab");
    assert_eq!(tab(&rig), (Tab::Files, "a".into()));
    rig.cx.simulate_keystrokes("shift-tab shift-tab shift-tab");
    assert_eq!(tab(&rig), (Tab::Text, "a".into()), "around the end");
    rig.cx.simulate_keystrokes("tab");
    assert_eq!(tab(&rig).0, Tab::All);
}

/// The popups are drawn under a question: they stay closed until it is answered.
#[gpui_kit::test]
fn the_search_popups_wait_for_an_open_question(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    let (ws, overlay) = (rig.ws.clone(), rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone()));
    let choices = vec![ide_gpui::ui::prompt::Choice::cancel()];
    let prompt = ide_gpui::ui::prompt::Prompt { title: "Allow?".into(), body: String::new(), input: None, choices };
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.ask(prompt, window, cx)));
    let open = |rig: &mut Rig| {
        rig.cx.update(|window, cx| {
            ws.update(cx, |w, cx| w.quick_open(ide_gpui::navigate::quick::Mode::Line, window, cx));
        });
        let line = rig.ws.read_with(&rig.cx, |w, cx| w.quick().read(cx).is_open());
        let e = show(rig);
        (line, e.read_with(&rig.cx, |e, _| e.is_open()))
    };
    assert_eq!(open(&mut rig), (false, false));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Cancel", window, cx)));
    assert_eq!(open(&mut rig), (true, true));
}

#[gpui_kit::test]
fn find_action_lists_every_tool_window_and_the_gitlab_accounts(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    let e = show(&mut rig);
    for tool in ide_gpui::shell::workspace::ToolId::ALL {
        assert!(tool.action().is_some(), "no action shows {}", tool.label());
    }
    for (query, name) in [("maven", "Maven"), ("gradle", "Gradle"), ("gitlab acc", "GitLab Accounts")] {
        rig.cx.update(|window, cx| {
            e.update(cx, |e, cx| e.input().clone().update(cx, |i, cx| i.set_value("", window, cx)))
        });
        rig.cx.simulate_input(&format!("/actions {query}"));
        rig.cx.run_until_parked();
        let labels: Vec<_> =
            e.read_with(&rig.cx, |e, _| e.entries(Sec::Actions).iter().map(|a| a.label.clone()).collect());
        assert!(labels.iter().any(|l| l == name), "{query}: {labels:?}");
    }
}

#[gpui_kit::test]
fn a_search_without_results_says_so_once_it_is_over(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    let e = show(&mut rig);
    assert!(!e.read_with(&rig.cx, |e, cx| e.found_nothing(cx)), "nothing was asked");
    rig.cx.simulate_input("qqzzqqzz");
    assert!(!e.read_with(&rig.cx, |e, cx| e.found_nothing(cx)), "still searching");
    rig.until_clocked("the end of the search", |cx| e.read_with(cx, |e, cx| e.found_nothing(cx)));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("se-nothing").is_some());
}

/// Two search popups at once: the one below would stay when a file was chosen in the other.
#[gpui_kit::test]
fn going_to_a_file_replaces_search_everywhere(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("needle.txt", b"x\n")]);
    let e = show(&mut rig);
    rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| w.quick_open(ide_gpui::navigate::quick::Mode::Files, window, cx));
    });
    rig.cx.run_until_parked();
    assert!(!e.read_with(&rig.cx, |e, _| e.is_open()));
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.quick().read(cx).is_open()));

    show(&mut rig);
    assert!(!rig.ws.read_with(&rig.cx, |w, cx| w.quick().read(cx).is_open()));
}
