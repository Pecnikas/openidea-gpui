//! Tools › Terminal, System Settings › HTTP Proxy and Settings Sync (web: `pages/tools.tsx`,
//! `pages/proxy.tsx`, `pages/SettingsSync.tsx`). A new terminal tab starts with the terminal
//! settings; the proxy applies to the next request once written.

use crate::settings::{Draft, Opt, PageScope, PageSpec, Section, groups};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::*;
use ide_host::ops::settings_sync::{SettingsSyncMode, SettingsSyncResult};

pub(super) fn pages() -> Vec<PageSpec> {
    vec![
        PageSpec::new("tools.terminal", groups::TOOLS, "Terminal")
            .order(10)
            .keywords(&["shell", "terminal font", "start directory", "environment variables"])
            .project_scope()
            .section(Section::new(
                "Project Settings",
                vec![
                    Opt::text("terminal.startDirectory", "Start directory").hint("Empty: the project root."),
                    Opt::pairs("terminal.env", "Environment variables").hint("NAME=value; NAME2=value"),
                ],
            ))
            .section(Section::new(
                "Application Settings",
                vec![
                    Opt::text("terminal.shellPath", "Shell path").hint("Empty: the login shell. Applies to new tabs."),
                    Opt::text("terminal.tabName", "Default tab name"),
                    Opt::toggle("terminal.audibleBell", "Audible bell"),
                    Opt::toggle("terminal.closeOnExit", "Close session when it ends"),
                    Opt::toggle("terminal.mouseReporting", "Mouse reporting"),
                    Opt::toggle("terminal.copyOnSelection", "Copy to clipboard on selection"),
                    Opt::toggle("terminal.shellIntegration", "Shell integration"),
                    Opt::select(
                        "terminal.cursorShape",
                        "Cursor shape",
                        &[("block", "Block"), ("underline", "Underline"), ("bar", "Vertical")],
                    ),
                ],
            )),
        PageSpec::new("general.proxy", groups::APPEARANCE, "System Settings › HTTP Proxy")
            .order(12)
            .keywords(&["proxy", "http proxy", "socks", "no proxy"])
            .section(Section::plain(vec![
                Opt::select(
                    "proxy.mode",
                    "Proxy",
                    &[
                        ("none", "No proxy"),
                        ("auto", "Auto-detect proxy settings"),
                        ("manual", "Manual proxy configuration"),
                    ],
                ),
                Opt::select("proxy.kind", "Type", &[("http", "HTTP"), ("socks", "SOCKS")]),
                Opt::text("proxy.host", "Host name"),
                Opt::int("proxy.port", "Port number", 0, 65_535),
                Opt::text("proxy.noProxy", "No proxy for").hint("Comma-separated hosts; * matches any characters."),
                Opt::toggle("proxy.authenticate", "Proxy authentication"),
                Opt::text("proxy.login", "Login"),
            ])),
        PageSpec::new("tools.settingsSync", groups::TOOLS, "Settings Sync")
            .order(90)
            .keywords(&["sync", "repository", "backup settings", "share settings"])
            .section(Section::plain(vec![
                Opt::text("settingsSync.repository", "Repository URL")
                    .hint("A Git repository the settings are pushed to and pulled from; empty turns sync off."),
                Opt::toggle("settingsSync.auto", "Sync automatically"),
            ]))
            .section(Section::new(
                "Categories",
                vec![
                    Opt::toggle("settingsSync.appearance", "UI settings and themes"),
                    Opt::toggle("settingsSync.editor", "Code settings: editor, code style, inspections"),
                    Opt::toggle("settingsSync.keymaps", "Keymaps"),
                    Opt::toggle("settingsSync.templates", "Templates"),
                    Opt::toggle("settingsSync.other", "System settings"),
                ],
            ))
            .section(Section::plain(vec![Opt::custom("Sync now", &["sync now", "push settings"], render_sync)])),
    ]
}

/// The last Sync Now: running, or its outcome.
#[derive(Default)]
struct SyncState {
    running: bool,
    message: Option<(bool, String)>,
    /// The repository has settings this machine never synced: merge or replace.
    needs_choice: bool,
    /// The repository that asked for the choice.
    repository: String,
}

impl SyncState {
    fn choice_pending(&self, current: &str) -> bool {
        self.needs_choice && self.repository == current
    }
}

