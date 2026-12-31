//! Koin: Navigate › Related Symbol goes from a place that asks for a dependency to its definitions, and from a
//! definition to the places that ask for it.

use crate::editor::DocView;
use crate::prompt::Level;
use crate::quick::Item;
use gpui_kit::*;
use ide_host::ops::koin::{KoinPlace, koin_related};

/// Navigate › Related Symbol in a Kotlin file where the caret is on no jOOQ name (`jooq.rs`).
pub fn related(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    let (path, text) = (view.path.clone(), view.state.read(cx).text().to_string());
    view.ask(
        move |host, w, _, _, pos| async move { koin_related(&host, &w, path.into(), text, pos).await },
        |view, found: Vec<KoinPlace>, _, cx| match found.as_slice() {
            [] => view.say(Level::Info, "No related symbols found".into(), cx),
            [one] => view.intel.update(cx, |i, cx| i.open(one.path.to_path_buf(), Some(one.pos), cx)),
            _ => {
                let items = found.iter().map(item).collect();
                view.intel.update(cx, |i, cx| i.pick_items("Related Symbol", items, cx));
            }
        },
        window,
        cx,
    );
}

fn item(place: &KoinPlace) -> Item {
    let path = place.path.to_path_buf();
    Item {
        label: path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
        detail: place.text.clone(),
        path,
        pos: Some(place.pos),
        find: None,
        run: None,
        pinned: false,
    }
}
