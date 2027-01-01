//! Newer versions of installed plugins (Settings › Updates › Plugins): announced when the marketplace offers them, or
//! downloaded first and installed at the next start. The marketplace is read once a day either way.

use crate::app::locale::{message, text};
use crate::shell::workspace::Workspace;
use crate::ui::prompt::{Level, NoticeAction};
use gpui_kit::*;
use ide_core::IdeResult;
use ide_host::plugins::{DownloadedPluginUpdate, InstallPreview, PluginHost, PluginUpdate};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// What was offered last, so that one window of several says it.
#[derive(Default)]
struct Announced(Vec<PluginUpdate>);

impl Global for Announced {}

fn described<'a>(updates: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    updates.map(|(name, version)| format!("{name} {version}")).collect::<Vec<_>>().join(", ")
}

/// Whether installing this package would ask the user something new.
fn asks(preview: &InstallPreview) -> bool {
    preview.needs_consent || preview.signer_changed || !preview.gained.is_empty()
}

/// Installs the updates downloaded before this start. An update that would ask something waits: installed, waiting.
fn install_downloaded(plugins: &PluginHost) -> (Vec<DownloadedPluginUpdate>, Vec<DownloadedPluginUpdate>) {
    let (mut installed, mut waiting) = (Vec::new(), Vec::new());
    for update in plugins.downloaded_plugin_updates() {
        let done = || -> IdeResult<bool> {
            let preview = plugins.preview_install(&update.dir)?;
            if asks(&preview) {
                return Ok(false);
            }
            plugins.install_from_dir(&update.dir, &crate::plugins::consent_for(&preview)).map(|_| true)
        };
        match done() {
            Ok(true) => installed.push(update),
            Ok(false) => waiting.push(update),
            Err(e) => tracing::warn!("plugin update {} {}: {}", update.id, update.version, e.message),
        }
    }
    (installed, waiting)
}

impl Workspace {
    fn plugin_update_settings(&self) -> (bool, bool) {
        let general = self.backend.host.global_settings.effective().general;
        (general.auto_check_plugin_updates, general.auto_download_plugin_updates)
    }

    /// The marketplace offers newer versions.
    pub(in crate::plugins) fn plugin_updates_offered(&mut self, updates: &[PluginUpdate], cx: &mut Context<Self>) {
        let (check, download) = self.plugin_update_settings();
        if !check || cx.default_global::<Announced>().0 == updates {
            return;
        }
        cx.global_mut::<Announced>().0 = updates.to_vec();
        if !download {
            return self.announce_plugin_updates(updates, cx);
        }
        let Some(plugins) = self.backend.plugins() else { return };
        let wanted = updates.to_vec();
        let task = cx.background_spawn(async move {
            let (mut here, mut missing) = (Vec::new(), Vec::new());
            for update in wanted {
                match plugins.download_plugin_update(&update.id) {
                    Ok(Some(downloaded)) => here.push(downloaded),
                    Ok(None) => {}
                    Err(e) => {
                        tracing::info!("plugin update {}: {}", update.id, e.message);
                        missing.push(update);
                    }
                }
            }
            (here, missing)
        });
        cx.spawn(async move |this, cx| {
            let (here, missing) = task.await;
            this.update(cx, |this, cx| {
                if !missing.is_empty() {
                    this.announce_plugin_updates(&missing, cx);
                }
                if !here.is_empty() {
                    let line = "Plugin updates are ready: {list}. They are installed the next time OpenIDEA starts.";
                    this.offer_downloaded(line, "Install All", here, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn announce_plugin_updates(&self, updates: &[PluginUpdate], cx: &mut Context<Self>) {
        let list = described(updates.iter().map(|u| (u.name.as_str(), u.version.as_str())));
        let me = cx.weak_entity();
        let show = move |window: &mut Window, cx: &mut App| {
            me.update(cx, |this, cx| {
                let page = this.open_plugins(window, cx);
                page.update(cx, |p, cx| p.show(crate::plugins::PageTab::Marketplace, cx));
            })
            .ok();
        };
        let buttons = vec![("Show Plugins", Rc::new(show) as NoticeAction)];
        let line = message("Plugin updates are available: {list}", "list", &list);
        self.overlay().clone().update(cx, |o, cx| o.notify_with(Level::Info, line, buttons, cx));
    }

    /// A notice about downloaded updates whose button installs them, each with its own question.
    fn offer_downloaded(
        &self,
        line: &'static str,
        button: &'static str,
        updates: Vec<DownloadedPluginUpdate>,
        cx: &mut Context<Self>,
    ) {
        let list = described(updates.iter().map(|u| (u.name.as_str(), u.version.as_str())));
        let me = cx.weak_entity();
        let install = move |window: &mut Window, cx: &mut App| {
            me.update(cx, |this, cx| this.review_downloaded(updates.clone(), window, cx)).ok();
        };
        let buttons = vec![(button, Rc::new(install) as NoticeAction)];
        let line = message(line, "list", &list);
        self.overlay().clone().update(cx, |o, cx| o.notify_with(Level::Info, line, buttons, cx));
    }

    fn review_downloaded(&mut self, updates: Vec<DownloadedPluginUpdate>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(plugins) = self.backend.plugins() else { return };
        let read = move |plugins: &Arc<PluginHost>| {
            let preview = |u: DownloadedPluginUpdate| plugins.preview_install(&u.dir).map(|p| (u.dir, p));
            updates.into_iter().map(preview).collect::<Vec<_>>()
        };
        let task = cx.background_spawn(async move { read(&plugins) });
        cx.spawn_in(window, async move |this, cx| {
            let previews = task.await;
            this.update_in(cx, |this, window, cx| {
                for preview in previews {
                    match preview {
                        Ok((dir, preview)) => this.ask_install(dir, preview, window, cx),
                        Err(e) => this.notify(Level::Error, e.message, cx),
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Installs what was downloaded before this start: the first window of the app does, once.
    pub(crate) fn install_downloaded_updates(&mut self, cx: &mut Context<Self>) {
        static TAKEN: AtomicBool = AtomicBool::new(false);
        // Switched off since the download: nothing is installed without asking any more.
        if TAKEN.swap(true, Ordering::SeqCst) || !self.plugin_update_settings().1 {
            return;
        }
        self.install_downloaded_now(cx);
    }

    fn install_downloaded_now(&mut self, cx: &mut Context<Self>) {
        let Some(plugins) = self.backend.plugins() else { return };
        let task = cx.background_spawn(async move { install_downloaded(&plugins) });
        cx.spawn(async move |this, cx| {
            let (installed, waiting) = task.await;
            this.update(cx, |this, cx| {
                if !installed.is_empty() {
                    let list = described(installed.iter().map(|u| (u.name.as_str(), u.version.as_str())));
                    this.notify(Level::Info, format!("{} {list}", text("Plugins updated:")), cx);
                    this.refresh_plugins(cx);
                }
                if !waiting.is_empty() {
                    let line = "Plugin updates need your confirmation: {list}";
                    this.offer_downloaded(line, "Review", waiting, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// [`Self::install_downloaded_updates`] as another start does it.
    #[cfg(feature = "test-support")]
    pub fn restart_plugin_updates(&mut self, cx: &mut Context<Self>) {
        if self.plugin_update_settings().1 {
            self.install_downloaded_now(cx);
        }
    }
}
