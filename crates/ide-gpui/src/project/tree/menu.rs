//! The menus of the tree and the commands behind them.

use super::*;

impl Tree {
    fn is_native_project(&self, dir: &Path) -> bool {
        let Some(entries) = dir.parent().and_then(|parent| self.children.get(parent)) else { return false };
        let is_file = |e: &&FileEntry| e.target_kind.unwrap_or(e.kind) == EntryKind::File;
        let files: Vec<&str> = entries.iter().filter(is_file).map(|e| e.name.as_str()).collect();
        dir.file_name().is_some_and(|n| is_native_folder(&n.to_string_lossy(), &files))
    }

    /// "Mark Directory as" for folders of the project, "Mark File as" for files, which can only be
    /// excluded; `None` for a mixed selection, the project folder and files of an excluded folder.
    fn mark_menu(&self, sel: &[PathBuf]) -> Option<MenuRow> {
        let root = self.root.as_ref()?;
        let rels: Vec<String> = sel
            .iter()
            .map(|p| p.strip_prefix(root).ok().map(|_| self.relative(p)).filter(|rel| !rel.is_empty()))
            .collect::<Option<_>>()?;
        let dirs = sel.iter().filter(|p| self.rows.iter().any(|r| r.path == **p && r.dir)).count();
        if rels.is_empty() || (dirs != 0 && dirs != sel.len()) {
            return None;
        }
        let marked = |rel: &str| self.roots.iter().find(|r| r.path == rel);
        let current: Vec<Option<RootKind>> = rels.iter().map(|rel| marked(rel).map(|r| r.kind)).collect();
        if dirs == 0 {
            let inside_excluded = |rel: &String| {
                let parents = self.roots.iter().filter(|r| r.path != *rel && within(rel, &r.path));
                parents.max_by_key(|r| r.path.len()).is_some_and(|r| r.kind == RootKind::Excluded)
            };
            if rels.iter().any(inside_excluded) {
                return None;
            }
            let row = if current.iter().all(|c| *c == Some(RootKind::Excluded)) {
                MenuRow::item(cmd::UNMARK, "Cancel Exclusion")
            } else {
                MenuRow::item(cmd::MARK + ROLES.len() - 1, "Excluded")
            };
            return Some(MenuRow::Sub { label: "Mark File as".into(), rows: vec![row] });
        }
        let mut rows: Vec<MenuRow> = ROLES
            .iter()
            .enumerate()
            .filter(|(_, (kind, ..))| !current.contains(&Some(*kind)))
            .map(|(i, (_, label, _))| MenuRow::item(cmd::MARK + i, *label))
            .collect();
        let shared = current[0].filter(|kind| current.iter().all(|c| *c == Some(*kind)));
        if let Some((kind, _, unmark)) = ROLES.iter().find(|(kind, ..)| Some(*kind) == shared) {
            // Which build file excluded the folder: what Cancel Exclusion overrides.
            let from = marked(&rels[0]).and_then(|r| r.detected_from.as_deref());
            let same = rels.iter().all(|rel| marked(rel).and_then(|r| r.detected_from.as_deref()) == from);
            if let Some(from) = from.filter(|_| same && *kind == RootKind::Excluded) {
                rows.push(MenuRow::Sep);
                rows.push(
                    MenuRow::data(0, crate::app::locale::message("Excluded by {file}", "file", from)).when(false),
                );
            }
            rows.push(MenuRow::item(cmd::UNMARK, *unmark));
        }
        Some(MenuRow::Sub { label: "Mark Directory as".into(), rows })
    }

    /// Stores the role of the folders or files in the project's Project Structure settings.
    fn mark_as(&mut self, role: Option<RootKind>, paths: &[PathBuf], cx: &mut Context<Self>) {
        let rels: Vec<String> = paths.iter().map(|p| self.relative(p)).filter(|rel| !rel.is_empty()).collect();
        let task = self.backend.call(cx, move |host, w| async move {
            use ide_core::settings::ProjectStructureSettings;
            let detected = ops::project::project_roots(&host, &w)?.detected;
            let before: ProjectStructureSettings =
                crate::backend::project_setting(&host, &w, "projectStructure").await?;
            let after =
                rels.iter().fold(before.clone(), |ps, rel| ide_workspace::roots::mark(&ps, rel, role, &detected));
            for (key, old, new) in [
                ("sourceRoots", before.source_roots, after.source_roots),
                ("testRoots", before.test_roots, after.test_roots),
                ("resourceRoots", before.resource_roots, after.resource_roots),
                ("testResourceRoots", before.test_resource_roots, after.test_resource_roots),
                ("excluded", before.excluded, after.excluded),
                ("unmarked", before.unmarked, after.unmarked),
            ] {
                if old != new {
                    let value = serde_json::json!(new).to_string();
                    let scope = ide_workspace::SettingsScope::Project;
                    ops::project::settings_set(&host, &w, scope, format!("projectStructure.{key}"), value)?;
                }
            }
            Ok(())
        });
        let overlay = self.overlay.clone();
        cx.spawn(async move |_, cx| {
            if let Err(e) = task.await {
                overlay.update(cx, |o, cx| o.notify(Level::Error, e.message, cx));
            }
        })
        .detach();
    }

    /// Whether the menu of the selected item offers New.
    pub fn offers_new(&self, cx: &App) -> bool {
        matches!(self.item_rows(cx).first(), Some(MenuRow::Sub { label, .. }) if label == "New")
    }

