//! The commit message and what is below it: completion, inspections, history, options and the Commit buttons.

use super::*;

/// Completions of the commit message shown at once.
const COMPLETIONS: usize = 8;

/// The list open at the cursor of the commit message.
pub(super) struct Completion {
    query: message::Query,
    items: Vec<String>,
    /// `None` leaves Enter to the text, as for names offered while typing.
    active: Option<usize>,
    /// Ctrl+Space asked for it.
    asked: bool,
}

/// Whether a line of the body is over the limit, which Reformat Commit Message can fix.
fn long_body(text: &str, c: &ide_core::workflow_settings::CommitSettings) -> bool {
    let limit = c.body_limit as usize;
    c.limit_body && limit > 0 && text.lines().skip(1).any(|l| l.encode_utf16().count() > limit)
}

/// The commit-message inspections of Settings › Version Control › Commit that `text` fails; they
/// warn and do not block the commit.
pub fn message_problems(text: &str, c: &ide_core::workflow_settings::CommitSettings) -> Vec<String> {
    let mut found = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let Some(subject) = lines.first() else { return found };
    let len = |l: &str| l.encode_utf16().count();
    if c.limit_subject && c.subject_limit > 0 && len(subject) > c.subject_limit as usize {
        found.push(crate::app::locale::messages(
            "Subject is {length} characters long; the limit is {limit}",
            &[("length", &len(subject).to_string()), ("limit", &c.subject_limit.to_string())],
        ));
    }
    if c.blank_line_after_subject && lines.get(1).is_some_and(|l| !l.trim().is_empty()) {
        found.push(crate::app::locale::text("Leave a blank line between the subject and the body").to_string());
    }
    if c.limit_body && c.body_limit > 0 {
        let long: Vec<usize> = lines
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(_, l)| len(l) > c.body_limit as usize)
            .map(|(i, _)| i + 1)
            .collect();
        match long.as_slice() {
            [] => {}
            [one] => found.push(crate::app::locale::messages(
                "Line {line} is longer than {limit} characters",
                &[("line", &one.to_string()), ("limit", &c.body_limit.to_string())],
            )),
            more => found.push(crate::app::locale::messages(
                "{count} body lines are longer than {limit} characters",
                &[("count", &more.len().to_string()), ("limit", &c.body_limit.to_string())],
            )),
        }
    }
    found
}

