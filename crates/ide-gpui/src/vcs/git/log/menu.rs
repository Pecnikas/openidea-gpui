//! The context menus and popups of the log, and what their rows do.

use super::*;

pub(super) enum Menu {
    Branch(Box<Branch>, Point<Pixels>),
    PickedBranches(Point<Pixels>),
    BranchesView(Point<Pixels>),
    Containing(Point<Pixels>),
    Filter(FilterKind, Point<Pixels>),
    Commit(String, Point<Pixels>),
    /// The picked changed files of a commit that still exist in it, and the commit.
    Files(Vec<PathBuf>, String, Point<Pixels>),
    Sort(Point<Pixels>),
    View(Point<Pixels>),
    Column(Col, Point<Pixels>),
}

/// Menu ids of the tag submenus: Delete Tag of tag `i` is `TAG_DELETE + i`, Push to remote `r` is [`tag_push`].
pub(super) const TAG_DELETE: usize = 200;

const TAG_PUSH: usize = 1000;

pub(super) const TAG_REMOTES: usize = 32;

/// Rows from here on are the plugins'.
pub(super) const PLUGIN: usize = 1_000_000;

pub(super) fn tag_push(tag: usize, remote: usize) -> usize {
    TAG_PUSH + tag * TAG_REMOTES + remote
}

