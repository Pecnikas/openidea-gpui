//! Manual lookup of the fork's latest stable release. No startup work, download or
//! installer. The link to the releases page never comes from the response.
use crate::app::locale::text;
use crate::config::settings::{Draft, Opt, PageSpec, Section, groups};
use gpui_kit::component::button::Button;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::*;
use ide_core::{IdeError, IdeResult};
use std::time::Duration;

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The repository the releases are published in.
const REPOSITORY: &str = ide_core::repository_name!();
/// How long GitHub may take to answer.
const ANSWER_LIMIT: Duration = Duration::from_secs(15);
/// Largest release description that is read.
const METADATA_LIMIT: usize = 512 * 1024;

fn latest_url() -> String {
    format!("https://api.github.com/repos/{REPOSITORY}/releases/latest")
}

fn releases_url() -> String {
    format!("https://github.com/{REPOSITORY}/releases")
}

pub(super) fn page() -> PageSpec {
    let page = PageSpec::new("tools.updates", groups::TOOLS, "Updates")
        .order(91)
        .keywords(&["release", "update", "version", "GitHub"])
        .section(Section::plain(vec![Opt::custom("Check for Updates", &["check now"], |draft, _, window, cx| {
            let draft = draft.clone();
            window
                .use_keyed_state("openidea-updates", cx, move |_, _| Updates { draft, checking: false, result: None })
                .into_any_element()
        })]));
    if !ide_host::plugins::enabled() {
        return page;
    }
    page.keywords(&["plugin", "marketplace"]).section(Section::new(
        "Plugins",
        vec![
            Opt::toggle("general.autoCheckPluginUpdates", "Announce plugin updates")
                .hint("Once a day, when the marketplace is read. Revoked plugins are disabled either way."),
            Opt::toggle("general.autoDownloadPluginUpdates", "Download plugin updates automatically").hint(
                "Downloaded updates are installed the next time OpenIDEA starts. Updates that ask for new permissions wait for your confirmation.",
            ),
        ],
    ))
}

fn version(tag: &str) -> Option<[u64; 3]> {
    let mut parts = tag.strip_prefix('v').unwrap_or(tag).split('.');
    let mut parsed = [0; 3];
    for n in &mut parsed {
        let part = parts.next()?;
        if part.is_empty() || (part.starts_with('0') && part.len() > 1) || !part.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        *n = part.parse().ok()?;
    }
    parts.next().is_none().then_some(parsed)
}

#[derive(Debug, PartialEq)]
enum Release {
    New(String),
    Current,
    Unpublished,
}

fn parse_release(bytes: &[u8], current: &str) -> IdeResult<Release> {
    let invalid = || IdeError::invalid("GitHub returned an invalid release.");
    let release: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    if release["draft"] != false || release["prerelease"] != false {
        return Err(invalid());
    }
    let tag = release["tag_name"].as_str().ok_or_else(invalid)?;
    let installed = version(current.split_once('-').map_or(current, |(v, _)| v)).ok_or_else(invalid)?;
    let available = version(tag).ok_or_else(invalid)?;
    Ok(if available > installed || available == installed && current.contains('-') {
        Release::New(tag.to_owned())
    } else {
        Release::Current
    })
}

async fn check() -> IdeResult<Release> {
    let unavailable = |_| IdeError::invalid("Cannot check for updates. Check the connection and HTTP proxy.");
    let mut response = ide_http::client::shared_without_redirects()?
        .get(latest_url())
        .header("User-Agent", concat!("OpenIDEA-GPUI/", env!("CARGO_PKG_VERSION")))
        .header("Accept", "application/vnd.github+json")
        .timeout(ANSWER_LIMIT)
        .send()
        .await
        .map_err(unavailable)?;
    match response.status().as_u16() {
        404 => return Ok(Release::Unpublished),
        200 => {}
        code => return Err(IdeError::invalid(format!("GitHub HTTP {code}"))),
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(unavailable)? {
        if bytes.len() + chunk.len() > METADATA_LIMIT {
            return Err(IdeError::invalid(format!("Release metadata exceeds {} KiB.", METADATA_LIMIT / 1024)));
        }
        bytes.extend_from_slice(&chunk);
    }
    parse_release(&bytes, VERSION)
}

struct Updates {
    draft: Entity<Draft>,
    checking: bool,
    result: Option<IdeResult<Release>>,
}

impl Updates {
    fn check(&mut self, cx: &mut Context<Self>) {
        if self.checking {
            return;
        }
        self.checking = true;
        self.result = None;
        let response = self.draft.read(cx).backend().call(cx, |host, _| async move {
            if host.configured_registries_only() {
                return Err(IdeError::invalid("Public update checks are disabled by Download Mirrors settings."));
            }
            check().await
        });
        cx.spawn(async move |this, cx| {
            let reply = response.await;
            this.update(cx, |this, cx| {
                this.checking = false;
                this.result = Some(reply);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

impl Render for Updates {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = match &self.result {
            Some(Ok(Release::Current)) => text("You have the latest stable version."),
            Some(Ok(Release::Unpublished)) => text("No public stable release was found."),
            Some(Ok(Release::New(tag))) => format!("{} {tag}", text("Update available")).into(),
            Some(Err(e)) => text(&e.message),
            None if self.checking => text("Checking for updates…"),
            None => text("Checks GitHub only on request. Updates are installed manually."),
        };
        div().flex().flex_col().gap_2().child(format!("OpenIDEA GPUI {VERSION} · {REPOSITORY}")).child(status).child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(
                    Button::new("check-update")
                        .small()
                        .label(text("Check Now"))
                        .disabled(self.checking)
                        .on_click(cx.listener(|this, _, _, cx| this.check(cx))),
                )
                .child(
                    Button::new("open-releases")
                        .small()
                        .label(text("View Releases on GitHub"))
                        .on_click(|_, _, cx| cx.open_url(&releases_url())),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn stable_fork_release_check_is_numeric_and_does_not_trust_download_urls() {
        let response =
            br#"{"tag_name":"v0.10.0","draft":false,"prerelease":false,"html_url":"https://example.invalid"}"#;
        assert_eq!(parse_release(response, "0.9.12").unwrap(), Release::New("v0.10.0".into()));
        assert_eq!(parse_release(response, "0.10.0").unwrap(), Release::Current);
        assert_eq!(parse_release(response, "1.0.0").unwrap(), Release::Current);
        assert!(parse_release(br#"{"tag_name":"v1.0.0","draft":false,"prerelease":true}"#, "0.1.0").is_err());
        assert!(parse_release(br#"{"tag_name":"not-a-version","draft":false,"prerelease":false}"#, "0.1.0").is_err());
        assert_eq!(version("0.02.0"), None);
        assert_eq!(latest_url(), "https://api.github.com/repos/Pecnikas/openidea-gpui/releases/latest");
    }
}
