//! Python with the real tools: the project interpreter of the status bar against basedpyright, and
//! gutter run targets through pytest and unittest, and debug sessions through debugpy.
//!
//! Needs `python3` (with `venv`, `pytest` and `debugpy`) and `basedpyright-langserver` on PATH; the tests are ignored by default:
//! `cargo test -p ide-gpui --test python -- --ignored --test-threads 1`.

mod common;

use common::{Rig, rig_prepared};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::debug::Debugger;
use ide_gpui::python::Interpreters;
use ide_gpui::run::Run;
use ide_gpui::targets::{self, Kind};
use std::path::{Path, PathBuf};
use std::process::Command;

/// A virtualenv at `dir` without pip (fast); `module` is installed into its site-packages when given.
fn venv(dir: &Path, module: Option<&str>) -> PathBuf {
    venv_with(dir, module, false)
}

/// `venv`, seeing the system's packages (pytest) when `system` is set.
fn venv_with(dir: &Path, module: Option<&str>, system: bool) -> PathBuf {
    let mut command = Command::new("python3");
    command.args(["-m", "venv", "--without-pip"]);
    if system {
        command.arg("--system-site-packages");
    }
    let ok = command.arg(dir).status().unwrap().success();
    assert!(ok, "python3 -m venv {}", dir.display());
    if let Some(module) = module {
        let lib = std::fs::read_dir(dir.join("lib")).unwrap().next().unwrap().unwrap().path();
        let package = lib.join("site-packages").join(module);
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("__init__.py"), "def greet() -> str:\n    return 'hi'\n").unwrap();
    }
    dir.join("bin/python")
}

fn interpreters(rig: &Rig) -> Entity<Interpreters> {
    rig.ws.read_with(&rig.cx, |w, cx| w.status_bar().read(cx).interpreters().clone())
}

fn label(rig: &Rig, python: &Entity<Interpreters>) -> Option<String> {
    python.read_with(&rig.cx, |p, _| p.status().map(|s| s.label(&p.hidden())))
}

fn unresolved(rig: &Rig, file: &Path) -> bool {
    rig.ws.read_with(&rig.cx, |w, cx| {
        w.intel().read(cx).diagnostics_for(file).iter().any(|d| d.message.contains("\"fancylib\""))
    })
}

fn settle(rig: &mut Rig, python: &Entity<Interpreters>) {
    let p = python.clone();
    rig.until("the interpreter status", move |cx| p.read_with(cx, |p, _| !p.busy() && p.status().is_some()));
}

#[gpui_kit::test]
#[ignore = "needs python3 and basedpyright-langserver"]
fn the_chosen_interpreter_reaches_basedpyright_and_a_vanished_one_is_invalid(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[
        ("pyproject.toml", b"[project]\nname = \"demo\"\nversion = \"0\"\n"),
        ("main.py", b"import fancylib\n\nfancylib.greet()\ncount: int = \"three\"\n"),
    ];
    let mut other = None;
    let mut rig = rig_prepared(cx, files, false, |project| {
        venv(&project.join(".venv"), None);
        other = Some(venv(&project.join("envs/with-lib"), Some("fancylib")));
    });
    let other = other.unwrap();
    rig.trust();
    let python = interpreters(&rig);
    let root = rig.project();
    rig.cx.update(|_, cx| python.update(cx, |p, cx| p.sync(Some(&root), true, cx)));
    settle(&mut rig, &python);
    let first = label(&rig, &python).unwrap();
    assert!(first.starts_with("Python 3"), "the project venv is detected: {first}");
    let current = python.read_with(&rig.cx, |p, _| p.status().unwrap().python.clone()).unwrap();
    assert_eq!(current, root.join(".venv/bin/python"));

    let main = root.join("main.py");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(main.clone(), None, window, cx)));
    let m = main.clone();
    let ws = rig.ws.clone();
    rig.until("the unresolved import and the type error", move |cx| {
        ws.read_with(cx, |w, cx| {
            let list = w.intel().read(cx).diagnostics_for(&m);
            list.iter().any(|d| d.message.contains("\"fancylib\"")) && list.len() >= 2
        })
    });
    let before = rig.ws.read_with(&rig.cx, |w, cx| w.intel().read(cx).diagnostics_for(&main));
    eprintln!("diagnostics on .venv: {:?}", before.iter().map(|d| &d.message).collect::<Vec<_>>());

    rig.cx.update(|_, cx| python.update(cx, |p, cx| p.select(other.clone(), cx)));
    let settings = root.join(".openidea/settings.toml");
    rig.until("the setting", |_| {
        std::fs::read_to_string(&settings).is_ok_and(|s| s.contains("envs/with-lib/bin/python"))
    });
    let p = python.clone();
    rig.until("the label follows", move |cx| {
        p.read_with(cx, |p, _| p.status().and_then(|s| s.python.clone()))
            .is_some_and(|py| py.ends_with("envs/with-lib/bin/python"))
    });
    let m = main.clone();
    let ws = rig.ws.clone();
    // The type error stays: the new server has analysed the file, and only the import is gone.
    rig.until("the import resolves on the new interpreter", move |cx| {
        ws.read_with(cx, |w, cx| {
            let list = w.intel().read(cx).diagnostics_for(&m);
            list.iter().any(|d| d.message.contains("\"Literal['three']\"") || d.message.contains("\"str\""))
                && !list.iter().any(|d| d.message.contains("\"fancylib\""))
        })
    });
    assert!(!unresolved(&rig, &main));

    // The chosen interpreter is uninstalled: the item says so instead of naming another one.
    std::fs::remove_dir_all(root.join("envs")).unwrap();
    rig.cx.update(|_, cx| python.update(cx, |p, cx| p.refresh(cx)));
    let p = python.clone();
    rig.until("the invalid interpreter", move |cx| {
        p.read_with(cx, |p, _| !p.busy() && p.status().is_some_and(|s| s.invalid()))
    });
    assert_eq!(label(&rig, &python).as_deref(), Some("Invalid interpreter"));
}

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

