//! Log In with GitHub: the device flow. The user types a code on a page of the server the sign-in was started at,
//! so nothing has to be created or pasted here.
//!
//! A code can be used to trick somebody into signing in for a stranger. So the flow starts only from a click here,
//! the page opens only from a click, and the text says where codes come from.

use crate::app::locale;
use crate::backend::Backend;
use crate::ui::theme::{self, metrics};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::CancellationToken;
use ide_github::GITHUB_COM;
use ide_host::agent_secrets::Kept;
use ide_host::github_accounts::{GitHubAccount, PendingSignIn};

pub enum SignInEvent {
    SignedIn(GitHubAccount, Kept),
    /// The user went back without signing in.
    Closed,
}

pub struct SignIn {
    backend: Backend,
    server: Entity<InputState>,
    client_id: Entity<InputState>,
    /// Asks for the server and the application; off when neither has to be typed.
    form: bool,
    busy: bool,
    code: Option<PendingSignIn>,
    copied: bool,
    error: Option<String>,
    cancel: CancellationToken,
    tasks: Vec<Task<()>>,
    focus: FocusHandle,
    _server_changed: Subscription,
}

impl EventEmitter<SignInEvent> for SignIn {}

fn builtin(server: &str) -> Option<&'static str> {
    ide_github::Server::new(server).ok().and_then(|s| ide_github::oauth::builtin_client_id(&s))
}

impl SignIn {
    /// Signing in at github.com, or again to `account`. With an application known for it the code is asked for at
    /// once: the click that opened this was the user's.
    pub fn new(backend: Backend, account: Option<&GitHubAccount>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (server, client_id) = match account {
            Some(a) => (a.server.clone(), a.client_id.clone()),
            None => (format!("https://{GITHUB_COM}"), builtin(GITHUB_COM).unwrap_or_default().to_owned()),
        };
        let known = !client_id.is_empty();
        let server = cx.new(|cx| InputState::new(window, cx).default_value(server));
        let client_id = cx.new(|cx| InputState::new(window, cx).default_value(client_id).placeholder("Client ID"));
        // An application belongs to one server.
        let changed = cx.subscribe_in(&server, window, |this, server, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::Change) {
                let id = builtin(&server.read(cx).value()).unwrap_or_default();
                this.client_id.update(cx, |i, cx| i.set_value(id, window, cx));
            }
        });
        let mut this = Self {
            backend,
            server,
            client_id,
            form: !known,
            busy: false,
            code: None,
            copied: false,
            error: None,
            cancel: CancellationToken::new(),
            tasks: Vec::new(),
            focus: cx.focus_handle(),
            _server_changed: changed,
        };
        if known {
            this.start(cx);
        }
        this
    }

    pub fn server_input(&self) -> &Entity<InputState> {
        &self.server
    }

    pub fn client_id_input(&self) -> &Entity<InputState> {
        &self.client_id
    }

    /// The code to type, once the server has given one.
    pub fn code(&self) -> Option<&PendingSignIn> {
        self.code.as_ref()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Gets a code and waits until it has been entered.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        let server = self.server.read(cx).value().trim().to_owned();
        let client_id = self.client_id.read(cx).value().trim().to_owned();
        self.cancel.cancel();
        self.cancel = CancellationToken::new();
        (self.busy, self.error, self.code, self.copied) = (true, None, None, false);
        let (cancel, mine) = (self.cancel.clone(), self.cancel.clone());
        let (send, mut codes) = futures::channel::mpsc::unbounded::<PendingSignIn>();
        let task = self.backend.call(cx, move |host, _| async move {
            let github = host.github.clone();
            ide_host::ops::blocking(move || {
                let pending = github.begin(&server, &client_id)?;
                send.unbounded_send(pending.clone()).ok();
                github.finish(&pending, &cancel)
            })
            .await
        });
        self.tasks = vec![cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            if let Some(code) = codes.next().await {
                this.update(cx, |this, cx| {
                    this.code = Some(code);
                    cx.notify();
                })
                .ok();
            }
            let result = task.await;
            this.update(cx, |this, cx| {
                if mine.is_cancelled() {
                    return;
                }
                (this.busy, this.code) = (false, None);
                match result {
                    Ok((account, kept)) => cx.emit(SignInEvent::SignedIn(account, kept)),
                    Err(e) => {
                        this.error = Some(e.message);
                        this.form = true;
                    }
                }
                cx.notify();
            })
            .ok();
        })];
        cx.notify();
    }

    /// Stops waiting for the code and goes back.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.cancel.cancel();
        cx.emit(SignInEvent::Closed);
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(code) = &self.code {
            cx.write_to_clipboard(ClipboardItem::new_string(code.user_code().to_owned()));
            self.copied = true;
            cx.notify();
        }
    }

    fn form(&self, cx: &App) -> Div {
        let p = *theme::palette(cx);
        let row = |label: &'static str, field: &Entity<InputState>| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(px(110.)).text_color(p.fg_secondary).child(locale::text(label)))
                .child(div().flex_1().child(Input::new(field)))
        };
        let hint = "The client ID of an OAuth App on this server, with the device flow enabled. It is public, and no \
                    client secret is needed.";
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(row("Server URL", &self.server))
            .child(row("Client ID", &self.client_id))
            .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(locale::text(hint)))
    }

    fn waiting(&self, code: &PendingSignIn, cx: &mut Context<Self>) -> Div {
        let p = *theme::palette(cx);
        let small = |text: String| div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(text);
        let page = code.page().to_owned();
        let asks = "OpenIDEA asks for your repositories with their pull requests, issues and Actions (repo, workflow), \
                    and for your organizations and teams (read:org).";
        let warning = "Enter only a code that you see here. Never enter one that somebody has sent you: it would sign \
                       them in as you.";
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(locale::message("Enter this code on {host}:", "host", code.host()))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .debug_selector(|| "github-user-code".to_owned())
                            .font_family(theme::code_font().0)
                            .text_size(metrics::fs_title())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_strong)
                            .child(code.user_code().to_owned()),
                    )
                    .child(
                        Button::new("github-copy-code")
                            .label(locale::text(if self.copied { "Copied" } else { "Copy" }))
                            .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
                    )
                    .child(
                        Button::new("github-open-page")
                            .primary()
                            .label(locale::text("Copy and Open Page"))
                            .tooltip(page.clone())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.copy(cx);
                                cx.open_url(&page);
                            })),
                    ),
            )
            .child(small(code.page().to_owned()))
            .child(small(locale::text(asks).into()))
            .child(div().text_size(metrics::fs_small()).text_color(p.warning).child(locale::text(warning)))
            .child(small(locale::text("Waiting for the code to be entered\u{2026}").into()))
    }
}

impl Drop for SignIn {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Focusable for SignIn {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SignIn {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let body = match self.code.clone() {
            Some(code) => self.waiting(&code, cx),
            None if self.form => self.form(cx),
            None => div().text_color(p.fg_muted).child(locale::text("Asking GitHub for a code\u{2026}")),
        };
        div()
            .debug_selector(|| "github-sign-in".to_owned())
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .gap_3()
            .child(body)
            .children(
                self.error
                    .clone()
                    .map(|e| div().debug_selector(|| "github-sign-in-error".to_owned()).text_color(p.danger).child(e)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("github-sign-in-back")
                            .label(locale::text(if self.busy { "Cancel" } else { "Back" }))
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                    )
                    .when(self.form && self.code.is_none(), |d| {
                        d.child(
                            Button::new("github-sign-in-run")
                                .primary()
                                .label(locale::text("Log In"))
                                .loading(self.busy)
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                        )
                    }),
            )
    }
}
