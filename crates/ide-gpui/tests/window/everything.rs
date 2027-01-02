//! Every registered action, with the focus on the workspace and on the editor, and a click on everything that takes
//! one in every tool window, in several states. The only assertion is that nothing panics (a view read while it is
//! being updated, a nested update, an index out of range).
//!
//! What to click comes from the frame on screen, after every click anew, so popups and dialogs are clicked
//! through as well: no list of buttons to keep up to date.
//! Not reached: right clicks and drags (except the gutter right click, tested elsewhere), the other rows of a menu
//! that closes with the first, keyboard-only paths inside popups, and a terminal that has the focus.
//! Left out: the buttons of the window itself. Excluded by name: Quit and the folder picker (and three window-manager actions the test platform
//! does not implement); there is no remote, so Push goes nowhere. No server is reached and no agent or `gh` of the
//! person who runs this is started (`common::keep_to_this_machine`): the clicks include Install and Sign In.

use crate::common;

use common::{Rig, rig};
use gpui_kit::{Bounds, Entity, Focusable as _, Modifiers, Pixels, TestAppContext, component::TITLE_BAR_HEIGHT, px};
use ide_gpui::exec::run::Run;
use ide_gpui::shell::workspace::ToolId;
use ide_run::RunConfig;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Of one tool window: what moves or counts on screen is something new to click for ever.
const MOST_CLICKS: usize = 1000;
const EXCLUDED: [&str; 6] = ["Quit", "OpenFolder", "GitPush", "ShowCharacterPalette", "Minimize", "Zoom"];

/// Where something was clicked, in whole pixels.
type Seen = HashSet<[i32; 4]>;

/// Clicks everything on screen that is not in `seen`, with `tool` open, and says how many clicks that took. A click
/// that closes the window is no end: `reopen` brings a new one in the same state.
fn click_through(rig: &mut Rig, tool: Option<ToolId>, seen: &mut Seen, reopen: &mut impl FnMut(&mut Rig)) -> usize {
    // A dialog the clicks before left open would take all of these.
    let over = rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.covered_by(window, cx)));
    if over.iter().any(|o| *o != "balloon") {
        reopen(rig);
    }
    let mut window = rig.cx.update(|window, _| window.window_handle());
    for clicks in 0..MOST_CLICKS {
        show_only(rig, tool);
        let mut areas = rig.cx.update(|window, _| window.clickable_areas());
        let right = rig.cx.update(|window, _| window.viewport_size().width);
        areas.retain(|(area, _)| !is_window_control(area, right));
        let new = areas.into_iter().find(|(area, _)| {
            seen.insert(
                [area.origin.x, area.origin.y, area.size.width, area.size.height].map(|n| f32::from(n).round() as i32),
            )
        });
        let Some((area, place)) = new else { return clicks };
        // Captured unless the test fails: the last one is the click that did it.
        println!("{tool:?}: click {place:?} on {area:?}");
        rig.cx.simulate_click(place, Modifiers::none());
        // Close Project, for one, closes the window.
        if !rig.cx.windows().contains(&window) {
            reopen(rig);
            window = rig.cx.update(|window, _| window.window_handle());
        }
    }
    MOST_CLICKS
}

/// Minimize, Maximize or Close, at the right end of the title bar on Linux. The test platform cannot do the first two.
fn is_window_control(area: &Bounds<Pixels>, right: Pixels) -> bool {
    area.top() < px(1.) && area.size.width <= TITLE_BAR_HEIGHT && area.left() > right - TITLE_BAR_HEIGHT * 3.5
}

/// Opens `tool` if the last click closed it, and closes what else that click opened.
fn show_only(rig: &mut Rig, tool: Option<ToolId>) {
    rig.ws.update(&mut rig.cx, |w, cx| {
        for other in w.shown_tools() {
            if Some(other) != tool && w.tool_shown(other) {
                w.toggle_tool(other, cx);
            }
        }
        if let Some(tool) = tool.filter(|t| !w.tool_shown(*t)) {
            w.show_tool(tool, cx);
        }
    });
    rig.cx.run_until_parked();
}

fn dispatch_all(rig: &mut Rig) -> usize {
    let mut names: Vec<&'static str> = rig.cx.update(|_, cx| cx.all_action_names().to_vec());
    // The registry's order differs from build to build.
    names.sort_unstable();
    let mut sent = 0;
    for name in names.into_iter().filter(|n| !EXCLUDED.iter().any(|x| n.contains(x))) {
        rig.cx.update(|window, cx| {
            if let Ok(action) = cx.build_action(name, None) {
                window.dispatch_action(action, cx);
            }
        });
        sent += 1;
    }
    rig.cx.run_until_parked();
    sent
}

