//! Breakpoints in the editor gutter, and a real debug session of a tiny cargo project through the host and lldb-dap.

mod common;

use common::{Rig, rig};
use gpui_kit::{Entity, Modifiers, MouseButton, TestAppContext, point, px};
use ide_gpui::breakpoints::{self, Breakpoints};
use ide_gpui::debug::Debugger;
use ide_gpui::run::Run;
use ide_run::RunConfig;
use std::path::{Path, PathBuf};

const PROGRAM: &str = "fn main() {
    let pid = std::process::id();
    let mut total = 0;
    for i in 0..5 {
        total += i * 2;
    }
    println!(\"total={total} pid={pid}\");
    std::process::exit(7);
}
";

/// 0-based line of `total += i * 2;`
const LOOP_LINE: u32 = 4;

fn write_project(rig: &Rig) -> PathBuf {
    let dir = rig.project();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"dbgtest\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")
        .unwrap();
    std::fs::write(dir.join("src/main.rs"), PROGRAM).unwrap();
    dir.canonicalize().unwrap().join("src/main.rs")
}

fn open(rig: &mut Rig, file: &Path) {
    let file = file.to_path_buf();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
}

fn breakpoints(rig: &mut Rig) -> Entity<Breakpoints> {
    rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone())
}

fn debugger(rig: &mut Rig) -> Entity<Debugger> {
    rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone())
}

fn lines(rig: &mut Rig, file: &Path) -> Vec<u32> {
    breakpoints(rig).read_with(&rig.cx, |b, _| b.in_file(file).iter().map(|bp| bp.line).collect())
}

/// The window position of the line-number gutter beside `row`.
fn gutter_at(rig: &mut Rig, row: usize) -> gpui_kit::Point<gpui_kit::Pixels> {
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.run_until_parked();
    let bounds = state.read_with(&rig.cx, |s, _| s.row_bounds(row)).expect("the row is laid out");
    point(bounds.origin.x + px(6.), bounds.origin.y + bounds.size.height / 2.)
}

#[gpui_kit::test]
fn the_gutter_toggles_breakpoints_and_they_follow_edits_and_restarts(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);

    let at = gutter_at(&mut rig, 4);
    rig.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    assert_eq!(lines(&mut rig, &file), [4]);
    let at = gutter_at(&mut rig, 6);
    rig.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    assert_eq!(lines(&mut rig, &file), [4, 6]);
    let at = gutter_at(&mut rig, 6);
    rig.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    assert_eq!(lines(&mut rig, &file), [4], "a second click removes it");

    // Text typed at the start of the file pushes the breakpoint down with its line.
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("// one\n// two\n".to_owned(), window, cx)));
    rig.cx.run_until_parked();
    assert_eq!(lines(&mut rig, &file), [6]);

    // A right click on the gutter opens its menu and adds nothing; on a breakpoint's icon it edits that breakpoint.
    let at = gutter_at(&mut rig, 1);
    rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    rig.cx.run_until_parked();
    assert_eq!(lines(&mut rig, &file), [6]);
    assert!(rig.cx.debug_bounds("gutter-menu-0").is_some());
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("gutter-menu-0").is_none());
    rig.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    rig.cx.run_until_parked();
    assert_eq!(lines(&mut rig, &file), [1, 6]);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let icons = state.read_with(&rig.cx, |s, _| {
        let (x, width) = s.gutter_column_span(gpui_kit::component::input::GutterColumn::Icons).unwrap();
        point(x + width / 2., s.row_bounds(1).unwrap().center().y)
    });
    rig.cx.simulate_mouse_down(icons, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(icons, MouseButton::Right, Modifiers::none());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("gutter-menu-0").is_none(), "a breakpoint has its own popup");
    assert_eq!(lines(&mut rig, &file), [1, 6]);

    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.update(&file, 6, |bp| bp.condition = Some("i == 3".into()), cx)));
    let root = rig.ws.read_with(&rig.cx, |w, _| w.project().unwrap().root.clone());
    let store = rig.dir.path().join("config/breakpoints.json");
    let saved = breakpoints::load(&store, &root);
    assert_eq!(
        saved[&file].iter().map(|b| (b.line, b.condition.clone())).collect::<Vec<_>>(),
        [(1, None), (6, Some("i == 3".into()))]
    );

    // Closing and opening the project again brings them back.
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.set_project(None, true, cx)));
    assert!(lines(&mut rig, &file).is_empty());
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.set_project(Some(root.clone()), true, cx)));
    assert_eq!(lines(&mut rig, &file), [1, 6]);

    // The host got them too.
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    let at = file.clone();
    rig.until("the host's list", |_| {
        ide_host::ops::debug::debug_breakpoint_states(&host, at.clone())
            .is_ok_and(|s| s.iter().map(|s| s.line).eq([1, 6]))
    });
}

fn config(args: &[&str]) -> RunConfig {
    RunConfig {
        id: "test:cargo".into(),
        name: "dbgtest".into(),
        kind: "cargo".into(),
        command: "cargo".into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: Some("lldb-dap".into()),
        allow_parallel: false,
        extras: Default::default(),
    }
}

fn select(rig: &mut Rig, config: RunConfig) {
    let id = config.id.clone();
    let run: Entity<Run> = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.save(config, cx)));
    // A reload that started before the save can finish after it and move the selection to another configuration.
    rig.until("the configuration", |cx| {
        run.update(cx, |r, cx| {
            r.select(&id, cx);
            r.selected_config().is_some_and(|c| c.id == id)
        })
    });
}

fn has_var(d: &Debugger, name: &str) -> bool {
    d.variable_rows().iter().any(|v| v.1 == name)
}

/// A killed program can linger as a zombie until its parent is reaped; that is dead.
fn alive(pid: &str) -> bool {
    let out = std::process::Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
    let stat = String::from_utf8_lossy(&out.stdout);
    !stat.trim().is_empty() && !stat.trim().starts_with('Z')
}