impl Global for SyncState {}

fn current_repository(cx: &App) -> String {
    crate::backend::Backend::settings(cx).map(|s| s.settings_sync.repository.trim().to_owned()).unwrap_or_default()
}

fn render_sync(draft: &Entity<Draft>, _: PageScope, _: &mut Window, cx: &mut App) -> AnyElement {
    let current = current_repository(cx);
    let state = cx.default_global::<SyncState>();
    let (running, message, needs_choice) = (state.running, state.message.clone(), state.choice_pending(&current));
    let d = draft.read(cx);
    // Sync works on what is saved: Apply first.
    let unsaved = d.is_modified("settingsSync.repository", PageScope::Global);
    let configured = !d.saved("settingsSync.repository", PageScope::Global).as_str().unwrap_or_default().is_empty();
    let theme = cx.theme();
    let (muted, danger) = (theme.muted_foreground, theme.danger);
    let button = |id: &'static str, label: &'static str, mode: Option<SettingsSyncMode>| {
        let draft = draft.clone();
        Button::new(id)
            .label(label)
            .small()
            .disabled(running || !configured || unsaved)
            .on_click(move |_, _, cx| sync(&draft, mode, cx))
    };
    let mut row = div().flex().items_center().gap_2().flex_wrap();
    if needs_choice {
        row = row
            .child(button("settings-sync-merge", "Merge", Some(SettingsSyncMode::Merge)).primary())
            .child(button("settings-sync-pull", "Use Repository Settings", Some(SettingsSyncMode::ReplaceLocal)))
            .child(button("settings-sync-push", "Use This Computer's Settings", Some(SettingsSyncMode::ReplaceRemote)));
    } else {
        row = row.child(button("settings-sync-now", "Sync Now", None));
    }
    let note = if running {
        Some((muted, "Syncing…".to_owned()))
    } else if unsaved {
        Some((muted, "Apply the repository URL first.".to_owned()))
    } else {
        message.map(|(ok, text)| (if ok { muted } else { danger }, text))
    };
    row.children(note.map(|(color, text)| div().text_color(color).child(text))).into_any_element()
}

fn sync(draft: &Entity<Draft>, mode: Option<SettingsSyncMode>, cx: &mut App) {
    let repository = current_repository(cx);
    let state = cx.default_global::<SyncState>();
    if mode.is_some() && !state.choice_pending(&repository) {
        state.needs_choice = false;
        state.message = Some((false, "The settings repository changed: sync again.".into()));
        cx.refresh_windows();
        return;
    }
    state.running = true;
    cx.refresh_windows();
    let backend = draft.read(cx).backend().clone();
    let expected = repository.clone();
    let task = backend.call(cx, move |host, _| async move {
        let host2 = host.clone();
        tokio::task::spawn_blocking(move || {
            ide_host::ops::settings_sync::sync_settings_only(&host2, &expected, mode, true)
        })
        .await
        .map_err(|e| ide_core::IdeError::invalid(e.to_string()))?
    });
    let draft = draft.clone();
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            let state = cx.default_global::<SyncState>();
            state.running = false;
            state.needs_choice = false;
            match result {
                Ok(SettingsSyncResult { needs_choice: true, .. }) => {
                    state.needs_choice = true;
                    state.repository = repository;
                    state.message =
                        Some((true, "The repository holds other settings: choose how to combine them.".into()));
                }
                Ok(result) => {
                    let text = if result.overwritten.is_empty() {
                        "Settings synced.".to_owned()
                    } else {
                        format!("Settings synced; this computer's values replaced: {}", result.overwritten.join(", "))
                    };
                    state.message = Some((true, text));
                    if result.settings_changed {
                        let backend = draft.read(cx).backend().clone();
                        draft.update(cx, |d, cx| {
                            d.reload();
                            cx.notify();
                        });
                        backend.emit(ide_core::IdeEvent::SettingsChanged { key: "settings.toml".into() });
                    }
                }
                Err(e) => state.message = Some((false, e.message)),
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_pending_choice_belongs_to_the_repository_that_asked() {
        let state = SyncState { needs_choice: true, repository: "a.git".into(), ..Default::default() };
        assert!(state.choice_pending("a.git"));
        assert!(!state.choice_pending("b.git"));
    }
}
