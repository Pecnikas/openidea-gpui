//! Python with the real tools: the project interpreter of the status bar against basedpyright.
//!
//! Needs `python3` (with `venv`) and `basedpyright-langserver` on PATH; the tests are ignored by default:
//! `cargo test -p ide-gpui --test python -- --ignored --test-threads 1`.

mod common;

use common::{Rig, rig_prepared};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::python::Interpreters;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A virtualenv at `dir` without pip (fast); `module` is installed into its site-packages when given.
fn venv(dir: &Path, module: Option<&str>) -> PathBuf {
    let ok = Command::new("python3").args(["-m", "venv", "--without-pip"]).arg(dir).status().unwrap().success();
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
