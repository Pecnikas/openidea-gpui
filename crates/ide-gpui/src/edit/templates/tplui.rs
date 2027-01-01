//! The Surround With popup (web `editor.ts` `surroundWith`, chooser `popup/Chooser.tsx`): the rows of
//! `templates::surround_entries` at the caret, picked by the mouse or the menu's keys.

use crate::edit::editor::DocView;
use crate::edit::templates::templates::Entry;
use crate::ui::ctxpop::{self, Row};
use gpui_kit::*;
use std::ops::Range;

pub struct Surround {
    pub at: Point<Pixels>,
    pub entries: Vec<Entry>,
    pub range: Range<usize>,
    pub selection: String,
    pub indent: String,
    /// The expansions of the "Expressions" chooser, one per entry; empty for Surround With.
    pub postfix: Vec<crate::edit::templates::templates::Row>,
    /// The values or properties JSON's own surrounders wrap instead of `range`.
    pub json: Option<Range<usize>>,
    /// The document revision the entries were made for; a pick after an edit does nothing.
    pub rev: Option<u64>,
}

/// The name of the popup among the menus.
pub const MENU: &str = "surround-menu";

pub fn view(popup: &Surround, me: &Entity<DocView>, cx: &App) -> AnyElement {
    let rows: Vec<Row> = popup
        .entries
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let label = match e.mnemonic {
                Some((m, _)) => format!("{m}  {}", e.label),
                None => format!("   {}", e.label),
            };
            let row = Row::item(i, label).led();
            if e.description.is_empty() { row } else { row.hint(&crate::app::locale::text(&e.description)) }
        })
        .collect();
    let (pick, close) = (me.clone(), me.clone());
    ctxpop::menu(
        MENU,
        popup.at,
        &rows,
        move |id| {
            let view = pick.clone();
            Box::new(move |_, window, cx| {
                view.update(cx, |v, cx| v.surround_pick(id, window, cx));
            })
        },
        move |_, cx| {
            close.update(cx, |v, cx| {
                v.surround = None;
                cx.notify()
            })
        },
        cx,
    )
    .into_any_element()
}
