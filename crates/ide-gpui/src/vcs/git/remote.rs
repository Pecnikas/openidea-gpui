//! Fetch, pull and push, and what a push or an update reports.

use super::*;

/// Where a push went: the remote (empty when the push named none) and the branch on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushTarget {
    pub remote: String,
    pub branch: String,
}

impl Git {
    pub fn fetch(&mut self, cx: &mut Context<Self>) {
        self.remote(
            "Fetching\u{2026}",
            RemoteOp::Fetch { background: false, report: false, skip_remotes: Vec::new() },
            "Fetched from the remotes".into(),
            cx,
        );
    }

    pub fn pull(&mut self, cx: &mut Context<Self>) {
        self.pull_with(false, cx);
    }

    /// Update Project: pull by merge or by rebase.
    pub fn pull_with(&mut self, rebase: bool, cx: &mut Context<Self>) {
        self.after_saving(
            move |this, cx| {
                let op = RemoteOp::Pull { rebase, expected_branch: None };
                this.remote_tracked("Updating\u{2026}", op, true, cx, move |this, received, cx| {
                    this.update_info = received.clone().filter(|(_, n)| *n > 0);
                    this.notify_update(received.map_or(0, |(_, n)| n), rebase, cx);
                    this.update_submodules_after_pull(cx);
                })
            },
            cx,
        );
    }

    pub fn push(&mut self, cx: &mut Context<Self>) {
        let set_upstream = self.info.as_ref().is_some_and(|i| i.upstream.is_none());
        let op = RemoteOp::Push { force_with_lease: false, set_upstream, tags: None, force: false, no_verify: false };
        let ahead = self.info.as_ref().map_or(0, |i| i.ahead as usize);
        let upstream = self.info.as_ref().and_then(|i| i.upstream.clone());
        let pushed = match upstream.as_deref().and_then(|u| u.split_once('/')) {
            Some((remote, branch)) => PushTarget { remote: remote.to_owned(), branch: branch.to_owned() },
            None => PushTarget { remote: String::new(), branch: self.branch_name().unwrap_or_default().to_owned() },
        };
        let to = upstream.unwrap_or_else(|| "the remote".into());
        self.pushed(op, push_notice(ahead, &to), pushed, cx);
    }

    /// What the Push dialog shows: where the branch goes and the commits that go with it.
    pub fn push_plan(&self, cx: &App) -> Task<IdeResult<PushPlan>> {
        let upstream = self.info.as_ref().is_some_and(|i| i.upstream.is_some());
        self.backend.call(cx, move |host, w| async move {
            let target = vcs::vcs_default_push_target(&host, &w, None, None)
                .await?
                .ok_or_else(|| ide_core::IdeError::new(ErrorKind::Unavailable, "No remote is configured to push to"))?;
            let range = if upstream { "@{u}..HEAD" } else { "HEAD" };
            let query =
                LogQuery { range: Some(range.into()), skip: 0, limit: 200, list_only: true, ..Default::default() };
            let commits = vcs::vcs_log(&host, &w, None, query).await?;
            let (remotes, remotes_error) = match vcs::vcs_remotes(&host, &w, None).await {
                Ok(remotes) => (remotes, None),
                Err(e) => (Vec::new(), Some(e.message)),
            };
            let mut remotes: Vec<String> = remotes.into_iter().map(|r| r.name).collect();
            remotes.sort_by_key(|r| *r != target.selection.remote);
            Ok(PushPlan {
                remotes,
                remotes_error,
                remote: target.selection.remote,
                branch: target.selection.branch,
                target: target.selection.target,
                set_upstream: target.set_upstream,
                commits,
                protected: crate::backend::effective_settings(&host, &w).vcs.git.protected_branches,
            })
        })
    }

    /// The commits a push of HEAD to `remote`/`target` sends: those its tracking branch lacks, else all of HEAD.
    pub fn outgoing(&self, remote: String, target: String, cx: &App) -> Task<IdeResult<Vec<Commit>>> {
        self.backend.call(cx, move |host, w| async move {
            let log = |range: String| {
                vcs::vcs_log(
                    &host,
                    &w,
                    None,
                    LogQuery { range: Some(range), skip: 0, limit: 200, list_only: true, ..Default::default() },
                )
            };
            match log(format!("{remote}/{target}..HEAD")).await {
                Ok(commits) => Ok(commits),
                Err(_) => log("HEAD".into()).await,
            }
        })
    }

    pub fn push_with(&mut self, plan: PushPlan, options: PushOptions, cx: &mut Context<Self>) {
        let tags = options.tags;
        let remote = options.remote.filter(|r| *r != plan.remote);
        let target =
            if remote.is_some() { options.target.or_else(|| Some(plan.target.clone())) } else { options.target };
        let pushed = PushTarget {
            remote: remote.clone().unwrap_or_else(|| plan.remote.clone()),
            branch: target.clone().unwrap_or_else(|| plan.target.clone()),
        };
        let (count, to) = (plan.commits.len(), format!("{}/{}", pushed.remote, pushed.branch));
        let op = match target {
            None => RemoteOp::Push {
                force_with_lease: options.force_with_lease,
                set_upstream: plan.set_upstream,
                tags,
                force: false,
                no_verify: options.no_verify,
            },
            Some(target) => RemoteOp::PushSelected {
                selection: PushSelection {
                    branch: plan.branch,
                    revision: None,
                    remote: remote.unwrap_or(plan.remote),
                    target,
                    special_ref: false,
                },
                force_with_lease: options.force_with_lease,
                set_upstream: plan.set_upstream,
                tags,
                no_verify: options.no_verify,
                inspected: None,
            },
        };
        self.pushed(op, push_notice(count, &to), pushed, cx);
    }

