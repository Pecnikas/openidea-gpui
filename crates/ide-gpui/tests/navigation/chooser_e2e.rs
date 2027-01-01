//! The member chooser against jdtls on a Gradle Java module: Cmd+N lists the native Generate entries in place of
//! jdtls' generate-everything actions, equals() and hashCode() with two of three fields ticked generates code for
//! those two, Select All ticks and unticks every row, Ctrl+I implements the interface's methods and Ctrl+O lists
//! the inherited methods with their classes and overrides the chosen one.
//!
//! `PATH=<folder with jdtls>:$PATH cargo test -p ide-gpui --test navigation chooser_e2e:: -- --ignored --nocapture`
//! (jdtls needs JDK 25; Gradle 8 imports the module).

use crate::common;

use common::{Rig, rig_prepared};
use gpui_kit::component::input::Position;
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::edit::editor::DocView;
use ide_lsp::jdtls::JavaGenerate;
use std::path::Path;
use std::time::{Duration, Instant};

const POINT: &str =
    "package shop;\n\npublic class Point {\n    private int x;\n    private int y;\n    private String name;\n}\n";
const SHAPE: &str = "package shop;\n\npublic interface Shape {\n    double area();\n\n    String label();\n}\n";
const CIRCLE: &str = "package shop;\n\npublic class Circle implements Shape {\n    private double r;\n}\n";

