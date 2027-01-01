//! Report to Author: the diagnostics of a plugin that failed, for the user to read, change and hand to its author as a
//! GitHub issue. Nothing is sent by the IDE; the browser opens with the form filled in.

use crate::app::locale::{message, messages, text};
use crate::shell::workspace::Workspace;
use crate::ui::prompt::{Choice, Level, Prompt};
use gpui_kit::*;
use ide_host::plugins::{MarketPlugin, PluginFailure, PluginFailureKind, PluginHost, PluginInfo, PluginSource};
use url::Url;

/// Longer addresses are refused by some browsers, by Windows and by GitHub.
const MAX_URL: usize = 3500;
const MAX_TITLE: usize = 120;

/// Where a report goes: the "new issue" page of a GitHub repository, or a page of the plugin.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    GitHub { new_issue: String, shown: String },
    Page(String),
}

impl Target {
    fn shown(&self) -> &str {
        match self {
            Target::GitHub { shown, .. } => shown,
            Target::Page(url) => url,
        }
    }
}

fn target_of(address: &str) -> Option<Target> {
    let url = Url::parse(address).ok().filter(|u| u.scheme() == "https")?;
    if matches!(url.host_str(), Some("github.com" | "www.github.com")) {
        let mut parts = url.path_segments()?.filter(|s| !s.is_empty());
        if let (Some(owner), Some(repo)) = (parts.next(), parts.next()) {
            let repo = repo.strip_suffix(".git").unwrap_or(repo);
            if !owner.starts_with('.') && !repo.starts_with('.') && !repo.is_empty() {
                return Some(Target::GitHub {
                    new_issue: format!("https://github.com/{owner}/{repo}/issues/new"),
                    shown: format!("github.com/{owner}/{repo}"),
                });
            }
        }
    }
    Some(Target::Page(url.into()))
}

/// The author's repository, else a page of an installed plugin. A plugin linked from a folder is the user's own.
fn target(plugin: &PluginInfo, market: &[MarketPlugin]) -> Option<Target> {
    if plugin.source != PluginSource::Installed {
        return None;
    }
    let listed = market.iter().find(|m| m.entry.id == plugin.id).map(|m| &m.entry);
    let addresses = [
        listed.and_then(|e| e.repository.as_deref()),
        plugin.homepage.as_deref(),
        listed.and_then(|e| e.homepage.as_deref()),
    ];
    let found: Vec<Target> = addresses.into_iter().flatten().filter_map(target_of).collect();
    found.iter().find(|t| matches!(t, Target::GitHub { .. })).or(found.first()).cloned()
}

/// [`target`] by the marketplace index that is here; none is read for it.
pub(in crate::plugins) fn target_for(plugins: &PluginHost, plugin: &PluginInfo) -> Option<Target> {
    let market = plugins.market_read_at().and_then(|_| plugins.market_listing(false).ok()).unwrap_or_default();
    target(plugin, &market)
}

fn issue_title(plugin: &str, failure: &PluginFailure) -> String {
    let what = match failure.kind {
        PluginFailureKind::Load => "Plugin Load Failure",
        PluginFailureKind::Activation => "Plugin Activation Failure",
        PluginFailureKind::Crash => "Plugin Crash",
        PluginFailureKind::UpdateRollback => "Plugin Update Rollback",
    };
    let summary = failure.summary.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut title = format!("[{what}] {plugin} {}", failure.version);
    if !summary.is_empty() {
        title = format!("{title}: {summary}");
    }
    if title.chars().count() > MAX_TITLE {
        title = title.chars().take(MAX_TITLE - 1).collect::<String>().trim_end().to_owned() + "\u{2026}";
    }
    title
}

/// In English: the author reads it.
fn issue_body(plugin: &str, failure: &PluginFailure) -> String {
    let what = match failure.kind {
        PluginFailureKind::Load => "Load failure",
        PluginFailureKind::Activation => "Activation failure",
        PluginFailureKind::Crash => "Runtime crash",
        PluginFailureKind::UpdateRollback => "Update failed to start (rolled back)",
    };
    let detail = [&failure.detail, &failure.summary].into_iter().map(|t| t.trim()).find(|t| !t.is_empty());
    format!(
        "### Environment\n- **OpenIDEA:** {} (native app)\n- **OS:** {} {}\n- **Plugin:** `{plugin}` `{}`\n- **Failure:** {what}\n\n\
         ### Error & Logs\n```text\n{}\n```\n\n### Steps to Reproduce\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        failure.version,
        detail.unwrap_or("(no error output)"),
    )
}

/// The "new issue" page with the form filled in; a report too long for an address loses its end.
fn issue_url(new_issue: &str, title: &str, body: &str) -> String {
    let build = |body: &str| {
        let mut url = Url::parse(new_issue).ok()?;
        url.query_pairs_mut().append_pair("title", title).append_pair("body", body);
        Some(String::from(url))
    };
    let fits = |url: &Option<String>| url.as_ref().is_some_and(|u| u.len() <= MAX_URL);
    let whole = build(body);
    if fits(&whole) {
        return whole.unwrap_or_default();
    }
    const CUT: &str = "\n```\n\n_(Cut to fit the address; paste the full diagnostics if needed.)_";
    let ends: Vec<usize> = body.char_indices().map(|(i, _)| i).collect();
    let keep = ends.partition_point(|end| fits(&build(&format!("{}{CUT}", &body[..*end]))));
    keep.checked_sub(1)
        .and_then(|i| build(&format!("{}{CUT}", &body[..ends[i]])))
        .unwrap_or_else(|| new_issue.to_owned())
}

