//! Every diff is made of editors: brackets, navigation, search, keys and folds on both sides of a commit, a branch and
//! the index, side by side and unified.

use crate::common;

use common::{Rig, git_cli, rig, rig_fake};
use gpui_kit::component::diff::{DiffLinePosition, DiffMode, DiffSide};
use gpui_kit::component::input::{EditorState, GoToDefinition};
use gpui_kit::{Action, Entity, Focusable as _, TestAppContext};
use ide_gpui::code::lsp::{GotoImplementation, GotoSuperMethod};
use ide_gpui::vcs::difftab::{ChainFile, DiffTab, Poster, WORKING_TREE};
use ide_gpui::vcs::git::{Git, RepoState};
use std::path::{Path, PathBuf};

fn git_of(rig: &Rig) -> Entity<Git> {
    rig.ws.read_with(&rig.cx, |w, cx| w.git_bar().read(cx).git().clone())
}

/// Makes the project a repository with everything in it committed.
fn commit_all(rig: &mut Rig) -> PathBuf {
    let git = git_of(rig);
    let wait = |rig: &mut Rig, what: &str, state: RepoState| {
        let git = git.clone();
        rig.until(what, |cx| git.read_with(cx, |g, _| g.busy.is_none() && g.repo == state));
    };
    wait(rig, "no repository", RepoState::NotRepo);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.init_repository(cx)));
    wait(rig, "the repository", RepoState::Repo);
    let dir = rig.project();
    for args in [
        ["config", "user.name", "Tester"],
        ["config", "user.email", "t@example.com"],
        ["config", "commit.gpgsign", "false"],
    ] {
        git_cli(&dir, &args);
    }
    commit(rig, "first");
    dir
}

fn commit(rig: &Rig, message: &str) {
    git_cli(&rig.project(), &["add", "-A"]);
    git_cli(&rig.project(), &["commit", "-qm", message]);
}

fn refresh(rig: &mut Rig) {
    let git = git_of(rig);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    rig.until("git", |cx| git.read_with(cx, |g, _| g.busy.is_none()));
}

fn tab(rig: &Rig) -> Entity<DiffTab> {
    rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).diff_tab().expect("a diff").0)
}

fn show_revs(rig: &mut Rig, files: &[&str], to: &str, mode: DiffMode) -> Entity<DiffTab> {
    let dir = rig.project();
    let chain: Vec<_> = files.iter().map(|f| ChainFile { path: dir.join(f), old: None }).collect();
    let to = to.to_owned();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.open_revs_diff(chain, 0, "HEAD^".into(), to, cx)));
    let tab = tab(rig);
    rig.cx.update(|_, cx| tab.update(cx, |t, cx| t.set_mode(mode, cx)));
    mounted(rig, &tab);
    tab
}

fn mounted(rig: &mut Rig, tab: &Entity<DiffTab>) {
    let tab = tab.clone();
    rig.until_clocked("the editors", |cx| {
        tab.read_with(cx, |t, cx| !t.is_loading() && (t.unified().is_some() || t.right(cx).is_some()))
    });
    frames(rig);
}

fn frames(rig: &mut Rig) {
    for _ in 0..4 {
        rig.cx.run_until_parked();
        rig.cx.update(|window, _| window.refresh());
    }
    rig.cx.run_until_parked();
}

fn linked(rig: &mut Rig, tab: &Entity<DiffTab>) {
    let tab = tab.clone();
    rig.until_clocked("the document that answers", |cx| tab.read_with(cx, |t, _| t.is_linked()));
}

/// The editors of a diff, older version first.
fn editors(rig: &Rig, tab: &Entity<DiffTab>) -> Vec<Entity<EditorState>> {
    tab.read_with(&rig.cx, |t, cx| match t.unified() {
        Some(unified) => vec![unified.clone()],
        None => vec![t.left().unwrap().clone(), t.right(cx).unwrap()],
    })
}

/// Puts the caret `into` bytes into the first `word` and gives the editor the keyboard.
fn caret(rig: &mut Rig, state: &Entity<EditorState>, word: &str, into: usize) {
    rig.cx.update(|window, cx| {
        let focus = state.update(cx, |s, cx| {
            let text = s.text().to_string();
            let at = text.find(word).unwrap_or_else(|| panic!("no {word} in {text}")) + into;
            s.set_selected_range(at..at, cx);
            s.focus_handle(cx)
        });
        window.focus(&focus, cx);
    });
    frames(rig);
}