#[gpui_kit::test]
fn a_real_session_stops_steps_evaluates_and_ends(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        println!("SKIPPED: lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| {
        bps.update(cx, |b, cx| {
            b.toggle(&file, LOOP_LINE, cx);
            b.update(&file, LOOP_LINE, |bp| bp.condition = Some("i == 3".into()), cx);
        })
    });
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    let dbg = debugger(&mut rig);
    rig.cx.run_until_parked();
    let button = rig.cx.debug_bounds("run-debug").expect("the Debug button");
    rig.cx.simulate_click(button.center(), Modifiers::default());

    let d = dbg.clone();
    rig.until("a stop or a start failure", |cx| d.read_with(cx, |d, _| d.is_stopped() || d.message().is_some()));
    if let Some(message) = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned)) {
        // macOS refuses debugging until developer-tools access is on; the message has to say why.
        println!("DEBUGGING REFUSED BY THE HOST: {message}");
        assert!(!message.trim().is_empty());
        return;
    }
    let d = dbg.clone();
    rig.until("the frames and variables", |cx| d.read_with(cx, |d, _| !d.frames().is_empty() && has_var(d, "pid")));

    // Stopped at the breakpoint on the iteration the condition names.
    let (frames, location, vars) = dbg.read_with(&rig.cx, |d, _| (d.frames(), d.location(), d.variable_rows()));
    assert_eq!(location, Some((file.clone(), LOOP_LINE)), "{frames:?}");
    assert!(frames[0].0.contains("main"), "{frames:?}");
    let (states, list) = dbg.read_with(&rig.cx, |d, _| (d.thread_states(), d.frame_list()));
    assert!(states.iter().any(|t| t.2 == ide_gpui::debug::ThreadState::AtBreakpoint), "{states:?}");
    assert!(!list[0].library, "the program's own frame is not library code");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.copy_stack(cx)));
    let copied = rig.cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert!(copied.is_some_and(|t| t.contains("main") && t.contains("main.rs")), "the stack is on the clipboard");
    let value = |name: &str| vars.iter().find(|v| v.1 == name).map(|v| v.2.clone());
    assert_eq!(value("i").as_deref(), Some("3"), "{vars:?}");
    assert_eq!(value("total").as_deref(), Some("6"), "{vars:?}");
    let pid = value("pid").expect("pid");
    assert!(alive(&pid));

    // The band follows the stop in the editor.
    let tab = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    assert_eq!(tab.read_with(&rig.cx, |v, _| v.path.clone()), file);

    // Selecting another frame moves the location and the variables; selecting the first brings them back.
    if frames.len() > 1 && frames[1].1.is_some() {
        rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.select_frame(1, cx)));
        let d = dbg.clone();
        rig.until("the second frame", |cx| {
            d.read_with(cx, |d, _| d.location().is_some_and(|l| l.0 != file) && !has_var(d, "pid"))
        });
        rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.select_frame(0, cx)));
        let d = dbg.clone();
        rig.until("the first frame", |cx| {
            d.read_with(cx, |d, _| d.location() == Some((file.clone(), LOOP_LINE)) && has_var(d, "pid"))
        });
    } else {
        println!("only one frame with a source: frame selection not checked");
    }

    // The hover of an identifier shows its value.
    let hover = dbg.update(&mut rig.cx, |d, cx| d.hover_value("total".into(), cx)).expect("a stopped session answers");
    let hovered = std::rc::Rc::new(std::cell::RefCell::new(None));
    let slot = hovered.clone();
    rig.cx.update(|_, cx| cx.spawn(async move |_| *slot.borrow_mut() = Some(hover.await)).detach());
    rig.until("the hover value", |_| hovered.borrow().is_some());
    assert!(hovered.borrow().clone().flatten().is_some_and(|v| v.contains("= 6")));

    // Step over moves to another line.
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.step(ide_dap::StepKind::Over, cx)));
    let d = dbg.clone();
    rig.until("the step", |cx| {
        d.read_with(cx, |d, _| d.is_stopped() && d.location().is_some_and(|l| l.1 != LOOP_LINE) && has_var(d, "total"))
    });
    let moved = dbg.read_with(&rig.cx, |d, _| d.location().unwrap());
    assert!(moved.1 == 3 || moved.1 == 5, "{moved:?}");
    let vars = dbg.read_with(&rig.cx, |d, _| d.variable_rows());
    assert_eq!(vars.iter().find(|v| v.1 == "total").map(|v| v.2.as_str()), Some("12"), "{vars:?}");

    // Evaluate and a watch.
    rig.cx.update(|_, cx| {
        dbg.update(cx, |d, cx| {
            d.evaluate("total + 1".into(), cx);
            d.add_watch("total".into(), cx);
        })
    });
    let d = dbg.clone();
    rig.until("the evaluation", |cx| {
        d.read_with(cx, |d, _| {
            d.console_text().contains("13") && d.watch_rows().iter().any(|w| w.0 == "total" && w.1.contains("= 12"))
        })
    });

    // Remove the breakpoint and let it run to the end: the exit code arrives and everything clears.
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.remove(&file, LOOP_LINE, cx)));
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    let at = file.clone();
    rig.until("the removal to reach the host", |_| {
        ide_host::ops::debug::debug_breakpoint_states(&host, at.clone()).is_ok_and(|s| s.is_empty())
    });
    let shown = |rig: &Rig| {
        let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("the editor");
        let state = view.read_with(&rig.cx, |v, _| v.state.clone());
        state.read_with(&rig.cx, |s, _| s.inlay_hints().iter().map(|h| h.label.to_string()).collect::<Vec<_>>())
    };
    let values = shown(&rig);
    assert!(values.iter().any(|v| v.contains("total: ")), "the locals sit at the line ends: {values:?}");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
    let d = dbg.clone();
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live() && d.finished().is_some()));
    assert!(shown(&rig).is_empty(), "no values once the program runs on");
    dbg.read_with(&rig.cx, |d, _| {
        let finished = d.finished().unwrap();
        assert_eq!(finished.code, Some(7));
        let out: Vec<_> = finished.console.iter().map(|l| l.text.as_str()).collect();
        assert!(out.iter().any(|l| l.contains("total=20")), "{out:?}");
        assert!(d.location().is_none() && d.frames().is_empty() && d.variable_rows().is_empty());
    });
    rig.until("the process to be gone", |_| !alive(&pid));

    // A second session, stopped on purpose: stop kills the program.
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("the second stop", |cx| d.read_with(cx, |d, _| d.is_stopped() && has_var(d, "pid")));
    let pid = dbg
        .read_with(&rig.cx, |d, _| d.variable_rows().iter().find(|v| v.1 == "pid").map(|v| v.2.clone()))
        .expect("pid");
    assert!(alive(&pid));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the session to end", |cx| d.read_with(cx, |d, _| !d.is_live()));
    rig.until("the program to be killed", |_| !alive(&pid));
}

#[gpui_kit::test]
fn a_session_that_cannot_start_shows_the_reason(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    write_project(&rig);
    let mut broken = config(&["run"]);
    broken.debug_adapter = Some("php-debug".into());
    select(&mut rig, broken);
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("the message", |cx| d.read_with(cx, |d, _| d.message().is_some()));
    let message = dbg.read_with(&rig.cx, |d, _| d.message().unwrap().to_owned());
    assert!(message.contains("not supported yet"), "{message}");
    assert!(!dbg.read_with(&rig.cx, |d, _| d.is_live()));
    assert!(dbg.read_with(&rig.cx, |d, _| d.sessions().is_empty() && d.missing().is_none()));
}

#[gpui_kit::test]
fn a_restricted_project_does_not_debug(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    write_project(&rig);
    let dbg = debugger(&mut rig);
    rig.cx.run_until_parked();
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    rig.cx.run_until_parked();
    let message = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned));
    assert!(message.is_some_and(|m| m.contains("restricted mode")));
    assert!(!dbg.read_with(&rig.cx, |d, _| d.is_live()));
}