    fn notify_update(&self, count: usize, rebase: bool, cx: &mut Context<Self>) {
        let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) else { return };
        if count == 0 {
            return overlay.update(cx, |o, cx| o.notify(Level::Info, "All files are up-to-date", cx));
        }
        let how = if rebase { "rebase" } else { "merge" };
        let git = cx.entity();
        let workspace = self.workspace.clone();
        let view = std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
            git.update(cx, |g, cx| g.show_update_info(cx));
            workspace.update(cx, |w, cx| w.show_tool(crate::shell::workspace::ToolId::Git, cx)).ok();
        });
        let text = format!("Updated by {how}: {count} {}", if count == 1 { "commit" } else { "commits" });
        overlay.update(cx, |o, cx| o.notify_with(Level::Info, text, vec![("View Commits", view)], cx));
    }

    /// Shows `text` as the notice of a finished operation.
    pub(super) fn done(&self, text: String, cx: &mut Context<Self>) {
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.notify(Level::Info, text, cx));
        }
    }

    fn pushed(&mut self, op: RemoteOp, notice: String, target: PushTarget, cx: &mut Context<Self>) {
        self.remote_tracked("Pushing\u{2026}", op, false, cx, move |this, _, cx| {
            this.done(notice, cx);
            cx.emit(GitEvent::Pushed(target));
        });
    }

    pub(super) fn remote(&mut self, label: &str, op: RemoteOp, notice: String, cx: &mut Context<Self>) {
        self.remote_tracked(label, op, false, cx, move |this, _, cx| this.done(notice, cx));
    }

    /// With `track`, `then` gets the commits the operation brought in as `from..to` and their number: `from` is where
    /// the branch met its upstream before the operation (HEAD without an upstream), `to` the upstream tip after it (HEAD without one).
    fn remote_tracked(
        &mut self,
        label: &str,
        op: RemoteOp,
        track: bool,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Option<(String, usize)>, &mut Context<Self>) + 'static,
    ) {
        if self.busy.is_some() {
            return;
        }
        let (tx, mut lines) = futures::channel::mpsc::unbounded::<String>();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let from = if track {
                let head = vcs::vcs_branch_info(&host, &w, None).await?.head_commit;
                match vcs::vcs_merge_base(&host, &w, None, "HEAD".into(), "@{u}".into()).await.ok().flatten() {
                    Some(base) => Some(base),
                    None => head,
                }
            } else {
                None
            };
            let out = Channel::new(move |line: String| {
                tx.unbounded_send(line).ok();
            });
            vcs::vcs_remote(&host, &w, None, RequestId::next(), op, out, None).await?;
            let Some(from) = from else { return Ok(None) };
            // The incoming commits only: up to the upstream, not to the local commits a rebase rewrites.
            let info = vcs::vcs_branch_info(&host, &w, None).await?;
            let tip = match &info.upstream {
                Some(up) => {
                    vcs::vcs_branches(&host, &w, None).await?.into_iter().find(|b| &b.name == up).map(|b| b.commit)
                }
                None => None,
            };
            let Some(to) = tip.filter(|t| !t.is_empty()).or(info.head_commit) else { return Ok(None) };
            let range = format!("{from}..{to}");
            let query =
                LogQuery { range: Some(range.clone()), skip: 0, limit: 0, list_only: true, ..Default::default() };
            let count = vcs::vcs_log(&host, &w, None, query).await.map_or(0, |l| l.len());
            Ok(Some((range, count)))
        });
        self.progress.clear();
        cx.spawn(async move |this, cx| {
            while let Some(line) = lines.next().await {
                this.update(cx, |this, cx| {
                    this.progress = line.trim().to_owned();
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
        self.exec(label, task, cx, move |this, range, cx| then(this, range, cx));
    }

    /// The log of the commits an update brought in (the Update Info tab).
    pub fn show_update_info(&mut self, cx: &mut Context<Self>) {
        let Some((range, _)) = self.update_info.clone() else { return };
        self.compare = None;
        let mut filter = self.filter.clone();
        filter.range = Some(range);
        self.set_filter(filter, cx);
    }

    pub fn end_update_info(&mut self, cx: &mut Context<Self>) {
        self.update_info = None;
        let mut filter = self.filter.clone();
        filter.range = None;
        self.set_filter(filter, cx);
    }
}

/// Where a push goes and what goes with it.
#[derive(Clone)]
pub struct PushPlan {
    /// Why `remotes` is empty although there is one to push to.
    pub remotes_error: Option<String>,
    pub remote: String,
    pub branch: Option<String>,
    pub target: String,
    pub set_upstream: bool,
    pub commits: Vec<Commit>,
    /// Every configured remote, the planned one first.
    pub remotes: Vec<String>,
    /// Settings > Version Control > Git > Protected branches.
    pub protected: String,
}

#[derive(Clone, Default)]
pub struct PushOptions {
    /// Push dialog › Push tags: all of them or those of the current branch (`--follow-tags`).
    pub tags: Option<PushTags>,
    /// A remote other than the planned one.
    pub remote: Option<String>,
    pub no_verify: bool,
    pub force_with_lease: bool,
    /// A branch on the remote other than the planned one.
    pub target: Option<String>,
}

fn push_notice(count: usize, to: &str) -> String {
    match count {
        0 => format!("Pushed to {to}"),
        1 => format!("Pushed 1 commit to {to}"),
        n => format!("Pushed {n} commits to {to}"),
    }
}
