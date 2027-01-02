//! What plugins' providers and run configurations bring to the window. The backend asks one plugin host of the
//! process for them, so these take turns.

use crate::common;

use common::Rig;
use common::with_plugins::{rig_fake, rig_with};
use gpui_kit::{Modifiers, TestAppContext, px};
use ide_gpui::plugins::ui::RunCommand;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

static TURN: Mutex<()> = Mutex::new(());

fn turn() -> MutexGuard<'static, ()> {
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

fn install(rig: &mut Rig, fixture: &str) {
    let ws = rig.ws.clone();
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ide-plugin/tests/fixtures").join(fixture);
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.install_plugin(fixture, window, cx)));
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the consent question", |cx| overlay.read_with(cx, |o, _| o.title().is_some()));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Install", window, cx)));
    let host = ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    rig.until("the plugin", |_| !host.list(None).plugins.is_empty());
}

fn refresh(rig: &mut Rig) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
}

fn opened(rig: &mut Rig, file: &str) -> gpui_kit::Entity<ide_gpui::edit::editor::DocView> {
    let (ws, path) = (rig.ws.clone(), rig.project().join(file));
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path.clone(), None, window, cx)));
    rig.until("the editor", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == path))
    });
    ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

/// A plugin whose index is ready after the file opened asks for its line markers again: the icon comes to the gutter
/// without an edit, says what it means under the pointer, moves with its line and goes when the plugin has none.
#[gpui_kit::test]
fn a_plugins_line_markers_come_when_it_asks(cx: &mut TestAppContext) {
    let _turn = turn();
    let mut rig = rig_with(cx, &[("markers.txt", b"target\nother\n")]);
    rig.trust();
    install(&mut rig, "timers");
    let ws = rig.ws.clone();
    let view = opened(&mut rig, "markers.txt");
    let command = |rig: &mut Rig, command: &str, arg: Option<&str>| {
        let arg = arg.map(Into::into);
        let run = RunCommand { plugin: "timers".into(), command: command.into(), arg, ..RunCommand::default() };
        rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(run, cx)));
    };
    let rows = |cx: &gpui_kit::VisualTestContext| {
        view.read_with(cx, |v, _| v.decor.marks.plugins().iter().map(|m| m.row).collect::<Vec<_>>())
    };
    command(&mut rig, "schedule", Some("markers:markers.txt 300"));
    rig.until("the marker", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        rows(cx) == [0]
    });
    refresh(&mut rig);

    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let text = state.read_with(&rig.cx, |s, _| s.range_to_bounds(&(0..1)).unwrap());
    let icon = state.read_with(&rig.cx, |s, _| {
        let at = |x: i32| gpui_kit::point(text.left() - px(x as f32), text.center().y);
        let icons: Vec<_> = (1..120).map(at).filter(|p| s.gutter_icon_slot_at(*p) == Some(0)).collect();
        icons[icons.len() / 2]
    });
    rig.cx.simulate_mouse_move(icon, None, Modifiers::none());
    refresh(&mut rig);
    assert!(rig.cx.debug_bounds("plugin-marker-tip").is_some());
    rig.cx.simulate_mouse_move(text.center(), None, Modifiers::none());
    refresh(&mut rig);
    assert!(rig.cx.debug_bounds("plugin-marker-tip").is_none());

    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.focus(window, cx);
            s.set_cursor_position(gpui_kit::component::input::Position::new(0, 0), window, cx);
        })
    });
    rig.cx.simulate_input("\n");
    rig.cx.run_until_parked();
    assert_eq!(rows(&rig.cx), [1], "it follows its line until the plugin answers again");
    command(&mut rig, "refresh-markers", None);
    rig.until("no markers", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        rows(cx).is_empty()
    });
}

