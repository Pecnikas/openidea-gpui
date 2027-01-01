//! View › Show Bytecode through a real Gradle (Kotlin 2.1 plugin from Maven Central) and jdtls: on a Kotlin file
//! that was never compiled the project is built first, then the tab lists both classes the file compiled to; on a
//! Java file the listing opens at the method around the caret; Decompile shows the Kotlin class as Java and Show
//! Bytecode goes back.
//!
//! `PATH=<folder with jdtls>:$PATH cargo test -p ide-gpui --test jvm bytecode_e2e:: -- --ignored --nocapture`
//! (needs `gradle`, JDK 25 for jdtls and Maven Central).

use crate::common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::lang::jvm::bytecode::{BytecodeView, Mode};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const BUILD: &[u8] = br#"plugins { kotlin("jvm") version "2.1.20" }
repositories { mavenCentral() }
"#;
const PRICES: &str = "package shop\n\nclass Prices {\n    fun total(a: Int): Int = if (a > 0) a else 0\n}\n\nfun discount(x: Int) = x / 2\n";
const REPORT: &str = "package shop;\n\npublic class Report {\n    public String title() {\n        return \"Prices\";\n    }\n\n    public int pages() {\n        return 3;\n    }\n}\n";

fn wait_for(rig: &mut Rig, what: &str, limit: Duration, done: impl Fn(&mut Rig) -> bool) {
    let end = Instant::now() + limit;
    while !done(rig) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        rig.cx.executor().advance_clock(Duration::from_millis(100));
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn open(rig: &mut Rig, file: &Path) -> Entity<ide_gpui::edit::editor::DocView> {
    let f = file.to_path_buf();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(f.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    let f = file.to_path_buf();
    wait_for(rig, "the editor", Duration::from_secs(30), |r| {
        ws.read_with(&r.cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == f))
    });
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

fn bytecode_tab(rig: &Rig, source: &Path) -> Option<Entity<BytecodeView>> {
    let key = format!("bytecode:{}", source.display());
    let tabs = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).view_tabs());
    tabs.into_iter().find(|t| t.key == key).and_then(|t| t.view.downcast::<BytecodeView>().ok())
}

fn names(classes: &[PathBuf]) -> Vec<String> {
    classes.iter().map(|c| c.file_name().unwrap().to_string_lossy().into_owned()).collect()
}

#[gpui_kit::test]
#[ignore = "runs Gradle and jdtls"]
fn show_bytecode_builds_lists_the_classes_and_decompiles(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[
        ("settings.gradle.kts", b"rootProject.name = \"shop\"\n"),
        ("build.gradle.kts", BUILD),
        ("src/main/kotlin/shop/Prices.kt", PRICES.as_bytes()),
        ("src/main/java/shop/Report.java", REPORT.as_bytes()),
    ];
    let mut rig = rig_with(cx, files);
    rig.trust();
    let root = rig.project().canonicalize().unwrap();

    // Kotlin, never compiled: the build runs, then the listing of `Prices` and the file facade `PricesKt`.
    let kotlin = root.join("src/main/kotlin/shop/Prices.kt");
    open(&mut rig, &kotlin);
    rig.cx.dispatch_action(ide_gpui::lang::jvm::bytecode::ShowBytecode);
    let k = kotlin.clone();
    wait_for(&mut rig, "the Kotlin bytecode tab", Duration::from_secs(400), |r| bytecode_tab(r, &k).is_some());
    let tab = bytecode_tab(&rig, &kotlin).unwrap();
    assert_eq!(
        names(tab.read_with(&rig.cx, |t, _| t.classes().to_vec()).as_slice()),
        ["Prices.class", "PricesKt.class"]
    );
    let listing = tab.read_with(&rig.cx, |t, cx| t.text(cx));
    assert!(listing.contains("Compiled from \"Prices.kt\""), "{listing}");
    assert!(
        listing.contains("public final int total(int);") && listing.contains("public static final int discount(int);")
    );
    assert!(listing.contains("LineNumberTable"));

    // Java, with the caret in `pages`: the listing opens there.
    let java = root.join("src/main/java/shop/Report.java");
    let view = open(&mut rig, &java);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let v = view.clone();
    wait_for(&mut rig, "the outline", Duration::from_secs(300), |r| {
        v.read_with(&r.cx, |v, _| v.decor.outline.len() >= 3)
    });
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(gpui_kit::component::input::Position::new(8, 10), window, cx)
    });
    rig.cx.dispatch_action(ide_gpui::lang::jvm::bytecode::ShowBytecode);
    let j = java.clone();
    wait_for(&mut rig, "the Java bytecode tab", Duration::from_secs(400), |r| bytecode_tab(r, &j).is_some());
    let tab_java = bytecode_tab(&rig, &java).unwrap();
    let (text, row) = tab_java.read_with(&rig.cx, |t, cx| (t.text(cx), t.state.read(cx).cursor_position().line));
    assert_eq!(text.lines().nth(row as usize).map(str::trim), Some("public int pages();"), "{text}");

    // Decompile the Kotlin classes with jdtls, then back.
    tab.update_in(&mut rig.cx, |t, window, cx| t.toggle(window, cx));
    let t = tab.clone();
    wait_for(&mut rig, "the decompiled Java", Duration::from_secs(120), |r| t.read_with(&r.cx, |t, _| !t.busy()));
    assert_eq!(tab.read_with(&rig.cx, |t, _| t.error().map(str::to_owned)), None);
    assert_eq!(tab.read_with(&rig.cx, |t, _| t.mode()), Mode::Java);
    let java_text = tab.read_with(&rig.cx, |t, cx| t.text(cx));
    println!("decompiled:\n{java_text}");
    assert!(java_text.contains("public final class Prices"), "{java_text}");
    assert!(java_text.contains("public final int total(int"), "{java_text}");
    assert!(
        java_text.contains("public final class PricesKt") || java_text.contains("public static final int discount(")
    );
    tab.update_in(&mut rig.cx, |t, window, cx| t.toggle(window, cx));
    assert_eq!(tab.read_with(&rig.cx, |t, _| t.mode()), Mode::Bytecode);
    assert_eq!(tab.read_with(&rig.cx, |t, cx| t.text(cx)), listing);
}
