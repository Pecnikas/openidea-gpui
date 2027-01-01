//! Typing latency in a big file; run with `cargo test -p ide-gpui --test editing typing:: -- --ignored --nocapture`.

use crate::common;

use common::rig_with;

#[gpui_kit::test]
#[ignore = "measurement: the time of a key in a 50,000 line file"]
fn a_key_in_a_50000_line_file_costs_what_the_kit_costs(cx: &mut gpui_kit::TestAppContext) {
    let mut src = String::new();
    for i in 0..50_000 {
        src.push_str(&format!("fn f{i}(a: i32) -> i32 {{ a + {i} }}\n"));
    }
    let mut rig = rig_with(cx, &[("big.rs", src.as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let file = rig.project().join("big.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let mid = src.len() / 2;
    let mid = src[mid..].find('\n').unwrap() + mid;
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(mid..mid, cx)));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();

    let mut typed = 0;
    let mut round = |rig: &mut common::Rig, what: &str, refresh: bool| {
        let mut times = Vec::new();
        for _ in 0..50 {
            let start = std::time::Instant::now();
            rig.cx.simulate_input("x");
            if refresh {
                rig.cx.update(|window, _| window.refresh());
            }
            rig.cx.run_until_parked();
            times.push(start.elapsed());
        }
        typed += 50;
        times.sort();
        println!("{what}: median of one key incl. draw {:?} (min {:?}, max {:?})", times[25], times[0], times[49]);
    };
    round(&mut rig, "plain", true);
    round(&mut rig, "plain, no forced refresh", false);
    rig.cx.update(|window, cx| view.update(cx, |v, cx| ide_gpui::edit::find::open(v, false, window, cx)));
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            ide_gpui::edit::find::set_search(v, "fn".into(), cx);
            v.state.update(cx, |s, cx| s.set_selected_range(mid..mid, cx));
            v.request_focus(cx);
            window.refresh();
        })
    });
    rig.cx.run_until_parked();
    round(&mut rig, "find bar open, 9999+ matches", true);
    rig.cx.update(|window, cx| view.update(cx, |v, cx| ide_gpui::edit::find::close(v, window, cx)));
    rig.cx.update(|_, cx| {
        rig.ws.update(cx, |w, cx| {
            w.toggle_tool(ide_gpui::shell::workspace::ToolId::Structure, cx);
            w.toggle_tool(ide_gpui::shell::workspace::ToolId::Git, cx);
        })
    });
    rig.cx.run_until_parked();
    round(&mut rig, "Structure and Git windows open, no forced refresh", false);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.toggle_tool(ide_gpui::shell::workspace::ToolId::Commit, cx)));
    rig.cx.run_until_parked();
    round(&mut rig, "Commit and Git windows open, no forced refresh", false);
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx).len()), src.len() + typed, "the keys reached the text");
}