/// A plugin's button in the gutter runs its command, not while its line may have changed under it.
#[gpui_kit::test]
fn a_plugins_gutter_button_runs_its_command(cx: &mut TestAppContext) {
    let _turn = turn();
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\n")]);
    rig.trust();
    install(&mut rig, "language-features");
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    let view = opened(&mut rig, "a.txt");
    let ran = || {
        let at = ide_plugin::Invocation::default();
        host.run_command("test.language-features", "state", None, at).ok().flatten()
    };
    let rows = |cx: &gpui_kit::VisualTestContext| {
        view.read_with(cx, |v, _| v.decor.marks.plugins().iter().map(|m| m.row).collect::<Vec<_>>())
    };
    let click = |rig: &mut Rig| {
        rig.cx.update(|_, cx| view.update(cx, |v, cx| ide_gpui::edit::paint::decor::icon_click(v, 0, 0, cx)))
    };
    rig.until("the button", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        rows(cx) == [0]
    });
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
    rig.cx.simulate_input("x");
    assert!(click(&mut rig));
    rig.settle(std::time::Duration::from_millis(200));
    assert_eq!(ran(), None, "the text has changed since the plugin placed it");
    rig.until("the command", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        cx.update(|_, cx| view.update(cx, |v, cx| ide_gpui::edit::paint::decor::icon_click(v, 0, 0, cx)));
        ran().is_some()
    });
}

/// What a plugin adds to the documentation comes under it once the hover is open.
#[gpui_kit::test]
fn a_plugin_adds_to_an_open_hover(cx: &mut TestAppContext) {
    let _turn = turn();
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"fn widget() {}\n")]);
    install(&mut rig, "hover-append");
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    host.set_capability("test.hover-append", "code.semantics", true).unwrap();
    let view = opened(&mut rig, "a.fk");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    refresh(&mut rig);
    let at = state.read_with(&rig.cx, |s, _| s.range_to_bounds(&(4..5)).unwrap().center());
    let shown = |cx: &gpui_kit::VisualTestContext| {
        state.read_with(cx, |s, _| match &s.hover_popover()?.hover.contents {
            lsp_types::HoverContents::Markup(m) => Some(m.value.clone()),
            _ => None,
        })
    };
    let mut turn = 0;
    rig.until("the documentation", |cx| {
        // A move asks anew: the answer gets its time.
        if turn % 50 == 0 {
            cx.simulate_mouse_move(at, None, Modifiers::none());
        }
        turn += 1;
        cx.executor().advance_clock(std::time::Duration::from_millis(600));
        shown(cx).is_some()
    });
    rig.until("the plugin's part", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(50));
        shown(cx)
            .is_some_and(|t| t.contains("docs of widget") && t.ends_with("\n\n---\n\nDelayed documentation fixture"))
    });
}

/// A plugin's run configurations are listed again when it says they changed.
#[cfg(unix)]
#[gpui_kit::test]
fn run_configurations_are_listed_again_when_a_plugin_asks(cx: &mut TestAppContext) {
    let _turn = turn();
    let mut rig = rig_with(cx, &[("run-refresh.marker", b"")]);
    rig.trust();
    install(&mut rig, "run-refresh");
    let ws = rig.ws.clone();
    let host = ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    host.set_capability("test.run-refresh", "process:refresh-tool", true).unwrap();
    let (root, tool) = (rig.project(), rig.dir.path().join("refresh-tool"));
    std::fs::write(&tool, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&tool, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    host.choose_program("test.run-refresh", "process:refresh-tool", Some(&root), Some(&tool)).unwrap();
    let configs = |cx: &gpui_kit::VisualTestContext| {
        let run = ws.read_with(cx, |w, cx| w.run_bar().read(cx).run().clone());
        run.read_with(cx, |r, _| r.configs().iter().map(|c| c.name.clone()).collect::<Vec<_>>())
    };
    let run = RunCommand {
        plugin: "test.run-refresh".into(),
        command: "set-targets".into(),
        arg: Some("one, two".into()),
        ..RunCommand::default()
    };
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(run, cx)));
    rig.until("the new list", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        configs(cx).iter().any(|n| n == "Target two")
    });
}

