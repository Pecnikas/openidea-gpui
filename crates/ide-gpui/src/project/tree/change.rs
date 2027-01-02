//! Changes to what exists: rename, delete, move, copy, paste, drop and convert.

use super::*;

/// A move of files the host made.
struct Moved {
    /// What undoes it, with the references it updated.
    id: u32,
    /// The files with those references, by their paths after the move.
    edited: Vec<PathBuf>,
}

impl Tree {
    /// Tells the window about new files; none of them is left in a closed parent.
    pub(super) fn announce(&mut self, created: Vec<PathBuf>, cx: &mut Context<Self>) {
        if self.nesting {
            self.fresh.extend(created.iter().cloned());
            self.rebuild();
        }
        cx.emit(TreeEvent::Created(created));
    }

    pub(super) fn after(
        &mut self,
        task: Task<ide_core::IdeResult<()>>,
        reload: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.after_with(task, reload, window, cx, move |this, (), window, cx| done(this, window, cx));
    }

    pub(super) fn after_with<T: 'static>(
        &mut self,
        task: Task<ide_core::IdeResult<T>>,
        reload: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(value) => done(this, value, window, cx),
                Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {}
                Err(e) => {
                    this.overlay.update(cx, |o, cx| o.notify(Level::Error, e.message, cx));
                    this.load(reload, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The project root and the extra top-level folders cannot be renamed, moved or deleted from the tree.
    pub(super) fn is_fixed(&self, path: &Path) -> bool {
        self.root.as_deref() == Some(path)
            || self.panes.virtuals.contains_key(path)
            || self.extras.iter().any(|e| e.path == path)
            || path.starts_with(libraries_node())
            || self.libs.iter().flatten().any(|(l, _)| path == l)
            || self.is_read_only(path)
    }

    /// Whether `path` is, or lies in, an archive, a library or an SDK, which nothing is written to. An SDK folder
    /// that holds the project itself is what the user develops.
    pub fn is_read_only(&self, path: &Path) -> bool {
        let holds_project = |dir: &Path| self.root.as_ref().is_some_and(|root| root.starts_with(dir));
        let mut sdk_roots = self.sdks.iter().flatten().flat_map(|g| &g.roots).map(|r| &*r.path);
        path.starts_with(libraries_node())
            || ide_vfs::is_archive_path(path)
            || sdk_roots.any(|r| path.starts_with(r) && !holds_project(r))
            || self.library_roots.contains(path)
    }

    /// Whether Copy takes `path`: a file or folder on disk below the project's folder or in a library.
    fn is_copyable(&self, path: &Path) -> bool {
        let row = self.root.as_deref() == Some(path) || self.panes.virtuals.contains_key(path);
        !row && !path.starts_with(libraries_node()) && !ide_vfs::is_archive_path(path)
    }

    pub(super) fn deny_write(&self, dir: &Path, cx: &mut Context<Self>) -> bool {
        let denied = self.is_read_only(dir);
        if denied {
            self.overlay.update(cx, |o, cx| o.notify(Level::Error, "External libraries are read-only", cx));
        }
        denied
    }

    fn selected_item(&self, cx: &mut Context<Self>) -> Option<PathBuf> {
        let path = self.selected.clone().filter(|p| !self.is_fixed(p));
        if path.is_none() {
            self.overlay.update(cx, |o, cx| o.notify(Level::Info, "Select a file or folder first", cx));
        }
        path
    }

    pub(super) fn blocked_by_unsaved(&self, path: &Path, cx: &mut Context<Self>) -> bool {
        let blocked = self.editors.read(cx).dirty_under(path, cx);
        if blocked {
            self.overlay
                .update(cx, |o, cx| o.notify(Level::Warning, "Save or close the unsaved files in it first", cx));
        }
        blocked
    }

    pub fn rename_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.selected_item(cx) else { return };
        if self.blocked_by_unsaved(&path, cx) {
            return;
        }
        let folder = self.rows.iter().any(|r| r.path == path && r.dir);
        let this = cx.entity();
        let current = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let prompt = Prompt {
            title: "Rename".into(),
            body: path.display().to_string(),
            input: Some(current),
            choices: vec![
                Choice::new("Rename", move |name, window, cx| {
                    let name = name.unwrap_or_default().trim().to_owned();
                    this.update(cx, |t, cx| t.rename(path, name, window, cx));
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| match folder {
            true => o.ask(prompt, window, cx),
            false => o.ask_file_name(prompt, window, cx),
        });
    }

    fn rename(&mut self, from: PathBuf, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(message) = valid_name(&name) {
            return self.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx));
        }
        let Some(parent) = from.parent().map(Path::to_path_buf) else { return };
        let to = parent.join(&name);
        if to == from {
            return;
        }
        // Asked now: a file system event about the move may close the tabs before the move reports back.
        let tabs = self.tabs_under(std::slice::from_ref(&from), cx);
        // As a move: the language servers update what refers to the file (imports), and one Undo (in the tab of the
        // renamed file or of a file whose imports changed, or in the tree) takes back both.
        let task = self.backend.call(cx, {
            let (from, to) = (from.clone(), to.clone());
            move |host, w| async move {
                let list = vec![ide_core::FileMove { from: from.into(), to: to.into() }];
                let request = ide_core::RequestId::next();
                ops::refactor::refactor_file_move_edits(&host, &w, request, list).await
            }
        });
        let task = self.while_moving(task, cx);
        self.after_with(task, parent, window, cx, move |this, found, window, cx| {
            // Nothing has been renamed yet, so there is nothing to take back.
            if this.moving.take() == Some(true) {
                return;
            }
            if found.errors.is_empty() {
                return this.finish_rename(from, to, tabs, found.edit, window, cx);
            }
            // A failed server may have missed references. Do not move anything until the user
            // decides. Retry asks every server again and discards the previous partial edits.
            let retry = cx.weak_entity();
            let proceed = retry.clone();
            let source = from.clone();
            let prompt = Prompt {
                title: "Import updates incomplete".into(),
                body: crate::app::locale::messages(
                    "{errors}\n\nNothing has been renamed. Retry checking references for {path} or rename with the available updates?",
                    &[("errors", &found.errors.join("\n")), ("path", &from.display().to_string())],
                ),
                input: None,
                choices: vec![
                    Choice::new("Retry", move |_, window, cx| {
                        retry.update(cx, |tree, cx| tree.rename(source, name, window, cx)).ok();
                    })
                    .primary(),
                    Choice::new("Rename Anyway", move |_, window, cx| {
                        proceed.update(cx, |tree, cx| {
                            tree.finish_rename(from, to, tabs, found.edit, window, cx);
                        }).ok();
                    }),
                    Choice::cancel(),
                ],
            };
            this.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        });
    }

    fn finish_rename(
        &mut self,
        from: PathBuf,
        to: PathBuf,
        tabs: Vec<PathBuf>,
        edit: ide_core::WorkspaceEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(parent) = from.parent().map(Path::to_path_buf) else { return };
        let editors = self.editors.clone();
        let list = vec![ide_core::FileMove { from: from.clone().into(), to: to.clone().into() }];
        let task = self.start_move(list, edit, "Rename", cx);
        self.after_with(task, parent.clone(), window, cx, move |this, Moved { id, edited }, window, cx| {
            let undo = this.take_undo_of_move(cx);
            let open = |cx: &mut Context<Self>| editors.read(cx).tabs().iter().any(|v| v.read(cx).path == from);
            // A tab typed in since the check stays as it is; a clean one comes back under the new name.
            editors.update(cx, |a, cx| a.forget_under(&from, window, cx));
            let reopen = !undo && tabs.contains(&from) && !open(cx) && this.backend.is_file(&to);
            if reopen {
                editors.update(cx, |a, cx| a.open(to.clone(), None, window, cx));
            }
            editors.update(cx, |a, cx| a.file_moved(id, &edited, reopen.then(|| to.clone()), cx));
            this.remember(Renamed {
                id,
                restored: from.clone(),
                moves: vec![(from, to.clone())],
                reload: vec![parent.clone()],
                closed: if undo { tabs } else { Vec::new() },
                stuck: false,
            });
            this.selected = Some(to);
            this.load(parent, window, cx);
            if undo {
                this.undo_rename(Some(id), window, cx);
            }
        });
    }

    fn remember(&mut self, renamed: Renamed) {
        self.renamed.push(renamed);
        let old = self.renamed.len().saturating_sub(ide_workspace::file_moves::MAX_RECORDS);
        self.renamed.drain(..old);
    }

    /// The open files that are, or lie in, one of `paths`.
    fn tabs_under(&self, paths: &[PathBuf], cx: &App) -> Vec<PathBuf> {
        let open = self.editors.read(cx).tabs().iter().map(|v| v.read(cx).path.clone());
        open.filter(|p| paths.iter().any(|moved| p.starts_with(moved))).collect()
    }

    /// Until `task`, a step of a rename or move, is done, Undo in the tree is meant for that one. What ends the move
    /// takes `moving`; a step that fails ends it here.
    fn while_moving<T: 'static>(
        &mut self,
        task: Task<ide_core::IdeResult<T>>,
        cx: &mut Context<Self>,
    ) -> Task<ide_core::IdeResult<T>> {
        self.moving.get_or_insert(false);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            if result.is_err() {
                this.update(cx, |this, _| this.moving = None).ok();
            }
            result
        })
    }

    /// The move is done: whether undo was chosen meanwhile, here or in an editor. To ask before the tabs of the moved
    /// files close.
    fn take_undo_of_move(&mut self, cx: &mut Context<Self>) -> bool {
        let in_editor = self.editors.update(cx, |a, cx| a.take_file_move_undo(cx));
        self.moving.take() == Some(true) || in_editor
    }

    /// Moves the files and updates the references to them with `edit`.
    fn start_move(
        &mut self,
        list: Vec<ide_core::FileMove>,
        edit: ide_core::WorkspaceEdit,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> Task<ide_core::IdeResult<Moved>> {
        let references: Vec<PathBuf> = edit
            .files
            .iter()
            .filter_map(|f| match f {
                ide_core::FileEdit::Edit { path, .. } => Some(path.to_path_buf()),
                _ => None,
            })
            .collect();
        // An undo pressed in one of them before the move is done waits for it.
        self.editors.update(cx, |a, cx| a.file_move_begins(&references, cx));
        // The host checks the paths before it changes anything: in a remote window they are not on this computer.
        let task = self.backend.call_behind_events(cx, move |host, w| async move {
            let edited = references.iter().map(|path| ide_workspace::file_moves::moved_path(path, &list)).collect();
            let id = ops::refactor::refactor_move_files(&host, &w, list, edit, label.into()).await?;
            Ok(Moved { id, edited })
        });
        let task = self.while_moving(task, cx);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            if result.is_err() {
                this.update(cx, |this, cx| this.editors.update(cx, |a, cx| a.file_move_failed(cx))).ok();
            }
            result
        })
    }

    /// Undo of the last rename or move, or of `id` when it comes from a tab that one left: the files get their names and
    /// places back and the references it updated their text, through the host's file move undo; their tabs follow them.
    pub(super) fn undo_rename(&mut self, id: Option<u32>, window: &mut Window, cx: &mut Context<Self>) {
        if self.undoing {
            return;
        }
        if let (None, Some(asked)) = (id, &mut self.moving) {
            *asked = true;
            return;
        }
        let at = match id {
            Some(id) => self.renamed.iter().rposition(|r| r.id == id),
            None => self.renamed.len().checked_sub(1),
        };
        let Some(at) = at else {
            // The tab is told, so that the next undo in it is an ordinary one.
            if let Some(id) = id {
                let result = Err(ide_core::IdeError::not_found("The move can no longer be undone"));
                let event = BackendEvent::Refactored { id, redo: false, file_move: true, result };
                self.backend.events.clone().update(cx, |_, cx| cx.emit(event));
            }
            return;
        };
        let mut record = self.renamed.remove(at);
        self.undoing = true;
        let id = record.id;
        // Asked now: the watcher may close the tab of the file that goes before the undo reports back.
        let mut shown: Vec<PathBuf> = self.editors.read(cx).tabs().iter().map(|v| v.read(cx).path.clone()).collect();
        shown.extend(self.editors.update(cx, |a, _| a.take_reopening(id)));
        self.editors.update(cx, |a, cx| a.pause_for(id, true, cx));
        let task = self.backend.call_behind_events(cx, move |host, w| async move {
            let result = ops::refactor::refactor_undo_file_move(&host, &w, id).await;
            // A file that is gone is "not found" as well: only the host knows whether it still has the move.
            let kept = result.is_err() && ops::refactor::refactor_can_undo_file_move(&host, &w, id).unwrap_or(true);
            Ok((result, kept))
        });
        let (editors, events) = (self.editors.clone(), self.backend.events.clone());
        cx.spawn_in(window, async move |this, cx| {
            let (result, mut kept) = task.await.unwrap_or_else(|e| (Err(e), true));
            this.update_in(cx, |this, window, cx| {
                this.undoing = false;
                match &result {
                    Ok(outcome) => {
                        for (from, to) in &record.moves {
                            editors.update(cx, |a, cx| a.forget_under(to, window, cx));
                            if shown.contains(to) && this.backend.is_file(from) {
                                editors.update(cx, |a, cx| a.open(from.clone(), None, window, cx));
                            }
                        }
                        for path in &record.closed {
                            let open = editors.read(cx).tabs().iter().any(|v| v.read(cx).path == *path);
                            if !open && this.backend.is_file(path) {
                                editors.update(cx, |a, cx| a.open(path.clone(), None, window, cx));
                            }
                        }
                        if !outcome.conflicts.is_empty() {
                            let files: Vec<String> =
                                outcome.conflicts.iter().map(|p| p.0.display().to_string()).collect();
                            let text = format!("Changed since, so kept as they are:\n{}", files.join("\n"));
                            this.overlay.update(cx, |o, cx| o.notify(Level::Warning, text, cx));
                        }
                        this.selected = Some(record.restored.clone());
                    }
                    Err(e) => {
                        for path in &record.closed {
                            let moved = record.moves.iter().find(|(from, _)| from == path);
                            if let Some((_, to)) = moved.filter(|(_, to)| this.backend.is_file(to)) {
                                editors.update(cx, |a, cx| a.open(to.clone(), None, window, cx));
                            }
                        }
                        let mut text = e.message.clone();
                        if record.stuck
                            && at == this.renamed.len()
                            && let Some(before) = this.renamed.last()
                        {
                            kept = false;
                            let path = before.restored.display();
                            text += &format!("\nThe next Undo in the Project tree takes back the move of {path}.");
                        }
                        this.overlay.update(cx, |o, cx| o.notify(Level::Error, text, cx));
                    }
                }
                for folder in &record.reload {
                    this.load(folder.clone(), window, cx);
                }
                // The next Undo in the tree must not take back the move before it instead, without a word.
                if kept {
                    record.stuck = true;
                    this.renamed.insert(at.min(this.renamed.len()), record);
                }
                let result = result.map(drop);
                events
                    .update(cx, |_, cx| cx.emit(BackendEvent::Refactored { id, redo: false, file_move: true, result }));
            })
            .ok();
        })
        .detach();
    }

    /// What the context menu offers for `path`: `Some(true)` converts a Python module to a package, `Some(false)` a
    /// package to a module.
    pub(super) fn python_conversion(&self, path: &Path) -> Option<bool> {
        if self.is_fixed(path) {
            return None;
        }
        let row = self.rows.iter().find(|r| r.path.as_path() == path)?;
        if row.dir {
            return self.backend.is_file(&path.join("__init__.py")).then_some(false);
        }
        let stem = path.file_name()?.to_str()?.strip_suffix(".py")?;
        let name = !stem.is_empty() && !stem.starts_with(|c: char| c.is_ascii_digit());
        let name = name && stem.chars().all(|c| c == '_' || c.is_alphanumeric());
        (name && !matches!(stem, "__init__" | "__main__" | "conftest")).then_some(true)
    }

    /// The conversion actions act on a single selected item the menu would offer that conversion for.
    pub(super) fn convert_action(&mut self, to_package: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let [path] = self.selection().as_slice()
            && self.python_conversion(path) == Some(to_package)
        {
            self.convert_python(path.clone(), window, cx);
        }
    }

    /// Converts a Python module to a package or back: asks the host what it would do, shows that, and moves the file
    /// as one step that Undo takes back like a rename.
    pub(super) fn convert_python(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.blocked_by_unsaved(&path, cx) {
            return;
        }
        let Some(parent) = path.parent().map(Path::to_path_buf) else { return };
        let task = self.backend.call(cx, {
            let path = path.clone();
            move |host, w| async move { ops::refactor::refactor_check_python_conversion(&host, &w, path).await }
        });
        self.after_with(task, parent, window, cx, move |this, plan, window, cx| {
            if let Some(why) = &plan.refusal {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let text = format!("Cannot convert {name}: {why}");
                return this.overlay.update(cx, |o, cx| o.notify(Level::Warning, text, cx));
            }
            let body = conversion_body(&plan, this.root.as_deref());
            let (title, go) = match (plan.to_package, plan.unsafe_imports.is_empty()) {
                (true, _) => ("Convert to Python Package", "Convert"),
                (false, true) => ("Convert to Python Module", "Convert"),
                (false, false) => ("Convert to Python Module", "Convert Anyway"),
            };
            let this_entity = cx.entity();
            let prompt = Prompt {
                title: title.into(),
                body,
                input: None,
                choices: vec![
                    Choice::new(go, move |_, window, cx| {
                        this_entity.update(cx, |t, cx| t.finish_convert(path, plan, window, cx));
                    })
                    .primary(),
                    Choice::cancel(),
                ],
            };
            this.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        });
    }

    fn finish_convert(
        &mut self,
        path: PathBuf,
        plan: ops::refactor::PythonConversion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The prompt may have been open while the user typed.
        if self.blocked_by_unsaved(&path, cx) {
            return;
        }
        let Some(m) = plan.moves.first() else { return };
        let (from, to) = (m.from.to_path_buf(), m.to.to_path_buf());
        let Some(reload) = path.parent().map(Path::to_path_buf) else { return };
        let was_open = self.editors.read(cx).tabs().iter().any(|v| v.read(cx).path == from);
        let edited = if plan.edit.files.is_empty() { Vec::new() } else { vec![to.clone()] };
        let task = self.backend.call_behind_events(cx, {
            let path = path.clone();
            move |host, w| async move { ops::refactor::refactor_convert_python(&host, &w, path).await }
        });
        let task = self.while_moving(task, cx);
        let editors = self.editors.clone();
        let shown = to.parent().filter(|_| plan.to_package).unwrap_or(&to).to_path_buf();
        self.after_with(task, reload.clone(), window, cx, move |this, id, window, cx| {
            let undo = this.take_undo_of_move(cx);
            let open = |cx: &mut Context<Self>| editors.read(cx).tabs().iter().any(|v| v.read(cx).path == from);
            editors.update(cx, |a, cx| a.forget_under(&from, window, cx));
            let reopen = !undo && was_open && !open(cx) && this.backend.is_file(&to);
            if reopen {
                editors.update(cx, |a, cx| a.open(to.clone(), None, window, cx));
            }
            editors.update(cx, |a, cx| a.file_moved(id, &edited, reopen.then(|| to.clone()), cx));
            this.remember(Renamed {
                id,
                closed: if undo && was_open { vec![from.clone()] } else { Vec::new() },
                moves: vec![(from, to)],
                reload: vec![reload.clone()],
                restored: path,
                stuck: false,
            });
            this.selected = Some(shown);
            this.load(reload, window, cx);
            if undo {
                this.undo_rename(Some(id), window, cx);
            }
        });
    }

    pub fn delete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self.selection().into_iter().filter(|p| !self.is_fixed(p)).collect();
        if paths.is_empty() {
            return self.overlay.update(cx, |o, cx| o.notify(Level::Info, "Select a file or folder first", cx));
        }
        if paths.iter().any(|p| self.blocked_by_unsaved(p, cx)) {
            return;
        }
        let this = cx.entity();
        let title = match paths.as_slice() {
            [one] => crate::app::locale::message(
                "Delete {name}?",
                "name",
                &one.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            ),
            many => crate::app::locale::message("Delete {count} items?", "count", &many.len().to_string()),
        };
        let prompt = Prompt {
            title,
            body: "They move to the trash.".into(),
            input: None,
            choices: vec![
                Choice::new("Delete", move |_, window, cx| this.update(cx, |t, cx| t.delete(paths, false, window, cx)))
                    .danger(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Moves `paths` to the Trash; `permanently`, chosen after the Trash refused them, deletes them.
    fn delete(&mut self, paths: Vec<PathBuf>, permanently: bool, window: &mut Window, cx: &mut Context<Self>) {
        let task = self.backend.call(cx, {
            let paths = paths.clone();
            move |host, w| async move {
                let errors = ops::fs::fs_delete_files(&host, &w, paths.clone(), permanently).await?;
                let mut gone = Vec::new();
                let mut failures = Vec::new();
                for (path, error) in paths.into_iter().zip(errors) {
                    match error {
                        None => gone.push(path),
                        Some(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {}
                        Some(e) => failures.push((path, e)),
                    }
                }
                Ok((gone, failures))
            }
        });
        let editors = self.editors.clone();
        let reload = paths.first().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_default();
        self.after_with(task, reload, window, cx, move |this, (gone, failures), window, cx| {
            let (refused, failures): (Vec<_>, Vec<_>) = failures.into_iter().partition(|(_, e)| no_trash(e));
            // What the Trash refused is still there, and stays selected.
            this.selected = refused.first().map(|(path, _)| path.clone());
            for path in gone.iter() {
                editors.update(cx, |a, cx| a.forget_under(path, window, cx));
            }
            for parent in paths.iter().filter_map(|p| p.parent()).collect::<std::collections::BTreeSet<_>>() {
                this.load(parent.to_path_buf(), window, cx);
            }
            for (_, e) in failures {
                this.overlay.update(cx, |o, cx| o.notify(Level::Error, e.message, cx));
            }
            cx.emit(TreeEvent::Deleted(gone));
            if let Some((_, e)) = refused.first() {
                let reason = e.message.clone();
                let paths: Vec<PathBuf> = refused.into_iter().map(|(path, _)| path).collect();
                let tree = cx.entity();
                let prompt = delete_permanently_prompt(paths, &reason, move |paths, window, cx| {
                    tree.update(cx, |t, cx| t.delete(paths, true, window, cx))
                });
                this.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
            }
        });
    }
}

/// Whether a delete failed because the item cannot go to a Trash; the item is still in place.
pub(crate) fn no_trash(e: &ide_core::IdeError) -> bool {
    e.data == Some(ide_core::error::ErrorData::TrashUnavailable)
}

/// Asks whether to delete `paths`, which the Trash refused for `reason`, for good.
pub(crate) fn delete_permanently_prompt(
    paths: Vec<PathBuf>,
    reason: &str,
    delete: impl FnOnce(Vec<PathBuf>, &mut Window, &mut App) + 'static,
) -> Prompt {
    let title = match paths.as_slice() {
        [one] => crate::app::locale::message(
            "Delete {name} permanently?",
            "name",
            &one.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        ),
        many => crate::app::locale::message("Delete {count} items permanently?", "count", &many.len().to_string()),
    };
    Prompt {
        title,
        body: crate::app::locale::message(
            "They could not be moved to the Trash: {reason}\nThis cannot be undone.",
            "reason",
            reason,
        ),
        input: None,
        choices: vec![
            Choice::new("Delete Permanently", move |_, window, cx| delete(paths, window, cx)).danger(),
            Choice::cancel(),
        ],
    }
}

impl Tree {
    /// The shortcuts of Cut, Copy and Paste; in the name editor they belong to its text.
    pub(super) fn clipboard(&mut self, command: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.inline.is_some() {
            return cx.propagate();
        }
        self.run_command(command, window, cx);
    }

    /// Copies or moves what Copy or Cut took into the selected folder; a name that is taken is never overwritten.
    pub(super) fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((paths, cut)) = self.clip.clone() else { return };
        let Some(dir) = self.target_dir() else { return };
        self.transfer(paths, dir, cut, window, cx);
        if cut {
            self.clip = None;
        }
    }

    /// The Move / Copy dialog: asks for the folder the selection goes to (relative paths start at the project root).
    pub(super) fn ask_destination(&mut self, cut: bool, window: &mut Window, cx: &mut Context<Self>) {
        let movable = |p: &PathBuf| if cut { !self.is_fixed(p) } else { self.is_copyable(p) };
        let paths: Vec<PathBuf> = self.selection().into_iter().filter(movable).collect();
        let Some(mut dir) = paths.first().and_then(|p| p.parent()).map(Path::to_path_buf) else { return };
        // A library's file is copied into the project.
        if !cut
            && self.is_read_only(&dir)
            && let Some(root) = &self.root
        {
            dir = root.clone();
        }
        self.ask_move(paths, dir, cut, window, cx);
    }

    /// The Move / Copy dialog for `paths`, with `dir` as the first answer.
    fn ask_move(&mut self, paths: Vec<PathBuf>, dir: PathBuf, cut: bool, window: &mut Window, cx: &mut Context<Self>) {
        if cut && paths.iter().any(|p| self.blocked_by_unsaved(p, cx)) {
            return;
        }
        let this = cx.entity();
        let root = self.root.clone().unwrap_or_default();
        let initial = dir.strip_prefix(&root).unwrap_or(&dir).display().to_string();
        let what = match paths.as_slice() {
            [one] => crate::app::locale::message(
                if self.rows.iter().any(|r| &r.path == one && r.dir) { "directory '{name}'" } else { "file '{name}'" },
                "name",
                &one.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            ),
            many => crate::app::locale::message("{count} items", "count", &many.len().to_string()),
        };
        let prompt = Prompt {
            title: crate::app::locale::message(if cut { "Move {what}" } else { "Copy {what}" }, "what", &what),
            body: "To directory:".into(),
            input: Some(initial),
            choices: vec![
                Choice::new(if cut { "Refactor" } else { "OK" }, move |typed, window, cx| {
                    let typed = typed.unwrap_or_default();
                    let typed = typed.trim();
                    let dir = if typed.is_empty() { root.clone() } else { root.join(typed) };
                    let dir = crate::exec::links::join_path(&dir, "");
                    this.update(cx, |t, cx| {
                        if let Some(p) = paths.iter().find(|p| dir.starts_with(p)) {
                            let message = format!("Cannot place '{}' inside itself", p.display());
                            return t.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx));
                        }
                        t.transfer(paths.clone(), dir, cut, window, cx)
                    });
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// A drop of tree rows on a folder: the Move dialog (Copy with alt) opens for them, as for Cut and Paste.
    pub(super) fn drop_on(
        &mut self,
        dir: Option<PathBuf>,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dir) = dir else { return };
        if self.deny_write(&dir, cx) {
            return;
        }
        let paths: Vec<PathBuf> =
            paths.into_iter().filter(|p| !self.is_fixed(p) && p.parent() != Some(dir.as_path())).collect();
        if !paths.is_empty() {
            self.ask_move(paths, dir, !window.modifiers().alt, window, cx);
        }
    }

    /// Files dropped from outside the window (Finder) are copied into the folder.
    pub(super) fn drop_external(
        &mut self,
        dir: Option<PathBuf>,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.backend.is_remote() {
            // The other machine would look for the paths on its own disk.
            let text = crate::app::locale::text(crate::backend::FILES_HERE).to_string();
            return self.overlay.update(cx, |o, cx| o.notify(Level::Info, text, cx));
        }
        if let Some(dir) = dir {
            self.transfer(paths, dir, false, window, cx);
        }
    }

    fn transfer(&mut self, paths: Vec<PathBuf>, dir: PathBuf, cut: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.deny_write(&dir, cx) {
            return;
        }
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| !cut || !self.is_fixed(p)).collect();
        if cut && paths.iter().any(|p| self.blocked_by_unsaved(p, cx)) {
            return;
        }
        let mut moves = Vec::new();
        for from in paths {
            let Some(name) = from.file_name().map(|n| n.to_owned()) else { continue };
            let to = dir.join(name);
            if self.backend.exists(&to) || to.starts_with(&from) {
                let message = format!("{} already exists", to.display());
                self.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx));
                continue;
            }
            moves.push((from, to));
        }
        if moves.is_empty() {
            return;
        }
        let list: Vec<_> =
            moves.iter().map(|(f, t)| ide_core::FileMove { from: f.clone().into(), to: t.clone().into() }).collect();
        if cut {
            return self.move_into(dir, moves, list, window, cx);
        }
        let task = self.backend.call(cx, {
            move |host, w| async move {
                let failed = ops::refactor::refactor_copy_files(&host, &w, list).await?;
                let (mut copied, mut errors) = (Vec::new(), Vec::new());
                for (paths, error) in moves.into_iter().zip(failed) {
                    match error {
                        None => copied.push(paths),
                        Some(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {}
                        Some(e) => errors.push(e.message),
                    }
                }
                Ok((copied, errors))
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok((copied, errors)) => {
                    if !errors.is_empty() {
                        this.overlay.update(cx, |o, cx| o.notify(Level::Error, errors.join("\n"), cx));
                    }
                    this.load(dir, window, cx);
                    if !copied.is_empty() {
                        this.announce(copied.into_iter().map(|(_, to)| to).collect(), cx);
                    }
                }
                Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {}
                Err(e) => {
                    this.overlay.update(cx, |o, cx| o.notify(Level::Error, e.message, cx));
                    this.load(dir, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn move_into(
        &mut self,
        dir: PathBuf,
        moves: Vec<(PathBuf, PathBuf)>,
        list: Vec<ide_core::FileMove>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sources: Vec<PathBuf> = moves.iter().map(|(from, _)| from.clone()).collect();
        let tabs = self.tabs_under(&sources, cx);
        let found = self.backend.call(cx, {
            let list = list.clone();
            move |host, w| async move {
                ops::refactor::refactor_file_move_edits(&host, &w, ide_core::RequestId::next(), list).await
            }
        });
        let found = self.while_moving(found, cx);
        let task = cx.spawn(async move |this, cx| {
            let found = found.await?;
            // Undo was chosen before anything moved: there is nothing to take back.
            let moving = this.update(cx, |this, cx| {
                let go = this.moving.take() != Some(true);
                go.then(|| this.start_move(list, found.edit, "Move", cx))
            });
            let moved = moving.ok().flatten().ok_or_else(ide_core::IdeError::cancelled)?.await?;
            Ok((moved, found.errors))
        });
        let editors = self.editors.clone();
        self.after_with(task, dir.clone(), window, cx, move |this, (moved, errors), window, cx| {
            let Moved { id, edited } = moved;
            let undo = this.take_undo_of_move(cx);
            if !errors.is_empty() {
                let message = format!("Some references may not have been updated\n{}", errors.join("\n"));
                this.overlay.update(cx, |o, cx| o.notify(Level::Warning, message, cx));
            }
            let mut reload = vec![dir];
            for (from, _) in &moves {
                editors.update(cx, |a, cx| a.forget_under(from, window, cx));
                reload.extend(from.parent().map(Path::to_path_buf));
            }
            editors.update(cx, |a, cx| a.file_moved(id, &edited, None, cx));
            for folder in reload.clone() {
                this.load(folder, window, cx);
            }
            let restored = moves[0].0.clone();
            let closed = if undo { tabs } else { Vec::new() };
            this.remember(Renamed { id, moves, reload, restored, closed, stuck: false });
            if undo {
                this.undo_rename(Some(id), window, cx);
            }
        });
    }
}

/// The folder a drop on a row lands in: the folder itself, the parent folder of a file.
pub fn drop_dir(path: &Path, is_dir: bool) -> Option<PathBuf> {
    if is_dir { Some(path.to_path_buf()) } else { path.parent().map(Path::to_path_buf) }
}

/// The prompt text of a Python conversion: what moves where, which relative imports change and which cannot.
fn conversion_body(plan: &ops::refactor::PythonConversion, root: Option<&Path>) -> String {
    const SHOWN: usize = 8;
    let show = |p: &Path| root.and_then(|r| p.strip_prefix(r).ok()).unwrap_or(p).display().to_string();
    let lines = |list: &[ops::refactor::ImportLine]| {
        let mut out: String = list.iter().take(SHOWN).map(|l| format!("\n  line {}: {}", l.line + 1, l.text)).collect();
        if list.len() > SHOWN {
            out += &format!("\n  and {} more", list.len() - SHOWN);
        }
        out
    };
    let moves = plan.moves.iter().map(|m| format!("{} \u{2192} {}", show(&m.from), show(&m.to)));
    let mut out: Vec<String> = moves.collect();
    if !plan.rewritten.is_empty() {
        out.push(format!("\nRelative imports that are rewritten:{}", lines(&plan.rewritten)));
    }
    if !plan.unsafe_imports.is_empty() {
        let head = "\nImports of the package itself cannot be rewritten and may stop working:";
        out.push(format!("{head}{}", lines(&plan.unsafe_imports)));
    }
    out.join("\n")
}

pub(super) fn valid_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\']) {
        return Err("Enter a name without slashes".into());
    }
    Ok(())
}