impl CommitPanel {
    /// Reformat Commit Message: wraps the body at the limit of the settings, as one undoable edit.
    pub fn reformat_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let c = &self.settings.commit;
        let (on, limit) = (c.limit_body, c.body_limit as usize);
        let text = self.message.read(cx).value().to_string();
        let wrapped = message::reformat(&text, limit);
        if !on || wrapped == text {
            return;
        }
        self.message.update(cx, |m, cx| {
            let mut caret = m.cursor().min(wrapped.len());
            while !wrapped.is_char_boundary(caret) {
                caret -= 1;
            }
            m.replace_text_in_ranges(&[(0..text.len(), wrapped)], window, cx);
            m.set_selected_range(caret..caret, cx);
        });
        cx.notify();
    }

    /// Opens, narrows or closes the list at the cursor of the message; `ask` is Ctrl+Space.
    pub(super) fn complete(&mut self, ask: bool, cx: &mut Context<Self>) {
        let state = self.message.read(cx);
        let (text, caret) = (state.value().to_string(), state.cursor());
        let idle = state.selected_range().is_empty() && !state.is_composing();
        let before = self.completion.take();
        cx.notify();
        if !idle {
            return;
        }
        let Some(query) = message::query(&text, caret.min(text.len())) else { return };
        let asked = ask || before.is_some_and(|b| b.asked && b.query.range.start == query.range.start);
        if query.kind == message::Kind::Author {
            self.git.update(cx, |g, cx| g.want_users(cx));
        }
        let git = self.git.read(cx);
        let names: Vec<String> = match query.kind {
            message::Kind::Author => git.users.clone(),
            message::Kind::File => git
                .changes
                .iter()
                .filter(|c| {
                    if self.settings.git.staging_area { c.staged.is_some() } else { self.checked.contains(&c.path.0) }
                })
                .map(|c| c.rel_path.clone())
                .collect(),
        };
        let items = message::matches(&query, &names, asked);
        if !items.is_empty() {
            let active = (asked || query.kind == message::Kind::Author).then_some(0);
            self.completion = Some(Completion { query, items, active, asked });
        }
    }

    /// The names offered at the cursor of the message and the one Enter takes.
    pub fn completions(&self) -> (Vec<String>, Option<usize>) {
        self.completion.as_ref().map(|c| (c.items.clone(), c.active)).unwrap_or_default()
    }

    fn accept_completion(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.completion.take() else { return };
        if let Some(name) = c.items.get(i) {
            let text = message::accepted(&c.query, name);
            let end = c.query.range.start + text.len();
            self.message.update(cx, |m, cx| {
                m.replace_text_in_ranges(&[(c.query.range, text)], window, cx);
                m.set_selected_range(end..end, cx);
                m.focus(window, cx);
            });
        }
        cx.notify();
    }

    fn step_completion(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(c) = &mut self.completion else { return cx.propagate() };
        let n = c.items.len();
        c.active = Some(match (c.active, down) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        });
        cx.stop_propagation();
        cx.notify();
    }

    fn take_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.completion.as_ref().and_then(|c| c.active) {
            Some(i) => {
                cx.stop_propagation();
                self.accept_completion(i, window, cx);
            }
            None => cx.propagate(),
        }
    }

    /// Backspace between empty brackets deletes both, as in the editor; quotes are ordinary text in a message.
    fn delete_pair(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on = self.git.read(cx).backend().effective().editor.smart_keys.pair_brackets;
        let state = self.message.read(cx);
        let at = state.selected_range();
        let text = state.value();
        let around = text.get(at.start.saturating_sub(1)..(at.end + 1).min(text.len()));
        if !on || !at.is_empty() || !around.is_some_and(|pair| matches!(pair, "()" | "[]" | "{}")) {
            return cx.propagate();
        }
        cx.stop_propagation();
        self.message.update(cx, |m, cx| {
            m.set_selected_range(at.start - 1..at.end + 1, cx);
            m.replace("", window, cx);
        });
    }

    /// The message field with the list that completes at its cursor.
    fn message_field(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::base::input::{Backspace, Enter, Escape, IndentInline, MoveDown, MoveUp};
        div()
            .key_context("CommitMessage")
            .on_action(cx.listener(|this, _: &CompleteMessage, _, cx| this.complete(true, cx)))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step_completion(false, cx)))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step_completion(true, cx)))
            .capture_action(cx.listener(|this, _: &Enter, window, cx| this.take_completion(window, cx)))
            .capture_action(cx.listener(|this, _: &Backspace, window, cx| this.delete_pair(window, cx)))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| this.take_completion(window, cx)))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                if this.completion.take().is_some() {
                    cx.stop_propagation();
                    cx.notify();
                } else {
                    cx.propagate();
                }
            }))
            .child(Textarea::new(&self.message).h(px(64.)))
            .children(self.completion_list(cx))
    }

    fn completion_list(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.completion.as_ref()?;
        let p = *theme::palette(cx);
        let start = c.query.range.start;
        let at = self.message.read(cx).range_to_bounds(&(start..start))?.bottom_left();
        let first = c.active.map_or(0, |i| i.saturating_sub(COMPLETIONS - 1));
        let rows = c.items.iter().enumerate().skip(first).take(COMPLETIONS).map(|(i, name)| {
            div()
                .id(("commit-complete", i))
                .debug_selector(move || format!("commit-complete-{i}"))
                .h(px(24.))
                .px_2()
                .flex()
                .items_center()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .when(c.active == Some(i), |d| d.bg(p.selected))
                .hover(|d| d.bg(p.hover))
                .child(div().truncate().child(name.clone()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        window.prevent_default();
                        this.accept_completion(i, window, cx);
                    }),
                )
                .into_any_element()
        });
        let list = ctxpop::frame(rows.collect(), cx).max_w(px(420.));
        Some(
            deferred(anchored().position(at).snap_to_window_with_margin(px(8.)).child(list))
                .with_priority(2)
                .into_any_element(),
        )
    }

    /// The commit-message inspections the message fails.
    pub fn message_problems(&self, cx: &App) -> Vec<String> {
        message_problems(&self.message.read(cx).value(), &self.settings.commit)
    }

    pub fn set_options(&mut self, open: bool, sign_off: bool, hooks: bool, cx: &mut Context<Self>) {
        (self.options_open, self.sign_off, self.hooks) = (open, sign_off, hooks);
        cx.notify();
    }

    pub fn toggle_history(&mut self, cx: &mut Context<Self>) {
        self.history_open = !self.history_open && !self.git.read(cx).history.is_empty();
        cx.notify();
    }

    pub fn history_open(&self) -> bool {
        self.history_open
    }

    /// Cmd-K: the window with the cursor in the message.
    pub fn focus_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.message.update(cx, |m, cx| m.focus(window, cx));
    }

    pub(super) fn commit_box(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let backend = self.git.read(cx).backend().clone();
        let plugin_buttons = crate::plugins::ui::toolbar("commit.message", &Default::default(), None, &backend, cx);
        let plugin_checks = crate::plugins::commit::check_boxes(&backend, cx);
        let text = self.message.read(cx).value().to_string();
        let field = self.message_field(cx).into_any_element();
        let git = self.git.read(cx);
        let block = self.commit_block(cx);
        let svn = git.only_svn();
        // Author, Sign-off and hooks are Git's; what is left of the options are the checks of plugins.
        let options = !svn || !plugin_checks.is_empty();
        let theme = cx.theme();
        let history: Vec<_> = git
            .history
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let text = m.clone();
                div()
                    .id(("commit-history", i))
                    .debug_selector(move || format!("commit-history-{i}"))
                    .px_1()
                    .truncate()
                    .cursor_pointer()
                    .hover(|d| d.bg(theme.muted))
                    .child(m.lines().next().unwrap_or_default().to_owned())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.message.update(cx, |m, cx| m.set_value(text.clone(), window, cx));
                        this.history_open = false;
                        cx.notify();
                    }))
            })
            .collect();
        let button = |id: &'static str, label: &'static str, push: bool| {
            // A disabled button has no tooltip of its own.
            let place = div().id(SharedString::from(format!("{id}-place"))).debug_selector(move || id.to_owned());
            place.when_some(block, |d, why| d.tooltip(theme::tooltip(why))).child(
                Button::new(id)
                    .small()
                    .when(!push, |b| b.primary())
                    .label(crate::app::locale::text(label))
                    .disabled(block.is_some())
                    .on_click(cx.listener(move |this, _, window, cx| this.commit_then(push, window, cx))),
            )
        };
        div()
            .id("git-commit")
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .border_t_1()
            .border_color(theme.border)
            .child(field)
            .children(message_problems(&text, &self.settings.commit).into_iter().enumerate().map(|(i, problem)| {
                div()
                    .debug_selector(move || format!("commit-message-problem-{i}"))
                    .text_size(metrics::fs_small())
                    .text_color(crate::ui::theme::palette(cx).warning)
                    .child(problem)
            }))
            .when(long_body(&text, &self.settings.commit), |d| {
                d.child(
                    div().flex().child(
                        div().debug_selector(|| "commit-reformat".to_owned()).child(
                            Button::new("commit-reformat")
                                .ghost()
                                .small()
                                .label(crate::app::locale::text("Reformat"))
                                .tooltip(crate::app::locale::text("Reformat Commit Message"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.reformat_message(window, cx);
                                    this.focus_message(window, cx);
                                })),
                        ),
                    ),
                )
            })
            .children(self.workspace.upgrade().and_then(|w| {
                crate::vcs::gitlab::references::reference_row("git-commit-references", &text, w.read(cx).gitlab(), cx)
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .when(!svn, |d| {
                        d.child(
                            div().debug_selector(|| "git-amend".to_owned()).child(
                                Checkbox::new("git-amend")
                                    .label(crate::app::locale::text("Amend"))
                                    .checked(self.amend)
                                    .on_click(cx.listener(|this, checked: &bool, window, cx| {
                                        this.set_amend(*checked, window, cx)
                                    })),
                            ),
                        )
                    })
                    .child(div().flex_1())
                    .children(plugin_buttons)
                    .when(self.agent_button && self.generating.is_none(), |d| {
                        d.child(
                            tool(
                                "commit-generate-message",
                                "toolwindow-agents",
                                "Generate Commit Message with Agent",
                                false,
                                cx,
                            )
                            .on_click(cx.listener(|this, _, window, cx| this.generate_message(window, cx))),
                        )
                    })
                    .child(
                        div().debug_selector(|| "commit-history-button".to_owned()).child(
                            Button::new("commit-history-toggle")
                                .ghost()
                                .small()
                                .label(crate::app::locale::text("History"))
                                .disabled(git.history.is_empty())
                                .selected(self.history_open)
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_history(cx))),
                        ),
                    )
                    .when(options, |d| {
                        d.child(
                            div().debug_selector(|| "commit-options-button".to_owned()).child(
                                Button::new("commit-options-toggle")
                                    .ghost()
                                    .small()
                                    .label(crate::app::locale::text("Options"))
                                    .selected(self.options_open)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.options_open = !this.options_open;
                                        cx.notify();
                                    })),
                            ),
                        )
                    }),
            )
            .when(self.generating.is_some(), |d| {
                d.child(
                    div()
                        .debug_selector(|| "commit-generating".to_owned())
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(
                            div().flex_1().truncate().child(crate::app::locale::text(
                                "Generating the commit message with the agent\u{2026}",
                            )),
                        )
                        .child(
                            div().debug_selector(|| "commit-generate-cancel".to_owned()).child(
                                Button::new("commit-generate-cancel")
                                    .ghost()
                                    .small()
                                    .label(crate::app::locale::text("Cancel"))
                                    .on_click(cx.listener(|this, _, _, cx| this.cancel_generation(cx))),
                            ),
                        ),
                )
            })
            .when(self.history_open, |d| {
                d.child(div().id("commit-history-list").max_h(px(120.)).overflow_y_scroll().children(history))
            })
            .when(self.options_open && options, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .when(!svn, |d| {
                            d.child(Input::new(&self.author))
                                .child(
                                    div().debug_selector(|| "commit-sign-off".to_owned()).child(
                                        Checkbox::new("commit-sign-off")
                                            .label(crate::app::locale::text("Sign-off commit"))
                                            .checked(self.sign_off)
                                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                                this.sign_off = *on;
                                                cx.notify();
                                            })),
                                    ),
                                )
                                .child(
                                    div().debug_selector(|| "commit-hooks".to_owned()).child(
                                        Checkbox::new("commit-hooks")
                                            .label(crate::app::locale::text("Run Git hooks"))
                                            .checked(self.hooks)
                                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                                this.hooks = *on;
                                                cx.notify();
                                            })),
                                    ),
                                )
                        })
                        .children(plugin_checks),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(button("commit-button", "Commit", false))
                    .when(!svn, |d| d.child(button("commit-push-button", "Commit and Push", true))),
            )
            .children(block.map(|reason| {
                div().text_sm().text_color(theme.muted_foreground).child(crate::app::locale::text(reason))
            }))
            .children(git.busy.clone().map(|b| {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .child(div().flex_1().truncate().child(format!(
                        "{} {}",
                        crate::app::locale::text(&b),
                        git.progress
                    )))
                    .when(git.committing(), |d| {
                        d.child(
                            div().debug_selector(|| "commit-cancel".to_owned()).child(
                                Button::new("commit-cancel")
                                    .ghost()
                                    .small()
                                    .label(crate::app::locale::text("Cancel"))
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.git.update(cx, |g, cx| g.cancel_commit(cx))),
                                    ),
                            ),
                        )
                    })
            }))
            .when(!git.output.is_empty(), |d| {
                d.child(
                    div()
                        .id("git-output")
                        .max_h(px(120.))
                        .overflow_y_scroll()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(git.output.clone()),
                )
            })
            .when(!git.hook_output.is_empty(), |d| {
                d.child(
                    div()
                        .id("git-hook-output")
                        .debug_selector(|| "git-hook-output".to_owned())
                        .max_h(px(120.))
                        .overflow_y_scroll()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(git.hook_output.clone()),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use core::prelude::v1::test;

    #[test]
    fn the_message_inspections_warn_about_a_long_subject_a_missing_blank_line_and_long_body_lines() {
        let settings = ide_core::workflow_settings::CommitSettings {
            subject_limit: 10,
            limit_body: true,
            body_limit: 8,
            ..Default::default()
        };
        assert!(super::message_problems("Short one\n\nbody", &settings).is_empty());
        assert_eq!(
            super::message_problems("A subject that is long\nbody right after it", &settings),
            vec![
                "Subject is 22 characters long; the limit is 10".to_owned(),
                "Leave a blank line between the subject and the body".to_owned(),
                "Line 2 is longer than 8 characters".to_owned(),
            ]
        );
        let off = ide_core::workflow_settings::CommitSettings {
            limit_subject: false,
            blank_line_after_subject: false,
            ..settings
        };
        assert_eq!(super::message_problems("A subject that is long\nbody\nmore than eight", &off).len(), 1);
    }
}
