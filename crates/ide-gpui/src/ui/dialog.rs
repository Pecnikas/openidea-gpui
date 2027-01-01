//! The frame of a modal dialog with content of its own (Trusted Locations, Data Source, Connect over SSH):
//! the scrim, the card, the title and the button row, drawn the way the questions of [`crate::ui::prompt`] are.

use crate::ui::theme::{self, metrics};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Makes `scrim` a barrier for the keyboard: under the key context `Modal` the shortcuts of the workspace
/// beneath are off, Close Tab calls `close`, and Shift or Ctrl twice open nothing.
pub fn shield<E: InteractiveElement>(scrim: E, close: impl Fn(&mut Window, &mut App) + 'static) -> E {
    shield_in("Modal", scrim, close)
}

/// [`shield`] for a dialog with shortcuts of its own; `context` names `Modal` too.
pub fn shield_in<E: InteractiveElement>(
    context: &'static str,
    scrim: E,
    close: impl Fn(&mut Window, &mut App) + 'static,
) -> E {
    scrim
        .key_context(context)
        .on_action(move |_: &crate::shell::workspace::CloseTab, window, cx| close(window, cx))
        .on_modifiers_changed(|_, _, cx| cx.stop_propagation())
}

/// Lays `body` and `buttons` out as a dialog of `width` on a scrim. Escape and Close Tab call `close`.
#[allow(clippy::too_many_arguments)]
pub fn modal(
    id: &'static str,
    title: impl Into<SharedString>,
    width: Pixels,
    focus: &FocusHandle,
    body: impl IntoElement,
    buttons: Vec<AnyElement>,
    close: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    let p = *theme::palette(cx);
    scrim(id, close, cx).track_focus(focus).child(
        card(SharedString::from(format!("{id}-card")), width, cx)
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg_strong)
                    .child(crate::app::locale::text(&title.into())),
            )
            .child(div().flex_1().min_h_0().flex().flex_col().child(body))
            .when(!buttons.is_empty(), |d| d.child(div().flex().flex_row().justify_end().gap_2().children(buttons))),
    )
}

/// The layer of a modal dialog over the whole window, with its card in the middle. Escape and Close Tab call `close`.
pub fn scrim(id: &'static str, close: impl Fn(&mut Window, &mut App) + 'static, cx: &App) -> Stateful<Div> {
    let close = std::rc::Rc::new(close);
    let on_key = close.clone();
    shield(div().id(id), move |window, cx| close(window, cx))
        .debug_selector(move || id.to_string())
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme::palette(cx).scrim)
        .occlude()
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                on_key(window, cx);
            }
        })
}

/// The card of a dialog, which grows with its content up to most of the window.
pub fn card(id: impl Into<SharedString>, width: Pixels, cx: &App) -> Stateful<Div> {
    let p = *theme::palette(cx);
    let id = id.into();
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .w(width)
        .max_w(relative(0.9))
        .max_h(relative(0.9))
        .p_4()
        .gap_3()
        .flex()
        .flex_col()
        .rounded(metrics::DIALOG_RADIUS)
        .border_1()
        .border_color(p.border_popup)
        .bg(p.dialog)
        .text_color(p.fg)
        .shadow_lg()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// A row of a list inside a dialog: the text, shortened in the middle when long, and its buttons at the right.
pub fn list_row(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    end: Vec<AnyElement>,
    cx: &App,
) -> Stateful<Div> {
    let p = *theme::palette(cx);
    div()
        .id(id)
        .min_h(px(28.))
        .px_2()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .rounded(metrics::control_radius())
        .hover(|d| d.bg(p.hover))
        .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(text.into()))
        .children(end)
}

/// A muted line of text under a heading of a dialog.
pub fn hint(text: impl Into<SharedString>, cx: &App) -> Div {
    let p = *theme::palette(cx);
    div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(crate::app::locale::text(&text.into()))
}

pub fn heading(text: impl Into<SharedString>, cx: &App) -> Div {
    let p = *theme::palette(cx);
    div().pt_2().font_weight(FontWeight::MEDIUM).text_color(p.fg_strong).child(crate::app::locale::text(&text.into()))
}
