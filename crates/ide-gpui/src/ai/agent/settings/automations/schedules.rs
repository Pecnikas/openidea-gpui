//! Messages a session sends itself on a schedule: the `/loop` and `/schedule` commands, the picker and the strip.

use super::*;

/// A schedule typed in the composer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScheduleCommand {
    Loop { interval_secs: u64, prompt: String },
    After { delay_secs: u64, prompt: String },
    Automate { prompt: String },
}

/// `10m`, `1h`, `30s`, `2d` or a number of minutes, as seconds (at least 10).
pub fn parse_interval(raw: &str) -> Option<u64> {
    let t = raw.trim().to_lowercase();
    let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
    let unit = t[digits.len()..].trim();
    let value: u64 = digits.parse().ok().filter(|v| *v > 0)?;
    let mult = match unit {
        "" | "m" | "min" | "mins" | "minute" | "minutes" => 60,
        "s" | "sec" | "secs" | "second" | "seconds" => 1,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
        "d" | "day" | "days" => 86_400,
        _ => return None,
    };
    Some((value.saturating_mul(mult)).max(10))
}

/// `/loop 10m …` (or `/every`), `/after 15m …` (or `/in`) and `/automate …`.
pub fn parse_schedule_command(text: &str) -> Option<ScheduleCommand> {
    let t = text.trim();
    let rest = t.strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let args = args.trim();
    match name.to_lowercase().as_str() {
        "automate" => Some(ScheduleCommand::Automate { prompt: args.to_owned() }),
        cmd @ ("loop" | "every" | "after" | "in") => {
            let (interval, prompt) = args.split_once(char::is_whitespace)?;
            let secs = parse_interval(interval)?;
            let prompt = prompt.trim().to_owned();
            if prompt.is_empty() {
                return None;
            }
            Some(if matches!(cmd, "loop" | "every") {
                ScheduleCommand::Loop { interval_secs: secs, prompt }
            } else {
                ScheduleCommand::After { delay_secs: secs, prompt }
            })
        }
        _ => None,
    }
}

/// The composer's own schedule commands, after the agent's, unless the agent has one of the same name.
pub fn with_schedule_commands(mut commands: Vec<AgentCommand>) -> Vec<AgentCommand> {
    for (name, description, hint) in [
        ("loop", "Repeat a prompt in this session on an interval", "<10m|1h> <prompt>"),
        ("after", "Send a prompt later after a delay", "<15m|2h> <prompt>"),
        ("automate", "Create a persistent scheduled automation from this session", "<prompt>"),
    ] {
        if !commands.iter().any(|c| c.name.eq_ignore_ascii_case(name)) {
            commands.push(AgentCommand {
                name: name.into(),
                description: description.into(),
                hint: Some(hint.into()),
                source: AgentCommandSource::Command,
                choices: Vec::new(),
            });
        }
    }
    commands
}

