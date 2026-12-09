//! Change Signature, Extract Interface and Kotlin Introduce cards: real clicks edit them and the checks and the host
//! answer in the card
//! (the real jdtls run of the edit itself is `mixed_usages_e2e pull_up_moves_a_method_to_the_superclass` for the shared path).

mod common;

use common::{Rig, rig_fake};
use gpui_kit::{Entity, Modifiers, TestAppContext};
use ide_gpui::editor::DocView;
use ide_gpui::javadlg::{InterfaceCard, IntroduceCard, SignatureCard};
use ide_lsp::types::{ExtractInterfaceInfo, InterfaceMember, KotlinIntroduceInfo, MethodSignature, SignatureParameter};

fn view(cx: &mut TestAppContext) -> (Rig, Entity<DocView>) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    (rig, view)
}

fn click(rig: &mut Rig, name: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(name).unwrap_or_else(|| panic!("{name} is drawn"));
    rig.cx.simulate_click(at.center(), Modifiers::none());
    rig.cx.run_until_parked();
}

fn error(rig: &mut Rig, view: &Entity<DocView>, of: fn(&DocView) -> Option<String>) -> Option<String> {
    let mut found = None;
    for _ in 0..200 {
        rig.cx.executor().advance_clock(std::time::Duration::from_millis(50));
        std::thread::sleep(std::time::Duration::from_millis(5));
        rig.cx.run_until_parked();
        found = view.read_with(&rig.cx, |v, _| of(v));
        if found.is_some() {
            break;
        }
    }
    found
}

#[gpui_kit::test]
fn the_signature_card_removes_and_adds_parameters_and_checks_them(cx: &mut TestAppContext) {
    let (mut rig, view) = view(cx);
    let param = |name: &str, index| SignatureParameter {
        type_name: "int".into(),
        name: name.into(),
        default_value: String::new(),
        original_index: index,
    };
    let info = MethodSignature {
        method_identifier: "m".into(),
        modifier: "public".into(),
        return_type: "void".into(),
        method_name: "run".into(),
        parameters: vec![param("a", 0), param("b", 1)],
        exceptions: Vec::new(),
    };
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.sig = Some(SignatureCard::new(info, 0, window, cx));
            cx.notify();
        })
    });
    click(&mut rig, "sig-remove-0");
    assert_eq!(view.read_with(&rig.cx, |v, _| v.sig.as_ref().unwrap().params.len()), 1);
    click(&mut rig, "sig-add");
    assert_eq!(view.read_with(&rig.cx, |v, _| v.sig.as_ref().unwrap().params.len()), 2);
    click(&mut rig, "sig-ok");
    let e = error(&mut rig, &view, |v| v.sig.as_ref().and_then(|c| c.error.clone()));
    assert_eq!(e.as_deref(), Some("Parameter type is not specified"), "the new row is empty");
    click(&mut rig, "sig-cancel");
    assert!(view.read_with(&rig.cx, |v, _| v.sig.is_none()));
}

#[gpui_kit::test]
fn the_interface_card_needs_members_and_sends_them_to_the_host(cx: &mut TestAppContext) {
    let (mut rig, view) = view(cx);
    let info = ExtractInterfaceInfo {
        class_name: "Shop".into(),
        members: vec![InterfaceMember {
            name: "open".into(),
            type_name: "void".into(),
            parameters: Some(Vec::new()),
            handle_identifier: "h1".into(),
        }],
        packages: vec!["{\"name\":\"shop\"}".into()],
    };
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.iface = Some(InterfaceCard::new(info, 0, window, cx));
            cx.notify();
        })
    });
    click(&mut rig, "iface-member-0");
    assert_eq!(view.read_with(&rig.cx, |v, _| v.iface.as_ref().unwrap().checked.clone()), [true]);
    click(&mut rig, "iface-ok");
    let e = error(&mut rig, &view, |v| v.iface.as_ref().and_then(|c| c.error.clone()));
    assert!(e.is_some(), "the host was asked and has no Java server here");
}