impl Workspace {
    /// Says that a plugin failed, with the reason and, for a plugin whose author can be reached, Report to Author.
    pub(in crate::plugins) fn plugin_failed(
        &mut self,
        plugin: &str,
        name: &str,
        disabled: bool,
        restored: Option<&str>,
        failure: &PluginFailure,
        cx: &mut Context<Self>,
    ) {
        let reason = if failure.summary.is_empty() { &failure.detail } else { &failure.summary };
        let (level, notice) = match restored {
            Some(restored) => {
                let values =
                    [("name", name), ("version", &failure.version), ("reason", reason), ("restored", restored)];
                let line = "{name} {version} failed to start ({reason}); version {restored} was restored.";
                (Level::Warning, messages(line, &values))
            }
            None if disabled => {
                (Level::Error, messages("Plugin {name} was disabled: {reason}", &[("name", name), ("reason", reason)]))
            }
            None => (
                Level::Warning,
                messages(
                    "Plugin {name} crashed: {reason}. It restarts the next time it is needed.",
                    &[("name", name), ("reason", reason.trim_end_matches('.'))],
                ),
            ),
        };
        let mut buttons = Vec::new();
        let info = self.backend.plugins().and_then(|host| host.info_of(plugin).ok().map(|info| (host, info)));
        if let Some((host, info)) = info.filter(|_| failure.reportable)
            && let Some(target) = target_for(&host, &info)
        {
            let (me, failure) = (cx.weak_entity(), failure.clone());
            let press = move |window: &mut Window, cx: &mut App| {
                me.update(cx, |this, cx| this.report_plugin(&info, &failure, &target, window, cx)).ok();
            };
            buttons.push(("Report to Author\u{2026}", std::rc::Rc::new(press) as crate::ui::prompt::NoticeAction));
        }
        self.overlay().clone().update(cx, |o, cx| o.notify_with(level, notice, buttons, cx));
    }

    /// Shows what would be reported, for the user to change; the browser opens only on their word.
    pub(crate) fn report_plugin(
        &mut self,
        plugin: &PluginInfo,
        failure: &PluginFailure,
        target: &Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let how = match target {
            Target::GitHub { .. } => {
                "Nothing is sent automatically. The browser opens with a filled-in GitHub issue, which you can read and submit yourself."
            }
            Target::Page(_) => {
                "Nothing is sent automatically. Copy the diagnostics and open the plugin's page to report the issue."
            }
        };
        let copy = Choice::new("Copy", |edited, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(edited.unwrap_or_default()))
        });
        let (title, to) = (issue_title(&plugin.id, failure), target.clone());
        let label = match target {
            Target::GitHub { .. } => "Open on GitHub\u{2026}",
            Target::Page(_) => "Open Homepage\u{2026}",
        };
        let open = Choice::new(label, move |edited, _, cx| match to {
            Target::GitHub { new_issue, .. } => {
                cx.open_url(&issue_url(&new_issue, &title, &edited.unwrap_or_default()))
            }
            Target::Page(url) => {
                cx.write_to_clipboard(ClipboardItem::new_string(edited.unwrap_or_default()));
                cx.open_url(&url)
            }
        });
        let prompt = Prompt {
            title: message("Report Issue for {name}", "name", &plugin.name),
            body: format!("{}\n{}", text(how), message("Destination: {address}", "address", target.shown())),
            input: None,
            choices: vec![open.primary(), copy, Choice::cancel()],
        };
        let body = issue_body(&plugin.id, failure);
        self.overlay().clone().update(cx, |o, cx| o.ask_message(prompt, &body, window, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn failure(detail: &str) -> PluginFailure {
        PluginFailure {
            kind: PluginFailureKind::Crash,
            version: "1.2.0".into(),
            summary: "crashed  (panic)".into(),
            detail: detail.into(),
            reportable: true,
        }
    }

    #[test]
    fn a_report_goes_to_the_repository_and_never_over_plain_http() {
        let repo = |owner: &str| {
            Some(Target::GitHub {
                new_issue: format!("https://github.com/{owner}/p/issues/new"),
                shown: format!("github.com/{owner}/p"),
            })
        };
        assert_eq!(target_of("https://github.com/acme/p.git"), repo("acme"));
        assert_eq!(target_of("https://www.github.com/acme/p/tree/main"), repo("acme"));
        assert_eq!(target_of("https://acme.dev/p"), Some(Target::Page("https://acme.dev/p".into())));
        assert_eq!(target_of("https://github.com/acme"), Some(Target::Page("https://github.com/acme".into())));
        for bad in ["http://github.com/acme/p", "javascript:alert(1)", "not an address"] {
            assert_eq!(target_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_form_is_filled_in_and_a_long_report_is_cut() {
        let f = failure("panicked at src/lib.rs:1 & more");
        assert_eq!(issue_title("acme.p", &f), "[Plugin Crash] acme.p 1.2.0: crashed (panic)");
        let read = |url: &str| {
            let url = Url::parse(url).unwrap();
            url.query_pairs().find(|(k, _)| k == "body").unwrap().1.into_owned()
        };
        let body = issue_body("acme.p", &f);
        let url = issue_url("https://github.com/acme/p/issues/new", "t", &body);
        assert_eq!(read(&url), body);
        let long = issue_body("acme.p", &failure(&"日志\n".repeat(2000)));
        let url = issue_url("https://github.com/acme/p/issues/new", "t", &long);
        assert!(url.len() <= MAX_URL && url.len() > MAX_URL - 100, "{}", url.len());
        let cut = read(&url);
        assert!(
            cut.starts_with("### Environment") && cut.matches("```").count() == 2 && cut.contains("paste the full")
        );
    }
}
