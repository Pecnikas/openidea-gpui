//! Run with Coverage through a real Gradle (the `gradle` on `PATH`, 8.x) and JaCoCo: a `test` configuration runs in
//! the Run tool window with the host's JaCoCo init script; once it ends the Coverage tool window shows the class with
//! its line and branch percentages, and the open editor turns green, yellow and red.
//!
//! `cargo test -p ide-gpui --test tools coverage_e2e:: -- --ignored --nocapture` (needs `gradle`, a JDK and Maven Central).

use crate::common;

use common::{Rig, rig_with};
use gpui_kit::component::input::RopeExt as _;
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::edit::editor::DocView;
use ide_gpui::exec::coverage::{LineState, format_percent};
use ide_gpui::shell::workspace::ToolId;
use std::time::{Duration, Instant};

const BUILD: &[u8] = br#"plugins { java }
repositories { mavenCentral() }
dependencies {
    testImplementation("org.junit.jupiter:junit-jupiter:5.10.2")
    testRuntimeOnly("org.junit.platform:junit-platform-launcher")
}
tasks.test { useJUnitPlatform() }
"#;
const PRICES: &str = "package shop;\n\npublic class Prices {\n    public int total(int a) {\n        if (a > 0) return a;\n        return 0;\n    }\n}\n";
const TEST: &[u8] = br#"package shop;

import static org.junit.jupiter.api.Assertions.assertEquals;
import org.junit.jupiter.api.Test;

class PricesTest {
    @Test
    void positive() {
        assertEquals(3, new Prices().total(3));
    }
}
"#;

fn wait_for(rig: &mut Rig, what: &str, limit: Duration, done: impl Fn(&mut Rig) -> bool) {
    let end = Instant::now() + limit;
    while !done(rig) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        rig.cx.executor().advance_clock(Duration::from_millis(100));
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn stripes(rig: &Rig, view: &Entity<DocView>) -> Vec<(u32, LineState)> {
    view.read_with(&rig.cx, |v, cx| {
        let text = v.state.read(cx).text().clone();
        v.decor.coverage_stripes(cx).into_iter().map(|(r, s)| (text.offset_to_point(r.start).row as u32, s)).collect()
    })
}

#[gpui_kit::test]
#[ignore = "runs Gradle with Maven Central"]
fn gradle_test_with_coverage_fills_the_window_and_the_gutter(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[
        ("settings.gradle.kts", b"rootProject.name = \"shop\"\n"),
        ("build.gradle.kts", BUILD),
        ("src/main/java/shop/Prices.java", PRICES.as_bytes()),
        ("src/test/java/shop/PricesTest.java", TEST),
    ];
    let mut rig = rig_with(cx, files);
    rig.trust();
    let root = rig.project().canonicalize().unwrap();

    // The source file is open before the run: its stripes come when the suite does.
    let file = root.join("src/main/java/shop/Prices.java");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    let f = file.clone();
    wait_for(&mut rig, "the editor", Duration::from_secs(30), |r| {
        ws.read_with(&r.cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == f))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();

    let config = ide_run::RunConfig {
        id: "gradle:test".into(),
        name: "shop [test]".into(),
        kind: "gradle".into(),
        command: "gradle".into(),
        args: vec!["test".into()],
        cwd: Some(root.clone().into()),
        env: Default::default(),
        detected: true,
        is_test: true,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    assert!(ide_gpui::exec::coverage::supports(&config));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| ide_gpui::exec::coverage::run(w, config, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.coverage());
    let p = panel.clone();
    wait_for(&mut rig, "the coverage suite", Duration::from_secs(400), |r| {
        p.read_with(&r.cx, |p, _| p.active().is_some())
    });
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    let output = run.read_with(&rig.cx, |r, cx| r.view(0).map(|v| v.read(cx).text()).unwrap_or_default());
    let tail: Vec<&str> = output.lines().filter(|l| !l.trim().is_empty()).collect();
    println!("run output:\n{}", tail[tail.len().saturating_sub(15)..].join("\n"));
    assert_eq!(run.read_with(&rig.cx, |r, _| r.exit_code(0)), Some(Some(0)));
    assert!(output.contains("openidea-jacoco.init.gradle") || output.contains("jacoco"), "the run used JaCoCo");

    assert_eq!(rig.ws.read_with(&rig.cx, |w, _| w.open_right()), Some(ToolId::Coverage));
    let (name, runner) = panel.read_with(&rig.cx, |p, _| {
        let s = p.active().unwrap();
        (s.name.clone(), s.data.runner.clone())
    });
    assert_eq!((name.as_str(), runner.as_str()), ("shop [test]", "JaCoCo"));
    let rows = panel.read_with(&rig.cx, |p, _| p.visible_rows());
    let shown: Vec<_> = rows
        .iter()
        .map(|r| (r.name.clone(), format_percent(r.lines.0, r.lines.1), format_percent(r.branches.0, r.branches.1)))
        .collect();
    println!("rows: {shown:?}");
    let prices = shown.iter().find(|r| r.0 == "Prices.java").expect("Prices.java in the window");
    assert_eq!((prices.1.as_str(), prices.2.as_str()), ("66% (2/3)", "50% (1/2)"));
    assert!(!shown.iter().any(|r| r.0 == "PricesTest.java"), "JaCoCo reports the main classes only");

    let v = view.clone();
    wait_for(&mut rig, "the stripes", Duration::from_secs(10), |r| !stripes(r, &v).is_empty());
    assert_eq!(stripes(&rig, &view), [(2, LineState::Covered), (4, LineState::Partial), (5, LineState::Uncovered)]);
}
