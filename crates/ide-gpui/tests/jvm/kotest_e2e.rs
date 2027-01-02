//! Kotest through a real Gradle (the `gradle` on `PATH`, 8.x; Kotest 5.9 from Maven Central): the play icon of a FunSpec
//! test in a context runs only that test, a DescribeSpec context runs its own tests, a JUnit configuration runs a spec
//! class, and the failed tests of a run (FunSpec, BehaviorSpec) are red and rerun alone.
//!
//! `cargo test -p ide-gpui --test jvm kotest_e2e:: -- --ignored --nocapture` (needs `gradle`, a JDK and Maven Central).

use crate::common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, Modifiers, MouseButton, TestAppContext, point, px};
use ide_gpui::edit::editor::DocView;
use ide_gpui::exec::run::Run;
use ide_gpui::testing::testtree::{Counts, TestEvt, TestPanel};

const SPECS: &str = r#"package shop

import io.kotest.core.spec.style.BehaviorSpec
import io.kotest.core.spec.style.DescribeSpec
import io.kotest.core.spec.style.FunSpec
import io.kotest.matchers.shouldBe

class CartSpec : FunSpec({
    test("adds items") { (1 + 1) shouldBe 2 }
    test("fails") { 1 shouldBe 2 }
    context("discounts") {
        test("ten percent") { 1 shouldBe 1 }
    }
})

class PriceSpec : DescribeSpec({
    describe("rounding") {
        it("rounds up") { 1 shouldBe 1 }
        it("rounds down") { 2 shouldBe 2 }
    }
    describe("tax") {
        it("adds vat") { 3 shouldBe 3 }
    }
})

class OrderSpec : BehaviorSpec({
    Given("an order") {
        When("paid") {
            Then("it ships") { 1 shouldBe 3 }
        }
        When("cancelled") {
            Then("it refunds") { 1 shouldBe 1 }
        }
    }
})
"#;

const BUILD: &[u8] = br#"plugins { kotlin("jvm") version "2.1.20" }
repositories { mavenCentral() }
dependencies { testImplementation("io.kotest:kotest-runner-junit5:5.9.1") }
tasks.test { useJUnitPlatform() }
"#;

const FILE: &str = "src/test/kotlin/shop/CartSpec.kt";

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

/// Waits for tab `tab` to finish and its test tree to take in the reports; its counts.
fn finished(rig: &mut Rig, tab: usize) -> (Option<i32>, Entity<TestPanel>, Counts) {
    let run = run(rig);
    rig.until("the run to finish", |cx| run.read_with(cx, |r, _| r.exit_code(tab).is_some()));
    let output = run.read_with(&rig.cx, |r, cx| r.view(tab).map(|v| v.read(cx).text()).unwrap_or_default());
    let tail: Vec<&str> = output.lines().filter(|l| !l.trim().is_empty()).collect();
    println!("tab {tab} output:\n{}", tail[tail.len().saturating_sub(25)..].join("\n"));
    let panel = run.read_with(&rig.cx, |r, _| r.tests(tab).cloned().expect("a test tree"));
    let p = panel.clone();
    rig.until("the reports", |cx| p.read_with(cx, |p, _| p.counts().passed + p.counts().failed > 0));
    // The reports come after the exit; give them a moment to land whole.
    let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
    rig.until("the reports to settle", |_| std::time::Instant::now() >= end);
    let code = run.read_with(&rig.cx, |r, _| r.exit_code(tab).unwrap());
    let counts = panel.read_with(&rig.cx, |p, _| p.counts());
    println!("tab {tab}: exit {code:?} {counts:?} {:?}", panel.read_with(&rig.cx, |p, _| p.failed()));
    (code, panel, counts)
}

/// Clicks the play icon of `row` and Run in its menu.
fn gutter_run(rig: &mut Rig, view: &Entity<DocView>, row: u32) {
    let v = view.clone();
    rig.until("the play icon", |cx| v.read_with(cx, |v, _| v.decor.marks.nth(row, 0).is_some()));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let (rb, ib, lh, icons) = state.read_with(&rig.cx, |s, _| {
        let (x, width) = s.gutter_column_span(gpui_kit::component::input::GutterColumn::Icons).unwrap();
        (s.row_bounds(row as usize).unwrap(), s.input_bounds(), s.line_height().unwrap(), x + width)
    });
    rig.cx.simulate_mouse_down(point(icons - px(6.), rb.center().y), MouseButton::Left, Modifiers::none());
    assert!(view.read_with(&rig.cx, |v, _| v.decor.run_menu.is_some()), "row {row} has a play icon");
    rig.cx.run_until_parked();
    rig.cx.simulate_click(point(ib.origin.x + px(40.), rb.origin.y + lh + px(16.)), Modifiers::none());
}