/// A plugin's index of the project: found when it is installed, kept up by edits and by changes on disk. It puts icons
/// into the gutter and answers Go to Declaration.
#[gpui_kit::test]
fn a_plugins_index_leads_from_a_reference_to_its_definition(cx: &mut TestAppContext) {
    let _turn = turn();
    let mut rig = rig_with(cx, &[("a.idx", b"ref one\nref two\n"), ("b.idx", b"def one\n"), ("BUILD", b"def two\n")]);
    rig.trust();
    let dir = tempfile::tempdir().unwrap();
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ide-plugin/tests/fixtures/indexer");
    let copy = dir.path().join("indexer");
    std::fs::create_dir_all(copy.join("dist")).unwrap();
    std::fs::copy(fixture.join("dist/plugin.wasm"), copy.join("dist/plugin.wasm")).unwrap();
    let manifest = std::fs::read_to_string(fixture.join("plugin.toml")).unwrap();
    let manifest = manifest
        .replace("engines.openidea = \"^1.2\"", "engines.openidea = \"^1.24\"")
        .replace("extensions = [\"idx\"]", "extensions = [\"idx\"]\nfilenames = [\"BUILD\"]");
    std::fs::write(copy.join("plugin.toml"), manifest).unwrap();

    let view = opened(&mut rig, "a.idx");
    install(&mut rig, copy.to_str().unwrap());
    let rows = |cx: &gpui_kit::VisualTestContext| {
        view.read_with(cx, |v, _| v.decor.marks.plugins().iter().map(|m| m.row).collect::<Vec<_>>())
    };
    let wait = |rig: &mut Rig, want: &[u32]| {
        rig.until("the icons", |cx| {
            cx.executor().advance_clock(std::time::Duration::from_millis(50));
            rows(cx) == want
        });
    };
    wait(&mut rig, &[0, 1]);

    // An edit is indexed too, unsaved: the third line refers to something defined.
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let caret = |rig: &mut Rig, row: u32, column: u32| {
        rig.cx.update(|window, cx| {
            state.update(cx, |s, cx| {
                s.focus(window, cx);
                s.set_cursor_position(gpui_kit::component::input::Position::new(row, column), window, cx);
            })
        });
    };
    caret(&mut rig, 2, 0);
    rig.cx.simulate_input("ref one");
    wait(&mut rig, &[0, 1, 2]);

    refresh(&mut rig);
    caret(&mut rig, 1, 5);
    rig.cx.dispatch_action(gpui_kit::component::input::GoToDefinition);
    let ws = rig.ws.clone();
    rig.until("the definition", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("BUILD")))
    });

    std::fs::write(rig.project().join("b.idx"), "def other\n").unwrap();
    wait(&mut rig, &[1]);
}

#[gpui_kit::test]
fn a_plugin_names_the_tabs_of_its_files(cx: &mut TestAppContext) {
    let _turn = turn();
    let mut rig = rig_with(cx, &[("module.yaml", b"a: 1\n"), ("notes.txt", b"hi\n")]);
    rig.trust();
    install(&mut rig, "editor-tab-title");
    let plugins = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    plugins.set_capability("test.editor-tab-title", "project.read", true).unwrap();
    let (module, notes) = (opened(&mut rig, "module.yaml"), opened(&mut rig, "notes.txt"));
    let named = |rig: &mut Rig, wanted: &str| {
        let module = module.clone();
        rig.until(wanted, |cx| module.read_with(cx, |v, _| v.tab_name() == wanted));
    };
    named(&mut rig, "module: app");
    assert_eq!(notes.read_with(&rig.cx, |v, _| v.tab_name()), "notes.txt");
    assert_eq!(module.read_with(&rig.cx, |v, _| v.name()), "module.yaml", "it stays the same file");

    let refresh =
        RunCommand { plugin: "test.editor-tab-title".into(), command: "refresh".into(), ..RunCommand::default() };
    let ws = rig.ws.clone();
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(refresh, cx)));
    named(&mut rig, "module: refreshed");

    // Without the permission to read the project the file's own name is back.
    plugins.set_capability("test.editor-tab-title", "project.read", false).unwrap();
    named(&mut rig, "module.yaml");
}

