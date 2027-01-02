//! Drawing the tree: its header, rows and sticky folders.

use super::*;

impl Render for Tree {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focus.contains_focused(window, cx) {
            self.query.clear();
        }
        self.ask_pane(cx);
        let p = *theme::palette(cx);
        let show_root_paths = self.show_root_paths;
        let root = self.root_label().zip(self.root.clone()).map(|((name, path), root)| {
            let open = self.expanded.contains(&root);
            let selected = self.is_selected(&root);
            div()
                .id("tree-root")
                .debug_selector(|| "tree-root".to_owned())
                .mx(px(6.))
                .h(metrics::row())
                .pl(px(4.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .flex_none()
                .cursor_pointer()
                .text_color(p.fg_strong)
                .when(selected, |d| d.bg(p.selected).rounded(metrics::control_radius()))
                .when(!selected, |d| d.hover(|d| d.bg(p.hover).rounded(metrics::control_radius())))
                .child(icons::icon(if open { "chevron-down" } else { "chevron-right" }, metrics::ICON, cx))
                .child(icons::folder_icon(icons::FolderKind::Plain, metrics::ICON, cx))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                .children(self.root_branch("root", &root, cx))
                .when(show_root_paths, |d| {
                    d.child(
                        div().min_w_0().truncate().text_size(metrics::fs_small()).text_color(p.fg_subtle).child(path),
                    )
                })
                .drag_over::<TreeDrag>(|d, _, _, cx| d.bg(theme::palette(cx).hover))
                .drag_over::<ExternalPaths>(|d, _, _, cx| d.bg(theme::palette(cx).hover))
                .on_drop(cx.listener({
                    let root = root.clone();
                    move |this, drag: &TreeDrag, window, cx| {
                        this.drop_on(Some(root.clone()), drag.paths.clone(), window, cx)
                    }
                }))
                .on_drop(cx.listener({
                    let root = root.clone();
                    move |this, drop: &ExternalPaths, window, cx| {
                        this.drop_external(Some(root.clone()), drop.paths().to_vec(), window, cx)
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    this.select(root.clone(), cx);
                    this.toggle(root.clone(), window, cx);
                }))
        });
        let query = (!self.query.is_empty()).then(|| {
            div().px(px(12.)).h(px(22.)).text_size(metrics::fs_small()).text_color(p.fg_muted).child(self.query.clone())
        });
        let list = uniform_list(
            "tree-rows",
            self.rows.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                let p = *theme::palette(cx);
                let q = this.query.to_lowercase();
                let colors = crate::ui::filecolor::resolver(&this.backend, cx);
                range
                    .filter_map(|i| this.rows.get(i).map(|row| (i, row)))
                    .map(|(i, row)| {
                        if row.new {
                            let input = this.inline.as_ref().map(|inline| Input::new(&inline.input));
                            return div()
                                .id(("row", i))
                                .w_full()
                                .h(metrics::row())
                                .pl(px(4.) + metrics::TREE_INDENT * row.depth as f32)
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.))
                                .child(div().size(metrics::ICON).flex_none())
                                .child(if row.dir {
                                    icons::folder_icon(icons::FolderKind::Plain, metrics::ICON, cx)
                                } else {
                                    icons::file_icon("", metrics::ICON, cx)
                                })
                                .child(div().flex_1().debug_selector(|| "tree-inline".to_owned()).children(input))
                                .into_any_element();
                        }
                        let selected = this.is_selected(&row.path);
                        let open = this.expanded.contains(&row.path);
                        let colour = this
                            .status
                            .get(&row.path)
                            .or_else(|| this.dirs.get(&row.path))
                            .map(|k| status_colour(*k, &p));
                        let marks = match &this.root {
                            Some(root) => crate::plugins::editor::decorations::of_file(root, &row.path, cx),
                            None => Vec::new(),
                        };
                        let colour = marks
                            .iter()
                            .find_map(|(_, m)| crate::plugins::editor::decorations::style_color(&m.style, &p))
                            .or(colour);
                        let details = (this.file_details && !row.dir)
                            .then(|| {
                                let entry =
                                    this.children.get(row.path.parent()?)?.iter().find(|e| e.name == row.name)?;
                                Some(file_details(entry.size, entry.mtime_ms))
                            })
                            .flatten();
                        let (no_meta, assembly) = this.unity_marks(&row.path);
                        let lower = row.name.to_lowercase();
                        let hit = (!q.is_empty())
                            .then(|| lower.find(&q))
                            .flatten()
                            .filter(|at| row.name.is_char_boundary(*at) && row.name.is_char_boundary(at + q.len()));
                        let mut name = match hit {
                            Some(at) => div()
                                .min_w_0()
                                .truncate()
                                .flex()
                                .flex_row()
                                .child(row.name[..at].to_owned())
                                .child(div().bg(p.tab_selected).child(row.name[at..at + q.len()].to_owned()))
                                .child(row.name[at + q.len()..].to_owned()),
                            None => div().min_w_0().truncate().child(row.name.clone()),
                        };
                        name.style().flex_shrink = Some(0.001);
                        div()
                            .id(("row", i))
                            .w_full()
                            .debug_selector(move || format!("tree-row-{i}"))
                            .h(metrics::row())
                            .pl(px(4.) + metrics::TREE_INDENT * row.depth as f32)
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .cursor_pointer()
                            .when_some(
                                (!selected)
                                    .then(|| colors.tint(&row.path, crate::ui::filecolor::Place::ProjectView, p.island))
                                    .flatten(),
                                |d, tint| d.bg(tint).rounded(metrics::control_radius()),
                            )
                            .when(selected, |d| d.bg(p.selected).rounded(metrics::control_radius()))
                            .when(!selected, |d| d.hover(|d| d.bg(p.hover).rounded(metrics::control_radius())))
                            .text_color(if row.dimmed { p.fg_subtle } else { colour.unwrap_or(p.fg) })
                            .child(
                                div()
                                    .size(metrics::ICON)
                                    .flex_none()
                                    .when(row.dir && !this.reads_empty(&row.path), |d| {
                                        d.child(icons::icon(
                                            if open { "chevron-down" } else { "chevron-right" },
                                            metrics::ICON,
                                            cx,
                                        ))
                                    })
                                    .when(this.nested_parents.contains(&row.path), |d| {
                                        let path = row.path.clone();
                                        let icon = if this.open_parents.contains(&path) {
                                            "chevron-down"
                                        } else {
                                            "chevron-right"
                                        };
                                        d.child(
                                            div()
                                                .id(("nesting-toggle", i))
                                                .size(metrics::ICON)
                                                .child(icons::icon(icon, metrics::ICON, cx))
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    window.focus(&this.focus, cx);
                                                    this.toggle_nested(path.clone(), cx);
                                                })),
                                        )
                                    }),
                            )
                            .child(if let Some(icon) = this.virtual_icon(&row.path) {
                                icons::icon(icon, metrics::ICON, cx)
                            } else if let Some(icon) =
                                crate::plugins::editor::decorations::file_icon(&marks, &this.backend, cx)
                            {
                                icon
                            } else if row.dir && !ide_vfs::is_archive_file(&row.path) {
                                icons::folder_icon(row.kind, metrics::ICON, cx)
                            } else {
                                icons::file_icon(&row.name, metrics::ICON, cx)
                            })
                            .child(name)
                            .children(this.root_branch(&i.to_string(), &row.path, cx))
                            .when(no_meta, |d| {
                                d.child(
                                    div()
                                        .id(("no-meta", i))
                                        .flex_none()
                                        .child(icons::icon("warning", metrics::ICON, cx))
                                        .tooltip(theme::tooltip("This asset has no .meta file")),
                                )
                            })
                            .when_some(assembly, |d, name| {
                                d.child(
                                    div()
                                        .id(("assembly", i))
                                        .min_w_0()
                                        .truncate()
                                        .text_size(metrics::fs_small())
                                        .text_color(p.fg_subtle)
                                        .child(name.clone())
                                        .tooltip(theme::tooltip_raw(name)),
                                )
                            })
                            .when_some(row.detail.clone().filter(|_| this.show_root_paths), |d, text| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(metrics::fs_small())
                                        .text_color(p.fg_subtle)
                                        .child(text),
                                )
                            })
                            .children(marks.iter().filter_map(|(_, m)| m.note.clone()).map(|note| {
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(metrics::fs_small())
                                    .text_color(p.fg_subtle)
                                    .child(note)
                            }))
                            .children(marks.iter().filter_map(|(_, m)| m.badge.clone()).map(|badge| {
                                div()
                                    .flex_none()
                                    .debug_selector(move || format!("tree-badge-{i}"))
                                    .text_size(metrics::fs_small())
                                    .child(badge)
                            }))
                            .when_some(tip(&marks), |d, tip| d.tooltip(theme::tooltip_raw(tip)))
                            .on_drag(
                                TreeDrag {
                                    paths: if selected { this.selection() } else { vec![row.path.clone()] },
                                    label: row.name.clone(),
                                },
                                |drag, _, _, cx| {
                                    cx.new(|_| TreeDrag { paths: drag.paths.clone(), label: drag.label.clone() })
                                },
                            )
                            .drag_over::<TreeDrag>(move |d, _, _, cx| d.bg(theme::palette(cx).hover))
                            .drag_over::<ExternalPaths>(move |d, _, _, cx| d.bg(theme::palette(cx).hover))
                            .on_drop(cx.listener(move |this, drag: &TreeDrag, window, cx| {
                                this.drop_on(this.row_dir(i), drag.paths.clone(), window, cx)
                            }))
                            .on_drop(cx.listener(move |this, drop: &ExternalPaths, window, cx| {
                                this.drop_external(this.row_dir(i), drop.paths().to_vec(), window, cx)
                            }))
                            .when_some(details, |d, text| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .text_size(metrics::fs_small())
                                        .text_color(p.fg_subtle)
                                        .child(text),
                                )
                            })
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                    let path = this.rows.get(i).map(|r| r.path.clone());
                                    if path.as_deref().is_some_and(|p| !this.is_selected(p)) {
                                        this.click_select(i, Modifiers::none());
                                    }
                                    this.open_menu(Pop::Item(event.position), cx);
                                }),
                            )
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                window.focus(&this.focus, cx);
                                let mods = event.modifiers();
                                if mods.shift || (mods.platform || mods.control) {
                                    this.click_select(i, mods);
                                    cx.notify();
                                } else if event.click_count() >= 2 || this.rows.get(i).is_some_and(|r| r.dir) {
                                    this.activate(i, window, cx);
                                } else {
                                    this.click_select(i, mods);
                                    this.peek(cx);
                                    cx.notify();
                                }
                            }))
                            .into_any_element()
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.scroll)
        .px(px(6.))
        .flex_1();
        let sticky = self.sticky_view(cx);
        // The list scrolls to a row while it is laid out: the folders pinned over it follow in the next frame.
        if self.sticky.is_some() && self.scroll.0.borrow().deferred_scroll_to_item.is_some() {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        let menu = self.menu_view(cx);
        div()
            .key_context("Tree")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::open_selected))
            .on_action(cx.listener(|this, _: &crate::edit::actions::ShowContextMenu, _, cx| this.menu_at_selection(cx)))
            .on_action(cx.listener(|this, _: &Rename, window, cx| this.rename_selected(window, cx)))
            .on_action(cx.listener(|this, _: &gpui_kit::base::input::Undo, window, cx| {
                if this.moving.is_some() || !this.renamed.is_empty() {
                    this.undo_rename(None, window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &input::Cut, window, cx| this.clipboard(cmd::CUT, window, cx)))
            .on_action(cx.listener(|this, _: &input::Copy, window, cx| this.clipboard(cmd::COPY, window, cx)))
            .on_action(cx.listener(|this, _: &input::Paste, window, cx| this.clipboard(cmd::PASTE, window, cx)))
            .on_action(cx.listener(|this, _: &MoveTo, window, cx| this.run_command(cmd::MOVE, window, cx)))
            .on_action(cx.listener(|this, _: &CopyTo, window, cx| this.run_command(cmd::COPY_TO, window, cx)))
            .on_action(cx.listener(|this, _: &ConvertToPackage, window, cx| this.convert_action(true, window, cx)))
            .on_action(cx.listener(|this, _: &ConvertToModule, window, cx| this.convert_action(false, window, cx)))
            .on_action(cx.listener(|this, _: &Delete, window, cx| {
                if this.query.pop().is_some() {
                    this.jump(cx);
                } else {
                    this.delete_selected(window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.step(-1, false, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.step(1, false, cx)))
            .on_action(cx.listener(|this, _: &ExtendUp, _, cx| this.step(-1, true, cx)))
            .on_action(cx.listener(|this, _: &ExtendDown, _, cx| this.step(1, true, cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.step(-10, false, cx)))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.step(10, false, cx)))
            .on_action(cx.listener(|this, _: &Home, _, cx| this.go(0, false, cx)))
            .on_action(cx.listener(|this, _: &End, _, cx| this.go(this.rows.len().saturating_sub(1), false, cx)))
            .on_action(cx.listener(|this, _: &Left, window, cx| this.sideways(false, window, cx)))
            .on_action(cx.listener(|this, _: &Right, window, cx| this.sideways(true, window, cx)))
            .on_action(cx.listener(|this, _: &CollapseAll, _, cx| this.collapse_all(cx)))
            .on_action(cx.listener(|this, _: &ExpandSelected, window, cx| this.expand_selected(window, cx)))
            .on_action(
                cx.listener(|this, _: &NewPopup, window, cx| this.open_menu(Pop::New(window.mouse_position()), cx)),
            )
            .on_action(cx.listener(|this, _: &Cancel, window, cx| this.cancel(window, cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let m = event.keystroke.modifiers;
                if m.control || m.platform || m.alt || this.inline.is_some() {
                    return;
                }
                if let Some(text) = event.keystroke.key_char.as_deref().filter(|t| !t.chars().any(char::is_control))
                    && !(text == " " && this.query.is_empty())
                {
                    this.type_ahead(text, cx);
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .children(root)
            .children(query)
            .child(div().relative().flex_1().min_h_0().flex().flex_col().child(list).children(sticky))
            .children(menu)
    }
}
