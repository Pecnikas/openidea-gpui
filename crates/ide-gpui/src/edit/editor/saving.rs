//! Saving: by hand, when idle and as another file, what saving cleans up, and the recovery copy.

use super::*;

impl DocView {
    pub fn save(&mut self, cx: &mut Context<Self>) {
        if let Some(owner) = self.owner.as_ref().and_then(|o| o.upgrade()) {
            return owner.update(cx, |v, cx| v.save(cx));
        }
        self.save_started(cx);
        (self.idle_task, self.idle_refused) = (None, false);
        self.save_wanted = true;
        self.save_auto = false;
        self.save_idle = false;
        self.sync.retry();
        self.pump(cx);
    }

    /// An automatic save (tab switch, leaving the window, before an operation): a file that changed
    /// on disk keeps its text and the conflict bar shows; an explicit save already asked for stays explicit.
    pub fn autosave(&mut self, cx: &mut Context<Self>) {
        if let Some(owner) = self.owner.as_ref().and_then(|o| o.upgrade()) {
            return owner.update(cx, |v, cx| v.autosave(cx));
        }
        self.save_started(cx);
        self.save_auto = !self.save_wanted || self.save_auto;
        self.save_wanted = true;
        self.save_idle = false;
        self.sync.retry();
        self.pump(cx);
    }