fn act(rig: &mut Rig, action: impl Action) {
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(action), cx));
    rig.cx.run_until_parked();
}

fn bind_keys(rig: &mut Rig) {
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
}

fn row(rig: &Rig, state: &Entity<EditorState>) -> usize {
    state.read_with(&rig.cx, |s, _| s.cursor_position().line as usize)
}

fn numbered(n: usize) -> String {
    (1..=n).map(|i| format!("line {i}\n")).collect()
}

const OLD: &str = "fn a() {\n    old(1);\n}\nfn b() {\n    same();\n}\n";
const NEW: &str = "fn a() {\n    newer({ 1 });\n}\nfn b() {\n    same();\n}\n";

#[gpui_kit::test]
fn brackets_are_paired_on_both_sides_of_a_commit_in_both_viewers(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    std::fs::write(rig.project().join("a.rs"), OLD).unwrap();
    commit_all(&mut rig);
    std::fs::write(rig.project().join("a.rs"), NEW).unwrap();
    commit(&rig, "second");
    for mode in [DiffMode::Split, DiffMode::Unified] {
        let tab = show_revs(&mut rig, &["a.rs"], "HEAD", mode);
        for state in editors(&rig, &tab) {
            let text = state.read_with(&rig.cx, |s, _| s.text().to_string());
            let pair = (text.find("{\n    ").unwrap(), text.find("}\nfn").unwrap());
            let marked = |rig: &Rig| {
                let side = |t: &DiffTab, cx: &gpui_kit::App| t.side(&state).expect("no document").braces(cx);
                let marks = tab.read_with(&rig.cx, side);
                marks.iter().map(|r| r.start).collect::<Vec<_>>()
            };
            // The lines of the other version between the two do not count.
            caret(&mut rig, &state, "}\nfn", 1);
            assert_eq!(marked(&rig), [pair.0, pair.1], "{mode:?}, behind the closing one in {text}");
            caret(&mut rig, &state, "{\n    ", 0);
            assert_eq!(marked(&rig), [pair.0, pair.1], "{mode:?}, before the opening one");
            caret(&mut rig, &state, "same", 1);
            assert!(marked(&rig).is_empty(), "{mode:?}");
        }
    }
}

const SHAPES: &str = "class Shape\nclass Round < Shape\nplain\nlast\n";

#[gpui_kit::test]
fn an_unchanged_line_of_a_commit_leads_to_the_implementations(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", SHAPES.as_bytes())]);
    commit_all(&mut rig);
    std::fs::write(rig.project().join("a.fk"), SHAPES.replace("plain", "fancy")).unwrap();
    commit(&rig, "second");
    // The working tree went on since: the lines of the commit stand lower there.
    std::fs::write(rig.project().join("a.fk"), format!("new\nnew\n{}", SHAPES.replace("plain", "fancy"))).unwrap();
    refresh(&mut rig);
    for mode in [DiffMode::Split, DiffMode::Unified] {
        let sides = if mode == DiffMode::Split { 2 } else { 1 };
        for side in 0..sides {
            let tab = show_revs(&mut rig, &["a.fk"], "HEAD", mode);
            linked(&mut rig, &tab);
            let state = editors(&rig, &tab)[side].clone();
            // The arrows of the gutter are on the lines the working tree has too.
            rig.until_clocked("the arrows", |cx| tab.read_with(cx, |t, cx| t.arrows(&state, cx).contains(&(0, true))));
            caret(&mut rig, &state, "Shape", 1);
            act(&mut rig, GotoImplementation);
            let ws = rig.ws.clone();
            rig.until_clocked("the implementation", |cx| {
                ws.read_with(cx, |w, cx| {
                    let view = w.active_editor(cx)?;
                    let view = view.read(cx);
                    Some(view.path.ends_with("a.fk") && view.cursor(cx).line == 3)
                }) == Some(true)
            });
        }
    }
}