#[gpui_kit::test]
fn an_edit_of_the_document_closes_the_cards_asked_before_it(cx: &mut TestAppContext) {
    let (mut rig, view) = view(cx);
    let info = ExtractInterfaceInfo { class_name: "Shop".into(), members: Vec::new(), packages: Vec::new() };
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.iface = Some(InterfaceCard::new(info, 0, window, cx));
            cx.notify();
        })
    });
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("x".to_owned(), window, cx)));
    rig.cx.run_until_parked();
    assert!(view.read_with(&rig.cx, |v, _| v.iface.is_none()));
}

#[gpui_kit::test]
fn the_kotlin_signature_card_reorders_parameters_and_shows_the_declaration(cx: &mut TestAppContext) {
    let (mut rig, view) = view(cx);
    let param = |name: &str, default: &str, index| SignatureParameter {
        type_name: "Int".into(),
        name: name.into(),
        default_value: default.into(),
        original_index: index,
    };
    let info = MethodSignature {
        method_identifier: "kotlin".into(),
        modifier: String::new(),
        return_type: "Int".into(),
        method_name: "total".into(),
        parameters: vec![param("price", "", 0), param("qty", "1", 1)],
        exceptions: Vec::new(),
    };
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.sig = Some(SignatureCard::new(info, 0, window, cx));
            cx.notify();
        })
    });
    let preview = |rig: &mut Rig| view.read_with(&rig.cx, |v, cx| v.sig.as_ref().unwrap().preview(cx));
    assert_eq!(preview(&mut rig), "fun total(price: Int, qty: Int = 1): Int");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("sig-delegate").is_none(), "Kotlin has default values, not delegates");
    click(&mut rig, "sig-up-1");
    assert_eq!(preview(&mut rig), "fun total(qty: Int = 1, price: Int): Int");
    click(&mut rig, "sig-up-0");
    assert_eq!(preview(&mut rig), "fun total(qty: Int = 1, price: Int): Int", "the first row stays first");
    click(&mut rig, "sig-down-0");
    assert_eq!(preview(&mut rig), "fun total(price: Int, qty: Int = 1): Int");
    let order = view.read_with(&rig.cx, |v, cx| v.sig.as_ref().unwrap().signature(cx).unwrap().parameters);
    assert_eq!(order.iter().map(|p| p.original_index).collect::<Vec<_>>(), [0, 1]);
}

#[gpui_kit::test]
fn the_introduce_card_says_why_an_expression_cannot_move(cx: &mut TestAppContext) {
    let (mut rig, view) = view(cx);
    let info = KotlinIntroduceInfo {
        expression: "price * qty".into(),
        type_name: Some("Int".into()),
        function_name: "total".into(),
        suggested_name: "qty".into(),
        parameter_error: None,
        property_error: Some("The expression reads `price`, which a property can't see".into()),
    };
    let range = ide_core::Range { start: ide_core::Pos::new(0, 0), end: ide_core::Pos::new(0, 3) };
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.intro = Some(IntroduceCard::new(info.clone(), true, range, window, cx));
            cx.notify();
        })
    });
    click(&mut rig, "intro-ok");
    let refused = view.read_with(&rig.cx, |v, _| v.intro.as_ref().unwrap().refused().map(str::to_owned));
    assert_eq!(refused.as_deref(), info.property_error.as_deref());
    assert!(view.read_with(&rig.cx, |v, _| !v.intro.as_ref().unwrap().busy), "a refused card is not sent");
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.intro = Some(IntroduceCard::new(info, false, range, window, cx));
            cx.notify();
        })
    });
    let name = view.read_with(&rig.cx, |v, _| v.intro.as_ref().unwrap().name.clone());
    rig.cx.update(|window, cx| name.update(cx, |s, cx| s.set_value("1x", window, cx)));
    click(&mut rig, "intro-ok");
    let e = error(&mut rig, &view, |v| v.intro.as_ref().and_then(|c| c.error.clone()));
    assert_eq!(e.as_deref(), Some("The name is not a valid identifier"));
    rig.cx.update(|window, cx| name.update(cx, |s, cx| s.set_value("amount", window, cx)));
    click(&mut rig, "intro-ok");
    let e = error(&mut rig, &view, |v| {
        v.intro.as_ref().and_then(|c| c.error.clone()).filter(|e| !e.contains("valid identifier"))
    });
    assert!(e.is_some(), "the host was asked and the open file is not Kotlin");
    click(&mut rig, "intro-cancel");
    assert!(view.read_with(&rig.cx, |v, _| v.intro.is_none()));
}
