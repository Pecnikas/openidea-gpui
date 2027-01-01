//! The context menu of the changes and the View Options menu of the Commit window.

use super::*;

mod cmd {
    pub const SHOW_DIFF: usize = 1;
    pub const JUMP: usize = 2;
    pub const STAGE: usize = 3;
    pub const UNSTAGE: usize = 4;
    pub const ROLLBACK: usize = 5;
    pub const COPY_PATH: usize = 6;
    pub const COPY_NAME: usize = 7;
    pub const NEW_LIST: usize = 8;
    pub const RENAME: usize = 9;
    pub const SET_ACTIVE: usize = 10;
    pub const DELETE_LIST: usize = 11;
    pub const DELETE: usize = 12;
    pub const CREATE_PATCH: usize = 13;
    pub const ASSOCIATED_APP: usize = 14;
    pub const RESOLVE: usize = 15;
    pub const MOVE: usize = 100;
    /// The entries of plugins start here.
    pub const PLUGIN: usize = 1_000_000;
}

pub(super) struct Menu {
    staging: Staging,
    at: Point<Pixels>,
    /// The list whose header was clicked.
    list: Option<String>,
    files: Vec<PathBuf>,
}

impl CommitPanel {
    pub fn view_menu_open(&self) -> bool {
        self.view_menu.is_some()
    }

    pub fn open_menu(&mut self, key: &str, at: Point<Pixels>, cx: &mut Context<Self>) {
        if !self.selected.iter().any(|k| k == key) {
            self.selected = vec![key.to_owned()];
        }
        let Some(staging) = self.rows.iter().find(|r| r.key == key).map(|r| r.staging) else { return };
        let rows: Vec<&TreeRow> =
            self.rows.iter().filter(|r| r.staging == staging && self.selected.contains(&r.key)).collect();
        let mut files: Vec<PathBuf> = rows.iter().flat_map(|r| r.files.iter().cloned()).collect();
        files.sort();
        files.dedup();
        let list = match rows.as_slice() {
            [TreeRow { item: Item::List { id, .. }, .. }] if staging == Staging::All && id != UNVERSIONED => {
                Some(id.clone())
            }
            _ => None,
        };
        self.menu = Some(Menu { staging, at, list, files });
        cx.notify();
    }

    pub fn menu_open(&self) -> bool {
        self.menu.is_some()
    }

    fn menu_rows(&self, menu: &Menu, cx: &App) -> Vec<MenuRow> {
        let git = self.git.read(cx);
        let status: Vec<&FileStatus> = git.changes.iter().filter(|c| menu.files.contains(&c.path.0)).collect();
        let (can_stage, can_unstage, can_roll) = (
            menu.staging != Staging::Staged && status.iter().any(|c| c.unstaged.is_some()),
            menu.staging != Staging::Unstaged && status.iter().any(|c| c.staged.is_some()),
            menu.staging != Staging::Staged && status.iter().any(|c| c.unstaged.is_some()),
        );
        let common = |rows: &mut Vec<MenuRow>| {
            rows.push(MenuRow::Sep);
            rows.push(MenuRow::item(cmd::STAGE, "Stage").when(can_stage));
            rows.push(MenuRow::item(cmd::UNSTAGE, "Unstage").when(can_unstage));
            rows.push(MenuRow::item(cmd::ROLLBACK, "Rollback\u{2026}").when(can_roll));
        };
        let conflict = self.first_conflict(&menu.files, cx).is_some();
        if menu.list.is_some() {
            let active = menu.list.as_deref() == Some(git.lists.active.as_str());
            let mut rows = vec![
                MenuRow::item(cmd::NEW_LIST, "New Changelist\u{2026}"),
                MenuRow::item(cmd::RENAME, "Edit Changelist\u{2026}"),
                MenuRow::item(cmd::SET_ACTIVE, "Set Active Changelist").when(!active),
                MenuRow::item(cmd::DELETE_LIST, "Delete Changelist").when(!active),
            ];
            common(&mut rows);
            if conflict {
                rows.insert(0, MenuRow::item(cmd::RESOLVE, "Resolve Conflicts\u{2026}"));
                rows.insert(1, MenuRow::Sep);
            }
            return rows;
        }
        let mut rows = Vec::new();
        if conflict {
            rows.push(MenuRow::item(cmd::RESOLVE, "Resolve Conflicts\u{2026}"));
        }
        rows.extend([
            MenuRow::item(cmd::SHOW_DIFF, "Show Diff").when(menu.files.len() == 1),
            MenuRow::item(cmd::JUMP, "Jump to Source").when(menu.files.len() == 1),
            MenuRow::item(cmd::ASSOCIATED_APP, "Open in Associated Application")
                .when(!self.selected_files(menu.staging).is_empty()),
        ]);
        common(&mut rows);
        rows.push(MenuRow::item(cmd::CREATE_PATCH, "Create Patch\u{2026}").when(!status.is_empty()));
        let on_disk = !menu.files.is_empty() && menu.files.iter().all(|f| git.backend.exists(f));
        rows.push(
            MenuRow::item(cmd::DELETE, "Delete\u{2026}")
                .hint(if cfg!(target_os = "macos") { "\u{232B}" } else { "Delete" })
                .when(on_disk),
        );
        rows.push(MenuRow::Sep);
        rows.push(MenuRow::item(cmd::COPY_PATH, "Copy Path"));
        rows.push(MenuRow::item(cmd::COPY_NAME, "Copy File Name"));
        let plugins = self.plugin_entries(menu, cx);
        if !plugins.is_empty() {
            rows.push(MenuRow::Sep);
            rows.extend(crate::plugins::ui::rows(&plugins, cmd::PLUGIN));
        }
        if menu.staging != Staging::All {
            return rows;
        }
        rows.push(MenuRow::Sep);
        let mut moves: Vec<MenuRow> =
            git.lists.lists.iter().enumerate().map(|(i, l)| MenuRow::data(cmd::MOVE + i, l.name.clone())).collect();
        moves.push(MenuRow::item(cmd::NEW_LIST, "New Changelist\u{2026}"));
        rows.push(MenuRow::Sub { label: "Move to Another Changelist".into(), rows: moves });
        rows
    }

