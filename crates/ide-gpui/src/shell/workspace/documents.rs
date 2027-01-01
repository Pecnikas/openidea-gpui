//! Opening documents of other kinds than text files (notebooks, tables, disassembly, database objects), and keeping open
//! files in step with the disk.

use super::*;

/// A document that opens is looked at this often, and this many times, until the host and the editor agree on its text.
const SYNC_POLL: Duration = Duration::from_millis(50);
const SYNC_TRIES: usize = 100;

impl Workspace {
    /// The notebook editor of `path`, when its tab is open.
    pub fn notebook(&self, path: &Path, cx: &App) -> Option<Entity<crate::lang::py::notebook::NotebookView>> {
        self.editors.read(cx).extra(&crate::lang::py::notebook::tab_key(path)).and_then(|v| v.downcast().ok())
    }

    /// The open notebook at `path`, however the tab was opened (the host's paths are canonical).
    fn notebook_at(&self, path: &Path, cx: &App) -> Option<Entity<crate::lang::py::notebook::NotebookView>> {
        let area = self.editors.read(cx);
        area.extra_keys()
            .iter()
            .filter_map(|key| area.extra(key)?.downcast::<crate::lang::py::notebook::NotebookView>().ok())
            .find(|v| v.read(cx).is_at(path))
    }

    /// Opens a CSV or TSV file too large for the editor in a tab that reads it page by page.
    pub(super) fn open_large_table(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let title = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (key, backend) = (crate::database::csvpreview::tab_key(&path), self.backend.clone());
        let icon = crate::ui::icons::file_icon_name(&title);
        let view = self.editors.update(cx, |a, cx| {
            let make = |cx: &mut Context<EditorArea>| {
                cx.new(|cx| crate::database::csvpreview::CsvPreview::new(backend, path, cx)).into()
            };
            a.open_extra(&key, title, icon, make, cx)
        });
        if let Ok(view) = view.downcast::<crate::database::csvpreview::CsvPreview>() {
            window.focus(&view.focus_handle(cx), cx);
        }
    }

    /// Opens the value of `expression` in the stopped Python program as a table.
    pub fn open_array(
        &mut self,
        debugger: Entity<crate::debugger::debug::Debugger>,
        expression: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::debugger::debug::ArrayView;
        let key = crate::debugger::debug::array_tab_key(&expression);
        let view = self.editors.update(cx, |a, cx| {
            let title = expression.clone();
            let make =
                |cx: &mut Context<EditorArea>| cx.new(|cx| ArrayView::new(debugger, expression, window, cx)).into();
            a.open_extra(&key, title, "db-table", make, cx)
        });
        if let Ok(view) = view.downcast::<ArrayView>() {
            view.update(cx, |v, cx| v.reopen(cx));
            window.focus(&view.focus_handle(cx), cx);
        }
    }

    pub fn open_assembly(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let title = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (key, backend, weak) =
            (crate::lang::dotnet::assembly::tab_key(&path), self.backend.clone(), cx.weak_entity());
        let prompts = self.tool_prompts.clone();
        let view = self.editors.update(cx, |a, cx| {
            let make = |cx: &mut Context<EditorArea>| {
                cx.new(|cx| crate::lang::dotnet::assembly::AssemblyView::new(weak, prompts, backend, path, cx)).into()
            };
            a.open_extra(&key, title, "file-binary", make, cx)
        });
        if let Ok(view) = view.downcast::<crate::lang::dotnet::assembly::AssemblyView>() {
            window.focus(&view.focus_handle(cx), cx);
        }
    }

    /// Opens `path` in the notebook editor: a tab of its cells, whose runs the Jupyter Variables tool window follows.
    pub fn open_notebook(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let key = crate::lang::py::notebook::tab_key(&path);
        let title = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (backend, intel) = (self.backend.clone(), self.intel.clone());
        let mut made = None;
        let view = self.editors.update(cx, |a, cx| {
            a.open_extra(
                &key,
                title,
                "file-jupyter",
                |cx| {
                    let view = cx.new(|cx| {
                        crate::lang::py::notebook::NotebookView::new(backend, intel, path.clone(), window, cx)
                    });
                    made = Some(view.clone());
                    view.into()
                },
                cx,
            )
        });
        if let Some(view) = made {
            cx.subscribe(&view, move |this, view, event: &crate::lang::py::notebook::NotebookEvent, cx| {
                use crate::lang::py::notebook::NotebookEvent as E;
                let panel = this.variables_panel();
                match event {
                    E::Changed => {
                        let title = view.read(cx).title(cx);
                        this.editors.update(cx, |a, cx| a.set_extra_title(&key, title, cx));
                    }
                    E::Ran(id) => panel.update(cx, |p, cx| p.refresh(id.clone(), cx)),
                    E::KernelGone(id) => panel.update(cx, |p, cx| p.forget(id, cx)),
                }
            })
            .detach();
        }
        if let Ok(view) = view.downcast::<crate::lang::py::notebook::NotebookView>() {
            window.focus(&view.focus_handle(cx), cx);
        }
    }

