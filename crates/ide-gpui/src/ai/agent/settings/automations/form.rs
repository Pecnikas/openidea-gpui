//! The form that adds or edits an automation.

use super::*;

/// The kinds of schedule New Automation… offers, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduleKind {
    Manual,
    Hourly,
    Daily,
    Weekdays,
    Weekly,
    Cron,
    OneShot,
}

pub const SCHEDULES: [(ScheduleKind, &str, &str); 7] = [
    (ScheduleKind::Weekdays, "weekdays", "Weekdays"),
    (ScheduleKind::Daily, "daily", "Daily"),
    (ScheduleKind::Weekly, "weekly", "Weekly"),
    (ScheduleKind::Hourly, "hourly", "Hourly"),
    (ScheduleKind::Cron, "cron", "Cron"),
    (ScheduleKind::OneShot, "once", "Once"),
    (ScheduleKind::Manual, "manual", "Manual only"),
];

/// Where a run works: the project's checkout, a fresh worktree, or no project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceKind {
    Local,
    Worktree,
    ChatOnly,
}

pub const PERMISSIONS: [(AutomationPermissionMode, &str, &str, &str); 3] = [
    (
        AutomationPermissionMode::Assisted,
        "assisted",
        "Accept edits",
        "Edit workspace files without asking; ask before commands",
    ),
    (AutomationPermissionMode::AllowAll, "allow-all", "Allow all", "Capped by your interactive approval setting"),
    (AutomationPermissionMode::Default, "ask", "Ask for approval", "Ask before edits and commands"),
];

pub(super) const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// New Automation… / Edit….
pub struct AutomationForm {
    /// The automation edited; `None` for a new one.
    pub editing: Option<String>,
    pub name: Entity<InputState>,
    pub prompt: Entity<TextareaState>,
    pub provider: Option<String>,
    /// What `provider` offers; `None` while it is read.
    pub catalog: Option<AgentModelCatalog>,
    /// The settings chosen for the runs, by option; the others are the agent's defaults.
    pub config: BTreeMap<String, String>,
    pub schedule: ScheduleKind,
    /// `HH:MM` for daily, weekday and weekly schedules.
    pub time: Entity<InputState>,
    /// The minute past the hour of an hourly schedule.
    pub minute: Entity<InputState>,
    pub days: BTreeSet<u8>,
    pub cron: Entity<InputState>,
    pub time_zone: Entity<InputState>,
    /// `YYYY-MM-DD HH:MM` of a one-shot schedule, local time.
    pub run_at: Entity<InputState>,
    pub workspace: WorkspaceKind,
    pub continuity: AutomationContinuity,
    pub permissions: AutomationPermissionMode,
    /// Whether a run may set when the next one starts and what it is asked.
    pub allow_agent_schedule: bool,
    pub enabled: bool,
    /// The schedule's next runs, or why it is invalid.
    pub upcoming: Option<Result<Vec<f64>, String>>,
    pub saving: bool,
    pub error: Option<String>,
    _inputs: Vec<Subscription>,
}

/// The settings New Automation… offers for the chosen model: its own effort and context levels in place of those of
/// the agent's default model. Approval settings are the form's Unattended permissions.
pub fn form_options(catalog: &AgentModelCatalog, config: &BTreeMap<String, String>) -> Vec<AgentConfigOption> {
    let is = |o: &AgentConfigOption, category: &str| o.category.as_deref() == Some(category);
    let model = catalog.config.iter().find(|o| is(o, "model"));
    let chosen = model.and_then(|o| config.get(&o.id).or(o.current.as_ref()));
    let levels = chosen.and_then(|m| catalog.thought_levels.get(m));
    let changed = model.is_some_and(|o| chosen != o.current.as_ref());
    let approval = |o: &AgentConfigOption| ["mode", "permissions", "approval"].iter().any(|c| is(o, c));
    let mut out: Vec<AgentConfigOption> = catalog
        .config
        .iter()
        .filter(|o| is(o, "model") || (levels.is_none() && !(changed && is(o, "thought_level"))))
        .chain(levels.into_iter().flatten())
        .filter(|o| !approval(o) && !o.values.is_empty())
        .cloned()
        .collect();
    for option in &mut out {
        if let Some(value) = config.get(&option.id)
            && (is(option, "model") || option.values.iter().any(|v| v.value == *value))
        {
            option.current = Some(value.clone());
        }
    }
    out
}

