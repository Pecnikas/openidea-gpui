//! The Git tool window at the bottom: branches tree, commit list with its graph, filter bar, details of the selected
//! commit, and the diff of the shown commit or file.

mod branches;
pub(crate) mod checks;
mod commits;
mod details;
mod filters;
pub(super) mod graph;
pub(super) mod history;
pub(super) mod load;
mod menu;
pub(super) mod people;
pub(super) mod rebaseplan;
pub(super) mod revtree;
pub(super) mod rewrite;

use super::ChecksSender;
use super::{Git, GitEvent, LogFilter, RepoState, date, day_range, range_label};
use crate::plugins::ui;
use crate::shell::workspace::Workspace;
use crate::ui::ctxpop::{self, Row};
use crate::ui::icons;
use crate::ui::theme::{self, metrics};
use crate::vcs::difftab::ChainFile;
pub use branches::BRow;
pub use commits::Col;
use commits::ColResize;
use details::{UPLOAD, joined, signature_label};
use filters::FilterKind;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use graph::RefKind;
use ide_host::ops::vcs::commands as vcs;
use ide_vcs::{Branch, ChangeKind, LogOrder};
use menu::{Menu, PLUGIN, TAG_DELETE, TAG_REMOTES, tag_push};
use revtree::RevisionBrowser;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

mod view;
pub use view::CopyFiles;
pub use view::ViewOptions;

actions!(git_log, [FocusLogFilter]);

fn bind_keys(cx: &mut App) {
    struct Bound;
    impl Global for Bound {}
    if !cx.has_global::<Bound>() {
        cx.set_global(Bound);
        cx.bind_keys([KeyBinding::new("ctrl-l", FocusLogFilter, Some("GitLog"))]);
    }
}

pub const ROW: f32 = 26.;

struct PaneCache {
    version: u64,
    collapsed: HashSet<String>,
    group: bool,
    list: Rc<Vec<Branch>>,
    rows: Rc<Vec<BRow>>,
}

pub struct LogPanel {
    git: Entity<Git>,
    workspace: WeakEntity<Workspace>,
    scroll: UniformListScrollHandle,
    text: Entity<InputState>,
    paths: Entity<InputState>,
    paths_open: bool,
    /// Commits picked with cmd/ctrl-click or shift-click next to the one shown.
    picks: Vec<String>,
    /// Branches picked with cmd/ctrl-click in the Branches pane.
    branch_picks: Vec<String>,
    view: ViewOptions,
    chooser: Option<view::Chooser>,
    /// The commit whose containing branches are all shown.
    containing_open: Option<String>,
    file_picks: view::FilePicks,
    files_focus: FocusHandle,
    range_open: bool,
    range_error: Option<&'static str>,
    from: Entity<InputState>,
    to: Entity<InputState>,
    collapsed: HashSet<String>,
    /// The rows of the branches pane, rebuilt when the branches or the folded folders change.
    pane: Option<PaneCache>,
    menu: Option<Menu>,
    author_width: f32,
    date_width: f32,
    hash_width: f32,
    show_hash: bool,
    signature_width: f32,
    show_signature: bool,
    checks_width: f32,
    show_checks: bool,
    /// Check state per commit, asked for the rows on screen; dropped with the log it was read for.
    checks: checks::Cache,
    checks_remotes: Option<Vec<ide_vcs::Remote>>,
    checks_timer: Option<Task<()>>,
    checks_epoch: u64,
    checks_sender: Option<ChecksSender>,
    pipelines_width: f32,
    /// The GitLab Pipelines column; shown only while an account serves a remote of the project.
    show_pipelines: bool,
    gitlab: Option<(Entity<crate::vcs::gitlab::GitLab>, Subscription)>,
    gitlab_linked: bool,
    pipelines: crate::vcs::gitlab::commit_status::CommitPipelines,
    /// Verification code per commit, asked for the rows on screen; dropped with the log it was read for.
    signatures: std::collections::HashMap<String, String>,
    signatures_asked: HashSet<String>,
    signatures_epoch: u64,
    /// The order of the columns right of the subject; hidden ones keep their place.
    order: Vec<Col>,
    resize: Option<ColResize>,
    debounce: Option<Task<()>>,
    users_asked: bool,
    browser: Option<Entity<RevisionBrowser>>,
    show_author: bool,
    show_date: bool,
    /// "Not Cherry-Picked Commits": on, and the ids not yet picked once the host has answered.
    cherry_on: bool,
    cherry: Option<HashSet<String>>,
    cherry_serial: u32,
    worktrees: Entity<super::WorktreesView>,
    _subscriptions: Vec<Subscription>,
}

