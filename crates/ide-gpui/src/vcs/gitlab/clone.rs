//! Git › GitLab › Clone from GitLab: the projects of an account (member of, owned or starred,
//! groups included), searched on the server; the selected one is cloned over HTTPS with the
//! account's token (for that clone only, nothing is written to the repository's config) and
//! opened.

use super::{GitLab, ago};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::IndexPath;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::CancellationToken;
use ide_gitlab::{Project, ProjectFilter, ProjectQuery};
use std::path::PathBuf;
use std::time::Duration;

use crate::ui::theme::{self, metrics};

#[derive(Clone)]
pub struct AccountItem(pub(super) String, pub(super) SharedString);

impl SelectItem for AccountItem {
    type Value = String;

    fn title(&self) -> SharedString {
        self.1.clone()
    }

    fn value(&self) -> &String {
        &self.0
    }
}

#[derive(Clone)]
pub struct FilterItem(ProjectFilter, SharedString);

impl SelectItem for FilterItem {
    type Value = ProjectFilter;

    fn title(&self) -> SharedString {
        self.1.clone()
    }

    fn value(&self) -> &ProjectFilter {
        &self.0
    }
}

fn filters() -> Vec<FilterItem> {
    vec![
        FilterItem(ProjectFilter::Member, "Member of".into()),
        FilterItem(ProjectFilter::Owned, "Owned".into()),
        FilterItem(ProjectFilter::Starred, "Starred".into()),
    ]
}

/// Sent when a project was cloned into the folder.
pub struct Cloned(pub PathBuf);

impl EventEmitter<Cloned> for CloneDialog {}