    pub(super) fn reset_database(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editors.update(cx, |a, cx| {
            for key in a.extra_keys().into_iter().filter(|k| k.starts_with("db-")) {
                a.close_extra_asking(&key, window, cx);
            }
        });
        self.database_panel().update(cx, |d, cx| d.reset(cx));
    }

    pub fn database_panel(&self) -> Entity<crate::database::db::DatabasePanel> {
        self.panel(ToolId::Database).downcast().expect("the database panel")
    }

    /// Opens the query console of `source` in an editor tab (or brings its tab to the front).
    pub fn open_db_console(&mut self, source: ide_db::DataSource, window: &mut Window, cx: &mut Context<Self>) {
        let key = crate::database::db::console_key(&source.id);
        let title = format!("{} [console]", source.name);
        let backend = self.backend.clone();
        let view = self.editors.update(cx, |area, cx| {
            area.open_extra(
                &key,
                SharedString::from(title),
                "db-console",
                |cx| cx.new(|cx| crate::database::db::Console::new(backend, source, window, cx)).into(),
                cx,
            )
        });
        if let Ok(console) = view.downcast::<crate::database::db::Console>() {
            let editor = console.read(cx).editor().clone();
            editor.update(cx, |e, cx| e.focus(window, cx));
        }
        cx.notify();
    }