    fn item_rows(&self, cx: &App) -> Vec<MenuRow> {
        use cmd::*;
        let sel = self.selection();
        if sel.is_empty() && self.selected.is_some() {
            let (list, _) = self.plugin_entries(cx);
            let mut rows = self.solution_menu();
            let plugins = crate::plugins::ui::rows(&list, PLUGIN);
            if !rows.is_empty() && !plugins.is_empty() {
                rows.push(MenuRow::Sep);
            }
            rows.extend(plugins);
            return rows;
        }
        let single = sel.len() == 1;
        let file = single && self.rows.iter().any(|r| Some(&r.path) == sel.first() && !r.dir);
        let dirs = sel.iter().filter(|p| self.rows.iter().any(|r| r.path == **p && r.dir)).count();
        // An archive is compared as the folder it holds.
        let folders = dirs + sel.iter().filter(|p| ide_vfs::is_archive_file(p) && p.is_file()).count();
        let inside = self.root.is_some();
        let svn = !sel.is_empty() && sel.iter().all(|p| self.svn_roots.iter().any(|r| p.starts_with(r)));
        let native = single && dirs == 1 && self.is_native_project(&sel[0]);
        let playground = single && file && crate::lang::go::goplayground::applies(&sel[0]);
        let convert = match sel.as_slice() {
            [one] => self.python_conversion(one),
            _ => None,
        };
        let writable = !sel.is_empty() && !sel.iter().any(|p| self.is_read_only(p));
        let target_writable = self.target_dir().or_else(|| self.root.clone()).is_some_and(|d| !self.is_read_only(&d));
        let bookmarked = self.bookmarks.as_ref().is_some_and(|b| {
            let b = b.read(cx);
            !sel.is_empty() && sel.iter().all(|p| b.has_path(p))
        });
        let keys = |mac: &'static str, other: &'static str| if cfg!(target_os = "macos") { mac } else { other };
        let mut rows = vec![
            MenuRow::Sub { label: "New".into(), rows: self.new_rows_here() },
            MenuRow::item(SEND_TO_AGENT, "Send to Agent").when(inside && !sel.is_empty()),
            MenuRow::Sep,
            MenuRow::item(CUT, "Cut").hint(keys("\u{2318}X", "Ctrl+X")).when(writable),
            MenuRow::item(COPY, "Copy").hint(keys("\u{2318}C", "Ctrl+C")).when(!sel.is_empty()),
            MenuRow::Sub {
                label: "Copy Path/Reference\u{2026}".into(),
                rows: [
                    MenuRow::item(P_ABS, "Absolute Path"),
                    MenuRow::item(P_NAME, "File Name"),
                    MenuRow::item(P_REL, "Path From Content Root").when(inside),
                ]
                .into(),
            },
            MenuRow::item(PASTE, "Paste")
                .hint(keys("\u{2318}V", "Ctrl+V"))
                .when(self.clip.is_some() && target_writable),
            MenuRow::Sep,
            MenuRow::item(OPEN, "Jump to Source").hint("F4").when(single),
            MenuRow::Sep,
            MenuRow::item(USAGES, "Find Usages").hint("\u{2325}F7").when(file),
            MenuRow::item(RENAME, "Rename\u{2026}").hint("\u{21E7}F6").when(single && writable),
            MenuRow::Sub {
                label: "Refactor".into(),
                rows: vec![
                    MenuRow::item(
                        MOVE,
                        if single && !file {
                            "Move Directory\u{2026}"
                        } else if single {
                            "Move File\u{2026}"
                        } else {
                            "Move\u{2026}"
                        },
                    )
                    .hint("F6")
                    .when(writable),
                    MenuRow::item(
                        COPY_TO,
                        if single && !file {
                            "Copy Directory\u{2026}"
                        } else if single {
                            "Copy File\u{2026}"
                        } else {
                            "Copy\u{2026}"
                        },
                    )
                    .hint("F5")
                    .when(!sel.is_empty()),
                ]
                .into_iter()
                .chain(convert.map(|to_package| {
                    if to_package {
                        MenuRow::item(CONVERT_PY_PACKAGE, "Convert to Python Package")
                    } else {
                        MenuRow::item(CONVERT_PY_MODULE, "Convert to Python Module")
                    }
                }))
                .collect(),
            },
            MenuRow::item(SAFE_DELETE, "Safe Delete\u{2026}")
                .hint(if cfg!(target_os = "macos") { "\u{2318}\u{232B}" } else { "Alt+Delete" })
                .when(writable),
            MenuRow::item(DELETE, "Delete\u{2026}")
                .hint(if cfg!(target_os = "macos") { "\u{232B}" } else { "Delete" })
                .when(writable),
            MenuRow::Sep,
            MenuRow::item(REFORMAT, "Reformat Code").hint("\u{2325}\u{2318}L").when(file && writable),
            MenuRow::item(OPTIMIZE_IMPORTS, "Optimize Imports").hint("\u{2303}\u{2325}O").when(file && writable),
            MenuRow::item(REARRANGE, "Rearrange Code")
                .when(file && writable && sel.first().is_some_and(|p| rearrangeable(p))),
            MenuRow::Sep,
            MenuRow::item(BOOKMARK, if bookmarked { "Remove Bookmark" } else { "Add Bookmark" })
                .when(!sel.is_empty() && self.bookmarks.is_some()),
            MenuRow::Sep,
            MenuRow::item(BESIDE, "Open in Right Split").when(file),
            MenuRow::item(EXPORT_HTML, "Export to HTML\u{2026}").when(!sel.is_empty()),
            MenuRow::Sub {
                label: "Open In".into(),
                rows: vec![
                    MenuRow::item(FINDER, crate::shell::ctxmenu::FILE_MANAGER)
                        .when(single && !self.backend.is_remote()),
                    MenuRow::item(ASSOCIATED_APP, "Associated Application").when(file && !self.backend.is_remote()),
                    MenuRow::item(TERMINAL, "Terminal").when(single),
                ]
                .into_iter()
                .chain(playground.then(|| MenuRow::data(GO_PLAYGROUND, "Go Playground")))
                .chain(native.then(|| MenuRow::data(OPEN_PROJECT, "OpenIDEA")))
                .collect(),
            },
            MenuRow::Sub {
                label: "Git".into(),
                rows: vec![
                    MenuRow::item(GIT_ADD, "Add"),
                    MenuRow::item(GIT_UNSTAGE, "Unstage"),
                    MenuRow::item(GIT_ROLLBACK, "Rollback\u{2026}"),
                    MenuRow::item(GIT_HISTORY, "Show History").when(single),
                    MenuRow::item(GIT_COMPARE, "Compare with Branch or Revision\u{2026}"),
                ],
            }
            .when(inside && !svn),
            MenuRow::Sub {
                label: "Subversion".into(),
                rows: vec![
                    MenuRow::item(GIT_ADD, "Add"),
                    MenuRow::item(GIT_ROLLBACK, "Rollback\u{2026}"),
                    MenuRow::item(GIT_HISTORY, "Show History").when(single),
                    MenuRow::item(GIT_COMPARE, "Compare with Branch or Revision\u{2026}"),
                    MenuRow::Sep,
                    MenuRow::item(SVN_UPDATE, "Update"),
                    MenuRow::item(SVN_IGNORE, "Add to svn:ignore\u{2026}"),
                    MenuRow::item(SVN_LOCK, "Lock\u{2026}").when(dirs == 0),
                    MenuRow::item(SVN_UNLOCK, "Unlock\u{2026}").when(dirs == 0),
                    MenuRow::item(SVN_PROPERTIES, "Properties").when(single),
                    MenuRow::Sep,
                    MenuRow::item(SVN_LINE, "Create Branch or Tag\u{2026}"),
                    MenuRow::item(SVN_SWITCH, "Switch\u{2026}"),
                    MenuRow::item(SVN_MERGE, "Merge From\u{2026}"),
                    MenuRow::item(SVN_RELOCATE, "Relocate\u{2026}"),
                    MenuRow::item(SVN_CLEANUP, "Cleanup"),
                ],
            }
            .when(svn),
            MenuRow::item(COMPARE_DIRS, "Compare Directories").when(folders == 2 && sel.len() == 2),
            MenuRow::item(COMPARE_FILES, "Compare Files")
                .when(folders < sel.len() && dirs == 0 && matches!(sel.len(), 2 | 3)),
            MenuRow::item(COMPARE_WITH, "Compare With\u{2026}").when(folders == 1 && single),
            MenuRow::Sub {
                label: "Local History".into(),
                rows: vec![MenuRow::item(LOCAL_HISTORY, "Show History"), MenuRow::item(PUT_LABEL, "Put Label\u{2026}")],
            }
            .when(single),
        ];
        if !target_writable {
            // New: nothing is created in a library.
            rows.remove(0);
        }
        if let Some(mark) = self.mark_menu(&sel) {
            rows.extend([MenuRow::Sep, mark]);
        }
        let go_ops = sel.first().filter(|_| file).map_or(&[][..], |p| crate::lang::go::golang::ModOp::for_file(p));
        let go_work_add = single && !file && self.go_work_candidate(sel.first());
        if !go_ops.is_empty() || go_work_add {
            let at =
                rows.iter().position(|r| matches!(r, MenuRow::Item { id, .. } if *id == BESIDE)).unwrap_or(rows.len());
            let mut go: Vec<MenuRow> =
                go_ops.iter().enumerate().map(|(i, op)| MenuRow::item(GO_MODULE + i, op.title())).collect();
            if go_work_add {
                go.push(MenuRow::item(GO_WORK_ADD, "Add to Go Workspace"));
            }
            go.push(MenuRow::Sep);
            rows.splice(at..at, go);
        }
        let addable = |p: &PathBuf| self.maven.as_ref().is_some_and(|m| m.read(cx).addable(p).is_some());
        if single && sel.first().is_some_and(addable) {
            let at =
                rows.iter().position(|r| matches!(r, MenuRow::Item { id, .. } if *id == BESIDE)).unwrap_or(rows.len());
            rows.splice(at..at, [MenuRow::item(ADD_MAVEN, "Add as Maven Project"), MenuRow::Sep]);
        }
        let in_maven = |p: &PathBuf| self.maven.as_ref().is_some_and(|m| m.read(cx).project_of(p).is_some());
        if single && sel.first().is_some_and(in_maven) {
            let at =
                rows.iter().position(|r| matches!(r, MenuRow::Item { id, .. } if *id == BESIDE)).unwrap_or(rows.len());
            rows.splice(at..at, [MenuRow::item(EFFECTIVE_POM, "Show Effective POM"), MenuRow::Sep]);
        }
        let go_file = file && sel.first().is_some_and(|p| p.extension().is_some_and(|e| e == "go"));
        if go_file {
            let at =
                rows.iter().position(|r| matches!(r, MenuRow::Item { id, .. } if *id == BESIDE)).unwrap_or(rows.len());
            rows.splice(
                at..at,
                [
                    MenuRow::item(GO_GENERATE_FILE, "Go Generate File"),
                    MenuRow::item(GO_GENERATE_PACKAGE, "Go Generate Package"),
                    MenuRow::Sep,
                ],
            );
        }
        if single
            && dirs == 1
            && self.root.as_ref().is_some_and(|root| sel[0].starts_with(root))
            && crate::exec::run::xcode::container_actions(&sel[0])
            && self.backend.host.require_trust(&self.backend.window).is_ok()
        {
            rows.push(MenuRow::Sub {
                label: "Xcode".into(),
                rows: vec![
                    MenuRow::item(XCODE_CLEAN, "Clean Build Folder"),
                    MenuRow::item(XCODE_DELETE_DATA, "Delete DerivedData…"),
                ],
            });
        }
        if file && sel.first().is_some_and(|p| p.file_name().is_some_and(|n| n == "Package.swift")) {
            let at =
                rows.iter().position(|r| matches!(r, MenuRow::Item { id, .. } if *id == BESIDE)).unwrap_or(rows.len());
            rows.splice(
                at..at,
                [
                    MenuRow::item(SWIFT_RESOLVE, crate::lang::native::swift::PackageOperation::Resolve.title()),
                    MenuRow::item(SWIFT_UPDATE, crate::lang::native::swift::PackageOperation::Update.title()),
                    MenuRow::Sep,
                ],
            );
        }
        let manifest = sel
            .first()
            .filter(|_| file)
            .and_then(|p| crate::project::installdeps::Manifest::of(p, self.root.as_deref()));
        if let Some(manifest) = manifest {
            let at =
                rows.iter().position(|r| matches!(r, MenuRow::Item { id, .. } if *id == BESIDE)).unwrap_or(rows.len());
            rows.splice(at..at, [MenuRow::item(INSTALL_DEPENDENCIES, manifest.title()), MenuRow::Sep]);
        }
        let mut dotnet = sel
            .first()
            .filter(|_| file)
            .map_or_else(Vec::new, |p| crate::lang::dotnet::dotnetcmds::menu_rows(p, DOTNET));
        if !dotnet.is_empty() {
            let at =
                rows.iter().position(|r| matches!(r, MenuRow::Item { id, .. } if *id == BESIDE)).unwrap_or(rows.len());
            dotnet.push(MenuRow::Sep);
            rows.splice(at..at, dotnet);
        }
        let name = sel.first().and_then(|p| p.file_name()?.to_str());
        if file && name.is_some_and(ide_workspace::dependencies::python::is_requirements_file) {
            let at =
                rows.iter().position(|r| matches!(r, MenuRow::Item { id, .. } if *id == BESIDE)).unwrap_or(rows.len());
            let sync = MenuRow::item(SYNC_REQUIREMENTS, "Sync Requirements from Imports\u{2026}");
            rows.splice(at..at, [sync, MenuRow::Sep]);
        }
        if let Some(target) = self.runnable.as_ref().filter(|_| file) {
            let title = match &self.native {
                Some(config) => format!("Run '{}'", config.name),
                None => crate::exec::targets::title(target),
            };
            let at =
                rows.iter().position(|r| matches!(r, MenuRow::Item { id, .. } if *id == BESIDE)).unwrap_or(rows.len());
            rows.splice(
                at..at,
                [
                    MenuRow::item(RUN, title.clone()),
                    MenuRow::item(DEBUG, title.replacen("Run", "Debug", 1)),
                    MenuRow::Sep,
                ],
            );
            if self.native.as_ref().is_some_and(|c| c.id.starts_with(crate::lang::jvm::kotlin::kotlinnative::ID)) {
                rows.remove(at + 1);
            }
        }
        rows.extend(self.tool_rows());
        let (list, open_in) = self.plugin_entries(cx);
        crate::plugins::ui::extend_file_menu(&mut rows, &list, &open_in, PLUGIN);
        rows
    }