    /// The files of `menu` that were not deleted.
    fn remaining(&self, menu: &Menu, cx: &App) -> Vec<PathBuf> {
        let changes = self.git.read(cx).changes.iter().filter(|c| menu.files.contains(&c.path.0));
        changes.filter(|c| c.unstaged.or(c.staged) != Some(ChangeKind::Deleted)).map(|c| c.path.0.clone()).collect()
    }

    fn plugin_entries(&self, menu: &Menu, cx: &App) -> Vec<crate::plugins::ui::MenuEntry> {
        use crate::plugins::ui;
        ui::changes_menu(ui::CHANGES, &self.remaining(menu, cx), &self.git.read(cx).backend, cx)
    }

    /// The files of the selected file rows that are on disk.
    fn selected_files(&self, staging: Staging) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = self
            .rows
            .iter()
            .filter(|r| r.staging == staging && self.selected.contains(&r.key))
            .filter_map(|r| if let Item::File { path, .. } = &r.item { Some(path.clone()) } else { None })
            .filter(|p| p.is_file())
            .collect();
        files.sort();
        files.dedup();
        files
    }

    pub fn run_command(&mut self, command: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.take() else { return };
        cx.notify();
        let git = self.git.clone();
        let status: Vec<FileStatus> =
            git.read(cx).changes.iter().filter(|c| menu.files.contains(&c.path.0)).cloned().collect();
        let paths = |keep: &dyn Fn(&FileStatus) -> bool| -> Vec<PathBuf> {
            status.iter().filter(|c| keep(c)).map(|c| c.path.0.clone()).collect()
        };
        let rels: Vec<String> = status.iter().map(|c| c.rel_path.clone()).collect();
        match command {
            cmd::SHOW_DIFF => menu.files.first().cloned().into_iter().for_each(|p| self.open_diff(p, cx)),
            cmd::RESOLVE => {
                if let Some(path) = self.first_conflict(&menu.files, cx) {
                    self.resolve_conflicts(path, window, cx);
                }
            }
            cmd::JUMP => {
                if let Some(path) = menu.files.first().cloned() {
                    self.workspace.update(cx, |w, cx| w.open_file(path, None, window, cx)).ok();
                }
            }
            cmd::ASSOCIATED_APP => {
                for path in self.selected_files(menu.staging) {
                    if let Err(e) = crate::project::tree::open_with_system(&path, cx) {
                        let text = crate::app::locale::messages(
                            "Cannot open {file} with its application: {error}",
                            &[("file", &path.display().to_string()), ("error", &e.to_string())],
                        );
                        self.workspace.update(cx, |w, cx| w.notify(crate::ui::prompt::Level::Error, text, cx)).ok();
                        break;
                    }
                }
            }
            cmd::STAGE => {
                let files = paths(&|c| c.unstaged.is_some());
                self.set_checked(&files, true, cx);
                git.update(cx, |g, cx| g.stage(files, cx));
            }
            cmd::UNSTAGE => {
                let files = paths(&|c| c.staged.is_some());
                self.set_checked(&files, false, cx);
                git.update(cx, |g, cx| g.unstage(files, cx));
            }
            cmd::ROLLBACK => {
                let files = paths(&|c| c.unstaged.is_some());
                git.update(cx, |g, cx| g.confirm_rollback(files, window, cx));
            }
            cmd::DELETE => git.update(cx, |g, cx| g.confirm_delete(menu.files.clone(), window, cx)),
            cmd::CREATE_PATCH => git.update(cx, |g, cx| g.ask_changes_patch(paths(&|_| true), window, cx)),
            cmd::COPY_PATH | cmd::COPY_NAME => {
                let text: Vec<String> = menu
                    .files
                    .iter()
                    .map(|p| {
                        if command == cmd::COPY_PATH {
                            p.display().to_string()
                        } else {
                            p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
                        }
                    })
                    .collect();
                cx.write_to_clipboard(ClipboardItem::new_string(text.join("\n")));
            }
            cmd::NEW_LIST => self.ask_list("New Changelist", String::new(), None, rels, window, cx),
            cmd::RENAME => {
                let id = menu.list.clone().unwrap_or_default();
                let name =
                    git.read(cx).lists.lists.iter().find(|l| l.id == id).map(|l| l.name.clone()).unwrap_or_default();
                self.ask_list("Edit Changelist", name, Some(id), Vec::new(), window, cx);
            }
            cmd::SET_ACTIVE => {
                let id = menu.list.clone().unwrap_or_default();
                git.update(cx, |g, cx| g.edit_lists(|s| s.active = id, cx));
            }
            cmd::DELETE_LIST => {
                let id = menu.list.clone().unwrap_or_default();
                git.update(cx, |g, cx| {
                    g.edit_lists(
                        |s| {
                            super::lists::remove_list(s, &id);
                        },
                        cx,
                    )
                });
            }
            n if n >= cmd::PLUGIN => {
                if let Some(entry) = self.plugin_entries(&menu, cx).get(n - cmd::PLUGIN) {
                    window.dispatch_action(Box::new(entry.action(None, &self.remaining(&menu, cx))), cx);
                }
            }
            n if n >= cmd::MOVE => {
                let id = git.read(cx).lists.lists.get(n - cmd::MOVE).map(|l| l.id.clone());
                if let Some(id) = id {
                    git.update(cx, |g, cx| g.edit_lists(|s| super::lists::move_files(s, &rels, &id), cx));
                }
            }
            _ => {}
        }
    }

    /// Asks for a list name; `rename` edits that list, else a new one is made and `rels` move into it.
    pub(super) fn ask_list(
        &mut self,
        title: &str,
        name: String,
        rename: Option<String>,
        rels: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let git = self.git.clone();
        let prompt = crate::ui::prompt::Prompt {
            title: title.to_owned(),
            body: String::new(),
            input: Some(name),
            choices: vec![
                crate::ui::prompt::Choice::new("OK", move |text, _, cx| {
                    let name = text.unwrap_or_default().trim().to_owned();
                    if name.is_empty() {
                        return;
                    }
                    git.update(cx, |g, cx| {
                        g.edit_lists(
                            |s| match rename {
                                Some(id) => {
                                    s.lists.iter_mut().filter(|l| l.id == id).for_each(|l| l.name = name.clone())
                                }
                                None => {
                                    let id = super::lists::add_list(s, &name);
                                    super::lists::move_files(s, &rels, &id);
                                }
                            },
                            cx,
                        )
                    });
                })
                .primary(),
                crate::ui::prompt::Choice::cancel(),
            ],
        };
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        }
    }

    pub(super) fn view_menu_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.view_menu?;
        let rows = vec![
            MenuRow::item(0, "Group By Directory").active(self.by_dir),
            MenuRow::Sep,
            MenuRow::item(1, "Show Diff Preview").active(self.preview),
        ];
        let (pick, close) = (cx.entity(), cx.entity());
        Some(
            ctxpop::menu(
                "commit-view-menu",
                at,
                &rows,
                move |id| {
                    let panel = pick.clone();
                    Box::new(move |_, _, cx| {
                        panel.update(cx, |p, cx| {
                            p.view_menu = None;
                            if id == 0 {
                                p.set_by_dir(!p.by_dir, cx);
                            } else {
                                p.set_preview(!p.preview, cx);
                            }
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |p, cx| {
                        p.view_menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element(),
        )
    }

    pub(super) fn menu_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let (at, rows) = (menu.at, self.menu_rows(menu, cx));
        let (pick, close) = (cx.entity(), cx.entity());
        Some(
            ctxpop::menu(
                "commit-menu",
                at,
                &rows,
                move |id| {
                    let panel = pick.clone();
                    Box::new(move |_, window, cx| panel.update(cx, |p, cx| p.run_command(id, window, cx)))
                },
                move |_, cx| {
                    close.update(cx, |p, cx| {
                        p.menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element(),
        )
    }
}
