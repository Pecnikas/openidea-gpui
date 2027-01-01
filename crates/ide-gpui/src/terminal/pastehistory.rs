//! Paste from History… in a terminal and in the message box of an agent: the texts the editor's own list has, picked
//! in the window's chooser.

use crate::edit::actions::{Clip, ClipHistory, clip_label};
use crate::ui::chooser::{Item, Picked};
use crate::ui::prompt::Level;
use gpui_kit::*;

/// Lists the copied texts; `paste` gets the picked one, which is then the newest and on the clipboard.
pub fn choose(paste: impl Fn(String, &mut Window, &mut App) + 'static, window: &mut Window, cx: &mut App) {
    window.defer(cx, move |window, cx| {
        let Some(ws) = crate::shell::workspace::Workspace::of_window(window, cx) else { return };
        let clips = cx.default_global::<ClipHistory>().0.clone();
        if clips.is_empty() {
            let text = crate::app::locale::text("The clipboard history is empty");
            return ws.update(cx, |ws, cx| ws.notify(Level::Info, text.to_string(), cx));
        }
        let items = clips.iter().map(|c| Item::new(clip_label(&c.text)).any_case()).collect();
        let pick = move |picked: Picked, window: &mut Window, cx: &mut App| {
            let Picked::Item(i) = picked else { return };
            let Clip { text, linewise } = clips[i].clone();
            cx.default_global::<ClipHistory>().record(text.clone(), linewise);
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            paste(text, window, cx);
        };
        let chooser = ws.read(cx).chooser().clone();
        chooser.update(cx, |c, cx| c.show("Paste from History", "Text", items, false, pick, window, cx));
    });
}
