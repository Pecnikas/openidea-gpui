//! Project trust: the question on the first open of a folder and the Trusted Locations dialog.

mod common;

use common::rig_undecided;
use gpui_kit::{Modifiers, TestAppContext};
use ide_gpui::trust::Decision;

fn click(rig: &mut common::Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    rig.cx.simulate_click(at, Modifiers::default());
    rig.cx.run_until_parked();
}

fn question_open(rig: &mut common::Rig) -> bool {
    rig.ws.read_with(&rig.cx, |w, _| w.trust_question().is_some())
}

#[gpui_kit::test]
fn the_first_open_asks_and_restricted_mode_blocks_trusted_commands(cx: &mut TestAppContext) {
    let mut rig = rig_undecided(cx, &[("a.txt", b"x\n")]);
    let ws = rig.ws.clone();
    rig.until("the trust question", |cx| ws.read_with(cx, |w, _| w.trust_question().is_some()));
    click(&mut rig, "trust-Restricted");
    assert!(!question_open(&mut rig));
    let ws = rig.ws.clone();
    rig.until("the decision", |cx| {
        ws.read_with(cx, |w, _| {
            let root = w.project().unwrap().root.clone();
            w.backend().host.trust.status(&root).is_ok_and(|s| s.decided)
        })
    });
    let (trusted, gate) = rig.ws.read_with(&rig.cx, |w, _| {
        (w.project().unwrap().trusted, w.backend().host.require_trust(&w.backend().window).is_err())
    });
    assert!(!trusted, "Open in Restricted Mode leaves the project untrusted");
    assert!(gate, "run, build and debug commands are refused while restricted");
}

#[gpui_kit::test]
fn trust_parent_folder_trusts_a_sibling_and_removing_the_location_asks_again(cx: &mut TestAppContext) {
    let mut rig = rig_undecided(cx, &[("a.txt", b"x\n")]);
    let ws = rig.ws.clone();
    rig.until("the trust question", |cx| ws.read_with(cx, |w, _| w.trust_question().is_some()));
    click(&mut rig, "trust-TrustParent");
    let ws = rig.ws.clone();
    rig.until("trusted", |cx| ws.read_with(cx, |w, _| w.project().is_some_and(|p| p.trusted)));
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());

    let sibling = rig.dir.path().join("sibling");
    std::fs::create_dir_all(&sibling).unwrap();
    let status = host.trust.status(&sibling).unwrap();
    assert!(status.trusted && status.decided, "a sibling project opens trusted without a question");

    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.manage_trusted_locations(window, cx)));
    rig.cx.run_until_parked();
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.trust_dialog().cloned()).expect("the dialog");
    let d = dialog.clone();
    rig.until("the list", |cx| d.read_with(cx, |d, _| !d.decisions().locations.is_empty()));
    click(&mut rig, "trust-location-0");
    let d = dialog.clone();
    rig.until("the removal", |cx| d.read_with(cx, |d, _| d.decisions().locations.is_empty()));
    assert!(!host.trust.status(&sibling).unwrap().decided, "the sibling asks again");
    let root = rig.ws.read_with(&rig.cx, |w, _| w.project().unwrap().root.clone());
    assert!(!host.trust.status(&root).unwrap().decided, "so does the project trusted through its folder");
    let ws = rig.ws.clone();
    rig.until("the project turns restricted", |cx| ws.read_with(cx, |w, _| w.project().is_some_and(|p| !p.trusted)));
}

#[gpui_kit::test]
fn closing_the_question_decides_nothing(cx: &mut TestAppContext) {
    let mut rig = rig_undecided(cx, &[]);
    let ws = rig.ws.clone();
    rig.until("the trust question", |cx| ws.read_with(cx, |w, _| w.trust_question().is_some()));
    rig.cx.simulate_keystrokes("escape");
    assert!(!question_open(&mut rig));
    let (root, host) = rig.ws.read_with(&rig.cx, |w, _| (w.project().unwrap().root.clone(), w.backend().host.clone()));
    assert!(!host.trust.status(&root).unwrap().decided);
    assert!(Decision::ALL.contains(&Decision::TrustProject));
}

#[gpui_kit::test]
fn enter_never_trusts_the_project(cx: &mut TestAppContext) {
    let mut rig = rig_undecided(cx, &[]);
    let ws = rig.ws.clone();
    rig.until("the trust question", |cx| ws.read_with(cx, |w, _| w.trust_question().is_some()));
    rig.cx.simulate_keystrokes("enter");
    assert!(question_open(&mut rig));
    let (root, host) = rig.ws.read_with(&rig.cx, |w, _| (w.project().unwrap().root.clone(), w.backend().host.clone()));
    assert!(!host.trust.status(&root).unwrap().decided);
}