fn focus_workspace(rig: &mut Rig) {
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| window.focus(&ws.read(cx).focus_handle(cx), cx));
}

fn focus_editor(rig: &mut Rig) -> bool {
    let Some(view) = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)) else { return false };
    let handle = view.read_with(&rig.cx, |v, cx| v.state.read(cx).focus_handle(cx));
    rig.cx.update(|window, cx| window.focus(&handle, cx));
    true
}

/// Opens a window in the state a test is about; `None` where a program it needs is missing.
type State = fn(&mut TestAppContext) -> Option<Rig>;

fn actions(cx: &mut TestAppContext, state: State) {
    common::keep_to_this_machine();
    let Some(mut rig) = state(cx) else { return };
    focus_workspace(&mut rig);
    let a = dispatch_all(&mut rig);
    let b = if focus_editor(&mut rig) { dispatch_all(&mut rig) } else { 0 };
    println!("{a} actions on the workspace, {b} on the editor");
    end_sessions(&mut rig);
}

fn clicks(cx: &mut TestAppContext, state: State) {
    common::keep_to_this_machine();
    let Some(mut rig) = state(cx) else { return };
    let mut reopen = |rig: &mut Rig| {
        end_sessions(rig);
        *rig = state(cx).expect("the state the test began in");
    };
    let mut around = Seen::new();
    let mut counts = vec![format!("none {}", click_through(&mut rig, None, &mut around, &mut reopen))];
    // Without a project every tool window says the same.
    let project = rig.ws.read_with(&rig.cx, |w, _| w.project().is_some());
    for tool in if project { &ToolId::ALL[..] } else { &ToolId::ALL[..1] } {
        let clicks = click_through(&mut rig, Some(*tool), &mut around.clone(), &mut reopen);
        counts.push(format!("{tool:?} {clicks}"));
    }
    println!("clicks by tool window: {}", counts.join(", "));
    end_sessions(&mut rig);
}

/// Ends every run and debug session, also those a click or an action started: Install in the balloon of Run with
/// Coverage builds cargo-llvm-cov, which would go on long after the test.
fn end_sessions(rig: &mut Rig) {
    let run = run_entity(rig);
    rig.until("the end of the runs", |cx| {
        run.update(cx, |r, cx| {
            let live: Vec<usize> =
                (0..r.tab_count()).filter(|t| r.tab_config(*t).is_some_and(|c| r.is_running(&c.id))).collect();
            for tab in &live {
                r.stop(*tab, cx);
            }
            live.is_empty()
        })
    });
    let dbg = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    rig.until("the end", |cx| {
        dbg.update(cx, |d, cx| {
            for (id, _) in d.sessions() {
                d.select_session(id, cx);
                d.stop(cx);
            }
            !d.is_live()
        })
    });
}

fn write_project(rig: &Rig) -> PathBuf {
    let dir = rig.project();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("Cargo.toml"), common::debuggable_manifest("dbgtest")).unwrap();
    std::fs::write(dir.join("src/main.rs"), "fn main() {\n    let mut n = 0u64;\n    loop {\n        n += 1;\n        std::thread::sleep(std::time::Duration::from_millis(5));\n    }\n}\n").unwrap();
    dir.canonicalize().unwrap().join("src/main.rs")
}

fn open(rig: &mut Rig, file: &Path) {
    let file = file.to_path_buf();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
}

fn run_entity(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

fn config(name: &str, command: &str, args: &[&str], adapter: Option<&str>, kind: &str) -> RunConfig {
    RunConfig {
        id: "test:cfg".into(),
        name: name.into(),
        kind: kind.into(),
        command: command.into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: adapter.map(str::to_owned),
        allow_parallel: false,
        extras: Default::default(),
    }
}

fn select(rig: &mut Rig, config: RunConfig) {
    let run = run_entity(rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.save(config, cx)));
    rig.until("the configuration", |cx| {
        run.update(cx, |r, cx| {
            r.select("test:cfg", cx);
            r.selected_config().is_some_and(|c| c.id == "test:cfg")
        })
    });
}

fn restricted_project(cx: &mut TestAppContext) -> Option<Rig> {
    let mut rig = rig(cx);
    let file = write_project(&rig);
    open(&mut rig, &file);
    Some(rig)
}

fn trusted_and_idle(cx: &mut TestAppContext) -> Option<Rig> {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    select(&mut rig, config("idle", "sh", &["-c", "true"], None, "shell"));
    Some(rig)
}