#[gpui_kit::test]
fn a_changed_line_finds_what_the_change_adds_in_the_diff_of_its_file(cx: &mut TestAppContext) {
    let files: [(&str, &[u8]); 2] = [("a.rs", b"fn a() {\n    one();\n}\n"), ("b.rs", b"fn b() {}\n")];
    let mut rig = common::rig_with(cx, &files);
    rig.trust();
    commit_all(&mut rig);
    std::fs::write(rig.project().join("a.rs"), "fn a() {\n    Added::new();\n}\n").unwrap();
    std::fs::write(rig.project().join("b.rs"), "fn b() {}\n\npub struct Added {}\n").unwrap();
    commit(&rig, "second");
    // The commit is not checked out.
    git_cli(&rig.project(), &["branch", "change"]);
    git_cli(&rig.project(), &["reset", "-q", "--hard", "HEAD^"]);
    refresh(&mut rig);
    let dir = rig.project();
    let chain = ["a.rs", "b.rs"].map(|f| ChainFile { path: dir.join(f), old: None }).to_vec();
    rig.cx.update(|_, cx| {
        rig.ws.update(cx, |w, cx| w.open_revs_diff(chain, 0, "HEAD".into(), "change".into(), cx));
    });
    let tab = tab(&rig);
    mounted(&mut rig, &tab);
    let right = editors(&rig, &tab)[1].clone();
    caret(&mut rig, &right, "Added", 1);
    act(&mut rig, GotoSuperMethod);
    let said = rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).log().last().map(|e| e.text.clone()));
    assert!(said.is_some_and(|text| text.contains("not in the working tree")), "what cannot be answered says so");
    act(&mut rig, GoToDefinition);
    let there = tab.clone();
    rig.until_clocked("the other file", |cx| there.read_with(cx, |t, cx| t.file_index() == 1 && t.right(cx).is_some()));
    frames(&mut rig);
    let right = editors(&rig, &tab)[1].clone();
    let at = right.read_with(&rig.cx, |s, _| s.cursor_position());
    assert_eq!(at.line, 2, "the line of the struct: {at:?}");
    assert!(rig.cx.update(|window, cx| right.read(cx).focus_handle(cx).is_focused(window)));
}

/// The styles of the whole text, without the runs that have none.
fn colours(rig: &Rig, state: &Entity<EditorState>) -> Vec<(String, gpui_kit::HighlightStyle)> {
    state.read_with(&rig.cx, |s, _| {
        let text = s.text().to_string();
        let styles = s.syntax_styles(&(0..text.len())).into_iter();
        let named = styles.filter(|(_, style)| *style != Default::default());
        named.map(|(range, style)| (text[range].to_owned(), style)).collect()
    })
}

#[gpui_kit::test]
fn a_file_has_the_colours_of_its_editor_in_every_viewer(cx: &mut TestAppContext) {
    let files: [(&str, &str); 3] = [
        ("Dockerfile", "FROM rust:1 AS build\nRUN cargo build\nCOPY --from=build /a /b\n"),
        ("main.dart", "class A extends B {\n  final int x = 1;\n  void go() => print('x');\n}\n"),
        ("Main.kt", "data class A(val x: Int)\nfun go() {\n    val a = listOf(1).map { it + 1 }\n}\n"),
    ];
    let mut rig = common::rig_with(cx, &files.map(|(name, text)| (name, text.as_bytes())));
    rig.trust();
    commit_all(&mut rig);
    for (name, text) in files {
        std::fs::write(rig.project().join(name), format!("{text}\n")).unwrap();
    }
    commit(&rig, "second");
    for (name, _) in files {
        let path = rig.project().join(name);
        rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(path.clone(), None, window, cx)));
        let ws = rig.ws.clone();
        rig.until("the file", |cx| {
            ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == path))
        });
        frames(&mut rig);
        let doc = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).state.clone());
        let expected = colours(&rig, &doc);
        assert!(expected.len() > 2, "{name} has colours: {expected:?}");
        for mode in [DiffMode::Split, DiffMode::Unified] {
            let tab = show_revs(&mut rig, &[name], "HEAD", mode);
            for (i, state) in editors(&rig, &tab).into_iter().enumerate() {
                assert_eq!(colours(&rig, &state), expected, "{name}, {mode:?}, editor {i}");
            }
        }
    }
}

