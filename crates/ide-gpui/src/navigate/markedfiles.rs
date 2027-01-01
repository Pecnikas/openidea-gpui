//! Bookmarks, breakpoints and inline watches of files that no tab shows. Their lines are in the text the file had when it was last read;
//! when it changes on disk, they move to their lines in the new text as those of an open file do on a reload.

use crate::app::backend::{Backend, BackendEvent};
use crate::debugger::breakpoints::Breakpoints;
use crate::edit::editor::EditorArea;
use crate::navigate::bookmarks::Bookmarks;
use gpui_kit::{App, Context, Entity, Subscription};
use ide_core::IdeEvent;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub struct MarkedFiles {
    backend: Backend,
    editors: Entity<EditorArea>,
    bookmarks: Entity<Bookmarks>,
    breakpoints: Entity<Breakpoints>,
    /// The text that the marks of a closed file are in.
    texts: HashMap<PathBuf, String>,
    /// The latest read of each file; an answer counts only while its read is still here.
    reads: HashMap<PathBuf, u64>,
    count: u64,
    _subscriptions: Vec<Subscription>,
}

impl MarkedFiles {
    pub fn new(
        backend: Backend,
        editors: Entity<EditorArea>,
        bookmarks: Entity<Bookmarks>,
        breakpoints: Entity<Breakpoints>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![
            cx.observe(&editors, |this, _, cx| this.look(cx)),
            cx.observe(&bookmarks, |this, _, cx| this.look(cx)),
            cx.observe(&breakpoints, |this, _, cx| this.look(cx)),
            cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| {
                if let BackendEvent::Ide(IdeEvent::FsChanged { created, modified, .. }) = event {
                    let changed: Vec<&Path> = created.iter().chain(modified).map(|p| &**p).collect();
                    let known = this
                        .texts
                        .keys()
                        .chain(this.reads.keys())
                        .filter(|path| changed.iter().any(|c| path.starts_with(c)));
                    for path in known.cloned().collect::<Vec<_>>() {
                        this.read(path, cx);
                    }
                }
            }),
        ];
        let (texts, reads) = Default::default();
        Self { backend, editors, bookmarks, breakpoints, texts, reads, count: 0, _subscriptions: subscriptions }
    }

    /// Looks which closed files have marks now and reads the new ones.
    fn look(&mut self, cx: &mut Context<Self>) {
        let mut closed: HashSet<PathBuf> = self.breakpoints.read(cx).all().map(|(path, _)| path.to_owned()).collect();
        closed.extend(self.breakpoints.read(cx).lost_paths());
        closed.extend(self.breakpoints.read(cx).inline_watches().iter().map(|w| w.path.clone()));
        closed.extend(self.bookmarks.read(cx).items().iter().map(|b| b.path.clone()));
        closed.retain(|path| !self.is_open(path, cx));
        self.texts.retain(|path, _| closed.contains(path));
        self.reads.retain(|path, _| closed.contains(path));
        for path in closed {
            if !self.texts.contains_key(&path) && !self.reads.contains_key(&path) {
                self.read(path, cx);
            }
        }
    }

    fn is_open(&self, path: &Path, cx: &App) -> bool {
        self.editors.read(cx).tabs().iter().any(|tab| tab.read(cx).path == path)
    }

    fn read(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.count += 1;
        let (read, file) = (self.count, path.clone());
        self.reads.insert(path.clone(), read);
        let text =
            self.backend.call(cx, move |host, w| async move { ide_host::ops::fs::fs_read_text(&host, &w, file).await });
        cx.spawn(async move |this, cx| {
            let text = text.await;
            this.update(cx, |this, cx| {
                if this.reads.get(&path) != Some(&read) {
                    return;
                }
                // A failed read is not repeated on every look: the marks wait until the file is told to change.
                let Ok(text) = text else { return };
                this.reads.remove(&path);
                if this.is_open(&path, cx) {
                    return;
                }
                if let Some(old) = this.texts.insert(path.clone(), text.clone()).filter(|old| *old != text) {
                    this.bookmarks.update(cx, |b, cx| b.replaced(&path, &old, &text, cx));
                    this.breakpoints.update(cx, |b, cx| b.replaced(&path, &old, &text, cx));
                }
            })
            .ok();
        })
        .detach();
    }

    /// Whether the text of the closed file `path` is known.
    pub fn knows(&self, path: &Path) -> bool {
        self.texts.contains_key(path)
    }
}
