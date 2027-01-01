//! The marketplace part of the Plugins page that takes time: a download with its progress and Cancel, and reading the
//! list again, with when it was last read.

use crate::plugins::*;
use ide_core::{CancellationToken, error::ErrorKind};
use ide_host::plugins::DownloadWatch;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

type Read = BTreeMap<String, (u64, Option<u64>)>;

/// One install from the marketplace: the packages it reads and how much of each is here.
#[derive(Clone, Default)]
pub(in crate::plugins) struct Download {
    cancel: CancellationToken,
    /// Bytes read and, once the server said so, how many there are, by plugin.
    read: Arc<Mutex<Read>>,
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / (1024. * 1024.))
}

impl Download {
    fn reads(&self) -> MutexGuard<'_, Read> {
        self.read.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads `version` of plugin `id` into a folder of its own.
    fn fetch(&self, plugins: &PluginHost, id: &str, version: &str) -> IdeResult<PathBuf> {
        self.reads().insert(id.to_owned(), (0, None));
        let progress = |read, total| {
            self.reads().insert(id.to_owned(), (read, total));
        };
        let watch = DownloadWatch { progress: &progress, cancel: &self.cancel };
        plugins.download_market_version_watched(id, Some(version), Some(watch))
    }

    /// What is here of all packages, and of how much; `None` while a server has not said so.
    fn total(&self) -> (u64, Option<u64>) {
        let read = self.reads();
        (read.values().map(|r| r.0).sum(), read.values().map(|r| r.1).sum())
    }

    /// The text beside the bar, and how far it is filled.
    fn state(&self) -> (String, f32) {
        use crate::app::locale::{messages, text};
        match self.total() {
            (0, _) => (text("Connecting\u{2026}").to_string(), 0.),
            (read, Some(total)) if read >= total => (text("Checking the package\u{2026}").to_string(), 1.),
            (read, Some(total)) => {
                let values = [("read", megabytes(read)), ("total", megabytes(total))];
                let values = values.each_ref().map(|(k, v)| (*k, v.as_str()));
                (messages("{read} of {total} MB", &values), read as f32 / total as f32)
            }
            (read, None) => (crate::app::locale::message("{read} MB", "read", &megabytes(read)), 0.),
        }
    }
}

/// Downloads `id` and what it requires, with the plugins of `optional` that it can use.
fn download_set(plugins: &PluginHost, id: &str, optional: &[String], download: &Download) -> IdeResult<PackageSet> {
    let mut set = plugins.market_install_set(id, optional)?;
    if let Some(problem) = &set.problem {
        let nothing = crate::app::locale::text("Nothing was installed.");
        return Err(IdeError::invalid(format!("{} {nothing}", problem_text(problem))));
    }
    set.optional.retain(|item| !optional.contains(&item.id));
    let packages = set.plugins.iter().map(|item| {
        let path = download.fetch(plugins, &item.id, &item.version)?;
        let preview = plugins.preview_install(&path)?;
        Ok((path, preview))
    });
    Ok(PackageSet { root: id.to_owned(), packages: packages.collect::<IdeResult<_>>()?, optional: set.optional })
}

impl PluginsPage {
    /// Downloads a marketplace plugin and the plugins it requires, then asks about installing them.
    pub fn install_market(&mut self, id: &str, cx: &mut Context<Self>) {
        self.install_market_with(id, Vec::new(), cx);
    }