fn junit(rig: &mut Rig, id: &str, params: &[(&str, &str)]) {
    let ty = ide_gpui::exec::runtypes::type_for("junit").unwrap();
    let mut q = ty.new_params();
    q.insert("wrapper".into(), String::new());
    q.extend(params.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
    let base = ide_run::RunConfig {
        id: id.into(),
        name: id.into(),
        kind: "junit".into(),
        command: String::new(),
        args: Vec::new(),
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    let config = ty.apply(base, q);
    println!("junit {}: {} {:?}", id, config.command, config.args);
    let run = run(rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
}

#[gpui_kit::test]
#[ignore = "runs a real Gradle and Kotest"]
fn kotest_specs_run_from_the_gutter_a_junit_configuration_and_rerun_failed(cx: &mut TestAppContext) {
    let mut rig = rig_with(
        cx,
        &[
            ("settings.gradle.kts", b"rootProject.name = \"shop\"\n"),
            ("build.gradle.kts", BUILD),
            (FILE, SPECS.as_bytes()),
        ],
    );
    rig.trust();
    let file = rig.project().join(FILE);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let run = run(&rig);

    // The play icon of a FunSpec test in a context: only that test runs.
    gutter_run(&mut rig, &view, 11);
    rig.until("the run tab", |cx| run.read_with(cx, |r, _| r.tab_count() == 1));
    let (code, panel, counts) = finished(&mut rig, 0);
    assert_eq!(code, Some(0));
    assert_eq!((counts.passed, counts.failed), (1, 0), "only `ten percent` ran: {counts:?}");
    let passed = panel.read_with(&rig.cx, |p, _| p.state_of(&["shop.CartSpec".into(), "ten percent".into()]));
    assert_eq!(passed, Some(ide_gpui::testing::testtree::Status::Passed));

    // A nested DescribeSpec context has its own icon and runs its tests.
    gutter_run(&mut rig, &view, 16);
    rig.until("the second run tab", |cx| run.read_with(cx, |r, _| r.tab_count() == 2));
    let (code, _, counts) = finished(&mut rig, 1);
    assert_eq!(code, Some(0));
    assert_eq!((counts.passed, counts.failed), (2, 0), "the two tests of `rounding`: {counts:?}");

    // A JUnit configuration with a class runs the spec.
    junit(&mut rig, "junit:price", &[("className", "shop.PriceSpec")]);
    rig.until("the third run tab", |cx| run.read_with(cx, |r, _| r.tab_count() == 3));
    let (code, _, counts) = finished(&mut rig, 2);
    assert_eq!(code, Some(0));
    assert_eq!((counts.passed, counts.failed), (3, 0), "{counts:?}");

    // All tests: the FunSpec and BehaviorSpec failures are red, and Rerun Failed runs only them.
    junit(&mut rig, "junit:all", &[("testKind", "all")]);
    rig.until("the fourth run tab", |cx| run.read_with(cx, |r, _| r.tab_count() == 4));
    let (code, panel, counts) = finished(&mut rig, 3);
    assert_ne!(code, Some(0));
    assert_eq!((counts.passed, counts.failed), (6, 2), "{counts:?}");
    let failed = panel.read_with(&rig.cx, |p, _| p.failed());
    assert!(failed.contains(&vec!["shop.CartSpec".to_owned(), "fails".to_owned()]), "{failed:?}");
    assert!(failed.iter().any(|p| p[0] == "shop.OrderSpec" && p.last().unwrap().ends_with("it ships")), "{failed:?}");
    let kotest = panel.read_with(&rig.cx, |p, _| p.kotest());
    assert!(kotest.contains("shop.CartSpec") && kotest.contains("shop.OrderSpec"), "{kotest:?}");
    let v = view.clone();
    rig.until("the red icon", |cx| {
        cx.update(|window, _| window.refresh());
        v.read_with(cx, |v, cx| v.decor.marks.run_look(9, cx).0.ends_with("runError.svg"))
    });

    rig.cx.update(|_, cx| panel.update(cx, |_, cx| cx.emit(TestEvt::RerunFailed)));
    let r = run.clone();
    rig.until("the rerun", |cx| r.read_with(cx, |r, _| r.exit_code(3).is_none()));
    // Specs with different failed tests rerun one after the other, each in a tab of its own.
    for (tab, spec) in [(3, "shop.CartSpec"), (4, "shop.OrderSpec")] {
        let r = run.clone();
        rig.until("the rerun's tab", |cx| r.read_with(cx, |r, _| r.tab_count() > tab));
        let (code, panel, counts) = finished(&mut rig, tab);
        assert_ne!(code, Some(0));
        assert_eq!((counts.passed, counts.failed), (0, 1), "only the failed test of {spec} ran again: {counts:?}");
        assert_eq!(panel.read_with(&rig.cx, |p, _| p.failed())[0][0], spec);
    }
}
