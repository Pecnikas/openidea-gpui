//! Inspect Code against jdtls on a Gradle Java module: the Inspection Results tree lists the unused imports and
//! the unused local, Enter opens a problem at its line, Apply Fix on a file of the unused-import inspection removes
//! both imports, and Code Cleanup organizes another file's imports as one undo step.
//!
//! `PATH=<folder with jdtls>:$PATH cargo test -p ide-gpui --test lang inspect_e2e:: -- --ignored --nocapture`
//! (jdtls needs JDK 25; Gradle 8 imports the module).

use crate::common;

use common::{Rig, rig_prepared};
use gpui_kit::TestAppContext;
use ide_core::Severity;
use ide_gpui::code::analysis::inspect::{Node, Scope};
use std::time::{Duration, Instant};

const PRICES: &str = "package shop;\n\nimport java.util.UUID;\nimport java.io.File;\nimport java.util.List;\n\npublic class Prices {\n    public int total(List<Integer> prices) {\n        int unused = 42;\n        return prices.stream().mapToInt(Integer::intValue).sum();\n    }\n}\n";
const REPORT: &str = "package shop;\n\nimport java.util.Map;\n\npublic class Report {\n    public String title() {\n        return \"Prices\";\n    }\n}\n";
const UNUSED_IMPORT: &str = "Java(268435844)";
const UNUSED_LOCAL: &str = "Java(536870973)";

fn wait_for(rig: &mut Rig, what: &str, limit: Duration, done: impl Fn(&mut Rig) -> bool) {
    let end = Instant::now() + limit;
    while !done(rig) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        rig.cx.executor().advance_clock(Duration::from_millis(200));
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Inspects the module until jdtls has imported it and reports its problems.
fn inspect_module(rig: &mut Rig) {
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.inspection());
    let module = rig.project().canonicalize().unwrap();
    let end = Instant::now() + Duration::from_secs(400);
    loop {
        let scope = Scope::Module(module.clone());
        rig.cx.update(|window, cx| {
            rig.ws.update(cx, |w, cx| ide_gpui::code::analysis::inspect::start(w, scope, None, window, cx))
        });
        let p = panel.clone();
        let limit = Duration::from_secs(300);
        wait_for(rig, "the inspection", limit, |r| p.read_with(&r.cx, |p, _| !p.running() && p.summary().is_some()));
        let summary = panel.read_with(&rig.cx, |p, _| p.summary().cloned().unwrap());
        println!("SUMMARY files={} problems={} skipped={}", summary.files, summary.problems, summary.skipped);
        if summary.problems >= 4 {
            return;
        }
        assert!(Instant::now() < end, "jdtls reported no problems");
        std::thread::sleep(Duration::from_secs(5));
    }
}

#[gpui_kit::test]
#[ignore = "needs jdtls and Gradle"]
fn inspect_code_with_jdtls_opens_fixes_and_cleans_up(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[
        ("settings.gradle.kts", b"rootProject.name = \"shop\"\n"),
        ("build.gradle.kts", b"plugins { java }\n"),
        ("src/main/java/shop/Prices.java", PRICES.as_bytes()),
        ("src/main/java/shop/Report.java", REPORT.as_bytes()),
    ];
    let mut rig = rig_prepared(cx, files, false, |_| {});
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    inspect_module(&mut rig);
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.inspection());
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.title().to_owned()), "Module 'project'");

    let groups = panel.read_with(&rig.cx, |p, _| p.groups());
    assert_eq!(groups[0].severity, Severity::Warning);
    let kinds: Vec<_> = groups[0].kinds.iter().map(|k| (k.kind.as_str(), k.count)).collect();
    assert_eq!(kinds, [(UNUSED_IMPORT, 3), (UNUSED_LOCAL, 1)]);
    let imports = &groups[0].kinds[0];
    let prices = imports.files.iter().find(|f| f.rel.ends_with("Prices.java")).unwrap();
    let messages: Vec<_> = prices.problems.iter().map(|d| d.message.as_str()).collect();
    assert_eq!(messages, ["The import java.util.UUID is never used", "The import java.io.File is never used"]);

    // Enter on the unused local opens Prices.java at its line.
    let rows = panel.read_with(&rig.cx, |p, _| p.visible_rows());
    let local =
        rows.into_iter().find(|n| matches!(n, Node::Problem(_, kind, _, _, _) if kind == UNUSED_LOCAL)).unwrap();
    panel.update_in(&mut rig.cx, |p, window, cx| {
        window.focus(p.focus_handle(), cx);
        p.select(local, cx)
    });
    rig.cx.simulate_keystrokes("enter");
    let ws = rig.ws.clone();
    wait_for(&mut rig, "the editor", Duration::from_secs(30), |r| {
        ws.read_with(&r.cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("Prices.java")))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.cursor(cx).line), 8);

    // Apply Fix on Prices.java under the unused-import inspection: jdtls's "Remove unused import" for each.
    // The fixes are those of the problems the editor shows, which jdtls reports again for the opened file.
    let (v, import) = (view.clone(), PRICES.find("java.util.UUID").unwrap());
    wait_for(&mut rig, "the problems in the editor", Duration::from_secs(60), |r| {
        !v.read_with(&r.cx, |v, _| v.diagnostics_at(import)).is_empty()
    });
    let file = Node::File(Severity::Warning, UNUSED_IMPORT.to_owned(), prices.path.clone());
    // On a busy machine jdtls answers too late, which the panel says; as long as nothing changed, ask again.
    for attempt in 1.. {
        panel.update(&mut rig.cx, |p, cx| {
            p.select(file.clone(), cx);
            p.fix_selected(cx)
        });
        wait_for(&mut rig, "the fixes", Duration::from_secs(120), |r| panel.read_with(&r.cx, |p, _| !p.fixing()));
        let late = panel.read_with(&rig.cx, |p, _| p.note().is_some_and(|n| n.ends_with("timed out")));
        if !late || attempt == 3 || view.read_with(&rig.cx, |v, cx| v.text(cx)) != PRICES {
            break;
        }
    }
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.note().map(str::to_owned)).as_deref(), Some("Fixed 2 problems"));
    let fixed = PRICES.replace("import java.util.UUID;\nimport java.io.File;\n", "");
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), fixed);

    // Code Cleanup on Report.java organizes its imports in one step, which one undo takes back.
    let report = prices.path.with_file_name("Report.java");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(report.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    let r = report.clone();
    wait_for(&mut rig, "Report.java", Duration::from_secs(30), |rig| {
        ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == r))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let s = state.clone();
    wait_for(&mut rig, "the text", Duration::from_secs(30), |r| s.read_with(&r.cx, |s, _| s.text().len() > 0));
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.dispatch_action(ide_gpui::code::analysis::inspect::CodeCleanup);
    let v = view.clone();
    wait_for(&mut rig, "the cleanup", Duration::from_secs(60), |r| {
        !v.read_with(&r.cx, |v, cx| v.text(cx)).contains("import java.util.Map;")
    });
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), REPORT.replace("import java.util.Map;\n\n", ""));
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" });
    let v = view.clone();
    wait_for(&mut rig, "the undo", Duration::from_secs(30), |r| v.read_with(&r.cx, |v, cx| v.text(cx)) == REPORT);
}