/// The choices of `config` the settings in `options` still offer.
pub fn kept_choices(options: &[AgentConfigOption], config: &BTreeMap<String, String>) -> Vec<AgentConfigChoice> {
    options
        .iter()
        .filter_map(|o| {
            let value = config.get(&o.id)?;
            let known = o.category.as_deref() == Some("model") || o.values.iter().any(|v| v.value == *value);
            known.then(|| AgentConfigChoice { id: o.id.clone(), value: value.clone() })
        })
        .collect()
}

/// `HH:MM`.
pub fn parse_time(text: &str) -> Option<(u8, u8)> {
    let (h, m) = text.trim().split_once(':')?;
    let (h, m): (u8, u8) = (h.trim().parse().ok()?, m.trim().parse().ok()?);
    (h < 24 && m < 60).then_some((h, m))
}

/// `YYYY-MM-DD HH:MM` in the local zone, as milliseconds.
pub fn parse_local(text: &str) -> Option<f64> {
    let at = jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M", text.trim()).ok()?;
    let zoned = at.to_zoned(jiff::tz::TimeZone::system()).ok()?;
    Some(zoned.timestamp().as_millisecond() as f64)
}

/// The schedule the form describes, or what is wrong with it.
pub fn form_trigger(form: &AutomationForm, cx: &App) -> Result<AutomationTrigger, String> {
    let value = |input: &Entity<InputState>| input.read(cx).value().to_string();
    let time_zone = {
        let tz = value(&form.time_zone).trim().to_owned();
        if tz.is_empty() { "local".to_owned() } else { tz }
    };
    let time = || parse_time(&value(&form.time)).ok_or_else(|| "Enter the time as HH:MM".to_owned());
    Ok(match form.schedule {
        ScheduleKind::Manual => AutomationTrigger::Manual,
        ScheduleKind::Hourly => {
            let minute: u8 = value(&form.minute)
                .trim()
                .parse()
                .ok()
                .filter(|m| *m < 60)
                .ok_or_else(|| "Enter a minute from 0 to 59".to_owned())?;
            AutomationTrigger::Hourly { minute, time_zone }
        }
        ScheduleKind::Daily => {
            let (hour, minute) = time()?;
            AutomationTrigger::Daily { hour, minute, time_zone }
        }
        ScheduleKind::Weekdays => {
            let (hour, minute) = time()?;
            AutomationTrigger::Weekdays { hour, minute, time_zone }
        }
        ScheduleKind::Weekly => {
            let (hour, minute) = time()?;
            if form.days.is_empty() {
                return Err("Choose at least one day".into());
            }
            AutomationTrigger::Weekly { days: form.days.iter().copied().collect(), hour, minute, time_zone }
        }
        ScheduleKind::Cron => {
            let expression = value(&form.cron).trim().to_owned();
            if expression.is_empty() {
                return Err("Enter a cron expression".into());
            }
            AutomationTrigger::Cron { expression, time_zone }
        }
        ScheduleKind::OneShot => {
            let run_at_ms = parse_local(&value(&form.run_at))
                .ok_or_else(|| "Enter the date and time as YYYY-MM-DD HH:MM".to_owned())?;
            AutomationTrigger::OneShot { run_at_ms }
        }
    })
}

/// A click handler that changes the open form with `f`.
fn form_setter(
    f: fn(&mut AutomationForm),
    panel: WeakEntity<AgentPanel>,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) {
    move |_, _, cx| {
        panel
            .update(cx, |this, cx| {
                if let Some(form) = this.automation_form() {
                    f(form);
                }
                cx.notify();
            })
            .ok();
    }
}

