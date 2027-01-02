//! Rename at the caret, and the refactorings of the host that touch an open document.

use super::*;

impl DocView {
    /// Enter and Tab finish a rename in place, Escape and undo cancel it; other keys are not touched.
    pub(super) fn rename_key(&mut self, commit: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.rename.is_none() {
            return;
        }
        if commit {
            crate::code::refactor::rename::commit(self, window, cx)
        } else {
            crate::code::refactor::rename::cancel(self, window, cx)
        }
        cx.stop_propagation();
    }

    pub fn rename_active(&self) -> bool {
        self.rename.is_some()
    }

    /// Copy Reference: the key path at the caret in YAML and JSON (`jobs.build.steps[0].uses`); elsewhere
    /// the path from the project root and the caret's line, as `src/main.rs:12`.
    pub(crate) fn reference(&self, cx: &App) -> String {
        let state = self.state.read(cx);
        let pos = lsp::pos_at(state.text(), state.cursor());
        let text = state.text().to_string();
        let host = &self.backend.host;
        if let Ok(Some(path)) = ide_host::ops::yaml::key_path(host, &self.backend.window, self.doc, &text, pos) {
            return path;
        }
        let json = self.json_path(cx).map(|path| crate::lang::json::jsonpath::reference(&path));
        json.filter(|path| !path.is_empty()).unwrap_or_else(|| self.path_with_line(false, cx))
    }

