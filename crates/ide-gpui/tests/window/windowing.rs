//! The window title, project window switching, toggling and maximizing tool windows, Rename Project.
use crate::common;

use common::{Rig, rig};
use gpui_kit::{Action, Focusable as _, TestAppContext};
use ide_gpui::shell::menus::RenameProject;
use ide_gpui::shell::wintabs::*;
use ide_gpui::shell::workspace::{NextTab, PrevTab, ToolId};
use ide_gpui::vcs::git::RepoState;
use std::path::Path;
use std::process::Command;

fn dispatch(rig: &mut Rig, action: impl Action) {
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(action), cx));
    rig.cx.run_until_parked();
}

fn shown(rig: &Rig) -> Vec<ToolId> {
    rig.ws.read_with(&rig.cx, |w, _| w.shown_tools())
}

fn show(rig: &mut Rig, tool: ToolId) {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_tool(tool, window, cx)));
    rig.cx.run_until_parked();
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

#[gpui_kit::test]
fn a_side_hides_its_tool_windows_and_brings_them_back(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    show(&mut rig, ToolId::Structure);
    show(&mut rig, ToolId::Problems);
    assert_eq!(shown(&rig), [ToolId::Project, ToolId::Structure, ToolId::Problems]);

    dispatch(&mut rig, ToggleLeftToolWindows);
    assert_eq!(shown(&rig), [ToolId::Problems]);
    dispatch(&mut rig, ToggleLeftToolWindows);
    assert_eq!(shown(&rig), [ToolId::Project, ToolId::Structure, ToolId::Problems]);

    // Nothing was hidden at the bottom: its first window with a stripe button opens.
    dispatch(&mut rig, ToggleBottomToolWindows);
    dispatch(&mut rig, ToggleBottomToolWindows);
    assert!(shown(&rig).contains(&ToolId::Problems));
    dispatch(&mut rig, HideAllToolWindows);
    assert!(shown(&rig).is_empty());
    dispatch(&mut rig, HideAllToolWindows);
    assert_eq!(shown(&rig), [ToolId::Project, ToolId::Structure, ToolId::Problems]);
}

fn load(rig: &mut Rig, root: std::path::PathBuf) {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.load_project(root.clone(), None, window, cx)));
    let (ws, root) = (rig.ws.clone(), root.canonicalize().unwrap());
    rig.until("the project", |cx| {
        ws.read_with(cx, |w, _| w.project().is_some_and(|p| p.root.canonicalize().unwrap() == root))
    });
    rig.cx.run_until_parked();
}

/// Leaves the project for one that shows other tool windows, and opens it again from its session.
fn opened_again(rig: &mut Rig) {
    let (first, other) = (rig.project(), rig.dir.path().join("other"));
    std::fs::create_dir(&other).unwrap();
    load(rig, other);
    show(rig, ToolId::Database);
    let split = rig.ws.read_with(&rig.cx, |w, _| w.splits().0.clone());
    rig.cx.update(|window, cx| split.update(cx, |s, cx| s.resize_panel(2, gpui_kit::px(200.), window, cx)));
    rig.cx.run_until_parked();
    dispatch(rig, HideAllToolWindows);
    assert_eq!(shown(rig), []);
    load(rig, first);
}

#[gpui_kit::test]
fn the_tool_windows_come_back_without_an_open_file_and_on_the_right_too(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    show(&mut rig, ToolId::Commit);
    show(&mut rig, ToolId::Database);
    show(&mut rig, ToolId::Problems);
    let before = shown(&rig);
    assert!([ToolId::Commit, ToolId::Database, ToolId::Problems].iter().all(|t| before.contains(t)), "{before:?}");
    assert_eq!(rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs().len()), 0);
    opened_again(&mut rig);
    assert_eq!(shown(&rig), before);
}

