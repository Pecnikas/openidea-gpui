//! The Merge Requests tool window: the merge requests of the project's GitLab project, filtered
//! by state, author, reviewer and labels and searched on the server; the selected one's
//! description, approvals, pipeline, changed files and commits, and a checkout of its branch.

use super::review::{Changed, Review};
use super::{GitLab, ago, status_icon, status_label};
use crate::git::Git;
use crate::theme::{self, metrics};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::IndexPath;
use gpui_kit::component::Selectable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::CancellationToken;
use ide_gitlab::{Approvals, Commit, Discussion, FileDiff, MergeRequest, MrQuery, MrState};
use std::time::Duration;

#[derive(Clone)]
pub struct StateItem(MrState, SharedString);

impl SelectItem for StateItem {
    type Value = MrState;

    fn title(&self) -> SharedString {
        self.1.clone()
    }

    fn value(&self) -> &MrState {
        &self.0
    }
}

fn states() -> Vec<StateItem> {
    vec![
        StateItem(MrState::Opened, "Open".into()),
        StateItem(MrState::Merged, "Merged".into()),
        StateItem(MrState::Closed, "Closed".into()),
        StateItem(MrState::All, "All".into()),
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Overview,
    Changes,
    Commits,
}

/// Everything the details show about one merge request.
#[derive(Clone, Debug, Default)]
pub struct Details {
    /// The account and project it was read from: actions on it go there or nowhere.
    pub key: ide_host::gitlab::ProjectKey,
    pub mr: MergeRequest,
    pub approvals: Option<Approvals>,
    pub files: Vec<FileDiff>,
    pub commits: Vec<Commit>,
    pub discussions: Vec<Discussion>,
}

impl Details {
    /// Unresolved threads out of resolvable ones.
    pub fn threads(&self) -> (usize, usize) {
        let resolvable: Vec<&Discussion> = self.discussions.iter().filter(|d| d.resolvable()).collect();
        (resolvable.iter().filter(|d| !d.resolved()).count(), resolvable.len())
    }
}

pub struct MrPanel {
    pub(super) gitlab: Entity<GitLab>,
    git: Entity<Git>,
    state: Entity<SelectState<Vec<StateItem>>>,
    search: Entity<InputState>,
    author: Entity<InputState>,
    reviewer: Entity<InputState>,
    label: Entity<InputState>,
    list: Vec<MergeRequest>,
    selected: Option<u64>,
    loading: bool,
    loaded: bool,
    error: Option<String>,
    pub(super) details: Option<Details>,
    review: Option<(Entity<Review>, Subscription)>,
    details_loading: bool,
    pub(super) tab: Tab,
    /// A finished action's message (checked out, approved…), or what went wrong.
    pub(super) status: Option<(bool, String)>,
    pub(super) busy: bool,
    pub(super) merge_form: super::mr_actions::MergeForm,
    generation: u64,
    detail_generation: u64,
    link_key: Option<(String, String)>,
    focus: FocusHandle,
    load: Option<Task<()>>,
    load_details: Option<Task<()>>,
    pub(super) tasks: Vec<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl MrPanel {
    pub fn new(gitlab: Entity<GitLab>, git: Entity<Git>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|cx| SelectState::new(states(), Some(IndexPath::new(0)), window, cx));
        let input = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let search = input("Search", window, cx);
        let author = input("Author", window, cx);
        let reviewer = input("Reviewer", window, cx);
        let label = input("Labels", window, cx);
        let mut subscriptions = vec![
            cx.subscribe_in(&state, window, |this, _, _: &SelectEvent<Vec<StateItem>>, _, cx| this.reload(cx)),
            cx.observe(&gitlab, |this, gitlab, cx| {
                let key = gitlab.read(cx).link.as_ref().map(|l| (l.account.id.clone(), l.project.clone()));
                if key != this.link_key {
                    this.link_key = key;
                    this.list.clear();
                    this.details = None;
                    this.selected = None;
                    this.loaded = false;
                    this.reload(cx);
                }
            }),
        ];
        for field in [&search, &author, &reviewer, &label] {
            subscriptions.push(cx.subscribe_in(field, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change | InputEvent::PressEnter { .. }) {
                    this.reload_typed(cx);
                }
            }));
        }
        let link_key = gitlab.read(cx).link.as_ref().map(|l| (l.account.id.clone(), l.project.clone()));
        let mut this = Self {
            gitlab,
            git,
            state,
            search,
            author,
            reviewer,
            label,
            list: Vec::new(),
            selected: None,
            loading: false,
            loaded: false,
            error: None,
            details: None,
            review: None,
            details_loading: false,
            tab: Tab::Overview,
            status: None,
            busy: false,
            merge_form: Default::default(),
            generation: 0,
            detail_generation: 0,
            link_key,
            focus: cx.focus_handle(),
            load: None,
            load_details: None,
            tasks: Vec::new(),
            _subscriptions: subscriptions,
        };
        this.reload(cx);
        this
    }

    pub fn merge_requests(&self) -> &[MergeRequest] {
        &self.list
    }

    pub fn details(&self) -> Option<&Details> {
        self.details.as_ref()
    }

    pub fn is_loading(&self) -> bool {
        self.loading || self.details_loading
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn status(&self) -> Option<&(bool, String)> {
        self.status.as_ref()
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn tab(&self) -> Tab {
        self.tab
    }

    pub fn author_input(&self) -> &Entity<InputState> {
        &self.author
    }

    pub fn reviewer_input(&self) -> &Entity<InputState> {
        &self.reviewer
    }

    pub fn label_input(&self) -> &Entity<InputState> {
        &self.label
    }

    pub fn search_input(&self) -> &Entity<InputState> {
        &self.search
    }

    pub fn set_state(&mut self, state: MrState, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| s.set_selected_value(&state, window, cx));
        self.reload(cx);
    }

    pub fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        cx.notify();
    }

    fn query(&self, cx: &App) -> MrQuery {
        let text = |i: &Entity<InputState>| i.read(cx).value().trim().to_owned();
        let some = |s: String| (!s.is_empty()).then_some(s);
        MrQuery {
            state: self.state.read(cx).selected_value().copied().unwrap_or_default(),
            author: some(text(&self.author)),
            reviewer: some(text(&self.reviewer)),
            assignee: None,
            labels: text(&self.label).split(',').map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect(),
            search: text(&self.search),
            source_branch: None,
            limit: 100,
        }
    }

    fn reload_typed(&mut self, cx: &mut Context<Self>) {
        self.load_list(true, cx);
    }

    /// Reads the list again with the current filters.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.load_list(false, cx);
    }

    fn load_list(&mut self, typed: bool, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        if self.gitlab.read(cx).link.is_none() {
            self.loading = false;
            cx.notify();
            return;
        }
        let query = self.query(cx);
        self.loading = true;
        let gitlab = self.gitlab.clone();
        self.load = Some(cx.spawn(async move |this, cx| {
            if typed {
                cx.background_executor().timer(Duration::from_millis(300)).await;
            }
            let task = cx.update(|cx| {
                gitlab.read(cx).with_project(cx, move |client, link| async move {
                    client.merge_requests(&link.project, &query).await
                })
            });
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                this.loaded = true;
                match result {
                    Ok(list) => {
                        this.error = None;
                        this.list = list;
                        if this.selected.is_some_and(|iid| !this.list.iter().any(|m| m.iid == iid)) {
                            this.selected = None;
                            this.details = None;
                        }
                    }
                    Err(e) => {
                        this.list.clear();
                        this.error = Some(e.message);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Shows merge request `iid` and reads its details.
    pub fn select(&mut self, iid: u64, cx: &mut Context<Self>) {
        if self.selected != Some(iid) {
            self.details = None;
            self.status = None;
            self.merge_form = Default::default();
        }
        self.selected = Some(iid);
        self.load_details(cx);
    }

    /// Reads the selected merge request's details again (after an action, or Refresh).
    pub fn load_details(&mut self, cx: &mut Context<Self>) {
        let Some(iid) = self.selected else { return };
        self.detail_generation += 1;
        let generation = self.detail_generation;
        self.details_loading = true;
        let task = self.gitlab.read(cx).with_project(cx, move |client, link| async move {
            let p = link.project.as_str();
            let (mr, approvals, files, commits, discussions) = futures::join!(
                client.merge_request(p, iid),
                client.approvals(p, iid),
                client.mr_diffs(p, iid),
                client.mr_commits(p, iid),
                client.mr_discussions(p, iid),
            );
            // Approvals are a paid feature on some servers: their absence is not an error.
            Ok(Details {
                key: link.key(),
                mr: mr?,
                approvals: approvals.ok(),
                files: files?,
                commits: commits?,
                discussions: discussions?,
            })
        });
        self.load_details = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.detail_generation != generation {
                    return;
                }
                this.details_loading = false;
                match result {
                    Ok(details) => {
                        if let Some(row) = this.list.iter_mut().find(|m| m.iid == details.mr.iid) {
                            *row = MergeRequest { head_pipeline: None, diff_refs: None, ..details.mr.clone() };
                        }
                        this.sync_review(&details, cx);
                        this.details = Some(details);
                    }
                    Err(e) => this.status = Some((false, e.message)),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Fetches the merge request's branch and checks it out (through the Git model, which deals
    /// with local changes in the way).
    pub fn checkout(&mut self, cx: &mut Context<Self>) {
        let Some(mr) = self.details.as_ref().map(|d| d.mr.clone()) else { return };
        let from_fork = mr.source_project_id.is_some_and(|id| id != mr.project_id);
        self.busy = true;
        self.status = Some((true, format!("Fetching {}\u{2026}", mr.source_branch)));
        let task = self.gitlab.read(cx).backend.call_trusted(cx, move |host, w| async move {
            ide_host::gitlab::fetch_merge_request(
                &host,
                &w,
                mr.iid,
                &mr.source_branch,
                from_fork,
                CancellationToken::new(),
            )
            .await
        });
        let git = self.git.clone();
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(tracking) => {
                        this.status = Some((true, format!("Checking out {tracking}")));
                        git.update(cx, |g, cx| g.checkout(tracking, cx));
                    }
                    Err(e) => this.status = Some((false, e.message)),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn open_in_browser(&self, cx: &mut App) {
        if let Some(d) = &self.details {
            cx.open_url(&d.mr.web_url);
        }
    }

    fn row(&self, i: usize, mr: &MergeRequest, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let selected = self.selected == Some(mr.iid);
        let iid = mr.iid;
        let who = mr.author.as_ref().map(|a| a.username.clone()).unwrap_or_default();
        let when = ago(mr.updated_at.as_deref());
        let mut line = format!("!{iid} \u{b7} {who}");
        if !when.is_empty() {
            line.push_str(&format!(" \u{b7} {when}"));
        }
        if mr.state != "opened" {
            line.push_str(&format!(" \u{b7} {}", mr.state));
        }
        let labels = mr.labels.clone();
        div()
            .id(("gitlab-mr", i))
            .debug_selector(move || format!("gitlab-mr-{iid}"))
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(8.))
            .py(px(4.))
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .when(selected, |d| d.bg(p.selected))
            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
            .on_click(cx.listener(move |this, _, _, cx| this.select(iid, cx)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(6.))
                    .min_w_0()
                    .when(mr.draft, |d| d.child(tag("Draft", p.fg_muted)))
                    .child(div().truncate().text_color(p.fg_strong).child(mr.title.clone())),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(4.))
                    .items_center()
                    .min_w_0()
                    .child(div().truncate().text_size(metrics::fs_small()).text_color(p.fg_muted).child(line))
                    .children(labels.into_iter().take(4).map(move |l| tag(l, p.info))),
            )
    }

    fn list_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let rows: Vec<AnyElement> =
            self.list.clone().iter().enumerate().map(|(i, m)| self.row(i, m, cx).into_any_element()).collect();
        let empty = if self.loading && rows.is_empty() {
            Some("Loading\u{2026}".to_owned())
        } else if let Some(e) = &self.error {
            Some(e.clone())
        } else if self.loaded && rows.is_empty() {
            Some("No merge requests".to_owned())
        } else {
            None
        };
        div()
            .id("gitlab-mr-list")
            .debug_selector(|| "gitlab-mr-list".to_owned())
            .size_full()
            .overflow_y_scroll()
            .p(px(4.))
            .children(empty.map(|e| {
                let color = if self.error.is_some() { p.danger } else { p.fg_muted };
                div().p(px(8.)).text_color(color).child(e)
            }))
            .children(rows)
            .into_any_element()
    }

    fn filters(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(6.))
            .p(px(6.))
            .child(div().w(px(100.)).child(Select::new(&self.state).small()))
            .child(div().flex_1().min_w(px(120.)).child(Input::new(&self.search).small().cleanable(true)))
            .child(div().w(px(110.)).child(Input::new(&self.author).small().cleanable(true)))
            .child(div().w(px(110.)).child(Input::new(&self.reviewer).small().cleanable(true)))
            .child(div().w(px(110.)).child(Input::new(&self.label).small().cleanable(true)))
            .child(crate::find::icon_button("gitlab-mr-refresh", "refresh", "Refresh".into(), false, cx).on_click(
                cx.listener(|this, _, _, cx| {
                    this.reload(cx);
                    this.load_details(cx);
                }),
            ))
    }

    fn details_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let Some(d) = self.details.clone() else {
            if !self.details_loading
                && self.selected.is_some()
                && let Some((false, error)) = self.status.clone()
            {
                return div()
                    .debug_selector(|| "gitlab-mr-details-error".to_owned())
                    .p(px(12.))
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(8.))
                    .child(div().text_color(p.danger).child(error))
                    .child(
                        div().debug_selector(|| "gitlab-mr-details-retry".to_owned()).child(
                            Button::new("gitlab-mr-details-retry")
                                .small()
                                .label("Retry")
                                .on_click(cx.listener(|this, _, _, cx| this.load_details(cx))),
                        ),
                    )
                    .into_any_element();
            }
            let text = if self.details_loading {
                "Loading\u{2026}"
            } else if self.selected.is_some() {
                ""
            } else {
                "Select a merge request"
            };
            return div().p(px(12.)).text_color(p.fg_muted).child(text).into_any_element();
        };
        let mr = &d.mr;
        let tab_button = |id: &'static str, label: String, tab: Tab, cx: &mut Context<Self>| {
            let on = self.tab == tab;
            Button::new(id)
                .small()
                .ghost()
                .label(label)
                .selected(on)
                .on_click(cx.listener(move |this, _, _, cx| this.set_tab(tab, cx)))
        };
        let (open_threads, threads) = d.threads();
        let body = match self.tab {
            Tab::Overview => self.overview(&d, cx).into_any_element(),
            Tab::Changes => self.changes(&d, cx),
            Tab::Commits => self.commits(&d, cx).into_any_element(),
        };
        div()
            .debug_selector(|| "gitlab-mr-details".to_owned())
            .size_full()
            .flex()
            .flex_col()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .p(px(8.))
                    .border_b_1()
                    .border_color(p.border_popup)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(6.))
                            .items_center()
                            .when(mr.draft, |d| d.child(tag("Draft", p.fg_muted)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.fg_strong)
                                    .child(format!("{} !{}", mr.title, mr.iid)),
                            )
                            .child(tag(status_label(&mr.state), state_color(&mr.state, &p))),
                    )
                    .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(format!(
                        "{} wants to merge {} into {}",
                        mr.author.as_ref().map(|a| a.name.clone()).unwrap_or_default(),
                        mr.source_branch,
                        mr.target_branch
                    )))
                    .child(self.actions(&d, cx))
                    .child(self.review_actions(cx))
                    .children(self.status.clone().map(|(ok, text)| {
                        div()
                            .debug_selector(|| "gitlab-mr-status".to_owned())
                            .text_size(metrics::fs_small())
                            .text_color(if ok { p.fg_muted } else { p.danger })
                            .child(text)
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(2.))
                            .child(tab_button("gitlab-mr-tab-overview", "Overview".into(), Tab::Overview, cx))
                            .child(tab_button(
                                "gitlab-mr-tab-changes",
                                format!(
                                    "Changes {}{}",
                                    d.files.len(),
                                    if threads > 0 {
                                        format!(" \u{b7} {open_threads}/{threads} threads")
                                    } else {
                                        String::new()
                                    }
                                ),
                                Tab::Changes,
                                cx,
                            ))
                            .child(tab_button(
                                "gitlab-mr-tab-commits",
                                format!("Commits {}", d.commits.len()),
                                Tab::Commits,
                                cx,
                            )),
                    ),
            )
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    /// Checkout and Open in Browser; the review actions are under them (`mr_actions.rs`).
    fn actions(&self, d: &Details, cx: &mut Context<Self>) -> Div {
        let busy = self.busy;
        let opened = d.mr.state == "opened";
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(6.))
            .child(
                Button::new("gitlab-mr-checkout")
                    .small()
                    .label("Checkout")
                    .disabled(busy || !opened && d.mr.state != "locked")
                    .on_click(cx.listener(|this, _, _, cx| this.checkout(cx))),
            )
            .child(
                Button::new("gitlab-mr-browser")
                    .small()
                    .ghost()
                    .label("Open in Browser")
                    .on_click(cx.listener(|this, _, _, cx| this.open_in_browser(cx))),
            )
    }

    fn overview(&self, d: &Details, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let mr = &d.mr;
        let pipeline = mr.head_pipeline.as_ref().map(|pl| {
            let (icon, color) = status_icon(&pl.status, &p);
            let url = pl.web_url.clone();
            div()
                .id("gitlab-mr-pipeline")
                .debug_selector(|| "gitlab-mr-pipeline".to_owned())
                .flex()
                .flex_row()
                .gap(px(6.))
                .items_center()
                .cursor_pointer()
                .child(crate::icons::icon_tinted(icon, px(14.), Some(color), cx))
                .child(format!("Pipeline #{} {}", pl.id, status_label(&pl.status).to_lowercase()))
                .on_click(move |_, _, cx| cx.open_url(&url))
        });
        let approvals = d.approvals.as_ref().map(|a| {
            let names: Vec<String> = a.approved_by.iter().map(|b| b.user.name.clone()).collect();
            let mut text = if a.approvals_required > 0 {
                format!(
                    "Approvals: {} of {}",
                    a.approvals_required - a.approvals_left.min(a.approvals_required),
                    a.approvals_required
                )
            } else {
                format!("Approvals: {}", names.len())
            };
            if !names.is_empty() {
                text.push_str(&format!(" \u{b7} approved by {}", names.join(", ")));
            }
            div().debug_selector(|| "gitlab-mr-approvals".to_owned()).child(text)
        });
        let people = |label: &str, users: &[ide_gitlab::User]| {
            (!users.is_empty()).then(|| {
                format!("{label}: {}", users.iter().map(|u| u.username.clone()).collect::<Vec<_>>().join(", "))
            })
        };
        let merge_status = mr.detailed_merge_status.as_deref().map(|s| {
            let text = match s {
                "mergeable" => "Ready to merge".to_owned(),
                "conflict" | "broken_status" => "Has conflicts".to_owned(),
                "ci_must_pass" | "ci_still_running" => "Waiting for the pipeline".to_owned(),
                "not_approved" => "Waiting for approvals".to_owned(),
                "draft_status" => "Draft".to_owned(),
                "discussions_not_resolved" => "Unresolved threads".to_owned(),
                other => status_label(other),
            };
            div().text_color(p.fg_muted).child(text)
        });
        let description =
            mr.description.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| "No description".into());
        div()
            .id("gitlab-mr-overview")
            .size_full()
            .overflow_y_scroll()
            .p(px(8.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(pipeline)
            .children(approvals)
            .children(merge_status)
            .children(
                [people("Assignees", &mr.assignees), people("Reviewers", &mr.reviewers)]
                    .into_iter()
                    .flatten()
                    .map(|t| div().text_color(p.fg_secondary).child(t)),
            )
            .when(!mr.labels.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(4.))
                        .children(mr.labels.iter().map(|l| tag(l.clone(), p.info))),
                )
            })
            .child(
                div()
                    .debug_selector(|| "gitlab-mr-description".to_owned())
                    .mt(px(4.))
                    .whitespace_normal()
                    .child(description),
            )
    }

    /// The changed files (the review diff with threads is `review.rs`).
    pub(super) fn changes(&self, d: &Details, cx: &mut Context<Self>) -> AnyElement {
        match self.review.as_ref().filter(|(r, _)| r.read(cx).iid() == d.mr.iid) {
            Some((review, _)) => review.clone().into_any_element(),
            None => file_list(d, cx).into_any_element(),
        }
    }

    /// The review of the shown merge request: threads, replies and new comments on its diff.
    pub fn review(&self) -> Option<&Entity<Review>> {
        self.review.as_ref().map(|(r, _)| r)
    }

    fn sync_review(&mut self, details: &Details, cx: &mut Context<Self>) {
        let same = |r: &Review| r.iid() == details.mr.iid && r.key() == &details.key;
        if let Some((review, _)) = self.review.as_ref().filter(|(r, _)| same(r.read(cx))) {
            review.update(cx, |r, cx| r.update(details, cx));
            return;
        }
        let gitlab = self.gitlab.clone();
        let review = cx.new(|cx| Review::new(gitlab, details, cx));
        // A comment, reply or resolve changed the threads: read them again.
        let sub = cx.subscribe(&review, |this, _, _: &Changed, cx| this.load_details(cx));
        self.review = Some((review, sub));
    }

    fn commits(&self, d: &Details, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        div()
            .id("gitlab-mr-commits")
            .debug_selector(|| "gitlab-mr-commits".to_owned())
            .size_full()
            .overflow_y_scroll()
            .p(px(4.))
            .children(d.commits.iter().map(|c| {
                let when = ago(c.authored_date.as_deref());
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .px(px(6.))
                    .py(px(2.))
                    .child(div().text_color(p.fg_muted).font_family(theme::CODE_FONT).child(c.short_id.clone()))
                    .child(div().flex_1().min_w_0().truncate().child(c.title.clone()))
                    .child(div().text_color(p.fg_muted).child(format!("{} \u{b7} {when}", c.author_name)))
            }))
    }
}