    /// [`Self::install_market`] with the plugins of `optional`, which `id` can use.
    pub fn install_market_with(&mut self, id: &str, optional: Vec<String>, cx: &mut Context<Self>) {
        let Some(plugins) = self.backend.plugins() else { return };
        let download = Download::default();
        self.busy.insert(id.to_owned());
        self.downloads.insert(id.to_owned(), download.clone());
        self.error = None;
        cx.notify();
        let (id, owned) = (id.to_owned(), id.to_owned());
        // A thread of its own: a slow server holds it for minutes.
        let (done, answer) = futures::channel::oneshot::channel();
        std::thread::spawn(move || done.send(download_set(&plugins, &owned, &optional, &download)).ok());
        cx.spawn(async move |this, cx| {
            let Ok(result) = answer.await else { return };
            this.update(cx, |this, cx| {
                this.busy.remove(&id);
                this.downloads.remove(&id);
                match result {
                    Ok(mut set) if set.packages.len() == 1 && set.optional.is_empty() => {
                        cx.emit(PluginsEvent::Install(set.packages.remove(0).0))
                    }
                    Ok(set) => cx.emit(PluginsEvent::InstallSet(set)),
                    Err(e) if e.kind == ErrorKind::Cancelled => {}
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        self.watch_downloads(cx);
    }

    /// Draws the progress while something is downloaded.
    fn watch_downloads(&mut self, cx: &mut Context<Self>) {
        if self.downloads.len() > 1 {
            return; // Already watched.
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let more = this.update(cx, |this, cx| {
                    cx.notify();
                    !this.downloads.is_empty()
                });
                if !more.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    /// How much of plugin `id` is here, while it is downloaded.
    pub fn download_text(&self, id: &str) -> Option<String> {
        self.downloads.get(id).map(|d| d.state().0)
    }

    /// Stops the download of plugin `id` and what it requires; nothing of it stays.
    pub fn cancel_download(&mut self, id: &str) {
        if let Some(download) = self.downloads.get(id) {
            download.cancel.cancel();
        }
    }

    pub(in crate::plugins) fn cancel_downloads(&mut self) {
        self.downloads.values().for_each(|d| d.cancel.cancel());
    }

    /// The bar with how much of plugin `id` is here, while it is downloaded.
    pub(in crate::plugins) fn download_bar(&self, id: &str, cx: &App) -> Option<AnyElement> {
        const WIDTH: f32 = 160.;
        let p = *theme::palette(cx);
        let (text, fraction) = self.downloads.get(id)?.state();
        let selector = format!("market-progress-{id}");
        Some(
            div()
                .debug_selector(move || selector)
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .text_size(metrics::fs_small())
                .text_color(p.fg_muted)
                .child(crate::shell::statusbar::progress(fraction, px(WIDTH), &p))
                .child(text)
                .into_any_element(),
        )
    }

    /// Cancel in the place of Install, while plugin `id` is downloaded.
    pub(in crate::plugins) fn cancel_button(&self, id: &str, cx: &mut Context<Self>) -> Option<Button> {
        self.downloads.get(id)?;
        let (id, selector) = (id.to_owned(), format!("market-cancel-{id}"));
        Some(
            Button::new(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .small()
                .label(crate::app::locale::text("Cancel"))
                // The second click of a double click on Install is not meant for it.
                .on_click(cx.listener(move |this, e: &ClickEvent, _, _| {
                    if e.click_count() < 2 {
                        this.cancel_download(&id)
                    }
                })),
        )
    }

    pub(in crate::plugins) fn load_market(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let Some(plugins) = self.backend.plugins() else { return };
        let backend = self.backend.clone();
        self.reading += usize::from(refresh);
        cx.notify();
        let task = cx.background_spawn(async move {
            let list = plugins.market_listing(refresh);
            let read_at = plugins.market_read_at();
            let list = list.map(|list| {
                let suggested = suggestions(&backend, &list);
                (list, suggested)
            });
            (list, read_at)
        });
        cx.spawn(async move |this, cx| {
            let (result, read_at) = task.await;
            this.update(cx, |this, cx| {
                this.reading -= usize::from(refresh);
                if !refresh && matches!((read_at, this.read_at), (Some(at), Some(shown)) if at < shown) {
                    return; // Overtaken by a newer list.
                }
                // The list as it was read before says nothing about a later attempt to read it.
                let read = refresh || this.read_at != read_at;
                this.read_at = read_at;
                match result {
                    Ok((list, suggested)) => {
                        this.suggested = suggested;
                        this.market = Some(Ok(list));
                        if read {
                            this.market_error = None;
                        }
                    }
                    // The list that is shown stays, with why it could not be read again.
                    Err(e) => {
                        this.market_error = Some(e.message.clone());
                        if !matches!(this.market, Some(Ok(_))) {
                            this.market = Some(Err(e.message));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Rescan Plugins: reads the installed plugins and the marketplace again.
    pub fn rescan(&mut self, cx: &mut Context<Self>) {
        if self.reading == 0 {
            self.refresh(cx);
            self.load_market(true, cx);
        }
    }

    /// The button that reads the marketplace again, and when it was last read.
    pub(in crate::plugins) fn list_status(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        use crate::app::locale::{message, text};
        let p = *theme::palette(cx);
        let failed = self.market_error.clone().filter(|_| self.reading == 0);
        let shown = if self.reading > 0 {
            Some(text("Updating\u{2026}").to_string())
        } else if let Some(e) = &failed {
            Some(message("Update failed: {reason}", "reason", e))
        } else {
            let age = |at: SystemTime| SystemTime::now().duration_since(at).unwrap_or_default().as_secs();
            self.read_at.map(|at| message("Last updated: {time}", "time", &crate::navigate::nav::ago(age(at))))
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .min_w_0()
            .child(
                Button::new("plugins-rescan")
                    .debug_selector(|| "plugins-rescan".into())
                    .ghost()
                    .small()
                    .child(crate::ui::icons::IconChild("refresh".into()))
                    .tooltip(text("Rescan Plugins"))
                    .disabled(self.reading > 0)
                    .on_click(cx.listener(|this, _, _, cx| this.rescan(cx))),
            )
            .children(shown.map(|shown| {
                div()
                    .id("plugins-status")
                    .debug_selector(|| "plugins-status".into())
                    .min_w_0()
                    .max_w(px(280.))
                    .truncate()
                    .text_size(metrics::fs_small())
                    .text_color(if failed.is_some() { p.danger } else { p.fg_muted })
                    .tooltip(theme::tooltip(shown.clone()))
                    .child(shown)
            }))
    }
}
