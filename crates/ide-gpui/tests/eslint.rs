//! ESLint with the real `vscode-eslint-language-server` and the project's own eslint (`fixtures/js-app`, after
//! `npm install` there): problems in a JavaScript file and Fix ESLint Problems. Runs on request, with the server on
//! `PATH` or in `OPENIDEA_ESLINT_SERVER_DIR`:
//! `cargo test -p ide-gpui --test eslint -- --ignored --nocapture --test-threads=1`.

mod common;

use common::{Rig, rig_prepared};
use gpui_kit::TestAppContext;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SERVER: &str = "vscode-eslint-language-server";
const LEGACY: &str = "var total = 1;\nvar unused = 2;\nconsole.log(total);\n";

fn server_dir() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::var_os("OPENIDEA_ESLINT_SERVER_DIR")
        .map(PathBuf::from)
        .into_iter()
        .chain(std::env::split_paths(&path))
        .find(|d| d.join(SERVER).is_file())
}

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/js-app")
}

/// A project of `files` with the js-app's `node_modules`, the server first on `PATH`.
fn rig(cx: &mut TestAppContext, files: &[(&str, &[u8])]) -> Option<Rig> {
    let server = server_dir()?;
    let modules = fixture_dir().join("node_modules");
    if !modules.join("eslint").is_dir() {
        return None;
    }
    let mut rig = rig_prepared(cx, files, false, |project| {
        std::os::unix::fs::symlink(&modules, project.join("node_modules")).unwrap();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let all = std::env::join_paths(std::iter::once(server).chain(std::env::split_paths(&path))).unwrap();
        // SAFETY: set before the project opens; the tests of this binary run one at a time (`--test-threads=1`).
        unsafe { std::env::set_var("PATH", all) };
    });
    rig.trust();
    Some(rig)
}

fn open(rig: &mut Rig, name: &str) -> PathBuf {
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join(name);
    let target = file.clone();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(target, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    file
}

/// `source: code` of every problem of `file`.
fn problems(rig: &Rig, file: &Path) -> Vec<String> {
    rig.ws.read_with(&rig.cx, |w, cx| {
        let list = w.intel().read(cx).diagnostics_for(file);
        list.iter()
            .map(|d| format!("{}: {}", d.source.as_deref().unwrap_or(""), d.code.as_deref().unwrap_or("")))
            .collect()
    })
}

fn settled<T>(rig: &mut Rig, secs: u64, mut probe: impl FnMut(&Rig) -> T, done: impl Fn(&T) -> bool) -> T {
    let end = Instant::now() + Duration::from_secs(secs);
    loop {
        rig.cx.run_until_parked();
        let got = probe(rig);
        if done(&got) || Instant::now() > end {
            return got;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn editor_text(rig: &Rig) -> String {
    rig.ws.read_with(&rig.cx, |w, cx| {
        w.active_editor(cx).map(|v| v.read(cx).state.read(cx).text().to_string()).unwrap_or_default()
    })
}

#[gpui_kit::test]
#[ignore = "needs vscode-eslint-language-server"]
fn eslint_reports_no_var_and_unused_variables_and_fix_eslint_problems_rewrites_var(cx: &mut TestAppContext) {
    let config = std::fs::read(fixture_dir().join("eslint.config.js")).unwrap();
    let package = std::fs::read(fixture_dir().join("package.json")).unwrap();
    let files: [(&str, &[u8]); 3] =
        [("eslint.config.js", &config), ("package.json", &package), ("src/legacy.js", LEGACY.as_bytes())];
    let Some(mut rig) = rig(cx, &files) else { return eprintln!("skipped: no {SERVER} or eslint in js-app") };
    let file = open(&mut rig, "src/legacy.js");
    let found = settled(
        &mut rig,
        60,
        |r| problems(r, &file),
        |p| p.iter().any(|m| m == "eslint: no-var") && p.iter().any(|m| m == "eslint: no-unused-vars"),
    );
    eprintln!("{found:#?}");
    assert!(found.iter().any(|m| m == "eslint: no-var"), "{found:?}");
    assert!(found.iter().any(|m| m == "eslint: no-unused-vars"), "{found:?}");

    rig.cx.dispatch_action(ide_gpui::actions::FixEslintProblems);
    let text = settled(&mut rig, 30, editor_text, |t| !t.contains("var "));
    // `no-var` turns both into `let`, then `prefer-const` makes the one never reassigned `const`.
    assert_eq!(text, "const total = 1;\nconst unused = 2;\nconsole.log(total);\n");
    let left = settled(&mut rig, 30, |r| problems(r, &file), |p| !p.iter().any(|m| m == "eslint: no-var"));
    assert!(!left.iter().any(|m| m == "eslint: no-var"), "{left:?}");
}

#[gpui_kit::test]
#[ignore = "needs vscode-eslint-language-server"]
fn eslint_does_not_start_without_an_eslint_configuration(cx: &mut TestAppContext) {
    let files: [(&str, &[u8]); 2] = [("package.json", b"{\"name\":\"plain\"}\n"), ("index.js", LEGACY.as_bytes())];
    let Some(mut rig) = rig(cx, &files) else { return eprintln!("skipped: no {SERVER} or eslint in js-app") };
    let file = open(&mut rig, "index.js");
    let lines = settled(&mut rig, 5, |r| r.ws.read_with(&r.cx, |w, cx| w.intel().read(cx).server_lines()), |_| false);
    eprintln!("{lines:#?}");
    assert!(!lines.iter().any(|l| l.to_lowercase().contains("eslint")), "{lines:?}");
    assert!(!problems(&rig, &file).iter().any(|m| m.starts_with("eslint")));
}
