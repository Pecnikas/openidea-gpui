//! Errors of what a person started and did not wait for: shown as a notice of their window.

use super::*;
use ide_core::IdeResult;
use ide_core::user_file::{self, Kept};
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

/// Damaged files that moved aside and no window has told of.
#[derive(Default)]
struct KeptFiles(Vec<Kept>);

impl Global for KeptFiles {}

/// From now on a window says which damaged file moved where; for those of before, the first one that opens.
pub fn watch_kept_files(cx: &mut App) {
    let (tx, mut rx) = futures::channel::mpsc::unbounded();
    user_file::on_kept(move |kept| drop(tx.unbounded_send(kept)));
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Some(kept) = futures::StreamExt::next(&mut rx).await {
            cx.update(|cx| {
                cx.default_global::<KeptFiles>().0.push(kept);
                show_kept_files(cx);
            });
        }
    })
    .detach();
}

pub(super) fn show_kept_files(cx: &mut App) {
    let active = cx.active_window();
    let windows = Workspace::live(cx);
    let front = windows.iter().find(|(handle, _)| Some(*handle) == active).or(windows.first());
    let Some(ws) = front.and_then(|(_, ws)| ws.upgrade()) else { return };
    for kept in std::mem::take(&mut cx.default_global::<KeptFiles>().0) {
        let (file, aside) = (kept.file.display().to_string(), kept.aside.display().to_string());
        let text = crate::app::locale::messages(FILE_KEPT, &[("file", &file), ("kept", &aside)]);
        ws.update(cx, |w, cx| w.notify(Level::Warning, text, cx));
    }
}

const FILE_KEPT: &str = "{file} is damaged and could not be loaded. It is kept as {kept}.";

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
