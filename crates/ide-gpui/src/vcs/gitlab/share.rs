//! Git › GitLab › Share Project on GitLab: creates a project in the user's namespace or a group
//! with the chosen visibility, adds it as a remote and pushes the current branch. A name the
//! server already has is refused with its message and nothing is pushed.

use super::GitLab;
use super::clone::AccountItem;
use crate::ui::theme::{self, metrics};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::IndexPath;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::*;
use ide_core::CancellationToken;
use ide_gitlab::Namespace;

#[derive(Clone)]
pub struct NamespaceItem(Option<u64>, SharedString);

impl SelectItem for NamespaceItem {
    type Value = Option<u64>;

    fn title(&self) -> SharedString {
        self.1.clone()
    }

    fn value(&self) -> &Option<u64> {
        &self.0
    }
}

#[derive(Clone)]
pub struct VisibilityItem(&'static str, SharedString);

impl SelectItem for VisibilityItem {
    type Value = &'static str;

    fn title(&self) -> SharedString {
        self.1.clone()
    }

    fn value(&self) -> &&'static str {
        &self.0
    }
}

fn visibilities() -> Vec<VisibilityItem> {
    vec![
        VisibilityItem("private", "Private".into()),
        VisibilityItem("internal", "Internal".into()),
        VisibilityItem("public", "Public".into()),
    ]
}

/// Sent when the project was created and pushed: its web page.
pub struct Shared(pub String);

impl EventEmitter<Shared> for ShareDialog {}

