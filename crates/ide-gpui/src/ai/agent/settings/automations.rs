//! Agent automations (`AutomationsEditor.tsx`, `AutomationDialog.tsx`, `automationsModel.ts`) and session schedules
//! (`SessionComposer.tsx`). The Automations page of the Agent window lists the project's automations with their
//! schedule and next run, runs one now, pauses or resumes one or all, and lists their runs with unread marks; New
//! Automation… and Edit… set the prompt, agent, schedule (with its next runs), workspace, session and permissions;
//! automations import from and export to `.automation.md`. In a task, the composer's schedule button and `/after`,
//! `/loop` and `/automate` send a message later, repeat it, or save it as an automation; the strip above the composer
//! lists the task's schedules with Send Now, Pause and Cancel.

mod exchange;
mod form;
mod schedules;

use crate::ai::agent::{AgentPanel, Picker, icon_button};
use crate::ui::prompt::{Choice, Prompt};
use crate::ui::theme::{self, metrics};
pub use exchange::ImportForm;
use form::DAYS;
pub use form::{
    AutomationForm, PERMISSIONS, SCHEDULES, ScheduleKind, WorkspaceKind, form_options, form_trigger, kept_choices,
    parse_local, parse_time,
};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::{
    AgentAutomation, AgentCommand, AgentCommandSource, AgentConfigChoice, AgentConfigOption, AgentModelCatalog,
    AgentPrompt, AutomationContinuity, AutomationPermissionMode, AutomationRun, AutomationRunOrigin,
    AutomationRunStatus, AutomationSnapshot, AutomationTrigger, AutomationWorkspace, CreateSessionScheduleInput,
    Isolation, SaveAutomationInput, SessionSchedule, SessionScheduleKind,
};
use ide_core::{IdeResult, IpcPath};
use ide_host::ops;
pub use schedules::{ScheduleCommand, interval_label, parse_interval, parse_schedule_command, with_schedule_commands};
use std::collections::{BTreeMap, BTreeSet};

