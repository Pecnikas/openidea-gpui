//! Errors of what a person started and did not wait for: shown as a notice of their window.

use super::*;
use ide_core::IdeResult;
use ide_workspace::SettingsScope;

impl Workspace {
    /// Shows `error` in the window whose backend is labelled `window`, when it is still open.
    pub fn notify_window(window: &str, error: impl Into<String>, cx: &mut App) {
        let mut open = Workspace::open_windows(cx).into_iter().filter_map(|w| w.upgrade());
        if let Some(ws) = open.find(|w| &*w.read(cx).backend.window == window) {
            ws.update(cx, |w, cx| w.notify(Level::Error, error, cx));
        }
    }
}

impl Backend {
    /// Lets `task` run to its end and shows its error in `message`, which has an `{error}`.
    pub fn report<T: 'static>(&self, message: &'static str, task: Task<IdeResult<T>>, cx: &App) {
        let window = self.window.clone();
        cx.spawn(async move |cx| match task.await {
            Ok(_) => {}
            // The app is closing.
            Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {}
            Err(e) => {
                let text = crate::app::locale::message(message, "error", &e.message);
                cx.update(|cx| Workspace::notify_window(&window, text, cx))
            }
        })
        .detach();
    }

    /// Saves `value` (JSON) as the setting `key`, for a switch that shows its new state already.
    pub fn save_setting(&self, scope: SettingsScope, key: impl Into<String>, value: impl ToString, cx: &App) {
        let (key, value) = (key.into(), value.to_string());
        let task =
            self.call(cx, move |host, w| async move { ops::project::settings_set(&host, &w, scope, key, value) });
        self.report(SETTING_NOT_SAVED, task, cx);
    }
}

pub(crate) const SETTING_NOT_SAVED: &str = "Cannot save the setting: {error}";