/// Runs the gutter configuration of the target named `name` in `rel` and returns the console text once it exits.
fn run_target(rig: &mut Rig, rel: &str, name: &str, tab: usize) -> (ide_run::RunConfig, String) {
    let file = rig.project().join(rel);
    let text = std::fs::read_to_string(&file).unwrap();
    let found = targets::find(rel, &text);
    let target = found.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("no target {name} in {found:?}"));
    let config = targets::config(target, &file, rel).unwrap();
    let run = run(rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config.clone(), cx)));
    let r = run.clone();
    rig.until("the run to end", move |cx| r.read_with(cx, |r, _| r.exit_code(tab).is_some()));
    let out = run.read_with(&rig.cx, |r, cx| r.view(tab).map(|v| v.read(cx).text()).unwrap_or_default());
    (config, out)
}

#[gpui_kit::test]
#[ignore = "needs python3 with pytest"]
fn gutter_targets_run_exactly_one_test_on_the_project_interpreter(cx: &mut TestAppContext) {
    let pytest = b"class TestCalc:\n    def test_add(self):\n        assert 1 + 1 == 2\n\n    def test_add_negative(self):\n        assert -1 + -1 == -2\n\n\ndef test_add():\n    assert True\n";
    let unittest = b"import unittest\n\n\nclass StockTest(unittest.TestCase):\n    def test_take(self):\n        self.assertEqual(2, 2)\n\n    def test_take_more(self):\n        self.assertEqual(3, 3)\n";
    let conftest =
        b"import sys\n\n\ndef pytest_report_header():\n    return 'in-venv=' + str(sys.prefix.endswith('.venv'))\n";
    let files: &[(&str, &[u8])] = &[
        ("pyproject.toml", b"[project]\nname = \"calc\"\nversion = \"0\"\n"),
        ("tests/__init__.py", b""),
        ("tests/conftest.py", conftest),
        ("tests/test_calc.py", pytest),
        ("tests/test_stock.py", unittest),
    ];
    let mut rig = rig_prepared(cx, files, false, |project| {
        venv_with(&project.join(".venv"), None, true);
    });
    rig.trust();

    let (config, out) = run_target(&mut rig, "tests/test_calc.py", "TestCalc.test_add", 0);
    assert_eq!(config.args, ["-m", "pytest", "tests/test_calc.py::TestCalc::test_add"]);
    assert!(out.contains("1 passed"), "one test, not `-k test_add`'s three: {out}");
    assert!(out.contains("in-venv=True"), "the project interpreter runs it: {out}");

    let (_, out) = run_target(&mut rig, "tests/test_calc.py", "test_add", 1);
    assert!(out.contains("1 passed"), "the top-level test alone: {out}");

    let (config, out) = run_target(&mut rig, "tests/test_stock.py", "StockTest.test_take", 2);
    assert_eq!((config.kind.as_str(), config.args[2].as_str()), ("unittest", "tests.test_stock.StockTest.test_take"));
    assert!(out.contains("Ran 1 test") && out.contains("OK"), "{out}");

    let suite = targets::find("tests/test_calc.py", std::str::from_utf8(pytest).unwrap());
    assert_eq!(suite.iter().filter(|t| t.kind == Kind::Suite).count(), 1);
}

const APP: &str = "import sys


def total(n):
    acc = 0
    for i in range(n):
        acc += i * 2
    return acc


