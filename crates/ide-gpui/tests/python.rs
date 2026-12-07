//! Python with the real tools: the project interpreter of the status bar against basedpyright, and
//! gutter run targets through pytest and unittest.
//!
//! Needs `python3` (with `venv` and `pytest`) and `basedpyright-langserver` on PATH; the tests are ignored by default:
//! `cargo test -p ide-gpui --test python -- --ignored --test-threads 1`.

mod common;

use common::{Rig, rig_prepared};
use gpui_kit::{Entity, TestAppContext};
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
