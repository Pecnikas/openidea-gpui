//! GitLab in the window: the accounts of this machine, the project's GitLab side (which account
//! serves which remote) and the calls the dialogs and tool windows make through it. The HTTP
//! client is `ide-gitlab`; tokens and the account list live in `ide_host::gitlab`.

pub mod accounts;
pub mod clone;
pub mod commit_status;
pub mod create_mr;
pub mod mr;
pub mod mr_actions;
pub mod pipelines;
pub mod references;
pub mod review;
pub mod share;
pub mod snippet;

use crate::app::backend::Backend;
use crate::shell::workspace::ToolId;
use crate::ui::theme::{self, Palette};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::*;
use ide_core::IdeResult;
use ide_gitlab::{Account, AccountList, Client};
use ide_host::gitlab::{ProjectKey, ProjectLink};
use std::future::Future;

actions!(
    gitlab,
    [ShowAccounts, CloneFromGitLab, ShareOnGitLab, ShowMergeRequests, CreateMergeRequest, ShowPipelines, CreateSnippet]
);

/// Git › GitLab.
pub fn menu() -> Menu {
    Menu {
        name: "GitLab".into(),
        items: vec![
            MenuItem::action("Clone\u{2026}", CloneFromGitLab),
            MenuItem::action("Share Project on GitLab\u{2026}", ShareOnGitLab),
            MenuItem::action("Create Snippet\u{2026}", CreateSnippet),
            MenuItem::separator(),
            MenuItem::action("Merge Requests", ShowMergeRequests),
            MenuItem::action("Create Merge Request\u{2026}", CreateMergeRequest),
            MenuItem::action("Pipelines", ShowPipelines),
            MenuItem::separator(),
            MenuItem::action("GitLab Accounts\u{2026}", ShowAccounts),
        ],
        disabled: false,
    }
}

/// What the merge request and pipeline windows show while no account serves the project.
fn no_account(tool: ToolId, gitlab: &Entity<GitLab>, focus: &FocusHandle, cx: &App) -> AnyElement {
    let (p, g) = (theme::palette(cx), gitlab.read(cx));
    let (selector, add) = match tool {
        ToolId::Pipelines => ("gitlab-pipelines-empty", "Add a GitLab account to see the pipelines of this project."),
        _ => ("gitlab-mr-empty", "Add a GitLab account to see the merge requests of this project."),
    };
    let text = if !g.loaded {
        "Loading\u{2026}"
    } else if g.list.accounts.is_empty() {
        add
    } else {
        "No GitLab account serves this project's remotes."
    };
    div()
        .debug_selector(|| selector.to_owned())
        .track_focus(focus)
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .text_color(p.fg_muted)
        .child(crate::app::locale::text(text))
        .child(
            Button::new("gitlab-open-accounts")
                .small()
                .label(crate::app::locale::text("GitLab Accounts\u{2026}"))
                .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowAccounts), cx)),
        )
        .into_any_element()
}

/// Whether there is no account at all, so nothing can be sent to GitLab.
fn without_account(gitlab: &Entity<GitLab>, cx: &App) -> bool {
    let g = gitlab.read(cx);
    g.loaded && g.list.accounts.is_empty()
}

/// What the dialogs that send something to GitLab have in place of their main button while there is no account;
/// `close` closes the dialog the accounts would cover.
fn accounts_button(close: impl Fn(&mut App) + 'static) -> AnyElement {
    div()
        .debug_selector(|| "gitlab-add-account".to_owned())
        .child(
            Button::new("gitlab-add-account")
                .primary()
                .label(crate::app::locale::text("GitLab Accounts\u{2026}"))
                .on_click(move |_, window, cx| {
                    close(cx);
                    window.dispatch_action(Box::new(ShowAccounts), cx)
                }),
        )
        .into_any_element()
}

pub struct GitLab {
    pub backend: Backend,
    pub editors: Entity<crate::edit::editor::EditorArea>,
    pub list: AccountList,
    /// The project's GitLab project, if an account serves one of its remotes.
    pub link: Option<ProjectLink>,
    /// The account list and link have been read at least once.
    pub loaded: bool,
    /// Titles of the issues and merge requests that links point to, read on hover.
    pub titles: Entity<references::RefTitles>,
    generation: u64,
    _task: Option<Task<()>>,
}

impl GitLab {
    pub fn new(backend: Backend, editors: Entity<crate::edit::editor::EditorArea>, cx: &mut Context<Self>) -> Self {
        let titles = cx.new(|_| references::RefTitles::default());
        let mut this = Self {
            backend,
            editors,
            list: AccountList::default(),
            link: None,
            loaded: false,
            titles,
            generation: 0,
            _task: None,
        };
        this.reload(cx);
        this
    }