def risky():
    try:
        raise ValueError(\"caught here\")
    except ValueError:
        return \"recovered\"


if __name__ == \"__main__\":
    print(\"total=\" + str(total(5)))
    print(risky())
    sys.exit(7)
";

/// 0-based lines of `APP`.
const ACC_LINE: u32 = 6;
const RAISE_LINE: u32 = 12;
const EXIT_LINE: u32 = 20;

fn debugger(rig: &Rig) -> Entity<Debugger> {
    rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone())
}

fn breakpoint(rig: &mut Rig, file: &Path, line: u32, condition: Option<&str>) {
    let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    let condition = condition.map(str::to_owned);
    rig.cx.update(|_, cx| {
        bps.update(cx, |b, cx| {
            b.toggle(file, line, cx);
            if condition.is_some() {
                b.update(file, line, |bp| bp.condition = condition.clone(), cx);
            }
        })
    });
}

fn value(d: &Debugger, name: &str) -> Option<String> {
    d.variable_rows().into_iter().find(|v| v.1 == name).map(|v| v.2)
}

/// Waits for a stop with `name` among the variables, or fails with the debugger's message.
fn wait_stop(rig: &mut Rig, dbg: &Entity<Debugger>, what: &str, name: &'static str) {
    let d = dbg.clone();
    rig.until(what, move |cx| {
        d.read_with(cx, |d, _| {
            assert!(d.message().is_none() && d.missing().is_none(), "{:?} {:?}", d.message(), d.missing());
            d.is_stopped() && value(d, name).is_some()
        })
    });
}

fn python_debug(args: &[&str]) -> ide_run::RunConfig {
    ide_run::RunConfig {
        id: "test:app".into(),
        name: "app".into(),
        kind: "python".into(),
        command: "python3".into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: Some("debugpy".into()),
        allow_parallel: false,
        extras: Default::default(),
    }
}

#[gpui_kit::test]
#[ignore = "needs python3 with debugpy"]
fn a_debugpy_session_stops_evaluates_steps_breaks_on_a_raised_exception_and_ends(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[("pyproject.toml", b"[project]\nname = \"app\"\nversion = \"0\"\n")];
    let mut rig = rig_prepared(cx, files, false, |project| {
        std::fs::write(project.join("app.py"), APP).unwrap();
        venv_with(&project.join(".venv"), None, true);
    });
    rig.trust();
    let root = rig.project().canonicalize().unwrap();
    let file = root.join("app.py");
    breakpoint(&mut rig, &file, ACC_LINE, Some("i == 3"));
    let dbg = debugger(&rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.set_exception_choice("raised", true, cx)));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(python_debug(&["app.py"])), cx)));

    // The conditional breakpoint stops on the iteration it names, in the project's venv.
    wait_stop(&mut rig, &dbg, "the conditional breakpoint", "acc");
    let (location, frames, i, acc) =
        dbg.read_with(&rig.cx, |d, _| (d.location(), d.frames(), value(d, "i"), value(d, "acc")));
    assert_eq!(location, Some((file.clone(), ACC_LINE)), "{frames:?}");
    assert_eq!(frames[0].0, "total");
    assert_eq!((i.as_deref(), acc.as_deref()), (Some("3"), Some("6")));
    rig.cx.update(|_, cx| {
        dbg.update(cx, |d, cx| {
            d.evaluate("acc + 1".into(), cx);
            d.evaluate("sys.prefix".into(), cx);
        })
    });
    let d = dbg.clone();
    rig.until("the evaluations", move |cx| {
        d.read_with(cx, |d, _| {
            let text = d.console_text();
            text.lines().any(|l| l.trim() == "7") && text.contains(".venv")
        })
    });

    // Step over moves to the loop header with the new total.
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.step(ide_dap::StepKind::Over, cx)));
    let d = dbg.clone();
    rig.until("the step", move |cx| {
        d.read_with(cx, |d, _| {
            d.is_stopped() && d.location().is_some_and(|l| l.1 != ACC_LINE) && value(d, "acc").is_some()
        })
    });
    let (location, acc) = dbg.read_with(&rig.cx, |d, _| (d.location(), value(d, "acc")));
    assert_eq!(location, Some((file.clone(), ACC_LINE - 1)));
    assert_eq!(acc.as_deref(), Some("12"));

    // Without the breakpoint, "On raised" stops where the caught ValueError is raised.
    let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.remove(&file, ACC_LINE, cx)));
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    let at = file.clone();
    rig.until("the removal to reach the host", move |_| {
        ide_host::ops::debug::debug_breakpoint_states(&host, at.clone()).is_ok_and(|s| s.is_empty())
    });
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
    let d = dbg.clone();
    rig.until("the exception stop", move |cx| {
        d.read_with(cx, |d, _| d.is_stopped() && d.location().is_some_and(|l| l.1 == RAISE_LINE))
    });
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.frames()[0].0.clone()), "risky");

    // "Uncaught" (on by default, as in the adapter) stops at the SystemExit of `sys.exit(7)`; then the
    // session ends with the program.
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.set_exception_choice("raised", false, cx)));
    rig.cx.run_until_parked();
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
    let d = dbg.clone();
    rig.until("the uncaught SystemExit", move |cx| {
        d.read_with(cx, |d, _| d.is_stopped() && d.location().is_some_and(|l| l.1 == EXIT_LINE))
    });
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
    let d = dbg.clone();
    rig.until("the end", move |cx| d.read_with(cx, |d, _| !d.is_live() && d.finished().is_some()));
    dbg.read_with(&rig.cx, |d, _| {
        let finished = d.finished().unwrap();
        let out: Vec<_> = finished.console.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(finished.code, Some(7), "{out:?}");
        assert!(out.iter().any(|l| l.contains("total=20")) && out.iter().any(|l| l.contains("recovered")), "{out:?}");
    });
}