#[gpui_kit::test]
fn several_sessions_keep_their_own_state_and_can_be_selected(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        println!("SKIPPED: lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    let dbg = debugger(&mut rig);
    let mut pids = Vec::new();
    for n in 1..=2 {
        // The same configuration would replace its session: the second one is another configuration.
        if n == 2 {
            let mut other = config(&["run", "--target-dir", "target"]);
            other.id = "test:cargo-b".into();
            other.name = "dbgtest-b".into();
            select(&mut rig, other);
        }
        let before = dbg.read_with(&rig.cx, |d, _| d.active());
        rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
        let d = dbg.clone();
        rig.until("a stop", |cx| {
            d.read_with(cx, |d, _| {
                d.sessions().len() == n && d.active() != before && d.is_stopped() && has_var(d, "pid")
            })
        });
        let pid = dbg.read_with(&rig.cx, |d, _| d.variable_rows().iter().find(|v| v.1 == "pid").map(|v| v.2.clone()));
        pids.push(pid.expect("pid"));
    }
    assert_ne!(pids[0], pids[1]);
    let ids: Vec<_> = dbg.read_with(&rig.cx, |d, _| d.sessions().into_iter().map(|s| s.0).collect());
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.active()), Some(ids[1]), "the one that stopped last is shown");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.select_session(ids[0], cx)));
    let (first, second) = (pids[0].clone(), pids[1].clone());
    let d = dbg.clone();
    rig.until("the first session's variables", |cx| {
        d.read_with(cx, |d, _| {
            d.active() == Some(ids[0]) && d.variable_rows().iter().any(|v| v.1 == "pid" && v.2 == first)
        })
    });
    assert!(alive(&second));
    for id in &ids {
        rig.cx.update(|_, cx| {
            dbg.update(cx, |d, cx| {
                d.select_session(*id, cx);
                d.stop(cx)
            })
        });
    }
    let d = dbg.clone();
    rig.until("both sessions to end", |cx| d.read_with(cx, |d, _| !d.is_live()));
    rig.until("both programs to die", |_| !alive(&pids[0]) && !alive(&pids[1]));
}

/// Rebuilding a binary that an earlier session left running (same path) used to leave the new session
/// without a first stop; whatever the adapter does, Stop must end the session.
#[gpui_kit::test]
fn a_session_over_a_rebuilt_running_binary_stops_or_can_be_stopped(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        println!("SKIPPED: lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    let project = rig.project();
    std::fs::write(&file, "fn main() {\n    std::thread::sleep(std::time::Duration::from_secs(120));\n}\n").unwrap();
    let built = std::process::Command::new("cargo")
        .args(["build", "--target-dir", "target"])
        .current_dir(&project)
        .env_remove("CARGO_TARGET_DIR")
        .status()
        .unwrap();
    assert!(built.success());
    let mut holder = std::process::Command::new(project.join("target/debug/dbgtest")).spawn().unwrap();
    std::fs::write(&file, PROGRAM).unwrap();
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let started = std::time::Instant::now();
    let d = dbg.clone();
    rig.until("a stop or a failure", |cx| {
        d.read_with(cx, |d, _| d.is_stopped() || d.message().is_some()) || started.elapsed().as_secs() > 15
    });
    let stopped = dbg.read_with(&rig.cx, |d, _| d.is_stopped());
    println!("rebuilt over a running binary: stopped={stopped}");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the session to end", |cx| d.read_with(cx, |d, _| !d.is_live()));
    holder.kill().ok();
    holder.wait().ok();
}

#[gpui_kit::test]
fn run_to_cursor_stops_at_the_cursor_line(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        println!("SKIPPED: lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("the first stop", |cx| d.read_with(cx, |d, _| d.is_stopped() && has_var(d, "total")));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.goto(ide_core::Pos::new(6, 0), window, cx)));
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.remove(&file, LOOP_LINE, cx)));
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    let at = file.clone();
    rig.until("the removal to reach the host", |_| {
        ide_host::ops::debug::debug_breakpoint_states(&host, at.clone()).is_ok_and(|s| s.is_empty())
    });
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.run_to_cursor(cx)));
    let d = dbg.clone();
    rig.until("the stop at the cursor", |cx| {
        d.read_with(cx, |d, _| d.is_stopped() && d.location() == Some((file.clone(), 6)) && has_var(d, "total"))
    });
    let vars = dbg.read_with(&rig.cx, |d, _| d.variable_rows());
    assert_eq!(vars.iter().find(|v| v.1 == "total").map(|v| v.2.as_str()), Some("20"), "{vars:?}");
    use gpui_kit::component::WindowExt as _;
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.simulate_keystrokes("alt-f8");
    rig.cx.run_until_parked();
    assert!(rig.cx.update(|window, cx| window.has_active_dialog(cx)), "alt-F8 opens the Evaluate dialog");
    rig.cx.simulate_input("total");
    rig.cx.simulate_keystrokes("enter");
    let d = dbg.clone();
    rig.until("the result tree", |cx| d.read_with(cx, |d, _| !d.eval_rows().is_empty()));
    let rows = dbg.read_with(&rig.cx, |d, _| d.eval_rows());
    assert!(rows[0].3.ends_with("20"), "{rows:?}");
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let task = rig.cx.update(|_, cx| {
        backend.call_trusted(cx, |host, w| async move {
            let filters = ide_host::ops::debug::debug_exception_filters(&host, &w)?;
            let first = filters.iter().flat_map(|s| s.filters.iter()).next().map(|f| f.filter.clone());
            if let Some(f) = &first {
                ide_host::ops::debug::debug_set_exception_breakpoints(&host, [(f.clone(), true)].into()).await?;
            }
            Ok((filters.len(), first))
        })
    });
    let (tx, rx) = std::sync::mpsc::channel();
    rig.cx.update(|_, cx| cx.spawn(async move |_| drop(tx.send(task.await))).detach());
    let mut out = None;
    rig.until("the host answer", |_| {
        out = rx.try_recv().ok();
        out.is_some()
    });
    let (sessions, first) = out.unwrap().expect("the host takes the choice");
    assert_eq!(sessions, 1);
    assert!(first.is_some(), "the adapter offers filters");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live()));
}

#[gpui_kit::test]
fn pause_stops_a_running_program(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        println!("SKIPPED: lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    std::fs::write(
        &file,
        "fn main() {\n    let mut n = 0u64;\n    loop {\n        n += 1;\n        std::thread::sleep(std::time::Duration::from_millis(5));\n    }\n}\n",
    )
    .unwrap();
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("a running session", |cx| d.read_with(cx, |d, _| d.is_live() && !d.is_stopped()));
    let end = std::time::Instant::now() + std::time::Duration::from_secs(25);
    // A pause before the program has started is refused; ask again until it takes.
    while !dbg.read_with(&rig.cx, |d, _| d.is_stopped()) {
        assert!(std::time::Instant::now() < end, "never paused");
        rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.pause(cx)));
        for _ in 0..100 {
            rig.cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    let d = dbg.clone();
    rig.until("the frames", |cx| d.read_with(cx, |d, _| !d.frames().is_empty()));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live()));
}

