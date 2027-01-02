use counter_views::Counter;
use gpui::{App, AppContext as _, WindowOptions};

fn main() {
    gpui_platform::application().run(|cx: &mut App| {
        // The window opens in a task: dropping it would open none.
        cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| Counter::default())).detach();
        cx.activate(true);
    });
}