#[gpui_kit::test]
fn the_sides_stay_level_under_usage_rows_and_changes_of_other_length(cx: &mut TestAppContext) {
    let old: String = (0..12).map(|i| format!("class C{i}\n  body {i}\n")).collect();
    let (mut rig, _) = rig_fake(cx, &[("a.fk", old.as_bytes())]);
    commit_all(&mut rig);
    let new = old.replace("  body 2\n", "  two\n  more\n  lines\n").replace("  body 5\n", "");
    std::fs::write(rig.project().join("a.fk"), &new).unwrap();
    refresh(&mut rig);
    let path = rig.project().join("a.fk");
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.open_diff(path, cx)));
    let tab = tab(&rig);
    rig.cx.update(|_, cx| tab.update(cx, |t, cx| t.set_mode(DiffMode::Split, cx)));
    let live = tab.clone();
    rig.until_clocked("the document", |cx| live.read_with(cx, |t, _| t.doc().is_some()));
    rig.cx.update(|_, cx| tab.update(cx, |t, cx| t.set_folded(false, cx)));
    let doc = tab.read_with(&rig.cx, |t, _| t.doc().unwrap().clone());
    rig.until_clocked("the usage rows", |cx| doc.read_with(cx, |d, _| !d.lens.rows.borrow().is_empty()));
    frames(&mut rig);
    let states = editors(&rig, &tab);
    let at = |rig: &Rig, side: usize, line: usize| {
        states[side].read_with(&rig.cx, |s, _| s.display_map().buffer_line_to_display_row(line))
    };
    let hunks = tab.read_with(&rig.cx, |t, _| t.hunks().to_vec());
    for (i, line) in old.lines().enumerate().filter(|(i, _)| !hunks.iter().any(|h| h.old.contains(i))) {
        let j = new.lines().position(|l| l == line).unwrap();
        assert_eq!(at(&rig, 0, i), at(&rig, 1, j), "{line}");
    }
}

#[gpui_kit::test]
fn the_keys_of_the_diff_work_where_no_side_is_a_document(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    std::fs::write(rig.project().join("a.txt"), numbered(60)).unwrap();
    std::fs::write(rig.project().join("b.txt"), numbered(5)).unwrap();
    commit_all(&mut rig);
    std::fs::write(rig.project().join("a.txt"), numbered(60).replace("line 20\n", "XX\n").replace("line 50\n", "YY\n"))
        .unwrap();
    std::fs::write(rig.project().join("b.txt"), "other\n").unwrap();
    commit(&rig, "second");
    bind_keys(&mut rig);
    let (next, previous) = match cfg!(target_os = "macos") {
        true => ("ctrl-shift-right", "ctrl-shift-left"),
        false => ("alt-shift-right", "alt-shift-left"),
    };
    for (mode, rows) in [(DiffMode::Split, [19, 49]), (DiffMode::Unified, [19, 50])] {
        let tab = show_revs(&mut rig, &["a.txt", "b.txt"], "HEAD", mode);
        let state = editors(&rig, &tab).pop().unwrap();
        caret(&mut rig, &state, "line 1\n", 0);
        rig.cx.simulate_keystrokes("f7");
        assert_eq!(row(&rig, &state), rows[0], "{mode:?}");
        rig.cx.simulate_keystrokes("f7");
        assert_eq!(row(&rig, &state), rows[1], "{mode:?}");
        rig.cx.simulate_keystrokes("shift-f7");
        assert_eq!(row(&rig, &state), rows[0], "{mode:?}");
        let status = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).diff_caret(cx));
        assert_eq!(status, Some((20, 1)), "the status bar has the line of the file");

        rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-f" } else { "ctrl-f" });
        frames(&mut rig);
        let searched = rig.cx.update(|window, cx| !state.read(cx).focus_handle(cx).is_focused(window));
        assert!(searched, "the find panel has the keyboard");

        caret(&mut rig, &state, "line 1\n", 0);
        rig.cx.simulate_keystrokes(next);
        assert_eq!(tab.read_with(&rig.cx, |t, _| t.file_index()), 1, "{mode:?}");
        mounted(&mut rig, &tab);
        let state = editors(&rig, &tab).pop().unwrap();
        caret(&mut rig, &state, "other", 0);
        rig.cx.simulate_keystrokes(previous);
        assert_eq!(tab.read_with(&rig.cx, |t, _| t.file_index()), 0, "{mode:?}");
        mounted(&mut rig, &tab);
        linked(&mut rig, &tab);
        let state = editors(&rig, &tab).pop().unwrap();
        caret(&mut rig, &state, "line 30\n", 0);
        rig.cx.simulate_keystrokes("f4");
        let ws = rig.ws.clone();
        rig.until_clocked("the source", |cx| {
            ws.read_with(cx, |w, cx| {
                let view = w.active_editor(cx)?;
                let view = view.read(cx);
                Some(view.path.ends_with("a.txt") && view.cursor(cx).line == 29)
            }) == Some(true)
        });
    }
}