    fn external_tools(&self) -> Vec<(String, Vec<String>)> {
        crate::exec::exttools::grouped(&self.backend.effective().external_tools)
    }

    /// A submenu for each group of external tools, run on the clicked file or folder.
    fn tool_rows(&self) -> Vec<MenuRow> {
        let mut id = cmd::EXTERNAL_TOOL..;
        let groups = self.external_tools().into_iter().map(|(label, names)| {
            let rows = names.into_iter().zip(id.by_ref()).map(|(name, id)| MenuRow::data(id, name)).collect();
            MenuRow::Sub { label, rows }
        });
        let groups: Vec<_> = groups.collect();
        if groups.is_empty() { groups } else { [vec![MenuRow::Sep], groups].concat() }
    }

    /// `run`, given by a shortcut, about the selection when its plugin offers it for files here.
    pub(crate) fn about_selection(&self, run: RunCommand, window: &Window, cx: &App) -> RunCommand {
        let bare = run.arg.is_none() && run.paths.is_empty() && run.git.is_none();
        if !bare || !self.focus.is_focused(window) {
            return run;
        }
        let entries = self.plugin_entries(cx).0;
        let paths = self.selection();
        match entries.iter().find(|e| e.plugin == run.plugin && e.command == run.command) {
            Some(e) if e.project_view => e.action(Some(self.pane_context().to_string()), &paths),
            Some(e) if !paths.is_empty() => e.action(Some(crate::plugins::ui::path_arg(&paths[0], None)), &paths),
            _ => run,
        }
    }

