//! Making a commit: what goes into it, the checks before it, the questions they raise, and what follows it.

use crate::vcs::git::*;
use std::sync::{Mutex, PoisonError};

impl Git {
    /// Why Commit is disabled, if it is.
    pub fn commit_block(&self, message: &str, amend: bool) -> Option<&'static str> {
        if self.busy.is_some() {
            Some("Another operation is running")
        } else if message.trim().is_empty() {
            Some("Enter a commit message")
        } else if !amend && self.staged().is_empty() {
            Some("Nothing is staged")
        } else {
            None
        }
    }

    /// Why Commit is disabled when `selected` files are ticked in the Commit window.
    pub fn commit_block_for(&self, message: &str, amend: bool, selected: usize) -> Option<&'static str> {
        if self.busy.is_some() {
            Some("Another operation is running")
        } else if message.trim().is_empty() {
            Some("Enter a commit message")
        } else if !amend && selected == 0 && !self.merging() {
            Some("Nothing is selected")
        } else {
            None
        }
    }

    pub fn commit(&mut self, message: String, amend: bool, cx: &mut Context<Self>) {
        self.commit_with(CommitRequest { message, amend, ..Default::default() }, cx);
    }

    /// Commits what the request names: with `include` only the ticked files (unstaged ones are taken
    /// with their working tree content, staged ones that are not ticked stay staged), else the index.
    pub fn commit_with(&mut self, request: CommitRequest, cx: &mut Context<Self>) {
        let selected = request.include.as_ref().map_or_else(|| self.staged().len(), Vec::len);
        if self.commit_block_for(&request.message, request.amend, selected).is_some() {
            return;
        }
        self.after_saving(move |this, cx| this.do_commit(request, cx), cx);
    }

    /// A staging-area commit has no inclusion list. Its checks must inspect the index too, including
    /// for a file whose working copy has changed since it was staged.
    fn commit_paths_for_checks(&self, request: &CommitRequest) -> Option<Vec<PathBuf>> {
        request
            .include
            .clone()
            .or_else(|| (!self.merging()).then(|| self.staged().into_iter().map(|c| c.path.0.clone()).collect()))
    }

    /// Commits like [`Self::commit_with`]; when Settings › Version Control › Git warns about large
    /// files and ticked files are over the limit, asks first.
    pub fn commit_checked(&mut self, request: CommitRequest, window: &mut Window, cx: &mut Context<Self>) {
        // Neither the checks nor the commit run there: a question about the checks would offer what cannot work.
        if let Err(e) = self.backend.host.require_trust(&self.backend.window) {
            return self.fail(e.message, cx);
        }
        let settings = self.backend.effective();
        let staged = request.include.is_none();
        let include =
            self.commit_paths_for_checks(&request).filter(|i| settings.vcs.commit.check_todo && !i.is_empty());
        let Some(include) = include else { return self.commit_large_checked(request, window, cx) };
        if self.commit_block_for(&request.message, request.amend, include.len()).is_some() {
            return;
        }
        let patterns = crate::navigate::todo::Pattern::all(&settings.todo);
        let base = if request.amend { "HEAD~1" } else { "HEAD" };
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let mut found = Vec::new();
            for path in include {
                let after = if staged {
                    let Ok(Some(text)) = vcs::vcs_staged_text(&host, &w, path.clone()).await else { continue };
                    text.text
                } else {
                    let Ok(text) = crate::backend::read_text(&host, &path) else { continue };
                    text
                };
                let before = vcs::vcs_file_at(&host, &w, path.clone(), Some(base.into())).await.ok().flatten();
                let items = crate::navigate::todo::new_items(before.as_deref(), &after, &patterns);
                found.extend(items.into_iter().map(|(line, text)| (path.clone(), line, text)));
            }
            Ok(found)
        });
        let key = self.key.clone();
        cx.spawn_in(window, async move |this, cx| {
            let found = task.await;
            this.update_in(cx, |this, window, cx| {
                if !this.still_in(key.as_ref(), cx) {
                    return;
                }
                match found {
                    Ok(found) if found.is_empty() => this.commit_large_checked(request, window, cx),
                    Ok(found) => this.ask_todos(found, request, window, cx),
                    Err(e) => this.ask_unchecked(e.message, Self::commit_large_checked, request, window, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// Commit Checks › Check TODO: the commit adds TODO items; commit anyway or go back to them.
    fn ask_todos(
        &mut self,
        found: Vec<(PathBuf, u32, String)>,
        request: CommitRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut items: Vec<String> = found
            .iter()
            .take(5)
            .map(|(path, line, text)| {
                let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into());
                format!("{name}:{}: {}", line + 1, text.trim())
            })
            .collect();
        if found.len() > 5 {
            items.push(crate::app::locale::message("and {count} more", "count", &(found.len() - 5).to_string()));
        }
        let (git, key) = (cx.entity(), self.key.clone());
        let prompt = Prompt {
            title: if found.len() == 1 {
                crate::app::locale::text("1 TODO item found").to_string()
            } else {
                crate::app::locale::message("{count} TODO items found", "count", &found.len().to_string())
            },
            body: crate::app::locale::message("The changes add:\n{items}", "items", &items.join("\n")),
            input: None,
            choices: vec![
                Choice::new("Commit Anyway", move |_, window, cx| {
                    git.update(cx, |g, cx| {
                        if g.still_in(key.as_ref(), cx) {
                            g.commit_large_checked(request, window, cx);
                        }
                    })
                }),
                Choice::cancel(),
            ],
        };
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        }
    }

    fn commit_large_checked(&mut self, request: CommitRequest, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.backend.effective().vcs.git;
        let staged = request.include.is_none();
        let include = self
            .commit_paths_for_checks(&request)
            .filter(|i| !i.is_empty() && settings.warn_large_files && settings.large_file_mb > 0);
        let Some(include) = include else { return self.commit_plugin_checked(request, window, cx) };
        if self.commit_block_for(&request.message, request.amend, include.len()).is_some() {
            return;
        }
        let limit_mb = settings.large_file_mb;
        let roots = self.root_paths();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            large_files(&host, &w, &roots, include, staged, u64::from(limit_mb) * 1024 * 1024).await
        });
        let key = self.key.clone();
        cx.spawn_in(window, async move |this, cx| {
            let large = task.await;
            this.update_in(cx, |this, window, cx| {
                if !this.still_in(key.as_ref(), cx) {
                    return;
                }
                match large {
                    Ok(large) if large.is_empty() => this.commit_plugin_checked(request, window, cx),
                    Ok(large) => this.ask_large_files(large, limit_mb, request, window, cx),
                    Err(e) => this.ask_unchecked(e.message, Self::commit_plugin_checked, request, window, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// A check of the files failed with `error`: `next` goes on without it when the user wants to commit anyway.
    fn ask_unchecked(
        &mut self,
        error: String,
        next: fn(&mut Self, CommitRequest, &mut Window, &mut Context<Self>),
        request: CommitRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (git, key) = (cx.entity(), self.key.clone());
        let prompt = Prompt {
            title: crate::app::locale::text("The files could not be checked").to_string(),
            body: error,
            input: None,
            choices: vec![
                Choice::new("Commit Anyway", move |_, window, cx| {
                    git.update(cx, |g, cx| {
                        if g.still_in(key.as_ref(), cx) {
                            next(g, request, window, cx);
                        }
                    })
                }),
                Choice::cancel(),
            ],
        };
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        }
    }

    fn ask_large_files(
        &mut self,
        large: Vec<ide_vcs::LargeCommitFile>,
        limit_mb: u32,
        request: CommitRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mb = |size: u64| size as f64 / (1024.0 * 1024.0);
        let mut names: Vec<String> = large
            .iter()
            .take(5)
            .map(|f| {
                let name =
                    f.path.0.file_name().map_or_else(|| f.path.0.display().to_string(), |n| n.to_string_lossy().into());
                format!("{name} ({:.1} MB)", mb(f.size))
            })
            .collect();
        if large.len() > 5 {
            names.push(crate::app::locale::message("and {count} more", "count", &(large.len() - 5).to_string()));
        }
        let (git, key) = (cx.entity(), self.key.clone());
        let prompt = Prompt {
            title: if large.len() == 1 {
                crate::app::locale::text("Commit a large file?").to_string()
            } else {
                crate::app::locale::message("Commit {count} large files?", "count", &large.len().to_string())
            },
            body: crate::app::locale::messages(
                "Larger than {limit} MB: {files}.",
                &[("limit", &limit_mb.to_string()), ("files", &names.join(", "))],
            ),
            input: None,
            choices: vec![
                Choice::new("Commit Anyway", move |_, window, cx| {
                    git.update(cx, |g, cx| {
                        if g.still_in(key.as_ref(), cx) {
                            g.commit_plugin_checked(request, window, cx);
                        }
                    })
                }),
                Choice::cancel(),
            ],
        };
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        }
    }

    /// What committing `request` would commit, per repository, for the plugins that work on it.
    pub(crate) fn commit_selection(
        &self,
        request: CommitRequest,
        revision: u64,
        cx: &App,
    ) -> Task<IdeResult<CommitSelection>> {
        let (roots, merging) = (self.root_paths(), self.merging());
        self.backend.call_trusted(cx, move |host, w| async move {
            let options = request.options();
            let planned = commit_plan(&host, &w, &roots, request.include, options, merging).await;
            let planned = match planned {
                Err(e) if e.kind == ErrorKind::Unavailable && e.message == NOTHING_SELECTED => Vec::new(),
                planned => planned?,
            };
            let repositories = planned.into_iter().filter_map(|(root, options)| {
                let root = root.or_else(|| roots.first().cloned())?;
                Some(CommitSelectionRepo { root: ide_core::IpcPath(root), options })
            });
            let repositories = repositories.collect();
            Ok(CommitSelection { revision, message: request.message, amend: request.amend, repositories })
        })
    }

    /// Commits like [`Self::commit_with`] once the before-commit checks of the plugins have found nothing.
    fn commit_plugin_checked(&mut self, request: CommitRequest, window: &mut Window, cx: &mut Context<Self>) {
        let checks = crate::plugins::commit::enabled_checks(&self.backend, cx);
        let selected = request.include.as_ref().map_or_else(|| self.staged().len(), Vec::len);
        if checks.is_empty() || self.commit_block_for(&request.message, request.amend, selected).is_some() {
            return self.commit_with(request, cx);
        }
        let window = window.window_handle();
        self.after_saving(
            move |this, cx| {
                let selection = this.commit_selection(request.clone(), 0, cx);
                let backend = this.backend.clone();
                let id = RequestId::next();
                let task = cx.spawn(async move |_, cx| {
                    let selection = selection.await?;
                    cx.update(|cx| crate::plugins::commit::check(&backend, selection, checks, id, cx)).await
                });
                this.exec("Checking the commit\u{2026}", task, cx, move |_, results, cx| {
                    let git = cx.entity();
                    cx.defer(move |cx| {
                        let shown = window.update(cx, |_, window, cx| {
                            git.update(cx, |g, cx| g.after_plugin_checks(results, request, window, cx))
                        });
                        shown.ok();
                    });
                });
                this.committing = Some((id, CancellationToken::new()));
            },
            cx,
        );
    }

    fn after_plugin_checks(
        &mut self,
        results: Vec<PluginCommitCheckResult>,
        request: CommitRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (mut found, first) = crate::plugins::commit::problems(&results);
        if found.is_empty() {
            return self.commit_with(request, cx);
        }
        let count = found.len();
        if count > 5 {
            found.truncate(5);
            found.push(crate::app::locale::message("and {count} more", "count", &(count - 5).to_string()));
        }
        let (git, key) = (cx.entity(), self.key.clone());
        let mut choices = vec![Choice::new("Commit Anyway", move |_, _, cx| {
            git.update(cx, |g, cx| {
                if g.still_in(key.as_ref(), cx) {
                    g.commit_with(request, cx);
                }
            });
        })];
        if let Some((path, at)) = first {
            let workspace = self.workspace.clone();
            choices.push(Choice::new("Show Problem", move |_, window, cx| {
                workspace.update(cx, |w, cx| w.open_file(path, Some(at), window, cx)).ok();
            }));
        }
        choices.push(Choice::cancel());
        let title = match count {
            1 => crate::app::locale::text("A commit check found a problem").to_string(),
            n => crate::app::locale::message("Commit checks found {count} problems", "count", &n.to_string()),
        };
        let prompt = Prompt { title, body: found.join("\n"), input: None, choices };
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        }
    }

    fn do_commit(&mut self, request: CommitRequest, cx: &mut Context<Self>) {
        let options = request.options();
        let push = request.push;
        let include = request.include.clone();
        let roots = self.root_paths();
        let merging = self.merging();
        let id = RequestId::next();
        let stop = CancellationToken::new();
        let stopped = stop.clone();
        // The message goes to the history of its project, also when another one is open by then.
        let (key, committed) = (self.key.clone(), request.message.clone());
        let amend = request.amend;
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let planned = commit_plan(&host, &w, &roots, include, options, merging).await?;
            commit_planned(&host, &w, planned, request.message, id, &stop).await
        });
        let task = cx.spawn(async move |this, cx| {
            let commits = task.await?;
            if commits.stopped.is_none() {
                this.update(cx, |this, _| this.remember_for(key.as_deref(), committed)).ok();
            }
            Ok(commits)
        });
        self.exec("Committing\u{2026}", task, cx, move |this, commits, cx| {
            this.hook_output = commits.printed.clone();
            if !commits.made.is_empty() {
                this.log_wanted.then(|| this.reload_log(cx));
            }
            if let Some(stopped) = commits.stopped {
                let mut text = this.stopped_commit_text(amend, &commits.made, &stopped);
                if !commits.local_changes.is_empty() {
                    text = format!("{text}\n\n{}", commits.local_changes);
                }
                return this.fail(text, cx);
            }
            this.before_commit = this.changes.iter().map(|c| c.path.0.clone()).collect();
            cx.emit(GitEvent::Committed);
            if !commits.local_changes.is_empty() {
                this.fail(commits.local_changes, cx);
            }
            if push {
                // An operation clears the text of the one before; this one still says where the changes are.
                let kept = std::mem::take(&mut this.output);
                this.push_committed(commits.made, cx);
                this.output = kept;
            }
        });
        self.committing = Some((id, stopped));
    }

    /// Repositories are committed one after another: the ones before a failure keep their commit, so a failure or a
    /// cancellation says which are done, which one stopped and which were not started.
    fn stopped_commit_text(&self, amend: bool, made: &[Option<PathBuf>], stopped: &StoppedCommit) -> String {
        let cancelled = stopped.error.kind == ErrorKind::Cancelled;
        let title = match (cancelled, made.is_empty(), amend) {
            (true, _, false) => "Commit cancelled",
            (true, _, true) => "Amend commit cancelled",
            (false, true, false) => "Commit failed",
            (false, true, true) => "Amend commit failed",
            (false, false, false) => "Commit partially failed",
            (false, false, true) => "Amend commit partially failed",
        };
        let made: Vec<PathBuf> = made.iter().flatten().cloned().collect();
        let mut lines = vec![crate::app::locale::text(title).to_string()];
        for (text, roots) in [
            ("Stopped in {repositories}.", stopped.at.as_slice()),
            ("Completed in {repositories}.", &made),
            ("Not started in {repositories}.", &stopped.rest),
        ] {
            if !roots.is_empty() {
                lines.push(crate::app::locale::message(text, "repositories", &self.repository_names(roots)));
            }
        }
        if !cancelled {
            lines.push(format!("\n{}", stopped.error.message));
        }
        lines.join("\n")
    }

    /// Whether a commit is being made, which [`Self::cancel_commit`] can stop.
    pub fn committing(&self) -> bool {
        self.committing.is_some()
    }

    /// Stops the commit being made, a hook that never returns included; nothing is committed.
    pub fn cancel_commit(&mut self, cx: &mut Context<Self>) {
        if let Some((id, stop)) = self.committing.take() {
            stop.cancel();
            self.backend.host.cancel_request(id);
            cx.notify();
        }
    }

    /// Commit and Push: pushes every repository a commit went to, submodules before their parents, so the
    /// parent's new pointer never reaches the remote ahead of the submodule commit it names.
    fn push_committed(&mut self, committed: Vec<Option<PathBuf>>, cx: &mut Context<Self>) {
        let primary = self.root_paths().first().cloned();
        if committed.iter().all(|r| r.is_none() || *r == primary) {
            return self.push(cx);
        }
        if self.busy.is_some() {
            return;
        }
        let upstream = self.info.as_ref().and_then(|i| i.upstream.clone());
        let pushed = match upstream.as_deref().and_then(|u| u.split_once('/')) {
            Some((remote, branch)) => PushTarget { remote: remote.to_owned(), branch: branch.to_owned() },
            None => PushTarget { remote: String::new(), branch: self.branch_name().unwrap_or_default().to_owned() },
        };
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            // A repository without a remote does not keep the others from being pushed.
            let mut pushable = Vec::new();
            for root in &committed {
                if !vcs::vcs_remotes(&host, &w, root.clone()).await?.is_empty() {
                    pushable.push(root.clone());
                }
            }
            let committed = if pushable.is_empty() { committed } else { pushable };
            for root in &committed {
                let info = vcs::vcs_branch_info(&host, &w, root.clone()).await?;
                let set_upstream = info.upstream.is_none();
                let op = RemoteOp::Push {
                    force_with_lease: false,
                    set_upstream,
                    tags: None,
                    force: false,
                    no_verify: false,
                };
                let out = Channel::new(|_: String| {});
                vcs::vcs_remote(&host, &w, root.clone(), RequestId::next(), op, out, None).await?;
            }
            Ok(committed.len())
        });
        self.exec("Pushing\u{2026}", task, cx, |this, n, cx| {
            this.done(format!("Pushed {n} {}", if n == 1 { "repository" } else { "repositories" }), cx);
            cx.emit(GitEvent::Pushed(pushed));
        });
    }
}

/// The commits of one Commit, by repository (`None` for the primary one).
pub(in crate::vcs::git) struct Commits {
    made: Vec<Option<PathBuf>>,
    stopped: Option<StoppedCommit>,
    /// What the hooks of the commits printed.
    printed: String,
    /// See [`CommitNotes::local_changes`].
    local_changes: String,
}

/// Collects what successful commits have to say.
#[derive(Clone, Default)]
pub(in crate::vcs::git) struct CommitNotes(Arc<Mutex<Vec<ide_vcs::CommitNote>>>);

impl CommitNotes {
    pub(in crate::vcs::git) fn channel(&self) -> Channel<ide_vcs::CommitNote> {
        let notes = self.0.clone();
        Channel::new(move |note| notes.lock().unwrap_or_else(PoisonError::into_inner).push(note))
    }

    fn texts(&self, text: impl Fn(&ide_vcs::CommitNote) -> Option<String>) -> String {
        let notes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        notes.iter().filter_map(text).collect::<Vec<_>>().join("\n")
    }

    /// What the hooks printed, as plain text.
    pub(in crate::vcs::git) fn printed(&self) -> String {
        self.texts(|note| match note {
            ide_vcs::CommitNote::Hooks(text) => Some(ide_core::output_encoding::strip_ansi(text).trim_end().to_owned()),
            ide_vcs::CommitNote::ChangesNotBack(_) | ide_vcs::CommitNote::ChangesInConflict(_) => None,
        })
    }

    /// What to know of the local changes put aside for a merge; empty when they are back as they were.
    pub(in crate::vcs::git) fn local_changes(&self) -> String {
        self.texts(|note| {
            let (title, text) = match note {
                ide_vcs::CommitNote::ChangesNotBack(why) => {
                    ("Committed, but the local changes put aside for the merge are not back", why)
                }
                ide_vcs::CommitNote::ChangesInConflict(copy) => {
                    ("Committed, and the local changes put aside for the merge are back with conflicts", copy)
                }
                ide_vcs::CommitNote::Hooks(_) => return None,
            };
            Some(format!("{}\n\n{text}", crate::app::locale::text(title)))
        })
    }
}

/// Where a commit in several repositories ended early.
pub(in crate::vcs::git) struct StoppedCommit {
    /// The repository whose commit failed; none when the commit was cancelled between two.
    at: Vec<PathBuf>,
    /// The repositories the commit never reached.
    rest: Vec<PathBuf>,
    error: ide_core::IdeError,
}

/// The repositories to commit in. With no files, an amend goes to the primary repository (`None`); anything
/// else has nothing to commit.
const NOTHING_SELECTED: &str = "Nothing is selected to commit";

pub(in crate::vcs::git) fn commit_targets(
    roots: &[PathBuf],
    files: &[PathBuf],
    message_only: bool,
) -> IdeResult<Vec<(Option<PathBuf>, Vec<PathBuf>)>> {
    let groups = submodules::by_repository(roots, files);
    if !groups.is_empty() {
        return Ok(groups.into_iter().map(|(r, f)| (Some(r), f)).collect());
    }
    if message_only {
        return Ok(vec![(None, Vec::new())]);
    }
    Err(ide_core::IdeError::new(ErrorKind::Unavailable, NOTHING_SELECTED))
}

/// Stages every ticked file that has working tree changes and leaves the unticked staged ones out,
/// with the old name of a staged rename: committing only its deletion would drop the file.
pub(in crate::vcs::git) fn plan_ticked(status: &[FileStatus], include: &[PathBuf], options: &mut CommitOptions) {
    for c in status {
        if include.contains(&c.path.0) {
            if c.unstaged.is_some() {
                options.stage.push(c.path.clone());
            }
        } else if c.staged.is_some() {
            options.exclude.push(c.path.clone());
            let root = c.path.0.ancestors().nth(Path::new(&c.rel_path).components().count());
            if let (Some(root), Some(from)) = (root, &c.renamed_from) {
                options.exclude.push(ide_core::IpcPath(root.join(from)));
            }
        }
    }
}

/// What `commit_with` commits and how.
#[derive(Clone, Default)]
pub struct CommitRequest {
    pub message: String,
    pub amend: bool,
    pub sign_off: bool,
    pub author: Option<String>,
    pub no_hooks: bool,
    /// The ticked files of the Commit window; `None` commits the index as it is.
    pub include: Option<Vec<PathBuf>>,
    /// Push once the commit is made.
    pub push: bool,
}

impl CommitRequest {
    fn options(&self) -> CommitOptions {
        CommitOptions {
            amend: self.amend,
            sign_off: self.sign_off,
            author: self.author.clone().filter(|a| !a.trim().is_empty()),
            run_hooks: !self.no_hooks,
            ..Default::default()
        }
    }
}

/// Makes the planned commits one after another; the first that fails, or a cancellation, ends them. An only commit fails with its own error.
async fn commit_planned(
    host: &ide_host::Host,
    w: &str,
    planned: Vec<(Option<PathBuf>, CommitOptions)>,
    message: String,
    request: RequestId,
    stop: &CancellationToken,
) -> IdeResult<Commits> {
    let roots: Vec<_> = planned.iter().map(|(root, _)| root.clone()).collect();
    let rest = |i: usize| roots[i..].iter().flatten().cloned().collect();
    let mut made = Vec::new();
    let notes = CommitNotes::default();
    for (i, (root, options)) in planned.into_iter().enumerate() {
        if roots.len() > 1 && stop.is_cancelled() {
            let stopped = StoppedCommit { at: Vec::new(), rest: rest(i), error: ide_core::IdeError::cancelled() };
            return Ok(Commits {
                made,
                stopped: Some(stopped),
                printed: notes.printed(),
                local_changes: notes.local_changes(),
            });
        }
        let commit = vcs::vcs_commit(host, w, root.clone(), message.clone(), options, request, notes.channel());
        if let Err(error) = commit.await {
            if roots.len() == 1 {
                return Err(error);
            }
            let stopped = StoppedCommit { at: root.into_iter().collect(), rest: rest(i + 1), error };
            return Ok(Commits {
                made,
                stopped: Some(stopped),
                printed: notes.printed(),
                local_changes: notes.local_changes(),
            });
        }
        made.push(root);
    }
    Ok(Commits { made, stopped: None, printed: notes.printed(), local_changes: notes.local_changes() })
}

/// The commit of each repository that has something to commit, submodules before their parents.
async fn commit_plan(
    host: &ide_host::Host,
    w: &str,
    roots: &[PathBuf],
    include: Option<Vec<PathBuf>>,
    mut options: CommitOptions,
    merging: bool,
) -> IdeResult<Vec<(Option<PathBuf>, CommitOptions)>> {
    if roots.len() <= 1 {
        if let Some(include) = include {
            plan_ticked(&ops::vcs::vcs_status(host, w).await?, &include, &mut options);
        }
        return Ok(vec![(None, options)]);
    }
    let status = ops::vcs::vcs_status(host, w).await?;
    let own = |root: Option<&PathBuf>| -> Vec<FileStatus> {
        status.iter().filter(|c| submodules::owner_of(roots, &c.path.0) == root.or(roots.first())).cloned().collect()
    };
    if merging {
        // The merge state is the primary repository's: its commit takes only that repository's index.
        if let Some(include) = &include {
            plan_ticked(&own(None), include, &mut options);
        }
        return Ok(vec![(None, options)]);
    }
    let files: Vec<PathBuf> = match &include {
        Some(include) => include.clone(),
        None => status.iter().filter(|c| c.staged.is_some()).map(|c| c.path.0.clone()).collect(),
    };
    let mut planned = Vec::new();
    for (root, files) in commit_targets(roots, &files, options.amend)? {
        let mut options = options.clone();
        if include.is_some() {
            plan_ticked(&own(root.as_ref()), &files, &mut options);
        }
        planned.push((root, options));
    }
    Ok(planned)
}

/// The files over `limit` bytes, as each repository would commit them.
async fn large_files(
    host: &ide_host::Host,
    w: &str,
    roots: &[PathBuf],
    include: Vec<PathBuf>,
    staged: bool,
    limit: u64,
) -> IdeResult<Vec<ide_vcs::LargeCommitFile>> {
    let status = ops::vcs::vcs_status(host, w).await?;
    let mut found = Vec::new();
    for (root, files) in commit_targets(roots, &include, false)? {
        let Some(root) = root else { continue };
        let own: Vec<FileStatus> =
            status.iter().filter(|c| submodules::owner_of(roots, &c.path.0) == Some(&root)).cloned().collect();
        let mut options = CommitOptions::default();
        if !staged {
            plan_ticked(&own, &files, &mut options);
        }
        found.extend(vcs::vcs_commit_large_files(host, w, root, files, options, limit, RequestId::next()).await?);
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn nothing_selected_commits_only_a_message_only_commit() {
        let roots: Vec<PathBuf> = ["/p", "/p/lib"].map(PathBuf::from).to_vec();
        assert!(commit_targets(&roots, &[], false).is_err());
        assert_eq!(commit_targets(&roots, &[], true).unwrap(), [(None, Vec::new())]);
        let files = vec![PathBuf::from("/p/lib/x")];
        let targets = commit_targets(&roots, &files, false).unwrap();
        assert_eq!(targets, [(Some(PathBuf::from("/p/lib")), files)]);
    }
}