fn running(cx: &mut TestAppContext) -> Option<Rig> {
    let mut rig = rig(cx);
    rig.trust();
    select(&mut rig, config("sleeper", "sh", &["-c", "sleep 60"], None, "shell"));
    let run = run_entity(&rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.run_selected(cx)));
    Some(rig)
}

fn dirty_editor(cx: &mut TestAppContext) -> Option<Rig> {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("// edited\n".to_owned(), window, cx)));
    rig.cx.run_until_parked();
    Some(rig)
}

fn debug_session(cx: &mut TestAppContext, stopped: bool) -> Option<Rig> {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        common::skipped("lldb-dap", "lldb-dap is not installed on this machine");
        return None;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    if stopped {
        let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
        rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, 3, cx)));
    }
    select(&mut rig, config("dbgtest", "cargo", &["run", "--target-dir", "target"], Some("lldb-dap"), "cargo"));
    let dbg = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    if stopped {
        rig.until("a stop", |cx| d.read_with(cx, |d, _| d.is_stopped() && !d.variable_rows().is_empty()));
    } else {
        rig.until("a running session", |cx| d.read_with(cx, |d, _| d.is_live() && !d.is_stopped()));
    }
    Some(rig)
}

fn no_project(cx: &mut TestAppContext) -> Option<Rig> {
    use gpui_kit::{AppContext as _, VisualTestContext, WindowOptions};
    use ide_gpui::backend::{Backend, Dirs};
    use ide_gpui::shell::workspace::Workspace;
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().to_path_buf();
    let (handle, ws) = cx.update(|cx| {
        gpui_kit::init(cx);
        Backend::init(cx, Dirs::under(&base)).unwrap();
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| cx.new(|cx| Workspace::new(None, window, cx)))
            .unwrap()
    });
    Some(Rig { dir, ws, cx: VisualTestContext::from_window(handle, cx) })
}

mod every_action {
    use super::*;

    #[gpui_kit::test]
    fn in_a_restricted_project(cx: &mut TestAppContext) {
        actions(cx, restricted_project);
    }

    #[gpui_kit::test]
    fn in_a_trusted_project(cx: &mut TestAppContext) {
        actions(cx, trusted_and_idle);
    }

    #[gpui_kit::test]
    fn while_a_program_runs(cx: &mut TestAppContext) {
        actions(cx, running);
    }

    #[gpui_kit::test]
    fn with_unsaved_changes(cx: &mut TestAppContext) {
        actions(cx, dirty_editor);
    }

    #[gpui_kit::test]
    fn without_a_project(cx: &mut TestAppContext) {
        actions(cx, no_project);
    }

    #[gpui_kit::test]
    fn while_debugging(cx: &mut TestAppContext) {
        actions(cx, |cx| debug_session(cx, false));
    }

    /// Whether the breakpoint stop reaches the session within the rig's wait depends on the lldb-dap
    /// build: it passes with Ubuntu's lldb-dap 18 on some runs and not on others, and failed in a
    /// local macOS run, with no change to the code. `cargo test -- --ignored` runs it.
    #[gpui_kit::test]
    #[ignore = "real lldb-dap session: the breakpoint stop arrives late or never with some lldb-dap builds"]
    fn at_a_breakpoint(cx: &mut TestAppContext) {
        actions(cx, |cx| debug_session(cx, true));
    }
}

mod every_click {
    use super::*;

    #[gpui_kit::test]
    fn in_a_restricted_project(cx: &mut TestAppContext) {
        clicks(cx, restricted_project);
    }

    #[gpui_kit::test]
    fn in_a_trusted_project(cx: &mut TestAppContext) {
        clicks(cx, trusted_and_idle);
    }

    #[gpui_kit::test]
    fn while_a_program_runs(cx: &mut TestAppContext) {
        clicks(cx, running);
    }

    #[gpui_kit::test]
    fn with_unsaved_changes(cx: &mut TestAppContext) {
        clicks(cx, dirty_editor);
    }

    #[gpui_kit::test]
    fn without_a_project(cx: &mut TestAppContext) {
        clicks(cx, no_project);
    }

    #[gpui_kit::test]
    fn while_debugging(cx: &mut TestAppContext) {
        clicks(cx, |cx| debug_session(cx, false));
    }

    #[gpui_kit::test]
    #[ignore = "real lldb-dap session: the breakpoint stop arrives late or never with some lldb-dap builds"]
    fn at_a_breakpoint(cx: &mut TestAppContext) {
        clicks(cx, |cx| debug_session(cx, true));
    }
}
