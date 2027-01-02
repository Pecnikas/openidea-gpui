//! Git: the changes list, diff view, commit, branches, remote operations and the log.
//!
//! [`Git`] is the model shared by the Git tool window and the branch widget of the title bar
//! ([`GitBar`]); every backend call goes through it and ends with a refresh. Remote operations run
//! only from an explicit call and never force.

mod branchmenu;
pub(crate) mod commit;
mod diff;
pub(super) mod log;
mod merge;
mod mutate;
mod panel;
mod patch;
mod remote;
mod remotes;
mod share;
mod submodules;
pub mod svn;
mod sync;
mod worktrees;

pub use branchmenu::rows as branch_menu_rows;
pub use commit::hunk::{ShownHunk, lines_of};
pub use commit::shelf::ShelfPanel;
pub use commit::stash::StashPanel;
pub use commit::{
    CommitAndPush, CommitChanges, CommitPanel, CommitTab, CompleteMessage, ReformatMessage, ShowHistory, ToggleAmend,
    TreeRow, build as build_tree,
};
pub use log::checks::{Check, Sender as ChecksSender};
pub use log::graph::{GraphRow, RefKind, lane_color};
pub use log::history::{HistoryRow, HistoryTab};
pub use log::rebaseplan::{PlanRow, RebasePlanDialog, action_name, autosquash};
pub use log::revtree::RevisionBrowser;
pub use log::{CopyFiles, LogPanel};
pub use merge::{ApplyMerge, Comparison, ConflictsDialog, How};
pub use panel::{ExtraAction, GitBar};
pub use patch::{ApplyPatchDialog, open_apply_patch};
pub use remotes::{Editing as RemoteEditing, RemotesDialog, open_remotes, remote_problem};
pub use share::{ShareDialog, ShareEvent, ShareForm, open_share};
pub use submodules::RootBranch;
pub use sync::{Mode as SyncMode, SyncDialog};
pub use worktrees::{
    NewWorktreeDialog, WorktreesView, default_location as worktree_location, open_new_worktree, worktree_problem,
};

use crate::backend::{Backend, BackendEvent};
use crate::shell::workspace::Workspace;
use crate::ui::prompt::{Choice, Level, Prompt};
pub use commit::lists::{add_list, list_of, move_files, move_to_named, remove_list};
use commit::lists::{key_history, keyed_file, load_json};
pub use commit::run::CommitRequest;
use commit::run::{CommitNotes, plan_ticked};
use commit::track;
use diff::Shown;
pub use diff::{DiffView, Hunk};
use futures::StreamExt as _;
use gpui_kit::component::diff::{DiffFile, DiffLinePosition, DiffMode, DiffSide, DiffState};
use gpui_kit::*;
use ide_core::error::ErrorKind;
use ide_core::{CancellationToken, IdeEvent, IdeResult, RequestId};
use ide_host::ops::vcs::commands::{self as vcs, RemoteOp};
use ide_host::ops::{self, Channel};
use ide_host::plugins::{CommitSelection, CommitSelectionRepo, PluginCommitCheckResult};
use ide_vcs::{
    Branch, BranchInfo, ChangeKind, ChangelistState, CheckoutOutcome, Commit, CommitOptions, FileStatus, LineHunk,
    LogQuery, PushSelection, PushTags, ShelvedChangeList, Stash,
};
pub use log::load::{Landed, LogFilter, LogGate, date, day_range, parse_day, range_label};
use log::{graph, people};
pub use remote::{PushOptions, PushPlan, PushTarget};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepoState {
    Unknown,
    Repo,
    NotRepo,
}

pub enum GitEvent {
    Committed,
    /// These files of the last commit have no change left.
    CommittedClean(Vec<PathBuf>),
    /// Git's message for the commit that ends a merge ("Merge branch ...").
    MergeMessage(String),
    TextFilterCleared,
    /// A push finished; what the forges offer after one (Create Merge Request) hangs on it.
    Pushed(PushTarget),
    /// The remotes are not what they were (Manage Remotes, or `git remote` outside the IDE): which GitLab or
    /// GitHub project they name may have changed.
    RemotesChanged,
}

