//! New: files, folders, packages and modules, typed in the tree or made from a template.

use super::*;

impl Tree {
    /// Where a new item goes: the selected folder, the selected file's folder, or the project root.
    pub(super) fn target_dir(&self) -> Option<PathBuf> {
        let selected = self.selected.as_ref()?;
        if self.root.as_ref() == Some(selected) {
            return self.root.clone();
        }
        if let Some(v) = self.panes.virtuals.get(selected) {
            return Some(v.dir.clone());
        }
        let row = self.rows.iter().find(|r| &r.path == selected);
        match row {
            Some(r) if r.dir => Some(r.path.clone()),
            _ => selected.parent().map(Path::to_path_buf),
        }
        .or_else(|| self.root.clone())
    }

    fn package_kind_here(&self) -> Option<PackageKind> {
        let root = self.root.as_deref()?;
        let rel = self.target_dir()?.strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/");
        package_kind(&rel, &self.roots)
    }

    pub(super) fn new_rows_here(&self) -> Vec<MenuRow> {
        let kind = self.package_kind_here();
        let templates = match (self.target_dir().or_else(|| self.root.clone()), self.root.as_deref()) {
            (Some(dir), Some(root)) => crate::project::newfile::offered(
                &dir,
                root,
                kind == Some(PackageKind::Jvm),
                kind == Some(PackageKind::Python),
            ),
            _ => Vec::new(),
        };
        let mut rows = new_rows(kind, &templates, &crate::lang::py::python::test_runner(&self.backend));
        if self.crate_workspace.is_some() {
            rows.insert(2, MenuRow::item(cmd::NEW_CRATE, "Cargo Crate\u{2026}"));
        }
        rows
    }

    pub(super) fn cargo_workspace_here(&self) -> Option<PathBuf> {
        ide_sdk::cargo_crate::workspace_root(self.root.as_deref()?, &self.target_dir().or_else(|| self.root.clone())?)
    }

    /// New Cargo Crate: asks the window for the dialog, unless the workspace manifest has unsaved changes.
    pub fn new_crate(&mut self, cx: &mut Context<Self>) {
        let (Some(workspace), Some(folder)) =
            (self.cargo_workspace_here(), self.target_dir().or_else(|| self.root.clone()))
        else {
            return self.overlay.update(cx, |o, cx| o.notify(Level::Info, "Not inside a Cargo workspace", cx));
        };
        if !self.deny_write(&folder, cx) && !self.blocked_by_unsaved(&workspace.join("Cargo.toml"), cx) {
            cx.emit(TreeEvent::NewCrate { workspace, folder });
        }
    }

    /// New Resource Bundle: asks the window for the dialog.
    pub fn new_bundle(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.target_dir().or_else(|| self.root.clone()) else { return };
        if !self.deny_write(&folder, cx) {
            cx.emit(TreeEvent::NewResourceBundle(folder));
        }
    }

    /// A crate was just made at `folder`: lists it, selected.
    pub fn show_new(&mut self, folder: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let stale: Vec<PathBuf> =
            folder.ancestors().skip(1).filter(|d| self.children.contains_key(*d)).map(Path::to_path_buf).collect();
        for dir in stale {
            self.load(dir, window, cx);
        }
        self.open_folder(folder, window, cx);
    }

    pub fn new_item(&mut self, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.begin_new(folder, None, None, window, cx);
    }

    pub fn new_package(&mut self, kind: PackageKind, window: &mut Window, cx: &mut Context<Self>) {
        self.begin_new(true, Some(kind), None, window, cx);
    }

    pub fn new_from_template(&mut self, template: usize, kind: usize, window: &mut Window, cx: &mut Context<Self>) {
        let fixed = crate::project::newfile::TEMPLATES
            .get(template)
            .and_then(|t| t.kinds.get(kind))
            .and_then(crate::project::newfile::fixed_name);
        match (fixed, self.target_dir().or_else(|| self.root.clone())) {
            (Some(_), Some(dir)) if !self.deny_write(&dir, cx) => {
                self.create_from_template(dir, String::new(), template, kind, window, cx)
            }
            (Some(_), _) => {}
            (None, _) => self.begin_new(false, None, Some((template, kind)), window, cx),
        }
    }