#[gpui_kit::test]
fn a_missing_adapter_offers_its_install_and_leaves_no_session(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("dlv", Path::new("/")).is_some() {
        println!("SKIPPED: delve is installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    std::fs::write(file.with_file_name("main.go"), "package main\nfunc main() {}\n").unwrap();
    let mut go = config(&["run", "."]);
    (go.kind, go.command, go.debug_adapter) = ("go".into(), "go".into(), Some("delve".into()));
    select(&mut rig, go);
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("the missing adapter", |cx| d.read_with(cx, |d, _| d.missing().is_some() || d.message().is_some()));
    dbg.read_with(&rig.cx, |d, _| {
        let missing = d.missing().expect("a missing adapter, not a failure message");
        assert!(missing.title.contains("Delve"), "{missing:?}");
        assert!(!missing.note.contains("Settings"), "{missing:?}");
        assert!(!missing.installing && missing.progress.is_none(), "nothing is downloaded before the click");
        assert!(!d.is_live() && d.sessions().is_empty());
    });
}

#[gpui_kit::test]
fn a_detected_codelldb_configuration_runs_under_lldb_dap_when_codelldb_is_missing(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none()
        || ide_dap::adapter::resolve_binary("codelldb", Path::new("/")).is_some()
    {
        println!("SKIPPED: needs lldb-dap and no codelldb");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    let mut detected = config(&["run", "--target-dir", "target"]);
    detected.debug_adapter = Some("codelldb".into());
    select(&mut rig, detected);
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("a stop", |cx| d.read_with(cx, |d, _| d.is_stopped() || d.message().is_some() || d.missing().is_some()));
    dbg.read_with(&rig.cx, |d, _| {
        assert!(d.is_stopped(), "{:?} {:?}", d.message(), d.missing());
    });
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
}

#[gpui_kit::test]
fn a_launch_the_adapter_rejects_returns_to_not_started_with_the_full_reason(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        println!("SKIPPED: lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    write_project(&rig);
    std::fs::write(rig.project().join("notexec"), "plain text\n").unwrap();
    let mut bad = config(&[]);
    (bad.kind, bad.command) = ("shell".into(), "./notexec".into());
    select(&mut rig, bad);
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("the failure", |cx| d.read_with(cx, |d, _| d.message().is_some()));
    // The sessions the failed start announced are pruned once the host has answered.
    rig.until("no session left", |cx| d.read_with(cx, |d, _| d.sessions().is_empty() && !d.is_live()));
    let message = dbg.read_with(&rig.cx, |d, _| d.message().unwrap().to_owned());
    assert!(message.starts_with("Cannot debug: ") && message.len() > 20, "{message}");
}

#[gpui_kit::test]
fn debug_menu_items_are_available_only_when_they_can_run(cx: &mut TestAppContext) {
    use ide_gpui::debug::{PauseDebug, Resume, StartDebug, StepOver, StopDebug, ToggleBreakpoint};
    fn available(rig: &mut Rig, action: &dyn gpui_kit::Action) -> bool {
        rig.cx.run_until_parked();
        rig.cx.update(|window, cx| window.is_action_available(action, cx))
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    assert!(!available(&mut rig, &StartDebug), "no configuration selected yet");
    assert!(!available(&mut rig, &ToggleBreakpoint), "no editor");
    open(&mut rig, &file);
    assert!(available(&mut rig, &ToggleBreakpoint));
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    assert!(available(&mut rig, &StartDebug));
    for idle in [&StepOver as &dyn gpui_kit::Action, &Resume, &PauseDebug, &StopDebug] {
        assert!(!available(&mut rig, idle), "{idle:?}", idle = idle.name());
    }
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        return;
    }
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("a stop", |cx| d.read_with(cx, |d, _| d.is_stopped()));
    assert!(available(&mut rig, &StepOver) && available(&mut rig, &Resume) && available(&mut rig, &StopDebug));
    assert!(!available(&mut rig, &PauseDebug), "it is paused already");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live()));
    assert!(!available(&mut rig, &StepOver));
}

#[gpui_kit::test]
fn debug_pressed_again_replaces_the_session_of_the_same_configuration(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        println!("SKIPPED: lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| {
        dbg.update(cx, |d, cx| {
            d.start(cx);
            d.start(cx);
        })
    });
    let d = dbg.clone();
    rig.until("the first stop", |cx| {
        d.read_with(cx, |d, _| (d.is_stopped() && has_var(d, "pid")) || d.message().is_some())
    });
    if let Some(message) = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned)) {
        println!("DEBUGGING REFUSED BY THE HOST: {message}");
        return;
    }
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.sessions().len()), 1, "a second press while starting does nothing");
    let pid_of = |rig: &mut Rig| {
        dbg.read_with(&rig.cx, |d, _| d.variable_rows().iter().find(|v| v.1 == "pid").map(|v| v.2.clone()))
            .expect("pid")
    };
    let first = pid_of(&mut rig);
    assert!(alive(&first));

    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    rig.until("the program of the first session to be gone", |_| !alive(&first));
    let d = dbg.clone();
    rig.until("the second stop", |cx| {
        d.read_with(cx, |d, _| d.is_stopped() && has_var(d, "pid") && d.sessions().len() == 1)
    });
    let second = pid_of(&mut rig);
    assert_ne!(first, second);
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.sessions().len()), 1);
    assert!(alive(&second));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    rig.until("the program to be killed", |_| !alive(&second));
}

#[gpui_kit::test]
fn cmd_r_in_the_debug_window_reruns_a_session_that_has_ended(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        println!("SKIPPED: lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("the first stop", |cx| {
        d.read_with(cx, |d, _| (d.is_stopped() && has_var(d, "pid")) || d.message().is_some())
    });
    if let Some(message) = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned)) {
        println!("DEBUGGING REFUSED BY THE HOST: {message}");
        return;
    }
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the session to end", |cx| d.read_with(cx, |d, _| !d.is_live()));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Debug, cx)));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.run_until_parked();
    let tab = rig.cx.debug_bounds("dbg-tab-console").expect("the Console tab").center();
    rig.cx.simulate_click(tab, Modifiers::default());
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("cmd-r");
    let d = dbg.clone();
    rig.until("the session again", |cx| d.read_with(cx, |d, _| d.is_stopped() && has_var(d, "pid")));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
}