impl EventEmitter<GitEvent> for Git {}

/// Which part of a file's local change a diff shows: all of it (committed against the working tree), what is staged
/// (committed against the index) or what is not (index against the working tree).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Staging {
    All,
    Staged,
    Unstaged,
}

/// The earlier path of a staged rename (`renamed_from` is relative to the repository root).
pub fn renamed_from(c: &FileStatus) -> Option<PathBuf> {
    let root = c.path.0.ancestors().nth(Path::new(&c.rel_path).components().count())?;
    Some(root.join(c.renamed_from.as_ref()?))
}

pub struct Git {
    workspace: WeakEntity<Workspace>,
    backend: Backend,
    key: Option<PathBuf>,
    pub repo: RepoState,
    pub changes: Vec<FileStatus>,
    /// Counts the lists that were read from the repository: views that show file contents reload when it moves.
    pub revision: u64,
    pub lists: ChangelistState,
    /// Messages of earlier commits of this project, newest first.
    pub history: Vec<String>,
    pub info: Option<BranchInfo>,
    pub branches: Vec<Branch>,
    /// What was changed when the last commit ran, until the status after it is read.
    before_commit: Vec<PathBuf>,
    /// Counts the changes of `branches`, so a view can keep what it derived from them.
    pub branches_version: u64,
    pub diff: Option<DiffView>,
    shown: Option<Shown>,
    pub mode: DiffMode,
    pub log: Vec<Commit>,
    pub stashes: Vec<Stash>,
    pub shelves: Vec<ShelvedChangeList>,
    /// Why the shelf could not be read at the last refresh; the list then shows the shelves of the one before.
    pub shelf_error: Option<String>,
    /// Why the stashes could not be read; the ones read before stay listed.
    pub stash_error: Option<String>,
    pub log_more: bool,
    pub filter: LogFilter,
    /// The History tabs next to the Log, and the one shown (`None`: the Log).
    pub histories: Vec<HistoryTab>,
    pub history_shown: Option<usize>,
    /// The Worktrees tab of the Git window is shown.
    pub worktrees_shown: bool,
    pub worktrees: Vec<ide_vcs::Worktree>,
    pub worktrees_error: Option<String>,
    /// The Interactive Rebase dialog while it is open.
    pub rebase_plan: Option<WeakEntity<RebasePlanDialog>>,
    /// Branch comparison shown in the log: (the other branch, the current one).
    pub compare: Option<(String, String)>,
    /// What the last update brought in: the range `from..to` and the number of commits.
    pub update_info: Option<(String, usize)>,
    /// A merge was in progress at the last refresh, and its prepared message was asked for.
    merge_seen: bool,
    /// Favorite branches of this repository; `None` until the user edits them (then main and master are favorites).
    pub favorites: Option<Vec<String>>,
    /// Lane layout of `log`, computed off the UI thread; it trails `log` by the page being laid out.
    pub graph: Vec<GraphRow>,
    graph_state: graph::GraphState,
    pub(crate) graph_epoch: u64,
    graph_busy: bool,
    pub selected: Option<String>,
    /// The files the selected commit changed.
    pub commit_files: Vec<ide_vcs::ChangedFile>,
    /// Why the files of the selected commit could not be read.
    pub commit_files_error: Option<String>,
    /// The branches that contain the selected commit; `None` until they are read.
    pub containing: Option<Vec<String>>,
    pub users: Vec<String>,
    log_wanted: bool,
    log_gate: LogGate,
    pub busy: Option<String>,
    /// The commit being made, which [`Self::cancel_commit`] stops with its hooks.
    committing: Option<(RequestId, CancellationToken)>,
    /// Per `.gitignore`, the staged files it was last offered to unstage ([`crate::vcs::ignoredadd`]).
    pub(crate) ignored_offered: std::collections::HashMap<PathBuf, std::collections::HashSet<PathBuf>>,
    /// The last line git printed during a remote operation.
    pub progress: String,
    /// What the last failed or blocked operation said, in full.
    pub output: String,
    /// What the hooks of the last commit printed.
    pub hook_output: String,
    /// The refresh error shown in `output`, if it still is: the next good refresh takes it away.
    refresh_error: Option<String>,
    refreshing: bool,
    lists_edits: u64,
    /// The list (id, name) a stopped Cherry-pick or Revert created; it goes away once its changes are committed or
    /// reverted. Remembered for this session only: after a restart it stays until the user deletes it.
    auto_list: Option<(String, String)>,
    again: bool,
    /// The refresh that waits for files changed outside the editor to settle.
    files_changed: Option<Task<()>>,
    /// The tag the last Delete Tag removed, until it is restored.
    pub last_deleted_tag: Option<ide_vcs::DeletedTag>,
    /// The configured remotes at the last refresh.
    pub remotes: Vec<ide_vcs::Remote>,
    /// The repositories of the project, the primary first (submodules and nested repositories after it).
    pub roots: Vec<vcs::VcsRoot>,
    /// The branch beside each repository root of the Project view.
    pub root_branches: std::collections::HashMap<PathBuf, RootBranch>,
    root_branches_run: u64,
    _events: Subscription,
    /// Created or deleted files waiting for their question or staging.
    pending: Vec<track::Request>,
    wakers: Vec<Subscription>,
}