    /// What plugins add to the menu of the selection.
    fn plugin_entries(&self, cx: &App) -> (Vec<MenuEntry>, Vec<MenuEntry>) {
        let sel = self.selection();
        let dir = self.rows.iter().any(|r| Some(&r.path) == sel.first() && r.dir);
        crate::plugins::ui::project_menu(&sel, dir, &self.pane_context(), &self.backend, cx)
    }

    fn option_rows(&self, cx: &App) -> Vec<MenuRow> {
        use cmd::*;
        let mark = |on: bool| if on { "\u{2713}" } else { "" };
        let mut rows = self.pane_rows(cx);
        rows.extend([
            MenuRow::item(PREVIEW_TAB, "Enable Preview Tab").hint(mark(self.preview_tab)),
            MenuRow::item(SINGLE_CLICK_OPEN, "Open Files with Single Click").hint(mark(self.single_click_open)),
            MenuRow::item(AUTOSCROLL, "Always Select Opened File").hint(mark(self.autoscroll)),
            MenuRow::item(FOLDERS_FIRST, "Sort Folders First").hint(mark(self.folders_first)),
            MenuRow::item(SHOW_HIDDEN, "Show Hidden Files").hint(mark(self.show_hidden)),
            MenuRow::item(SHOW_EXCLUDED, "Show Excluded Files").hint(mark(self.show_excluded)),
            MenuRow::item(SHOW_ROOT_PATHS, "Show Root Paths").hint(mark(self.show_root_paths)),
            MenuRow::item(FILE_DETAILS, "File Details").hint(mark(self.file_details)),
            MenuRow::item(FLATTEN, "Flatten Packages").hint(mark(self.flatten)),
            MenuRow::item(COMPACT, "Compact Middle Packages").hint(mark(self.compact)),
            MenuRow::item(FILE_NESTING, "File Nesting").hint(mark(self.nesting)),
            MenuRow::item(NESTING_RULES, "File Nesting Rules…"),
            MenuRow::item(STICKY, "Sticky Folders").hint(mark(self.sticky.is_some())),
        ]);
        if self.unity.is_some() {
            rows.push(MenuRow::item(UNITY_META, "Show Missing Meta Warnings").hint(mark(self.unity_meta_warnings)));
        }
        rows.extend([
            MenuRow::Sep,
            MenuRow::item(SORT_NAME, "Sort by Name").hint(mark(self.sort == Sort::Name)),
            MenuRow::item(SORT_TYPE, "Sort by Type").hint(mark(self.sort == Sort::Type)),
            MenuRow::item(SORT_MODIFIED, "Sort by Modification Time").hint(mark(self.sort == Sort::Modified)),
        ]);
        rows
    }