#[gpui_kit::test]
fn the_breakpoints_list_has_an_edit_button_that_opens_the_editor(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Debug, cx)));
    rig.cx.run_until_parked();
    let view = rig.cx.debug_bounds("dbg-view-bps").expect("the View Breakpoints button");
    rig.cx.simulate_click(view.center(), Modifiers::default());
    rig.cx.run_until_parked();
    assert!(!rig.cx.update(|window, cx| window.has_active_dialog(cx)));
    let edit = rig.cx.debug_bounds("dbg-bp-edit-0").expect("an Edit button in the row");
    rig.cx.simulate_click(edit.center(), Modifiers::default());
    rig.cx.run_until_parked();
    assert!(rig.cx.update(|window, cx| window.has_active_dialog(cx)));
}

#[gpui_kit::test]
fn the_toolbar_has_icon_buttons_in_the_web_order_and_mute_reaches_the_breakpoints(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Debug, cx)));
    rig.cx.run_until_parked();
    let order = [
        "dbg-rerun",
        "dbg-stop",
        "dbg-resume",
        "dbg-pause",
        "dbg-over",
        "dbg-into",
        "dbg-out",
        "dbg-view-bps",
        "dbg-mute",
        "dbg-to",
        "dbg-point",
    ];
    let xs: Vec<_> =
        order.iter().map(|id| rig.cx.debug_bounds(id).unwrap_or_else(|| panic!("button {id}")).origin.x).collect();
    assert!(xs.windows(2).all(|w| w[0] < w[1]), "{xs:?}");
    for tab in ["dbg-tab-threads", "dbg-tab-console"] {
        assert!(rig.cx.debug_bounds(tab).is_some(), "{tab}");
    }
    assert_eq!(bps.read_with(&rig.cx, |b, _| b.for_host().len()), 1);
    let mute = rig.cx.debug_bounds("dbg-mute").expect("mute").center();
    rig.cx.simulate_click(mute, Modifiers::default());
    rig.cx.run_until_parked();
    assert!(bps.read_with(&rig.cx, |b, _| b.is_muted() && b.for_host().is_empty() && b.all().count() == 1));
    rig.cx.simulate_click(mute, Modifiers::default());
    assert!(bps.read_with(&rig.cx, |b, _| !b.is_muted() && b.for_host().len() == 1));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.simulate_keystrokes("cmd-shift-f8");
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("bpd-lines").is_some(), "cmd-shift-F8 opens the Breakpoints dialog");
}

#[gpui_kit::test]
fn watches_are_edited_removed_and_kept_for_the_project(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let dbg = debugger(&mut rig);
    rig.cx.run_until_parked();
    let names = |rig: &Rig, dbg: &Entity<Debugger>| {
        dbg.read_with(&rig.cx, |d, _| d.watch_rows().into_iter().map(|r| r.0).collect::<Vec<_>>())
    };
    rig.cx.update(|_, cx| {
        dbg.update(cx, |d, cx| {
            d.add_watch("x + 1".into(), cx);
            d.add_watch("y".into(), cx);
            d.edit_watch(0, "x + 2".into(), cx);
        })
    });
    assert_eq!(names(&rig, &dbg), ["x + 2", "y"]);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.remove_watch(1, cx)));
    let root = rig.ws.read_with(&rig.cx, |w, _| w.project().unwrap().root.clone());
    let saved = ide_gpui::dbgdata::load(&rig.dir.path().join("config/debugger.json"), &root);
    assert_eq!(saved.watches, ["x + 2"]);
}

#[gpui_kit::test]
fn the_stopped_line_keeps_its_band_under_the_caret(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let dbg = debugger(&mut rig);
    let state =
        rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap().read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.run_until_parked();
    assert_eq!(state.read_with(&rig.cx, |s, _| s.active_fill_row()), Some(0), "the caret row is filled");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stand_at(file.clone(), 0, cx)));
    rig.cx.run_until_parked();
    assert_eq!(state.read_with(&rig.cx, |s, _| s.active_fill_row()), None, "the stopped row has its own band");
}

#[gpui_kit::test]
fn stopping_ends_a_session_the_host_no_longer_lists(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stand_at(file.clone(), 0, cx)));
    assert!(dbg.read_with(&rig.cx, |d, _| d.is_live()));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let started = std::time::Instant::now();
    rig.until("the session is over", |cx| dbg.read_with(cx, |d, _| !d.is_live()));
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "ended only by the grace timer");
}

#[gpui_kit::test]
fn the_evaluate_field_shows_its_result_in_the_variables_tree(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stand_at(file.clone(), 0, cx)));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Debug, cx)));
    rig.cx.run_until_parked();
    let field = rig.cx.debug_bounds("dbg-eval-field").expect("the Evaluate field");
    rig.cx.simulate_click(field.center(), Modifiers::default());
    rig.cx.simulate_input("1 + 1");
    rig.cx.simulate_keystrokes("enter");
    rig.until("the result row", |cx| dbg.read_with(cx, |d, _| !d.eval_rows().is_empty()));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("dbg-eval-0").is_some(), "the result is a row of the tree");
}

#[gpui_kit::test]
fn the_more_button_opens_the_menu_of_force_and_smart_steps(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Debug, cx)));
    rig.cx.run_until_parked();
    let more = rig.cx.debug_bounds("dbg-more").expect("more button").center();
    rig.cx.simulate_click(more, Modifiers::default());
    rig.cx.run_until_parked();
    for id in [1, 2, 3, 5, 7, 8, 9] {
        let key: &'static str = Box::leak(format!("dbg-menu-{id}").into_boxed_str());
        assert!(rig.cx.debug_bounds(key).is_some(), "row {id}");
    }
}

#[gpui_kit::test]
fn up_and_down_in_the_console_field_walk_the_typed_expressions(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| {
        dbg.update(cx, |d, cx| {
            d.remember(true, "one");
            d.remember(true, "two");
            d.show_tab(ide_gpui::debug::DebugTab::Console, cx);
        })
    });
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Debug, cx)));
    rig.cx.run_until_parked();
    let field = rig.cx.debug_bounds("dbg-console-field").expect("the console field").center();
    rig.cx.simulate_click(field, Modifiers::default());
    let newest = |rig: &Rig| dbg.read_with(&rig.cx, |d, _| d.history(true).first().cloned());
    rig.cx.simulate_keystrokes("up up enter");
    rig.cx.run_until_parked();
    assert_eq!(newest(&rig).as_deref(), Some("one"));
    rig.cx.simulate_keystrokes("up down up up enter");
    rig.cx.run_until_parked();
    assert_eq!(newest(&rig).as_deref(), Some("two"));
}

#[gpui_kit::test]
fn enter_in_the_evaluate_dialog_keeps_it_open_for_the_result(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stand_at(file.clone(), 0, cx)));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.simulate_keystrokes("alt-f8");
    rig.cx.run_until_parked();
    assert!(rig.cx.update(|window, cx| window.has_active_dialog(cx)), "alt-F8 opens the Evaluate dialog");
    rig.cx.simulate_input("total");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert!(rig.cx.update(|window, cx| window.has_active_dialog(cx)), "Enter runs the expression, the dialog stays");
}

