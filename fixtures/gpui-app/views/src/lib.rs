use gpui::{Context, IntoElement, MouseButton, Render, Window, div, prelude::*, px, rgb};

/// Counts clicks. With hot reload an edit of `render` shows at once and the count stays.
#[derive(Default)]
pub struct Counter {
    clicks: usize,
}

impl Render for Counter {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().flex().items_center().justify_center().bg(rgb(0xf2f3f5)).child(
            div()
                .id("count")
                .px(px(16.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(rgb(0x3574f0))
                .text_color(rgb(0xffffff))
                .child(format!("Clicked {} times", self.clicks))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.clicks += 1;
                        cx.notify();
                    }),
                ),
        )
    }
}
