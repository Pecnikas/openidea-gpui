//! Navigate › Test (⇧⌘T) and Create Test: Kotlin class to its test and back, Go Create Test, the Rust test module, and
//! Reopen Closed Tab on its new key.

mod common;

use common::{Rig, rig_with};
use gpui_kit::TestAppContext;
use std::path::PathBuf;

fn active(rig: &Rig) -> Option<PathBuf> {
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).map(|v| v.read(cx).path.clone()))
}

fn open(rig: &mut Rig, name: &str) {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == file)));
    rig.cx.run_until_parked();
}

fn wait_active(rig: &mut Rig, file: &PathBuf) {
    let ws = rig.ws.clone();
    let what = format!("{} in front", file.display());
    rig.until(&what, |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == *file)));
}

fn quick_items(rig: &Rig) -> Vec<String> {
    rig.ws.read_with(&rig.cx, |w, cx| w.quick().read(cx).items().iter().map(|i| i.label.clone()).collect())
}

const SERVICE: &[u8] = b"package shop.orders\n\nclass OrderService {\n    fun total() = 1\n}\n";
const SERVICE_TEST: &[u8] = b"package shop.orders\n\nclass OrderServiceTest\n";

#[gpui_kit::test]
fn cmd_shift_t_goes_from_a_kotlin_class_to_its_test_and_back(cx: &mut TestAppContext) {
    let mut rig = rig_with(
        cx,
        &[
            ("settings.gradle.kts", b"rootProject.name = \"shop\"\n"),
            ("src/main/kotlin/shop/orders/OrderService.kt", SERVICE),
            ("src/test/kotlin/shop/orders/OrderServiceTest.kt", SERVICE_TEST),
        ],
    );
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "src/main/kotlin/shop/orders/OrderService.kt");

    rig.cx.simulate_keystrokes("cmd-shift-t");
    let test = rig.project().join("src/test/kotlin/shop/orders/OrderServiceTest.kt");
    wait_active(&mut rig, &test);

    rig.cx.simulate_keystrokes("cmd-shift-t");
    let subject = rig.project().join("src/main/kotlin/shop/orders/OrderService.kt");
    wait_active(&mut rig, &subject);
}

#[gpui_kit::test]
fn create_test_in_a_go_file_writes_its_test_file(cx: &mut TestAppContext) {
    let mut rig = rig_with(
        cx,
        &[
            ("go.mod", b"module shop\n\ngo 1.22\n"),
            ("cart/cart.go", b"package cart\n\nfunc Total() int { return 1 }\n"),
        ],
    );
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "cart/cart.go");

    // No test yet: the chooser holds Create New Test… alone.
    rig.cx.simulate_keystrokes("cmd-shift-t");
    let ws = rig.ws.clone();
    rig.until("the chooser", |cx| ws.read_with(cx, |w, cx| w.quick().read(cx).is_open()));
    assert_eq!(quick_items(&rig), vec!["Create New Test\u{2026}".to_owned()]);
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.quick().read(cx).items().iter().all(|i| i.pinned)));
    rig.cx.update(|window, cx| rig.ws.read(cx).quick().clone().update(cx, |q, cx| q.choose(0, window, cx)));

    let made = rig.project().join("cart/cart_test.go");
    wait_active(&mut rig, &made);
    let text = std::fs::read_to_string(&made).unwrap();
    assert!(text.starts_with("package cart\n"), "{text}");
    assert!(text.contains("func Test"), "a test function: {text}");
    assert!(text.contains("\"testing\""), "{text}");

    // With the test there, the key jumps straight to it from the subject.
    open(&mut rig, "cart/cart.go");
    rig.cx.simulate_keystrokes("cmd-shift-t");
    wait_active(&mut rig, &made);
}

#[gpui_kit::test]
fn in_rust_the_key_reaches_the_tests_module_and_the_tests_folder(cx: &mut TestAppContext) {
    let lib = "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n}\n";
    let mut rig = rig_with(
        cx,
        &[
            ("Cargo.toml", b"[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
            ("src/lib.rs", lib.as_bytes()),
            ("src/parse.rs", b"pub fn parse() {}\n"),
            ("tests/parse.rs", b"#[test]\nfn parses() {}\n"),
        ],
    );
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));

    // The file's own module: the caret lands on `#[cfg(test)]`.
    open(&mut rig, "src/lib.rs");
    rig.cx.simulate_keystrokes("cmd-shift-t");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.until("the module line", |cx| state.read_with(cx, |s, _| s.cursor_position().line == 4));

    // An integration test in `tests/` named after the file: the only test, so it opens without a chooser.
    open(&mut rig, "src/parse.rs");
    rig.cx.simulate_keystrokes("cmd-shift-t");
    let test = rig.project().join("tests/parse.rs");
    wait_active(&mut rig, &test);

    // Create New Test… on a file without a module appends one to the buffer.
    open(&mut rig, "src/parse.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| ide_gpui::gototest::run(w, true, window, cx)));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.until("the module", |cx| view.read_with(cx, |v, cx| v.text(cx).contains("#[cfg(test)]\nmod tests {")));
    let text = view.read_with(&rig.cx, |v, cx| v.text(cx));
    assert!(text.starts_with("pub fn parse() {}\n\n#[cfg(test)]"), "{text}");
}

#[gpui_kit::test]
fn reopen_closed_tab_moves_to_its_own_key(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"a\n"), ("b.txt", b"b\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "a.txt");
    open(&mut rig, "b.txt");
    rig.cx.simulate_keystrokes("cmd-w");
    let a = rig.project().join("a.txt");
    wait_active(&mut rig, &a);
    rig.cx.simulate_keystrokes("cmd-alt-shift-t");
    let b = rig.project().join("b.txt");
    wait_active(&mut rig, &b);
    assert_eq!(active(&rig), Some(b));
}

#[gpui_kit::test]
fn create_test_writes_nothing_through_a_test_root_that_leads_out_of_the_project(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("src/main/kotlin/shop/Foo.kt", b"package shop\n\nclass Foo\n")]);
    let outside = rig.dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(rig.project().join("src/test")).unwrap();
    std::os::unix::fs::symlink(&outside, rig.project().join("src/test/kotlin")).unwrap();
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    open(&mut rig, "src/main/kotlin/shop/Foo.kt");

    let before = overlay.read_with(&rig.cx, |o, _| o.log().len());
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| ide_gpui::gototest::run(w, true, window, cx)));
    rig.until("the refusal", |cx| overlay.read_with(cx, |o, _| o.log().len() > before));
    let text = overlay.read_with(&rig.cx, |o, _| o.log().last().unwrap().text.clone());
    assert!(text.starts_with("Cannot create the test"), "{text}");
    assert!(!outside.join("shop").exists(), "nothing is written outside the project");
}
