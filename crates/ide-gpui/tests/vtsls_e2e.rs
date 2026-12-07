//! TypeScript in the native app against a real vtsls on `fixtures/ts-app`.
//! Runs on request (`-- --ignored`) with `vtsls` on PATH (`npm i -g @vtsls/language-server typescript`, the versions in
//! `.github/tool-versions.env`); without it the tests return.

mod common;

use common::{Rig, rig_prepared};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::editor::DocView;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn has_vtsls() -> bool {
    std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|d| d.join("vtsls").is_file()))
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A trusted project holding a copy of `fixtures/ts-app`; `None` without vtsls.
fn ts_app(cx: &mut TestAppContext) -> Option<Rig> {
    if !has_vtsls() {
        eprintln!("vtsls is not on PATH: skipped");
        return None;
    }
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ts-app");
    let mut rig = rig_prepared(cx, &[], false, |project| copy_dir(&fixture, project));
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    Some(rig)
}

fn open(rig: &mut Rig, rel: &str) -> Entity<DocView> {
    let file = rig.project().join(rel);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    let rel = rel.to_owned();
    rig.until("the tab", move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with(&rel)))
    });
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

/// Waits until vtsls answers a hover in `view` at `pos`: the project is loaded.
fn ready(rig: &mut Rig, view: &Entity<DocView>, pos: ide_core::Pos) {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let doc = view.read_with(&rig.cx, |v, _| v.doc);
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        let answer = std::rc::Rc::new(std::cell::RefCell::new(None));
        let sink = answer.clone();
        rig.cx.update(|_, cx| {
            let task = backend.call_trusted(cx, move |host, w| async move {
                ide_host::ops::lsp::lsp_hover(&host, &w, ide_core::RequestId::next(), doc, pos).await
            });
            cx.spawn(async move |_| *sink.borrow_mut() = Some(task.await)).detach();
        });
        rig.until("a hover answer", |_| answer.borrow().is_some());
        if matches!(answer.borrow_mut().take().unwrap(), Ok(Some(_))) {
            return;
        }
        assert!(Instant::now() < end, "vtsls never answered a hover");
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn wait_for(rig: &mut Rig, what: &str, secs: u64, mut done: impl FnMut(&mut Rig) -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !done(rig) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn read(path: PathBuf) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// `src/index.ts` open once its project is loaded: until then vtsls' syntax server answers alone, from the one file
/// (a definition is the import), so this waits for the semantic error the fixture has (`unusedHelper` is never read).
fn index_ready(cx: &mut TestAppContext) -> Option<(Rig, Entity<DocView>)> {
    let mut rig = ts_app(cx)?;
    let view = open(&mut rig, "src/index.ts");
    ready(&mut rig, &view, ide_core::Pos::new(1, 10));
    let path = view.read_with(&rig.cx, |v, _| v.path.clone());
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    wait_for(&mut rig, "the project to load", 120, |rig| {
        intel.read_with(&rig.cx, |i, _| i.diagnostics_for(&path).iter().any(|d| d.message.contains("unusedHelper")))
    });
    Some((rig, view))
}

#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn renaming_a_file_in_the_tree_updates_its_imports(cx: &mut TestAppContext) {
    let Some((mut rig, _)) = index_ready(cx) else { return };
    open(&mut rig, "src/money.ts");
    let from = rig.project().join("src/money.ts");
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    rig.cx.update(|window, cx| {
        tree.update(cx, |t, cx| {
            t.select(from.clone(), cx);
            t.rename_selected(window, cx);
        })
    });
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| {
        let overlay = rig.ws.read(cx).overlay().clone();
        let input = overlay.read(cx).input().cloned().expect("the name field");
        input.update(cx, |s, cx| s.set_value("price.ts", window, cx));
        overlay.update(cx, |o, cx| o.choose("Rename", window, cx));
    });
    let index = rig.project().join("src/index.ts");
    wait_for(&mut rig, "the import of the renamed file", 60, |_| read(index.clone()).contains("from \"./price.ts\""));
    let to = rig.project().join("src/price.ts");
    wait_for(&mut rig, "the moved file", 30, |_| to.is_file() && !from.exists());
    assert!(!read(rig.project().join("src/index.ts")).contains("./money.ts"));
    for file in ["src/index.ts", "src/cart.ts", "tests/cart.test.ts"] {
        let text = read(rig.project().join(file));
        assert!(text.contains("price.ts\"") && !text.contains("money.ts"), "{file}:\n{text}");
    }
    let ws = rig.ws.clone();
    rig.until("the renamed tab", move |cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().iter().any(|v| v.read(cx).path.ends_with("src/price.ts")))
    });
}