#[gpui_kit::test]
fn a_right_tool_window_comes_back_beside_an_open_file(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    show(&mut rig, ToolId::Database);
    let before = shown(&rig);
    let split = ws.read_with(&rig.cx, |w, _| w.splits().0.clone());
    rig.cx.update(|window, cx| split.update(cx, |s, cx| s.resize_panel(2, gpui_kit::px(350.), window, cx)));
    rig.cx.run_until_parked();
    opened_again(&mut rig);
    assert_eq!(shown(&rig), before);
    let width = split.read_with(&rig.cx, |s, _| s.sizes()[2]);
    assert_eq!(width, gpui_kit::px(350.), "with the width it had");
}

#[gpui_kit::test]
fn shift_escape_hides_the_tool_window_with_the_focus(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    show(&mut rig, ToolId::Problems);
    show(&mut rig, ToolId::Maven);
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let before = shown(&rig);
    assert!(before.contains(&ToolId::Maven) && before.contains(&ToolId::Problems));
    rig.cx.simulate_keystrokes("shift-escape");
    rig.cx.run_until_parked();
    let left: Vec<_> = before.into_iter().filter(|t| *t != ToolId::Maven).collect();
    assert_eq!(shown(&rig), left, "only the active one goes");
    rig.cx.simulate_keystrokes("shift-escape");
    rig.cx.run_until_parked();
    assert_eq!(shown(&rig), left, "the editor has the focus now");
}

#[gpui_kit::test]
fn a_side_without_hidden_windows_opens_its_first_button(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    dispatch(&mut rig, ToggleBottomToolWindows);
    let open = shown(&rig);
    assert_eq!(open.len(), 2, "{open:?}");
    assert!(ToolId::PINNED.contains(&open[1]) && !open[1].is_left(), "{open:?}");
}

#[gpui_kit::test]
fn maximize_active_view_follows_the_focus_and_restores(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    show(&mut rig, ToolId::Problems);
    assert_eq!(rig.cx.update(|window, cx| rig.ws.read(cx).focused_tool(window, cx)), Some(ToolId::Problems));
    dispatch(&mut rig, MaximizeActiveView);
    assert_eq!(rig.ws.read_with(&rig.cx, |w, _| w.maximized()), Some(ToolId::Problems));
    dispatch(&mut rig, MaximizeActiveView);
    assert_eq!(rig.ws.read_with(&rig.cx, |w, _| w.maximized()), None);

    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the editor", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let state = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
    rig.cx.run_until_parked();
    dispatch(&mut rig, MaximizeActiveView);
    assert!(shown(&rig).is_empty());
    dispatch(&mut rig, MaximizeActiveView);
    assert_eq!(shown(&rig), [ToolId::Project, ToolId::Problems]);
    assert!(
        rig.cx.update(|window, cx| state.read(cx).focus_handle(cx).is_focused(window)),
        "the editor keeps the focus"
    );
}

#[gpui_kit::test]
fn hiding_the_focused_side_gives_the_keyboard_back(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    show(&mut rig, ToolId::Problems);
    dispatch(&mut rig, ToggleBottomToolWindows);
    // A shortcut's action still finds its handler.
    assert!(rig.cx.update(|window, cx| window.is_action_available(&ToggleBottomToolWindows, cx)));
    dispatch(&mut rig, ToggleBottomToolWindows);
    assert!(shown(&rig).contains(&ToolId::Problems));
}

#[gpui_kit::test]
fn next_tab_cycles_the_focused_find_window(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n"), ("b.txt", b"b\n")]);
    for name in ["a.txt", "b.txt"] {
        let file = rig.project().join(name);
        rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
        let ws = rig.ws.clone();
        rig.until("the tab", |cx| {
            ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with(name)))
        });
    }
    let active = |rig: &Rig| {
        rig.ws.read_with(&rig.cx, |w, cx| {
            w.active_editor(cx).unwrap().read(cx).path.file_name().unwrap().to_string_lossy().into_owned()
        })
    };
    let search = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    show(&mut rig, ToolId::Search);
    dispatch(&mut rig, NextTab);
    assert_eq!(active(&rig), "a.txt", "without result tabs the editor's tabs move");
    search.update(&mut rig.cx, |s, cx| {
        s.open_tab();
        s.open_tab();
        cx.notify();
    });
    let live = search.read_with(&rig.cx, |s, _| s.live_tab());
    rig.cx.run_until_parked();
    show(&mut rig, ToolId::Search);
    dispatch(&mut rig, NextTab);
    assert_eq!(active(&rig), "a.txt");
    assert_ne!(search.read_with(&rig.cx, |s, _| s.live_tab()), live);
    dispatch(&mut rig, PrevTab);
    assert_eq!(search.read_with(&rig.cx, |s, _| s.live_tab()), live);
}