impl AgentPanel {
    /// Opens New Automation…, or Edit… for `editing`, with a name and prompt to start from.
    pub fn automation_open_form(
        &mut self,
        editing: Option<String>,
        name: &str,
        prompt: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = editing.as_deref().and_then(|id| self.automation(id)).cloned();
        let text = |cx: &mut Context<Self>, window: &mut Window, value: String, placeholder: &'static str| {
            cx.new(|cx| {
                let mut state = InputState::new(window, cx).placeholder(placeholder);
                state.set_value(value, window, cx);
                state
            })
        };
        let (mut schedule, mut hm, mut minute, mut days, mut cron, mut tz, mut run_at) = (
            ScheduleKind::Weekdays,
            "09:00".to_owned(),
            "0".to_owned(),
            BTreeSet::from([1u8]),
            "0 9 * * MON-FRI".to_owned(),
            "local".to_owned(),
            String::new(),
        );
        let next_hour = jiff::Zoned::now().checked_add(jiff::Span::new().hours(1)).ok();
        if let Some(at) = next_hour {
            run_at = at.strftime("%Y-%m-%d %H:00").to_string();
        }
        if let Some(auto) = &existing {
            match &auto.trigger {
                AutomationTrigger::Manual => schedule = ScheduleKind::Manual,
                AutomationTrigger::Hourly { minute: m, time_zone } => {
                    (schedule, minute, tz) = (ScheduleKind::Hourly, m.to_string(), time_zone.clone())
                }
                AutomationTrigger::Daily { hour, minute: m, time_zone } => {
                    (schedule, hm, tz) = (ScheduleKind::Daily, format!("{hour:02}:{m:02}"), time_zone.clone())
                }
                AutomationTrigger::Weekdays { hour, minute: m, time_zone } => {
                    (schedule, hm, tz) = (ScheduleKind::Weekdays, format!("{hour:02}:{m:02}"), time_zone.clone())
                }
                AutomationTrigger::Weekly { days: d, hour, minute: m, time_zone } => {
                    (schedule, hm, tz) = (ScheduleKind::Weekly, format!("{hour:02}:{m:02}"), time_zone.clone());
                    days = d.iter().map(|d| d % 7).collect();
                }
                AutomationTrigger::Cron { expression, time_zone } => {
                    (schedule, cron, tz) = (ScheduleKind::Cron, expression.clone(), time_zone.clone())
                }
                AutomationTrigger::OneShot { run_at_ms } => {
                    (schedule, run_at) = (ScheduleKind::OneShot, crate::vcs::difftab::stamp(*run_at_ms))
                }
            }
        }
        let name_input = text(
            cx,
            window,
            existing.as_ref().map_or_else(|| name.to_owned(), |a| a.name.clone()),
            "Morning PR & CI Triage",
        );
        let prompt_text = existing.as_ref().map_or_else(|| prompt.to_owned(), |a| a.prompt.text.clone());
        let prompt_input = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx)
                .auto_grow(4, 12)
                .placeholder("Describe what the agent should inspect, verify, or report on each run\u{2026}");
            state.set_value(prompt_text, window, cx);
            state
        });
        let time = text(cx, window, hm, "09:00");
        let minute = text(cx, window, minute, "0");
        let cron = text(cx, window, cron, "0 9 * * MON-FRI");
        let time_zone = text(cx, window, tz, "local");
        let run_at = text(cx, window, run_at, "YYYY-MM-DD HH:MM");
        let inputs = [&time, &minute, &cron, &time_zone, &run_at]
            .into_iter()
            .map(|input| {
                cx.subscribe(input, |this, _, e: &InputEvent, cx| {
                    if matches!(e, InputEvent::Change) {
                        this.automation_upcoming(cx);
                    }
                })
            })
            .collect();
        let workspace = match existing.as_ref().map(|a| &a.workspace) {
            Some(AutomationWorkspace::ChatOnly) => WorkspaceKind::ChatOnly,
            Some(AutomationWorkspace::Project { isolation: Isolation::Local, .. }) => WorkspaceKind::Local,
            _ => WorkspaceKind::Worktree,
        };
        let form = AutomationForm {
            editing,
            name: name_input,
            prompt: prompt_input,
            provider: existing.as_ref().map(|a| a.provider.clone()).or_else(|| self.provider.clone()),
            catalog: None,
            config: existing.iter().flat_map(|a| &a.config).map(|c| (c.id.clone(), c.value.clone())).collect(),
            schedule,
            time,
            minute,
            days,
            cron,
            time_zone,
            run_at,
            workspace,
            continuity: existing.as_ref().map_or(AutomationContinuity::NewTask, |a| a.continuity),
            permissions: existing.as_ref().map_or(AutomationPermissionMode::Assisted, |a| a.permissions),
            allow_agent_schedule: existing.as_ref().is_some_and(|a| a.allow_agent_schedule),
            enabled: existing.as_ref().is_none_or(|a| a.enabled),
            upcoming: None,
            saving: false,
            error: None,
            _inputs: inputs,
        };
        if self.automations_page.is_none() {
            self.toggle_automations(window, cx);
        }
        if let Some(page) = self.automations_page.as_mut() {
            page.form = Some(form);
        }
        // `/automate` and Save as Automation… come from a task: the form takes its place.
        self.select(None, cx);
        self.automation_upcoming(cx);
        self.automation_load_catalog(cx);
        cx.notify();
    }

    /// Reads the models and settings of the form's agent.
    fn automation_load_catalog(&mut self, cx: &mut Context<Self>) {
        let Some(provider) = self.automation_form().and_then(|f| f.provider.clone()) else { return };
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_refresh_models(&host, &w, provider, false, None).await
        });
        cx.spawn(async move |this, cx| {
            let Ok(catalog) = call.await else { return };
            this.update(cx, |this, cx| this.automation_catalog_answered(&catalog, cx)).ok();
        })
        .detach();
    }

    /// The answer to the form's own question. The event with the finished settings can overtake it, and it would
    /// undo that.
    pub fn automation_catalog_answered(&mut self, catalog: &AgentModelCatalog, cx: &mut Context<Self>) {
        let known = |c: &AgentModelCatalog| c.provider == catalog.provider;
        if !self.automation_form().is_some_and(|f| f.catalog.as_ref().is_some_and(known)) {
            self.automation_catalog(catalog, cx);
        }
    }

    /// The settings of an agent were read: the form takes those of its own.
    pub(in crate::ai::agent) fn automation_catalog(&mut self, catalog: &AgentModelCatalog, cx: &mut Context<Self>) {
        if let Some(form) = self.automation_form()
            && form.provider.as_ref() == Some(&catalog.provider)
        {
            form.catalog = Some(catalog.clone());
            cx.notify();
        }
    }

    /// Sets `option` of the form's agent to `value`, or back to the agent's default.
    pub fn automation_choose_config(&mut self, option: &str, value: Option<String>, cx: &mut Context<Self>) {
        if let Some(form) = self.automation_form() {
            match value {
                Some(value) => form.config.insert(option.to_owned(), value),
                None => form.config.remove(option),
            };
        }
        cx.notify();
    }

    fn automation_form(&mut self) -> Option<&mut AutomationForm> {
        self.automations_page.as_mut()?.form.as_mut()
    }

    /// Reads the next runs of the form's schedule.
    fn automation_upcoming(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.automations_page.as_ref().and_then(|p| p.form.as_ref()) else { return };
        let trigger = match form_trigger(form, cx) {
            Ok(AutomationTrigger::Manual) => {
                if let Some(form) = self.automation_form() {
                    form.upcoming = Some(Ok(Vec::new()));
                }
                cx.notify();
                return;
            }
            Ok(trigger) => trigger,
            Err(e) => {
                if let Some(form) = self.automation_form() {
                    form.upcoming = Some(Err(e));
                }
                cx.notify();
                return;
            }
        };
        let call = self.backend.call(cx, move |host, _| async move {
            ops::agent::agent_automation_preview_schedule(&host, trigger, Some(3)).await
        });
        cx.spawn(async move |this, cx| {
            let result = call.await.map_err(|e| e.message);
            this.update(cx, |this, cx| {
                if let Some(form) = this.automation_form() {
                    form.upcoming = Some(result);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn automation_save(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.automations_page.as_ref().and_then(|p| p.form.as_ref()) else { return };
        let name = form.name.read(cx).value().trim().to_owned();
        let prompt = form.prompt.read(cx).value().trim().to_owned();
        let check = if name.is_empty() {
            Err("Enter a name for the automation.".to_owned())
        } else if prompt.is_empty() {
            Err("Enter instructions for the agent.".to_owned())
        } else if form.provider.is_none() {
            Err("Choose an agent.".to_owned())
        } else {
            form_trigger(form, cx)
        };
        let trigger = match check {
            Ok(trigger) => trigger,
            Err(e) => {
                if let Some(form) = self.automation_form() {
                    form.error = Some(e);
                }
                cx.notify();
                return;
            }
        };
        let (workspace_kind, editing) = (form.workspace, form.editing.clone());
        // Until the agent's settings are read, the saved choices stay as they are.
        let config = match &form.catalog {
            Some(catalog) if !catalog.config.is_empty() => {
                kept_choices(&form_options(catalog, &form.config), &form.config)
            }
            _ => form.config.iter().map(|(id, v)| AgentConfigChoice { id: id.clone(), value: v.clone() }).collect(),
        };
        let existing = editing.as_deref().and_then(|id| self.automation(id)).cloned();
        let kept = existing.as_ref();
        let (base, auto_clean_worktree) = match kept.map(|a| &a.workspace) {
            Some(AutomationWorkspace::Project { base, auto_clean_worktree, .. }) => {
                (base.clone(), *auto_clean_worktree)
            }
            _ => (None, true),
        };
        let input = SaveAutomationInput {
            id: editing.clone(),
            name: name.clone(),
            enabled: form.enabled,
            prompt: AgentPrompt { text: prompt, ..Default::default() },
            workspace: AutomationWorkspace::ChatOnly,
            continuity: form.continuity,
            provider: form.provider.clone().unwrap_or_default(),
            config,
            permissions: form.permissions,
            mcp_overrides: kept.map(|a| a.mcp_overrides.clone()).unwrap_or_default(),
            skill_overrides: kept.map(|a| a.skill_overrides.clone()).unwrap_or_default(),
            memory_overrides: kept.and_then(|a| a.memory_overrides.clone()),
            trigger,
            allow_agent_schedule: form.allow_agent_schedule,
            clear_override: false,
            misfire_policy: kept.and_then(|a| a.misfire_policy),
            disable_after_ms: kept.and_then(|a| a.disable_after_ms),
            max_runs: kept.and_then(|a| a.max_runs),
        };
        if let Some(form) = self.automation_form() {
            form.saving = true;
            form.error = None;
        }
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            let mut input = input;
            if workspace_kind != WorkspaceKind::ChatOnly {
                let root = host.project_root(&w)?;
                let isolation =
                    if workspace_kind == WorkspaceKind::Worktree { Isolation::Worktree } else { Isolation::Local };
                input.workspace =
                    AutomationWorkspace::Project { root: IpcPath(root), isolation, base, auto_clean_worktree };
            }
            ops::agent::agent_automation_save(&host, &w, input).await
        });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                let Some(page) = this.automations_page.as_mut() else { return };
                match result {
                    Ok(auto) => {
                        page.form = None;
                        page.tab = AutomationsTab::Schedules;
                        page.notice = Some((
                            if editing.is_some() {
                                format!("Saved {}.", auto.name)
                            } else {
                                format!("Created {}.", auto.name)
                            },
                            false,
                        ));
                        this.load_automations(cx);
                    }
                    Err(e) => {
                        if let Some(form) = page.form.as_mut() {
                            form.saving = false;
                            form.error = Some(e.message);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn automation_form_view(
        &self,
        form: &AutomationForm,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *theme::palette(cx);
        let label = |text: &'static str| div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(text);
        let choice = |id: String, text: String, on: bool| {
            Button::new(SharedString::from(id.clone()))
                .debug_selector(move || id)
                .small()
                .when(on, |b| b.primary())
                .when(!on, |b| b.ghost())
                .label(SharedString::from(text))
        };
        let row = || div().flex().flex_row().flex_wrap().items_center().gap_1();
        let weak = cx.weak_entity();
        let set = |f: fn(&mut AutomationForm), _: &mut Context<Self>| form_setter(f, weak.clone());
        let agents = row().children(
            self.providers.iter().filter(|pr| self.offers(&pr.id) || form.provider.as_ref() == Some(&pr.id)).map(
                |pr| {
                    let id = pr.id.clone();
                    choice(
                        format!("agent-automation-form-agent-{}", pr.id),
                        pr.name.clone(),
                        form.provider.as_deref() == Some(pr.id.as_str()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(form) = this.automation_form()
                            && form.provider.as_ref() != Some(&id)
                        {
                            form.provider = Some(id.clone());
                            form.catalog = None;
                            form.config.clear();
                            this.automation_load_catalog(cx);
                        }
                        cx.notify();
                    }))
                },
            ),
        );
        let options = form.catalog.as_ref().map(|c| form_options(c, &form.config)).unwrap_or_default();
        let settings = row().children(options.into_iter().map(|option| {
            let name = option
                .values
                .iter()
                .find(|v| Some(&v.value) == option.current.as_ref())
                .map(|v| v.name.clone())
                .or_else(|| option.current.clone())
                .unwrap_or_else(|| crate::app::locale::text("Agent default").to_string());
            let selector = format!("agent-automation-form-config-{}", option.id);
            let view = cx.entity();
            let set_default = form.config.contains_key(&option.id);
            Button::new(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .small()
                .outline()
                .dropdown_caret(true)
                .label(SharedString::from(format!("{}: {name}", option.name)))
                .dropdown_menu(move |menu: PopupMenu, _, _| {
                    let choices = std::iter::once((crate::app::locale::text("Agent default").to_string(), None))
                        .chain(option.values.iter().map(|v| (v.name.clone(), Some(v.value.clone()))));
                    choices.fold(menu.scrollable(true), |menu, (label, value)| {
                        let (view, id) = (view.clone(), option.id.clone());
                        let checked = match &value {
                            Some(value) => set_default && option.current.as_ref() == Some(value),
                            None => !set_default,
                        };
                        menu.item(PopupMenuItem::new(label).checked(checked).on_click(move |_, _, cx| {
                            view.update(cx, |this, cx| this.automation_choose_config(&id, value.clone(), cx))
                        }))
                    })
                })
        }));
        let schedules = row().children(SCHEDULES.iter().map(|&(kind, key, text)| {
            choice(format!("agent-automation-form-schedule-{key}"), text.into(), form.schedule == kind).on_click(
                cx.listener(move |this, _, _, cx| {
                    if let Some(form) = this.automation_form() {
                        form.schedule = kind;
                    }
                    this.automation_upcoming(cx);
                    cx.notify();
                }),
            )
        }));
        let field = |id: &'static str, input: &Entity<InputState>| {
            div().w(px(160.)).debug_selector(move || id.into()).child(Input::new(input).small())
        };
        let mut schedule_fields: Vec<AnyElement> = Vec::new();
        match form.schedule {
            ScheduleKind::Manual => {}
            ScheduleKind::Hourly => {
                schedule_fields.push(label("Minute past the hour (0\u{2013}59)").into_any_element());
                schedule_fields.push(field("agent-automation-form-minute", &form.minute).into_any_element());
            }
            ScheduleKind::Daily | ScheduleKind::Weekdays | ScheduleKind::Weekly => {
                schedule_fields.push(label("Run time").into_any_element());
                schedule_fields.push(field("agent-automation-form-time", &form.time).into_any_element());
                if form.schedule == ScheduleKind::Weekly {
                    schedule_fields.push(label("Days of week").into_any_element());
                    schedule_fields.push(
                        row()
                            .children(DAYS.iter().enumerate().map(|(i, day)| {
                                let d = i as u8;
                                choice(format!("agent-automation-form-day-{i}"), (*day).into(), form.days.contains(&d))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(form) = this.automation_form()
                                            && !form.days.remove(&d)
                                        {
                                            form.days.insert(d);
                                        }
                                        this.automation_upcoming(cx);
                                        cx.notify();
                                    }))
                            }))
                            .into_any_element(),
                    );
                }
            }
            ScheduleKind::Cron => {
                schedule_fields.push(label("Cron expression (5 fields)").into_any_element());
                schedule_fields.push(
                    div()
                        .debug_selector(|| "agent-automation-form-cron".into())
                        .child(Input::new(&form.cron).small())
                        .into_any_element(),
                );
            }
            ScheduleKind::OneShot => {
                schedule_fields.push(label("Run once at").into_any_element());
                schedule_fields.push(field("agent-automation-form-run-at", &form.run_at).into_any_element());
            }
        }
        if !matches!(form.schedule, ScheduleKind::Manual | ScheduleKind::OneShot) {
            schedule_fields.push(label("Time zone").into_any_element());
            schedule_fields.push(field("agent-automation-form-time-zone", &form.time_zone).into_any_element());
        }
        let upcoming: Option<AnyElement> = match (&form.upcoming, form.schedule) {
            (_, ScheduleKind::Manual) => Some(
                div()
                    .text_size(metrics::fs_small())
                    .text_color(p.fg_muted)
                    .child("Runs only when you press Run Now.")
                    .into_any_element(),
            ),
            (Some(Ok(times)), _) if times.is_empty() => Some(
                div()
                    .text_size(metrics::fs_small())
                    .text_color(p.warning)
                    .child("No future runs match this schedule.")
                    .into_any_element(),
            ),
            (Some(Ok(times)), _) => Some(
                div()
                    .debug_selector(|| "agent-automation-form-upcoming".into())
                    .text_size(metrics::fs_small())
                    .text_color(p.fg_muted)
                    .child(format!(
                        "Upcoming runs: {}",
                        times.iter().map(|t| crate::vcs::difftab::stamp(*t)).collect::<Vec<_>>().join(" \u{b7} ")
                    ))
                    .into_any_element(),
            ),
            (Some(Err(e)), _) => {
                Some(div().text_size(metrics::fs_small()).text_color(p.danger).child(e.clone()).into_any_element())
            }
            (None, _) => None,
        };
        let workspaces = row()
            .child(
                choice(
                    "agent-automation-form-worktree".into(),
                    "Isolated Git worktree".into(),
                    form.workspace == WorkspaceKind::Worktree,
                )
                .on_click(set(|f| f.workspace = WorkspaceKind::Worktree, cx)),
            )
            .child(
                choice(
                    "agent-automation-form-local".into(),
                    "Local checkout".into(),
                    form.workspace == WorkspaceKind::Local,
                )
                .on_click(set(|f| f.workspace = WorkspaceKind::Local, cx)),
            )
            .child(
                choice(
                    "agent-automation-form-chat".into(),
                    "No workspace (chat only)".into(),
                    form.workspace == WorkspaceKind::ChatOnly,
                )
                .on_click(set(|f| f.workspace = WorkspaceKind::ChatOnly, cx)),
            );
        let continuity = row()
            .child(
                choice(
                    "agent-automation-form-fresh".into(),
                    "Fresh session on each run".into(),
                    form.continuity == AutomationContinuity::NewTask,
                )
                .on_click(set(|f| f.continuity = AutomationContinuity::NewTask, cx)),
            )
            .child(
                choice(
                    "agent-automation-form-rolling".into(),
                    "Reuse rolling session".into(),
                    form.continuity == AutomationContinuity::SameTask,
                )
                .on_click(set(|f| f.continuity = AutomationContinuity::SameTask, cx)),
            );
        let permissions = row().children(PERMISSIONS.iter().map(|&(mode, key, text, tip)| {
            choice(format!("agent-automation-form-permissions-{key}"), text.into(), form.permissions == mode)
                .tooltip(tip)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(form) = this.automation_form() {
                        form.permissions = mode;
                    }
                    cx.notify();
                }))
        }));
        let panel = cx.entity();
        let enabled = div().debug_selector(|| "agent-automation-form-enabled".into()).child(
            Checkbox::new("agent-automation-form-enabled").checked(form.enabled).label("Active schedule").on_click(
                move |_, _, cx| {
                    panel.update(cx, |this, cx| {
                        if let Some(form) = this.automation_form() {
                            form.enabled = !form.enabled;
                        }
                        cx.notify();
                    })
                },
            ),
        );
        let panel = cx.entity();
        let self_schedule = div().debug_selector(|| "agent-automation-form-self-schedule".into()).child(
            Checkbox::new("agent-automation-form-self-schedule")
                .checked(form.allow_agent_schedule)
                .label(crate::app::locale::text("Let the agent schedule its next run"))
                .on_click(move |_, _, cx| {
                    panel.update(cx, |this, cx| {
                        if let Some(form) = this.automation_form() {
                            form.allow_agent_schedule = !form.allow_agent_schedule;
                        }
                        cx.notify();
                    })
                }),
        );
        let buttons = row()
            .child(
                Button::new("agent-automation-form-save")
                    .debug_selector(|| "agent-automation-form-save".into())
                    .small()
                    .primary()
                    .label(if form.editing.is_some() { "Save Changes" } else { "Create Automation" })
                    .disabled(form.saving)
                    .on_click(cx.listener(|this, _, _, cx| this.automation_save(cx))),
            )
            .child(
                Button::new("agent-automation-form-cancel")
                    .debug_selector(|| "agent-automation-form-cancel".into())
                    .small()
                    .ghost()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(page) = this.automations_page.as_mut() {
                            page.form = None;
                        }
                        cx.notify();
                    })),
            );
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("agent-automation-form")
                    .debug_selector(|| "agent-automation-form".into())
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .child(div().text_color(p.fg_strong).child(if form.editing.is_some() {
                        "Edit Automation"
                    } else {
                        "New Automation"
                    }))
                    .child(label("Name"))
                    .child(
                        div()
                            .debug_selector(|| "agent-automation-form-name".into())
                            .child(Input::new(&form.name).small()),
                    )
                    .child(label("Agent"))
                    .child(agents)
                    .child(settings)
                    .child(label("Prompt instructions"))
                    .child(
                        div()
                            .debug_selector(|| "agent-automation-form-prompt".into())
                            .child(Textarea::new(&form.prompt)),
                    )
                    .child(label("Schedule"))
                    .child(schedules)
                    .children(schedule_fields)
                    .children(upcoming)
                    .child(label("Workspace"))
                    .child(workspaces)
                    .child(label("Session continuity"))
                    .child(continuity)
                    .child(label("Unattended permissions"))
                    .child(permissions)
                    .child(enabled)
                    .child(self_schedule)
                    .when_some(form.error.clone(), |d, e| {
                        d.child(
                            div().debug_selector(|| "agent-automation-form-error".into()).text_color(p.danger).child(e),
                        )
                    }),
            )
            .child(div().flex_none().px_3().py_2().border_t_1().border_color(p.border).child(buttons))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_models_own_levels_replace_the_default_ones_and_stale_choices_are_dropped() {
        let option = |id: &str, category: &str, values: &[&str]| {
            serde_json::json!({
                "id": id, "name": id, "description": null, "category": category, "current": values[0], "via": "option",
                "values": values.iter().map(|v| serde_json::json!({"value": v, "name": v, "description": null})).collect::<Vec<_>>()
            })
        };
        let catalog: AgentModelCatalog = serde_json::from_value(serde_json::json!({
            "provider": "p",
            "config": [option("model", "model", &["a", "b", "c"]), option("mode", "mode", &["ask", "all"]),
                option("effort", "thought_level", &["low", "high"])],
            "thoughtLevels": {"b": [option("effort", "thought_level", &["low", "max"])]},
            "refreshing": false, "refreshedAtMs": null, "retryAtMs": null, "error": null
        }))
        .unwrap();
        let chosen = |model: &str, effort: &str| {
            BTreeMap::from([("model".to_owned(), model.to_owned()), ("effort".to_owned(), effort.to_owned())])
        };
        let ids = |config: &BTreeMap<String, String>| -> Vec<String> {
            form_options(&catalog, config).into_iter().map(|o| o.id).collect()
        };
        assert_eq!(ids(&BTreeMap::new()), ["model", "effort"], "the mode is set by Unattended permissions");
        let config = chosen("b", "max");
        let options = form_options(&catalog, &config);
        assert_eq!(options[1].current.as_deref(), Some("max"));
        assert_eq!(kept_choices(&options, &config).len(), 2);
        // `b` has no `high`, and the levels of `c` are not known: neither choice is saved.
        for config in [chosen("b", "high"), chosen("c", "high")] {
            let kept = kept_choices(&form_options(&catalog, &config), &config);
            assert_eq!(kept.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["model"]);
        }
    }
}