pub struct CloneDialog {
    gitlab: Entity<GitLab>,
    open: bool,
    account: Entity<SelectState<Vec<AccountItem>>>,
    filter: Entity<SelectState<Vec<FilterItem>>>,
    search: Entity<InputState>,
    directory: Entity<InputState>,
    projects: Vec<Project>,
    selected: Option<usize>,
    loading: bool,
    error: Option<String>,
    /// The folder the clone goes into is `parent/<project path>` until the user edits it.
    parent: PathBuf,
    directory_edited: bool,
    cloning: Option<CancellationToken>,
    progress: String,
    generation: u64,
    focus: FocusHandle,
    list: ScrollHandle,
    load: Option<Task<()>>,
    tasks: Vec<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl CloneDialog {
    pub fn new(gitlab: Entity<GitLab>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let account = cx.new(|cx| SelectState::new(Vec::<AccountItem>::new(), None, window, cx));
        let filter = cx.new(|cx| SelectState::new(filters(), Some(IndexPath::new(0)), window, cx));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search projects"));
        let directory = cx.new(|cx| InputState::new(window, cx).placeholder("Folder to clone into"));
        let subscriptions = vec![
            cx.subscribe_in(&account, window, |this, _, _: &SelectEvent<Vec<AccountItem>>, window, cx| {
                this.reload(window, cx)
            }),
            cx.subscribe_in(&filter, window, |this, _, _: &SelectEvent<Vec<FilterItem>>, window, cx| {
                this.reload(window, cx)
            }),
            cx.subscribe_in(&search, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.reload(window, cx),
                InputEvent::PressEnter { .. } => this.clone_selected(cx),
                _ => {}
            }),
            cx.subscribe_in(&directory, window, |this, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.directory_edited = *input.read(cx).value() != *this.default_directory().to_string_lossy();
                }
            }),
            cx.observe_in(&gitlab, window, |this, _, window, cx| this.sync_accounts(window, cx)),
        ];
        Self {
            gitlab,
            open: false,
            account,
            filter,
            search,
            directory,
            projects: Vec::new(),
            selected: None,
            loading: false,
            error: None,
            parent: PathBuf::new(),
            directory_edited: false,
            cloning: None,
            progress: String::new(),
            generation: 0,
            focus: cx.focus_handle(),
            list: ScrollHandle::new(),
            load: None,
            tasks: Vec::new(),
            _subscriptions: subscriptions,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn projects(&self) -> &[Project] {
        &self.projects
    }

    pub fn selected(&self) -> Option<&Project> {
        self.selected.and_then(|i| self.projects.get(i))
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn is_cloning(&self) -> bool {
        self.cloning.is_some()
    }

    pub fn search_input(&self) -> &Entity<InputState> {
        &self.search
    }

    pub fn directory_input(&self) -> &Entity<InputState> {
        &self.directory
    }

    /// Opens the dialog; `parent` is the folder new clones go into (the recent project's parent).
    pub fn open(&mut self, parent: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open = true;
        self.error = None;
        self.progress.clear();
        self.parent = parent;
        self.directory_edited = false;
        self.sync_accounts(window, cx);
        self.search.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = self.cloning.take() {
            cancel.cancel();
        }
        self.open = false;
        cx.notify();
    }

    /// Member of, owned or starred projects.
    pub fn set_filter(&mut self, filter: ProjectFilter, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |s, cx| s.set_selected_value(&filter, window, cx));
        self.reload(window, cx);
    }

    fn account_id(&self, cx: &App) -> Option<String> {
        self.account.read(cx).selected_value().cloned()
    }

    /// Keeps the account choice in step with the account list (the default account first).
    fn sync_accounts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let list = self.gitlab.read(cx).list.clone();
        let items: Vec<AccountItem> =
            list.accounts.iter().map(|a| AccountItem(a.id.clone(), a.label().into())).collect();
        let current = self.account_id(cx).filter(|id| list.get(id).is_some());
        let chosen = current.or(list.default_account.clone()).or_else(|| items.first().map(|a| a.0.clone()));
        let changed = self.account.read(cx).selected_value() != chosen.as_ref();
        self.account.update(cx, |s, cx| {
            s.set_items(items, window, cx);
            if let Some(id) = &chosen {
                s.set_selected_value(id, window, cx);
            }
        });
        if self.open && (changed || self.projects.is_empty()) {
            self.reload(window, cx);
        }
    }

    /// Asks the server for the projects of the account, filter and search.
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        let Some(id) = self.account_id(cx) else {
            self.projects.clear();
            self.selected = None;
            self.loading = false;
            cx.notify();
            return;
        };
        let query = ProjectQuery {
            filter: self.filter.read(cx).selected_value().copied().unwrap_or_default(),
            search: self.search.read(cx).value().trim().to_owned(),
            limit: 100,
        };
        self.loading = true;
        let typed = !query.search.is_empty();
        let gitlab = self.gitlab.clone();
        self.load = Some(cx.spawn_in(window, async move |this, cx| {
            if typed {
                cx.background_executor().timer(Duration::from_millis(250)).await;
            }
            let Ok(task) = cx.update(|_, cx| {
                gitlab.read(cx).with_account(cx, id, move |client, _| async move { client.projects(&query).await })
            }) else {
                return;
            };
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(projects) => {
                        this.error = None;
                        this.projects = projects;
                        this.select(if this.projects.is_empty() { None } else { Some(0) }, window, cx);
                    }
                    Err(e) => {
                        this.projects.clear();
                        this.selected = None;
                        this.error = Some(e.message);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// `parent/<project path>`, when the server's project path is one plain folder name; any
    /// other path (absolute, `..`, nested) is never joined, so the default stays in `parent`.
    fn default_directory(&self) -> PathBuf {
        let name = self.selected().map(|p| p.path.clone()).unwrap_or_default();
        let mut parts = std::path::Path::new(&name).components();
        match (parts.next(), parts.next()) {
            (Some(std::path::Component::Normal(name)), None) => self.parent.join(name),
            _ => self.parent.clone(),
        }
    }

    pub fn select(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = index.filter(|i| *i < self.projects.len());
        if let Some(i) = self.selected {
            self.list.scroll_to_item(i);
        }
        if !self.directory_edited {
            let path = self.default_directory().to_string_lossy().into_owned();
            self.directory.update(cx, |d, cx| d.set_value(path, window, cx));
        }
        cx.notify();
    }

    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.projects.is_empty() {
            return;
        }
        let last = self.projects.len() as isize - 1;
        let next = self.selected.map_or(0, |i| (i as isize + by).clamp(0, last));
        self.select(Some(next as usize), window, cx);
    }

    /// Clones the selected project into the folder and reports [`Cloned`].
    pub fn clone_selected(&mut self, cx: &mut Context<Self>) {
        if self.cloning.is_some() {
            return;
        }
        let (Some(id), Some(project)) = (self.account_id(cx), self.selected().cloned()) else {
            self.error = Some("Select a project to clone".into());
            cx.notify();
            return;
        };
        let dest = PathBuf::from(self.directory.read(cx).value().trim());
        if dest.as_os_str().is_empty() {
            self.error = Some("Enter the folder to clone into".into());
            cx.notify();
            return;
        }
        let cancel = CancellationToken::new();
        self.cloning = Some(cancel.clone());
        self.error = None;
        self.progress = format!("Cloning {}\u{2026}", project.path_with_namespace);
        let (lines, mut output) = futures::channel::mpsc::unbounded::<String>();
        let target = dest.clone();
        let task = self.gitlab.read(cx).backend.call(cx, move |host, _| async move {
            ide_host::gitlab::clone(&host, &id, &project.http_url_to_repo, target, cancel, move |line| {
                lines.unbounded_send(line).ok();
            })
            .await
        });
        self.tasks.push(cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(line) = output.next().await {
                let line = line.trim().to_owned();
                if line.is_empty() {
                    continue;
                }
                if this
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
                this.cloning = None;
                match result {
                    Ok(()) => {
                        this.open = false;
                        this.progress.clear();
                        cx.emit(Cloned(dest));
                    }
                    Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => this.progress.clear(),
                    Err(e) => {
                        this.progress.clear();
                        this.error = Some(e.message);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn cancel_clone(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = self.cloning.take() {
            cancel.cancel();
        }
        cx.notify();
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(parent) = paths.into_iter().next()
            {
                this.update_in(cx, |this, window, cx| {
                    this.parent = parent;
                    this.directory_edited = false;
                    let path = this.default_directory().to_string_lossy().into_owned();
                    this.directory.update(cx, |d, cx| d.set_value(path, window, cx));
                })
                .ok();
            }
        })
        .detach();
    }

    fn project_row(&self, i: usize, project: &Project, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let selected = self.selected == Some(i);
        let detail = [
            project.visibility.clone(),
            project.last_activity_at.as_deref().map(|t| format!("updated {}", ago(Some(t)))),
            project.description.clone().filter(|d| !d.trim().is_empty()),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" \u{b7} ");
        div()
            .id(("gitlab-clone-project", i))
            .debug_selector(move || format!("gitlab-clone-project-{i}"))
            .flex()
            .flex_col()
            .px(px(8.))
            .py(px(4.))
            .rounded(metrics::control_radius())
            .when(selected, |d| d.bg(p.selected))
            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
            .cursor_pointer()
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                this.select(Some(i), window, cx);
                if e.click_count() >= 2 {
                    this.clone_selected(cx);
                }
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(6.))
                    .child(div().text_color(p.fg_strong).child(project.path_with_namespace.clone()))
                    .when(project.archived, |d| d.child(div().text_color(p.fg_muted).child("archived"))),
            )
            .when(!detail.is_empty(), |d| {
                d.child(div().truncate().text_size(metrics::fs_small()).text_color(p.fg_muted).child(detail))
            })
    }
}

impl Focusable for CloneDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for CloneDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }
        let p = *theme::palette(cx);
        let no_accounts = self.gitlab.read(cx).list.accounts.is_empty();
        let rows: Vec<AnyElement> = self
            .projects
            .clone()
            .iter()
            .enumerate()
            .map(|(i, project)| self.project_row(i, project, cx).into_any_element())
            .collect();
        let empty = if no_accounts {
            Some("Add a GitLab account first: Git \u{203a} GitLab \u{203a} Accounts\u{2026}")
        } else if self.loading && rows.is_empty() {
            Some("Loading\u{2026}")
        } else if rows.is_empty() && self.error.is_none() {
            Some("No projects")
        } else {
            None
        };
        let cloning = self.cloning.is_some();
        let can_clone = !cloning && self.selected.is_some();
        let this = cx.entity();
        let close = move |_: &mut Window, cx: &mut App| this.update(cx, |this, cx| this.close(cx));
        crate::ui::dialog::shield(div().id("gitlab-clone-scrim"), close)
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(p.scrim)
            .track_focus(&self.focus)
            .occlude()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| match event.keystroke.key.as_str() {
                "escape" if this.cloning.is_some() => this.cancel_clone(cx),
                "escape" => this.close(cx),
                "up" => this.step(-1, window, cx),
                "down" => this.step(1, window, cx),
                _ => {}
            }))
            .child(
                div()
                    .debug_selector(|| "gitlab-clone".to_owned())
                    .w(px(680.))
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
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(p.fg_strong).child("Clone from GitLab"))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(8.))
                            .child(div().w(px(220.)).child(Select::new(&self.account).placeholder("Account")))
                            .child(div().w(px(130.)).child(Select::new(&self.filter)))
                            .child(div().flex_1().child(Input::new(&self.search).cleanable(true))),
                    )
                    .child(
                        div()
                            .id("gitlab-clone-projects")
                            .debug_selector(|| "gitlab-clone-projects".to_owned())
                            .h(px(300.))
                            .overflow_y_scroll()
                            .track_scroll(&self.list)
                            .border_1()
                            .border_color(p.border_popup)
                            .rounded(metrics::control_radius())
                            .p(px(4.))
                            .children(empty.map(|e| div().p(px(12.)).text_color(p.fg_muted).child(e)))
                            .children(rows),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(div().w(px(70.)).text_color(p.fg_secondary).child("Directory"))
                            .child(div().flex_1().child(Input::new(&self.directory)))
                            .child(
                                Button::new("gitlab-clone-browse")
                                    .label("Browse\u{2026}")
                                    .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
                            ),
                    )
                    .children(self.error.clone().map(|e| {
                        div().debug_selector(|| "gitlab-clone-error".to_owned()).text_color(p.danger).child(e)
                    }))
                    .when(!self.progress.is_empty(), |d| {
                        d.child(
                            div()
                                .debug_selector(|| "gitlab-clone-progress".to_owned())
                                .truncate()
                                .text_size(metrics::fs_small())
                                .text_color(p.fg_muted)
                                .child(self.progress.clone()),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap(px(8.))
                            .child(Button::new("gitlab-clone-cancel").label("Cancel").on_click(cx.listener(
                                |this, _, _, cx| {
                                    if this.cloning.is_some() { this.cancel_clone(cx) } else { this.close(cx) }
                                },
                            )))
                            .child(
                                Button::new("gitlab-clone-run")
                                    .primary()
                                    .label("Clone")
                                    .loading(cloning)
                                    .disabled(!can_clone)
                                    .on_click(cx.listener(|this, _, _, cx| this.clone_selected(cx))),
                            ),
                    ),
            )
            .into_any_element()
    }
}
