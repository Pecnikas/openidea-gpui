//! The popups of the status bar's widgets.

use super::*;

fn row(id: String, text: String, checked: bool, cx: &App) -> Stateful<Div> {
    let sel = id.clone();
    popup_row(SharedString::from(id), Some(if checked { "check" } else { "" }), text, None, cx)
        .debug_selector(move || sel.clone())
}

impl StatusBar {
    pub(super) fn popup(&self, item: Item, cx: &mut Context<Self>) -> Option<AnyElement> {
        match item {
            Item::Memory
            | Item::Vim
            | Item::Remote
            | Item::Caret
            | Item::ReadOnly
            | Item::Branch
            | Item::SourceSet => None,
            Item::Servers => self.servers_popup(cx),
            Item::LineEnding => self.line_endings_popup(cx),
            Item::Encoding => self.encodings_popup(cx),
            Item::Indent => self.indents_popup(cx),
            Item::Schema => self.schemas_popup(cx),
            Item::Tasks => self.background_tasks_popup(cx),
            Item::Interpreter => self.python_popup(cx),
            Item::Ruby => self.ruby_popup(cx),
        }
    }

    fn frame(&self, width: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        popup_frame("status-popup", true, px(width), cx)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close(cx)))
            .on_action(cx.listener(|this, _: &gpui_kit::component::input::Escape, _, cx| this.close(cx)))
    }

    /// The problems, the language servers, and what TypeScript's service offers.
    fn servers_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        let is_typescript = self.view(cx).is_some_and(|v| v.read(cx).is_typescript());
        let (errors, warnings) = crate::code::analysis::problems::counts(self.intel.read(cx));
        let servers = self.intel.read(cx).server_lines();
        let popup = self
            .frame(260., cx)
            .child(row("servers-problems".into(), format!("{errors} errors, {warnings} warnings"), false, cx).on_click(
                cx.listener(|this, _, _, cx| {
                    this.close(cx);
                    this.intel.update(cx, |i, cx| i.show(ToolId::Problems, cx));
                }),
            ))
            .child(
                row("servers-console".into(), crate::app::locale::text("LSP Console").to_string(), false, cx).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.close(cx);
                        this.intel.update(cx, |i, cx| i.show(ToolId::LspConsole, cx));
                    }),
                ),
            )
            .children(servers.into_iter().enumerate().map(|(i, text)| {
                div().id(("server", i)).debug_selector(move || format!("server-{i}")).px(px(8.)).py(px(4.)).child(text)
            }))
            .when(is_typescript, |d| {
                let version = match &self.typescript {
                    Some(version) => format!("TypeScript {version}"),
                    None => "TypeScript".to_owned(),
                };
                d.child(div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child(version))
                    .child(row("servers-ts-restart".into(), "Restart TypeScript Service".into(), false, cx).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.close(cx);
                            if let Some(view) = this.view(cx) {
                                view.update(cx, |v, cx| v.restart_typescript(window, cx));
                            }
                        }),
                    ))
                    .child(row("servers-ts-log".into(), "Open TS Server Log".into(), false, cx).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.close(cx);
                            if let Some(view) = this.view(cx) {
                                view.update(cx, |v, cx| {
                                    v.open_typescript_file(ide_lsp::types::TypeScriptFile::ServerLog, window, cx)
                                });
                            }
                        },
                    )))
            })
            .into_any_element();
        Some(popup)
    }

    fn line_endings_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = self.view(cx);
        let v = view.as_ref().map(|v| v.read(cx));
        let current = v?.line_ending.clone();
        let frame = self.frame(240., cx);
        let popup = frame
            .children(LINE_ENDINGS.iter().map(|(id, text, ending)| {
                let ending = *ending;
                row(format!("eol-{id}"), (*text).into(), current == ending.name(), cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_line_ending(ending, cx)))
            }))
            .into_any_element();
        Some(popup)
    }

    fn encodings_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        let view = self.view(cx);
        let v = view.as_ref().map(|v| v.read(cx));
        let current = v?.encoding.to_lowercase();
        let read_only = v?.read_only;
        let query = self.search.read(cx).value().trim().to_lowercase();
        let has_bom = v?.has_bom;
        let frame = self
            .frame(240., cx)
            .child(div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child("Change File Encoding"))
            .child(div().px(px(8.)).pb(px(4.)).child(Input::new(&self.search)));
        let popup = frame
            .children(ENCODINGS.iter().filter(|(_, text)| text.to_lowercase().contains(&query)).map(|(value, text)| {
                let (value, text) = (*value, *text);
                row(format!("enc-{value}"), text.into(), current == value, cx)
                    .on_click(cx.listener(move |this, _, window, cx| this.choose_encoding(value, text, window, cx)))
            }))
            .children((current == "utf-8" && !read_only).then(|| {
                row("enc-bom".into(), if has_bom { "Remove UTF-8 BOM" } else { "Add UTF-8 BOM" }.into(), false, cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_bom(!has_bom, cx)))
            }))
            .into_any_element();
        Some(popup)
    }

    fn indents_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = self.view(cx);
        let v = view.as_ref().map(|v| v.read(cx));
        let indent = v?.indent;
        let mut choices: Vec<(String, Indent)> = [2usize, 4, 8]
            .into_iter()
            .chain(indent.insert_spaces.then_some(indent.tab_size))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .map(|w| (format!("{w} spaces"), Indent { tab_size: w, insert_spaces: true, indent_size: None }))
            .collect();
        choices.push((
            format!("Tab ({})", indent.tab_size),
            Indent { tab_size: indent.tab_size, insert_spaces: false, indent_size: None },
        ));
        let popup = self
            .frame(200., cx)
            .children(choices.into_iter().map(|(text, to)| {
                let checked = to.insert_spaces == indent.insert_spaces && to.tab_size == indent.tab_size;
                row(format!("indent-{}-{}", if to.insert_spaces { "s" } else { "t" }, to.tab_size), text, checked, cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_indent(to, cx)))
            }))
            .into_any_element();
        Some(popup)
    }

    fn schemas_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        let view = self.view(cx);
        let v = view.as_ref().map(|v| v.read(cx));
        let info = self.schema.as_ref().filter(|s| Some(s.doc) == v.map(|v| v.doc))?;
        let (rows, more) = schema_rows(info, &self.search.read(cx).value());
        let fixed = if info.chosen.is_some() { 2 } else { 1 };
        let selected = info.selected;
        let mut list = Vec::with_capacity(rows.len() + 1);
        for (i, r) in rows.into_iter().enumerate() {
            if i == fixed {
                list.push(popup_rule(cx).into_any_element());
            }
            let choice = r.choice;
            list.push(
                row(r.id, r.label, r.checked, cx)
                    .when(i == selected, |d| d.bg(p.selected))
                    .on_click(cx.listener(move |this, _, window, cx| this.pick_schema(choice.clone(), window, cx)))
                    .into_any_element(),
            );
        }
        let popup = self
            .frame(320., cx)
            .key_context("QuickOpen")
            .on_action(cx.listener(|this, _: &crate::navigate::quick::QuickUp, _, cx| this.step_schema(-1, cx)))
            .on_action(cx.listener(|this, _: &crate::navigate::quick::QuickDown, _, cx| this.step_schema(1, cx)))
            .on_action(cx.listener(|this, _: &crate::navigate::quick::QuickClose, _, cx| this.close(cx)))
            .child(div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child("JSON Schema"))
            .child(div().px(px(8.)).pb(px(4.)).child(Input::new(&self.search)))
            .children(list)
            .when(more > 0, |d| {
                d.child(
                    div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child(format!("{more} more: type to filter")),
                )
            })
            .into_any_element();
        Some(popup)
    }

    fn background_tasks_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        let rows: Vec<_> = self.tasks.iter().filter(|t| t.shown).map(|t| self.task_row(t, cx)).collect();
        let empty = rows.is_empty();
        let popup = self
            .frame(320., cx)
            .child(div().px(px(8.)).py(px(4.)).font_weight(FontWeight::MEDIUM).child("Background Tasks"))
            .child(popup_rule(cx))
            .children(rows)
            .when(empty, |d| d.child(div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child("No background tasks")))
            .into_any_element();
        Some(popup)
    }

    fn task_row(&self, t: &Task, cx: &mut Context<Self>) -> Div {
        let p = *theme::palette(cx);
        let id = t.id;
        let fraction = if t.done { 1. } else { t.fraction.unwrap_or(0.) };
        div()
            .px(px(8.))
            .py(px(4.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(div().child(crate::app::locale::text(&t.title)))
            .children(
                t.cancelling
                    .then(|| crate::app::locale::text("Cancelling\u{2026}"))
                    .or_else(|| t.message.clone().map(Into::into))
                    .map(|m| div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(m)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(progress(fraction, px(180.), &p))
                    .children(
                        t.fraction.map(|f| div().text_color(p.fg_muted).child(format!("{}%", (f * 100.).round()))),
                    )
                    .children(self.index_pause(t, None).map(|paused| {
                        div()
                            .id("index-pause")
                            .debug_selector(|| "index-pause".to_owned())
                            .cursor_pointer()
                            .text_color(p.accent)
                            .child(if paused { "Resume" } else { "Pause" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(task) = this.tasks.iter().find(|task| task.id == id) {
                                    this.index_pause(task, Some(!paused));
                                    cx.notify();
                                }
                            }))
                    }))
                    .when(t.cancellable && !t.cancelling && !t.done, |d| {
                        d.child(
                            div()
                                .id(SharedString::from(format!("task-cancel-{id:?}")))
                                .debug_selector(move || format!("task-cancel-{id:?}"))
                                .size(metrics::ICON_STRIPE)
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(metrics::TAB_RADIUS)
                                .hover(|d| d.bg(p.hover))
                                .cursor_pointer()
                                .child(icons::icon("stop", px(14.), cx))
                                .tooltip(theme::tooltip("Cancel"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.cancel_task(id);
                                    cx.notify();
                                })),
                        )
                    }),
            )
    }

    fn python_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        let python = self.python.read(cx);
        let status = python.status()?.clone();
        let choices = status.choices(&python.hidden());
        let popup = self
            .frame(300., cx)
            .child(div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child("Python Interpreter"))
            .children(choices.into_iter().enumerate().map(|(i, c)| {
                let checked = status.is_current(&c);
                let path = c.path.clone();
                popup_row(
                    SharedString::from(format!("python-interpreter-{i}")),
                    Some(if checked { "check" } else { "" }),
                    c.name,
                    c.detail,
                    cx,
                )
                .debug_selector(move || format!("python-interpreter-{i}"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.close(cx);
                    let path = path.clone();
                    this.python.update(cx, |p, cx| p.select(path, cx));
                }))
            }))
            .child(popup_rule(cx))
            .child(row("python-add".into(), "Add Interpreter\u{2026}".into(), false, cx).on_click(cx.listener(
                |this, _, _, cx| {
                    this.close(cx);
                    this.add_interpreter(cx);
                },
            )))
            .child(row("python-create-venv".into(), "Create Virtual Environment\u{2026}".into(), false, cx).on_click(
                cx.listener(|this, _, window, cx| {
                    this.close(cx);
                    this.create_venv(window, cx);
                }),
            ))
            .child(row("python-settings".into(), "Interpreter Settings\u{2026}".into(), false, cx).on_click(
                cx.listener(|this, _, window, cx| {
                    this.close(cx);
                    this.interpreter_settings(window, cx);
                }),
            ))
            .child(row("python-packages".into(), "Manage Packages\u{2026}".into(), false, cx).on_click(cx.listener(
                |this, _, window, cx| {
                    this.close(cx);
                    let tool = crate::shell::workspace::ToolId::PythonPackages;
                    this.workspace.update(cx, |w, cx| w.open_tool(tool, window, cx)).ok();
                },
            )))
            .into_any_element();
        Some(popup)
    }

    fn ruby_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        let status = self.ruby.read(cx).status()?.clone();
        let popup = self
            .frame(300., cx)
            .child(div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child("Project Ruby"))
            .children(status.choices().into_iter().enumerate().map(|(i, c)| {
                let checked = status.is_current(&c);
                let path = c.path.clone();
                popup_row(
                    SharedString::from(format!("ruby-interpreter-{i}")),
                    Some(if checked { "check" } else { "" }),
                    c.name,
                    c.detail,
                    cx,
                )
                .debug_selector(move || format!("ruby-interpreter-{i}"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.close(cx);
                    let path = path.clone();
                    this.ruby.update(cx, |r, cx| r.select(path, cx));
                }))
            }))
            .child(popup_rule(cx))
            .child(row("ruby-add".into(), "Add Ruby\u{2026}".into(), false, cx).on_click(cx.listener(
                |this, _, _, cx| {
                    this.close(cx);
                    this.add_ruby(cx);
                },
            )))
            .into_any_element();
        Some(popup)
    }
}