impl LogPanel {
    pub fn run_commit(&mut self, id: String, action: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let git = self.git.clone();
        let heads: Vec<String> = {
            let g = git.read(cx);
            g.log
                .iter()
                .find(|c| c.id == id)
                .map(|c| {
                    c.refs
                        .iter()
                        .filter(|r| g.branches.iter().any(|b| !b.remote && !b.current && &b.name == *r))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        };
        match action {
            0 => cx.write_to_clipboard(ClipboardItem::new_string(id)),
            1 => {
                let ids = self.selection_of(&id);
                git.update(cx, |g, cx| g.cherry_pick(ids, cx))
            }
            2 => git.update(cx, |g, cx| g.ask_new_branch(Some(id), window, cx)),
            3 => git.update(cx, |g, cx| g.confirm_reset(id, window, cx)),
            4 => {
                let ids = self.selection_of(&id);
                git.update(cx, |g, cx| g.revert_commits(ids, cx))
            }
            5 => git.update(cx, |g, cx| g.confirm_rebase_onto(id, window, cx)),
            6 | 7 => {
                let target = {
                    let g = git.read(cx);
                    if action == 6 {
                        g.log.iter().find(|c| c.id == id).and_then(|c| c.parents.first().cloned())
                    } else {
                        g.log.iter().find(|c| c.parents.contains(&id)).map(|c| c.id.clone())
                    }
                };
                if let Some(target) = target {
                    if let Some(row) = git.read(cx).log.iter().position(|c| c.id == target) {
                        self.scroll.scroll_to_item(row, ScrollStrategy::Center);
                    }
                    git.update(cx, |g, cx| g.show_commit(target, cx));
                }
            }
            8 => git.update(cx, |g, cx| g.checkout(id, cx)),
            9 => {
                let ids = self.selection_of(&id);
                git.update(cx, |g, cx| g.ask_patch(ids, window, cx))
            }
            10 => git.update(cx, |g, cx| g.ask_new_tag(id, window, cx)),
            11 => {
                let ids = self.selection_of(&id);
                git.update(cx, |g, cx| g.drop_commits(ids, window, cx))
            }
            12 => {
                let ids = self.selection_of(&id);
                git.update(cx, |g, cx| g.squash_commits(ids, window, cx))
            }
            15 => {
                let ids = self.selection_of(&id);
                git.update(cx, |g, cx| g.copy_messages(ids, cx))
            }
            14 => git.update(cx, |g, cx| g.interactive_rebase(id, window, cx)),
            13 => {
                let title = format!("Repository at {}", id.chars().take(8).collect::<String>());
                let browser = cx.new(|cx| RevisionBrowser::new(&git, id.clone(), window, cx));
                self.browser = Some(browser.clone());
                window.open_dialog(cx, move |dialog, _, _| dialog.title(title.clone()).child(browser.clone()));
            }
            n if n >= PLUGIN => {
                let ids = self.selection_of(&id);
                let git = git.read(cx);
                if let Some(entry) = ui::git_menu(ui::GIT_LOG, &git.backend, cx).get(n - PLUGIN) {
                    self.git.clone().update(cx, |g, cx| g.run_plugin_commits(entry, &ids, window, cx));
                }
            }
            n if n >= TAG_PUSH => {
                let (tag, remote) = ((n - TAG_PUSH) / TAG_REMOTES, (n - TAG_PUSH) % TAG_REMOTES);
                let g = git.read(cx);
                let tag = g
                    .log
                    .iter()
                    .find(|c| c.id == id)
                    .and_then(|c| crate::vcs::git::remotes::tags_of(&c.refs).get(tag).cloned());
                let remote = g.remotes.get(remote).map(|r| r.name.clone());
                if let (Some(tag), Some(remote)) = (tag, remote) {
                    git.update(cx, |g, cx| g.push_tag(tag, remote, cx));
                }
            }
            n if n >= TAG_DELETE => {
                let tag = git
                    .read(cx)
                    .log
                    .iter()
                    .find(|c| c.id == id)
                    .and_then(|c| crate::vcs::git::remotes::tags_of(&c.refs).get(n - TAG_DELETE).cloned());
                if let Some(tag) = tag {
                    git.update(cx, |g, cx| g.confirm_delete_tag(tag, window, cx));
                }
            }
            n => {
                if let Some(branch) = heads.get(n - 100) {
                    let branch = branch.clone();
                    git.update(cx, |g, cx| g.checkout(branch, cx));
                }
            }
        }
        cx.notify();
    }

    pub fn commit_menu_labels(&self, id: &str, cx: &App) -> Vec<String> {
        fn labels(rows: &[Row], out: &mut Vec<String>) {
            for row in rows {
                match row {
                    Row::Item { label, .. } => out.push(label.clone()),
                    Row::Sub { rows, .. } => labels(rows, out),
                    Row::Sep => {}
                }
            }
        }
        let mut out = Vec::new();
        labels(&self.commit_rows(id, cx), &mut out);
        out
    }

    pub(super) fn open_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let me = cx.entity().downgrade();
        let close = {
            let me = me.clone();
            move |_: &mut Window, cx: &mut App| {
                me.update(cx, |t, cx| {
                    t.menu = None;
                    cx.notify();
                })
                .ok();
            }
        };
        match self.menu.as_ref()? {
            Menu::Filter(kind, at) => {
                let kind = *kind;
                let mut rows = vec![Row::item(0, "All")];
                let options = self.filter_options(kind, cx);
                let count = options.len();
                rows.extend(
                    options
                        .into_iter()
                        .enumerate()
                        .map(|(i, l)| if kind == FilterKind::Date { Row::item(i + 1, l) } else { Row::data(i + 1, l) }),
                );
                let select = Row::item(count + 1, "Select\u{2026}");
                if kind == FilterKind::Date {
                    rows.extend([Row::Sep, select]);
                } else {
                    rows.splice(1..1, [select, Row::Sep]);
                }
                let pick = move |id| -> ctxpop::Pick {
                    let me = me.clone();
                    Box::new(move |_, window, cx| {
                        me.update(cx, |t, cx| t.pick_filter(kind, id, window, cx)).ok();
                    })
                };
                Some(ctxpop::menu("git-filter-menu", *at, &rows, pick, close, cx).into_any_element())
            }
            Menu::Branch(branch, at) => {
                let rows = self.git.read(cx).branch_rows(branch, cx);
                let branch = branch.as_ref().clone();
                let pick = move |id| -> ctxpop::Pick {
                    let (me, branch) = (me.clone(), branch.clone());
                    Box::new(move |_, window, cx| {
                        me.update(cx, |t, cx| {
                            t.menu = None;
                            t.git.update(cx, |g, cx| g.branch_action(branch.clone(), id, window, cx));
                            cx.notify();
                        })
                        .ok();
                    })
                };
                Some(ctxpop::menu("git-branch-menu", *at, &rows, pick, close, cx).into_any_element())
            }
            Menu::PickedBranches(at) => {
                let pick = move |id| -> ctxpop::Pick {
                    let me = me.clone();
                    Box::new(move |_, window, cx| {
                        me.update(cx, |t, cx| t.run_picked_branches(id, window, cx)).ok();
                    })
                };
                let rows = self.picked_branch_rows(cx);
                Some(ctxpop::menu("git-branches-menu", *at, &rows, pick, close, cx).into_any_element())
            }
            Menu::BranchesView(at) | Menu::Containing(at) => {
                let containing = matches!(self.menu, Some(Menu::Containing(_)));
                let rows = if containing {
                    vec![
                        Row::item(0, "Sort Alphabetically").active(!self.view.containing_by_date),
                        Row::item(1, "Sort by Last Commit").active(self.view.containing_by_date),
                    ]
                } else {
                    vec![
                        Row::item(2, "Group by Directory").active(self.view.group_by_directory),
                        Row::item(3, "Filter by Branch on Single Click").active(self.view.click_filters),
                    ]
                };
                let pick = move |id| -> ctxpop::Pick {
                    let me = me.clone();
                    Box::new(move |_, _, cx| {
                        me.update(cx, |t, cx| {
                            t.menu = None;
                            t.set_view(
                                |v| match id {
                                    0 | 1 => v.containing_by_date = id == 1,
                                    2 => v.group_by_directory = !v.group_by_directory,
                                    _ => v.click_filters = !v.click_filters,
                                },
                                cx,
                            )
                        })
                        .ok();
                    })
                };
                Some(ctxpop::menu("git-log-options", *at, &rows, pick, close, cx).into_any_element())
            }
            Menu::Sort(at) => {
                let f = self.git.read(cx).filter.clone();
                let rows = vec![
                    Row::item(0, "By Commit Date").active(f.order == LogOrder::Date),
                    Row::item(1, "Topologically").active(f.order == LogOrder::Topo),
                    Row::item(2, "Incoming Commits First").active(f.order == LogOrder::Standard),
                    Row::Sep,
                    Row::item(3, "First Parent").active(f.first_parent),
                    Row::item(4, "No Merges").active(f.no_merges),
                ];
                let pick = move |id| -> ctxpop::Pick {
                    let me = me.clone();
                    Box::new(move |_, _, cx| {
                        me.update(cx, |t, cx| t.pick_sort(id, cx)).ok();
                    })
                };
                Some(ctxpop::menu("git-sort-menu", *at, &rows, pick, close, cx).into_any_element())
            }
            Menu::View(at) => {
                let rows = vec![
                    Row::item(0, "Author").active(self.show_author),
                    Row::item(1, "Date").active(self.show_date),
                    Row::item(3, "Hash").active(self.show_hash),
                    Row::item(4, "Signature").active(self.show_signature),
                    Row::item(5, "GitHub Commit Checks").active(self.show_checks),
                    Row::item(6, "GitLab Pipelines").active(self.show_pipelines),
                    Row::Sep,
                    Row::item(2, "Not Cherry-Picked Commits").active(self.cherry_on),
                ];
                let pick = move |id| -> ctxpop::Pick {
                    let me = me.clone();
                    Box::new(move |_, _, cx| {
                        me.update(cx, |t, cx| t.pick_view(id, cx)).ok();
                    })
                };
                Some(ctxpop::menu("git-view-menu", *at, &rows, pick, close, cx).into_any_element())
            }
            Menu::Column(col, at) => {
                let col = *col;
                let shown = self.shown();
                let rows = vec![
                    Row::item(0, "Move Left").when(shown.first() != Some(&col)),
                    Row::item(1, "Move Right").when(shown.last() != Some(&col)),
                    Row::item(2, "Reset Width"),
                    Row::Sep,
                    Row::item(3, "Hide Column"),
                ];
                let pick = move |id| -> ctxpop::Pick {
                    let me = me.clone();
                    Box::new(move |_, _, cx| {
                        me.update(cx, |t, cx| t.pick_column(col, id, cx)).ok();
                    })
                };
                Some(ctxpop::menu("git-column-menu", *at, &rows, pick, close, cx).into_any_element())
            }
            Menu::Files(files, commit, at) => {
                let entries = ui::changes_menu(ui::LOG_CHANGES, files, &self.git.read(cx).backend, cx);
                let mut rows = ui::rows(&entries, 0);
                let servers = self.upload_servers(files, cx);
                rows.extend(servers.iter().enumerate().map(|(i, server)| {
                    Row::data(UPLOAD + i, crate::app::locale::message("Upload to {server}", "server", &server.name))
                }));
                let (files, commit, workspace) = (files.clone(), commit.clone(), self.workspace.clone());
                let pick = move |id: usize| -> ctxpop::Pick {
                    if let Some(server) = id.checked_sub(UPLOAD).and_then(|i| servers.get(i)).cloned() {
                        let (me, files, commit, workspace) =
                            (me.clone(), files.clone(), commit.clone(), workspace.clone());
                        return Box::new(move |_, window, cx| {
                            me.update(cx, |t, cx| {
                                t.menu = None;
                                cx.notify();
                            })
                            .ok();
                            let (server, files, commit) = (server.clone(), files.clone(), commit.clone());
                            workspace.update(cx, |w, cx| w.upload_to(server, files, Some(commit), window, cx)).ok();
                        });
                    }
                    let (me, run) = (me.clone(), entries[id].action(None, &files));
                    Box::new(move |_, window, cx| {
                        me.update(cx, |t, cx| {
                            t.menu = None;
                            cx.notify();
                        })
                        .ok();
                        window.dispatch_action(run.boxed_clone(), cx);
                    })
                };
                Some(ctxpop::menu("git-files-menu", *at, &rows, pick, close, cx).into_any_element())
            }
            Menu::Commit(commit, at) => {
                let rows = self.commit_rows(commit, cx);
                let commit = commit.clone();
                let pick = move |id| -> ctxpop::Pick {
                    let (me, commit) = (me.clone(), commit.clone());
                    Box::new(move |_, window, cx| {
                        me.update(cx, |t, cx| t.run_commit(commit.clone(), id, window, cx)).ok();
                    })
                };
                Some(ctxpop::menu("git-commit-menu", *at, &rows, pick, close, cx).into_any_element())
            }
        }
    }
}
