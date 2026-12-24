//! Go to Declaration without a language server: addresses and paths written in the text.

mod common;

use common::{Rig, rig_with};
use gpui_kit::TestAppContext;
use ide_gpui::editor::DocView;

const NOTES: &str = "\
See [setup](docs/guide.md#build_flags), [same](#план), [top](docs/guide.md),
[page](site/index.html#main) or [line](docs/guide.md#L3).
Also https://example.com/Foo_(bar) and docs in [docs](docs/api/).

[old](docs/missing.md)

## План
";
const GUIDE: &str = "# Guide\n\n## Build flags\n\ntext\n\n## build_flags\n";
const PAGE: &str = "<meta name=\"main\">\n<body>\n<div id=\"main\"></div>\n</body>\n";

fn open_at(rig: &mut Rig, name: &str, before: &str) {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let view = arrived(rig, name, None);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = view.read_with(&rig.cx, |v, cx| v.text(cx)).find(before).unwrap() + before.len();
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_selected_range(at..at, cx)
    });
}

/// The editor of `name` once it is in front, with the caret in `line`.
fn arrived(rig: &mut Rig, name: &str, line: Option<u32>) -> gpui_kit::Entity<DocView> {
    let (file, ws) = (rig.project().join(name), rig.ws.clone());
    rig.until_clocked(&format!("{name} at {line:?}"), |cx| {
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| {
                let v = v.read(cx);
                v.path == file && line.is_none_or(|l| v.state.read(cx).cursor_position().line == l)
            })
        })
    });
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

#[gpui_kit::test]
fn a_link_opens_at_the_place_its_fragment_names(cx: &mut TestAppContext) {
    let files: [(&str, &[u8]); 4] = [
        ("notes.md", NOTES.as_bytes()),
        ("docs/guide.md", GUIDE.as_bytes()),
        ("docs/api/a.md", b"a\n"),
        ("site/index.html", PAGE.as_bytes()),
    ];
    let mut rig = rig_with(cx, &files);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open_at(&mut rig, "notes.md", "https://exa");
    rig.cx.simulate_keystrokes("cmd-b");
    rig.until_clocked("the browser", |cx| cx.opened_url().is_some());
    assert_eq!(rig.cx.opened_url().as_deref(), Some("https://example.com/Foo_(bar)"));
    for (before, name, line) in [
        ("[setup](docs/gui", "docs/guide.md", 6),
        ("[line](docs/gui", "docs/guide.md", 2),
        // Without a fragment the caret of the open editor stays.
        ("[top](docs/gui", "docs/guide.md", 2),
        ("[page](site/ind", "site/index.html", 2),
        ("[same](#пл", "notes.md", 6),
    ] {
        open_at(&mut rig, "notes.md", before);
        rig.cx.simulate_keystrokes("cmd-b");
        arrived(&mut rig, name, Some(line));
    }
}