/// `10m`, `1h`, `2d` or `45s`.
pub fn interval_label(secs: u64) -> String {
    if secs.is_multiple_of(86_400) {
        format!("{}d", secs / 86_400)
    } else if secs.is_multiple_of(3600) {
        format!("{}h", secs / 3600)
    } else if secs.is_multiple_of(60) {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}

impl AgentPanel {
    /// The selected task's schedules.
    pub fn task_schedules(&self) -> Vec<SessionSchedule> {
        let Some(task) = self.selected.as_deref() else { return Vec::new() };
        self.snapshot()
            .map(|s| s.session_schedules.iter().filter(|sc| sc.task_id == task).cloned().collect())
            .unwrap_or_default()
    }

    /// Sends `text` to the selected task later, or repeats it.
    pub fn schedule_message(
        &mut self,
        text: String,
        kind: SessionScheduleKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(task) = self.selected.clone() else { return };
        let text = text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        // Only the text is scheduled: the attachments stay where they are, and the text comes back if it fails.
        let draft = crate::ai::agent::ComposerDraft {
            text: crate::ai::agent::composer_text(&self.composer, cx),
            ..Default::default()
        };
        let input = CreateSessionScheduleInput {
            task_id: task.clone(),
            prompt: AgentPrompt { text, ..Default::default() },
            kind,
        };
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_session_schedule_create(&host, &w, input).await
        });
        self.picker = None;
        self.composer.update(cx, |c, cx| c.set_value("", window, cx));
        self.after_sent(call, task, draft, |this, _: SessionSchedule, cx| this.load_automations(cx), window, cx);
        cx.notify();
    }

    /// Runs a composer `/after`, `/loop` or `/automate`; false when `text` is none of them.
    pub(in crate::ai::agent) fn run_schedule_command(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(task) = self.selected_task() else { return false };
        let Some(command) = parse_schedule_command(text) else { return false };
        let name = text.trim().trim_start_matches('/').split_whitespace().next().unwrap_or_default().to_lowercase();
        // The agent's own command of that name wins.
        if task.commands.iter().any(|c| c.name.eq_ignore_ascii_case(&name)) {
            return false;
        }
        match command {
            ScheduleCommand::Loop { interval_secs, prompt } => {
                self.schedule_message(prompt, SessionScheduleKind::Loop { interval_secs }, window, cx)
            }
            ScheduleCommand::After { delay_secs, prompt } => {
                let run_at_ms = jiff::Timestamp::now().as_millisecond() as f64 + delay_secs as f64 * 1000.0;
                self.schedule_message(prompt, SessionScheduleKind::SendLater { run_at_ms }, window, cx)
            }
            ScheduleCommand::Automate { prompt } => {
                self.composer.update(cx, |c, cx| c.set_value("", window, cx));
                self.automation_open_form(None, "", &prompt, window, cx);
            }
        }
        true
    }

    fn schedule_change(&mut self, call: Task<IdeResult<()>>, cx: &mut Context<Self>) {
        self.after(call, |this, _, cx| this.load_automations(cx), cx);
    }

    pub fn schedule_run_now(&mut self, id: &str, cx: &mut Context<Self>) {
        let id = id.to_owned();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_session_schedule_run_now(&host, &w, id).await
        });
        self.schedule_change(call, cx);
    }

    pub fn schedule_set_paused(&mut self, id: &str, paused: bool, cx: &mut Context<Self>) {
        let id = id.to_owned();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_session_schedule_set_paused(&host, &w, id, paused).await.map(|_| ())
        });
        self.schedule_change(call, cx);
    }

    pub fn schedule_delete(&mut self, id: &str, cx: &mut Context<Self>) {
        let id = id.to_owned();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_session_schedule_delete(&host, &w, id).await
        });
        self.schedule_change(call, cx);
    }

    /// The rows of the composer's schedule picker.
    pub(in crate::ai::agent) fn schedule_picker_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = *theme::palette(cx);
        let draft = self.composer.read(cx).value().trim().to_owned();
        let has_draft = !draft.is_empty();
        let tomorrow = jiff::Zoned::now()
            .checked_add(jiff::Span::new().days(1))
            .ok()
            .and_then(|d| d.with().hour(9).minute(0).second(0).subsec_nanosecond(0).build().ok())
            .map(|d| d.timestamp().as_millisecond() as f64);
        let row = |id: &'static str, label: &'static str, icon: &'static str, enabled: bool, cx: &mut Context<Self>| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(metrics::control_radius())
                .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(p.hover)))
                .when(!enabled, |d| d.opacity(0.5))
                .child(crate::ui::icons::icon(icon, px(14.), cx))
                .child(div().flex_1().min_w_0().truncate().text_color(p.fg).child(label))
        };
        let now = || jiff::Timestamp::now().as_millisecond() as f64;
        let later = |id, label, secs: f64, cx: &mut Context<Self>| {
            let text = draft.clone();
            row(id, label, "clock", has_draft, cx)
                .when(has_draft, |d| {
                    d.on_click(cx.listener(move |this, _, window, cx| {
                        let run_at_ms = now() + secs * 1000.0;
                        this.schedule_message(text.clone(), SessionScheduleKind::SendLater { run_at_ms }, window, cx)
                    }))
                })
                .into_any_element()
        };
        let looped = |id, label, interval_secs: u64, cx: &mut Context<Self>| {
            let text = draft.clone();
            row(id, label, "refresh", has_draft, cx)
                .when(has_draft, |d| {
                    d.on_click(cx.listener(move |this, _, window, cx| {
                        this.schedule_message(text.clone(), SessionScheduleKind::Loop { interval_secs }, window, cx)
                    }))
                })
                .into_any_element()
        };
        let mut rows = vec![
            later("agent-schedule-later-15m", "Send in 15 minutes", 15. * 60., cx),
            later("agent-schedule-later-1h", "Send in 1 hour", 3600., cx),
        ];
        if let Some(at) = tomorrow {
            let text = draft.clone();
            rows.push(
                row("agent-schedule-later-tomorrow", "Send tomorrow at 09:00", "clock", has_draft, cx)
                    .when(has_draft, |d| {
                        d.on_click(cx.listener(move |this, _, window, cx| {
                            this.schedule_message(
                                text.clone(),
                                SessionScheduleKind::SendLater { run_at_ms: at },
                                window,
                                cx,
                            )
                        }))
                    })
                    .into_any_element(),
            );
        }
        rows.push(looped("agent-schedule-loop-10m", "Loop every 10 minutes (/loop 10m)", 600, cx));
        rows.push(looped("agent-schedule-loop-1h", "Loop every 1 hour (/loop 1h)", 3600, cx));
        let text = draft.clone();
        rows.push(
            row("agent-schedule-automate", "Save as Automation\u{2026}", "plus", true, cx)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.picker = None;
                    if !text.is_empty() {
                        this.composer.update(cx, |c, cx| c.set_value("", window, cx));
                    }
                    this.automation_open_form(None, "", &text, window, cx);
                }))
                .into_any_element(),
        );
        if !has_draft {
            rows.insert(
                0,
                div()
                    .px_2()
                    .text_size(metrics::fs_small())
                    .text_color(p.fg_muted)
                    .child("Type a message to send later or repeat.")
                    .into_any_element(),
            );
        }
        rows
    }

    /// The composer's schedule button, for a task.
    pub(in crate::ai::agent) fn schedule_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        self.selected.as_ref()?;
        Some(
            icon_button("agent-schedule", "clock", "Schedule or Loop Message", cx)
                .when(self.picker == Some(Picker::Schedule), |d| d.bg(p.toolbar_hover))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_picker(Picker::Schedule, cx)))
                .into_any_element(),
        )
    }

    /// The selected task's schedules, above the composer.
    pub(in crate::ai::agent) fn schedule_strip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let schedules = self.task_schedules();
        if schedules.is_empty() {
            return None;
        }
        let p = *theme::palette(cx);
        Some(
            div()
                .debug_selector(|| "agent-schedules".into())
                .flex()
                .flex_col()
                .gap_1()
                .children(schedules.into_iter().map(|sc| {
                    let (is_loop, when) = match sc.kind {
                        SessionScheduleKind::Loop { interval_secs } => {
                            (true, format!("Every {}", interval_label(interval_secs)))
                        }
                        SessionScheduleKind::SendLater { run_at_ms } => {
                            (false, format!("Send at {}", crate::vcs::difftab::stamp(run_at_ms)))
                        }
                    };
                    let id = sc.id.clone();
                    let (run, pause, delete) = (id.clone(), id.clone(), id.clone());
                    let paused = sc.paused;
                    let action = |sel: String, icon: &'static str, tip: &'static str| {
                        div()
                            .id(SharedString::from(sel.clone()))
                            .debug_selector(move || sel)
                            .size(px(20.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(metrics::control_radius())
                            .cursor_pointer()
                            .hover(|d| d.bg(p.toolbar_hover))
                            .tooltip(move |window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(tip).build(window, cx)
                            })
                            .child(crate::ui::icons::icon(icon, px(12.), cx))
                    };
                    div()
                        .debug_selector({
                            let id = id.clone();
                            move || format!("agent-schedule-{id}")
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .py_0p5()
                        .rounded(metrics::control_radius())
                        .border_1()
                        .border_color(p.border)
                        .text_size(metrics::fs_small())
                        .child(crate::ui::icons::icon(if is_loop { "refresh" } else { "clock" }, px(12.), cx))
                        .child(div().flex_none().text_color(p.fg_strong).child(when))
                        .when(paused, |d| d.child(div().flex_none().text_color(p.warning).child("Paused")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(p.fg_secondary)
                                .child(sc.prompt.text.clone()),
                        )
                        .child(
                            action(format!("agent-schedule-run-{id}"), "arrow-up", "Send Now")
                                .on_click(cx.listener(move |this, _, _, cx| this.schedule_run_now(&run, cx))),
                        )
                        .child(
                            action(
                                format!("agent-schedule-pause-{id}"),
                                if paused { "resume" } else { "pause" },
                                if paused { "Resume" } else { "Pause" },
                            )
                            .on_click(cx.listener(move |this, _, _, cx| this.schedule_set_paused(&pause, !paused, cx))),
                        )
                        .child(
                            action(format!("agent-schedule-delete-{id}"), "close", "Cancel Schedule")
                                .on_click(cx.listener(move |this, _, _, cx| this.schedule_delete(&delete, cx))),
                        )
                }))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn intervals_read_like_upstream() {
        assert_eq!(parse_interval("10m"), Some(600));
        assert_eq!(parse_interval("1h"), Some(3600));
        assert_eq!(parse_interval("15"), Some(900), "minutes by default");
        assert_eq!(parse_interval("3s"), Some(10), "at least ten seconds");
        assert_eq!(parse_interval("2 days"), Some(172_800));
        assert_eq!(parse_interval("0m"), None);
        assert_eq!(parse_interval("soon"), None);
        assert_eq!(interval_label(600), "10m");
        assert_eq!(interval_label(7200), "2h");
        assert_eq!(interval_label(45), "45s");
    }

    #[test]
    fn schedule_commands_need_an_interval_and_a_prompt() {
        assert_eq!(
            parse_schedule_command("/loop 10m check CI"),
            Some(ScheduleCommand::Loop { interval_secs: 600, prompt: "check CI".into() })
        );
        assert_eq!(
            parse_schedule_command("/after 1h ping me"),
            Some(ScheduleCommand::After { delay_secs: 3600, prompt: "ping me".into() })
        );
        assert_eq!(parse_schedule_command("/automate"), Some(ScheduleCommand::Automate { prompt: String::new() }));
        assert_eq!(parse_schedule_command("/loop 10m"), None);
        assert_eq!(parse_schedule_command("/review now"), None);
        assert_eq!(parse_schedule_command("loop 10m x"), None);
    }
}
