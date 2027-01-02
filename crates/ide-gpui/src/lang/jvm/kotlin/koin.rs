//! Koin: Navigate › Related Symbol goes from a place that asks for a dependency to its definitions, and from a
//! definition to the places that ask for it. The gutter icons (`decor.rs`) lead there too. Where there is nothing of
//! Koin, the settings of a Ktor plugin and the providers of `authenticate` are looked for.

use crate::edit::editor::DocView;
use crate::lang::jvm::line_item;
use crate::ui::prompt::Level;
use gpui_kit::*;
use ide_host::ops::koin::{KoinPlace, koin_related};
use ide_host::ops::ktor::ktor_related;

/// Navigate › Related Symbol in a Kotlin file where the caret is on no jOOQ name (`jooq.rs`).
pub fn related(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    let (path, text) = (view.path.clone(), view.state.read(cx).text().to_string());
    view.ask(
        move |host, w, _, _, pos| async move {
            let found = koin_related(&host, &w, path.clone().into(), text.clone(), pos).await?;
            if !found.is_empty() {
                return Ok(found);
            }
            ktor_related(&host, &w, path.into(), text, pos).await
        },
        |view, found: Vec<KoinPlace>, _, cx| go(view, &found, cx),
        window,
        cx,
    );
}

/// Opens the one place, or asks which.
pub fn go(view: &mut DocView, places: &[KoinPlace], cx: &mut Context<DocView>) {
    match places {
        [] => view.say(Level::Info, "No related symbols found".into(), cx),
        [one] => view.intel.update(cx, |i, cx| i.open(one.path.to_path_buf(), Some(one.pos), cx)),
        _ => {
            let items = places.iter().map(|p| line_item(&p.path, &p.text, p.pos)).collect();
            view.intel.update(cx, |i, cx| i.pick_items("Related Symbol", items, cx));
        }
    }
}

/// As [`go`], for places without the text of their lines.
pub fn go_to(view: &mut DocView, places: Vec<(std::path::PathBuf, ide_core::Pos)>, cx: &mut Context<DocView>) {
    match places.as_slice() {
        [(path, at)] => view.intel.update(cx, |i, cx| i.open(path.clone(), Some(*at), cx)),
        _ => {
            let named = |(path, at): (std::path::PathBuf, ide_core::Pos)| {
                (format!("{}:{}", path.display(), at.line + 1), path, at)
            };
            let items = places.into_iter().map(named).collect();
            view.intel.update(cx, |i, cx| i.pick("Related Symbol", items, cx));
        }
    }
}