    /// Reads the accounts again and which one serves the project.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let read = self.backend.call(cx, |host, w| async move {
            let list = host.gitlab.accounts();
            let link = if host.require_trust(&w).is_ok() {
                ide_host::gitlab::project_link(&host, &w).await.ok().flatten()
            } else {
                None
            };
            Ok((list, link))
        });
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                if let Ok((list, link)) = result {
                    (this.list, this.link) = (list, link);
                }
                this.loaded = true;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Runs `f` on the host with a client for the project's GitLab project.
    pub fn with_project<T, Fut>(
        &self,
        cx: &App,
        f: impl FnOnce(Client, ProjectLink) -> Fut + Send + 'static,
    ) -> Task<IdeResult<T>>
    where
        T: Send + 'static,
        Fut: Future<Output = IdeResult<T>> + Send + 'static,
    {
        self.backend.call_trusted(cx, move |host, w| async move { ide_host::gitlab::with_project(&host, &w, f).await })
    }

    /// [`Self::with_project`] for what was shown for `key`: refused when the project's remote now names another
    /// GitLab project or account, so a write never lands on a project the user did not see.
    pub fn with_project_as<T, Fut>(
        &self,
        cx: &App,
        key: ProjectKey,
        f: impl FnOnce(Client, ProjectLink) -> Fut + Send + 'static,
    ) -> Task<IdeResult<T>>
    where
        T: Send + 'static,
        Fut: Future<Output = IdeResult<T>> + Send + 'static,
    {
        self.backend.call_trusted(cx, move |host, w| async move {
            ide_host::gitlab::with_project_bound(&host, &w, Some(&key), f).await
        })
    }

    /// Runs `f` on the host with a client for the account `id`.
    pub fn with_account<T, Fut>(
        &self,
        cx: &App,
        id: String,
        f: impl FnOnce(Client, Account) -> Fut + Send + 'static,
    ) -> Task<IdeResult<T>>
    where
        T: Send + 'static,
        Fut: Future<Output = IdeResult<T>> + Send + 'static,
    {
        self.backend.call(cx, move |host, _| async move {
            let account = host
                .gitlab
                .account(&id)
                .ok_or_else(|| ide_core::IdeError::not_found("the GitLab account was removed"))?;
            let client = host.gitlab.client(&account).await?;
            f(client, account).await
        })
    }
}

/// The icon and colour of a pipeline or job status.
pub fn status_icon(status: &str, p: &Palette) -> (&'static str, Hsla) {
    match status {
        "success" => ("success", p.success),
        "failed" => ("test-error", p.danger),
        "running" | "pending" | "created" | "preparing" | "waiting_for_resource" | "scheduled" => {
            ("test-pending", p.info)
        }
        "manual" => ("run", p.fg_muted),
        "canceled" | "canceling" | "skipped" => ("test-ignored", p.fg_muted),
        _ => ("test-ignored", p.fg_muted),
    }
}

/// `running` → `Running`, `waiting_for_resource` → `Waiting for resource`.
pub fn status_label(status: &str) -> String {
    let text = status.replace('_', " ");
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// "3 minutes ago" for an ISO time, as the web shows it.
pub fn ago(iso: Option<&str>) -> String {
    let Some(at) = iso.and_then(|s| s.parse::<jiff::Timestamp>().ok()) else { return String::new() };
    ago_from(at, jiff::Timestamp::now())
}

fn ago_from(at: jiff::Timestamp, now: jiff::Timestamp) -> String {
    let secs = (now.as_second() - at.as_second()).max(0);
    let (n, unit) = match secs {
        s if s < 60 => return "just now".into(),
        s if s < 3600 => (s / 60, "minute"),
        s if s < 86_400 => (s / 3600, "hour"),
        s if s < 86_400 * 30 => (s / 86_400, "day"),
        s if s < 86_400 * 365 => (s / (86_400 * 30), "month"),
        s => (s / (86_400 * 365), "year"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

/// `1h 2m 3s` for a duration in seconds.
pub fn duration(secs: f64) -> String {
    let s = secs.round() as u64;
    match (s / 3600, (s % 3600) / 60, s % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m {s}s"),
        (h, m, _) => format!("{h}h {m}m"),
    }
}

#[cfg(test)]
mod tests {
    use super::{ago_from, duration, status_label};

    #[test]
    fn times_read_like_the_web() {
        let now: jiff::Timestamp = "2026-12-07T12:00:00Z".parse().unwrap();
        let at = |s: &str| s.parse::<jiff::Timestamp>().unwrap();
        assert_eq!(ago_from(at("2026-12-07T11:59:30Z"), now), "just now");
        assert_eq!(ago_from(at("2026-12-07T11:57:00Z"), now), "3 minutes ago");
        assert_eq!(ago_from(at("2026-12-07T11:00:00Z"), now), "1 hour ago");
        assert_eq!(ago_from(at("2026-12-01T12:00:00Z"), now), "6 days ago");
        assert_eq!(duration(59.4), "59s");
        assert_eq!(duration(185.0), "3m 5s");
        assert_eq!(duration(7300.0), "2h 1m");
        assert_eq!(status_label("waiting_for_resource"), "Waiting for resource");
    }
}
