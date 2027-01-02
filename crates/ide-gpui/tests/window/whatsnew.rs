//! The What's New page in the window of a project.

use crate::common;

use gpui_kit::TestAppContext;

#[gpui_kit::test]
fn long_notes_wrap_inside_the_page(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_whats_new(window, cx)));
    for width in [1400., 800.] {
        rig.cx.simulate_resize(gpui_kit::size(gpui_kit::px(width), gpui_kit::px(900.)));
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        let page = rig.cx.debug_bounds("whats-new").expect("the page");
        let bullets: Vec<_> = (0..40)
            .filter_map(|i| rig.cx.debug_bounds(Box::leak(format!("whats-new-bullet-{i}").into_boxed_str())))
            .collect();
        assert!(!bullets.is_empty(), "the notes of this version have a list");
        for bullet in bullets {
            assert!(bullet.right() <= page.right(), "{bullet:?} leaves {page:?} at {width}");
        }
    }
}