    /// A folder with a `go.mod` inside the project's `go.work` folder that the workspace does not use yet.
    fn go_work_candidate(&self, dir: Option<&PathBuf>) -> bool {
        let (Some(root), Some(dir)) = (self.root.as_ref(), dir) else { return false };
        let Ok(work) = crate::backend::read_text(&self.backend.host, &root.join("go.work")) else { return false };
        dir.starts_with(root)
            && self.backend.is_file(&dir.join("go.mod"))
            && !crate::project::modules::go_work_uses(&work)
                .iter()
                .any(|u| crate::project::modules::join_clean(root, u) == *dir)
    }

    /// The menu of a right-click, on the selected row.
    pub(super) fn menu_at_selection(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.current() else { return };
        let handle = self.scroll.0.borrow().base_handle.clone();
        let (list, y) = (handle.bounds(), handle.offset().y + metrics::row() * (row as f32 + 0.5));
        let at = point(list.center().x, list.top() + y.clamp(px(0.), list.size.height));
        self.open_menu(Pop::Item(at), cx);
    }

    pub(super) fn open_menu(&mut self, menu: Pop, cx: &mut Context<Self>) {
        self.crate_workspace = self.cargo_workspace_here();
        self.runnable = match (&menu, self.selection().as_slice(), &self.root) {
            (Pop::Item(_), [path], Some(root)) if self.rows.iter().any(|r| &r.path == path && !r.dir) => {
                let rel = path.strip_prefix(root).unwrap_or(path).to_string_lossy().into_owned();
                let big = !self.backend.is_remote()
                    && std::fs::metadata(path).map_or(true, |m| m.len() as usize > crate::exec::targets::MAX_SCAN);
                let text = if big {
                    String::new()
                } else {
                    crate::backend::read_text(&self.backend.host, path).unwrap_or_default()
                };
                let found = crate::exec::targets::find_at(path, &rel, &text);
                let whole = crate::exec::targets::loose_whole(&found, path, crate::exec::targets::is_loose(path));
                let pick = found
                    .iter()
                    .find(|t| {
                        t.kind == crate::exec::targets::Kind::Main
                            && !crate::exec::targets::kotlin_main_runs_nothing(t, path)
                    })
                    .or(whole.as_ref())
                    .or_else(|| found.iter().find(|t| t.kind == crate::exec::targets::Kind::Suite))
                    .or_else(|| {
                        found.iter().find(|t| t.kind == crate::exec::targets::Kind::Bench && t.path.is_empty())
                    });
                self.native = None;
                let kotlin = pick.and_then(|t| {
                    let run = self.runs.as_ref()?.upgrade()?;
                    crate::lang::jvm::kotlin::kotlinnative::resolve_in(run.read(cx), path, t)
                });
                let script = pick.is_none().then(|| crate::exec::targets::script_in(&rel, &text)).flatten();
                if script.is_some()
                    && let Some(dir) = crate::exec::targets::script_dir(path, &rel)
                {
                    crate::exec::targets::warm_project_node_version(dir, &self.backend);
                }
                match pick {
                    // A native-only source set has no JVM class to run: its one executable, else no Run item.
                    Some(t) if kotlin.as_ref().is_some_and(|k| !k.jvm) => {
                        self.native = kotlin.and_then(|mut k| (k.native.len() == 1).then(|| k.native.remove(0)));
                        self.native.as_ref().map(|_| t.clone())
                    }
                    Some(t) if crate::exec::targets::is_gleam(path) => {
                        let run = self.runs.as_ref().and_then(|r| r.upgrade());
                        self.native = run.and_then(|r| crate::exec::targets::gleam_config(&rel, r.read(cx).configs()));
                        self.native.as_ref().map(|_| t.clone())
                    }
                    Some(t) if crate::exec::targets::is_native(path) => {
                        let run = self.runs.as_ref().and_then(|r| r.upgrade());
                        let configs = run.as_ref().map(|r| r.read(cx).configs()).unwrap_or_default();
                        self.native = crate::exec::targets::native_config(t, path, &rel, "", configs).or_else(|| {
                            (t.kind == crate::exec::targets::Kind::Main)
                                .then(|| crate::exec::targets::single_file_config(path, &rel))
                                .flatten()
                        });
                        self.native.as_ref().map(|_| t.clone())
                    }
                    pick => pick.cloned().or(script),
                }
            }
            _ => None,
        };
        self.menu = Some(menu);
        cx.notify();
    }