/// A plugin's rename policy: the name is checked while it is typed, a refused one can't be chosen, and an element the
/// plugin protects says why instead of opening the dialog.
#[gpui_kit::test]
fn a_plugins_rename_policy_checks_the_name_and_refuses_protected_elements(cx: &mut TestAppContext) {
    let _turn = turn();
    let mut rig = rig_with(cx, &[("definition.idx", b"def route\nref route\n"), ("guarded.idx", b"def protected\n")]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    rig.trust();
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    for (fixture, id) in [("indexer", "test.indexer"), ("rename-policy", "test.rename-policy")] {
        install(&mut rig, fixture);
        rig.until("the plugin", |_| host.list(None).plugins.iter().any(|p| p.id == id && p.enabled));
    }
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let rename = |rig: &mut Rig, view: &gpui_kit::Entity<ide_gpui::edit::editor::DocView>| {
        view.update(&mut rig.cx, |v, cx| v.request_focus(cx));
        rig.cx.run_until_parked();
        rig.cx.update(|_, cx| view.read(cx).state.clone().update(cx, |s, cx| s.set_selected_range(5..5, cx)));
        rig.cx.simulate_keystrokes("shift-f6");
        rig.settle(std::time::Duration::from_millis(300));
    };

    let view = opened(&mut rig, "definition.idx");
    for _ in 0..40 {
        rename(&mut rig, &view);
        if overlay.read_with(&rig.cx, |o, _| o.is_open()) {
            break;
        }
    }
    assert_eq!(overlay.read_with(&rig.cx, |o, _| o.title().map(str::to_owned)).as_deref(), Some("Rename route"));
    let input = overlay.read_with(&rig.cx, |o, _| o.input().cloned()).unwrap();
    let verdict = overlay.clone();
    let typed = |rig: &mut Rig, name: &'static str, wanted: (&'static str, bool)| {
        let all = if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" };
        rig.cx.simulate_keystrokes(all);
        rig.cx.simulate_input(name);
        assert_eq!(input.read_with(&rig.cx, |i, _| i.value().to_string()), name);
        rig.until_clocked("the verdict", |cx| {
            verdict.read_with(cx, |o, cx| o.verdict(cx)) == Some((wanted.0.to_owned(), wanted.1))
        });
    };
    typed(&mut rig, "bad name", ("Use lowercase alias segments separated by dots", false));
    refresh(&mut rig);
    assert!(rig.cx.debug_bounds("prompt-verdict").is_some());
    rig.cx.simulate_keystrokes("enter");
    assert!(overlay.read_with(&rig.cx, |o, _| o.is_open()), "a refused name can't be chosen");
    typed(&mut rig, "new.route", ("", true));
    rig.cx.simulate_keystrokes("enter");
    assert!(!overlay.read_with(&rig.cx, |o, _| o.is_open()));
    rig.until("the rename", |cx| {
        view.read_with(cx, |v, cx| v.state.read(cx).text().to_string()) == "def new.route\nref new.route\n"
    });

    let view = opened(&mut rig, "guarded.idx");
    rename(&mut rig, &view);
    rig.until("the refusal", |cx| {
        overlay.read_with(cx, |o, _| o.notice().is_some_and(|(_, n)| n == "This generated alias cannot be renamed"))
    });
    assert!(!overlay.read_with(&rig.cx, |o, _| o.is_open()));
}

/// A plugin whose hints come from data it fetched asks the open editors to show them again.
#[gpui_kit::test]
fn a_plugins_inlay_hints_come_again_when_it_asks(cx: &mut TestAppContext) {
    let _turn = turn();
    let text = b"<?php\nfunction total(): int {}\n$x = $o->total();\n";
    let mut rig = rig_with(cx, &[("a.php", text)]);
    rig.trust();
    install(&mut rig, "inlay-hints");
    let view = opened(&mut rig, "a.php");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let shown = |cx: &gpui_kit::VisualTestContext| {
        state.read_with(cx, |s, _| s.inlay_hints().iter().any(|h| h.label.as_ref() == ": int"))
    };
    rig.until_clocked("the hint", |cx| shown(cx));
    let ws = rig.ws.clone();
    for (arg, comes) in [(Some("other.php"), false), (Some("a.php"), true), (None, true)] {
        state.update(&mut rig.cx, |s, cx| s.set_inlay_hints(Vec::new(), cx));
        let run = RunCommand {
            plugin: "test.inlay-hints".into(),
            command: "refresh".into(),
            arg: arg.map(Into::into),
            ..RunCommand::default()
        };
        rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(run, cx)));
        if comes {
            rig.until_clocked("the hint again", |cx| shown(cx));
        } else {
            for _ in 0..10 {
                rig.settle(std::time::Duration::from_millis(100));
            }
            assert!(!shown(&rig.cx), "a request for another file");
        }
    }
}