#[gpui_kit::test]
fn unchanged_parts_are_collapsed_on_both_sides_and_open_in_place(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    std::fs::write(rig.project().join("a.txt"), numbered(80)).unwrap();
    commit_all(&mut rig);
    std::fs::write(rig.project().join("a.txt"), numbered(80).replace("line 40\n", "XX\nYY\n")).unwrap();
    commit(&rig, "second");
    for mode in [DiffMode::Split, DiffMode::Unified] {
        let tab = show_revs(&mut rig, &["a.txt"], "HEAD", mode);
        let states = editors(&rig, &tab);
        let hidden = |rig: &Rig, line: usize| {
            states
                .iter()
                .map(|s| s.read_with(&rig.cx, |s, _| s.display_map().is_buffer_line_hidden(line)))
                .collect::<Vec<_>>()
        };
        assert!(hidden(&rig, 10).iter().all(|h| *h) && hidden(&rig, 70).iter().all(|h| *h), "{mode:?}");
        assert!(!hidden(&rig, 38).iter().any(|h| *h), "{mode:?}: the lines around the change stay");
        assert_eq!(tab.read_with(&rig.cx, |t, _| t.collapsed().len()), 2);
        let row = if mode == DiffMode::Split { "diff-left-collapsed-0" } else { "diff-unified-editor-collapsed-0" };
        common::press(&mut rig.cx, row, gpui_kit::MouseButton::Left, Default::default(), 1);
        frames(&mut rig);
        assert!(!hidden(&rig, 10).iter().any(|h| *h), "{mode:?}: open on both sides");
        assert!(hidden(&rig, 70).iter().all(|h| *h), "{mode:?}: the other part stays");
        rig.cx.update(|_, cx| tab.update(cx, |t, cx| t.set_folded(false, cx)));
        frames(&mut rig);
        assert!(!hidden(&rig, 70).iter().any(|h| *h), "{mode:?}");
        rig.cx.update(|_, cx| tab.update(cx, |t, cx| t.set_folded(true, cx)));
    }
}

#[gpui_kit::test]
fn a_comparison_with_the_working_tree_can_be_edited_and_one_of_two_commits_cannot(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    std::fs::write(rig.project().join("a.txt"), numbered(5)).unwrap();
    commit_all(&mut rig);
    std::fs::write(rig.project().join("a.txt"), numbered(6)).unwrap();
    commit(&rig, "second");
    let tab = show_revs(&mut rig, &["a.txt"], "HEAD", DiffMode::Split);
    assert!(tab.read_with(&rig.cx, |t, _| !t.editable() && t.doc().is_none()));
    let tab = show_revs(&mut rig, &["a.txt"], WORKING_TREE, DiffMode::Split);
    let live = tab.clone();
    rig.until_clocked("the document", |cx| live.read_with(cx, |t, _| t.doc().is_some()));
    let doc = tab.read_with(&rig.cx, |t, _| t.doc().unwrap().clone());
    rig.cx.update(|window, cx| {
        doc.update(cx, |d, cx| {
            d.state.update(cx, |s, cx| {
                s.set_selected_range(0..0, cx);
                s.replace("typed\n", window, cx);
            })
        })
    });
    rig.until_clocked("a second change", |cx| tab.read_with(cx, |t, _| !t.is_loading() && t.hunks().len() == 2));
}

