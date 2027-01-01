//! Review of an agent's edits in the ordinary editor (`agents.reviewEdits`): each edit still waiting is highlighted
//! against the text before the agent, with Undo and Keep under it and a bar above the file. This module holds the
//! queue of one window and the commands (`agents.review.*`); `hunks` follows one editor's edits, `paint` draws them.

pub mod hunks;
mod paint;

pub use hunks::Review;
pub use paint::{Answer, BAR, banner, button_bounds, click, draw};

use crate::app::backend::{Backend, BackendEvent};
use crate::edit::editor::DocView;
use crate::shell::workspace::Workspace;
use crate::ui::prompt::{Choice, Level, Prompt};
use gpui_kit::*;
use ide_agent::review::{AgentReviewFile, AgentReviewKeep, AgentReviewTarget};
use ide_host::ops;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;

actions!(
    agent_review,
    [
        NextAgentChange,
        PreviousAgentChange,
        NextAgentFile,
        PreviousAgentFile,
        UndoAgentChange,
        KeepAgentChange,
        KeepAgentFile,
        KeepAllAgentChanges,
        UndoAgentFile,
        UndoAllAgentChanges
    ]
);

pub(super) const WORKING: &str = "An agent is working in this project: stop it to undo its changes";
pub(super) const MOVED_ON: &str = "This change is no longer the same; review it again";

/// Which edit of a file being opened to go to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    First,
    Last,
}

/// The window's queue: files with agent edits still waiting for Keep or Undo.
pub struct Queue {
    backend: Backend,
    files: BTreeMap<PathBuf, AgentReviewFile>,
    /// An agent is at work in the checkout, its background commands included: one could write a file back from the copy
    /// it read before an Undo.
    working: bool,
    /// The real path of each file opened by another name, a symbolic link: the queue uses it.
    real: RefCell<HashMap<PathBuf, PathBuf>>,
    /// The file being opened for one of its edits, which are not known until its answer comes.
    arriving: Option<(PathBuf, End, u64)>,
    /// Counts what the user did: a move made for them is dropped once they have gone their own way.
    pub(crate) acted: u64,
    /// Counts the queues received: an answer older than an event is dropped.
    received: u64,
    _keys: Subscription,
}

pub enum QueueEvent {
    /// Open this file to go to one of its edits.
    Open(PathBuf),
    /// An editor shows the edits of its file now.
    Shown,
    /// Undo whole files; `true`: the whole queue was asked for.
    UndoFiles(Vec<AgentReviewFile>, bool),
    /// The queue is full: some files of the agent are not marked.
    LeftOut,
    Failed(String, String),
}

impl EventEmitter<QueueEvent> for Queue {}

impl Queue {
    pub fn new(backend: Backend, cx: &mut Context<Self>) -> Self {
        let keys = cx.observe_keystrokes(|this, event, _, _| {
            let own = event.action.as_ref().is_some_and(|a| a.name().starts_with("agent_review::"));
            this.acted += u64::from(!own);
        });
        Self {
            backend,
            files: BTreeMap::new(),
            working: false,
            real: RefCell::default(),
            arriving: None,
            acted: 0,
            received: 0,
            _keys: keys,
        }
    }

    pub fn receive(&mut self, files: Vec<AgentReviewFile>, left_out: bool, cx: &mut Context<Self>) {
        self.received += 1;
        self.files = files.into_iter().map(|f| (f.path.0.clone(), f)).collect();
        if left_out {
            cx.emit(QueueEvent::LeftOut);
        }
        cx.notify();
    }

    pub fn set_working(&mut self, working: bool, cx: &mut Context<Self>) {
        if self.working != working {
            self.working = working;
            cx.notify();
        }
    }