    pub(super) fn menu_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (at, rows, prefix) = match self.menu.as_ref()? {
            Pop::Item(at) => (*at, self.item_rows(cx), "tree-menu"),
            Pop::Options(at) => (*at, self.option_rows(cx), "tree-options"),
            Pop::New(at) => (*at, self.new_rows_here(), "tree-new"),
        };
        let (pick, close) = (cx.entity(), cx.entity());
        Some(
            ctxpop::menu(
                prefix,
                at,
                &rows,
                move |id| {
                    let tree = pick.clone();
                    Box::new(move |_, window, cx| tree.update(cx, |t, cx| t.run_command(id, window, cx)))
                },
                move |_, cx| {
                    close.update(cx, |t, cx| {
                        t.menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element(),
        )
    }

    /// Runs a command of the context menu or the options menu.
    pub fn run_command(&mut self, command: usize, window: &mut Window, cx: &mut Context<Self>) {
        use cmd::*;
        self.menu = None;
        let paths = self.selection();
        if command >= PLUGIN {
            let entries = self.plugin_entries(cx);
            let about = self.pane_context();
            return crate::plugins::ui::run_project_entry(&entries, command - PLUGIN, &paths, &about, window, cx);
        }
        if command >= PANE {
            return self.pick_pane(command - PANE, cx);
        }
        let relative =
            |p: &PathBuf| self.root.as_deref().and_then(|r| p.strip_prefix(r).ok()).map(|r| r.display().to_string());
        let joined = |list: Vec<String>| ClipboardItem::new_string(list.join("\n"));
        match command {
            SOLUTION_PANE => self.choose_solution_pane(cx),
            ADD_DOTNET_PROJECT => {
                if let Some(place) = self.solution_place() {
                    cx.emit(TreeEvent::AddDotnetProject(place));
                }
            }
            NEW_SOLUTION_FOLDER | RENAME_SOLUTION_FOLDER | REMOVE_SOLUTION_FOLDER => {
                use crate::lang::dotnet::solutionfolders::Operation;
                let operation = match command {
                    NEW_SOLUTION_FOLDER => Operation::New,
                    RENAME_SOLUTION_FOLDER => Operation::Rename,
                    _ => Operation::Remove,
                };
                if let Some(place) = self.solution_place() {
                    cx.emit(TreeEvent::SolutionFolder(operation, place));
                }
            }
            OPEN_PROJECT_FILE => {
                if let Some(file) = self.solution_file() {
                    cx.emit(TreeEvent::Open(file));
                }
            }
            NEW_FILE | NEW_DIR => self.new_item(command == NEW_DIR, window, cx),
            NEW_TEMPLATE..EXTERNAL_TOOL => {
                let n = command - NEW_TEMPLATE;
                self.new_from_template(n / KINDS, n % KINDS, window, cx)
            }
            NEW_PACKAGE => self.new_package(PackageKind::Jvm, window, cx),
            NEW_PY_PACKAGE => self.new_package(PackageKind::Python, window, cx),
            NEW_CRATE => self.new_crate(cx),
            NEW_BUNDLE => self.new_bundle(cx),
            CUT | COPY => {
                let cut = command == CUT;
                let paths: Vec<PathBuf> = paths
                    .into_iter()
                    .filter(|p| if cut { !self.is_fixed(p) } else { !p.starts_with(libraries_node()) })
                    .collect();
                if !paths.is_empty() {
                    self.clip = Some((paths, cut));
                }
            }
            PASTE => self.paste(window, cx),
            SEND_TO_AGENT => cx.emit(TreeEvent::SendToAgent(paths)),
            P_ABS => cx.write_to_clipboard(joined(paths.iter().map(|p| p.display().to_string()).collect())),
            P_NAME => cx.write_to_clipboard(joined(
                paths.iter().filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).collect(),
            )),
            P_REL => cx.write_to_clipboard(joined(paths.iter().filter_map(relative).collect())),
            OPEN => {
                if let Some(i) = self.current() {
                    self.activate(i, window, cx)
                }
            }
            USAGES => {
                if let Some(path) = paths.into_iter().next() {
                    self.find_usages(path, window, cx);
                }
            }
            RENAME => self.rename_selected(window, cx),
            CONVERT_PY_PACKAGE | CONVERT_PY_MODULE => {
                if let Some(path) = paths.into_iter().next() {
                    self.convert_python(path, window, cx);
                }
            }
            DELETE | SAFE_DELETE => self.delete_selected(window, cx),
            REFORMAT | OPTIMIZE_IMPORTS | REARRANGE => {
                if let Some(path) = paths.into_iter().next().filter(|p| !self.deny_write(p, cx)) {
                    let which = match command {
                        REFORMAT => FileCommand::Reformat,
                        REARRANGE => FileCommand::Rearrange,
                        _ => FileCommand::OptimizeImports,
                    };
                    cx.emit(TreeEvent::InFile(path, which));
                }
            }
            EXPORT_HTML => {
                let paths: Vec<PathBuf> = paths.into_iter().filter(|p| !p.starts_with(libraries_node())).collect();
                self.export_pages(paths, window, cx);
            }
            GO_PLAYGROUND => {
                if let [path] = paths.as_slice() {
                    crate::lang::go::goplayground::share_file(
                        &self.backend,
                        path.clone(),
                        self.overlay.clone(),
                        window,
                        cx,
                    );
                }
            }
            ASSOCIATED_APP => {
                for path in paths.iter().filter(|p| self.rows.iter().any(|r| &r.path == *p && !r.dir)) {
                    if let Err(e) = open_with_system(path, cx) {
                        let message = format!("Cannot open {} with its application: {e}", path.display());
                        self.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx));
                        break;
                    }
                }
            }
            COMPARE_DIRS => {
                if let [left, right] = paths.as_slice() {
                    cx.emit(TreeEvent::CompareDirectories(left.clone(), right.clone()));
                }
            }
            COMPARE_FILES => cx.emit(TreeEvent::CompareFiles(paths)),
            COMPARE_WITH => {
                let Some(left) = paths.into_iter().next() else { return };
                let archive = left.is_file();
                let chosen = cx.prompt_for_paths(PathPromptOptions {
                    files: archive,
                    directories: !archive,
                    multiple: false,
                    prompt: Some("Compare".into()),
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(paths))) = chosen.await
                        && let Some(right) = paths.into_iter().next()
                    {
                        this.update(cx, |_, cx| cx.emit(TreeEvent::CompareDirectories(left, right))).ok();
                    }
                })
                .detach();
            }
            BESIDE => {
                if let Some(path) = paths.into_iter().next() {
                    self.editors.update(cx, |a, cx| a.open_beside(path, window, cx));
                }
            }
            LOCAL_HISTORY | PUT_LABEL => {
                let kind = if command == PUT_LABEL { GitCommand::PutLabel } else { GitCommand::LocalHistory };
                cx.emit(TreeEvent::Git(kind, paths));
            }
            SVN_UPDATE..=SVN_SWITCH => cx.emit(TreeEvent::Git(GitCommand::Svn(command), paths)),
            GIT_ADD | GIT_UNSTAGE | GIT_ROLLBACK | GIT_HISTORY | GIT_COMPARE => {
                let kind = match command {
                    GIT_ADD => GitCommand::Add,
                    GIT_UNSTAGE => GitCommand::Unstage,
                    GIT_HISTORY => GitCommand::History,
                    GIT_COMPARE => GitCommand::Compare,
                    _ => GitCommand::Rollback,
                };
                cx.emit(TreeEvent::Git(kind, paths));
            }
            FINDER => {
                if let Some(path) = paths.first() {
                    cx.reveal_path(&ide_vfs::file_manager_path(path));
                }
            }
            TERMINAL => {
                if let Some(path) = paths.first() {
                    let dir = if self.rows.iter().any(|r| &r.path == path && r.dir) {
                        Some(path.clone())
                    } else {
                        path.parent().map(Path::to_path_buf)
                    };
                    cx.emit(TreeEvent::Terminal(dir.unwrap_or_default()));
                }
            }
            RUN | DEBUG => {
                let native = self.native.clone();
                let config = native.or_else(|| {
                    self.runnable.as_ref().zip(paths.first()).and_then(|(target, file)| {
                        let rel = self
                            .root
                            .as_deref()
                            .and_then(|r| file.strip_prefix(r).ok())
                            .unwrap_or(file)
                            .to_string_lossy()
                            .into_owned();
                        crate::exec::targets::config(target, file, &rel)
                    })
                });
                match config {
                    Some(config) if command == RUN => cx.emit(TreeEvent::Run(Box::new(config))),
                    Some(config) => cx.emit(TreeEvent::Debug(Box::new(config))),
                    None => self.overlay.update(cx, |o, cx| o.notify(Level::Info, "Nothing to run in this file", cx)),
                }
            }
            id if id >= EXTERNAL_TOOL => {
                let tools = self.external_tools().into_iter().flat_map(|(_, names)| names).nth(id - EXTERNAL_TOOL);
                if let (Some(tool), Some(path)) = (tools, paths.first()) {
                    cx.emit(TreeEvent::ExternalTool(tool, path.clone()));
                }
            }
            id if (GO_MODULE..GO_MODULE + 5).contains(&id) => {
                let op = paths
                    .first()
                    .and_then(|p| crate::lang::go::golang::ModOp::for_file(p).get(id - GO_MODULE).copied());
                if let (Some(op), Some(path)) = (op, paths.first()) {
                    cx.emit(TreeEvent::GoModule(op, path.clone()));
                }
            }
            GO_WORK_ADD => {
                let work = self.root.as_ref().map(|r| r.join("go.work"));
                let config = work.zip(paths.first()).and_then(|(work, dir)| {
                    let rel = dir.strip_prefix(work.parent()?).ok()?.to_string_lossy().into_owned();
                    crate::lang::go::golang::module_command(
                        crate::lang::go::golang::ModOp::Use,
                        &work,
                        Some(&format!("./{rel}")),
                    )
                });
                if let Some(config) = config {
                    cx.emit(TreeEvent::Run(Box::new(config)));
                }
            }
            GO_GENERATE_FILE | GO_GENERATE_PACKAGE => {
                let scope = if command == GO_GENERATE_FILE {
                    crate::lang::go::golang::Scope::File
                } else {
                    crate::lang::go::golang::Scope::Package
                };
                if let Some(config) = paths.first().and_then(|p| crate::lang::go::golang::generate(p, scope, &[])) {
                    cx.emit(TreeEvent::Run(Box::new(config)));
                }
            }
            XCODE_CLEAN | XCODE_DELETE_DATA => {
                if let Some(path) = paths.first() {
                    cx.emit(TreeEvent::XcodeContainer {
                        path: path.clone(),
                        delete_derived_data: command == XCODE_DELETE_DATA,
                    });
                }
            }
            SWIFT_RESOLVE | SWIFT_UPDATE => {
                if let Some(path) = paths.first() {
                    let operation = if command == SWIFT_RESOLVE {
                        crate::lang::native::swift::PackageOperation::Resolve
                    } else {
                        crate::lang::native::swift::PackageOperation::Update
                    };
                    cx.emit(TreeEvent::SwiftPackage(operation, path.clone()));
                }
            }
            INSTALL_DEPENDENCIES => {
                if let Some(path) = paths.first() {
                    cx.emit(TreeEvent::InstallDependencies(path.clone()));
                }
            }
            id if (DOTNET..DOTNET + crate::lang::dotnet::dotnetcmds::COMMANDS.len()).contains(&id) => {
                if let Some(path) = paths.first().cloned().or_else(|| self.solution_file()) {
                    cx.emit(TreeEvent::Dotnet(crate::lang::dotnet::dotnetcmds::COMMANDS[id - DOTNET], path.clone()));
                }
            }
            SYNC_REQUIREMENTS => {
                if let Some(path) = paths.first() {
                    cx.emit(TreeEvent::SyncRequirements(path.clone()));
                }
            }
            BOOKMARK => self.toggle_bookmark(cx),
            ADD_MAVEN => {
                let Some((maven, path)) = self.maven.clone().zip(paths.first()) else { return };
                maven.update(cx, |m, cx| {
                    if let Some(pom) = m.addable(path) {
                        m.set_linked(&pom, true, cx);
                    }
                });
            }
            EFFECTIVE_POM => {
                let Some((maven, path)) = self.maven.clone().zip(paths.first()) else { return };
                let project = maven.read(cx).project_of(path);
                // It asks the workspace which file is edited.
                window.defer(cx, move |window, cx| {
                    maven.update(cx, |m, cx| m.show_effective_pom(project, window, cx));
                });
            }
            OPEN_PROJECT => {
                if let Some(dir) = paths.into_iter().next() {
                    cx.emit(TreeEvent::OpenProject(dir));
                }
            }
            STICKY => self.toggle_sticky(cx),
            UNMARK => self.mark_as(None, &paths, cx),
            id if (MARK..MARK + ROLES.len()).contains(&id) => self.mark_as(Some(ROLES[id - MARK].0), &paths, cx),
            MOVE | COPY_TO => self.ask_destination(command == MOVE, window, cx),
            AUTOSCROLL => {
                let on = !self.autoscroll;
                self.set_autoscroll(on, cx);
            }
            FOLDERS_FIRST => self.folders_first = !self.folders_first,
            SHOW_HIDDEN => self.show_hidden = !self.show_hidden,
            SHOW_EXCLUDED => self.show_excluded = !self.show_excluded,
            SINGLE_CLICK_OPEN => self.single_click_open = !self.single_click_open,
            PREVIEW_TAB => self.preview_tab = !self.preview_tab,
            SORT_NAME => self.sort = Sort::Name,
            SORT_TYPE => self.sort = Sort::Type,
            SORT_MODIFIED => self.sort = Sort::Modified,
            SHOW_ROOT_PATHS => self.show_root_paths = !self.show_root_paths,
            FILE_DETAILS => self.file_details = !self.file_details,
            COMPACT => self.compact = !self.compact,
            FLATTEN => self.flatten = !self.flatten,
            UNITY_META => self.unity_meta_warnings = !self.unity_meta_warnings,
            FILE_NESTING => {
                (self.nesting, self.nesting_chosen) = (!self.nesting, true);
                self.open_parents.clear();
            }
            NESTING_RULES => {
                let rows = nesting::rows(&self.nesting_rules);
                let tree = cx.weak_entity();
                let generated = tree.clone();
                let prompt = Prompt {
                    title: "File Nesting Rules".into(),
                    body: "One parent suffix per line, its child suffixes separated by semicolons, for example .ts=.js; .js.map"
                        .into(),
                    input: None,
                    choices: vec![
                        Choice::new("Save", move |typed, _, cx| {
                            tree.update(cx, |t, cx| t.set_nesting_rules(typed, false, cx)).ok();
                        })
                        .primary(),
                        Choice::new("Add Compiled and Minified Files", move |typed, _, cx| {
                            generated.update(cx, |t, cx| t.set_nesting_rules(typed, true, cx)).ok();
                        }),
                        Choice::cancel(),
                    ],
                };
                self.overlay.update(cx, |o, cx| {
                    o.ask_message(prompt, &rows, window, cx);
                    // A list is read from its top, a message is written on at its end.
                    if let Some(area) = o.area() {
                        area.update(cx, |a, cx| a.set_selected_range(0..0, cx));
                    }
                });
            }
            _ => {}
        }
        if command == COMPACT {
            let loaded: Vec<PathBuf> = self.children.keys().cloned().collect();
            for dir in loaded {
                self.prefetch(&dir, cx);
            }
        }
        if command == FLATTEN {
            self.read_flat_packages(cx);
        }
        if (AUTOSCROLL..=SORT_MODIFIED).contains(&command)
            || (SHOW_HIDDEN..=FILE_DETAILS).contains(&command)
            || matches!(command, COMPACT | FLATTEN | PREVIEW_TAB | FILE_NESTING | UNITY_META)
        {
            self.save_options();
        }
        self.rebuild();
        cx.notify();
    }

    pub(super) fn save_options(&self) {
        let options = Options {
            always_select: self.autoscroll,
            autoscroll_to_source: false,
            sort: self.sort,
            folders_first: self.folders_first,
            show_hidden: self.show_hidden,
            show_excluded: self.show_excluded,
            single_click_open: self.single_click_open,
            preview_tab: self.preview_tab,
            show_root_paths: self.show_root_paths,
            file_details: self.file_details,
            compact: self.compact,
            flatten_packages: self.flatten,
            nesting: self.nesting_chosen.then_some(self.nesting),
            nesting_rules: Some(self.nesting_rules.clone()).filter(|r| *r != nesting::defaults()),
            pane: self.panes.chosen.clone(),
            unity_meta_warnings: self.unity_meta_warnings,
        };
        crate::app::session::ui_store(&self.backend.dirs.data, "tree", &options);
    }

    /// Export to HTML… of these files and folders.
    pub fn export_pages(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<crate::project::exportpages::ExportPagesDialog>> {
        (!paths.is_empty())
            .then(|| crate::project::exportpages::open(&self.backend, self.overlay.clone(), paths, window, cx))
    }

    pub fn find_usages(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let title = format!("Usages of {}", path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default());
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let info = ops::doc::doc_open(&host, &w, path).await?;
            let found = ops::lsp::lsp_file_references(&host, &w, ide_core::RequestId::next(), info.id).await;
            ops::doc::doc_close(&host, &w, info.id).await.ok();
            found
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(found) => {
                    let places = found.into_iter().map(|l| (l.path.to_path_buf(), l.range)).collect();
                    cx.emit(TreeEvent::Usages(title, places));
                }
                Err(e) => this.overlay.update(cx, |o, cx| o.notify(Level::Error, e.message, cx)),
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn row_dir(&self, i: usize) -> Option<PathBuf> {
        let row = self.rows.get(i).filter(|r| !r.new)?;
        self.panes.virtuals.get(&row.path).map(|v| v.dir.clone()).or_else(|| drop_dir(&row.path, row.dir))
    }

    /// Nests files by the rules `typed`; `generated` adds those for compiled and minified files.
    fn set_nesting_rules(&mut self, typed: Option<String>, generated: bool, cx: &mut Context<Self>) {
        let Some(rules) = nesting::parse(typed.as_deref().unwrap_or_default()) else {
            return self.overlay.update(cx, |o, cx| o.notify(Level::Error, "Invalid file nesting rules", cx));
        };
        self.nesting_rules = if generated { nesting::with_generated(&rules) } else { rules };
        self.open_parents.clear();
        (self.nesting, self.nesting_chosen) = (true, true);
        self.save_options();
        self.rebuild();
        cx.notify();
    }
}