    fn begin_new(
        &mut self,
        folder: bool,
        package: Option<PackageKind>,
        template: Option<(usize, usize)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dir) = self.target_dir().or_else(|| self.root.clone()) else { return };
        if self.deny_write(&dir, cx) {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx));
        let subscription = cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } => {
                let name = input.read(cx).value().trim().to_owned();
                if let Some(inline) = this.inline.take() {
                    window.focus(&this.focus, cx);
                    this.rebuild();
                    match inline.template {
                        Some((t, k)) => this.create_from_template(inline.dir.clone(), name, t, k, window, cx),
                        None => this.create(inline.dir.clone(), name, inline.folder, inline.package, window, cx),
                    }
                }
            }
            InputEvent::Blur if this.inline.take().is_some() => {
                this.rebuild();
                cx.notify();
            }
            _ => {}
        });
        self.open_chain(&dir);
        if !self.children.contains_key(&dir) {
            self.load(dir.clone(), window, cx);
        }
        let focus = input.read(cx).focus_handle(cx);
        self.inline = Some(Inline { dir, folder, package, template, input, _subscription: subscription });
        self.rebuild();
        window.focus(&focus, cx);
        cx.notify();
    }

    fn create(
        &mut self,
        dir: PathBuf,
        name: String,
        folder: bool,
        package: Option<PackageKind>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = match package {
            Some(kind) => match package_segments(&name, kind) {
                Ok(segments) => segments.join("/"),
                Err(message) => return self.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx)),
            },
            None => name,
        };
        if package.is_none()
            && let Err(message) = valid_name(&name)
        {
            return self.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx));
        }
        let path = dir.join(&name);
        let task = self.backend.call(cx, {
            let (path, dir) = (path.clone(), dir.clone());
            move |host, w| async move {
                if ops::fs::fs_entry_kind(&host, path.clone()).await.is_ok() {
                    return Err(ide_core::IdeError::new(
                        ide_core::error::ErrorKind::AlreadyExists,
                        format!("{} already exists", path.display()),
                    ));
                }
                if !folder {
                    ops::fs::fs_create_file(&host, &w, path.clone())?;
                    return Ok(vec![path]);
                }
                ops::fs::fs_create_dir(&host, path.clone()).await?;
                let mut made = Vec::new();
                if package == Some(PackageKind::Python) {
                    for level in path.ancestors().take_while(|p| *p != dir) {
                        let init = level.join("__init__.py");
                        if ops::fs::fs_create_file(&host, &w, init.clone()).is_ok() {
                            made.push(init);
                        }
                    }
                }
                Ok(made)
            }
        });
        self.after_with(task, dir.clone(), window, cx, move |this, created, window, cx| {
            this.open_chain(&dir);
            this.select(path.clone(), cx);
            this.load(dir, window, cx);
            this.announce(created, cx);
            if !folder {
                cx.emit(TreeEvent::Open(path));
            }
        });
    }

    fn create_from_template(
        &mut self,
        dir: PathBuf,
        input: String,
        template: usize,
        kind: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::project::newfile as nf;
        let (t, k) = (&nf::TEMPLATES[template], &nf::TEMPLATES[template].kinds[kind]);
        let Some((folders, name, file)) = nf::plan(t, k, &input) else {
            return self.overlay.update(cx, |o, cx| o.notify(Level::Error, "Not a valid file name", cx));
        };
        let target_dir = folders.iter().fold(dir.clone(), |p, s| p.join(s));
        let rel = self
            .root
            .as_deref()
            .and_then(|r| target_dir.strip_prefix(r).ok())
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let package = match t.needs {
            nf::Needs::Jvm => nf::jvm_package(&rel, &self.roots),
            nf::Needs::Go => ide_buildfiles::gopackage::of_folder(&target_dir, self.root.as_deref().unwrap_or(&dir)),
            nf::Needs::Node => nf::ts_test_module(&target_dir, self.root.as_deref().unwrap_or(&dir)).to_owned(),
            _ => String::new(),
        };
        let includes = nf::includes(&self.backend.dirs.config.join(nf::SETTINGS_FILE));
        let project = self.root.as_deref().and_then(|r| r.file_name()).map(|n| n.to_string_lossy().into_owned());
        let body = match t.extension {
            "js" => {
                let rel_file = if rel.is_empty() { file.clone() } else { format!("{rel}/{file}") };
                let runner = crate::exec::targets::js_test_package(&target_dir.join(&file), &rel_file).map(|(_, r)| r);
                nf::javascript_body(k.label, runner, nf::esm_package(&target_dir)).unwrap_or(k.body)
            }
            _ => k.body,
        };
        let text = nf::render_with(body, &includes, project.as_deref().unwrap_or(""), &name, &file, &package);
        let path = target_dir.join(&file);
        if t.needs == nf::Needs::Cargo && matches!(k.label, "Module" | nf::RUST_MOD_FOLDER) {
            let own_folder = k.label == nf::RUST_MOD_FOLDER;
            let around = if own_folder { target_dir.parent().unwrap_or(&dir) } else { &target_dir };
            let module = crate::lang::rust::rustmodule::Module::new(around.to_path_buf(), name.clone(), own_folder);
            match module.parents(self.root.as_deref().unwrap_or(&dir), |file| self.backend.is_file(file)) {
                Err(message) => return self.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx)),
                Ok(parents) if parents.is_empty() => {}
                Ok(mut parents) if parents.len() == 1 => {
                    return self.create_rust_module(module, text, parents.remove(0), dir, window, cx);
                }
                Ok(parents) => return cx.emit(TreeEvent::ChooseRustParent { module, body: text, parents, dir }),
            }
        }
        let guard =
            t.needs == nf::Needs::Cpp && nf::uses_include_guards(&target_dir, self.root.as_deref().unwrap_or(&dir));
        let files = nf::with_companion(k, &name, &file, text, guard);
        let created: Vec<PathBuf> = files.iter().map(|(f, _)| target_dir.join(f)).collect();
        let task = self.backend.call(cx, {
            let target_dir = target_dir.clone();
            move |host, w| async move {
                let mut taken = None;
                for (f, _) in &files {
                    if taken.is_none() && ops::fs::fs_entry_kind(&host, target_dir.join(f)).await.is_ok() {
                        taken = Some(f);
                    }
                }
                if let Some(taken) = taken {
                    return Err(ide_core::IdeError::new(
                        ide_core::error::ErrorKind::AlreadyExists,
                        format!("{} already exists", target_dir.join(taken).display()),
                    ));
                }
                for (file, text) in files {
                    let path = target_dir.join(file);
                    ops::fs::fs_create_file_bytes(&host, &w, path, ide_core::IpcBytes(text.into_bytes())).await?;
                }
                Ok(())
            }
        });
        self.after(task, dir.clone(), window, cx, move |this, window, cx| {
            this.open_chain(&dir);
            this.load(dir, window, cx);
            this.announce(created, cx);
            cx.emit(TreeEvent::Open(path));
        });
    }

    /// Makes the module and declares it in `parent`; the tree shows it from `dir`.
    pub fn create_rust_module(
        &mut self,
        module: crate::lang::rust::rustmodule::Module,
        body: String,
        parent: PathBuf,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = module.path.clone();
        let task = self.backend.call(cx, move |host, w| async move { module.create(&host, &w, body, parent).await });
        self.after(task, dir.clone(), window, cx, move |this, window, cx| {
            this.open_chain(&dir);
            this.load(dir, window, cx);
            this.announce(vec![path.clone()], cx);
            cx.emit(TreeEvent::Open(path));
        });
    }
}
