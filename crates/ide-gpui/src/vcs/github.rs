//! GitHub views: the accounts page: the accounts signed in to here and those of the `gh` CLI, with their status
//! against the project's repository, logging in and out, and the account the project uses (`vcs.github.account`), which the pull requests and the commit checks then run as.

pub mod actions;
pub mod issues;
pub mod pulls;
pub mod sign_in;

use crate::backend::Backend;
use crate::ui::theme::{self, metrics};
use crate::vcs::forge::{Account, AccountStatus, Forge};
use crate::vcs::github::sign_in::{SignIn, SignInEvent};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::IdeResult;
use ide_github::RepoId;
use ide_host::agent_secrets::Kept;
use ide_host::github_accounts::SignedOut;
use ide_host::github_auth::GhProjectAccountStatus;
use ide_host::ops::vcs::commands as vcs;
use std::sync::Arc;

/// What the page shows: the accounts, the one the project uses and how each reaches the project's repository.
#[derive(Clone, Debug, Default)]
pub struct AccountsState {
    pub status: GhProjectAccountStatus,
    /// Every account of this machine, the IDE's own first.
    pub accounts: Vec<Account>,
    /// `owner/name` of the project's GitHub remote (`origin` first).
    pub repo: Option<String>,
    /// The server of `repo`.
    pub host: Option<String>,
    pub access: Vec<(String, AccountStatus)>,
}

impl AccountsState {
    /// The account the calls for the project run as.
    fn effective(&self) -> Option<String> {
        match self.host.as_deref() {
            None | Some(ide_github::GITHUB_COM) => self.status.effective_account.clone(),
            Some(host) => self.accounts.iter().find(|a| a.own.is_some() && a.host == host).map(name_of),
        }
    }

    pub fn access_of(&self, login: &str) -> Option<&AccountStatus> {
        self.access.iter().find(|(l, _)| l == login).map(|(_, s)| s)
    }
}

/// What names an account in the list and in the project's setting: the login on github.com.
fn name_of(account: &Account) -> String {
    match account.host.as_str() {
        ide_github::GITHUB_COM => account.login.clone(),
        host => format!("{}@{host}", account.login),
    }
}

/// Reads the accounts and probes each against the project's repository.
async fn read(
    host: Arc<ide_host::Host>,
    w: Arc<str>,
    forge: Arc<dyn Forge>,
    set: Option<String>,
) -> IdeResult<AccountsState> {
    let status = match set {
        Some(login) => ide_host::ops::project::gh_set_project_account(&host, &w, login).await?,
        None => ide_host::ops::project::gh_project_account_status(&host, &w).await?,
    };
    let accounts = crate::vcs::forge::GitHub::merge(&host.github, &status.accounts);
    let mut remotes = vcs::vcs_remotes(&host, &w, None).await.unwrap_or_default();
    remotes.sort_by_key(|r| r.name != "origin");
    let repo = remotes.iter().find_map(|r| {
        let url = r.resolved_url.as_deref().unwrap_or(&r.url);
        forge.repo_of_remote(url).and(RepoId::of_remote(url))
    });
    let probe = (forge.clone(), repo.clone(), accounts.clone());
    let access = ide_host::ops::blocking(move || {
        let (forge, repo, accounts) = probe;
        Ok(std::thread::scope(|s| {
            let handles: Vec<_> = accounts
                .iter()
                .map(|a| {
                    let (forge, repo) = (&forge, repo.as_ref().filter(|r| r.host == a.host).map(RepoId::full_name));
                    s.spawn(move || (name_of(a), forge.status(a, repo.as_deref())))
                })
                .collect();
            handles.into_iter().filter_map(|h| h.join().ok()).collect::<Vec<_>>()
        }))
    })
    .await?;
    let (name, host) = repo.map(|r| (r.full_name(), r.host)).unzip();
    Ok(AccountsState { status, accounts, repo: name, host, access })
}

/// Git › GitHub Accounts…: refreshes on open, on Refresh and when the window comes back to the front (after a
/// `gh auth login` in a terminal).
pub struct AccountsPage {
    backend: Backend,
    forge: Arc<dyn Forge>,
    state: Option<AccountsState>,
    error: Option<String>,
    loading: bool,
    generation: u64,
    task: Option<Task<()>>,
    sign_in: Option<(Entity<SignIn>, Subscription)>,
    /// What logging in or out has to say, and a page to open for it.
    notice: Option<(String, Option<String>)>,
    _activation: Option<Subscription>,
}