/// The Automations page.
pub struct AutomationsPage {
    pub tab: AutomationsTab,
    /// Narrows automations by name and prompt, and runs by automation name.
    pub search: Entity<InputState>,
    pub runs: RunFilter,
    /// The automation or run being changed.
    pub busy: Option<String>,
    /// The last change's result, and whether it failed.
    pub notice: Option<(String, bool)>,
    pub form: Option<AutomationForm>,
    pub import: Option<ImportForm>,
    /// An exported automation's name and Markdown.
    pub export: Option<(String, String)>,
    _search: Subscription,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutomationsTab {
    Schedules,
    Runs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunFilter {
    All,
    Unread,
    NeedsInput,
}

/// A schedule as the list shows it.
pub fn describe(trigger: &AutomationTrigger) -> String {
    match trigger {
        AutomationTrigger::Manual => "Manual only".into(),
        AutomationTrigger::Hourly { minute, .. } => format!(":{minute:02} every hour"),
        AutomationTrigger::Daily { hour, minute, .. } => format!("Daily \u{b7} {hour:02}:{minute:02}"),
        AutomationTrigger::Weekdays { hour, minute, .. } => format!("Weekdays \u{b7} {hour:02}:{minute:02}"),
        AutomationTrigger::Weekly { days, hour, minute, .. } => {
            let names: Vec<&str> = days.iter().map(|d| DAYS[(*d % 7) as usize]).collect();
            format!("{} \u{b7} {hour:02}:{minute:02}", names.join(", "))
        }
        AutomationTrigger::Cron { expression, time_zone } => {
            format!("{expression} ({})", if time_zone.trim().is_empty() { "local" } else { time_zone })
        }
        AutomationTrigger::OneShot { run_at_ms } => format!("Once \u{b7} {}", crate::vcs::difftab::stamp(*run_at_ms)),
    }
}

fn status_label(status: AutomationRunStatus) -> &'static str {
    match status {
        AutomationRunStatus::Running => "Running",
        AutomationRunStatus::NeedsInput => "Needs approval",
        AutomationRunStatus::Completed => "Completed",
        AutomationRunStatus::Failed => "Failed",
        AutomationRunStatus::Cancelled => "Cancelled",
    }
}

/// Whether the run passes the Run History filter and the search.
pub fn run_matches(run: &AutomationRun, filter: RunFilter, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    (match filter {
        RunFilter::All => true,
        RunFilter::Unread => run.unread,
        RunFilter::NeedsInput => run.status == AutomationRunStatus::NeedsInput,
    }) && (q.is_empty() || run.automation_name.to_lowercase().contains(&q))
}

/// Whether the search matches the automation's name or prompt.
pub fn automation_matches(auto: &AgentAutomation, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    q.is_empty() || auto.name.to_lowercase().contains(&q) || auto.prompt.text.to_lowercase().contains(&q)
}

/// Starter automations offered while there are none.
const TEMPLATES: [(&str, &str, &str); 3] = [
    (
        "Morning PR & CI Triage",
        "Weekdays \u{b7} 09:00",
        "Review open pull requests and the latest CI results. Summarize failures, flaky tests and PRs waiting on \
         review.",
    ),
    (
        "Nightly Test & Lint Sweep",
        "Daily \u{b7} 22:00",
        "Run the project's tests and linters. Fix straightforward failures and report anything that needs a decision.",
    ),
    (
        "Weekly Dependency & Security Audit",
        "Weekly \u{b7} Mon 09:00",
        "Check dependencies for updates and known vulnerabilities. Propose safe upgrades and list risky ones.",
    ),
];

impl AgentPanel {
    /// Opens the Automations page, or closes it.
    pub fn toggle_automations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.automations_page.take().is_some() {
            cx.notify();
            return;
        }
        self.close_settings(cx);
        self.import = None;
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Filter automations and runs"));
        let sub = cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify());
        self.automations_page = Some(AutomationsPage {
            tab: AutomationsTab::Schedules,
            search,
            runs: RunFilter::All,
            busy: None,
            notice: None,
            form: None,
            import: None,
            export: None,
            _search: sub,
        });
        self.load_automations(cx);
        cx.notify();
    }

    /// Reads the automations, their runs and the session schedules again.
    pub fn load_automations(&mut self, cx: &mut Context<Self>) {
        self.automations_asked += 1;
        let asked = self.automations_asked;
        let call = self
            .backend
            .call(cx, |host, w| async move { ops::agent::agent_automation_snapshot(&host, &w, false).await });
        cx.spawn(async move |this, cx| {
            let result = call.await.map_err(|e| e.message);
            this.update(cx, |this, cx| this.automations_answered(asked, result, cx)).ok();
        })
        .detach();
    }

    /// The answer to read number `asked`; one that a later read has overtaken is dropped, as it can still list a
    /// schedule that is gone.
    pub fn automations_answered(
        &mut self,
        asked: u64,
        result: Result<AutomationSnapshot, String>,
        cx: &mut Context<Self>,
    ) {
        if asked != self.automations_asked {
            return;
        }
        self.automation_snapshot = Some(result);
        cx.notify();
    }

    fn snapshot(&self) -> Option<&AutomationSnapshot> {
        self.automation_snapshot.as_ref()?.as_ref().ok()
    }

    fn automation(&self, id: &str) -> Option<&AgentAutomation> {
        self.snapshot()?.automations.iter().find(|a| a.id == id)
    }

    /// Runs a change, then reads the snapshot again; `done` says what the page reports.
    fn automation_change<T: 'static>(
        &mut self,
        busy: String,
        call: Task<IdeResult<T>>,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) -> Option<String> + 'static,
        cx: &mut Context<Self>,
    ) {
        if let Some(page) = self.automations_page.as_mut() {
            page.busy = Some(busy);
            page.notice = None;
        }
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                let notice = match result {
                    Ok(value) => done(this, value, cx).map(|t| (t, false)),
                    Err(e) => Some((e.message, true)),
                };
                match this.automations_page.as_mut() {
                    Some(page) => {
                        page.busy = None;
                        if notice.is_some() {
                            page.notice = notice;
                        }
                    }
                    None => {
                        if let Some((text, true)) = notice {
                            this.error = Some(text);
                        }
                    }
                }
                this.load_automations(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn automation_run_now(&mut self, id: &str, cx: &mut Context<Self>) {
        let key = id.to_owned();
        let call = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::agent::agent_automation_run_now(&host, &w, key).await });
        self.automation_change(
            id.to_owned(),
            call,
            |_, run: AutomationRun, _| Some(format!("Started {} #{}.", run.automation_name, run.run_number)),
            cx,
        );
    }

    pub fn automation_set_enabled(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        let key = id.to_owned();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_automation_set_enabled(&host, &w, key, enabled).await
        });
        self.automation_change(id.to_owned(), call, |_, _, _| None, cx);
    }

    pub fn automation_pause_all(&mut self, cx: &mut Context<Self>) {
        let call = self
            .backend
            .call_trusted(cx, |host, w| async move { ops::agent::agent_automation_pause_all(&host, &w, false).await });
        self.automation_change(
            "all".into(),
            call,
            |_, n: u32, _| Some(if n == 1 { "Paused 1 schedule.".into() } else { format!("Paused {n} schedules.") }),
            cx,
        );
    }

    /// Deletes an automation and its runs, after asking.
    pub fn automation_delete(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.automation(id).map(|a| a.name.clone()) else { return };
        let panel = cx.entity();
        let key = id.to_owned();
        let label = name.clone();
        let run = move |_: Option<String>, _: &mut Window, cx: &mut App| {
            panel.update(cx, |this, cx| {
                let id = key.clone();
                let call = this.backend.call_trusted(cx, move |host, w| async move {
                    ops::agent::agent_automation_delete(&host, &w, id).await
                });
                this.automation_change(key.clone(), call, move |_, _, _| Some(format!("Deleted {label}.")), cx);
            })
        };
        let prompt = Prompt {
            title: "Delete Automation".into(),
            body: crate::app::locale::message("Delete \u{201c}{name}\u{201d} and its run history?", "name", &name),
            input: None,
            choices: vec![Choice::new("Delete", run).danger().primary(), Choice::cancel()],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Marks one run, or every run, as read.
    pub fn automation_mark_read(&mut self, run: Option<String>, cx: &mut Context<Self>) {
        let busy = run.clone().unwrap_or_else(|| "all".into());
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_automation_mark_read(&host, &w, run, None).await
        });
        self.automation_change(busy, call, |_, _, _| None, cx);
    }

    /// Opens a run's task.
    pub fn automation_open_run(&mut self, run: &AutomationRun, cx: &mut Context<Self>) {
        let Some(task) = run.task_id.clone() else { return };
        if run.unread {
            self.automation_mark_read(Some(run.id.clone()), cx);
        }
        self.automations_page = None;
        self.select(Some(task), cx);
    }

    /// Shows the Automations page narrowed to automation `id`.
    pub fn automation_show(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.automation(id).map(|a| a.name.clone()) else { return };
        self.select(None, cx);
        if self.automations_page.is_none() {
            self.toggle_automations(window, cx);
        }
        if let Some(page) = self.automations_page.as_mut() {
            page.form = None;
            page.tab = AutomationsTab::Schedules;
            page.search.clone().update(cx, |s, cx| s.set_value(name, window, cx));
        }
        cx.notify();
    }

    /// Whether automation `id` still exists and, if so, whether its schedule is active.
    pub(in crate::ai::agent) fn automation_active(&self, id: &str) -> Option<bool> {
        self.automation(id).map(|a| a.enabled)
    }

    /// Where an automated task came from, above its conversation.
    pub(in crate::ai::agent) fn automation_banner(
        &self,
        task: &ide_agent::AgentTask,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let meta = task.automation.as_ref()?;
        let p = *theme::palette(cx);
        let parent = self.automation(&meta.automation_id).cloned();
        let id = meta.automation_id.clone();
        Some(
            div()
                .debug_selector(|| "agent-automation-banner".into())
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_1()
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(p.border)
                .text_size(metrics::fs_small())
                .child(crate::ui::icons::icon("clock", px(12.), cx))
                .child(
                    div().flex_1().min_w_0().truncate().text_color(p.fg_secondary).child(format!(
                        "{} #{} \u{b7} {}",
                        meta.automation_name, meta.run_number, meta.trigger_summary
                    )),
                )
                .when(parent.as_ref().is_some_and(|a| a.enabled), |d| {
                    let id = id.clone();
                    d.child(
                        Button::new("agent-automation-pause")
                            .debug_selector(|| "agent-automation-pause".into())
                            .small()
                            .ghost()
                            .label("Pause Schedule")
                            .on_click(cx.listener(move |this, _, _, cx| this.automation_set_enabled(&id, false, cx))),
                    )
                })
                .child(
                    Button::new("agent-automation-open")
                        .debug_selector(|| "agent-automation-open".into())
                        .small()
                        .ghost()
                        .label("Open Automation")
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.automations_page.is_none() {
                                this.toggle_automations(window, cx);
                            }
                            this.select(None, cx);
                        })),
                )
                .into_any_element(),
        )
    }

    pub(in crate::ai::agent) fn automations_view(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let page = self.automations_page.as_ref()?;
        if let Some(form) = &page.form {
            return Some(self.automation_form_view(form, window, cx));
        }
        if let Some(form) = &page.import {
            return Some(self.automation_import_view(form, cx));
        }
        if let Some((name, markdown)) = &page.export {
            return Some(self.automation_export_view(name, markdown, cx));
        }
        let p = *theme::palette(cx);
        let snapshot = self.snapshot();
        let host = snapshot.map(|s| &s.host);
        let active = host.map_or(0, |h| h.active_schedules);
        let unread = host.map_or(0, |h| h.unread_runs);
        let header = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .debug_selector(|| "agent-automations-host".into())
                    .child(div().size(px(6.)).rounded_full().bg(if active > 0 { p.success } else { p.fg_muted }))
                    .child(div().min_w_0().truncate().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(
                        if active == 1 {
                            "Local Host \u{b7} 1 active schedule".to_owned()
                        } else {
                            format!("Local Host \u{b7} {active} active schedules")
                        },
                    )),
            )
            .child(
                Button::new("agent-automations-new")
                    .debug_selector(|| "agent-automations-new".into())
                    .small()
                    .primary()
                    .label("New Automation\u{2026}")
                    .on_click(cx.listener(|this, _, window, cx| this.automation_open_form(None, "", "", window, cx))),
            )
            .child(
                Button::new("agent-automations-pause-all")
                    .debug_selector(|| "agent-automations-pause-all".into())
                    .small()
                    .ghost()
                    .label("Pause All")
                    .disabled(active == 0 || page.busy.is_some())
                    .on_click(cx.listener(|this, _, _, cx| this.automation_pause_all(cx))),
            )
            .child(
                Button::new("agent-automations-import")
                    .debug_selector(|| "agent-automations-import".into())
                    .small()
                    .ghost()
                    .label("Import\u{2026}")
                    .on_click(cx.listener(|this, _, window, cx| this.automation_open_import(window, cx))),
            );
        let tab_button = |id: &'static str, label: String, tab: AutomationsTab, cx: &mut Context<Self>| {
            Button::new(id)
                .debug_selector(move || id.into())
                .small()
                .ghost()
                .selected(page.tab == tab)
                .label(SharedString::from(label))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(page) = this.automations_page.as_mut() {
                        page.tab = tab;
                    }
                    cx.notify();
                }))
        };
        let count = snapshot.map_or(0, |s| s.automations.len());
        let runs_label = if unread > 0 {
            format!("Run History ({unread} unread)")
        } else {
            format!("Run History {}", snapshot.map_or(0, |s| s.runs.len()))
        };
        let tabs = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(tab_button(
                "agent-automations-tab-schedules",
                format!("Schedules {count}"),
                AutomationsTab::Schedules,
                cx,
            ))
            .child(tab_button("agent-automations-tab-runs", runs_label, AutomationsTab::Runs, cx));
        let filter_button = |id: &'static str, label: &'static str, filter: RunFilter, cx: &mut Context<Self>| {
            Button::new(id)
                .debug_selector(move || id.into())
                .small()
                .when(page.runs == filter, |b| b.primary())
                .when(page.runs != filter, |b| b.ghost())
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(page) = this.automations_page.as_mut() {
                        page.runs = filter;
                    }
                    cx.notify();
                }))
        };
        let run_controls = (page.tab == AutomationsTab::Runs).then(|| {
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_1()
                .child(filter_button("agent-automations-runs-all", "All runs", RunFilter::All, cx))
                .child(filter_button("agent-automations-runs-unread", "Unread only", RunFilter::Unread, cx))
                .child(filter_button("agent-automations-runs-input", "Waiting for input", RunFilter::NeedsInput, cx))
                .when(unread > 0, |d| {
                    d.child(
                        Button::new("agent-automations-mark-all")
                            .debug_selector(|| "agent-automations-mark-all".into())
                            .small()
                            .ghost()
                            .label("Mark All as Read")
                            .on_click(cx.listener(|this, _, _, cx| this.automation_mark_read(None, cx))),
                    )
                })
        });
        let notice = page.notice.as_ref().map(|(text, failed)| {
            div()
                .debug_selector(|| "agent-automations-notice".into())
                .text_size(metrics::fs_small())
                .text_color(if *failed { p.danger } else { p.fg_secondary })
                .child(text.clone())
        });
        let query = page.search.read(cx).value().to_string();
        let body: Vec<AnyElement> = match (&self.automation_snapshot, page.tab) {
            (None, _) => vec![div().text_color(p.fg_muted).child("Loading\u{2026}").into_any_element()],
            (Some(Err(e)), _) => vec![div().text_color(p.danger).child(e.clone()).into_any_element()],
            (Some(Ok(s)), AutomationsTab::Schedules) => {
                let items: Vec<&AgentAutomation> =
                    s.automations.iter().filter(|a| automation_matches(a, &query)).collect();
                if items.is_empty() && query.trim().is_empty() {
                    self.automation_templates(cx)
                } else if items.is_empty() {
                    vec![div().text_color(p.fg_muted).child("No matching automations").into_any_element()]
                } else {
                    items.into_iter().map(|a| self.automation_row(a, page, cx)).collect()
                }
            }
            (Some(Ok(s)), AutomationsTab::Runs) => {
                let runs: Vec<&AutomationRun> = s.runs.iter().filter(|r| run_matches(r, page.runs, &query)).collect();
                if runs.is_empty() {
                    vec![
                        div().text_color(p.fg_muted).child("No automation runs yet").into_any_element(),
                        div()
                            .text_size(metrics::fs_small())
                            .text_color(p.fg_muted)
                            .child("Scheduled and manual runs appear here with their changes and a link to their task.")
                            .into_any_element(),
                    ]
                } else {
                    runs.into_iter().map(|r| self.automation_run_row(r, page, cx)).collect()
                }
            }
        };
        Some(
            div()
                .id("agent-automations-page")
                .debug_selector(|| "agent-automations-page".into())
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .child(header)
                .when_some(host.and_then(|h| h.boot_service_error.clone()), |d, e| {
                    d.child(div().text_size(metrics::fs_small()).text_color(p.warning).child(e))
                })
                .child(tabs)
                .child(
                    div().debug_selector(|| "agent-automations-search".into()).child(Input::new(&page.search).small()),
                )
                .children(run_controls)
                .children(notice)
                .children(body)
                .into_any_element(),
        )
    }

    fn automation_templates(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = *theme::palette(cx);
        let mut out = vec![
            div().text_color(p.fg_strong).child("Automate recurring agent workflows").into_any_element(),
            div()
                .text_size(metrics::fs_small())
                .text_color(p.fg_muted)
                .child(
                    "Schedules start agent tasks in this project while OpenIDEA runs, in an isolated Git worktree so \
                     your working tree stays clean.",
                )
                .into_any_element(),
        ];
        out.extend(TEMPLATES.iter().enumerate().map(|(i, &(name, sub, prompt))| {
            let selector = format!("agent-automations-template-{i}");
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .p_2()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(p.border)
                .cursor_pointer()
                .hover(|d| d.bg(p.hover))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().truncate().text_color(p.fg_strong).child(name))
                        .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(sub)),
                )
                .child(crate::ui::icons::icon("plus", px(14.), cx))
                .on_click(
                    cx.listener(move |this, _, window, cx| this.automation_open_form(None, name, prompt, window, cx)),
                )
                .into_any_element()
        }));
        out
    }

    fn automation_row(&self, auto: &AgentAutomation, page: &AutomationsPage, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let id = auto.id.clone();
        let busy = page.busy.as_deref() == Some(id.as_str());
        let provider =
            self.providers.iter().find(|pr| pr.id == auto.provider).map_or(auto.provider.as_str(), |pr| &pr.name);
        let workspace = match &auto.workspace {
            AutomationWorkspace::ChatOnly => "Chat only".to_owned(),
            AutomationWorkspace::Project { root, isolation, .. } => {
                let folder = root.0.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                format!(
                    "{folder} \u{b7} {}",
                    if *isolation == Isolation::Worktree { "Worktree" } else { "Local checkout" }
                )
            }
        };
        let mut meta = vec![provider.to_owned(), workspace];
        meta.push(
            if auto.continuity == AutomationContinuity::SameTask { "Rolling session" } else { "Fresh session" }.into(),
        );
        if auto.enabled
            && let Some(next) = auto.next_run_ms
        {
            let by_agent = auto.next_run_override_ms.is_some();
            let label = if by_agent { "Next (by agent): {time}" } else { "Next: {time}" };
            meta.push(crate::app::locale::message(label, "time", &crate::vcs::difftab::stamp(next)));
        }
        if let Some(max) = auto.max_runs {
            meta.push(format!("{}/{max} runs", auto.run_count));
        }
        let tag = |text: String, color: Hsla| {
            div()
                .flex_none()
                .px_1()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(p.border)
                .text_size(metrics::fs_tiny())
                .text_color(color)
                .child(text)
        };
        let action = |sel: String, label: &'static str| {
            Button::new(SharedString::from(sel.clone()))
                .debug_selector(move || sel)
                .small()
                .ghost()
                .label(label)
                .disabled(busy)
        };
        let (run, toggle, edit, export, delete) = (id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
        let enabled = auto.enabled;
        div()
            .debug_selector({
                let id = id.clone();
                move || format!("agent-automation-{id}")
            })
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded(metrics::control_radius())
            .border_1()
            .border_color(p.border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(div().size(px(6.)).flex_none().rounded_full().bg(if enabled {
                        p.success
                    } else {
                        p.fg_muted
                    }))
                    .child(div().min_w_0().truncate().text_color(p.fg_strong).child(auto.name.clone()))
                    .child(
                        div()
                            .flex_none()
                            .text_size(metrics::fs_small())
                            .text_color(p.fg_secondary)
                            .child(describe(&auto.trigger)),
                    )
                    .when(!enabled, |d| d.child(tag("Paused".into(), p.fg_secondary)))
                    .when(auto.unread_runs > 0, |d| {
                        d.child(tag(
                            if auto.unread_runs == 1 {
                                "1 unread".into()
                            } else {
                                format!("{} unread", auto.unread_runs)
                            },
                            p.accent,
                        ))
                    }),
            )
            .child(div().text_size(metrics::fs_small()).text_color(p.fg).line_clamp(2).child(auto.prompt.text.clone()))
            .when_some(auto.paused_reason.clone(), |d, r| {
                d.child(div().text_size(metrics::fs_small()).text_color(p.warning).child(r))
            })
            .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(meta.join(" \u{b7} ")))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        Button::new(SharedString::from(format!("agent-automation-run-{id}")))
                            .debug_selector({
                                let id = id.clone();
                                move || format!("agent-automation-run-{id}")
                            })
                            .small()
                            .label("Run Now")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| this.automation_run_now(&run, cx))),
                    )
                    .child(
                        action(
                            format!("agent-automation-toggle-{id}"),
                            if enabled { "Pause Schedule" } else { "Resume Schedule" },
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.automation_set_enabled(&toggle, !enabled, cx)),
                        ),
                    )
                    .child(action(format!("agent-automation-edit-{id}"), "Edit\u{2026}").on_click(cx.listener(
                        move |this, _, window, cx| this.automation_open_form(Some(edit.clone()), "", "", window, cx),
                    )))
                    .child(
                        action(format!("agent-automation-export-{id}"), "Export\u{2026}")
                            .on_click(cx.listener(move |this, _, _, cx| this.automation_export(&export, cx))),
                    )
                    .child(
                        action(format!("agent-automation-delete-{id}"), "Delete\u{2026}").on_click(
                            cx.listener(move |this, _, window, cx| this.automation_delete(&delete, window, cx)),
                        ),
                    ),
            )
            .into_any_element()
    }

    fn automation_run_row(&self, run: &AutomationRun, page: &AutomationsPage, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let id = run.id.clone();
        let status_color = match run.status {
            AutomationRunStatus::Failed => p.danger,
            AutomationRunStatus::NeedsInput => p.warning,
            AutomationRunStatus::Running => p.accent,
            AutomationRunStatus::Completed => p.success,
            AutomationRunStatus::Cancelled => p.fg_muted,
        };
        let mut meta = vec![
            crate::vcs::difftab::stamp(run.started_ms),
            match &run.origin {
                AutomationRunOrigin::Manual => "Manual run".to_owned(),
                AutomationRunOrigin::Scheduled { .. } => "Scheduled run".to_owned(),
            },
        ];
        if let Some(branch) = &run.branch {
            meta.push(branch.clone());
        }
        if run.added > 0 || run.removed > 0 {
            meta.push(format!("+{} -{}", run.added, run.removed));
        }
        if run.worktree_cleaned {
            meta.push("Zero-diff worktree cleaned".into());
        }
        let catch_up = matches!(run.origin, AutomationRunOrigin::Scheduled { catch_up: true, .. });
        let busy = page.busy.as_deref() == Some(id.as_str());
        let (read, open) = (id.clone(), run.clone());
        div()
            .debug_selector({
                let id = id.clone();
                move || format!("agent-automation-run-row-{id}")
            })
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded(metrics::control_radius())
            .border_1()
            .border_color(p.border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .flex_none()
                            .text_size(metrics::fs_small())
                            .text_color(status_color)
                            .child(status_label(run.status)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(p.fg_strong)
                            .child(format!("{} #{}", run.automation_name, run.run_number)),
                    )
                    .when(run.unread, |d| {
                        let dot = format!("agent-automation-unread-{id}");
                        d.child(div().debug_selector(move || dot).size(px(6.)).rounded_full().bg(p.accent))
                    })
                    .when(catch_up, |d| {
                        d.child(div().text_size(metrics::fs_tiny()).text_color(p.fg_secondary).child("Catch-up"))
                    }),
            )
            .when_some(run.error.clone(), |d, e| {
                d.child(div().text_size(metrics::fs_small()).text_color(p.danger).child(e))
            })
            .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(meta.join(" \u{b7} ")))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_1()
                    .when(run.task_id.is_some(), |d| {
                        d.child(
                            Button::new(SharedString::from(format!("agent-automation-open-{id}")))
                                .debug_selector({
                                    let id = id.clone();
                                    move || format!("agent-automation-open-{id}")
                                })
                                .small()
                                .label("Open Task")
                                .on_click(cx.listener(move |this, _, _, cx| this.automation_open_run(&open, cx))),
                        )
                    })
                    .when(run.unread, |d| {
                        d.child(
                            Button::new(SharedString::from(format!("agent-automation-read-{id}")))
                                .debug_selector({
                                    let id = id.clone();
                                    move || format!("agent-automation-read-{id}")
                                })
                                .small()
                                .ghost()
                                .label("Mark as Read")
                                .disabled(busy)
                                .on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.automation_mark_read(Some(read.clone()), cx)
                                    }),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{AutomationTrigger, describe, parse_time};
    use core::prelude::v1::test;

    #[test]
    fn schedules_describe_themselves() {
        assert_eq!(parse_time("9:05"), Some((9, 5)));
        assert_eq!(parse_time("24:00"), None);
        let weekly = AutomationTrigger::Weekly { days: vec![1, 3], hour: 9, minute: 0, time_zone: "local".into() };
        assert_eq!(describe(&weekly), "Mon, Wed \u{b7} 09:00");
        assert_eq!(describe(&AutomationTrigger::Hourly { minute: 5, time_zone: "local".into() }), ":05 every hour");
        assert_eq!(describe(&AutomationTrigger::Manual), "Manual only");
    }
}