#[gpui_kit::test]
fn a_late_output_of_an_ended_session_does_not_bring_it_back(cx: &mut TestAppContext) {
    use ide_core::event::DebugEvent as E;
    let mut rig = rig(cx);
    let dbg = debugger(&mut rig);
    let id = ide_core::DebugSessionId(7);
    let started = E::Started { name: "t".into(), adapter: "java".into(), parent: None };
    for event in [started, E::Terminated, E::Output { category: "stdout".into(), output: "late\n".into() }] {
        rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.deliver(id, &event, cx)));
    }
    assert!(!dbg.read_with(&rig.cx, |d, _| d.is_live()));
}

#[gpui_kit::test]
fn a_click_in_the_debug_window_moves_the_key_focus_into_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Debug, cx)));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.run_until_parked();
    let in_panel = |rig: &mut Rig| {
        rig.cx.update(|window, _| window.context_stack().iter().any(|c| c.contains("DebugPanel")))
    };
    assert!(!in_panel(&mut rig));
    for id in ["dbg-tab-console", "dbg-tab-threads"] {
        let tab = rig.cx.debug_bounds(id).expect("a tab").center();
        rig.cx.simulate_click(tab, Modifiers::default());
        rig.cx.run_until_parked();
        assert!(in_panel(&mut rig), "after a click on {id}");
    }
}

#[gpui_kit::test]
fn cmd_r_with_the_key_focus_in_the_debug_window_runs_the_session_again(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    open(&mut rig, &file);
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.end_session_for_test("dbgtest", config(&[]), cx)));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Debug, cx)));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.run_until_parked();
    let tab = rig.cx.debug_bounds("dbg-tab-console").expect("the Console tab").center();
    rig.cx.simulate_click(tab, Modifiers::default());
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("cmd-r");
    let d = dbg.clone();
    rig.until("a start or its refusal", |cx| {
        d.read_with(cx, |d, _| d.finished().is_none() || d.message().is_some() || d.missing().is_some())
    });
}

fn on_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
}

#[gpui_kit::test]
fn a_gutter_test_session_that_ended_is_rerun_from_the_kept_configuration(cx: &mut TestAppContext) {
    if !on_path("dlv") || !on_path("go") {
        println!("SKIPPED: needs delve and go");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let dir = rig.project().canonicalize().unwrap();
    std::fs::write(dir.join("go.mod"), "module sumtest\n\ngo 1.21\n").unwrap();
    std::fs::write(dir.join("sum.go"), "package sumtest\n\nfunc Sum(a, b int) int {\n\treturn a + b\n}\n").unwrap();
    let test = dir.join("sum_test.go");
    std::fs::write(
        &test,
        "package sumtest\n\nimport \"testing\"\n\nfunc TestSum(t *testing.T) {\n\tgot := Sum(1, 2)\n\tif got != 3 {\n\t\tt.Fatal(got)\n\t}\n}\n",
    )
    .unwrap();
    open(&mut rig, &test);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&test, 5, cx)));
    let mut config = config(&["test", ".", "-run", "^TestSum$"]);
    (config.id, config.kind, config.command, config.debug_adapter) =
        ("gutter:TestSum".into(), "go".into(), "go".into(), Some("delve".into()));
    config.is_test = true;
    let dbg = debugger(&mut rig);
    // Not saved in the run list: what a gutter test makes on the fly.
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    let d = dbg.clone();
    rig.until("the first stop", |cx| d.read_with(cx, |d, _| d.is_stopped() || d.message().is_some()));
    let refused = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned));
    assert!(refused.is_none(), "debugging refused: {refused:?}");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the session to end", |cx| d.read_with(cx, |d, _| !d.is_live()));
    assert!(dbg.read_with(&rig.cx, |d, _| d.can_rerun()));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.rerun(cx)));
    let d = dbg.clone();
    rig.until("the stop after the rerun", |cx| d.read_with(cx, |d, _| d.is_stopped() || d.message().is_some()));
    let stopped = dbg.read_with(&rig.cx, |d, _| d.is_stopped());
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live()));
    assert!(stopped, "the rerun did not stop at the breakpoint");
}

fn at(rig: &mut Rig, s: &'static str) -> gpui_kit::Bounds<gpui_kit::Pixels> {
    rig.cx.debug_bounds(s).unwrap_or_else(|| panic!("no {s}"))
}

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn show_debug(rig: &mut Rig) {
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Debug, cx)));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn a_lone_session_has_a_tab_with_a_state_icon_and_a_close_that_removes_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stand_at(file.clone(), 0, cx)));
    show_debug(&mut rig);
    let (id, icon) = dbg.read_with(&rig.cx, |d, _| {
        let id = d.sessions()[0].0;
        (id, d.session_icon(id))
    });
    assert_eq!(icon, "thread-suspended", "stopped at a line");
    assert!(rig.cx.debug_bounds(leak(format!("dbg-session-{}", id.0))).is_some(), "the tab of the only session");
    let close = rig.cx.debug_bounds(leak(format!("dbg-session-close-{}", id.0))).expect("its close button");
    rig.cx.simulate_click(close.center(), Modifiers::default());
    rig.until("the session is gone", |cx| dbg.read_with(cx, |d, _| d.sessions().is_empty()));
    assert!(rig.cx.debug_bounds(leak(format!("dbg-session-{}", id.0))).is_none());
}

#[gpui_kit::test]
fn the_breakpoints_dialog_lists_line_breakpoints_and_hints_at_exception_breakpoints(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| {
        bps.update(cx, |b, cx| {
            b.toggle(&file, 1, cx);
            b.toggle(&file, LOOP_LINE, cx);
            b.update(&file, LOOP_LINE, |bp| bp.condition = Some("i == 3".into()), cx);
        })
    });
    let dbg = debugger(&mut rig);
    rig.cx.update(|window, cx| ide_gpui::debug::open_breakpoints(dbg.clone(), window, cx));
    rig.cx.run_until_parked();
    let (heading, exceptions) = (at(&mut rig, "bpd-lines"), at(&mut rig, "bpd-exceptions"));
    assert!(heading.origin.y < at(&mut rig, "bpd-line-0").origin.y && at(&mut rig, "bpd-line-1").origin.y < exceptions.origin.y);
    assert!(exceptions.origin.y < at(&mut rig, "bpd-exceptions-hint").origin.y, "no session: only the hint");
    assert!(rig.cx.debug_bounds("bpd-filter-0").is_none());
    let remove = at(&mut rig, "bpd-rm-0").center();
    rig.cx.simulate_click(remove, Modifiers::default());
    rig.cx.run_until_parked();
    assert_eq!(lines(&mut rig, &file), vec![LOOP_LINE]);
    assert!(rig.cx.debug_bounds("bpd-line-1").is_none());
}

