//! An entry of the conversation as it is drawn: messages, thoughts, tool calls, subagents and permission requests.

use crate::ai::agent::*;

/// Longest tool output shown under a tool call.
const MAX_TOOL_OUTPUT: usize = 4000;

/// Tallest an image of a message is drawn.
const IMAGE_HEIGHT: f32 = 96.;

/// An image of a message, drawn from its bytes.
fn image_element(image: &AgentImage) -> Option<Img> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(image.data.trim()).ok()?;
    let format = match image.media_type() {
        "image/png" => ImageFormat::Png,
        "image/jpeg" => ImageFormat::Jpeg,
        "image/gif" => ImageFormat::Gif,
        "image/webp" => ImageFormat::Webp,
        _ => return None,
    };
    Some(img(Arc::new(Image::from_bytes(format, bytes))).h_full().object_fit(ObjectFit::Contain))
}

pub(in crate::ai::agent) const HANDOFF_ICON: &str = "chevron-right";

impl AgentPanel {
    /// Row `index` of the shown conversation, marked when a find matches it.
    pub(in crate::ai::agent) fn row(&mut self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(task) = self.selected.clone() else { return div().into_any_element() };
        let Some(entry) = self.entries.get(&task).and_then(|e| e.get(index)).cloned() else {
            return div().into_any_element();
        };
        let p = *theme::palette(cx);
        let (matched, current) = match &self.find {
            Some(f) => (f.matches.contains(&index), f.matches.get(f.at) == Some(&index)),
            None => (false, false),
        };
        let view = self.entry_view(&task, index, &entry, cx);
        div()
            .id(("agent-row", index))
            .group("agent-row")
            .relative()
            .border_l_2()
            .border_color(if current { p.accent } else { transparent_black() })
            .when(matched, |d| d.bg(p.feedback_info))
            .children(self.time_divider(&task, index, cx))
            .child(view)
            .children(self.message_toolbar(index, cx))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| this.open_message_menu(index, e.position, cx)),
            )
            .into_any_element()
    }

    fn entry_view(&mut self, task: &str, index: usize, entry: &AgentEntry, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let small = |text: String, color: Hsla| div().text_size(metrics::fs_small()).text_color(color).child(text);
        let selector = format!("agent-entry-{index}");
        let base = div().id(SharedString::from(selector.clone())).debug_selector(move || selector).px_3().py_1();
        let expanded = self.expanded.contains(&(task.to_owned(), index));
        let now = now_ms();
        match entry {
            AgentEntry::User { recovery: Some(reason), turn_summary, .. } => base
                .child(self.recovery_divider(*reason, cx))
                .children(turn_summary.map(|s| self.turn_summary(index, s, cx)))
                .into_any_element(),
            AgentEntry::User { text, attachments, images, turn_summary, .. } => base
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px_2()
                        .py_1()
                        .rounded(metrics::control_radius())
                        .bg(p.selected)
                        .text_color(p.fg_strong)
                        .child({
                            let (text, styles) = sent::formatted(text);
                            let text = StyledText::new(text).with_highlights(sent::highlights(styles, &p));
                            self.chat_text(div()).child(text)
                        })
                        .children(attachments.iter().map(|a| {
                            let name = Path::new(a).file_name().map_or(a.clone(), |n| n.to_string_lossy().into_owned());
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .child(crate::ui::icons::icon(crate::ui::icons::file_icon_name(&name), px(14.), cx))
                                .child(small(a.clone(), p.fg_secondary))
                        }))
                        .when(!images.is_empty(), |d| {
                            d.child(div().flex().flex_row().flex_wrap().gap_1().children(
                                images.iter().enumerate().map(|(i, image)| {
                                    let selector = format!("agent-image-{index}-{i}");
                                    div()
                                        .id(SharedString::from(selector.clone()))
                                        .debug_selector(move || selector)
                                        .h(px(IMAGE_HEIGHT))
                                        .max_w(px(IMAGE_HEIGHT * 2.))
                                        .rounded(metrics::control_radius())
                                        .overflow_hidden()
                                        .children(image_element(image))
                                }),
                            ))
                        }),
                )
                .children(turn_summary.map(|s| self.turn_summary(index, s, cx)))
                .into_any_element(),
            AgentEntry::Agent { text, .. } | AgentEntry::Message { text, .. } => {
                let markdown = self.linked(text);
                let links = self.links.clone();
                base.text_color(p.fg)
                    .child(
                        self.chat_text(div()).child(
                            TextView::markdown(SharedString::from(format!("agent-md-{task}-{index}")), markdown)
                                .style(self.reply_style())
                                .selectable(true)
                                .on_link_click(move |url, _, _, _| {
                                    links.unbounded_send(url.to_string()).ok();
                                }),
                        ),
                    )
                    .into_any_element()
            }
            AgentEntry::Thought { text, .. } => {
                let last = self.entries.get(task).is_some_and(|e| e.len() == index + 1);
                let live = last && self.task(task).is_some_and(busy);
                let expanded = self.thought_open(task, index, live);
                let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().to_owned();
                let more = text.trim().lines().count() > 1;
                let toggle = format!("agent-thought-{index}");
                base.child(
                    div()
                        .id(SharedString::from(toggle.clone()))
                        .debug_selector(move || toggle)
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap_1()
                        .cursor_pointer()
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_muted)
                        .child(crate::ui::icons::icon(
                            if expanded { "chevron-down" } else { "chevron-right" },
                            px(12.),
                            cx,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .italic()
                                .map(|d| if expanded { d.child(text.clone()) } else { d.truncate().child(first) }),
                        )
                        .when(more, |d| d.child(div().flex_none().child(if expanded { "Less" } else { "More" })))
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_thought(index, live, cx))),
                )
                .into_any_element()
            }
            AgentEntry::Tool { compaction: Some(c), status, output, started_ms, ended_ms, .. } => base
                .child(self.compaction_row(
                    index,
                    (*status, c),
                    (*started_ms, *ended_ms),
                    output.as_deref(),
                    expanded,
                    cx,
                ))
                .into_any_element(),
            AgentEntry::Tool { title, kind, status, output, diffs, started_ms, ended_ms, command, .. } => {
                let (mark, color) = match status {
                    AgentToolStatus::Pending => ("\u{25cb}", p.fg_muted),
                    AgentToolStatus::Running => ("\u{25d4}", p.accent),
                    AgentToolStatus::Completed => ("\u{2713}", p.success),
                    AgentToolStatus::Failed => ("\u{2715}", p.danger),
                };
                let took = started_ms.map(|s| timeline::elapsed(ended_ms.unwrap_or(now) - s));
                let times = timing::step_times(*started_ms, *ended_ms);
                let expanded = expanded != self.display.expand_tool_output;
                let output = output.as_deref().filter(|o| !o.trim().is_empty()).map(|o| {
                    let cut = o.char_indices().nth(MAX_TOOL_OUTPUT).map_or(o.len(), |(i, _)| i);
                    (o[..cut].to_owned(), o.lines().count())
                });
                let cwd = self.cwd();
                let header = format!("agent-tool-{index}");
                let deleted = kind == "delete";
                let previews: Vec<Option<AnyElement>> = diffs
                    .iter()
                    .enumerate()
                    .map(|(j, d)| {
                        let preview = d.preview.as_ref()?;
                        Some(self.edit_preview((index, j), &d.path.0, preview, deleted, cx))
                    })
                    .collect();
                base.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px_2()
                        .py_1()
                        .rounded(metrics::control_radius())
                        .border_1()
                        .border_color(p.border)
                        .child(
                            div()
                                .id(SharedString::from(header.clone()))
                                .debug_selector(move || header)
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .when(output.is_some(), |d| {
                                    d.cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_expanded(index, cx)))
                                })
                                .child(crate::ui::icons::icon(timeline::tool_icon(kind), px(14.), cx))
                                .child(div().flex_1().min_w_0().truncate().text_color(p.fg).child(title.clone()))
                                .children(took.map(|t| {
                                    small(t, p.fg_muted)
                                        .id(("agent-tool-time", index))
                                        .when_some(times, |d, times| d.tooltip(theme::tooltip(times)))
                                }))
                                .child(div().text_color(color).child(mark)),
                        )
                        .children(command.clone().filter(|c| !title.contains(c.as_str())).map(|c| {
                            div()
                                .font_family(theme::code_family())
                                .text_size(metrics::fs_small())
                                .text_color(p.fg_secondary)
                                .child(format!("$ {c}"))
                        }))
                        .children(diffs.iter().zip(previews).enumerate().map(|(j, (d, preview))| {
                            let path = d.path.0.clone();
                            let shown = timeline::shown_path(&path, cwd.as_deref());
                            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            let selector = format!("agent-diff-{index}-{j}");
                            let menu_path = path.clone();
                            let row = div()
                                .id(SharedString::from(selector.clone()))
                                .debug_selector(move || selector)
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .cursor_pointer()
                                .hover(|d| d.bg(p.hover))
                                .child(crate::ui::icons::icon(crate::ui::icons::file_icon_name(&name), px(14.), cx))
                                .child(div().flex_1().min_w_0().truncate().text_color(p.fg_secondary).child(shown))
                                .child(small(format!("+{}", d.added), p.success))
                                .child(small(format!("\u{2212}{}", d.removed), p.danger))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(AgentPanelEvent::OpenFile { path: path.clone(), line: None, column: None })
                                }))
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.open_file_menu(menu_path.clone(), e.position, cx)
                                    }),
                                );
                            div().flex().flex_col().gap_1().child(row).children(preview)
                        }))
                        .children(output.map(|(o, lines)| {
                            let toggle = format!("agent-tool-output-{index}");
                            if expanded {
                                div()
                                    .id(SharedString::from(toggle.clone()))
                                    .debug_selector(move || toggle)
                                    .font_family(theme::code_family())
                                    .text_size(metrics::fs_small())
                                    .text_color(p.fg_secondary)
                                    .child(o)
                            } else {
                                div()
                                    .id(SharedString::from(toggle.clone()))
                                    .debug_selector(move || toggle)
                                    .cursor_pointer()
                                    .text_size(metrics::fs_small())
                                    .text_color(p.link)
                                    .child(format!("Show output ({lines} line{})", if lines == 1 { "" } else { "s" }))
                                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_expanded(index, cx)))
                            }
                        })),
                )
                .into_any_element()
            }
            AgentEntry::Plan { items, explanation } => {
                base.child(self.plan_row(index, items, explanation.as_deref(), expanded, cx)).into_any_element()
            }
            AgentEntry::Subagent { id, status, error, tools, activity, cancellable, .. } => {
                let (label, color) = match status {
                    AgentSubagentStatus::Running => ("Running", p.accent),
                    AgentSubagentStatus::NeedsInput => ("Needs input", p.warning),
                    AgentSubagentStatus::Done => ("Done", p.success),
                    AgentSubagentStatus::Cancelled => ("Stopped", p.fg_muted),
                    AgentSubagentStatus::Failed => ("Failed", p.danger),
                };
                let live = matches!(status, AgentSubagentStatus::Running | AgentSubagentStatus::NeedsInput);
                let status::SubagentText { name, kind, facts } = status::subagent_text(entry, now_ms());
                let tip = [Some(name.clone()), activity.clone()].into_iter().flatten().collect::<Vec<_>>().join("\n");
                let subagent = id.clone();
                base.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .px_2()
                        .py_1()
                        .rounded(metrics::control_radius())
                        .border_1()
                        .border_color(p.border)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .id(("agent-subagent-name", index))
                                        .debug_selector(move || format!("agent-subagent-name-{index}"))
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_row()
                                        .gap_1p5()
                                        .tooltip(theme::tooltip(tip))
                                        .child(div().min_w_0().truncate().text_color(p.fg).child(name))
                                        .children(kind.map(|k| small(k, p.fg_muted).flex_none())),
                                )
                                .child(small(label.into(), color))
                                .when(live && *cancellable, |d| {
                                    let selector = format!("agent-subagent-stop-{index}");
                                    d.child(
                                        Button::new(SharedString::from(selector.clone()))
                                            .debug_selector(move || selector)
                                            .small()
                                            .ghost()
                                            .label("Stop")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.stop_subagent(subagent.clone(), cx)
                                            })),
                                    )
                                }),
                        )
                        .child(small(
                            match (tools, activity) {
                                (0, _) => "No tool calls yet".to_owned(),
                                (n, Some(a)) => format!("{n} tool call{} \u{00b7} {a}", if *n == 1 { "" } else { "s" }),
                                (n, None) => format!("{n} tool call{}", if *n == 1 { "" } else { "s" }),
                            },
                            p.fg_muted,
                        ))
                        .child(
                            div()
                                .debug_selector(move || format!("agent-subagent-facts-{index}"))
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .gap_x_2()
                                .children(
                                    facts.into_iter().map(|(text, percent)| small(text, status::tone(percent, &p))),
                                ),
                        )
                        .children(error.clone().map(|e| small(e, p.danger))),
                )
                .into_any_element()
            }
            AgentEntry::Permission { id, title, form: Some(form), chosen, .. } => {
                base.child(self.form_card(index, *id, title, form, chosen.as_deref(), cx)).into_any_element()
            }
            AgentEntry::Permission { title, questions, chosen, .. } if !questions.is_empty() => {
                base.child(self.question_card(index, title, questions, chosen.as_deref(), cx)).into_any_element()
            }
            AgentEntry::Permission { title, chosen: None, .. } => base
                .child(small(format!("{title} \u{2014} waiting for your answer below"), p.fg_secondary))
                .into_any_element(),
            AgentEntry::Permission { id, title, options, chosen, command, .. } => {
                self.permission(task, *id, title, command.as_deref(), options, chosen.as_deref(), base, cx)
            }
            AgentEntry::Question { title, questions, chosen, .. } => {
                base.child(self.question_card(index, title, questions, chosen.as_deref(), cx)).into_any_element()
            }
            AgentEntry::Notice { title, description, severity } => {
                base.child(self.notice_row(index, title, description, severity, cx)).into_any_element()
            }
            AgentEntry::Error { message, warning: true } => base
                .flex()
                .items_start()
                .gap_1p5()
                .child(crate::ui::icons::icon_tinted("warning", px(14.), Some(p.warning), cx))
                .child(small(message.clone(), p.fg_muted).flex_1().min_w_0())
                .into_any_element(),
            AgentEntry::Error { message, .. } => base.text_color(p.danger).child(message.clone()).into_any_element(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn permission(
        &self,
        task: &str,
        id: u32,
        title: &str,
        command: Option<&str>,
        options: &[AgentPermissionOption],
        chosen: Option<&str>,
        base: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *theme::palette(cx);
        let card =
            div()
                .flex()
                .flex_col()
                .gap_1()
                .px_2()
                .py_1p5()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(if chosen.is_none() { p.feedback_warning_border } else { p.border })
                .when(chosen.is_none(), |d| d.bg(p.feedback_warning))
                .child(div().text_color(p.fg_strong).child(title.to_owned()))
                .children(command.map(|c| {
                    div().font_family(theme::code_family()).text_size(metrics::fs_small()).child(c.to_owned())
                }));
        let card = match chosen {
            Some(answer) => card.child(
                div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(format!("Answered: {answer}")),
            ),
            None => card.child(div().flex().flex_row().flex_wrap().gap_1().children(options.iter().map(|o| {
                let selector = format!("agent-permission-{}", o.id);
                let (task, option) = (task.to_owned(), o.id.clone());
                Button::new(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .small()
                    .label(o.name.clone())
                    .when(o.kind.starts_with("allow"), |b| b.primary())
                    .on_click(cx.listener(move |this, _, _, cx| this.respond(&task, id, Some(option.clone()), cx)))
            }))),
        };
        base.child(card).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn handoff_uses_a_bundled_icon() {
        assert!(crate::ui::icons::known(HANDOFF_ICON));
    }
}