/// A completion endpoint that answers every request with `text` and counts them.
fn endpoint(text: &'static str) -> (u16, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let asked = count.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut len = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
            }
            let _ = reader.read_exact(&mut vec![0; len]);
            asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let body = format!(r#"{{"choices":[{{"text":"{text}"}}]}}"#);
            let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close";
            let _ = write!(stream, "{head}\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        }
    });
    (port, count)
}

/// What a plugin suggests is shown at the caret while typing: Escape hides it, Tab inserts it, and the setting turns
/// it off.
#[gpui_kit::test]
fn a_plugins_suggestion_is_shown_at_the_caret_and_taken_with_tab(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering::SeqCst;
    let _turn = turn();
    let mut rig = rig_with(cx, &[("a.txt", b"\n")]);
    rig.trust();
    install(&mut rig, "ai-completion");
    let (port, asked) = endpoint("a + b;");
    let id = "test.ai-completion";
    let plugins = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    plugins.grant(id, &ide_host::plugins::Consent::all()).unwrap();
    let url = format!("http://localhost:{port}");
    plugins.run_command(id, "set-endpoint", Some(&url), Default::default()).unwrap();
    let view = opened(&mut rig, "a.txt");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.focus(window, cx);
            s.set_selected_range(0..0, cx);
        })
    });
    let shown =
        |cx: &gpui_kit::VisualTestContext| state.read_with(cx, |s, _| s.inline_completion_text().map(str::to_owned));
    let text = |cx: &gpui_kit::VisualTestContext| state.read_with(cx, |s, _| s.text().to_string());

    rig.cx.simulate_input("x = ");
    rig.until_clocked("the suggestion", |cx| shown(cx).as_deref() == Some("a + b;"));
    assert_eq!(text(&rig.cx), "x = \n", "nothing is written yet");
    rig.cx.simulate_keystrokes("escape");
    assert_eq!(shown(&rig.cx), None);
    rig.cx.simulate_input("(");
    rig.until_clocked("the suggestion", |cx| shown(cx).is_some());
    rig.cx.simulate_keystrokes("tab");
    rig.cx.run_until_parked();
    assert!(text(&rig.cx).starts_with("x = (a + b;"), "{}", text(&rig.cx));

    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::SettingsScope::Global,
        "editor.inlineCompletion.enabled".into(),
        "false".into(),
    )
    .unwrap();
    rig.settle(std::time::Duration::from_millis(300));
    let before = asked.load(SeqCst);
    rig.cx.simulate_input(" ");
    for _ in 0..10 {
        rig.settle(std::time::Duration::from_millis(100));
    }
    assert_eq!((shown(&rig.cx), asked.load(SeqCst)), (None, before));
}

/// The lines of a suggestion at the end of the viewport come into view.
#[gpui_kit::test]
fn a_suggestion_of_several_lines_scrolls_into_view(cx: &mut TestAppContext) {
    let _turn = turn();
    let long = "line\n".repeat(200);
    let mut rig = rig_with(cx, &[("a.txt", long.as_bytes())]);
    rig.trust();
    install(&mut rig, "ai-completion");
    let (port, _) = endpoint("one\\ntwo\\nthree\\nfour\\nfive\\nsix\\nseven\\neight");
    let id = "test.ai-completion";
    let plugins = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    plugins.grant(id, &ide_host::plugins::Consent::all()).unwrap();
    plugins.run_command(id, "set-endpoint", Some(&format!("http://localhost:{port}")), Default::default()).unwrap();
    let view = opened(&mut rig, "a.txt");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    // The caret on the last row that is whole on screen.
    let rows = state.read_with(&rig.cx, |s, _| s.visible_row_range().unwrap());
    let last = (rows.end - 1) * "line\n".len() - 1;
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.focus(window, cx);
            s.set_selected_range(last..last, cx);
        })
    });
    rig.cx.run_until_parked();
    let before = state.read_with(&rig.cx, |s, _| s.scroll_offset().y);
    rig.cx.simulate_input("x");
    let at = state.read_with(&rig.cx, |s, _| s.scroll_offset().y);
    rig.until_clocked("the suggestion", |cx| state.read_with(cx, |s, _| s.inline_completion_text().is_some()));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let (after, row) = state.read_with(&rig.cx, |s, _| (s.scroll_offset().y, s.line_height().unwrap()));
    assert!(after <= at - row * 2., "scrolled from {before:?} to {at:?} while typing, then to {after:?}");
}