pub struct ShareDialog {
    gitlab: Entity<GitLab>,
    open: bool,
    account: Entity<SelectState<Vec<AccountItem>>>,
    namespace: Entity<SelectState<Vec<NamespaceItem>>>,
    visibility: Entity<SelectState<Vec<VisibilityItem>>>,
    name: Entity<InputState>,
    remote: Entity<InputState>,
    description: Entity<InputState>,
    namespaces: Vec<Namespace>,
    /// The account `namespaces` were read for; none while they load or after a failure.
    namespaces_for: Option<String>,
    error: Option<String>,
    progress: String,
    sharing: Option<CancellationToken>,
    generation: u64,
    focus: FocusHandle,
    tasks: Vec<Task<()>>,
    load: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ShareDialog {
    pub fn new(gitlab: Entity<GitLab>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let account = cx.new(|cx| SelectState::new(Vec::<AccountItem>::new(), None, window, cx));
        let namespace = cx.new(|cx| SelectState::new(Vec::<NamespaceItem>::new(), None, window, cx));
        let visibility = cx.new(|cx| SelectState::new(visibilities(), Some(IndexPath::new(0)), window, cx));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Project name"));
        let remote = cx.new(|cx| InputState::new(window, cx).default_value("origin"));
        let description = cx.new(|cx| InputState::new(window, cx).placeholder("Optional"));
        let subscriptions = vec![
            cx.subscribe_in(&account, window, |this, _, _: &SelectEvent<Vec<AccountItem>>, window, cx| {
                this.load_namespaces(window, cx)
            }),
            cx.subscribe_in(&name, window, |this, _, event: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.share(cx);
                }
            }),
        ];
        Self {
            gitlab,
            open: false,
            account,
            namespace,
            visibility,
            name,
            remote,
            description,
            namespaces: Vec::new(),
            namespaces_for: None,
            error: None,
            progress: String::new(),
            sharing: None,
            generation: 0,
            focus: cx.focus_handle(),
            tasks: Vec::new(),
            load: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn is_sharing(&self) -> bool {
        self.sharing.is_some()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn name_input(&self) -> &Entity<InputState> {
        &self.name
    }

    pub fn remote_input(&self) -> &Entity<InputState> {
        &self.remote
    }

    /// The namespaces offered, once the server answered.
    pub fn namespaces(&self) -> &[Namespace] {
        &self.namespaces
    }

    pub fn set_visibility(&mut self, visibility: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.visibility.update(cx, |s, cx| s.set_selected_value(&visibility, window, cx));
    }

    /// Chooses the account to share with, as picking it in the dialog does.
    pub fn set_account(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let id = id.to_owned();
        self.account.update(cx, |s, cx| s.set_selected_value(&id, window, cx));
        self.load_namespaces(window, cx);
    }

    pub fn set_namespace(&mut self, id: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        self.namespace.update(cx, |s, cx| s.set_selected_value(&id, window, cx));
    }

    /// Opens the dialog for the project folder `name`. The remote is `origin`, or `gitlab` when
    /// the repository already has an `origin`.
    pub fn open(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.open = true;
        self.error = None;
        self.progress.clear();
        self.name.update(cx, |i, cx| i.set_value(name, window, cx));
        self.remote.update(cx, |i, cx| i.set_value("origin", window, cx));
        let remotes = self.gitlab.read(cx).backend.call(cx, |host, w| async move {
            Ok(ide_host::ops::vcs::commands::vcs_remotes(&host, &w, None).await.unwrap_or_default())
        });
        self.tasks.push(cx.spawn_in(window, async move |this, cx| {
            let Ok(remotes) = remotes.await else { return };
            if remotes.iter().any(|r| r.name == "origin") {
                this.update_in(cx, |this, window, cx| {
                    this.remote.update(cx, |i, cx| i.set_value("gitlab", window, cx));
                })
                .ok();
            }
        }));
        let list = self.gitlab.read(cx).list.clone();
        let items: Vec<AccountItem> =
            list.accounts.iter().map(|a| AccountItem(a.id.clone(), a.label().into())).collect();
        let chosen = self
            .gitlab
            .read(cx)
            .link
            .as_ref()
            .map(|l| l.account.id.clone())
            .or(list.default_account.clone())
            .or_else(|| items.first().map(|a| a.0.clone()));
        self.account.update(cx, |s, cx| {
            s.set_items(items, window, cx);
            if let Some(id) = &chosen {
                s.set_selected_value(id, window, cx);
            }
        });
        self.load_namespaces(window, cx);
        self.name.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = self.sharing.take() {
            cancel.cancel();
        }
        self.open = false;
        cx.notify();
    }

    fn account_id(&self, cx: &App) -> Option<String> {
        self.account.read(cx).selected_value().cloned()
    }

    /// The user's namespace and the groups the account can create projects in.
    /// The previous account's namespaces are dropped at once: a numeric id of a group on one
    /// server must never be sent to another.
    fn load_namespaces(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.namespaces.clear();
        self.namespaces_for = None;
        self.namespace.update(cx, |s, cx| s.set_items(Vec::new(), window, cx));
        cx.notify();
        let Some(id) = self.account_id(cx) else { return };
        let task =
            self.gitlab.read(cx).with_account(cx, id.clone(), |client, _| async move { client.namespaces().await });
        self.load = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(namespaces) => {
                        let items = namespace_items(&namespaces);
                        let first = items.first().map(|n| n.0);
                        this.namespaces = namespaces;
                        this.namespaces_for = Some(id);
                        this.namespace.update(cx, |s, cx| {
                            s.set_items(items, window, cx);
                            if let Some(first) = first {
                                s.set_selected_value(&first, window, cx);
                            }
                        });
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn share(&mut self, cx: &mut Context<Self>) {
        if self.sharing.is_some() {
            return;
        }
        let Some(account) = self.account_id(cx) else {
            self.error = Some("Add a GitLab account first: Git \u{203a} GitLab \u{203a} Accounts\u{2026}".into());
            cx.notify();
            return;
        };
        if self.namespaces_for.as_ref() != Some(&account) {
            self.error = Some("Wait until the account's namespaces are listed, or pick the account again".into());
            cx.notify();
            return;
        }
        let request = ide_host::gitlab::ShareRequest {
            account,
            namespace_id: self.namespace.read(cx).selected_value().copied().flatten(),
            name: self.name.read(cx).value().trim().to_owned(),
            visibility: self.visibility.read(cx).selected_value().copied().unwrap_or("private").to_owned(),
            description: self.description.read(cx).value().trim().to_owned(),
            remote: self.remote.read(cx).value().trim().to_owned(),
        };
        let cancel = CancellationToken::new();
        self.sharing = Some(cancel.clone());
        self.error = None;
        self.progress = format!("Creating {}\u{2026}", request.name);
        let (lines, mut output) = futures::channel::mpsc::unbounded::<String>();
        let task = self.gitlab.read(cx).backend.call_trusted(cx, move |host, w| async move {
            ide_host::gitlab::share(&host, &w, request, cancel, move |line| {
                lines.unbounded_send(line).ok();
            })
            .await
        });
        self.tasks.push(cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(line) = output.next().await {
                let line = line.trim().to_owned();
                if !line.is_empty()
                    && this
                        .update(cx, |this, cx| {
                            this.progress = line;
                            cx.notify();
                        })
                        .is_err()
                {
                    return;
                }
            }
        }));
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.sharing = None;
                this.progress.clear();
                match result {
                    Ok(project) => {
                        this.open = false;
                        this.gitlab.update(cx, |g, cx| g.reload(cx));
                        cx.emit(Shared(project.web_url));
                    }
                    Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {}
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }
}

fn namespace_items(namespaces: &[Namespace]) -> Vec<NamespaceItem> {
    let mut items: Vec<NamespaceItem> = Vec::new();
    for n in namespaces.iter().filter(|n| n.kind == "user") {
        items.push(NamespaceItem(None, n.full_path.clone().into()));
    }
    for n in namespaces.iter().filter(|n| n.kind != "user") {
        items.push(NamespaceItem(Some(n.id), n.full_path.clone().into()));
    }
    if items.iter().all(|n| n.0.is_some()) {
        items.insert(0, NamespaceItem(None, "Your namespace".into()));
    }
    items
}

impl Focusable for ShareDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ShareDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }
        let p = *theme::palette(cx);
        let row = |label: &'static str, field: AnyElement| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(div().w(px(100.)).text_color(p.fg_secondary).child(label))
                .child(div().flex_1().child(field))
        };
        let sharing = self.sharing.is_some();
        let this = cx.entity();
        let close = move |_: &mut Window, cx: &mut App| this.update(cx, |this, cx| this.close(cx));
        crate::ui::dialog::shield(div().id("gitlab-share-scrim"), close)
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(p.scrim)
            .track_focus(&self.focus)
            .occlude()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close(cx);
                }
            }))
            .child(
                div()
                    .debug_selector(|| "gitlab-share".to_owned())
                    .w(px(520.))
                    .max_w(relative(0.95))
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .rounded(metrics::DIALOG_RADIUS)
                    .border_1()
                    .border_color(p.border_popup)
                    .bg(p.dialog)
                    .text_color(p.fg)
                    .shadow_lg()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_strong)
                            .child("Share Project on GitLab"),
                    )
                    .child(row("Account", Select::new(&self.account).into_any_element()))
                    .child(row("Namespace", Select::new(&self.namespace).into_any_element()))
                    .child(row("Project name", Input::new(&self.name).into_any_element()))
                    .child(row("Visibility", Select::new(&self.visibility).into_any_element()))
                    .child(row("Remote", Input::new(&self.remote).into_any_element()))
                    .child(row("Description", Input::new(&self.description).into_any_element()))
                    .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(
                        "The current branch is pushed and tracks the new remote. A folder without Git gets a repository and an initial commit of its files.",
                    ))
                    .children(self.error.clone().map(|e| {
                        div().debug_selector(|| "gitlab-share-error".to_owned()).text_color(p.danger).child(e)
                    }))
                    .children((!self.progress.is_empty()).then(|| {
                        div()
                            .truncate()
                            .text_size(metrics::fs_small())
                            .text_color(p.fg_muted)
                            .child(self.progress.clone())
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("gitlab-share-cancel")
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                            )
                            .child(if super::without_account(&self.gitlab, cx) {
                                let me = cx.entity();
                                super::accounts_button(move |cx| me.update(cx, |this, cx| this.close(cx)))
                            } else {
                                Button::new("gitlab-share-run")
                                    .primary()
                                    .label("Share")
                                    .loading(sharing)
                                    .disabled(sharing)
                                    .on_click(cx.listener(|this, _, _, cx| this.share(cx)))
                                    .into_any_element()
                            }),
                    ),
            )
            .into_any_element()
    }
}