#[gpui_kit::test]
fn a_live_adapter_offers_exception_filters_and_accepts_a_choice(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        println!("SKIPPED: lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let file = write_project(&rig);
    let bps = breakpoints(&mut rig);
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, LOOP_LINE, cx)));
    select(&mut rig, config(&["run", "--target-dir", "target"]));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start(cx)));
    let d = dbg.clone();
    rig.until("a stop or a start failure", |cx| d.read_with(cx, |d, _| d.is_stopped() || d.message().is_some()));
    if let Some(message) = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned)) {
        println!("DEBUGGING REFUSED BY THE HOST: {message}");
        return;
    }
    rig.cx.update(|window, cx| ide_gpui::debug::open_breakpoints(dbg.clone(), window, cx));
    rig.until("the filters of the adapter", |cx| cx.debug_bounds("bpd-filter-0").is_some());
    assert!(rig.cx.debug_bounds("bpd-exceptions-hint").is_none());
    let filter = rig.cx.debug_bounds("bpd-filter-0").unwrap().center();
    rig.cx.simulate_click(filter, Modifiers::default());
    rig.cx.run_until_parked();
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live()));
}

#[gpui_kit::test]
fn exception_choices_are_kept_and_sent_whole(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| {
        dbg.update(cx, |d, cx| {
            d.set_exception_choice("caught", true, cx);
            d.set_exception_choice("uncaught", false, cx);
        })
    });
    rig.cx.run_until_parked();
    let choices = dbg.read_with(&rig.cx, |d, _| d.exception_choices().clone());
    assert_eq!(choices, [("caught".to_owned(), true), ("uncaught".to_owned(), false)].into());
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.exception_error().map(str::to_owned)), None);
}

const WORKERS: &str = "package main

import (
	\"context\"
	\"runtime/pprof\"
	\"sync\"
)

func worker(n int, ready, done *sync.WaitGroup, ch chan int) {
	defer done.Done()
	ready.Done()
	<-ch
}

func main() {
	ch := make(chan int)
	var ready, done sync.WaitGroup
	for i := 0; i < 50; i++ {
		ready.Add(1)
		done.Add(1)
		go worker(i, &ready, &done, ch)
	}
	pprof.Do(context.Background(), pprof.Labels(\"job\", \"report\"), func(context.Context) {
		ready.Add(1)
		done.Add(1)
		go worker(-1, &ready, &done, ch)
	})
	ready.Wait()
	close(ch)
	done.Wait()
}
";

fn goroutine_rows(rig: &Rig, dbg: &Entity<Debugger>) -> Vec<(i64, String, String, String)> {
    dbg.read_with(&rig.cx, |d, _| {
        d.goroutine_rows().into_iter().map(|(g, status)| (g.id, status, g.function, g.label)).collect()
    })
}

#[gpui_kit::test]
fn goroutines_are_listed_filtered_and_switch_the_frames(cx: &mut TestAppContext) {
    if !on_path("dlv") || !on_path("go") {
        println!("SKIPPED: needs delve and go");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let dir = rig.project().canonicalize().unwrap();
    std::fs::write(dir.join("go.mod"), "module workers\n\ngo 1.21\n").unwrap();
    let main = dir.join("main.go");
    std::fs::write(&main, WORKERS).unwrap();
    open(&mut rig, &main);
    let bps = breakpoints(&mut rig);
    let close_line = WORKERS.lines().position(|l| l.contains("close(ch)")).unwrap() as u32;
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&main, close_line, cx)));
    let mut config = config(&["run", "."]);
    (config.id, config.kind, config.command, config.debug_adapter) =
        ("go:workers".into(), "go".into(), "go".into(), Some("delve".into()));
    config.cwd = Some(dir.clone().into());
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    let d = dbg.clone();
    rig.until("the stop", |cx| d.read_with(cx, |d, _| d.is_stopped() || d.message().is_some()));
    let refused = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned));
    assert!(refused.is_none(), "debugging refused: {refused:?}");
    assert!(dbg.read_with(&rig.cx, |d, _| d.is_go()));

    // The Goroutines tab: every goroutine with its status, user frame and pprof labels.
    show_debug(&mut rig);
    let tab = rig.cx.debug_bounds("dbg-tab-goroutines").expect("the Goroutines tab").center();
    rig.cx.simulate_click(tab, Modifiers::default());
    let d = dbg.clone();
    rig.until("the wait reasons", |cx| {
        d.read_with(cx, |d, _| d.goroutine_rows().iter().filter(|(_, s)| s == "chan receive").count() >= 40)
    });
    let all = goroutine_rows(&rig, &dbg);
    let workers = all.iter().filter(|g| g.2 == "main.worker").count();
    assert_eq!(workers, 51, "{all:#?}");
    assert!(all.iter().any(|g| g.2 == "main.main" && g.1 == "breakpoint"), "{all:#?}");
    assert!(all.iter().any(|g| g.2 == "main.worker" && g.3 == "job:report"), "{all:#?}");
    assert!(all.iter().any(|g| g.2.starts_with("runtime.")), "the runtime's own goroutines: {all:#?}");

    // Filtering by text narrows the list.
    let field = rig.cx.debug_bounds("dbg-goroutines-filter").expect("the filter").center();
    rig.cx.simulate_click(field, Modifiers::default());
    rig.cx.simulate_input("worker");
    rig.cx.run_until_parked();
    let found = goroutine_rows(&rig, &dbg);
    assert_eq!(found.len(), 51, "{found:#?}");
    assert!(found.iter().all(|g| g.2.contains("worker")));
    for _ in 0.."worker".len() {
        rig.cx.simulate_keystrokes("backspace");
    }
    rig.cx.simulate_input("report");
    rig.cx.run_until_parked();
    let found = goroutine_rows(&rig, &dbg);
    assert_eq!(found.iter().map(|g| g.3.as_str()).collect::<Vec<_>>(), ["job:report"], "by label");
    for _ in 0.."report".len() {
        rig.cx.simulate_keystrokes("backspace");
    }
    rig.cx.run_until_parked();
    assert_eq!(goroutine_rows(&rig, &dbg).len(), all.len());

    // Show user code only hides the runtime's goroutines.
    let user = rig.cx.debug_bounds("dbg-goroutines-user").expect("Show user code only").center();
    rig.cx.simulate_click(user, Modifiers::default());
    rig.cx.run_until_parked();
    let user = goroutine_rows(&rig, &dbg);
    assert!(user.len() < all.len() && user.len() >= 52, "{user:#?}");
    assert!(!user.iter().any(|g| g.2.starts_with("runtime.")), "{user:#?}");

    // A click on a goroutine shows its frames.
    let (id, ..) = user.iter().find(|g| g.2 == "main.worker").cloned().unwrap();
    let row = rig.cx.debug_bounds(leak(format!("dbg-goroutine-{id}"))).expect("the goroutine's row").center();
    rig.cx.simulate_click(row, Modifiers::default());
    let d = dbg.clone();
    rig.until("the goroutine's frames", |cx| {
        d.read_with(cx, |d, _| {
            d.selected_thread() == Some(id) && d.frame_list().iter().any(|f| f.name == "main.worker")
        })
    });

    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live()));
}