impl LogPanel {
    pub fn new(
        git: Entity<Git>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        bind_keys(cx);
        let text = cx.new(|cx| InputState::new(window, cx).placeholder("Text or hash"));
        let paths = cx.new(|cx| InputState::new(window, cx).placeholder("Paths, relative to the repository"));
        let from = cx.new(|cx| InputState::new(window, cx).placeholder("From YYYY-MM-DD"));
        let to = cx.new(|cx| InputState::new(window, cx).placeholder("To YYYY-MM-DD"));
        let subscriptions = vec![
            cx.subscribe(&from, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.apply_range(cx);
                }
            }),
            cx.subscribe(&to, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.apply_range(cx);
                }
            }),
            cx.observe(&git, |_, _, cx| cx.notify()),
            cx.subscribe_in(&git, window, |this, _, event: &GitEvent, window, cx| {
                if matches!(event, GitEvent::TextFilterCleared) {
                    this.debounce = None;
                    this.text.update(cx, |t, cx| t.set_value("", window, cx));
                }
            }),
            cx.subscribe(&text, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.debounce = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_millis(300)).await;
                        this.update(cx, |this, cx| this.apply(|f, text, _| f.text = text, cx)).ok();
                    }));
                }
            }),
            cx.subscribe(&paths, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.paths_open = false;
                    this.apply(|f, _, v| f.set_paths((!v.is_empty()).then(|| v.to_owned()).into_iter().collect()), cx);
                }
            }),
        ];
        let worktrees = cx.new(|cx| super::WorktreesView::new(git.clone(), cx));
        let view = ViewOptions::load(git.read(cx));
        Self {
            branch_picks: Vec::new(),
            view,
            chooser: None,
            containing_open: None,
            file_picks: Default::default(),
            files_focus: cx.focus_handle(),
            worktrees,
            git,
            workspace,
            scroll: UniformListScrollHandle::new(),
            text,
            paths,
            paths_open: false,
            picks: Vec::new(),
            range_open: false,
            range_error: None,
            from,
            to,
            collapsed: HashSet::new(),
            pane: None,
            menu: None,
            browser: None,
            show_author: true,
            show_date: true,
            cherry_on: false,
            cherry: None,
            cherry_serial: 0,
            author_width: 130.,
            date_width: 140.,
            hash_width: 72.,
            show_hash: false,
            signature_width: 100.,
            show_signature: false,
            checks_width: 44.,
            show_checks: false,
            checks: Default::default(),
            checks_remotes: None,
            checks_timer: None,
            checks_epoch: 0,
            checks_sender: None,
            pipelines_width: 44.,
            show_pipelines: true,
            gitlab: None,
            gitlab_linked: false,
            pipelines: Default::default(),
            signatures: Default::default(),
            signatures_asked: HashSet::new(),
            signatures_epoch: 0,
            order: vec![Col::Author, Col::Date, Col::Hash, Col::Signature, Col::Checks, Col::Pipelines],
            resize: None,
            debounce: None,
            users_asked: false,
            _subscriptions: subscriptions,
        }
    }

    pub fn text_input(&self) -> &Entity<InputState> {
        &self.text
    }

    pub fn scroll_to_row(&self, row: usize) {
        self.scroll.scroll_to_item(row, ScrollStrategy::Center);
    }

    /// Changes the filters from the field values and reloads the log.
    fn apply(&mut self, edit: impl FnOnce(&mut LogFilter, String, &str), cx: &mut Context<Self>) {
        let text = self.text.read(cx).value().to_string();
        let paths = self.paths.read(cx).value().trim().to_owned();
        let mut filter = self.git.read(cx).filter.clone();
        edit(&mut filter, text, &paths);
        self.git.update(cx, |g, cx| g.set_filter(filter, cx));
    }

    /// Asks for the verification of the commits in `range` that were not asked for yet (one batch, rows on screen only).
    fn ask_signatures(&mut self, range: std::ops::Range<usize>, cx: &mut Context<Self>) {
        if !self.show_signature {
            return;
        }
        let (epoch, ids) = {
            let g = self.git.read(cx);
            (g.graph_epoch, range.filter_map(|i| g.log.get(i)).map(|c| c.id.clone()).collect::<Vec<_>>())
        };
        if self.signatures_epoch != epoch {
            self.signatures.clear();
            self.signatures_asked.clear();
            self.signatures_epoch = epoch;
        }
        let wanted: Vec<String> = ids.into_iter().filter(|id| self.signatures_asked.insert(id.clone())).collect();
        if wanted.is_empty() {
            return;
        }
        let ask = wanted.clone();
        let task = self.git.read(cx).backend.call(cx, move |host, w| async move {
            vcs::vcs_log_details_batch(&host, &w, None, ask, ide_core::RequestId::next()).await
        });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            this.update(cx, |this, cx| {
                if this.signatures_epoch != epoch {
                    return;
                }
                match found {
                    Ok(details) => {
                        this.signatures.extend(wanted.into_iter().zip(details.into_iter().map(|d| d.signature)))
                    }
                    Err(_) => this.signatures.extend(wanted.into_iter().map(|id| (id, "E".to_owned()))),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The window's GitLab side: the Pipelines column is shown while an account serves a remote.
    pub fn set_gitlab(&mut self, gitlab: Entity<crate::vcs::gitlab::GitLab>, cx: &mut Context<Self>) {
        let sub = cx.observe(&gitlab, |this, gitlab, cx| {
            let linked = gitlab.read(cx).link.is_some();
            if linked != this.gitlab_linked {
                this.gitlab_linked = linked;
                this.pipelines = Default::default();
                cx.notify();
            }
        });
        self.gitlab_linked = gitlab.read(cx).link.is_some();
        self.gitlab = Some((gitlab, sub));
        cx.notify();
    }

    /// Whether the GitLab Pipelines column is on screen.
    pub fn shows_pipelines(&self) -> bool {
        self.is_shown(Col::Pipelines)
    }

    pub fn commit_pipeline(&self, sha: &str) -> Option<&ide_gitlab::CommitPipeline> {
        self.pipelines.get(sha)
    }

    /// Asks GitLab for the pipelines of the commits in `range` that have no fresh answer.
    fn ask_pipelines(&mut self, range: std::ops::Range<usize>, cx: &mut Context<Self>) {
        if !self.is_shown(Col::Pipelines) {
            return;
        }
        let Some(gitlab) = self.gitlab.as_ref().map(|(g, _)| g.clone()) else { return };
        let (epoch, ids) = {
            let g = self.git.read(cx);
            (g.graph_epoch, range.filter_map(|i| g.log.get(i)).map(|c| c.id.clone()).collect::<Vec<_>>())
        };
        let wanted = self.pipelines.want(epoch, ids, std::time::Instant::now());
        if wanted.is_empty() {
            return;
        }
        let task = crate::vcs::gitlab::commit_status::fetch(&gitlab, wanted.clone(), cx);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pipelines.finish(epoch, wanted, result, std::time::Instant::now());
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// `text` with its GitLab references (`#12`, `!4`, when an account serves a remote) and its Issue
    /// Navigation matches as links.
    fn linked(&self, id: &'static str, text: String, cx: &App) -> AnyElement {
        let issues = self.git.read(cx).backend().effective().vcs.issue_navigation;
        match &self.gitlab {
            Some((gitlab, _)) => crate::vcs::gitlab::references::linked_text(id, text, gitlab, &issues, cx),
            None => crate::vcs::issuelinks::linked_text(id, text, &issues, cx),
        }
    }

    /// Replaces `gh api` as the way the checks are read.
    pub fn set_checks_sender(&mut self, sender: ChecksSender) {
        self.checks_sender = Some(sender);
    }

    /// Queues the checks of the commits in `range` that have no fresh answer (rows on screen only).
    fn ask_checks(&mut self, range: std::ops::Range<usize>, cx: &mut Context<Self>) {
        if !self.show_checks {
            return;
        }
        let (epoch, ids) = {
            let g = self.git.read(cx);
            (g.graph_epoch, range.filter_map(|i| g.log.get(i)).map(|c| c.id.clone()).collect::<Vec<_>>())
        };
        if self.checks_epoch != epoch {
            self.checks.clear();
            self.checks_remotes = None;
            self.checks_epoch = epoch;
        }
        self.checks.want(ids, std::time::Instant::now());
        self.pump_checks(cx);
    }

    /// Sends the queue after a 40 ms pause, so rows scrolled in together share a request.
    fn pump_checks(&mut self, cx: &mut Context<Self>) {
        if self.checks_timer.is_some() || !self.checks.has_work() {
            return;
        }
        self.checks_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(40)).await;
            this.update(cx, |this, cx| {
                this.checks_timer = None;
                this.send_checks(cx);
            })
            .ok();
        }));
    }

    fn send_checks(&mut self, cx: &mut Context<Self>) {
        let Some(ids) = self.checks.next_batch() else { return };
        let (epoch, sender, cached) = (self.checks_epoch, self.checks_sender.clone(), self.checks_remotes.clone());
        let ask = ids.clone();
        let task = self.git.read(cx).backend.call_trusted(cx, move |host, w| async move {
            let remotes = match cached {
                Some(remotes) => remotes,
                None => vcs::vcs_remotes(&host, &w, None).await.unwrap_or_default(),
            };
            let wanted: Vec<&String> = ask.iter().collect();
            let found = match sender {
                Some(send) => checks::fetch(&remotes, &wanted, &*send),
                None => {
                    let handle = tokio::runtime::Handle::current();
                    let send = |body: String| {
                        let request = ide_github::GhApiRequest {
                            method: "POST".into(),
                            endpoint: "graphql".into(),
                            body: Some(body),
                            paginate: false,
                            // Only remotes there are asked about.
                            host: Some(ide_github::GITHUB_COM.into()),
                        };
                        handle.block_on(ide_host::ops::github::gh_api(&host, &w, None, request))
                    };
                    tokio::task::block_in_place(|| checks::fetch(&remotes, &wanted, &send))
                }
            };
            Ok((remotes, found))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.checks_epoch == epoch {
                    let n = ids.len();
                    let (remotes, found) = match result {
                        Ok((remotes, found)) => (Some(remotes), found),
                        Err(_) => (None, vec![None; n]),
                    };
                    this.checks_remotes = remotes.or(this.checks_remotes.take());
                    this.checks.finish(ids, found, std::time::Instant::now());
                } else {
                    this.checks.release();
                }
                this.pump_checks(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn revision_browser(&self) -> Option<&Entity<RevisionBrowser>> {
        self.browser.as_ref()
    }

    pub fn cherry_unpicked(&self) -> Option<&HashSet<String>> {
        self.cherry.as_ref()
    }

    /// Dims the commits already on the current branch; the source is the branch the log is filtered to.
    pub fn set_cherry(&mut self, on: bool, cx: &mut Context<Self>) {
        self.cherry_on = on;
        self.cherry = None;
        self.cherry_serial += 1;
        if !on {
            return;
        }
        let source = self.git.read(cx).filter.branch.clone().unwrap_or_else(|| "HEAD".into());
        let (serial, request) = (self.cherry_serial, ide_core::RequestId::next());
        let backend = self.git.read(cx).backend.clone();
        let task = backend.call(cx, move |host, w| async move {
            ide_host::ops::vcs::vcs_not_cherry_picked(&host, &w, None, source, "HEAD".into(), request).await
        });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            this.update(cx, |this, cx| {
                if this.cherry_serial != serial {
                    return;
                }
                match found {
                    Ok(ids) => this.cherry = ids.map(|ids| ids.into_iter().collect()),
                    Err(e) => {
                        this.cherry_on = false;
                        this.git.update(cx, |g, cx| g.fail(e.message, cx));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Reloads the status, the branches and the log.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.git.update(cx, |g, cx| {
            g.refresh_roots(cx);
            g.reload_log(cx);
        });
        if self.cherry_on {
            self.set_cherry(true, cx);
        }
    }

    pub fn focus_text(&self, window: &mut Window, cx: &mut App) {
        self.text.update(cx, |i, cx| i.focus(window, cx));
    }
}

impl LogPanel {
    /// The tabs of the Git window once a History was opened: the Log and one tab per History, each closable.
    fn history_tabs(&self, cx: &mut Context<Self>) -> Option<Div> {
        let git = self.git.read(cx);
        let (p, shown, worktrees) = (*theme::palette(cx), git.history_shown, git.worktrees_shown);
        let shown = if worktrees { Some(usize::MAX) } else { shown };
        let tab = |id: String, label: String, on: bool| {
            Button::new(SharedString::from(id.clone())).ghost().small().selected(on).label(label)
        };
        let mut strip = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(28.))
            .border_b_1()
            .border_color(p.border)
            .child(
                div().debug_selector(|| "git-tab-log".to_owned()).child(
                    tab("git-tab-log".into(), "Log".into(), shown.is_none())
                        .on_click(cx.listener(|this, _, _, cx| this.git.update(cx, |g, cx| g.show_log_tab(cx)))),
                ),
            );
        for (i, h) in git.histories.iter().enumerate() {
            let id = format!("git-tab-history-{i}");
            strip = strip.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(
                        div()
                            .debug_selector({
                                let id = id.clone();
                                move || id.clone()
                            })
                            .child(tab(id, h.label(), shown == Some(i)).on_click(cx.listener(
                                move |this, _, _, cx| this.git.update(cx, |g, cx| g.show_history_tab(i, cx)),
                            ))),
                    )
                    .child(
                        div().debug_selector(move || format!("git-tab-close-{i}")).child(
                            Button::new(SharedString::from(format!("git-tab-close-{i}")))
                                .ghost()
                                .small()
                                .label("\u{d7}")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.git.update(cx, |g, cx| g.close_history(i, cx))
                                })),
                        ),
                    ),
            );
        }
        strip = strip.child(
            div().debug_selector(|| "git-tab-worktrees".to_owned()).child(
                tab("git-tab-worktrees".into(), "Worktrees".into(), worktrees)
                    .on_click(cx.listener(|this, _, _, cx| this.git.update(cx, |g, cx| g.show_worktrees(cx)))),
            ),
        );
        Some(strip)
    }

    /// The commits of a History tab: date, author and message; a click opens the diff of the commit.
    fn history_list(&self, i: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let Some(tab) = self.git.read(cx).histories.get(i) else { return div().into_any_element() };
        let note = match (&tab.error, tab.loading, tab.rows.is_empty()) {
            (Some(e), ..) => Some(e.clone()),
            (None, true, _) => Some("Loading\u{2026}".to_owned()),
            (None, false, true) => Some("No commits".to_owned()),
            _ => None,
        };
        let rows: Vec<_> = tab
            .rows
            .iter()
            .enumerate()
            .map(|(k, r)| {
                div()
                    .id(("git-history-row", k))
                    .debug_selector(move || format!("git-history-row-{k}"))
                    .flex_none()
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .cursor_pointer()
                    .text_size(metrics::fs_small())
                    .when(tab.selected == Some(k), |d| d.bg(p.selection))
                    .hover(|d| d.bg(p.toolbar_hover))
                    .child(
                        div()
                            .debug_selector(move || format!("git-history-date-{k}"))
                            .flex_none()
                            .w(metrics::column(120.))
                            .whitespace_nowrap()
                            .text_color(p.fg_muted)
                            .child(crate::vcs::difftab::stamp(r.time_ms)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(metrics::column(140.))
                            .truncate()
                            .text_color(p.fg_muted)
                            .child(r.author.clone()),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(r.summary.clone()))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.git.update(cx, |g, cx| g.select_history_row(i, k, cx))),
                    )
            })
            .collect();
        div()
            .id("git-history-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .children(note.map(|n| div().p_2().text_color(p.fg_muted).child(n)))
            .children(rows)
            .into_any_element()
    }
}

impl Render for LogPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.git.update(cx, |g, cx| {
            g.sync(cx);
            g.ensure_log(cx);
        });
        if !std::mem::replace(&mut self.users_asked, true) {
            self.git.update(cx, |g, cx| g.load_users(cx));
        }
        let (repo, busy) = {
            let g = self.git.read(cx);
            (g.repo, g.busy.is_some())
        };
        let root = div()
            .size_full()
            .flex()
            .flex_col()
            .key_context("GitLog")
            .on_action(cx.listener(|this, _: &FocusLogFilter, window, cx| this.focus_text(window, cx)));
        if repo == RepoState::NotRepo {
            let git = self.git.clone();
            return root
                .p_3()
                .gap_2()
                .child("This project is not a git repository.")
                .child(
                    div().child(
                        Button::new("git-init")
                            .primary()
                            .small()
                            .label("Initialize repository")
                            .disabled(busy)
                            .on_click(move |_, _, cx| git.update(cx, |g, cx| g.init_repository(cx))),
                    ),
                )
                .into_any_element();
        }
        let conflicts = super::ConflictsDialog::conflicted(self.git.read(cx)).len();
        let resolve = (conflicts > 0).then(|| {
            let workspace = self.workspace.clone();
            Button::new("git-resolve-conflicts")
                .primary()
                .small()
                .label(crate::app::locale::message("Resolve Conflicts ({count})", "count", &conflicts.to_string()))
                .on_click(move |_, window, cx| {
                    workspace.update(cx, |w, cx| w.conflicts().update(cx, |d, cx| d.show(window, cx))).ok();
                })
        });
        let menu = self.open_menu(cx);
        let chooser = self.chooser(cx);
        root.children(resolve.map(|button| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_end()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(button)
        }))
        .children(self.history_tabs(cx))
        .child(match self.git.read(cx).history_shown {
            _ if self.git.read(cx).worktrees_shown => self.worktrees.clone().into_any_element(),
            Some(i) => self.history_list(i, cx).into_any_element(),
            None => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_row()
                .child(self.branches(cx))
                .child(div().flex_1().min_w(relative(0.25)).h_full().child(self.commit_list(cx)))
                .child(self.details(cx))
                .into_any_element(),
        })
        .children(menu)
        .children(chooser)
        .into_any_element()
    }
}