#[gpui_kit::test]
fn only_the_selected_lines_of_a_change_are_staged(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    std::fs::write(rig.project().join("a.txt"), numbered(6)).unwrap();
    let dir = commit_all(&mut rig);
    let new = numbered(6).replace("line 2\nline 3\n", "two\nthree\n");
    std::fs::write(dir.join("a.txt"), &new).unwrap();
    refresh(&mut rig);
    let path = dir.join("a.txt");
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.open_diff(path, cx)));
    let tab = tab(&rig);
    rig.cx.update(|_, cx| tab.update(cx, |t, cx| t.set_mode(DiffMode::Unified, cx)));
    mounted(&mut rig, &tab);
    let state = editors(&rig, &tab).pop().unwrap();
    // One added row: the removed one it replaces is not selected.
    rig.cx.update(|_, cx| {
        state.update(cx, |s, cx| {
            let text = s.text().to_string();
            s.set_selected_range(text.find("three").unwrap()..text.find("three").unwrap() + 3, cx);
        });
        tab.update(cx, |t, cx| t.stage_selected_lines(cx));
    });
    let staged = |dir: &Path| git_cli(dir, &["show", ":a.txt"]);
    let at = dir.clone();
    rig.until("the index", |_| staged(&at) != numbered(6));
    assert_eq!(staged(&dir), numbered(6).replace("line 2\nline 3\n", "line 2\nline 3\nthree\n"));
}

#[gpui_kit::test]
fn a_comment_stands_beneath_its_line_and_one_is_written_at_the_caret(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    std::fs::write(rig.project().join("a.txt"), numbered(60)).unwrap();
    commit_all(&mut rig);
    std::fs::write(rig.project().join("a.txt"), numbered(60).replace("line 20\n", "XX\n")).unwrap();
    commit(&rig, "second");
    for mode in [DiffMode::Split, DiffMode::Unified] {
        let tab = show_revs(&mut rig, &["a.txt"], "HEAD", mode);
        let thread = ide_gpui::vcs::difftab::ReviewThread {
            id: 7,
            path: "a.txt".into(),
            line: Some(45),
            original_line: Some(45),
            side: DiffSide::Modified,
            start: None,
            comments: vec![ide_gpui::vcs::difftab::ReviewComment {
                id: 7,
                author: "alice".into(),
                body: "Why?".into(),
                created_at: "2026-01-01T00:00:00Z".into(),
            }],
            whole_file: false,
            can_reply: true,
            can_resolve: false,
            can_edit: false,
            resolved: false,
        };
        let post: Poster = std::rc::Rc::new(|_, _| gpui_kit::Task::ready(Ok(())));
        rig.cx.update(|_, cx| tab.update(cx, |t, cx| t.set_review(vec![thread], post, cx)));
        frames(&mut rig);
        let state = editors(&rig, &tab).pop().unwrap();
        // Line 45 is far from the change, and is in sight because of the comment.
        let row = if mode == DiffMode::Split { 44 } else { 45 };
        assert!(!state.read_with(&rig.cx, |s, _| s.display_map().is_buffer_line_hidden(row)), "{mode:?}");
        rig.cx.update(|_, cx| tab.update(cx, |t, cx| t.show_comment(true, cx)));
        frames(&mut rig);
        let note = rig.cx.debug_bounds("review-thread-7").expect("the thread");
        let line = state.read_with(&rig.cx, |s, _| s.row_bounds(row).expect("its line"));
        let after = state.read_with(&rig.cx, |s, _| s.row_bounds(row + 1).expect("the next line"));
        assert!(note.top() >= line.bottom() && note.bottom() <= after.top(), "{mode:?}: {line:?} {note:?} {after:?}");

        caret(&mut rig, &state, "XX", 0);
        rig.cx.update(|_, cx| tab.update(cx, |t, cx| t.comment_at_caret(cx)));
        let draft = tab.read_with(&rig.cx, |t, _| t.review().unwrap().draft().cloned());
        assert_eq!(draft, Some(DiffLinePosition::new("a.txt", DiffSide::Modified, 20)), "{mode:?}");
    }
}