pub(super) fn file_list(d: &Details, cx: &App) -> impl IntoElement {
    let p = *theme::palette(cx);
    div()
        .id("gitlab-mr-files")
        .debug_selector(|| "gitlab-mr-files".to_owned())
        .size_full()
        .overflow_y_scroll()
        .p(px(4.))
        .children(d.files.iter().map(|f| {
            let (mark, color) = file_mark(f, &p);
            let path =
                if f.renamed_file { format!("{} \u{2192} {}", f.old_path, f.new_path) } else { f.new_path.clone() };
            div()
                .flex()
                .flex_row()
                .gap(px(6.))
                .px(px(6.))
                .py(px(2.))
                .child(div().w(px(12.)).text_color(color).child(mark))
                .child(div().truncate().child(path))
        }))
}

pub(super) fn file_mark(f: &FileDiff, p: &theme::Palette) -> (&'static str, Hsla) {
    if f.new_file {
        ("A", p.success)
    } else if f.deleted_file {
        ("D", p.fg_muted)
    } else if f.renamed_file {
        ("R", p.info)
    } else {
        ("M", p.info)
    }
}

fn state_color(state: &str, p: &theme::Palette) -> Hsla {
    match state {
        "opened" => p.success,
        "merged" => p.info,
        _ => p.fg_muted,
    }
}