    /// Reads the queue as it stands: the backend announces only changes.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        self.real.borrow_mut().clear();
        self.arriving = None;
        let at = self.received;
        let call = self.backend.call(cx, |host, w| async move { ops::agent::agent_review_files(&host, &w).await });
        cx.spawn(async move |this, cx| {
            // A project that is not trusted has no agents, and no queue.
            let files = call.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                if this.received == at {
                    this.receive(files, false, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn working(&self) -> bool {
        self.working
    }

    pub fn files(&self) -> Vec<AgentReviewFile> {
        self.files.values().cloned().collect()
    }

    /// The path the queue knows the file `path` of an editor by.
    pub fn queue_path(&self, path: &Path) -> PathBuf {
        if self.files.is_empty() || self.files.contains_key(path) {
            return path.to_path_buf();
        }
        let mut real = self.real.borrow_mut();
        real.entry(path.to_path_buf())
            .or_insert_with(|| dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
            .clone()
    }

    pub fn file(&self, path: &Path) -> Option<&AgentReviewFile> {
        self.files.get(&self.queue_path(path))
    }

    /// The files with something to show, in the order they are walked.
    pub fn walked(&self) -> Vec<&PathBuf> {
        self.files.values().filter(|f| f.hunks > 0).map(|f| &f.path.0).collect()
    }

    /// The file after or before `path`, going round; `path` need not be in the queue.
    pub fn adjacent(&self, path: Option<&Path>, forward: bool) -> Option<PathBuf> {
        let path = path.map(|p| self.queue_path(p));
        let files: Vec<_> = self.walked().into_iter().filter(|f| Some(*f) != path.as_ref()).collect();
        let after = path.map_or(0, |p| files.partition_point(|f| **f < p));
        let at = if forward { after } else { (after + files.len()).checked_sub(1)? };
        files.get(at % files.len().max(1)).map(|f| (*f).clone())
    }

    pub fn open(&mut self, path: PathBuf, end: End, cx: &mut Context<Self>) {
        self.arriving = Some((path.clone(), end, self.acted));
        cx.emit(QueueEvent::Open(path));
    }

    /// The edit an editor of `path` is about to be moved to, unless the user did something since.
    pub fn arriving(&self, path: &Path) -> Option<End> {
        let (wanted, end, acted) = self.arriving.as_ref()?;
        (*acted == self.acted && *wanted == self.queue_path(path)).then_some(*end)
    }

    pub fn arrived(&mut self) {
        self.arriving = None;
    }

    /// Keeps every file as the queue lists it; no file is written.
    pub fn keep_all(&mut self, cx: &mut Context<Self>) {
        let targets: Vec<_> = self
            .files
            .values()
            .map(|f| AgentReviewKeep { path: f.path.clone(), revision: f.revision, hunk: None })
            .collect();
        self.keep(targets, cx);
    }

    /// Keeps the files among `paths` that wait here.
    pub fn keep_files(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        let waiting = paths.iter().filter_map(|path| self.file(path));
        let targets: Vec<_> =
            waiting.map(|f| AgentReviewKeep { path: f.path.clone(), revision: f.revision, hunk: None }).collect();
        if !targets.is_empty() {
            self.keep(targets, cx);
        }
    }

    fn keep(&mut self, targets: Vec<AgentReviewKeep>, cx: &mut Context<Self>) {
        let call =
            self.backend.call(cx, |host, w| async move { ops::agent::agent_review_keep(&host, &w, targets).await });
        cx.spawn(async move |this, cx| {
            let (title, body) = match call.await {
                Ok(refused) if refused.is_empty() => return,
                Ok(_) => ("Some changes are new since they were shown; they still wait", String::new()),
                Err(e) => ("Couldn't keep the agent's changes", e.message),
            };
            this.update(cx, |_, cx| cx.emit(QueueEvent::Failed(title.into(), body))).ok();
        })
        .detach();
    }
}

/// `title` translated, with `body` (the reason) after it.
pub(super) fn sentence(title: &str, body: &str) -> String {
    let title = crate::app::locale::text(title);
    if body.is_empty() { title.to_string() } else { format!("{title}: {}", crate::app::locale::text(body)) }
}

/// What the confirmation of an Undo of whole files says: what goes back, and which files are deleted.
pub fn confirmation(files: &[AgentReviewFile], root: Option<&Path>) -> String {
    let name = |f: &AgentReviewFile| {
        let path = root.and_then(|r| f.path.strip_prefix(r).ok()).unwrap_or(&f.path);
        format!("\u{2022} {}", path.display())
    };
    let list = |title: &str, unsure: bool| {
        let named: Vec<_> = files.iter().filter(|f| f.new_file && f.unconfirmed == unsure).map(name).collect();
        (!named.is_empty()).then(|| format!("{}\n{}", crate::app::locale::text(title), named.join("\n")))
    };
    let back = "The files go back to what they held before the agent. Your changes beside them stay.";
    [
        files.iter().any(|f| !f.new_file).then(|| crate::app::locale::text(back).to_string()),
        list("These files the agent created will be deleted:", false),
        list("OpenIDEA does not know whether the agent made these files. They will be deleted too:", true),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n\n")
}

impl Workspace {
    pub fn review_event(&mut self, event: &QueueEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            QueueEvent::Open(path) => {
                self.open_file(path.clone(), None, window, cx);
                self.arrive_at_change(cx);
            }
            QueueEvent::Shown => self.arrive_at_change(cx),
            QueueEvent::UndoFiles(files, all) => self.undo_agent_files(files.clone(), *all, window, cx),
            QueueEvent::LeftOut => {
                let text = "Some agent changes aren't marked for review. The changes waiting for Keep or Undo already \
                            take up 64 MB. Keep or undo some to make room for the next turn. Show changes in the task \
                            lists every file.";
                self.overlay().update(cx, |o, cx| o.notify(Level::Warning, crate::app::locale::text(text), cx));
            }
            QueueEvent::Failed(title, body) => {
                let text = sentence(title, body);
                self.overlay().update(cx, |o, cx| o.notify(Level::Warning, text, cx));
            }
        }
    }

    /// Moves the editor in front to the edit its file was opened for, once its edits are known.
    fn arrive_at_change(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.active_editor(cx) {
            view.update(cx, hunks::arrive);
        }
    }

    /// The next or previous edit waiting: by line within the file in front, then by path across the queue.
    pub fn go_to_agent_change(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let end = if forward { End::First } else { End::Last };
        let view = self.active_editor(cx);
        if let Some(view) = &view
            && view.update(cx, |v, cx| hunks::step(v, forward, cx))
        {
            let state = view.read(cx).state.clone();
            state.update(cx, |s, cx| s.focus(window, cx));
            return;
        }
        let queue = self.reviews().clone();
        let path = view.as_ref().map(|v| v.read(cx).path.clone());
        queue.update(cx, |q, cx| {
            // Its own edits come first, also while the editor has not been told of them yet.
            let own = path.as_ref().and_then(|p| q.file(p)).filter(|f| f.hunks > 0).cloned();
            let known = view.as_ref().map_or(0, |v| v.read(cx).review.revision());
            match own.filter(|f| f.revision != known) {
                Some(file) => q.open(file.path.0, end, cx),
                None => match q.adjacent(path.as_deref(), forward) {
                    Some(next) => q.open(next, end, cx),
                    // The only file: round to its other end.
                    None => {
                        if let Some(view) = &view {
                            let view = view.clone();
                            cx.defer(move |cx| view.update(cx, |v, cx| hunks::go_to_end(v, end, cx)));
                        }
                    }
                },
            }
        });
    }

    pub fn go_to_agent_file(&mut self, forward: bool, cx: &mut Context<Self>) {
        let path = self.active_editor(cx).map(|v| v.read(cx).path.clone());
        self.reviews().clone().update(cx, |q, cx| {
            if let Some(next) = q.adjacent(path.as_deref(), forward) {
                q.open(next, End::First, cx);
            }
        });
    }

    /// Runs `act` on the editor in front when the caret is in an edit (`at_caret`) or the file has any; the keystroke
    /// is the editor's own otherwise.
    pub fn on_agent_change(
        &mut self,
        at_caret: bool,
        act: impl FnOnce(&mut DocView, Option<usize>, &mut Window, &mut Context<DocView>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let found = self.active_editor(cx).and_then(|view| {
            let v = view.read(cx);
            let hunk = v.review.at_caret(v, cx);
            (if at_caret { hunk.is_some() } else { v.review.count() > 0 }).then_some((view, hunk.filter(|_| at_caret)))
        });
        match found {
            Some((view, hunk)) => view.update(cx, |v, cx| act(v, hunk, window, cx)),
            None => cx.propagate(),
        }
    }

    pub fn undo_all_agent_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let files = self.reviews().read(cx).files();
        self.undo_agent_files(files, true, window, cx);
    }

    /// Undoes whole files as one operation that can be taken back. Deleting a file, and undoing the whole queue, are
    /// confirmed first.
    fn undo_agent_files(
        &mut self,
        files: Vec<AgentReviewFile>,
        all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if files.is_empty() {
            return;
        }
        if self.reviews().read(cx).working() {
            return self.overlay().update(cx, |o, cx| o.notify(Level::Warning, crate::app::locale::text(WORKING), cx));
        }
        if !all && !files.iter().any(|f| f.new_file) {
            return self.undo_agent_files_now(files, cx);
        }
        let label = match (files.iter().all(|f| f.new_file), files.len()) {
            (false, _) => "Undo Changes",
            (true, 1) => "Delete File",
            (true, _) => "Delete Files",
        };
        let root = self.active_editor(cx).and_then(|v| v.read(cx).root.clone());
        let body = confirmation(&files, root.as_deref());
        let me = cx.weak_entity();
        let undo = Choice::new(label, move |_, _, cx| {
            me.update(cx, |w, cx| w.undo_agent_files_now(files, cx)).ok();
        });
        let title = if all { "Undo All Agent Changes" } else { "Undo Agent Changes" };
        let prompt = Prompt {
            title: crate::app::locale::text(title).to_string(),
            body,
            input: None,
            choices: vec![undo.danger(), Choice::cancel()],
        };
        self.overlay().update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn undo_agent_files_now(&mut self, files: Vec<AgentReviewFile>, cx: &mut Context<Self>) {
        // The revisions the user was asked about: a file that moved on since stops the whole edit.
        let targets: Vec<_> =
            files.iter().map(|f| AgentReviewTarget { path: f.path.clone(), revision: f.revision }).collect();
        let next = files.iter().any(|f| f.new_file).then(|| {
            let queue = self.reviews().read(cx);
            let from = files.last().map(|f| f.path.0.clone());
            (files.len() == 1).then(|| queue.adjacent(from.as_deref(), true)).flatten()
        });
        let views = self.editors().read(cx).views();
        let backend = self.backend().clone();
        let acted = self.reviews().read(cx).acted;
        cx.spawn(async move |this, cx| {
            for view in views {
                hunks::settled(&view.downgrade(), cx).await;
            }
            let call = cx.update(|cx| {
                backend.call(cx, |host, w| async move { ops::agent::agent_review_undo_files(&host, &w, targets).await })
            });
            let result = call.await;
            this.update(cx, |this, cx| {
                let id = match result {
                    Ok(Some(id)) => id,
                    Ok(None) => return,
                    Err(e) => {
                        let text = sentence("Couldn't undo the agent's changes", &e.message);
                        return this.overlay().update(cx, |o, cx| o.notify(Level::Warning, text, cx));
                    }
                };
                let me = cx.weak_entity();
                let back: crate::ui::prompt::NoticeAction = Rc::new(move |_, cx| {
                    me.update(cx, |this, cx| this.take_back_agent_undo(id, cx)).ok();
                });
                this.overlay().update(cx, |o, cx| {
                    let text = crate::app::locale::text("Agent changes undone");
                    o.notify_with(Level::Info, text, vec![("Undo", back)], cx);
                });
                this.reviews().clone().update(cx, |q, cx| {
                    if q.acted == acted
                        && let Some(Some(path)) = next
                    {
                        q.open(path, End::First, cx);
                    }
                });
            })
            .ok();
        })
        .detach();
    }

    fn take_back_agent_undo(&mut self, id: u32, cx: &mut Context<Self>) {
        self.editors().clone().update(cx, |a, cx| a.pause_for(id, false, cx));
        self.backend().call_ordered(move |host, w| async move {
            let result = ops::lsp::undo_workspace_edit(&host, &w, id).await;
            BackendEvent::Refactored { id, redo: false, file_move: false, result }
        });
        cx.notify();
    }
}