    /// Run external linter on the fly: (re)starts the pause after which a Rust file is saved, when the project
    /// asks for it. Nothing runs with the option off.
    pub(super) fn schedule_idle_save(&mut self, cx: &mut Context<Self>) {
        // One pause per document, on the view that owns saving.
        if let Some(owner) = self.owner.as_ref().and_then(|o| o.upgrade()) {
            return owner.update(cx, |v, cx| v.schedule_idle_save(cx));
        }
        let on = self.path.extension().is_some_and(|e| e == "rs") && !self.idle_refused && self.idle_save_wanted();
        self.idle_task = on.then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(IDLE_SAVE).await;
                this.update(cx, |this, cx| this.idle_save(cx)).ok();
            })
        });
    }

    /// A prompt about the unsaved text is open: nothing may write it meanwhile.
    pub fn drop_idle_save(&mut self, cx: &mut Context<Self>) {
        if let Some(owner) = self.owner.as_ref().and_then(|o| o.upgrade()) {
            return owner.update(cx, |v, cx| v.drop_idle_save(cx));
        }
        self.idle_task = None;
    }

    fn idle_save_wanted(&self) -> bool {
        let on = |s: &ide_core::settings::Settings| s.languages.rust.check_on_save && s.languages.rust.check_on_the_fly;
        self.backend.host.project_root(&self.backend.window).is_ok() && self.backend.read_effective(on)
    }

    /// Saves this document alone, as an automatic save without the actions on save, when nothing else has
    /// already written or is about to write this text.
    fn idle_save(&mut self, cx: &mut Context<Self>) {
        if let Some(owner) = self.owner.as_ref().and_then(|o| o.upgrade()) {
            return owner.update(cx, |v, cx| v.idle_save(cx));
        }
        let trusted = self.backend.host.require_trust(&self.backend.window).is_ok();
        if !trusted
            || self.read_only
            || self.gone
            || self.conflict.is_some()
            || self.idle_refused
            || !self.idle_save_wanted()
            || !self.is_dirty()
        {
            return;
        }
        if self.save_wanted || self.saving {
            return self.schedule_idle_save(cx);
        }
        self.save_started(cx);
        self.save_auto = true;
        self.save_idle = true;
        self.save_wanted = true;
        self.sync.retry();
        self.pump(cx);
    }

    /// An automatic save that leaves the text as it is: no action on save runs.
    pub(crate) fn save_as_it_is(&mut self, cx: &mut Context<Self>) {
        if let Some(owner) = self.owner.as_ref().and_then(|o| o.upgrade()) {
            return owner.update(cx, |v, cx| v.save_as_it_is(cx));
        }
        self.save_started(cx);
        self.save_auto = !self.save_wanted || self.save_auto;
        self.save_idle = !self.save_wanted || self.save_idle;
        self.save_wanted = true;
        self.sync.retry();
        self.pump(cx);
    }

    /// Asks for a file and writes the text there; the tab then moves to that file.
    pub fn save_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.backend.is_remote() {
            return self.save_as_there(window, cx);
        }
        let dir = self.path.ancestors().skip(1).find(|d| d.is_dir()).map(Path::to_path_buf);
        let dir = dir.or_else(|| self.root.clone()).unwrap_or_else(std::env::temp_dir);
        let asked = cx.prompt_for_new_path(&dir, Some(&self.name()));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = asked.await else { return };
            this.update(cx, |this, cx| this.write_as(path, cx)).ok();
        })
        .detach();
    }

    /// [`save_as`](Self::save_as) for a project on another machine, whose folders the system's dialog does not show:
    /// the file is typed, and one that exists is refused.
    fn save_as_there(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (this, backend) = (cx.weak_entity(), self.backend.clone());
        let check: crate::ui::prompt::Validate = Rc::new(move |typed, cx| {
            let path = PathBuf::from(&typed);
            if !ide_core::host_path::is_absolute_anywhere(&path) {
                return Task::ready(Some(crate::app::locale::text("Enter the full path of the file.").to_string()));
            }
            let found = backend.call(cx, move |host, _| async move { ops::fs::fs_entry_kind(&host, path).await });
            cx.background_spawn(async move {
                match found.await {
                    Ok(_) => Some(crate::app::locale::message("File '{name}' already exists.", "name", &typed)),
                    Err(e) if e.kind == ide_core::error::ErrorKind::NotFound => None,
                    Err(e) => Some(e.message),
                }
            })
        });
        let prompt = Prompt {
            title: "Save As".into(),
            body: "The file is written on the project's machine.".into(),
            input: Some(self.path.to_string_lossy().into_owned()),
            choices: vec![
                Choice::new("Save", move |path, _, cx| {
                    let Some(path) = path.map(|p| PathBuf::from(p.trim())) else { return };
                    this.update(cx, |this, cx| this.write_as(path, cx)).ok();
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask_validated(prompt, check, window, cx));
    }

    /// Writes the text, as saving this document would, to `path`. The system's dialog has asked before it gave an
    /// existing file; the prompt of a remote project gives only free paths, and the file there may be made since.
    pub fn write_as(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let replace = !self.backend.is_remote();
        self.save_started(cx);
        let (text, doc) = (self.text(cx), self.doc);
        let task = self.backend.call(cx, {
            let (path, text) = (path.clone(), text.clone());
            move |host, w| async move { ops::doc::doc_save_copy(&host, &w, doc, path, text, replace).await }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(()) if this.text(cx) == text => cx.emit(DocEvent::SavedAs(path)),
                Ok(()) => cx.emit(DocEvent::SaveFailed(format!(
                    "the text changed while it was written to {}; the tab keeps the newer text",
                    path.display()
                ))),
                Err(e) => cx.emit(DocEvent::SaveFailed(format!("{}: {}", path.display(), e.message))),
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn recovery_touch(&mut self, cx: &mut Context<Self>) {
        if self.owner.is_some() {
            return;
        }
        let now = Instant::now();
        self.discarded = false;
        self.rec_last = now;
        self.rec_first.get_or_insert(now);
        if self.rec_task.is_some() {
            return;
        }
        self.rec_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                if this.update(cx, |this, cx| this.recovery_tick(cx)).unwrap_or(true) {
                    return;
                }
            }
        }));
    }

    fn recovery_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(first) = self.rec_first else {
            self.rec_task = None;
            return true;
        };
        let now = Instant::now();
        if (now - self.rec_last >= QUIET || now - first >= BUSY) && !self.siblings_unsent() {
            self.recovery_write(cx);
        }
        false
    }

    fn recovery_write(&mut self, cx: &mut Context<Self>) {
        self.rec_first = None;
        if self.discarded {
            return;
        }
        if self.is_dirty() {
            // A file of another machine is not the one this machine may have at its path.
            let mode = if self.backend.is_remote() { self.mode } else { ide_vfs::file_mode(&self.path) };
            self.recovery.write(&self.path, self.base, self.text(cx), mode);
            self.ask_mode(cx);
        } else {
            self.recovery.delete(&self.path);
        }
    }

    /// Asks the machine of a remote project for the permissions the file has now: they may have changed since it was
    /// opened. The text is on disk with the ones known so far, and is written again only with other ones.
    fn ask_mode(&self, cx: &mut Context<Self>) {
        if !self.backend.is_remote() {
            return;
        }
        let path = self.path.clone();
        let asked = self.backend.call(cx, move |host, _| async move { ops::fs::fs_file_mode(&host, path).await });
        let path = self.path.clone();
        cx.spawn(async move |this, cx| {
            // A file that is gone, or a lost connection: the last ones known stay.
            let Ok(Some(mode)) = asked.await else { return };
            this.update(cx, |this, cx| {
                if this.path != path || this.mode == Some(mode) {
                    return;
                }
                this.mode = Some(mode);
                if this.is_dirty() && !this.discarded {
                    this.recovery.write(&this.path, this.base, this.text(cx), this.mode);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Quit: writes what still waits for its turn.
    pub fn recovery_flush(&mut self, cx: &mut Context<Self>) {
        if self.rec_first.is_some() {
            self.recovery_write(cx);
        }
    }

    /// The user chose not to keep the unsaved text.
    pub fn recovery_discard(&mut self) {
        self.discarded = true;
        self.rec_first = None;
        self.recovery.delete(&self.path);
    }

    /// Puts recovered text into the fresh tab as an ordinary unsaved edit; the file on disk is not touched.
    pub(super) fn restore(&mut self, text: String, base: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.text(cx);
        // A missing file opens as empty text: recovered empty text is still a file to write, not the same text.
        let missing = !self.backend.exists(&self.path);
        if current == text && !missing {
            return self.recovery.delete(&self.path);
        }
        if self.read_only {
            // It was typed into, so it was writable then (unlocked, or a library file opened before the libraries
            // were known): the recovered text is the only copy of those edits. Unlocked as Make Writable does; if
            // that fails the entry stays for the next start.
            let path = self.path.clone();
            let task = self
                .backend
                .call(cx, move |host, w| async move { ops::fs::fs_set_writable(&host, &w, path, true).await });
            cx.spawn_in(window, async move |this, cx| {
                if let Ok(false) = task.await {
                    this.update_in(cx, |v, window, cx| {
                        v.set_read_only(false, cx);
                        v.restore(text, base, window, cx);
                    })
                    .ok();
                }
            })
            .detach();
            return;
        }
        if missing {
            (self.gone, self.conflict) = (true, Some(true));
        } else if !self.backend_dirty && base.is_some_and(|b| b != recovery::hash(&current)) {
            self.conflict = Some(false);
        }
        self.base = base;
        if current != text {
            self.idle_skip = true;
            self.state.update(cx, |state, cx| {
                state.set_selected_range(0..state.text().len(), cx);
                state.replace(text, window, cx);
            });
        }
        self.recovery_touch(cx);
        cx.notify();
    }

    pub fn reload_from_disk(&mut self, cx: &mut Context<Self>) {
        if let Some(owner) = self.owner.as_ref().and_then(|o| o.upgrade()) {
            return owner.update(cx, |v, cx| v.reload_from_disk(cx));
        }
        self.reload_wanted = true;
        self.idle_refused = false;
        self.pump(cx);
    }

    /// The saved revision of `go_mod` when this editor shows it, for [`Self::tidy_done`].
    pub fn tidy_revision(&self, go_mod: &Path) -> Option<u64> {
        (self.path == go_mod).then_some(self.edits_at_save)
    }

    /// `go mod tidy` succeeded on `go_mod` as saved at `revision`: its banner goes away, unless it was saved since.
    pub fn tidy_done(&mut self, go_mod: &Path, revision: u64, cx: &mut Context<Self>) {
        if self.tidy_due && self.path == go_mod && self.edits_at_save == revision {
            self.tidy_due = false;
            cx.notify();
        }
    }

    /// Keeps the text over what is on disk. Automatic saves would still be refused, and ask again: they wait for an
    /// explicit save or a reload.
    pub fn keep_mine(&mut self, cx: &mut Context<Self>) {
        self.conflict = None;
        match self.owner.as_ref().and_then(|o| o.upgrade()) {
            Some(owner) => owner.update(cx, |v, _| v.idle_refused = true),
            None => self.idle_refused = true,
        }
        cx.notify();
    }

    /// The text when the save under way may clean it.
    pub(super) fn cleanable(&self, cx: &App) -> Option<String> {
        let state = self.state.read(cx);
        // An edit of its own would end what is going on: an input method's composition, the tab stops of a snippet,
        // and in a save nobody asked for, Redo and the undo of a refactoring.
        let busy = state.is_composing() || self.snippet.is_some() || self.rename_active();
        let automatic = self.save_auto && (state.can_redo() || self.refactoring() || self.conflict.is_some());
        let unsaved = self.backend_dirty || self.gone || self.spaces_left && !self.save_auto;
        if self.read_only || self.save_idle || busy || automatic || !unsaved {
            return None;
        }
        Some(self.text(cx)).filter(|text| ide_edit::saveclean::may_clean(text))
    }

    /// Takes the spaces out before the file is written; `true` when the text changed. The carets keep their place, and
    /// the change is undone together with the edit before it.
    pub(super) fn clean(
        &mut self,
        found: &ide_edit::saveclean::Cleaning,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let text = self.text(cx);
        let ends = |state: &EditorState| {
            crate::edit::actions::selections(state).into_iter().flat_map(|s| [s.anchor, s.head]).collect::<Vec<_>>()
        };
        let mut carets = ends(self.state.read(cx));
        for view in self.sibling_views.iter().filter_map(|v| v.upgrade()) {
            carets.extend(ends(view.read(cx).state.read(cx)));
        }
        let (edits, left) = ide_edit::saveclean::plan(found, &text, &carets, self.save_auto);
        self.spaces_left = left;
        if edits.is_empty() {
            return false;
        }
        let refactored = self.refactor.is_some();
        // Not typing: the pause after which a Rust file is saved does not start again.
        self.idle_skip = true;
        let before = self.edits;
        self.state.update(cx, |state, cx| {
            let land = |at| ide_edit::saveclean::caret_after(&edits, at);
            let sels = crate::edit::actions::selections(state)
                .into_iter()
                .map(|s| crate::edit::actions::Sel { anchor: land(s.anchor), head: land(s.head) })
                .collect();
            crate::edit::actions::apply(state, crate::edit::actions::Out { edits, sels }, window, cx);
            if !refactored {
                state.join_history_steps();
            }
        });
        self.edits == before && *self.state.read(cx).text() != text.as_str()
    }

    fn save_started(&mut self, cx: &mut Context<Self>) {
        self.saves += 1;
        self.typed = None;
        cx.notify();
    }

    /// Saves started on the document and whether one is under way, as the view that owns saving has them.
    pub(super) fn save_state(&self, cx: &App) -> (u32, bool) {
        match self.owner.as_ref().and_then(|o| o.upgrade()) {
            Some(owner) => owner.read(cx).save_state(cx),
            None => (self.saves, self.saving || self.save_wanted),
        }
    }
}

/// An action on save (Tools › Actions on Save; Reformat Code on save is `editor.formatOnSave`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SaveStep {
    OptimizeImports,
    Rearrange,
    /// The first source action of this kind (or below it) of the n-th server that offers one.
    Source(&'static str, usize),
    Reformat,
    /// Settings › Files: trailing spaces and the last line break ([`ide_edit::saveclean`]).
    Clean,
}

/// TypeScript and JavaScript: their Optimize Imports removes unused imports first.
pub(crate) fn is_script_language(language: &str) -> bool {
    matches!(language, "typescript" | "typescriptreact" | "javascript" | "javascriptreact")
}

/// The edits of `action` to the file `path`, resolved first when the server leaves them to `codeAction/resolve`.
async fn action_edits(
    host: &ide_host::Host,
    window: &str,
    doc: DocId,
    path: &Path,
    action: Option<ide_lsp::types::CodeAction>,
) -> ide_core::IdeResult<Vec<ide_core::TextEdit>> {
    let edit = match action {
        Some(a) if a.edit.is_none() => ide_host::ops::lsp::lsp_resolve_code_action(host, window, doc, a).await?.edit,
        a => a.and_then(|a| a.edit),
    };
    Ok(edit
        .into_iter()
        .flat_map(|e| e.files)
        .filter_map(|f| match f {
            FileEdit::Edit { path: p, edits, .. } if p == path => Some(edits),
            _ => None,
        })
        .flatten()
        .collect())
}

/// The first enabled action of kind `kind` or below of the `nth` server (in answer order) that offers one.
pub(crate) fn nth_server_action(
    found: Vec<ide_lsp::types::CodeAction>,
    kind: &str,
    nth: usize,
) -> Option<ide_lsp::types::CodeAction> {
    let below = format!("{kind}.");
    let mut servers = Vec::new();
    found
        .into_iter()
        .filter(|a| {
            a.disabled_reason.is_none() && a.kind.as_deref().is_some_and(|k| k == kind || k.starts_with(&below))
        })
        .find(|a| {
            if !servers.contains(&a.server) {
                servers.push(a.server);
            }
            servers.len() == nth + 1 && servers[nth] == a.server
        })
}

/// The first enabled action of kind `source.organizeImports` or below; servers may answer with other kinds too.
pub(crate) fn organize_imports_action(found: Vec<ide_lsp::types::CodeAction>) -> Option<ide_lsp::types::CodeAction> {
    found.into_iter().find(|a| {
        a.disabled_reason.is_none()
            && a.kind
                .as_deref()
                .is_some_and(|k| k == "source.organizeImports" || k.starts_with("source.organizeImports."))
    })
}

/// The edits `step` makes to `doc` as the host has it.
pub(crate) async fn save_step(
    host: &ide_host::Host,
    window: &str,
    doc: DocId,
    step: SaveStep,
    format: crate::edit::indent::Indent,
) -> ide_core::IdeResult<ide_core::Rearrangement> {
    let plain = |edits: Vec<ide_core::TextEdit>| ide_core::Rearrangement { edits, moves: Vec::new() };
    match step {
        SaveStep::OptimizeImports => {
            let path = ops::doc::doc_snapshot(host, window, doc).await?.path;
            let at = Pos::new(0, 0);
            let kinds = vec!["source.organizeImports".to_owned()];
            let found =
                ide_host::ops::lsp::lsp_code_actions(host, window, doc, ide_core::Range { start: at, end: at }, kinds)
                    .await?;
            action_edits(host, window, doc, &path, organize_imports_action(found)).await.map(plain)
        }
        SaveStep::Rearrange => ops::doc::doc_rearrange(host, window, doc).await,
        SaveStep::Source(kind, nth) => {
            let path = ops::doc::doc_snapshot(host, window, doc).await?.path;
            let at = Pos::new(0, 0);
            let range = ide_core::Range { start: at, end: at };
            let found = ide_host::ops::lsp::lsp_code_actions(host, window, doc, range, vec![kind.to_owned()]).await?;
            action_edits(host, window, doc, &path, nth_server_action(found, kind, nth)).await.map(plain)
        }
        SaveStep::Reformat => {
            let options = ide_lsp::types::FormatOptions {
                tab_size: format.tab_size as u32,
                insert_spaces: format.insert_spaces,
                on_save: true,
                tool: None,
            };
            ide_host::ops::lsp::lsp_format(host, window, doc, None, options).await.map(plain)
        }
        SaveStep::Clean => Ok(plain(Vec::new())),
    }
}

/// What the save of `text` cleans, by the settings and the `.editorconfig` of now.
pub(super) async fn save_cleaning(
    host: &ide_host::Host,
    window: &str,
    doc: DocId,
    base: gpui_kit::component::input::Rope,
    text: String,
    language: String,
    path: PathBuf,
) -> ide_core::IdeResult<ide_edit::saveclean::Cleaning> {
    let info = ops::doc::doc_snapshot(host, window, doc).await?;
    let settings = crate::backend::effective_settings(host, window);
    let rules = ide_edit::saveclean::Rules::new(&settings, info.editorconfig.as_ref());
    host.blocking(move || {
        let extension = path.extension().unwrap_or_default().to_string_lossy();
        Ok(ide_edit::saveclean::cleaning(&base.to_string(), &text, &language, &extension, rules))
    })
    .await
}