/// How long the files must be quiet before a change on disk reads the status again.
const FILES_CHANGED_AFTER: Duration = Duration::from_millis(250);

impl Git {
    pub fn backend(&self) -> &Backend {
        &self.backend
    }

    pub fn new(workspace: WeakEntity<Workspace>, backend: Backend, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| match event {
            BackendEvent::Ide(IdeEvent::VcsChanged { .. }) => {
                this.retry_histories(cx);
                this.refresh(cx)
            }
            BackendEvent::Saved { result: Ok(()), .. } => this.refresh(cx),
            BackendEvent::Ide(IdeEvent::SettingsChanged { .. }) => this.load_root_branches(cx),
            // A status run rewrites `.git/index`, so a batch with nothing outside `.git` is left alone.
            BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, ignore_rules })
                if !ignore_rules.is_empty()
                    || created
                        .iter()
                        .chain(modified)
                        .chain(removed)
                        .any(|p| !p.components().any(|c| c.as_os_str() == ".git")) =>
            {
                this.files_changed = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(FILES_CHANGED_AFTER).await;
                    this.update(cx, |this, cx| this.refresh(cx)).ok();
                }))
            }
            _ => {}
        });
        Self {
            files_changed: None,
            auto_list: None,
            workspace,
            backend,
            key: None,
            repo: RepoState::Unknown,
            changes: Vec::new(),
            revision: 0,
            lists: ChangelistState::initial(),
            history: Vec::new(),
            info: None,
            branches: Vec::new(),
            before_commit: Vec::new(),
            branches_version: 0,
            diff: None,
            shown: None,
            mode: DiffMode::Split,
            log: Vec::new(),
            stashes: Vec::new(),
            shelves: Vec::new(),
            shelf_error: None,
            stash_error: None,
            log_more: false,
            filter: LogFilter::default(),
            histories: Vec::new(),
            history_shown: None,
            worktrees_shown: false,
            worktrees: Vec::new(),
            worktrees_error: None,
            rebase_plan: None,
            compare: None,
            update_info: None,
            merge_seen: false,
            favorites: None,
            graph: Vec::new(),
            graph_state: graph::GraphState::default(),
            graph_epoch: 0,
            graph_busy: false,
            selected: None,
            commit_files: Vec::new(),
            commit_files_error: None,
            containing: None,
            users: Vec::new(),
            log_wanted: false,
            log_gate: LogGate::default(),
            busy: None,
            committing: None,
            ignored_offered: Default::default(),
            progress: String::new(),
            output: String::new(),
            hook_output: String::new(),
            refresh_error: None,
            refreshing: false,
            lists_edits: 0,
            again: false,
            last_deleted_tag: None,
            remotes: Vec::new(),
            roots: Vec::new(),
            root_branches: Default::default(),
            root_branches_run: 0,
            _events: events,
            pending: Vec::new(),
            wakers: Vec::new(),
        }
    }

    /// Follows the open project; called from render like the run configurations do.
    pub fn sync(&mut self, cx: &mut Context<Self>) {
        let key = self.workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten();
        if key == self.key {
            return;
        }
        self.key = key;
        self.auto_list = None;
        self.repo = RepoState::Unknown;
        self.changes.clear();
        (self.stashes, self.stash_error) = (Vec::new(), None);
        (self.shelves, self.shelf_error) = (Vec::new(), None);
        self.lists = ChangelistState::initial();
        self.history = key_history(&self.backend, self.key.as_deref());
        self.favorites = self.key.as_deref().and_then(|r| load_json(&keyed_file(&self.backend, r, "branch-favorites")));
        self.compare = None;
        self.update_info = None;
        (self.worktrees, self.worktrees_error, self.worktrees_shown) = (Vec::new(), None, false);
        self.filter.range = None;
        self.filter.set_authors(Vec::new());
        self.filter.set_branches(Vec::new());
        self.filter.set_paths(Vec::new());
        self.info = None;
        self.branches.clear();
        self.roots.clear();
        self.users.clear();
        self.root_branches.clear();
        self.root_branches_run += 1;
        self.branches_version += 1;
        self.diff = None;
        self.shown = None;
        self.log.clear();
        self.output.clear();
        self.hook_output.clear();
        self.refresh(cx);
    }

    pub fn root(&self) -> Option<&Path> {
        self.key.as_deref()
    }

    pub fn branch_name(&self) -> Option<&str> {
        self.info.as_ref().and_then(|i| i.head.as_deref())
    }

    pub fn staged(&self) -> Vec<&FileStatus> {
        self.changes.iter().filter(|c| c.staged.is_some()).collect()
    }

    pub fn unstaged(&self) -> Vec<&FileStatus> {
        self.changes.iter().filter(|c| c.unstaged.is_some_and(|k| k != ChangeKind::Untracked)).collect()
    }

    pub fn untracked(&self) -> Vec<&FileStatus> {
        self.changes.iter().filter(|c| c.unstaged == Some(ChangeKind::Untracked)).collect()
    }

    /// Whether a commit of `files` to the repositories at `roots` would meet a file whose conflict is not resolved.
    /// Git refuses it whatever is selected, Subversion only for the files it commits.
    pub fn has_conflicts(&self, roots: &[PathBuf], files: &[PathBuf]) -> bool {
        self.changes.iter().any(|c| {
            let owner = self.roots.iter().filter(|r| c.path.0.starts_with(&r.root.0));
            let owner = owner.max_by_key(|r| r.root.0.components().count());
            let svn = owner.is_some_and(|r| r.kind == ide_vcs::VcsKind::Subversion);
            [c.staged, c.unstaged].contains(&Some(ChangeKind::Conflicted))
                && owner.is_none_or(|r| roots.contains(&r.root.0))
                && (!svn || files.contains(&c.path.0))
        })
    }

    /// A merge waits for its commit (git's MERGE_HEAD exists).
    pub fn merging(&self) -> bool {
        self.info.as_ref().is_some_and(|i| i.operation.as_deref() == Some("merge"))
    }

    /// Refresh pressed by the user: also drops the linked worktrees Git removed meanwhile.
    pub fn refresh_roots(&mut self, cx: &mut Context<Self>) {
        let task = self.backend.call(cx, |host, w| async move { vcs::vcs_refresh_roots(&host, &w).await });
        cx.spawn(async move |this, cx| {
            if let Err(e) = task.await {
                tracing::debug!("cannot refresh the repositories: {e}");
            }
            this.update(cx, |this, cx| this.refresh(cx)).ok();
        })
        .detach();
    }

    /// Refresh in the Commit window: unsaved edits are saved first, so the files they are in get listed. What is on
    /// disk is read also when a file cannot be saved.
    pub fn refresh_changes(&mut self, cx: &mut Context<Self>) {
        self.refresh_roots(cx);
        self.after_saving(|this, cx| this.refresh(cx), cx);
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.key.is_none() {
            return;
        }
        if self.refreshing {
            self.again = true;
            return;
        }
        self.refreshing = true;
        let edits = self.lists_edits;
        let auto = self.auto_list.clone();
        let task = self.backend.call(cx, |host, w| async move {
            let status = ops::vcs::vcs_status(&host, &w).await?;
            let info = vcs::vcs_branch_info(&host, &w, None).await?;
            let branches = vcs::vcs_branches(&host, &w, None).await?;
            let lists = vcs::vcs_changelists_load(&host, &w).await;
            let stashes = vcs::vcs_stashes(&host, &w, None).await;
            let shelves = vcs::vcs_shelves(&host, &w).await;
            Ok((status, info, branches, lists, stashes, shelves))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.refreshing = false;
                match result {
                    Ok((changes, info, branches, lists, stashes, shelves)) => {
                        this.repo = RepoState::Repo;
                        if this.refresh_error.take().is_some_and(|e| e == this.output) {
                            this.output.clear();
                        }
                        this.refresh_remotes(cx);
                        this.load_roots(cx);
                        this.revision += 1;
                        (this.changes, this.info, this.branches) = (changes, Some(info), branches);
                        if !this.again {
                            let mut clean = std::mem::take(&mut this.before_commit);
                            clean.retain(|p| !this.changes.iter().any(|c| c.path.0 == *p));
                            if !clean.is_empty() {
                                cx.emit(GitEvent::CommittedClean(clean));
                            }
                        }
                        match stashes {
                            Ok(stashes) => (this.stashes, this.stash_error) = (stashes, None),
                            Err(e) => this.stash_error = Some(e.message),
                        }
                        match shelves {
                            Ok(shelves) => (this.shelves, this.shelf_error) = (shelves, None),
                            Err(e) => this.shelf_error = Some(e.message),
                        }
                        this.branches_version += 1;
                        match lists {
                            Ok(lists) if edits == this.lists_edits => this.lists = lists,
                            Ok(_) => {}
                            // The lists shown stay. What another operation said is not replaced.
                            Err(e) if this.output.is_empty() => {
                                this.refresh_error = Some(e.message.clone());
                                this.output = e.message;
                            }
                            Err(e) => ide_core::warn_with_output!(e.message, "the changelists cannot be read"),
                        }
                        if let Some(auto) = auto {
                            this.drop_auto_list(&auto, cx);
                        }
                        this.reload_diff(cx);
                        this.sync_merge(cx);
                        if this.log_wanted {
                            this.reload_log(cx);
                        }
                    }
                    Err(e) if e.kind == ErrorKind::Unavailable && e.message.contains("not a git repository") => {
                        this.repo = RepoState::NotRepo;
                        (this.changes, this.info, this.branches) = (Vec::new(), None, Vec::new());
                        this.stashes.clear();
                        this.stash_error = None;
                        this.shelves.clear();
                        this.remotes.clear();
                        this.branches_version += 1;
                        (this.diff, this.shown) = (None, None);
                    }
                    Err(e) => {
                        this.refresh_error = Some(e.message.clone());
                        this.output = e.message;
                    }
                }
                if std::mem::take(&mut this.again) {
                    this.refresh(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether the project of `key` is still the open one. A step that follows a wait must not act on another project
    /// opened in this window meanwhile.
    pub(crate) fn still_in(&self, key: Option<&PathBuf>, cx: &App) -> bool {
        let open = self.workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone()));
        self.key.as_ref() == key && open.is_ok_and(|open| open.as_ref() == key)
    }

    /// Runs `task` as the one busy operation; its error is kept in full, the list is refreshed after. `then` does not
    /// run when another project was opened meanwhile.
    fn exec<T: 'static>(
        &mut self,
        label: &str,
        task: Task<IdeResult<T>>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        let key = self.key.clone();
        self.busy = Some(label.to_owned());
        self.output.clear();
        self.hook_output.clear();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = None;
                this.committing = None;
                match result {
                    Ok(value) if this.still_in(key.as_ref(), cx) => then(this, value, cx),
                    Ok(_) => {}
                    Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {}
                    Err(e) => this.fail(e.message, cx),
                }
                this.refresh(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether another operation runs, so that what the user asked for cannot start; says so.
    fn occupied(&self, cx: &mut Context<Self>) -> bool {
        let Some(busy) = &self.busy else { return false };
        let busy = crate::app::locale::text(busy);
        let text = crate::app::locale::message("{busy} Try again when it finishes.", "busy", &busy);
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.notify(Level::Warning, text, cx));
        }
        true
    }

    /// Keeps what a failed or blocked operation said in full and raises its first line as a notice.
    fn fail(&mut self, text: String, cx: &mut Context<Self>) {
        let line = text.lines().find(|l| !l.trim().is_empty()).map(|l| l.trim().to_owned());
        self.output = text;
        if let (Some(line), Ok(overlay)) = (line, self.workspace.read_with(cx, |w, _| w.overlay().clone())) {
            overlay.update(cx, |o, cx| o.notify(Level::Warning, line, cx));
        }
    }

    /// Saves every unsaved tab first, as the desktop does: git sees the files, not the buffers. When a
    /// save fails nothing runs and the editor says why.
    pub(crate) fn after_saving(
        &mut self,
        run: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let editors = self.workspace.read_with(cx, |w, _| w.editors().clone()).ok();
        let Some(editors) = editors.filter(|e| !e.read(cx).to_save(cx).is_empty()) else {
            return run(self, cx);
        };
        let (git, key) = (cx.entity(), self.key.clone());
        let run = move |g: &mut Self, cx: &mut Context<Self>| {
            if g.key == key {
                run(g, cx)
            }
        };
        editors.update(cx, |a, cx| a.save_all_then(move |_, cx| git.update(cx, run), cx));
    }

    pub fn init_repository(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.key.clone() else { return };
        let task = self.backend.call(cx, move |host, w| async move { vcs::vcs_init(&host, &w, root).await });
        self.exec("Initializing\u{2026}", task, cx, |_, (), _| {});
    }

    pub fn stage(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.after_saving(|this, cx| this.do_stage(paths, cx), cx);
    }

    fn do_stage(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move { vcs::vcs_stage(&host, &w, paths).await });
        self.exec("Staging\u{2026}", task, cx, |_, (), _| {});
    }

    pub fn unstage(&mut self, mut paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        // Unstaging only the new name of a staged rename would leave the old name staged as deleted.
        let renamed = self.changes.iter().filter(|c| c.staged.is_some() && paths.contains(&c.path.0));
        let old: Vec<PathBuf> = renamed.filter_map(renamed_from).filter(|old| !paths.contains(old)).collect();
        paths.extend(old);
        let task =
            self.backend.call_trusted(cx, move |host, w| async move { vcs::vcs_unstage(&host, &w, paths).await });
        self.exec("Unstaging\u{2026}", task, cx, |_, (), _| {});
    }

    /// Takes the staged additions among `paths` that `ignore_file` covers out of the index; the files stay.
    pub(crate) fn unstage_ignored(&mut self, ignore_file: PathBuf, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            vcs::vcs_unstage_ignored_additions(&host, &w, ignore_file, paths).await
        });
        self.exec("Unstaging\u{2026}", task, cx, |_, (), _| {});
    }

    /// Asks before throwing away the working tree changes of `path`; Cancel changes nothing.
    pub fn confirm_revert(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_rollback(vec![path], window, cx);
    }

    /// Asks before throwing away the working tree changes under `paths` (folders included); only
    /// paths that have a change are rolled back, so an ignored or clean file is never touched.
    /// A moved submodule pointer is matched exactly: the files inside the submodule are left alone.
    /// Cancel changes nothing.
    pub fn confirm_rollback(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let canon: Vec<PathBuf> = paths.iter().map(|p| p.canonicalize().unwrap_or_else(|_| p.clone())).collect();
        let selected: Vec<PathBuf> = paths.iter().chain(&canon).cloned().collect();
        let hit = rollback_hits(&self.changes, &selected, |p| self.is_submodule(p));
        if hit.is_empty() {
            return;
        }
        let untracked = hit.iter().any(|c| c.unstaged == Some(ChangeKind::Untracked));
        let name = if let [one] = hit.as_slice() {
            one.rel_path.clone()
        } else {
            crate::app::locale::message("{n} files", "n", &hit.len().to_string())
        };
        let paths: Vec<PathBuf> = hit.iter().map(|c| c.path.0.clone()).collect();
        let body = if untracked {
            crate::app::locale::message(
                "{name}: untracked files are deleted by a rollback; this cannot be undone.",
                "name",
                &name,
            )
        } else if paths.iter().all(|p| self.is_submodule(p)) {
            crate::app::locale::message(
                "{name} goes back to the commit the project records; the files inside it are kept.",
                "name",
                &name,
            )
        } else {
            crate::app::locale::message(
                "All uncommitted changes to {name} in the working tree are lost; this cannot be undone.",
                "name",
                &name,
            )
        };
        let git = cx.entity();
        let prompt = Prompt {
            title: crate::app::locale::message("Roll back {name}?", "name", &name),
            body,
            input: None,
            choices: vec![
                Choice::new("Revert", move |_, _, cx| git.update(cx, |g, cx| g.revert(paths, cx))).danger(),
                Choice::cancel(),
            ],
        };
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        }
    }

    fn revert(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let (pointers, others): (Vec<PathBuf>, Vec<PathBuf>) = paths.into_iter().partition(|p| self.is_submodule(p));
        if !pointers.is_empty() {
            return self.rollback_pointers(pointers, others, cx);
        }
        let paths = others;
        let task =
            self.backend.call_trusted(cx, move |host, w| async move { vcs::vcs_discard(&host, &w, paths).await });
        self.exec("Reverting\u{2026}", task, cx, |_, (), _| {});
    }

    /// Get from Revision: writes and removes the files of `takes`, then says what went wrong, if anything did.
    pub fn get_from_revision(
        &mut self,
        takes: Vec<crate::vcs::branchcompare::Take>,
        then: impl FnOnce(Option<String>, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.after_saving(
            |this, cx| {
                let task = this.backend.call_trusted(cx, move |host, w| async move {
                    for t in takes {
                        vcs::vcs_get_from_revision(&host, &w, t.revision, t.restored, t.removed).await?;
                    }
                    Ok(())
                });
                let task = cx.spawn(async move |_, cx| {
                    let result = task.await;
                    let error = result.as_ref().err().map(|e| e.message.clone());
                    cx.update(|cx| then(error, cx));
                    result
                });
                this.exec("Getting files from the revision\u{2026}", task, cx, |_, (), _| {});
            },
            cx,
        );
    }

    /// Keep unsaved buffers in memory for a context switch. Other Git operations retain
    /// their normal save-before-run behavior. Checkout errors leave the view untouched.
    fn before_checkout(&mut self, run: impl FnOnce(&mut Self, &mut Context<Self>) + 'static, cx: &mut Context<Self>) {
        if self.backend.effective().vcs.restore_branch_context {
            run(self, cx);
        } else {
            self.after_saving(run, cx);
        }
    }

    pub fn checkout(&mut self, branch: String, cx: &mut Context<Self>) {
        if self.occupied(cx) {
            return;
        }
        self.before_checkout(move |this, cx| this.do_checkout(branch, cx), cx);
    }

    fn do_checkout(&mut self, branch: String, cx: &mut Context<Self>) {
        if self.occupied(cx) {
            return;
        }
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            vcs::vcs_checkout(&host, &w, None, branch, false, None, None).await
        });
        self.exec("Checking out\u{2026}", task, cx, |this, outcome, cx| {
            let text = blocked(&outcome);
            if text.is_empty() {
                this.output.clear();
            } else {
                this.fail(text, cx);
            }
        });
    }

    pub fn create_branch(&mut self, name: String, cx: &mut Context<Self>) {
        let name = name.trim().to_owned();
        if name.is_empty() || self.occupied(cx) {
            return;
        }
        self.before_checkout(move |this, cx| this.do_create_branch(name, cx), cx);
    }

    fn do_create_branch(&mut self, name: String, cx: &mut Context<Self>) {
        if self.occupied(cx) {
            return;
        }
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            vcs::vcs_create_branch(&host, &w, None, name, None, true, None, None, None, None).await
        });
        self.exec("Creating the branch\u{2026}", task, cx, |this, made, cx| {
            let text = blocked(&made.checkout);
            if text.is_empty() {
                this.output.clear();
            } else {
                this.fail(text, cx);
            }
        });
    }

    pub fn set_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        self.mode = mode;
        if let Some(diff) = &self.diff {
            diff.state.update(cx, |s, cx| s.set_mode(mode, cx));
        }
        cx.notify();
    }

    /// The message of HEAD in the repository at `repo` (the primary one for `None`), whatever the log filter says.
    pub fn last_message(&self, repo: Option<PathBuf>, cx: &App) -> Task<Option<String>> {
        let query = LogQuery { limit: 1, branch: Some("HEAD".into()), list_only: true, ..Default::default() };
        let task = self.backend.call(cx, move |host, w| async move { vcs::vcs_log(&host, &w, repo, query).await });
        cx.spawn(async move |_| task.await.ok()?.into_iter().next().map(|c| c.message))
    }
}