    pub(crate) fn rename_dialog(&mut self, initial: String, window: &mut Window, cx: &mut Context<Self>) {
        let (view, old) = (cx.entity(), self.word(cx));
        if old.is_empty() || self.read_only {
            return;
        }
        let prompt = Prompt {
            title: crate::app::locale::message("Rename {name}", "name", &old),
            body: "Every reference is renamed.".into(),
            input: Some(initial),
            choices: vec![
                Choice::new("Rename", move |name, window, cx| {
                    let Some(name) = name.filter(|n| !n.is_empty() && *n != old) else { return };
                    view.update(cx, |this, cx| this.apply_rename(name, None, window, cx));
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub(crate) fn apply_rename(
        &mut self,
        name: String,
        at: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let python = self.language == "python";
        let scripts = crate::lang::web::jschain::has_scripts(&self.language) || self.language == "html";
        let new_name = name.clone();
        self.ask_at(
            at,
            move |host, w, id, doc, pos| async move {
                use crate::lang::py::python::FixtureRename;
                let fixture = match python {
                    true => crate::lang::py::python::rename_fixture(&host, &w, id, doc, pos, name.clone()).await?,
                    false => None,
                };
                let (edit, note) = match fixture {
                    Some(FixtureRename::Refused(why)) => return Ok(Renaming::Refused(why)),
                    Some(FixtureRename::Edit(edit, note)) => (edit, note.map(|n| format!("; {n}"))),
                    None => {
                        let renamed = ide_host::ops::lsp::lsp_rename(&host, &w, id, doc, pos, name).await?;
                        let incomplete = renamed.incomplete.is_some();
                        // A shorthand property can stand for another name than the one that is renamed.
                        if !renamed.edit.files.is_empty() && (incomplete || (renamed.preview && scripts)) {
                            let root = host.project_root(&w)?;
                            let read = |path: &Path| crate::backend::text_of(&host, &w, path).ok();
                            let review = crate::code::refactor::renamepreview::Review::new(
                                renamed.edit,
                                incomplete,
                                &root,
                                read,
                            );
                            return Ok(Renaming::Review(review));
                        }
                        let note = incomplete.then(|| "; some usages could not be checked".to_owned());
                        (renamed.edit, note)
                    }
                };
                let files = edit.files.len();
                ide_host::ops::lsp::apply_workspace_edit(&host, &w, edit).await?;
                Ok(Renaming::Done(files, note))
            },
            move |this, done, window, cx| match done {
                Renaming::Review(review) => {
                    let view = cx.entity();
                    // The preview reads the workspace, which may be asking for this rename.
                    window.defer(cx, move |window, cx| {
                        crate::code::refactor::renamepreview::open(view, &new_name, review, window, cx)
                    });
                }
                Renaming::Done(files, note) => {
                    let note = note.unwrap_or_default();
                    this.say(
                        Level::Info,
                        format!("Renamed in {files} file(s); open files without unsaved changes were saved{note}"),
                        cx,
                    )
                }
                Renaming::Refused(why) => this.say(Level::Error, why, cx),
            },
            window,
            cx,
        );
    }

    /// Remembers the refactoring that just changed this file, and follows the host when it undoes or redoes it.
    pub(super) fn refactoring_event(&mut self, event: &BackendEvent, cx: &mut Context<Self>) {
        match event {
            BackendEvent::Ide(IdeEvent::WorkspaceEditApplied { id, paths, changed, .. })
                if paths.iter().any(|p| p.0 == self.path) =>
            {
                let begun = self.refactor.filter(|r| r.id == *id && !r.file_move);
                let stage = begun.map(|r| r.stage);
                let touched = changed.as_ref().is_none_or(|c| c.contains(&self.doc)) && begun.is_none_or(|r| r.touched);
                self.refactor = (stage != Some(Stage::Typed)).then(|| Refactor {
                    id: *id,
                    hash: recovery::hash(&self.text(cx)),
                    undone: false,
                    file_move: false,
                    touched,
                    stage: Stage::Done,
                });
                if stage == Some(Stage::UndoAsked) {
                    cx.emit(DocEvent::Refactoring { id: *id, redo: false, file_move: false });
                }
            }
            BackendEvent::Refactored { id, redo, file_move, result } => {
                let waited = self.host_undo == Some((*id, *file_move));
                if waited {
                    self.host_undo = None;
                    self.state.update(cx, |s, _| s.set_history_paused(false));
                }
                self.earlier_moves.retain(|r| !*file_move || r.id != *id);
                if !self.refactor.is_some_and(|r| r.id == *id && r.file_move == *file_move) {
                    // Another refactoring changed the text meanwhile. Nothing of that was recorded, so the steps before
                    // it do not fit the text any more.
                    if waited {
                        self.state.update(cx, |s, _| s.clear_history());
                        if let Err(e) = result {
                            self.say(Level::Error, e.to_string(), cx);
                        }
                    }
                    return;
                }
                let earlier = std::mem::take(&mut self.earlier_moves);
                match result {
                    Ok(_) => {
                        if self.refactor.is_some_and(|r| r.touched) {
                            self.state.update(cx, |s, _| s.skip_history_step(*redo));
                        }
                        self.refactor = self.refactor.filter(|r| !r.file_move).map(|r| Refactor {
                            hash: recovery::hash(&self.text(cx)),
                            undone: !*redo,
                            ..r
                        });
                        if *file_move {
                            self.earlier_moves = earlier;
                            let hash = recovery::hash(&self.text(cx));
                            self.refactor = self.earlier_moves.pop_if(|r| r.hash == hash);
                        }
                    }
                    Err(e) => {
                        self.refactor = None;
                        self.say(Level::Error, e.to_string(), cx);
                    }
                }
            }
            _ => {}
        }
    }

    /// The host changed this text: for refactoring `id`, whose other files it may still be changing, or for none, which
    /// is also how it takes back one that failed.
    pub(super) fn refactoring_patch(&mut self, id: Option<u32>, cx: &mut Context<Self>) {
        if self.file_move == Some(Stage::Announced) {
            self.file_move = Some(Stage::Running);
        }
        self.refactor = match id {
            Some(id) => {
                let begun = self.refactor.filter(|r| r.id == id && !r.file_move);
                let hash = recovery::hash(&self.text(cx));
                // No step is recorded while the host undoes another one.
                let touched = begun.map_or(self.host_undo.is_none(), |r| r.touched);
                let stage = begun.map_or(Stage::Running, |r| r.stage);
                Some(Refactor { id, hash, undone: false, file_move: false, touched, stage })
            }
            None => self.refactor.filter(|r| r.stage == Stage::Done),
        };
    }

    /// The user typed, here or in another view of the file, so the next undo is for that.
    pub(super) fn typed_after_refactoring(&mut self) {
        if matches!(self.file_move, Some(Stage::Running | Stage::UndoAsked)) {
            self.file_move = Some(Stage::Typed);
        }
        self.refactor = self.refactor.filter(|r| r.stage != Stage::Done).map(|r| Refactor { stage: Stage::Typed, ..r });
        self.earlier_moves.clear();
    }

    /// cmd-Z and cmd-shift-Z right after a refactoring go to the host, which reverts or reapplies every file at once.
    pub(super) fn history_key(&mut self, redo: bool, cx: &mut Context<Self>) {
        // The editor's own steps do not fit the text until the host is done.
        if self.host_undo.is_some() {
            return cx.stop_propagation();
        }
        if let Some(Stage::Running | Stage::UndoAsked) = self.file_move {
            self.file_move = Some(if redo { Stage::Running } else { Stage::UndoAsked });
            return cx.stop_propagation();
        }
        let Some(r) = self.refactor else { return };
        let stage = match r.stage {
            Stage::Announced | Stage::Typed => return,
            Stage::Running | Stage::UndoAsked if redo => Stage::Running,
            Stage::Running | Stage::UndoAsked => Stage::UndoAsked,
            Stage::Done if r.undone == redo && r.hash == recovery::hash(&self.text(cx)) => Stage::Done,
            Stage::Done => return,
        };
        cx.stop_propagation();
        if stage != Stage::Done {
            self.refactor = Some(Refactor { stage, ..r });
            return;
        }
        cx.emit(DocEvent::Refactoring { id: r.id, redo, file_move: r.file_move });
    }

    /// The Project tree starts a file move that updates the references here (`true`), or it failed and took them back.
    pub(super) fn file_move_runs(&mut self, runs: bool) {
        self.file_move = runs.then_some(Stage::Announced);
    }

    /// Undo was pressed while the Project tree's file move runs: the tree takes it back once it is done.
    pub(super) fn file_move_undo_asked(&self) -> bool {
        self.file_move == Some(Stage::UndoAsked)
    }

    /// The connection was lost: a report that was due may never come, so undo does not wait for it. A server that was
    /// started again (`restarted`) knows none of the refactorings, and gives their ids to others.
    pub(super) fn forget_refactorings(&mut self, restarted: bool) {
        self.refactor = self.refactor.filter(|r| !restarted && matches!(r.stage, Stage::Done | Stage::Typed));
        if restarted {
            self.file_move = None;
            self.earlier_moves.clear();
        }
    }

    /// The Project tree moved this file, or updated its references, as file move `id`: undo goes to the host while the
    /// text is still what the move left.
    pub fn remember_file_move(&mut self, id: u32, cx: &mut Context<Self>) {
        let stage = self.file_move.take();
        if stage == Some(Stage::Typed) {
            self.refactor = None;
            return;
        }
        self.earlier_moves.extend(self.refactor.filter(|r| r.file_move && r.stage == Stage::Done));
        self.refactor = Some(Refactor {
            id,
            hash: recovery::hash(&self.text(cx)),
            undone: false,
            file_move: true,
            touched: self.host_undo.is_none(),
            stage: Stage::Done,
        });
    }

    /// Refactoring `id` moved this file here, or its undo moved it back: the host takes that back or repeats it.
    pub(super) fn remember_refactoring(&mut self, id: u32, undone: bool, cx: &mut Context<Self>) {
        self.refactor = Some(Refactor {
            id,
            hash: recovery::hash(&self.text(cx)),
            undone,
            file_move: false,
            touched: false,
            stage: Stage::Done,
        });
    }

    /// The text is still what a refactoring left, so the next undo goes to the host.
    pub fn refactoring(&self) -> bool {
        self.refactor.is_some_and(|r| !r.undone && r.stage != Stage::Typed)
    }

    /// Edits that come from the host while a refactoring is undone stay out of the history.
    pub(super) fn pause_for(&mut self, id: u32, file_move: bool, cx: &mut Context<Self>) {
        if self.refactor.is_some_and(|r| r.id == id && r.file_move == file_move) {
            self.host_undo = Some((id, file_move));
            self.state.update(cx, |s, _| s.set_history_paused(true));
        }
    }
}