fn wait_for(rig: &mut Rig, what: &str, limit: Duration, done: impl Fn(&mut Rig) -> bool) {
    let end = Instant::now() + limit;
    while !done(rig) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        rig.cx.executor().advance_clock(Duration::from_millis(100));
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn open(rig: &mut Rig, file: &Path, caret: (u32, u32)) -> Entity<DocView> {
    let f = file.to_path_buf();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(f.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    let f = file.to_path_buf();
    wait_for(rig, "the editor", Duration::from_secs(30), |r| {
        ws.read_with(&r.cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == f))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let s = state.clone();
    wait_for(rig, "the text", Duration::from_secs(30), |r| s.read_with(&r.cx, |s, _| s.text().len() > 0));
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(Position::new(caret.0, caret.1), window, cx);
    });
    view
}

fn open_chooser(rig: &mut Rig, view: &Entity<DocView>) -> bool {
    let v = view.clone();
    wait_for(rig, "the chooser", Duration::from_secs(60), |r| {
        v.read_with(&r.cx, |v, _| v.chooser.as_ref().is_some_and(|c| !c.busy))
    });
    true
}

fn rows(rig: &Rig, view: &Entity<DocView>) -> Vec<(String, bool)> {
    view.read_with(&rig.cx, |v, _| {
        let c = v.chooser.as_ref().unwrap();
        c.info.members.iter().zip(&c.checked).map(|(m, on)| (m.label.clone(), *on)).collect()
    })
}

fn generated(rig: &mut Rig, view: &Entity<DocView>, what: &str, contains: &str) -> String {
    let v = view.clone();
    let c = contains.to_owned();
    wait_for(rig, what, Duration::from_secs(60), |r| v.read_with(&r.cx, |v, cx| v.text(cx)).contains(&c));
    assert!(view.read_with(&rig.cx, |v, _| v.chooser.is_none()), "OK closes the chooser");
    view.read_with(&rig.cx, |v, cx| v.text(cx))
}

#[gpui_kit::test]
#[ignore = "needs jdtls and Gradle"]
fn member_chooser_generates_implements_and_overrides_with_jdtls(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[
        ("settings.gradle.kts", b"rootProject.name = \"shop\"\n"),
        ("build.gradle.kts", b"plugins { java }\n"),
        ("src/main/java/shop/Point.java", POINT.as_bytes()),
        ("src/main/java/shop/Shape.java", SHAPE.as_bytes()),
        ("src/main/java/shop/Circle.java", CIRCLE.as_bytes()),
    ];
    let mut rig = rig_prepared(cx, files, false, |_| {});
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let src = rig.project().canonicalize().unwrap().join("src/main/java/shop");

    // jdtls answers once it has imported the module: ask until the chooser opens.
    let point = open(&mut rig, &src.join("Point.java"), (5, 4));
    let end = Instant::now() + Duration::from_secs(400);
    loop {
        point.update_in(&mut rig.cx, |v, window, cx| v.start_generate(JavaGenerate::ToString, window, cx));
        let v = point.clone();
        let until = Instant::now() + Duration::from_secs(20);
        wait_for(&mut rig, "an answer", Duration::from_secs(30), |r| {
            Instant::now() > until || v.read_with(&r.cx, |v, _| v.chooser.is_some())
        });
        if point.read_with(&rig.cx, |v, _| v.chooser.is_some()) {
            break;
        }
        assert!(Instant::now() < end, "jdtls never listed the fields");
        std::thread::sleep(Duration::from_secs(3));
    }
    rig.cx.simulate_keystrokes("escape");
    assert!(point.read_with(&rig.cx, |v, _| v.chooser.is_none()), "Escape closes the chooser");

    // Cmd+N: the native entries first, jdtls' own generate-everything actions left out.
    let state = point.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.dispatch_action(ide_gpui::code::lsp::GenerateCode);
    let s = state.clone();
    wait_for(&mut rig, "the Generate list", Duration::from_secs(60), |r| {
        s.read_with(&r.cx, |s, _| s.code_action_menu_state().open)
    });
    let titles: Vec<String> = state
        .read_with(&rig.cx, |s, _| s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect());
    println!("GENERATE {titles:?}");
    let labels: Vec<&str> = JavaGenerate::ALL.iter().map(|w| w.label()).collect();
    assert_eq!(&titles[..labels.len()], labels.as_slice());
    assert!(!titles.iter().any(|t| t.starts_with("Generate hashCode") || t.starts_with("Generate toString")));

    // equals() and hashCode() is the fifth entry; tick x and name only.
    rig.cx.simulate_keystrokes("down down down down enter");
    open_chooser(&mut rig, &point);
    assert_eq!(view_what(&rig, &point), JavaGenerate::EqualsHashCode);
    assert_eq!(rows(&rig, &point), [("x".into(), true), ("y".into(), true), ("name".into(), true)]);
    // Select All unticks every row when all are ticked, and ticks them all again.
    rig.cx.simulate_keystrokes("ctrl-a");
    assert!(rows(&rig, &point).iter().all(|(_, on)| !on));
    assert!(point.read_with(&rig.cx, |v, _| !v.chooser.as_ref().unwrap().ready()), "OK needs a field");
    rig.cx.simulate_keystrokes("ctrl-a");
    assert!(rows(&rig, &point).iter().all(|(_, on)| *on));
    // Down to y and Space unticks it.
    rig.cx.simulate_keystrokes("down space");
    assert_eq!(rows(&rig, &point), [("x".into(), true), ("y".into(), false), ("name".into(), true)]);
    rig.cx.simulate_keystrokes("enter");
    let text = generated(&mut rig, &point, "equals()", "public boolean equals(");
    println!("EQUALS\n{text}");
    assert!(text.contains("public int hashCode()"));
    let equals = &text[text.find("public boolean equals(").unwrap()..];
    assert!(equals.contains("if (x != other.x)") && equals.contains("other.name"));
    assert!(!text.contains("other.y") && !text.contains("+ y"), "y was not ticked");

    // Ctrl+I on Circle: both methods of Shape, ticked; OK implements them.
    let circle = open(&mut rig, &src.join("Circle.java"), (3, 4));
    rig.cx.simulate_keystrokes("ctrl-i");
    open_chooser(&mut rig, &circle);
    assert_eq!(rows(&rig, &circle), [("area()".into(), true), ("label()".into(), true)]);
    let group = circle.read_with(&rig.cx, |v, _| v.chooser.as_ref().unwrap().info.members[0].group.clone());
    assert_eq!(group.as_deref(), Some("shop.Shape"));
    rig.cx.simulate_keystrokes("enter");
    let text = generated(&mut rig, &circle, "the implementations", "public String label()");
    assert!(text.contains("public double area()"));

    // Ctrl+O: the inherited methods with their classes, none ticked; override toString().
    circle.read_with(&rig.cx, |v, _| v.state.clone()).update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(Position::new(3, 4), window, cx);
    });
    rig.cx.simulate_keystrokes("ctrl-o");
    open_chooser(&mut rig, &circle);
    let listed = rows(&rig, &circle);
    println!("OVERRIDE {listed:?}");
    assert!(listed.iter().all(|(_, on)| !on));
    let at = listed.iter().position(|(l, _)| l == "toString()").expect("toString() is listed");
    let group = circle.read_with(&rig.cx, |v, _| v.chooser.as_ref().unwrap().info.members[at].group.clone());
    assert_eq!(group.as_deref(), Some("java.lang.Object"));
    for _ in 0..at {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("space enter");
    let text = generated(&mut rig, &circle, "the override", "public String toString()");
    assert!(text.contains("@Override\n    public String toString()"));
}

fn view_what(rig: &Rig, view: &Entity<DocView>) -> JavaGenerate {
    view.read_with(&rig.cx, |v, _| v.chooser.as_ref().unwrap().info.what)
}
