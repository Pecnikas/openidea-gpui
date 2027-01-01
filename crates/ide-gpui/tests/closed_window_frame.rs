//! AppKit asks a window for a last frame after the app dropped it on its way out. One test in this file: it owns the
//! log of the process.

use gpui_kit::{AppContext as _, Context, IntoElement, Render, TestAppContext, Window, WindowOptions, div};
use std::io::Write;
use std::sync::{Arc, Mutex};

struct Empty;

impl Render for Empty {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[gpui_kit::test]
fn a_frame_asked_of_a_closed_window_logs_no_error(cx: &mut TestAppContext) {
    let log = Log::default();
    let writer = log.clone();
    tracing_subscriber::fmt().with_writer(move || writer.clone()).with_ansi(false).init();
    tracing::error!("the log is read");
    let window = cx.update(|cx| cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| Empty)).unwrap());
    cx.run_until_parked();
    cx.close_then_request_frame(window.into());
    let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(text.contains("the log is read"), "{text}");
    assert!(!text.contains("window not found"), "{text}");
}