/// The changes a rollback of `selected` takes. A file is matched exactly and a folder takes the changes under it,
/// but a submodule whose pointer moved is matched exactly too: the files inside it belong to its own repository,
/// and a rollback of the pointer must not discard or delete them.
fn rollback_hits<'a>(
    changes: &'a [FileStatus],
    selected: &[PathBuf],
    is_submodule: impl Fn(&Path) -> bool,
) -> Vec<&'a FileStatus> {
    let pointer = |p: &PathBuf| is_submodule(p) && changes.iter().any(|c| c.path.0 == *p);
    changes
        .iter()
        .filter(|c| selected.iter().any(|p| c.path.0 == *p || (c.path.0.starts_with(p) && !pointer(p))))
        .collect()
}

/// A Cherry-pick or Revert is waiting for its conflicts or its commit.
fn stopped_operation(info: Option<&BranchInfo>) -> bool {
    info.is_some_and(|i| matches!(i.operation.as_deref(), Some("cherry-pick" | "revert")))
}

/// What a checkout that did not simply succeed has to say; empty when it did.
fn blocked(outcome: &CheckoutOutcome) -> String {
    match outcome {
        CheckoutOutcome::Done => String::new(),
        CheckoutOutcome::LocalChanges { files } => format!(
            "Checkout blocked: your local changes to these files would be overwritten. Nothing was changed.\n{}",
            files.join("\n")
        ),
        CheckoutOutcome::UntrackedFiles { files, .. } => format!(
            "Checkout blocked: untracked files would be overwritten or removed. Nothing was changed.\n{}",
            files.join("\n")
        ),
        other => format!("Checkout did not finish cleanly: {other:?}"),
    }
}
