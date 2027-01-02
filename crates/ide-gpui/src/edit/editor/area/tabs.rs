//! Drawing the groups with their tab strips, and the menus of a tab.

use super::*;

impl EditorArea {
    fn plugin_tab_entries(
        &self,
        path: &PathBuf,
        cx: &App,
    ) -> (Vec<crate::plugins::ui::MenuEntry>, Vec<crate::plugins::ui::MenuEntry>) {
        let backend = &self.services.backend;
        crate::plugins::ui::file_menu("editorTab.context", std::slice::from_ref(path), false, backend, cx)
    }

    fn tab_rows(&self, gid: usize, view: &Entity<DocView>, cx: &App) -> Vec<Row> {
        use cmd::*;
        let Some(g) = self.at(gid).map(|i| &self.groups[i]) else { return Vec::new() };
        let at = g.tabs.iter().position(|t| t == view).unwrap_or(0);
        let split = self.groups.len() > 1;
        let inside = self.root.as_ref().is_some_and(|r| view.read(cx).path.starts_with(r));
        let relative =
            self.root.as_ref().and_then(|r| view.read(cx).path.strip_prefix(r).ok()).map(|p| p.display().to_string());
        let mut rows = vec![
            hinted(Row::item(CLOSE, "Close"), &crate::shell::workspace::CloseTab, cx),
            Row::item(OTHERS, "Close Other Tabs").when(g.tabs.len() > 1),
            Row::item(ALL, "Close All Tabs"),
            Row::item(UNMODIFIED, "Close Unmodified Tabs"),
            Row::item(ALL_BUT_PINNED, "Close All but Pinned")
                .when(g.tabs.iter().any(|t| self.pinned.contains(&t.entity_id()))),
            Row::item(LEFT, "Close Tabs to the Left").when(at > 0),
            Row::item(RIGHT, "Close Tabs to the Right").when(at + 1 < g.tabs.len()),
        ];
        if g.tabs.iter().any(|t| t.read(cx).read_only && !self.pinned.contains(&t.entity_id())) {
            rows.push(Row::item(READ_ONLY, "Close All Read-Only Tabs"));
        }
        rows.push(Row::Sep);
        if let Some(rel) = relative.as_deref().filter(|r| crate::ui::filecolor::pattern(r).is_some()) {
            let (scopes, colors) = crate::ui::filecolor::stored(&self.services.backend);
            let current = crate::ui::filecolor::own(&scopes, &colors, rel);
            let mut colours: Vec<Row> = crate::ui::filecolor::NAMES
                .iter()
                .enumerate()
                .map(|(i, (name, label))| {
                    let row = Row::item(COLOR + i, *label).active(current.as_deref() == Some(*name));
                    if current.as_deref() == Some(*name) { row.hint("\u{2713}") } else { row }
                })
                .collect();
            if current.is_some() {
                colours.push(Row::Sep);
                colours.push(Row::item(CLEAR_COLOR, "Clear File Color"));
            }
            rows.extend([Row::Sub { label: "File Color".into(), rows: colours }, Row::Sep]);
        }
        rows.extend([
            Row::Sub {
                label: "Copy Path/Reference\u{2026}".into(),
                rows: [
                    Some(Row::item(COPY_ABSOLUTE, "Absolute Path")),
                    Some(Row::item(COPY_ABSOLUTE_LINE, "Absolute Path with Line Number")),
                    Some(Row::item(COPY_NAME, "File Name")),
                    inside.then(|| Row::item(COPY_RELATIVE, "Path From Content Root")),
                    inside.then(|| Row::item(COPY_RELATIVE_LINE, "Path with Line Number")),
                    Some(Row::item(COPY_REFERENCE, "Reference").hint(&clipped(&view.read(cx).reference(cx)))),
                ]
                .into_iter()
                .flatten()
                .collect(),
            },
            Row::Sep,
            hinted(Row::item(SPLIT_RIGHT, "Split Right"), &crate::shell::workspace::SplitRight, cx),
            Row::item(MOVE_RIGHT, "Split and Move Right"),
            Row::item(SPLIT_DOWN, "Split Down"),
            Row::item(MOVE_DOWN, "Split and Move Down"),
        ]);
        if split {
            rows.extend([
                Row::item(MOVE_OPPOSITE, "Move to Opposite Group"),
                Row::item(OPEN_OPPOSITE, "Open in Opposite Group"),
                Row::item(FLIP, "Change Splitter Orientation"),
                Row::item(MAXIMIZE, if self.maximized { "Normalize Splits" } else { "Maximize Editor" }),
                Row::item(UNSPLIT, "Unsplit"),
                Row::item(UNSPLIT_ALL, "Unsplit All"),
            ]);
        }
        rows.extend([
            Row::Sep,
            Row::item(PIN, if self.pinned.contains(&view.entity_id()) { "Unpin Tab" } else { "Pin Tab" }),
        ]);
        if !view.read(cx).is_dirty() {
            rows.push(Row::item(NEW_WINDOW, "Open in New Window"));
        }
        if view.read(cx).path.file_name().is_some_and(|n| n == "Package.swift") {
            rows.extend([
                Row::Sep,
                Row::item(SWIFT_RESOLVE, crate::lang::native::swift::PackageOperation::Resolve.title()),
                Row::item(SWIFT_UPDATE, crate::lang::native::swift::PackageOperation::Update.title()),
            ]);
        }
        if let Some(manifest) = crate::project::installdeps::Manifest::of(&view.read(cx).path, self.root.as_deref()) {
            rows.extend([Row::Sep, Row::item(INSTALL_DEPENDENCIES, manifest.title())]);
        }
        let requirements = view.read(cx).path.file_name().and_then(|n| n.to_str());
        if requirements.is_some_and(ide_workspace::dependencies::python::is_requirements_file) {
            rows.extend([Row::Sep, Row::item(SYNC_REQUIREMENTS, "Sync Requirements from Imports\u{2026}")]);
        }
        rows.extend([
            Row::Sep,
            hinted(Row::item(REOPEN, "Reopen Closed Tab"), &crate::shell::workspace::ReopenClosedTab, cx)
                .when(!self.closed.is_empty()),
            Row::Sep,
            Row::item(REVEAL, crate::shell::ctxmenu::REVEAL).when(!self.services.backend.is_remote()),
            Row::Sep,
            Row::item(BOOKMARK_TABS, "Bookmark Open Tabs\u{2026}"),
        ]);
        let (list, open_in) = self.plugin_tab_entries(&view.read(cx).path, cx);
        crate::plugins::ui::extend_file_menu(&mut rows, &list, &open_in, PLUGIN);
        rows
    }

