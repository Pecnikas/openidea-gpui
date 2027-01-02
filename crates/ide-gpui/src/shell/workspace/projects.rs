//! Creating projects and modules: from a template, from version control, .NET, Python and Cargo, and scratch files.

use super::*;

impl Workspace {
    /// File › New Project: the generator dialog; the created project opens in this window.
    pub fn new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.elsewhere(cx) {
            return;
        }
        let backend = self.backend.clone();
        let dialog = cx.new(|cx| crate::project::newproject::NewProjectDialog::new(backend, window, cx));
        cx.subscribe_in(&dialog, window, |this, _, event: &crate::project::newproject::NewProjectEvent, window, cx| {
            this.new_project = None;
            match event {
                crate::project::newproject::NewProjectEvent::Created(dir) => {
                    this.open_project(dir.clone(), None, window, cx)
                }
                crate::project::newproject::NewProjectEvent::Close => window.focus(&this.focus, cx),
            }
            cx.notify();
        })
        .detach();
        self.new_project = Some(dialog);
        cx.notify();
    }

    /// Add New Project of a .NET solution or a solution folder: the .NET form beside the solution; what it makes is
    /// added to the solution.
    pub fn add_dotnet_project(
        &mut self,
        place: crate::project::tree::solution::Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.backend.host.require_trust(&self.backend.window).is_err() {
            return self.notify(
                Level::Warning,
                crate::app::locale::text("Trust this project to run .NET commands"),
                cx,
            );
        }
        let status =
            self.backend.call(cx, |host, w| async move { ide_host::ops::sdk::sdk_dotnet_status(&host, &w).await });
        let dir = place.solution.parent().unwrap_or(Path::new("")).to_path_buf();
        cx.spawn_in(window, async move |this, cx| {
            // The SDK `global.json` selects, so the form offers its templates.
            let pinned = status.await.ok().filter(|s| s.global_json.as_ref().is_some_and(|g| g.version.is_some()));
            let sdk = pinned.and_then(|s| s.effective).unwrap_or_default();
            this.update_in(cx, |this, window, cx| {
                let backend = this.backend.clone();
                let dialog = cx.new(|cx| {
                    crate::project::newproject::NewProjectDialog::for_solution(backend, &dir, &sdk, window, cx)
                });
                cx.subscribe_in(
                    &dialog,
                    window,
                    move |this, _, event: &crate::project::newproject::NewProjectEvent, window, cx| {
                        this.new_project = None;
                        window.focus(&this.focus, cx);
                        if let crate::project::newproject::NewProjectEvent::Created(dir) = event {
                            this.add_created(place.clone(), dir.clone(), cx);
                        }
                        cx.notify();
                    },
                )
                .detach();
                this.new_project = Some(dialog);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn add_created(&mut self, place: crate::project::tree::solution::Place, dir: PathBuf, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ide_host::ops::run::run_dotnet_add_created(&host, &w, place.solution, place.folder, dir).await
        });
        cx.spawn(async move |this, cx| {
            let Err(e) = task.await else { return };
            this.update(cx, |this, cx| {
                let text = crate::app::locale::message(
                    "Could not add the project to the solution: {error}",
                    "error",
                    &e.message,
                );
                this.notify(Level::Error, text, cx);
            })
            .ok();
        })
        .detach();
    }

    pub fn new_project_dialog(&self) -> Option<&Entity<crate::project::newproject::NewProjectDialog>> {
        self.new_project.as_ref()
    }

    /// Edit File Templates: the includes `#parse` inserts and the JavaDoc templates (`file-templates.json`), created on first use.
    pub fn edit_file_templates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.backend.dirs.config.join(crate::project::newfile::SETTINGS_FILE);
        if !path.exists() {
            let written = path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&path, crate::project::newfile::settings_default()));
            if let Err(e) = written {
                return self.notify(Level::Error, format!("Cannot create {}: {e}", path.display()), cx);
            }
        }
        self.open_file(path, None, window, cx);
    }

    pub(super) fn pick_folder(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(PathBuf, &mut Window, &mut App) + 'static,
    ) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(answer) = chosen.await else { return };
            let path = this.update(cx, |this, cx| this.chosen_folder(answer, cx)).ok().flatten();
            if let Some(path) = path {
                cx.update(|window, cx| then(path, window, cx)).ok();
            }
        })
        .detach();
    }

    /// The folder of the system dialog's answer. On Linux the dialog comes from the desktop portal, which may
    /// be missing.
    pub fn chosen_folder(
        &mut self,
        answer: Result<Option<Vec<PathBuf>>, impl std::fmt::Display>,
        cx: &mut Context<Self>,
    ) -> Option<PathBuf> {
        match answer {
            Ok(paths) => paths.into_iter().flatten().next(),
            Err(e) => {
                let text =
                    crate::app::locale::message("Cannot open the folder dialog: {error}", "error", &e.to_string());
                self.notify(Level::Error, text, cx);
                None
            }
        }
    }

    pub fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        self.pick_folder(window, cx, move |path, window, cx| {
            this.update(cx, |this, cx| this.open_project(path, None, window, cx)).ok();
        });
    }

    /// The New Python Project dialog while it is open.
    pub fn python_project_dialog(
        &self,
    ) -> Option<&Entity<crate::lang::py::packages::newpyproject::NewPythonProjectDialog>> {
        self.python_project.as_ref()
    }

    /// Opens New Python Project; the project it creates opens in this window, as Open Folder does.
    pub fn new_python_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.elsewhere(cx) {
            return;
        }
        use crate::lang::py::packages::newpyproject::{NewPythonProjectDialog, NewPythonProjectEvent};
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::component::dialog::DialogFooter;
        if self.python_project.is_some() {
            return;
        }
        let location = self
            .project
            .as_ref()
            .and_then(|p| p.root.parent().map(Path::to_path_buf))
            .or_else(dirs::home_dir)
            .unwrap_or_else(std::env::temp_dir);
        let backend = self.backend.clone();
        let dialog = cx.new(|cx| NewPythonProjectDialog::new(backend, location, window, cx));
        cx.subscribe_in(&dialog, window, |this, _, event: &NewPythonProjectEvent, window, cx| match event {
            NewPythonProjectEvent::Created(root) => {
                this.python_project = None;
                window.close_dialog(cx);
                this.open_project(root.clone(), Some(root.join("main.py")).filter(|f| f.is_file()), window, cx);
            }
        })
        .detach();
        self.python_project = Some(dialog.clone());
        let this = cx.entity().downgrade();
        window.open_dialog(cx, move |d, _, cx| {
            let (create, cancel, close) = (dialog.clone(), dialog.clone(), this.clone());
            let busy = dialog.read(cx).busy();
            d.title("New Python Project")
                .child(dialog.clone())
                .on_close(move |_, _, cx| {
                    cancel.update(cx, |d, cx| d.cancel(cx));
                    close.update(cx, |w, _| w.python_project = None).ok();
                })
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("newproject-cancel")
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("newproject-create")
                                .primary()
                                .label(if busy { "Creating\u{2026}" } else { "Create" })
                                .on_click(move |_, _, cx| create.update(cx, |d, cx| d.create(cx))),
                        ),
                )
        });
    }

    /// Shows files just made in one folder: the tree lists them, the first one opens and Git may add them.
    pub fn show_created(&mut self, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(first) = files.first().cloned() else { return };
        if let Some(folder) = first.parent() {
            self.tree.update(cx, |t, cx| t.show_new(folder, window, cx));
        }
        self.git_created(files, true, window, cx);
        self.open_file(first, None, window, cx);
    }

    /// The New Cargo Crate dialog while it is open.
    pub fn new_crate_dialog(&self) -> Option<&Entity<crate::lang::rust::packages::newcrate::NewCrateDialog>> {
        self.new_crate.as_ref()
    }

    /// New Cargo Crate in the workspace at `workspace`; the crate it makes is shown in the tree and opened, and the
    /// Cargo window reloads. Run configurations follow the new manifest through the file watch.
    pub fn new_cargo_crate(
        &mut self,
        workspace: PathBuf,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::lang::rust::packages::newcrate::{NewCrateDialog, NewCrateEvent};
        use gpui_kit::component::Disableable as _;
        use gpui_kit::component::dialog::DialogFooter;
        if self.new_crate.is_some() {
            return;
        }
        let backend = self.backend.clone();
        let dialog = cx.new(|cx| NewCrateDialog::new(backend, workspace, folder, window, cx));
        cx.observe(&dialog, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(&dialog, window, |this, origin, event: &NewCrateEvent, window, cx| {
            let NewCrateEvent::Create(request) = event;
            let (request, origin) = (request.clone(), origin.clone());
            let call = this
                .backend
                .call(cx, move |host, w| async move { ops::build::cargo_crate_create(&host, &w, request).await });
            cx.spawn_in(window, async move |this, cx| {
                let result = call.await;
                this.update_in(cx, |this, window, cx| this.crate_made(result, &origin, window, cx)).ok();
            })
            .detach();
        })
        .detach();
        self.new_crate = Some(dialog.clone());
        let this = cx.entity().downgrade();
        let name = dialog.read(cx).name.clone();
        window.open_dialog(cx, move |d, _, cx| {
            let (create, close, cancel) = (dialog.clone(), this.clone(), this.clone());
            let (busy, ready) = (dialog.read(cx).busy(), dialog.read(cx).can_create());
            // Enter in a field creates the crate; it must not confirm and close the dialog.
            d.title(crate::app::locale::text("New Cargo Crate"))
                .on_ok(|_, _, _| false)
                .child(dialog.clone())
                .on_close(move |_, _, cx| {
                    close.update(cx, |w, _| w.new_crate = None).ok();
                })
                .footer(
                    DialogFooter::new()
                        .child(div().debug_selector(|| "newcrate-cancel".into()).child(
                            Button::new("newcrate-cancel").label(crate::app::locale::text("Cancel")).on_click(
                                move |_, window, cx| {
                                    cancel.update(cx, |w, _| w.new_crate = None).ok();
                                    window.close_dialog(cx);
                                },
                            ),
                        ))
                        .child(
                            Button::new("newcrate-create")
                                .primary()
                                .disabled(!ready)
                                .label(crate::app::locale::text(if busy { "Creating\u{2026}" } else { "Create" }))
                                .on_click(move |_, _, cx| create.update(cx, |d, cx| d.create(cx))),
                        ),
                )
        });
        // After open_dialog has noted where the focus was, so that it returns there when the dialog closes.
        window.defer(cx, move |window, cx| name.update(cx, |n, cx| n.focus(window, cx)));
    }

    /// The answer to Create: shows the crate and opens it, or puts the message in the dialog that asked if it is still
    /// open (a closed dialog does not lose the result).
    fn crate_made(
        &mut self,
        result: ide_core::IdeResult<ide_sdk::cargo_crate::CrateCreated>,
        origin: &Entity<crate::lang::rust::packages::newcrate::NewCrateDialog>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let asked_from_open = self.new_crate.as_ref().is_some_and(|d| d.entity_id() == origin.entity_id());
        match result {
            Ok(made) => {
                if asked_from_open {
                    self.new_crate = None;
                    window.close_dialog(cx);
                }
                self.tree.update(cx, |t, cx| t.show_new(&made.folder, window, cx));
                self.open_file(made.entry, None, window, cx);
                if let Ok(cargo) =
                    self.panel(ToolId::Cargo).downcast::<crate::lang::rust::packages::cargo::CargoPanel>()
                {
                    cargo.update(cx, |c, cx| c.reload_if_shown(cx));
                }
                if let Some(warning) = made.warning {
                    self.notify(Level::Warning, warning, cx);
                }
            }
            Err(e) if asked_from_open => origin.update(cx, |d, cx| d.failed(e.message, cx)),
            Err(e) => self.notify(Level::Error, e.message, cx),
        }
    }

    /// File › Get from Version Control…: clones a repository and opens it here.
    pub fn get_from_vcs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::vcs::clone::CloneDialog> {
        let dialog =
            crate::vcs::clone::open_clone(self.backend.clone(), crate::vcs::forge::all(&self.backend.host), window, cx);
        cx.subscribe_in(&dialog, window, |this, _, event: &crate::vcs::clone::CloneEvent, window, cx| {
            let crate::vcs::clone::CloneEvent::Cloned(path) = event;
            window.close_dialog(cx);
            this.open_project(path.clone(), None, window, cx);
        })
        .detach();
        dialog
    }

    /// File › New Scratch File: the language first, then `scratch[_n].<ext>` under Scratches and Consoles.
    pub fn new_scratch_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.backend.host.clone();
        let langs = crate::project::scratch::languages(&host.languages.all());
        let items = langs
            .iter()
            .map(|l| {
                crate::ui::chooser::Item::new(l.name.clone())
                    .detail(format!(".{}", l.ext))
                    .icon(crate::ui::icons::file_icon_name(&format!("x.{}", l.ext)))
            })
            .collect();
        let me = cx.weak_entity();
        self.chooser.update(cx, |c, cx| {
            c.show(
                "New Scratch File",
                "Language",
                items,
                false,
                move |picked, window, cx| {
                    if let crate::ui::chooser::Picked::Item(i) = picked {
                        let lang = langs[i].clone();
                        me.update(cx, |this, cx| this.create_scratch(lang, window, cx)).ok();
                    }
                },
                window,
                cx,
            )
        });
    }

    pub fn create_scratch(
        &mut self,
        lang: crate::project::scratch::Language,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let task = self.backend.call(cx, move |host, w| async move {
            let dir = ops::fs::fs_scratches_dir(&host).await?.into_path_buf();
            if host.remote_link().is_some() {
                let entries = ops::fs::fs_read_dir(&host, &w, dir.clone()).await?;
                let path =
                    dir.join(crate::project::scratch::file_name(entries.iter().map(|e| e.name.as_str()), &lang.ext));
                let (text, caret) = crate::project::scratch::content(lang.template.as_deref());
                ops::fs::fs_create_file_bytes(&host, &w, path.clone(), text.into_bytes().into()).await?;
                return Ok((path, caret));
            }
            tokio::task::spawn_blocking(move || crate::project::scratch::create(&dir, &lang))
                .await
                .map_err(|e| ide_core::IdeError::internal(e.to_string()))?
                .map_err(ide_core::IdeError::from)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok((path, caret)) => {
                    // The file watch covers the project only: tell the project view.
                    this.backend.emit(IdeEvent::FsChanged {
                        created: vec![path.clone().into()],
                        modified: Vec::new(),
                        removed: Vec::new(),
                        ignore_rules: Vec::new(),
                    });
                    this.open_file(path, caret, window, cx);
                }
                Err(e) => this.notify(Level::Error, format!("Cannot create scratch file: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }
}