#[gpui_kit::test]
#[ignore = "needs python3 with pytest and debugpy"]
fn the_gutter_debugs_a_pytest_test_and_stops_in_it(cx: &mut TestAppContext) {
    let test = b"def double(n):\n    return n * 2\n\n\nclass TestCalc:\n    def test_double(self):\n        result = double(21)\n        assert result == 42\n\n    def test_other(self):\n        assert True\n";
    let files: &[(&str, &[u8])] = &[
        ("pyproject.toml", b"[project]\nname = \"calc\"\nversion = \"0\"\n"),
        ("tests/__init__.py", b""),
        ("tests/test_calc.py", test),
    ];
    let mut rig = rig_prepared(cx, files, false, |project| {
        venv_with(&project.join(".venv"), None, true);
    });
    rig.trust();
    let root = rig.project().canonicalize().unwrap();
    let file = root.join("tests/test_calc.py");
    breakpoint(&mut rig, &file, 7, None);
    let text = std::fs::read_to_string(&file).unwrap();
    let found = targets::find("tests/test_calc.py", &text);
    let target = found.iter().find(|t| t.name == "TestCalc.test_double").unwrap();
    let config = targets::config(target, &file, "tests/test_calc.py").unwrap();
    let dbg = debugger(&rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    wait_stop(&mut rig, &dbg, "the stop in the test", "result");
    let (location, frames, result) = dbg.read_with(&rig.cx, |d, _| (d.location(), d.frames(), value(d, "result")));
    assert_eq!(location, Some((file.clone(), 7)), "{frames:?}");
    assert_eq!(frames[0].0, "test_double");
    assert_eq!(result.as_deref(), Some("42"));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
    let d = dbg.clone();
    rig.until("the end", move |cx| d.read_with(cx, |d, _| !d.is_live() && d.finished().is_some()));
    dbg.read_with(&rig.cx, |d, _| {
        let finished = d.finished().unwrap();
        let out: Vec<_> = finished.console.iter().map(|l| l.text.as_str()).collect();
        assert!(out.iter().any(|l| l.contains("1 passed")), "only the chosen test runs: {out:?}");
    });
}

/// The tool list asks the project interpreter, which has debugpy here; the configuration's own
/// interpreter does not, and the host refuses it: the install of OpenIDEA's copy is offered.
#[gpui_kit::test]
#[ignore = "needs python3 with debugpy"]
fn an_interpreter_without_debugpy_offers_the_install(cx: &mut TestAppContext) {
    if ide_dap::adapter::tools_root().is_some_and(|r| r.join("debugpy/lib/debugpy/__init__.py").is_file()) {
        println!("SKIPPED: OpenIDEA's own debugpy is installed on this machine");
        return;
    }
    let files: &[(&str, &[u8])] = &[("pyproject.toml", b"[project]\nname = \"app\"\nversion = \"0\"\n")];
    let mut bare = None;
    let mut rig = rig_prepared(cx, files, false, |project| {
        std::fs::write(project.join("app.py"), APP).unwrap();
        venv_with(&project.join(".venv"), None, true);
        bare = Some(venv(&project.join("envs/bare"), None));
    });
    rig.trust();
    let mut config = python_debug(&["app.py"]);
    config.command = bare.unwrap().to_string_lossy().into_owned();
    let dbg = debugger(&rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    let d = dbg.clone();
    rig.until("the outcome", move |cx| {
        d.read_with(cx, |d, _| d.missing().is_some() || d.message().is_some() || d.is_live())
    });
    dbg.read_with(&rig.cx, |d, _| {
        let missing = d.missing().unwrap_or_else(|| panic!("the install offer, not {:?}", d.message()));
        assert_eq!(missing.tool, "debugpy", "{missing:?}");
        assert!(missing.can_install, "{missing:?}");
        assert!(!d.is_live() && d.sessions().is_empty());
    });
}
