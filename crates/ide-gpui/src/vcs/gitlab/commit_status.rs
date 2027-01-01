//! Pipeline state per commit: the Git Log's "GitLab Pipelines" column (asked in batches by sha for
//! the rows on screen) and the pipeline badge of the current branch in the branch widget.

use super::{GitLab, status_icon, status_label};
use crate::ui::theme::{self, metrics};
use crate::vcs::git::Git;
use gpui_kit::*;
use ide_core::IdeResult;
use ide_gitlab::{CommitPipeline, Pipeline};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// Commits asked in one GraphQL request.
const BATCH: usize = 40;
/// A running pipeline is read again after this long.
const STALE: Duration = Duration::from_secs(20);
/// A failed lookup is retried after this long, doubling per failure up to [`RETRY_MAX`].
const RETRY: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(300);

/// What the Git Log knows about the pipelines of its commits.
#[derive(Default)]
pub struct CommitPipelines {
    epoch: u64,
    found: HashMap<String, (Option<CommitPipeline>, Instant)>,
    asked: HashSet<String>,
    /// Commits whose lookup failed: failures so far and when to ask again.
    failed: HashMap<String, (u32, Instant)>,
}

impl CommitPipelines {
    pub fn get(&self, sha: &str) -> Option<&CommitPipeline> {
        self.found.get(sha).and_then(|(p, _)| p.as_ref())
    }

    /// The commits of `ids` to ask for, marked as asked; the cache is dropped for a new log.
    pub fn want(&mut self, epoch: u64, ids: impl IntoIterator<Item = String>, now: Instant) -> Vec<String> {
        if self.epoch != epoch {
            self.found.clear();
            self.asked.clear();
            self.failed.clear();
            self.epoch = epoch;
        }
        let mut out = Vec::new();
        for id in ids {
            if out.len() == BATCH {
                break;
            }
            if self.asked.contains(&id) || self.failed.get(&id).is_some_and(|(_, retry)| now < *retry) {
                continue;
            }
            let fresh = self.found.get(&id).is_some_and(|(p, at)| {
                !p.as_ref().is_some_and(|p| ide_gitlab::is_active_status(&p.status)) || now - *at < STALE
            });
            if !fresh {
                self.asked.insert(id.clone());
                out.push(id);
            }
        }
        out
    }

    /// Records the answer for `ids`. A failed request (no account, no network) leaves the cells
    /// empty and is asked again later, waiting longer after each failure.
    pub fn finish(
        &mut self,
        epoch: u64,
        ids: Vec<String>,
        result: IdeResult<Vec<Option<CommitPipeline>>>,
        now: Instant,
    ) {
        if self.epoch != epoch {
            return;
        }
        let Ok(answers) = result else {
            for id in ids {
                self.asked.remove(&id);
                let tries = self.failed.get(&id).map_or(0, |(n, _)| *n);
                let wait = RETRY.saturating_mul(1 << tries.min(16)).min(RETRY_MAX);
                self.failed.insert(id, (tries + 1, now + wait));
            }
            return;
        };
        for (i, id) in ids.into_iter().enumerate() {
            self.asked.remove(&id);
            self.failed.remove(&id);
            self.found.insert(id, (answers.get(i).cloned().flatten(), now));
        }
    }
}

/// Reads the pipelines of `shas` in the project's GitLab project.
pub fn fetch(gitlab: &Entity<GitLab>, shas: Vec<String>, cx: &App) -> Task<IdeResult<Vec<Option<CommitPipeline>>>> {
    gitlab
        .read(cx)
        .with_project(cx, move |client, link| async move { client.commit_pipelines(&link.project, &shas).await })
}

/// "build: passed · test: failed".
pub fn stages_tooltip(status: &str, stages: &[(String, String)]) -> String {
    let mut text = format!("Pipeline: {}", status_label(status));
    for (stage, state) in stages {
        text.push_str(&format!("\n{stage}: {}", status_label(state)));
    }
    text
}

/// The column cell of row `i`.
pub fn cell(i: usize, width: f32, pipeline: Option<&CommitPipeline>, cx: &App) -> AnyElement {
    let base = div().w(px(width)).flex_none().flex().items_center();
    let Some(pipeline) = pipeline.cloned() else { return base.into_any_element() };
    let p = theme::palette(cx);
    let (icon, color) = status_icon(&pipeline.status, p);
    let status = pipeline.status.clone();
    base.id(("gitlab-commit-pipeline", i))
        .debug_selector(move || format!("gitlab-commit-pipeline-{i}-{status}"))
        .cursor_pointer()
        .child(crate::ui::icons::icon_tinted(icon, metrics::ICON, Some(color), cx))
        .tooltip(theme::tooltip(stages_tooltip(&pipeline.status, &pipeline.stages)))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            if !pipeline.web_url.is_empty() {
                cx.open_url(&pipeline.web_url);
            }
        })
        .into_any_element()
}