    /// Pins or unpins `view`; a pinned tab moves in front of the unpinned ones of its group.
    fn toggle_pin(&mut self, gid: usize, view: &Entity<DocView>) {
        let id = view.entity_id();
        self.preview = self.preview.filter(|p| *p != id);
        if !self.pinned.remove(&id) {
            self.pinned.insert(id);
            let Some(gi) = self.at(gid) else { return };
            let pinned = &self.pinned;
            let g = &mut self.groups[gi];
            let active = g.tabs.get(g.active).cloned();
            g.tabs.retain(|t| t != view);
            let at = g.tabs.iter().take_while(|t| pinned.contains(&t.entity_id())).count();
            g.tabs.insert(at, view.clone());
            g.active = active.and_then(|a| g.tabs.iter().position(|t| *t == a)).unwrap_or(0);
        }
    }

    /// Opens the file of the tab closed last again.
    pub fn reopen_closed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while let Some(path) = self.closed.pop() {
            if self.services.backend.exists(&path) && !self.tabs.iter().any(|t| t.read(cx).path == path) {
                return self.open(path, None, window, cx);
            }
        }
    }

    /// Runs a command of the tab menu on `view` in group `gid`.
    pub fn run_tab_command(
        &mut self,
        command: usize,
        gid: usize,
        view: &Entity<DocView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use cmd::*;
        self.menu = None;
        if command >= PLUGIN {
            let path = view.read(cx).path.clone();
            let entries = self.plugin_tab_entries(&path, cx);
            return crate::plugins::ui::run_file_entry(&entries, command - PLUGIN, &[path], window, cx);
        }
        let Some(gi) = self.at(gid) else { return };
        let tabs = self.groups[gi].tabs.clone();
        let at = tabs.iter().position(|t| t == view).unwrap_or(0);
        let close = |this: &mut Self, list: Vec<Entity<DocView>>, window: &mut Window, cx: &mut Context<Self>| {
            for v in list {
                this.close_in(&v, Some(gid), window, cx);
            }
        };
        let path = view.read(cx).path.clone();
        let pins = self.pinned.clone();
        let pinned = |t: &Entity<DocView>| pins.contains(&t.entity_id());
        let copy = |text: String, cx: &mut Context<Self>| cx.write_to_clipboard(ClipboardItem::new_string(text));
        match command {
            CLOSE => close(self, vec![view.clone()], window, cx),
            OTHERS => close(self, tabs.iter().filter(|t| *t != view && !pinned(t)).cloned().collect(), window, cx),
            ALL => close(self, tabs, window, cx),
            ALL_BUT_PINNED => close(self, tabs.iter().filter(|t| !pinned(t)).cloned().collect(), window, cx),
            UNMODIFIED => {
                close(self, tabs.iter().filter(|t| !t.read(cx).is_dirty() && !pinned(t)).cloned().collect(), window, cx)
            }
            LEFT => close(self, tabs[..at].iter().filter(|t| !pinned(t)).cloned().collect(), window, cx),
            RIGHT => close(self, tabs[at + 1..].iter().filter(|t| !pinned(t)).cloned().collect(), window, cx),
            PIN => self.toggle_pin(gid, view),
            READ_ONLY => {
                close(self, tabs.iter().filter(|t| t.read(cx).read_only && !pinned(t)).cloned().collect(), window, cx)
            }
            NEW_WINDOW => {
                self.close_in(view, Some(gid), window, cx);
                window.defer(cx, move |_, cx| {
                    crate::shell::workspace::Workspace::open_sharing(path, cx);
                });
            }
            REOPEN => self.reopen_closed(window, cx),
            REVEAL => cx.reveal_path(&ide_vfs::file_manager_path(&path)),
            SWIFT_RESOLVE => {
                cx.emit(AreaEvent::SwiftPackage(crate::lang::native::swift::PackageOperation::Resolve, path))
            }
            SWIFT_UPDATE => {
                cx.emit(AreaEvent::SwiftPackage(crate::lang::native::swift::PackageOperation::Update, path))
            }
            SYNC_REQUIREMENTS => cx.emit(AreaEvent::SyncRequirements(path)),
            INSTALL_DEPENDENCIES => cx.emit(AreaEvent::InstallDependencies(path)),
            BOOKMARK_TABS => window.dispatch_action(Box::new(crate::navigate::bookmarks::BookmarkOpenTabs), cx),
            n @ COLOR..=CLEAR_COLOR => {
                self.set_file_color(&path, crate::ui::filecolor::NAMES.get(n - COLOR).map(|c| c.0), cx)
            }
            COPY_ABSOLUTE => copy(path.display().to_string(), cx),
            COPY_ABSOLUTE_LINE => copy(view.read(cx).path_with_line(true, cx), cx),
            COPY_RELATIVE_LINE => copy(view.read(cx).path_with_line(false, cx), cx),
            COPY_NAME => copy(view.read(cx).name(), cx),
            COPY_REFERENCE => copy(view.read(cx).reference(cx), cx),
            COPY_RELATIVE => {
                if let Some(rel) = self.root.as_ref().and_then(|r| path.strip_prefix(r).ok()) {
                    copy(rel.display().to_string(), cx)
                }
            }
            SPLIT_RIGHT | MOVE_RIGHT | SPLIT_DOWN | MOVE_DOWN => {
                self.focus_tab(gid, view, cx);
                let dir = if matches!(command, SPLIT_RIGHT | MOVE_RIGHT) { Dir::Row } else { Dir::Column };
                self.split(dir, matches!(command, MOVE_RIGHT | MOVE_DOWN), cx);
            }
            MOVE_OPPOSITE | OPEN_OPPOSITE => {
                let leaves = self.layout.leaves();
                let from = leaves.iter().position(|l| *l == gid).unwrap_or(0);
                let to = leaves[(from + 1) % leaves.len()];
                if to != gid {
                    self.place(view, to, OpenMode::Focus, cx);
                    if command == MOVE_OPPOSITE {
                        self.detach(view, gid);
                    }
                    self.changed(cx);
                }
            }
            FLIP => {
                self.focus = gid;
                self.flip_split(cx)
            }
            MAXIMIZE => {
                self.focus = gid;
                self.toggle_maximized(cx)
            }
            UNSPLIT => self.unsplit(gid, cx),
            UNSPLIT_ALL => self.unsplit_all(cx),
            n if n >= TAB => self.activate_in(gid, n - TAB, cx),
            _ => {}
        }
        cx.notify();
    }

    pub fn set_file_color(&mut self, path: &Path, color: Option<&str>, cx: &mut Context<Self>) {
        let Some(rel) = self.root.as_ref().and_then(|r| path.strip_prefix(r).ok()).map(|p| p.display().to_string())
        else {
            return;
        };
        if crate::ui::filecolor::pattern(&rel).is_none() {
            return;
        }
        use crate::ui::filecolor::{COLORS, SCOPES, set_color, set_scope};
        let backend = self.services.backend.clone();
        let (file, color) = (rel.clone(), color.map(str::to_owned));
        let colored = color.is_some();
        let scopes = backend.change_project(
            SCOPES,
            move |mut scopes| {
                set_scope(&mut scopes, &file, colored);
                vec![(SCOPES, serde_json::json!(scopes))]
            },
            cx,
        );
        let colors = backend.change_project(
            COLORS,
            move |mut colors| {
                set_color(&mut colors, &rel, color.as_deref());
                vec![(COLORS, serde_json::json!(colors))]
            },
            cx,
        );
        cx.spawn(async move |_, cx| {
            let (scopes, colors) = (scopes.await, colors.await);
            if scopes.is_ok() || colors.is_ok() {
                // The tab and the project view take the new colour.
                cx.update(|cx| {
                    crate::ui::filecolor::invalidate(&backend.window, cx);
                    cx.refresh_windows();
                });
            }
        })
        .detach();
    }

    pub(super) fn focus_tab(&mut self, gid: usize, view: &Entity<DocView>, cx: &mut Context<Self>) {
        if let Some(i) = self.at(gid).and_then(|g| self.groups[g].tabs.iter().position(|t| t == view)) {
            self.activate_in(gid, i, cx);
        }
    }

    fn activate_in(&mut self, gid: usize, index: usize, cx: &mut Context<Self>) {
        if self.at(gid).is_some() {
            self.focus = gid;
            self.activate(index, cx);
        }
    }

    /// Opens the right-click menu of a tab.
    pub fn open_tab_menu(&mut self, at: Point<Pixels>, gid: usize, view: Entity<DocView>, cx: &mut Context<Self>) {
        self.menu = Some(Pop::Tab { at, gid, view });
        cx.notify();
    }

    fn extra_menu(&self, at: Point<Pixels>, key: String, cx: &mut Context<Self>) -> AnyElement {
        let mut rows = vec![hinted(Row::item(cmd::CLOSE, "Close"), &crate::shell::workspace::CloseTab, cx)];
        let panel = self.extra(&key).and_then(|view| view.downcast::<crate::ai::agent::AgentPanel>().ok());
        if let Some(task) = panel.map(|p| p.read(cx).tab_menu_rows()).filter(|rows| !rows.is_empty()) {
            rows.push(Row::Sep);
            rows.extend(task);
        }
        let (pick, close) = (cx.entity(), cx.entity());
        ctxpop::menu(
            "extra-tab-menu",
            at,
            &rows,
            move |id| {
                let (area, key) = (pick.clone(), key.clone());
                Box::new(move |_, window, cx| {
                    area.update(cx, |a, cx| {
                        a.menu = None;
                        match crate::ai::agent::tasks::tab::tab_task(&key) {
                            Some(task) if id != cmd::CLOSE => cx.emit(AreaEvent::AgentTaskCommand(task.to_owned(), id)),
                            _ => a.close_extra_asking(&key, window, cx),
                        }
                        cx.notify();
                    })
                })
            },
            move |_, cx| {
                close.update(cx, |a, cx| {
                    a.menu = None;
                    cx.notify()
                })
            },
            cx,
        )
        .into_any_element()
    }

    pub(super) fn menu_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let me = cx.entity();
        if let Some(Pop::Extra { at, key }) = &self.menu {
            return Some(self.extra_menu(*at, key.clone(), cx));
        }
        let (at, gid, view, rows, prefix) = match self.menu.as_ref()? {
            Pop::Extra { .. } => return None,
            Pop::Tab { at, gid, view } => (*at, *gid, Some(view.clone()), self.tab_rows(*gid, view, cx), "tab-menu"),
            Pop::Overflow { at, gid, .. } => {
                let g = &self.groups[self.at(*gid)?];
                let rows = g
                    .tabs
                    .iter()
                    .enumerate()
                    .map(|(i, t)| Row::data(cmd::TAB + i, t.read(cx).tab_name()).active(i == g.active))
                    .collect();
                (*at, *gid, None, rows, "tabs-menu")
            }
        };
        let (pick, close) = (me.clone(), me);
        Some(
            ctxpop::menu(
                prefix,
                at,
                &rows,
                move |id| {
                    let (area, view) = (pick.clone(), view.clone());
                    Box::new(move |_, window, cx| {
                        area.update(cx, |a, cx| {
                            let view =
                                view.clone().or_else(|| a.at(gid).and_then(|g| a.groups[g].tabs.first().cloned()));
                            if let Some(view) = view {
                                a.run_tab_command(id, gid, &view, window, cx)
                            }
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |a, cx| {
                        a.menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element(),
        )
    }

    fn render_tab(
        &self,
        gid: usize,
        gi: usize,
        i: usize,
        view: &Entity<DocView>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *theme::palette(cx);
        let (status, errors) = self.mark(view, cx);
        let colors = crate::ui::filecolor::resolver(&self.services.backend, cx);
        let v = view.read(cx);
        let dirty = v.is_dirty();
        let name = v.name();
        let icon = icons::file_icon(&name, metrics::ICON, cx);
        let (name, tooltip) = (v.tab_name(), v.tab_title.tooltip().map(str::to_owned));
        let active = self.shows(gi, i);
        let (close_view, middle_view) = (view.clone(), view.clone());
        let pinned = self.pinned.contains(&view.entity_id());
        let key = if gi == 0 { format!("{i}") } else { format!("{gi}-{i}") };
        let (tab_key, close_key) = (format!("tab-{key}"), format!("tab-close-{key}"));
        let group = SharedString::from(format!("tab-{gid}-{i}"));
        let preview = self.preview == Some(view.entity_id());
        let ghost = DraggedDocTab { view: view.clone(), from: gid, name: name.clone() };
        let lifted = dragged_tab(cx) == Some(view.entity_id());
        let line = group.clone();
        let promote = view.clone();
        div()
            .id(("tab", gid * 10_000 + i))
            .relative()
            .when(lifted, |d| d.invisible())
            .on_drag(ghost, |d, _, _, cx| {
                let ghost = cx.new(|_| d.clone());
                cx.set_global(DragFrom(d.view.entity_id(), ghost.downgrade()));
                ghost
            })
            .on_drop(cx.listener(move |this, d: &DraggedDocTab, _, cx| this.drop_tab(d, gid, i, cx)))
            .debug_selector(move || tab_key.clone())
            .when_some(tooltip, |d, tip| d.tooltip(theme::tooltip(tip)))
            .group(group.clone())
            .flex()
            .flex_none()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .h(metrics::tab())
            .max_w(px(260.))
            .px(px(8.))
            .rounded(metrics::TAB_RADIUS)
            .cursor_pointer()
            .border_1()
            .when_some(colors.tint(&v.path, crate::ui::filecolor::Place::EditorTabs, p.island), |d, tint| d.bg(tint))
            .when(active, |d| d.bg(p.tab_selected).border_color(p.tab_selected_border).text_color(p.fg_strong))
            .when(!active, |d| {
                d.border_color(gpui_kit::transparent_black()).text_color(p.fg_secondary).hover(|d| d.bg(p.tab_hover))
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.focus = gid;
                if event.click_count() >= 2 && this.preview == Some(promote.entity_id()) {
                    this.preview = None;
                }
                if event.modifiers().alt {
                    if let Some(keep) = this.at(gid).and_then(|g| this.groups[g].tabs.get(i).cloned()) {
                        this.close_others(&keep, window, cx);
                    }
                } else {
                    this.activate(i, cx);
                }
            }))
            .on_mouse_down(MouseButton::Right, {
                let view = view.clone();
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.open_tab_menu(event.position, gid, view.clone(), cx)
                })
            })
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| this.close_in(&middle_view, Some(gid), window, cx)),
            )
            .child(icon)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when_some(status, |d, kind| d.text_color(crate::project::tree::status_colour(kind, &p)))
                    .when(errors, |d| d.underline().text_decoration_wavy().text_decoration_color(p.wave_error))
                    .when(preview, |d| d.font_family(theme::UI_ITALIC_FONT).italic())
                    .child(name),
            )
            .when(active && p.tab_underline.a > 0., |d| {
                d.child(
                    div()
                        .debug_selector(|| "tab-underline".into())
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(metrics::TAB_UNDERLINE)
                        .bg(p.tab_underline),
                )
            })
            .child(
                div()
                    .absolute()
                    .left_0()
                    // A group drag style is evaluated only for a child with a hitbox.
                    .cursor_pointer()
                    .top_0()
                    .bottom_0()
                    .w(px(2.))
                    .group_drag_over::<DraggedDocTab>(line, |d| d.bg(p.tab_selected_border)),
            )
            .child(
                div()
                    .id(("close", gid * 10_000 + i))
                    .debug_selector(move || close_key.clone())
                    .size(px(20.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(metrics::control_radius())
                    .hover(|d| d.bg(p.toolbar_hover))
                    .child(
                        div()
                            .size(px(6.))
                            .rounded_full()
                            .bg(p.fg_secondary)
                            .when(!dirty, |d| d.invisible())
                            .group_hover(group.clone(), |d| d.invisible()),
                    )
                    .child(
                        div()
                            .absolute()
                            .when(!active || dirty, |d| d.invisible())
                            .group_hover(group.clone(), |d| d.visible())
                            .child(icons::icon("close", px(12.), cx)),
                    )
                    .when(pinned, |d| {
                        d.child(div().absolute().bg(p.tab_selected).child(icons::icon("pin", px(12.), cx)))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        if pinned {
                            this.toggle_pin(gid, &close_view);
                            cx.notify();
                        } else {
                            this.close_in(&close_view, Some(gid), window, cx)
                        }
                    })),
            )
            .into_any_element()
    }

    fn render_extra_tab(&self, id: usize, gi: usize, i: usize, extra: ExtraTab, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let front = self.groups[gi].extra_front == Some(i);
        let (key, close_key, menu_key) = (extra.key.clone(), extra.key.clone(), extra.key.clone());
        let selector = format!("extra-tab-{}", extra.key);
        let close_selector = format!("extra-tab-close-{}", extra.key);
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .flex_none()
            .h(metrics::tab())
            .px(px(10.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .rounded(metrics::TAB_RADIUS)
            .cursor_pointer()
            .when(front, |d| d.bg(p.tab_selected))
            .when(!front, |d| d.hover(|d| d.bg(p.tab_hover)))
            .child(icons::icon(extra.icon, metrics::ICON, cx))
            .child(extra.title.clone())
            .children(extra.mark.clone().map(|(mark, tip)| {
                let selector = format!("extra-tab-mark-{}-{}", extra.key, mark.id());
                let color = match mark {
                    TabMark::Busy => p.accent,
                    TabMark::Warning => p.warning,
                    TabMark::Danger => p.danger,
                    TabMark::Success => p.success,
                };
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .size(px(6.))
                    .rounded_full()
                    .bg(color)
                    .tooltip(theme::tooltip(tip))
            }))
            .child(
                div()
                    .id(SharedString::from(close_selector.clone()))
                    .debug_selector(move || close_selector.clone())
                    .size(px(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(metrics::control_radius())
                    .hover(|d| d.bg(p.toolbar_hover))
                    .child(icons::icon("close", px(12.), cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_extra_asking(&close_key, window, cx)
                    })),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    this.close_extra_asking(&extra.key, window, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.menu = Some(Pop::Extra { at: event.position, key: menu_key.clone() });
                    this.menu_focus.focus(window, cx);
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some((gi, i)) = this.find_extra(&key) {
                    let g = &mut this.groups[gi];
                    (g.extra_front, g.diff_front) = (Some(i), false);
                    this.focus = id;
                    this.changed(cx);
                }
            }))
            .into_any_element()
    }

    fn render_group(&mut self, id: usize, live: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(gi) = self.at(id) else { return div().into_any_element() };
        let p = *theme::palette(cx);
        if id == self.focus && self.reveal {
            if self.active_tab_visible() {
                self.reveal = false;
            } else {
                let g = &self.groups[gi];
                g.scroll.scroll_to_item(g.front_slot());
            }
        }
        let views = self.groups[gi].tabs.clone();
        let mut tabs = Vec::new();
        for (i, v) in views.iter().enumerate() {
            tabs.push(self.render_tab(id, gi, i, v, cx));
        }
        if let Some(diff) = self.groups[gi].diff.clone() {
            let front = self.groups[gi].diff_front;
            let name = diff.read(cx).tab_name();
            tabs.push(
                div()
                    .id(("diff-tab", id))
                    .debug_selector(move || format!("diff-tab-{id}"))
                    .flex_none()
                    .h(metrics::tab())
                    .px(px(10.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .rounded(metrics::TAB_RADIUS)
                    .cursor_pointer()
                    .when(front, |d| d.bg(p.tab_selected))
                    .when(!front, |d| d.hover(|d| d.bg(p.tab_hover)))
                    .child(icons::icon("diff", metrics::ICON, cx))
                    .child(name)
                    .child(
                        div()
                            .id(("diff-tab-close", id))
                            .debug_selector(move || format!("diff-tab-close-{id}"))
                            .size(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(metrics::control_radius())
                            .hover(|d| d.bg(p.toolbar_hover))
                            .child(icons::icon("close", px(12.), cx))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_diff_asking(id, window, cx)
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(gi) = this.at(id) {
                            this.groups[gi].diff_front = true;
                            this.groups[gi].extra_front = None;
                            this.focus = id;
                            this.changed(cx);
                        }
                    }))
                    .into_any_element(),
            );
        }
        for (i, extra) in self.groups[gi].extras.clone().into_iter().enumerate() {
            tabs.push(self.render_extra_tab(id, gi, i, extra, cx));
        }
        let overflow = self.groups[gi].scroll.max_offset().x > px(0.);
        let more = overflow.then(|| {
            div()
                .id(("tabs-more", id))
                .debug_selector(move || format!("tabs-more-{id}"))
                .flex_none()
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .hover(|d| d.bg(p.toolbar_hover))
                .child(icons::icon("chevron-down", px(14.), cx))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    this.menu = Some(Pop::Overflow { at: event.position(), gid: id });
                    this.menu_focus.focus(window, cx);
                    cx.notify();
                }))
        });
        let actions = views.get(self.groups[gi].active).cloned().map(|view| {
            let button = |name: &'static str, tip: &'static str| {
                div()
                    .id(name)
                    .debug_selector(move || format!("{name}-{id}"))
                    .flex_none()
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .hover(|d| d.bg(p.toolbar_hover))
                    .tooltip(theme::tooltip(tip.to_owned()))
                    .child(icons::icon(if name == "tab-split" { "split" } else { "more" }, px(14.), cx))
            };
            let menu_view = view.clone();
            div()
                .flex()
                .flex_row()
                .flex_none()
                .gap(px(2.))
                .child(button("tab-split", "Split Right").on_click(cx.listener(move |this, _, _, cx| {
                    this.focus = id;
                    this.split(Dir::Row, false, cx)
                })))
                .child(button("tab-actions", "Tab Actions").on_click(cx.listener(
                    move |this, event: &ClickEvent, window, cx| {
                        this.menu = Some(Pop::Tab { at: event.position(), gid: id, view: menu_view.clone() });
                        this.menu_focus.focus(window, cx);
                        cx.notify();
                    },
                )))
        });
        let lone = self.groups[gi].tabs.len() < 2;
        let dragging =
            dragged_tab(cx).is_some_and(|f| !lone || self.groups[gi].tabs.iter().all(|t| t.entity_id() != f));
        let edges: Vec<_> = if dragging {
            [
                ("left", Dir::Row, true),
                ("right", Dir::Row, false),
                ("top", Dir::Column, true),
                ("bottom", Dir::Column, false),
            ]
            .into_iter()
            .map(|(name, dir, before)| {
                let row = dir == Dir::Row;
                div()
                    .id(format!("tab-edge-{id}-{name}"))
                    .debug_selector(move || format!("tab-edge-{id}-{name}"))
                    .absolute()
                    .when(row, |d| d.top_0().bottom_0().w(relative(0.25)))
                    .when(!row, |d| d.left(relative(0.25)).right(relative(0.25)).h(relative(0.25)))
                    .when(name == "left", |d| d.left_0())
                    .when(name == "right", |d| d.right_0())
                    .when(name == "top", |d| d.top_0())
                    .when(name == "bottom", |d| d.bottom_0())
                    .drag_over::<DraggedDocTab>(move |d, _, _, _| d.bg(p.hover))
                    .on_drop(cx.listener(move |this, d: &DraggedDocTab, _, cx| this.drop_split(d, id, dir, before, cx)))
            })
            .collect()
        } else {
            Vec::new()
        };
        let diff_body = self.groups[gi].diff.clone().filter(|_| self.groups[gi].diff_front);
        let extra_body =
            self.groups[gi].extra_front.and_then(|i| self.groups[gi].extras.get(i)).map(|e| e.view.clone());
        let body = match views.get(self.groups[gi].active) {
            _ if extra_body.is_some() => div().size_full().children(extra_body).into_any_element(),
            _ if diff_body.is_some() => div().size_full().children(diff_body).into_any_element(),
            Some(view) if live => {
                let shown = self.mirrors.get(&(id, view.entity_id())).unwrap_or(view).clone();
                div().size_full().child(shown).into_any_element()
            }
            Some(view) => {
                let name = view.read(cx).name();
                div()
                    .id(("also", id))
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_color(p.fg_subtle)
                    .child(format!("Opening {name}"))
                    .into_any_element()
            }
            None => {
                let (hints, hidden) = (self.hint_keys.clone(), self.project_hidden);
                div()
                    .id(("empty", id))
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .p(px(16.))
                    .overflow_y_scroll()
                    .debug_selector(|| "empty-editor".into())
                    .text_size(metrics::fs_ui() + px(3.))
                    .line_height(relative(1.8))
                    .text_color(p.fg_muted)
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                        if this.services.backend.is_remote() {
                            let text = crate::app::locale::text(crate::backend::FILES_HERE).to_string();
                            return this.overlay.update(cx, |o, cx| o.notify(Level::Info, text, cx));
                        }
                        for path in paths.paths().iter().filter(|p| p.is_file()) {
                            this.open(path.clone(), None, window, cx);
                        }
                    }))
                    .child(
                        div()
                            .flex_basis(relative(0.375))
                            .flex_shrink_1()
                            .min_h_0()
                            .mb(-((metrics::fs_ui() + px(3.)) * 1.5)),
                    )
                    .child(div().flex().flex_col().flex_none().children(EMPTY_HINTS.iter().enumerate().filter_map(
                        |(i, (label, action))| {
                            if i == 1 && !hidden {
                                return None;
                            }
                            let name =
                                div().text_color(if action.is_none() { p.fg_subtle } else { p.fg_muted }).child(*label);
                            let keys = hints.get(i).cloned().flatten();
                            let row =
                                div()
                                    .id(("empty-hint", i))
                                    .debug_selector(move || format!("empty-hint-{i}"))
                                    .flex()
                                    .flex_row()
                                    .gap(px(8.))
                                    .child(name)
                                    .children(keys.map(|k| {
                                        div().font_family(theme::code_family()).text_color(p.fg_strong).child(k)
                                    }));
                            Some(match action {
                                Some(make) => row
                                    .cursor_pointer()
                                    .hover(|d| d.text_color(p.fg_secondary))
                                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                        window.dispatch_action(make(), cx)
                                    })
                                    .into_any_element(),
                                None => row.into_any_element(),
                            })
                        },
                    )))
                    .into_any_element()
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_none()
                    .h(metrics::header())
                    .px(px(8.))
                    .child(
                        div()
                            .id(("tab-strip", id))
                            .flex()
                            .flex_row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                            .overflow_x_scroll()
                            .track_scroll(&self.groups[gi].scroll)
                            .on_drop(
                                cx.listener(move |this, d: &DraggedDocTab, _, cx| this.drop_tab(d, id, usize::MAX, cx)),
                            )
                            .children(tabs),
                    )
                    .children(more)
                    .children(actions),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .on_drop(cx.listener(move |this, d: &DraggedDocTab, _, cx| this.drop_tab(d, id, usize::MAX, cx)))
                    .children(edges)
                    .capture_any_mouse_down(cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        if this.focus != id {
                            this.focus = id;
                            this.changed(cx);
                        }
                    }))
                    .child(body),
            )
            .into_any_element()
    }

    fn render_node(&mut self, node: &Node, live: &HashMap<usize, bool>, cx: &mut Context<Self>) -> AnyElement {
        match node {
            Node::Leaf(id) => self.render_group(*id, live.get(id).copied().unwrap_or(true), cx),
            Node::Split(dir, kids) => {
                let line = cx.theme().border;
                let row = *dir == Dir::Row;
                let cells: Vec<_> = kids
                    .iter()
                    .enumerate()
                    .map(|(i, k)| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .when(i > 0, |d| {
                                if row { d.border_l_1().border_color(line) } else { d.border_t_1().border_color(line) }
                            })
                            .child(self.render_node(k, live, cx))
                    })
                    .collect();
                div()
                    .size_full()
                    .flex()
                    .when(row, |d| d.flex_row())
                    .when(!row, |d| d.flex_col())
                    .children(cells)
                    .into_any_element()
            }
        }
    }
}