pub fn open_accounts(backend: Backend, window: &mut Window, cx: &mut App) -> Entity<AccountsPage> {
    let forge = Arc::new(crate::vcs::forge::GitHub::new(backend.host.github.clone()));
    let page = cx.new(|cx| AccountsPage::new(backend, forge, window, cx));
    let body = page.clone();
    window.open_dialog(cx, move |d, _, _| {
        d.title("GitHub Accounts").w(px(560.)).on_ok(|_, _, _| true).child(body.clone())
    });
    page
}

impl AccountsPage {
    pub fn new(backend: Backend, forge: Arc<dyn Forge>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.refresh(cx);
            }
        });
        let mut this = Self {
            backend,
            forge,
            state: None,
            error: None,
            loading: false,
            generation: 0,
            task: None,
            sign_in: None,
            notice: None,
            _activation: Some(activation),
        };
        this.refresh(cx);
        this
    }

    pub fn state(&self) -> Option<&AccountsState> {
        self.state.as_ref()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn loading(&self) -> bool {
        self.loading
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.load(None, cx);
    }

    /// The sign-in that is under way.
    pub fn sign_in(&self) -> Option<&Entity<SignIn>> {
        self.sign_in.as_ref().map(|(view, _)| view)
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_ref().map(|(text, _)| text.as_str())
    }

    /// Log In with GitHub, or once more to the account `again`.
    pub fn log_in(&mut self, again: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.notice = None;
        let account = again.and_then(|id| self.backend.host.github.account(&id));
        let view = cx.new(|cx| SignIn::new(self.backend.clone(), account.as_ref(), window, cx));
        let events = cx.subscribe(&view, |this, _, event: &SignInEvent, cx| {
            this.sign_in = None;
            if let SignInEvent::SignedIn(account, kept) = event {
                let text = crate::app::locale::message("Signed in as {name}.", "name", &account.label());
                let file = "There is no credential store: the sign-in is kept in an owner-only file of the IDE's data.";
                let text = match kept {
                    Kept::Store => text,
                    Kept::LocalFile => format!("{text} {}", crate::app::locale::text(file)),
                };
                this.notice = Some((text, None));
                this.refresh(cx);
            }
            cx.notify();
        });
        window.focus(&view.focus_handle(cx), cx);
        self.sign_in = Some((view, events));
        cx.notify();
    }

    /// Log Out of an account signed in to here: GitHub withdraws the access, and the tokens are deleted.
    pub fn log_out(&mut self, id: String, cx: &mut Context<Self>) {
        (self.loading, self.notice) = (true, None);
        let task = self.backend.call(cx, move |host, _| async move {
            let github = host.github.clone();
            ide_host::ops::blocking(move || github.sign_out(&id)).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(SignedOut::Withdrawn) => {}
                    Ok(SignedOut::DeletedHere { page }) => {
                        let text = "The sign-in is deleted here, but GitHub could not be told. It may still be valid: \
                                    revoke the access of OpenIDEA on GitHub.";
                        this.notice = Some((crate::app::locale::text(text).into(), Some(page)));
                    }
                    Err(e) => this.notice = Some((e.message, None)),
                }
                this.refresh(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The account the project uses; `""` is Automatic.
    pub fn choose(&mut self, login: String, cx: &mut Context<Self>) {
        self.load(Some(login), cx);
    }

    fn load(&mut self, set: Option<String>, cx: &mut Context<Self>) {
        self.generation += 1;
        let (generation, forge) = (self.generation, self.forge.clone());
        self.loading = true;
        let task = self.backend.call(cx, move |host, w| read(host, w, forge, set));
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(state) => (this.state, this.error) = (Some(state), None),
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }
}

impl Render for AccountsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((view, _)) = &self.sign_in {
            return view.clone().into_any_element();
        }
        let p = *theme::palette(cx);
        let hint = crate::app::locale::text("For an account of the GitHub CLI, run `gh auth login` in a terminal.");
        let Some(state) = self.state.clone() else {
            let text = match (&self.error, self.loading) {
                (Some(e), _) => e.clone(),
                (None, true) => "Reading the GitHub accounts\u{2026}".into(),
                (None, false) => String::new(),
            };
            return div().flex().flex_col().gap_2().child(text).into_any_element();
        };
        let configured = state.status.configured_account.clone();
        // The setting names an account of github.com.
        let logins: Vec<String> =
            (state.accounts.iter()).filter(|a| a.host == ide_github::GITHUB_COM).map(|a| a.login.clone()).collect();
        let picked = if configured.is_empty() {
            Some(0)
        } else {
            logins.iter().position(|l| l.eq_ignore_ascii_case(&configured)).map(|i| i + 1)
        };
        let rows: Vec<AnyElement> = state
            .accounts
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let access = state.access_of(&name_of(a)).cloned();
                let signed_out = a.own.is_some() && matches!(access, Some(AccountStatus::NotLoggedIn(_)));
                let tint = match &access {
                    Some(AccountStatus::Ready) => p.fg_muted,
                    Some(_) => p.danger,
                    None => p.fg_muted,
                };
                div()
                    .debug_selector(move || format!("gh-account-{i}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py(px(2.))
                    .child(div().flex_1().truncate().child(match (&a.own, a.active) {
                        (None, true) => format!("{} (GitHub CLI, its active account)", a.login),
                        (None, false) => format!("{} (GitHub CLI)", a.login),
                        (Some(_), _) => name_of(a),
                    }))
                    .when(!signed_out, |d| {
                        d.child(
                            div().text_color(tint).child(access.map_or_else(|| "\u{2026}".to_owned(), |s| s.label())),
                        )
                    })
                    .when_some(a.own.clone().filter(|_| signed_out), |d, id| {
                        d.child(
                            Button::new(("gh-account-again", i))
                                .small()
                                .label(crate::app::locale::text("Sign in again"))
                                .on_click(
                                    cx.listener(move |this, _, window, cx| this.log_in(Some(id.clone()), window, cx)),
                                ),
                        )
                    })
                    .when_some(a.own.clone(), |d, id| {
                        d.child(
                            Button::new(("gh-account-log-out", i))
                                .small()
                                .ghost()
                                .label(crate::app::locale::text("Log Out"))
                                .disabled(self.loading)
                                .on_click(cx.listener(move |this, _, _, cx| this.log_out(id.clone(), cx))),
                        )
                    })
                    .into_any_element()
            })
            .collect();
        let no_accounts = rows.is_empty();
        let names = logins.clone();
        let choices = std::iter::once(Radio::new(("gh-account-choice", 0usize)).label(crate::app::locale::text(
            "Automatic (an account logged in to here, else the GitHub CLI's active one)",
        )))
        .chain(logins.iter().enumerate().map(|(i, l)| Radio::new(("gh-account-choice", i + 1)).label(l.clone())));
        let effective = state.effective();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_color(p.fg_muted).child(match &state.repo {
                Some(repo) => format!("Repository: {repo}"),
                None => "The project has no GitHub remote".into(),
            }))
            .child(
                div()
                    .id("gh-accounts")
                    .border_1()
                    .border_color(p.border_popup)
                    .rounded(metrics::control_radius())
                    .when(no_accounts, |d| d.child(div().px_2().text_color(p.fg_muted).child("No accounts")))
                    .children(rows),
            )
            .child(
                div().flex().flex_row().child(
                    div().debug_selector(|| "gh-log-in".to_owned()).child(
                        Button::new("gh-log-in")
                            .primary()
                            .label(crate::app::locale::text("Log In with GitHub\u{2026}"))
                            .on_click(cx.listener(|this, _, window, cx| this.log_in(None, window, cx))),
                    ),
                ),
            )
            .children(self.notice.clone().map(|(text, page)| {
                div().debug_selector(|| "gh-accounts-notice".to_owned()).flex().flex_col().child(text).children(
                    page.map(|page| {
                        let url = page.clone();
                        div()
                            .id("gh-access-page")
                            .text_color(p.link)
                            .cursor_pointer()
                            .child(page)
                            .on_click(move |_, _, cx| cx.open_url(&url))
                    }),
                )
            }))
            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(p.fg_strong).child("Account for this project"))
            .child(
                RadioGroup::vertical("gh-account-choice")
                    .children(choices)
                    .selected_index(picked)
                    .disabled(self.loading)
                    .on_click(cx.listener(move |this, i: &usize, _, cx| {
                        let login =
                            if *i == 0 { String::new() } else { names.get(*i - 1).cloned().unwrap_or_default() };
                        this.choose(login, cx);
                    })),
            )
            .children(state.status.suggested_account.clone().filter(|_| configured.is_empty()).map(|s| {
                let login = s.clone();
                Button::new("gh-use-suggested")
                    .small()
                    .label(format!("Use {s} for this project"))
                    .on_click(cx.listener(move |this, _, _, cx| this.choose(login.clone(), cx)))
            }))
            .child(div().text_color(p.fg_muted).text_size(metrics::fs_small()).child(match effective {
                Some(login) if !configured.is_empty() => {
                    format!("Pull requests, commit checks, fetch and push run as {login}.")
                }
                Some(login) => format!("Pull requests and commit checks run as {login}."),
                None => "No account is signed in.".into(),
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().text_color(p.fg_muted).text_size(metrics::fs_small()).child(hint))
                    .child(
                        Button::new("gh-accounts-refresh")
                            .small()
                            .label("Refresh")
                            .disabled(self.loading)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            )
            .children(self.error.clone().map(|e| div().text_color(p.danger).child(e)))
            .into_any_element()
    }
}