#[gpui_kit::test]
fn a_comment_that_was_not_posted_survives_the_next_diff(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    std::fs::write(rig.project().join("a.txt"), numbered(5)).unwrap();
    commit_all(&mut rig);
    std::fs::write(rig.project().join("a.txt"), numbered(6)).unwrap();
    commit(&rig, "second");
    let tab = show_revs(&mut rig, &["a.txt"], "HEAD", DiffMode::Split);
    let post: Poster = std::rc::Rc::new(|_, _| gpui_kit::Task::ready(Ok(())));
    rig.cx.update(|_, cx| {
        tab.update(cx, |t, cx| {
            t.set_review(Vec::new(), post, cx);
            t.start_comment(DiffLinePosition::new("a.txt", DiffSide::Modified, 6), cx);
        })
    });
    frames(&mut rig);
    rig.cx.simulate_input("half a thought");
    show_revs(&mut rig, &["a.txt"], "HEAD", DiffMode::Split);
    let kept = rig.ws.read_with(&rig.cx, |w, cx| {
        let area = w.editors().read(cx);
        area.extra_keys().iter().filter_map(|key| area.extra(key)?.downcast::<DiffTab>().ok()).collect::<Vec<_>>()
    });
    assert_eq!(kept, std::slice::from_ref(&tab), "the diff with the comment is a tab of its own");
    assert!(tab.read_with(&rig.cx, |t, cx| t.has_unsent_comment(cx)));
}

#[gpui_kit::test]
fn three_files_are_compared_in_three_level_editors(cx: &mut TestAppContext) {
    let texts = [
        ("a.rs", "// top\nfn a() {}\nfn b() {}\n"),
        ("b.rs", "fn a() {}\nfn b() {}\n"),
        ("c.rs", "fn a() {}\nfn x() {}\nfn b() {}\n"),
    ];
    let mut rig = common::rig_with(cx, &texts.map(|(name, text)| (name, text.as_bytes())));
    rig.trust();
    let files: Vec<PathBuf> = texts.iter().map(|(name, _)| rig.project().join(name)).collect();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.compare_files(files, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the editors", |cx| {
        ws.read_with(cx, |w, cx| {
            w.editors().read(cx).diff_tab().is_some_and(|(t, _)| t.read(cx).three_editors().is_some())
        })
    });
    frames(&mut rig);
    let states = tab(&rig).read_with(&rig.cx, |t, _| t.three_editors().unwrap());
    let last = [2, 1, 2];
    let rows: Vec<_> = (0..3)
        .map(|k| states[k].read_with(&rig.cx, |s, _| s.display_map().buffer_line_to_display_row(last[k])))
        .collect();
    assert_eq!(rows, [3, 3, 3], "`fn b` is on one row");
    assert!(!colours(&rig, &states[1]).is_empty(), "the texts have colours");
}

/// Opens and scrolls a file of 20,000 lines; prints how long it took. Run by hand, in a release build for real numbers:
/// `cargo nextest run -p ide-gpui --test vcs diffeditors::a_large -- --ignored --nocapture`.
#[gpui_kit::test]
#[ignore = "prints times"]
fn a_large_file_opens_and_scrolls(cx: &mut TestAppContext) {
    let text: String = (0..20_000).map(|i| format!("    let value_{i} = compute({i}, \"text\");\n")).collect();
    let mut rig = rig(cx);
    rig.trust();
    std::fs::write(rig.project().join("a.rs"), &text).unwrap();
    commit_all(&mut rig);
    let new: String = text
        .split_inclusive('\n')
        .enumerate()
        .map(|(i, l)| if i % 200 == 7 { "    changed();\n    twice();\n".to_owned() } else { l.to_owned() })
        .collect();
    std::fs::write(rig.project().join("a.rs"), &new).unwrap();
    commit(&rig, "second");
    for mode in [DiffMode::Split, DiffMode::Unified] {
        let start = std::time::Instant::now();
        let tab = show_revs(&mut rig, &["a.rs"], "HEAD", mode);
        println!("{mode:?}: opened in {:?}", start.elapsed());
        let state = editors(&rig, &tab).pop().unwrap();
        let mut worst = std::time::Duration::ZERO;
        let start = std::time::Instant::now();
        for i in 1..=100 {
            let frame = std::time::Instant::now();
            rig.cx.update(|window, cx| {
                state.update(cx, |s, cx| s.set_scroll_y_f64(-(i as f64) * 300., cx));
                window.refresh();
            });
            rig.cx.run_until_parked();
            worst = worst.max(frame.elapsed());
        }
        println!("{mode:?}: 100 scrolled frames in {:?}, the slowest {worst:?}", start.elapsed());
    }
}