type HintAction = fn() -> Box<dyn Action>;

/// The empty editor's hints: label and the action a click runs.
const EMPTY_HINTS: [(&str, Option<HintAction>); 6] = [
    ("Search Everywhere", Some(|| Box::new(SearchEverywhere))),
    ("Project", Some(|| Box::new(crate::shell::menus::ViewProject))),
    ("Go to File", Some(|| Box::new(OpenFile))),
    ("Recent Files", Some(|| Box::new(crate::navigate::quick::RecentFiles))),
    ("Navigation Bar", Some(|| Box::new(crate::navigate::quick::NavigationBar))),
    ("Drop files here to open them", None),
];

/// The row with the keys of its action.
fn hinted(row: Row, action: &dyn Action, cx: &App) -> Row {
    match crate::shell::ctxmenu::keys(action, cx) {
        Some(keys) => row.hint(&keys),
        None => row,
    }
}

#[cfg(not(target_os = "macos"))]
const HINT_FALLBACKS: [Option<&str>; 5] = [Some("Double Shift"), None, None, None, None];

#[cfg(target_os = "macos")]
const HINT_FALLBACKS: [Option<&str>; 5] = [Some("Double \u{21E7}"), None, None, None, Some("\u{2325}Home")];

impl Render for EditorArea {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.hint_keys = if self.groups.iter().any(|g| g.tabs.is_empty()) {
            EMPTY_HINTS
                .iter()
                .zip(HINT_FALLBACKS)
                .map(|((_, make), fallback)| {
                    make.and_then(|m| crate::shell::ctxmenu::shortcut(window, m().as_ref(), None))
                        .or(fallback.map(str::to_owned))
                })
                .collect()
        } else {
            Vec::new()
        };
        self.sync_mirrors(window, cx);
        self.sweep_diff_tabs(cx);
        self.nav_tick(cx);
        let mut live = HashMap::new();
        for id in self.layout.leaves() {
            let Some(view) = self.at(id).and_then(|i| self.groups[i].tabs.get(self.groups[i].active).cloned()) else {
                continue;
            };
            live.insert(id, !self.mirror_wait.contains(&(id, view.entity_id())));
        }
        let layout = if self.maximized { Node::Leaf(self.focus) } else { self.layout.clone() };
        let menu = self.menu_view(cx);
        div()
            .size_full()
            .track_focus(&self.menu_focus)
            .on_action(cx.listener(|this, _: &crate::code::lsp::RecentLocations, _, cx| this.recent_locations(cx)))
            .child(self.render_node(&layout, &live, cx))
            .children(menu)
    }
}