fn go_config(id: &str, params: &[(&str, &str)]) -> RunConfig {
    let ty = ide_gpui::runtypes::type_for("go").unwrap();
    let mut q = ty.new_params();
    q.extend(params.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
    let mut config = config(&[]);
    (config.id, config.name, config.kind, config.debug_adapter) = (id.into(), id.into(), "go".into(), None);
    ty.apply(config, q)
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

const LOOP: &str = "package main

import (
	\"fmt\"
	\"time\"
)

func main() {
	for i := 0; ; i++ {
		fmt.Println(\"tick\", i)
		time.Sleep(50 * time.Millisecond)
	}
}
";

#[gpui_kit::test]
fn a_go_remote_configuration_attaches_to_a_delve_server_and_stops_at_a_breakpoint(cx: &mut TestAppContext) {
    if !on_path("dlv") || !on_path("go") {
        println!("SKIPPED: needs delve and go");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let dir = rig.project().canonicalize().unwrap();
    std::fs::write(dir.join("go.mod"), "module ticker\n\ngo 1.21\n").unwrap();
    let main = dir.join("main.go");
    std::fs::write(&main, LOOP).unwrap();
    let port = free_port();
    let mut server = std::process::Command::new("dlv")
        .args(["debug", "--headless", "--api-version=2", "--accept-multiclient"])
        .arg(format!("--listen=127.0.0.1:{port}"))
        .current_dir(&dir)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(std::time::Instant::now() < end, "the Delve server did not start");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }

    open(&mut rig, &main);
    let bps = breakpoints(&mut rig);
    let tick = LOOP.lines().position(|l| l.contains("fmt.Println")).unwrap() as u32;
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&main, tick, cx)));
    let config = go_config("go:remote", &[("goKind", "remote"), ("host", "127.0.0.1"), ("port", &port.to_string())]);
    assert_eq!(config.debug_adapter.as_deref(), Some("delve"));
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    let d = dbg.clone();
    rig.until("the stop", |cx| {
        d.read_with(cx, |d, _| (d.is_stopped() && !d.frame_list().is_empty()) || d.message().is_some())
    });
    let refused = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned));
    assert!(refused.is_none(), "{refused:?}");
    let top = dbg.read_with(&rig.cx, |d, _| d.frame_list().first().map(|f| (f.name.clone(), f.line)));
    assert_eq!(top, Some(("main.main".to_owned(), tick)));

    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live()));
    server.kill().ok();
    server.wait().ok();
}

#[gpui_kit::test]
fn a_go_remote_configuration_without_a_server_shows_the_connection_error(cx: &mut TestAppContext) {
    if !on_path("dlv") {
        println!("SKIPPED: needs delve");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let port = free_port();
    let config = go_config("go:remote", &[("goKind", "remote"), ("host", "127.0.0.1"), ("port", &port.to_string())]);
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    show_debug(&mut rig);
    let d = dbg.clone();
    rig.until("the failure", |cx| d.read_with(cx, |d, _| d.message().is_some()));
    let message = dbg.read_with(&rig.cx, |d, _| d.message().unwrap().to_owned());
    assert!(message.contains(&format!("127.0.0.1:{port}")), "{message}");
    assert!(!dbg.read_with(&rig.cx, |d, _| d.is_live()), "no session is left behind");
}

const CRASH: &str = "package main

import \"fmt\"

func crash(xs []int) int {
	return xs[3]
}

func main() {
	fmt.Println(crash([]int{1}))
}
";

#[gpui_kit::test]
fn a_go_core_dump_configuration_opens_the_dump_at_the_crash(cx: &mut TestAppContext) {
    if !on_path("dlv") || !on_path("go") || !cfg!(target_os = "linux") {
        println!("SKIPPED: needs delve, go and Linux core dumps");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let dir = rig.project().canonicalize().unwrap();
    std::fs::write(dir.join("go.mod"), "module crash\n\ngo 1.21\n").unwrap();
    let main = dir.join("main.go");
    std::fs::write(&main, CRASH).unwrap();
    let built = std::process::Command::new("go")
        .args(["build", "-gcflags=all=-N -l", "-o", "crash", "."])
        .current_dir(&dir)
        .status()
        .unwrap();
    assert!(built.success());
    std::process::Command::new("sh")
        .args(["-c", "ulimit -c unlimited && GOTRACEBACK=crash ./crash"])
        .current_dir(&dir)
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    let Some(core) = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|n| n == "core" || n.starts_with("core."))
    else {
        println!("SKIPPED: the system keeps core dumps elsewhere (kernel.core_pattern)");
        return;
    };

    let config = go_config("go:core", &[("goKind", "core"), ("binary", "crash"), ("coreFile", &core)]);
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    let d = dbg.clone();
    rig.until("the dump", |cx| {
        d.read_with(cx, |d, _| (d.is_stopped() && !d.frame_list().is_empty()) || d.message().is_some())
    });
    let refused = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned));
    assert!(refused.is_none(), "{refused:?}");
    let (frames, at) = dbg.read_with(&rig.cx, |d, _| {
        let frames: Vec<(String, u32)> = d.frame_list().iter().map(|f| (f.name.clone(), f.line)).collect();
        (frames, d.frame_index())
    });
    let line = CRASH.lines().position(|l| l.contains("xs[3]")).unwrap() as u32;
    assert_eq!(frames.get(at), Some(&("main.crash".to_owned(), line)), "the crash frame is selected: {frames:#?}");

    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live()));
}

#[gpui_kit::test]
fn a_rerun_runs_the_before_launch_steps_again(cx: &mut TestAppContext) {
    if ide_dap::adapter::resolve_binary("lldb-dap", Path::new("/")).is_none() {
        println!("SKIPPED: lldb-dap is not installed on this machine");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    write_project(&rig);
    let dir = rig.project().canonicalize().unwrap();
    let marker = dir.join("steps.log");
    let script = dir.join("step.sh");
    std::fs::write(&script, format!("#!/bin/sh\necho step >> '{}'\n", marker.display())).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let mut config = config(&["run", "--target-dir", "target"]);
    config.extras.before_launch.push(ide_run::BeforeLaunchTask {
        kind: "command".into(),
        target: script.display().to_string(),
        project_dir: None,
    });
    let steps = || std::fs::read_to_string(&marker).map_or(0, |t| t.lines().count());
    let dbg = debugger(&mut rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    let d = dbg.clone();
    rig.until("the first session to end", |cx| d.read_with(cx, |d, _| d.can_rerun() && !d.is_live()));
    assert_eq!(steps(), 1);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.rerun(cx)));
    rig.until("the step before the rerun", |_| steps() == 2);
}