#[gpui_kit::test]
fn the_title_of_a_linked_worktree_names_its_branch(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let project = rig.project();
    git(&project, &["init", "-q", "-b", "main"]);
    std::fs::write(project.join("a.txt"), "a\n").unwrap();
    git(&project, &["add", "-A"]);
    git(&project, &["commit", "-q", "-m", "first"]);
    let tree = rig.dir.path().join("tree");
    git(&project, &["worktree", "add", "-q", "-b", "fix-lexer", tree.to_str().unwrap()]);
    let follow = |rig: &mut Rig, root: &Path, branch: &str| {
        let git = rig.ws.read_with(&rig.cx, |w, cx| w.git(cx));
        rig.until("the branch", |cx| {
            git.update(cx, |g, cx| {
                g.sync(cx);
                if g.repo != RepoState::Repo || g.info.as_ref().and_then(|i| i.head.as_deref()) != Some(branch) {
                    g.refresh(cx);
                }
                g.root() == Some(root) && g.info.as_ref().is_some_and(|i| i.head.as_deref() == Some(branch))
            })
        });
    };
    let main = rig.ws.read_with(&rig.cx, |w, _| w.project().unwrap().root.clone());
    follow(&mut rig, &main, "main");
    assert_eq!(
        rig.cx.window_title().unwrap(),
        "project \u{2014} OpenIDEA GPUI",
        "a main checkout keeps the plain title"
    );

    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.load_project(tree.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the worktree", |cx| ws.read_with(cx, |w, _| w.project().is_some_and(|p| p.name == "tree")));
    let root = rig.ws.read_with(&rig.cx, |w, _| w.project().unwrap().root.clone());
    follow(&mut rig, &root, "fix-lexer");
    rig.cx.run_until_parked();
    assert_eq!(rig.cx.window_title().unwrap(), "tree (fix-lexer) \u{2014} OpenIDEA GPUI");
    git(&tree, &["checkout", "-q", "-b", "other"]);
    follow(&mut rig, &root, "other");
    rig.cx.run_until_parked();
    assert_eq!(rig.cx.window_title().unwrap(), "tree (other) \u{2014} OpenIDEA GPUI");
}

#[gpui_kit::test]
fn rename_project_names_the_window_and_the_recent_entry(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let rename = |rig: &mut Rig, name: &str| {
        dispatch(rig, RenameProject);
        let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
        let input = overlay.read_with(&rig.cx, |o, _| o.input().cloned().unwrap());
        rig.cx.update(|window, cx| input.update(cx, |i, cx| i.set_value(name.to_owned(), window, cx)));
        overlay.update_in(&mut rig.cx, |o, window, cx| o.choose("Rename", window, cx));
    };
    rename(&mut rig, "Billing");
    let ws = rig.ws.clone();
    rig.until("the new name", |cx| ws.read_with(cx, |w, _| w.project().unwrap().name == "Billing"));
    assert_eq!(rig.cx.window_title().unwrap(), "Billing \u{2014} OpenIDEA GPUI");
    let recent = rig.ws.read_with(&rig.cx, |w, _| w.backend().recent.list());
    assert!(recent.iter().any(|r| r.name == "Billing"), "{:?}", recent.iter().map(|r| &r.name).collect::<Vec<_>>());
    rename(&mut rig, "");
    let ws = rig.ws.clone();
    rig.until("the folder name", |cx| ws.read_with(cx, |w, _| w.project().unwrap().name == "project"));
}
