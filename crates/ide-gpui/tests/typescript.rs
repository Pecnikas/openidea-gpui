//! TypeScript and TSX files in the editor, without a language server.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::editor::DocView;

fn open(rig: &mut Rig, name: &str) -> Entity<DocView> {
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    let name = name.to_owned();
    rig.until("the tab", move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with(&name)))
    });
    rig.cx.run_until_parked();
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab")
}

#[gpui_kit::test]
fn tsx_and_module_files_get_their_grammar(cx: &mut TestAppContext) {
    let mut rig = rig_with(
        cx,
        &[
            ("a.tsx", b"export const A = () => <div>{1}</div>;\n"),
            ("b.mts", b"export const b: number = 1;\n"),
            ("c.cts", b"export const c: number = 1;\n"),
            ("d.ts", b"export const d: number = 1;\n"),
        ],
    );
    for (file, language, grammar) in [
        ("a.tsx", "typescriptreact", "tsx"),
        ("b.mts", "typescript", "typescript"),
        ("c.cts", "typescript", "typescript"),
        ("d.ts", "typescript", "typescript"),
    ] {
        let view = open(&mut rig, file);
        let (id, name) = view.read_with(&rig.cx, |v, cx| (v.language.clone(), v.state.read(cx).language_name()));
        assert_eq!((id.as_str(), name.as_ref()), (language, grammar), "{file}");
    }
}

#[gpui_kit::test]
fn comment_line_in_a_tsx_file(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.tsx", b"const a = 1;\nconst b = 2;\n")]);
    let view = open(&mut rig, "a.tsx");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(0..0, cx)));
    rig.cx.simulate_keystrokes("cmd-/");
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "//const a = 1;\nconst b = 2;\n");
}

/// The configuration of Run 'index.ts' runs the fixture with the Node.js of its folder itself, once its version is known
/// (skipped without a Node.js that strips types).
#[test]
fn run_index_ts_of_the_fixture() {
    use ide_gpui::targets::TsRuntime;
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ts-app");
    let file = fixture.join("src/index.ts").canonicalize().unwrap();
    let dir = ide_gpui::targets::script_dir(&file, "src/index.ts").unwrap().to_path_buf();
    ide_gpui::targets::warm_node_version(&dir);
    let start = std::time::Instant::now();
    let version = loop {
        if let Some(version) = ide_gpui::targets::node_version_of(&dir) {
            break version;
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(30), "node --version did not answer");
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let Some(version) = version else { return eprintln!("no Node.js: skipped") };
    let runtime = ide_gpui::targets::node_type_stripping(&version);
    let expected = match runtime {
        Some(TsRuntime::Node) => vec!["src/index.ts"],
        Some(TsRuntime::NodeFlag) => vec!["--experimental-strip-types", "src/index.ts"],
        _ => return eprintln!("Node.js {version} cannot strip types: skipped"),
    };
    let target = ide_gpui::targets::script("src/index.ts").unwrap();
    let config = ide_gpui::targets::config(&target, &file, "src/index.ts").unwrap();
    assert_eq!(
        (config.command.as_str(), config.args.iter().map(String::as_str).collect::<Vec<_>>()),
        ("node", expected)
    );
    let out = std::process::Command::new(&config.command)
        .args(&config.args)
        .current_dir(config.cwd.as_ref().unwrap())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("Total"),
        "{config:?}\n{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