    /// Opens the statement that creates `table`, read again when its tab was open.
    pub fn open_db_ddl(
        &mut self,
        source: ide_db::DataSource,
        schema: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = crate::database::db::ddl_key(&source.id, &schema, &table);
        let title = format!("{table} [DDL]");
        let backend = self.backend.clone();
        let open = self.editors.read(cx).extra(&key).is_some();
        let view = self.editors.update(cx, |area, cx| {
            let make = |cx: &mut Context<EditorArea>| {
                cx.new(|cx| crate::database::db::DdlView::new(backend, source, schema, table, window, cx)).into()
            };
            area.open_extra(&key, SharedString::from(title), "db-table", make, cx)
        });
        if let Ok(ddl) = view.downcast::<crate::database::db::DdlView>() {
            if open {
                ddl.update(cx, |d, cx| d.reload(window, cx));
            }
            let focus = ddl.focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// Selects `node` of a connected data source in the Database tool window.
    pub fn show_in_database(&mut self, node: crate::database::db::Node, cx: &mut Context<Self>) {
        self.show_tool(ToolId::Database, cx);
        self.database_panel().update(cx, |d, cx| d.show_node(node, cx));
    }

    /// Opens the rows of `table` in an editor tab.
    pub fn open_db_table(
        &mut self,
        source: ide_db::DataSource,
        schema: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = crate::database::db::table_key(&source.id, &schema, &table);
        let (backend, overlay) = (self.backend.clone(), self.overlay.clone());
        let title = table.clone();
        self.editors.update(cx, |area, cx| {
            area.open_extra(
                &key,
                SharedString::from(title),
                "db-table",
                |cx| {
                    cx.new(|cx| {
                        crate::database::db::TableView::new(backend, overlay, source, schema, table, window, cx)
                    })
                    .into()
                },
                cx,
            )
        });
        cx.notify();
    }

    /// Opens the notebook of a cell (a definition or a problem in it) and puts the caret in the cell.
    pub(super) fn open_notebook_cell(
        &mut self,
        notebook: PathBuf,
        cell: String,
        pos: Option<Pos>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = self.notebook_at(&notebook, cx).map_or_else(|| notebook.clone(), |v| v.read(cx).path.clone());
        self.open_file(open, None, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            for _ in 0..SYNC_TRIES {
                // The tab opens on the next frame and takes the focus; the caret follows once it has.
                cx.background_executor().timer(SYNC_POLL).await;
                let revealed = this.update_in(cx, |this, window, cx| {
                    let Some(view) = this.notebook_at(&notebook, cx).filter(|_| this.notebook_pending.is_none()) else {
                        return false;
                    };
                    let key = crate::lang::py::notebook::tab_key(&view.read(cx).path);
                    // Another tab came to the front meanwhile: the caret is not wanted any more.
                    this.editors.read(cx).front_extra().as_ref() != Some(&key)
                        || view.update(cx, |v, cx| v.reveal(&cell, pos, window, cx))
                });
                if revealed.unwrap_or(true) {
                    return;
                }
            }
        })
        .detach();
    }

    /// Opens `path`, then runs the editor command on it once the host holds its text.
    pub(super) fn in_file(&mut self, path: PathBuf, command: FileCommand, window: &mut Window, cx: &mut Context<Self>) {
        self.open_file(path.clone(), None, window, cx);
        self.when_synced(path, window, cx, move |view, window, cx| {
            view.update(cx, |v, cx| match command {
                FileCommand::Reformat => v.format_document(window, cx),
                FileCommand::OptimizeImports => crate::edit::actions::optimize_imports(v, window, cx),
                FileCommand::Rearrange => v.rearrange_code(window, cx),
            })
        })
    }

    /// Focuses the editor of `path` once the host holds its text, then runs `run` on its view directly: an action
    /// dispatched in the step that moved the focus goes to the focus of the last drawn frame and is lost.
    pub(super) fn when_synced(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
        run: impl Fn(&Entity<DocView>, &mut Window, &mut App) + 'static,
    ) {
        self.when_synced_or(path, window, cx, run, |_| {});
    }

    pub(crate) fn when_synced_or(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
        run: impl Fn(&Entity<DocView>, &mut Window, &mut App) + 'static,
        timeout: impl FnOnce(&mut App) + 'static,
    ) {
        self.with_synced_view(path, true, window, cx, run, timeout);
    }

    pub(super) fn with_synced_view(
        &mut self,
        path: PathBuf,
        take_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        run: impl Fn(&Entity<DocView>, &mut Window, &mut App) + 'static,
        timeout: impl FnOnce(&mut App) + 'static,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            for _ in 0..SYNC_TRIES {
                let done = this.update_in(cx, |this, window, cx| {
                    let area = this.editors.read(cx);
                    // In a split the caret moved in the view of the focused group, which may be the second view.
                    let Some(view) = area
                        .active()
                        .filter(|v| v.read(cx).path == path)
                        .or_else(|| area.tabs().iter().find(|t| t.read(cx).path == path))
                        .cloned()
                    else {
                        return false;
                    };
                    let state = view.read(cx).state.clone();
                    let len = state.read(cx).text().len();
                    if view.read(cx).sync_state(len) != Some(true) {
                        return false;
                    }
                    if take_focus {
                        let focus = state.read(cx).focus_handle(cx);
                        window.focus(&focus, cx);
                    }
                    run(&view, window, cx);
                    true
                });
                if done.unwrap_or(true) {
                    return;
                }
                cx.background_executor().timer(SYNC_POLL).await;
            }
            this.update(cx, |_, cx| timeout(cx)).ok();
        })
        .detach();
    }

    /// A file is recent when its tab becomes active, not only when it is opened (`tracking.ts`).
    pub(super) fn mark_recent(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(path) = path.filter(|p| self.recent_marked.as_ref() != Some(p)) else { return };
        self.recent_marked = Some(path.clone());
        self.backend.call(cx, move |host, w| async move { ide_host::ops::nav::mark_recent(&host, &w, path) }).detach();
    }

    /// System Settings › Files of the project.
    pub(super) fn files_settings(&self) -> ide_core::settings::FileSettings {
        self.backend.effective().files
    }

    /// Saves the edits of the tab left for another one, when Files › Save on tab switch is on.
    pub(super) fn save_on_switch(&mut self, left: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(left) = left else { return };
        if !self.files_settings().auto_save {
            return;
        }
        let dirty = self.editors.read(cx).to_save(cx).into_iter().find(|v| v.read(cx).path == left);
        if let Some(view) = dirty {
            view.update(cx, |v, cx| v.autosave(cx));
        }
    }

    /// A window that comes to the front asks the host for external changes its watchers missed.
    pub(super) fn sync_from_disk(&mut self, cx: &mut Context<Self>) {
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(200)).await;
            let call = this.update(cx, |_, cx| {
                backend.call(cx, |host, w| async move { ide_host::ops::doc::doc_sync_from_disk(&host, &w).await })
            });
            if let Ok(call) = call {
                call.await.ok();
            }
        })
        .detach();
    }

    /// Servers inside another editor (Godot's) check a file only when it is sent to them.
    pub(super) fn recheck_editor_servers(&self, cx: &mut Context<Self>) {
        let task = self.backend.call(cx, |host, w| async move {
            if let Ok(project) = host.project(&w) {
                project.lsp.recheck_editor_attached_documents();
            }
            Ok(())
        });
        cx.spawn(async move |_, _| task.await.ok()).detach();
    }

    /// A language server's `window/showDocument` (sourcekit-lsp's Expand Macro): the file opens with the
    /// selection selected, read-only when it is outside the project; a web address opens in the browser.
    /// Without `take_focus` the focus stays where it is.
    pub(crate) fn show_document(
        &mut self,
        uri: &str,
        path: Option<PathBuf>,
        selection: Option<ide_core::Range>,
        take_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = path else { return cx.open_url(uri) };
        let outside = self.project.as_ref().is_none_or(|p| !path.starts_with(&p.root));
        if take_focus {
            self.open_file(path.clone(), None, window, cx);
        } else {
            self.editors.update(cx, |area, cx| area.open_background(path.clone(), window, cx));
        }
        self.with_synced_view(
            path,
            take_focus,
            window,
            cx,
            move |view, _, cx| {
                view.update(cx, |v, cx| {
                    if let Some(range) = selection {
                        v.select_range(range, cx);
                    }
                    if outside {
                        v.set_read_only(true, cx);
                    }
                });
            },
            |_| {},
        );
    }

    /// File › Export to HTML…: the file in the editor, or its selection, as a page in the editor's colours.
    pub fn export_to_html(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.active_editor(cx) else { return };
        let dialog = crate::project::exporthtml::open(&view, self.backend.dirs.data.clone(), window, cx);
        cx.observe(&dialog, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&dialog, |this, _, crate::project::exporthtml::Exported(path), cx| {
            let text = crate::app::locale::message("Exported to HTML: {path}", "path", &path.display().to_string());
            this.notify(Level::Info, text, cx);
        })
        .detach();
        self.export_html = Some(dialog.downgrade());
    }

    /// Tools › Export Markdown File to HTML…: the rendered text as it is in the editor, saved where asked.
    pub fn export_markdown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.active_editor(cx) else { return };
        let (file, text) = (view.read(cx).path.clone(), view.read(cx).text(cx));
        let look = crate::lang::markup::mdexport::Look::now(cx);
        let name = file.with_extension("html").file_name().map(|n| n.to_string_lossy().into_owned());
        let dir = file.parent().filter(|d| d.is_dir()).map_or_else(std::env::temp_dir, Path::to_path_buf);
        let asked = cx.prompt_for_new_path(&dir, name.as_deref());
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(target))) = asked.await else { return };
            let page = target.clone();
            let written = cx.background_spawn(async move {
                let made = crate::lang::markup::mdexport::export(&text, &file, &page, &look);
                ide_vfs::replace_file_bytes(&page, made.html.as_bytes()).map(|()| made.missing)
            });
            let written = written.await;
            this.update(cx, |this, cx| {
                let path = target.display().to_string();
                match written {
                    Ok(missing) => {
                        let mut text = crate::app::locale::message("Exported to HTML: {path}", "path", &path);
                        let level = if missing.is_empty() { Level::Info } else { Level::Warning };
                        if !missing.is_empty() {
                            let images = missing.join(", ");
                            text.push('\n');
                            text += &crate::app::locale::message("Images not found: {images}", "images", &images);
                        }
                        this.notify(level, text, cx);
                    }
                    Err(e) => {
                        let text = crate::app::locale::message("Cannot export to HTML: {e}", "e", &e.message);
                        this.notify(Level::Error, text, cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn export_html_dialog(&self) -> Option<Entity<crate::project::exporthtml::ExportHtmlDialog>> {
        self.export_html.as_ref()?.upgrade()
    }

    /// The open query consoles that hold SQL.
    pub fn consoles_with_sql(&self, cx: &App) -> usize {
        let editors = self.editors.read(cx);
        let consoles = editors.extra_keys().into_iter().filter(|k| k.starts_with("db-console-"));
        consoles
            .filter_map(|k| editors.extra(&k)?.downcast::<crate::database::db::Console>().ok())
            .filter(|c| c.read(cx).has_text(cx))
            .count()
    }
}