pub(super) fn tag(text: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .flex_none()
        .px(px(5.))
        .rounded(px(4.))
        .border_1()
        .border_color(color)
        .text_color(color)
        .text_size(metrics::fs_tiny())
        .child(text.into())
}

impl Focusable for MrPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for MrPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let g = self.gitlab.read(cx);
        if g.link.is_none() {
            let text = if !g.loaded {
                "Loading\u{2026}"
            } else if g.list.accounts.is_empty() {
                "Add a GitLab account to see the merge requests of this project."
            } else {
                "No GitLab account serves this project's remotes."
            };
            return div()
                .debug_selector(|| "gitlab-mr-empty".to_owned())
                .track_focus(&self.focus)
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .text_color(p.fg_muted)
                .child(text)
                .child(
                    Button::new("gitlab-mr-accounts")
                        .small()
                        .label("GitLab Accounts\u{2026}")
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(super::ShowAccounts), cx)),
                )
                .into_any_element();
        }
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_row()
            .child(
                div()
                    .w(relative(0.38))
                    .min_w(px(240.))
                    .h_full()
                    .flex()
                    .flex_col()
                    .border_r_1()
                    .border_color(p.border_popup)
                    .child(self.filters(cx))
                    .child(div().flex_1().min_h_0().child(self.list_view(cx))),
            )
            .child(div().flex_1().min_w_0().h_full().child(self.details_view(cx)))
            .into_any_element()
    }
}