/// The pipeline of the current branch, next to its name in the branch widget.
pub struct PipelineBadge {
    gitlab: Entity<GitLab>,
    git: Entity<Git>,
    /// The branch and commit the shown pipeline was read for.
    read_for: Option<(String, String)>,
    pipeline: Option<Pipeline>,
    task: Option<Task<()>>,
    poll: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl PipelineBadge {
    pub fn new(gitlab: Entity<GitLab>, git: Entity<Git>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe(&git, |this, _, cx| this.sync(false, cx)),
            cx.observe(&gitlab, |this, _, cx| this.sync(true, cx)),
        ];
        let mut this =
            Self { gitlab, git, read_for: None, pipeline: None, task: None, poll: None, _subscriptions: subscriptions };
        this.sync(false, cx);
        this
    }

    pub fn pipeline(&self) -> Option<&Pipeline> {
        self.pipeline.as_ref()
    }

    /// Reads the pipeline again when the branch or its commit changed (or `force`).
    pub fn sync(&mut self, force: bool, cx: &mut Context<Self>) {
        let info = self.git.read(cx).info.clone().unwrap_or_default();
        let key = info.head.clone().zip(info.head_commit.clone());
        if self.gitlab.read(cx).link.is_none() || key.is_none() {
            self.read_for = None;
            if self.pipeline.take().is_some() {
                cx.notify();
            }
            return;
        }
        if !force && key == self.read_for {
            return;
        }
        self.read_for = key.clone();
        let Some((branch, sha)) = key else { return };
        let task = self.gitlab.read(cx).with_project(cx, move |client, link| async move {
            client.pipelines(&link.project, Some(&branch), 1).await
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.read_for.as_ref().map(|(_, s)| s) != Some(&sha) {
                    return;
                }
                // A pipeline of an older commit of the branch is still the branch's latest state.
                this.pipeline = result.ok().and_then(|list| list.into_iter().next());
                this.poll = this.pipeline.as_ref().filter(|p| ide_gitlab::is_active_status(&p.status)).map(|_| {
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(STALE).await;
                        this.update(cx, |this, cx| this.sync(true, cx)).ok();
                    })
                });
                cx.notify();
            })
            .ok();
        }));
    }
}

impl Render for PipelineBadge {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(pipeline) = self.pipeline.clone() else { return div().into_any_element() };
        let p = theme::palette(cx);
        let (icon, color) = status_icon(&pipeline.status, p);
        let status = pipeline.status.clone();
        div()
            .id("gitlab-branch-pipeline")
            .debug_selector(move || format!("gitlab-branch-pipeline-{status}"))
            .flex_none()
            .tooltip(theme::tooltip(format!(
                "Pipeline #{} for {}: {}",
                pipeline.id,
                pipeline.git_ref,
                status_label(&pipeline.status)
            )))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                cx.open_url(&pipeline.web_url);
            })
            .child(crate::ui::icons::icon_tinted(icon, px(12.), Some(color), cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{CommitPipelines, stages_tooltip};
    use ide_gitlab::CommitPipeline;
    use std::time::{Duration, Instant};

    fn pipeline(status: &str) -> CommitPipeline {
        CommitPipeline { status: status.into(), web_url: String::new(), stages: Vec::new() }
    }

    #[test]
    fn commits_are_asked_once_and_running_ones_again_later() {
        let mut cache = CommitPipelines::default();
        let now = Instant::now();
        let ids = || ["a", "b", "c"].map(String::from);
        assert_eq!(cache.want(1, ids(), now), ["a", "b", "c"]);
        assert!(cache.want(1, ids(), now).is_empty(), "in flight");
        cache.finish(1, ids().to_vec(), Ok(vec![Some(pipeline("success")), Some(pipeline("running")), None]), now);
        assert_eq!(cache.get("a").unwrap().status, "success");
        assert!(cache.get("c").is_none());
        assert!(cache.want(1, ids(), now + Duration::from_secs(1)).is_empty());
        assert_eq!(cache.want(1, ids(), now + Duration::from_secs(60)), ["b"]);
        // A new log drops what the old one knew.
        assert_eq!(cache.want(2, ids(), now), ["a", "b", "c"]);
    }

    #[test]
    fn a_failed_request_leaves_the_cells_empty_and_is_retried_later() {
        let mut cache = CommitPipelines::default();
        let now = Instant::now();
        let a = || ["a".to_owned()];
        let asked = cache.want(1, a(), now);
        cache.finish(1, asked, Err(ide_core::IdeError::unavailable("offline")), now);
        assert!(cache.get("a").is_none());
        assert!(cache.want(1, a(), now).is_empty(), "not again at once");
        let later = now + Duration::from_secs(6);
        let asked = cache.want(1, a(), later);
        assert_eq!(asked, ["a"], "asked again once the network may be back");
        cache.finish(1, asked, Err(ide_core::IdeError::unavailable("offline")), later);
        assert!(cache.want(1, a(), later + Duration::from_secs(6)).is_empty(), "the wait doubles");
        let again = later + Duration::from_secs(11);
        let asked = cache.want(1, a(), again);
        cache.finish(1, asked, Ok(vec![Some(pipeline("success"))]), again);
        assert_eq!(cache.get("a").unwrap().status, "success");
    }

    #[test]
    fn the_tooltip_lists_the_stages() {
        let stages = vec![("build".to_owned(), "success".to_owned()), ("test".to_owned(), "failed".to_owned())];
        assert_eq!(stages_tooltip("failed", &stages), "Pipeline: Failed\nbuild: Success\ntest: Failed");
    }
}
