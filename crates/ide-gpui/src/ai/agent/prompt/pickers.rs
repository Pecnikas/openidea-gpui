//! The menus below the composer: agent, settings of the session, skills and memory.

use crate::ai::agent::*;

/// Which list the header's picker shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picker {
    Providers,
    Skills,
    Memory,
    /// The values of setting `n` of [`AgentPanel::config_options`].
    Config(usize),
    /// The branch a worktree task starts from.
    Branch,
    /// The MCP servers of the session.
    Mcp,
    /// Send the draft later, or repeat it.
    Schedule,
}

impl AgentPanel {
    /// Opens (or closes) a picker, reading its list.
    pub fn toggle_picker(&mut self, picker: Picker, cx: &mut Context<Self>) {
        if self.picker == Some(picker) {
            self.picker = None;
            cx.notify();
            return;
        }
        self.picker = Some(picker);
        match picker {
            Picker::Providers => self.load_providers(cx),
            Picker::Config(_) | Picker::Branch => {}
            Picker::Mcp => self.load_mcp(cx),
            Picker::Schedule => {}
            Picker::Skills => self.load_skills(cx),
            Picker::Memory => self.load_memory_page(cx),
        }
        cx.notify();
    }

    /// Turns a skill off for the session, or back on in the mode its settings give it.
    pub fn toggle_skill(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(state) = self.skills.iter().flatten().find(|s| s.skill.name == name).cloned() else { return };
        let current = self.skill_overrides();
        let (mode, _, locked) = skills::session_mode(&state, &current);
        if locked {
            return;
        }
        let overrides = skills::next_skill_overrides(&current, name, state.mode, mode == AgentSkillMode::Off);
        self.set_skill_overrides(overrides, cx);
    }

    /// Leaves a memory entry out of the session, or puts it back.
    pub fn toggle_memory(&mut self, id: &str, cx: &mut Context<Self>) {
        let base = self.memory.iter().flat_map(|m| &m.entries).find(|e| e.entry.id == id).map(|e| e.mode);
        let mut overrides = self.memory_overrides();
        let now = overrides.entries.get(id).copied().or(base).unwrap_or_default();
        let next = if now == AgentMemoryMode::Off { AgentMemoryMode::Auto } else { AgentMemoryMode::Off };
        overrides.entries.insert(id.to_owned(), next);
        self.set_overrides(overrides::Overrides::Memory(overrides), cx);
    }

    pub(in crate::ai::agent) fn picker_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = *theme::palette(cx);
        let row = |id: String, label: String, detail: String, on: bool| {
            let selector = id.clone();
            div()
                .id(SharedString::from(id))
                .debug_selector(move || selector)
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .hover(|d| d.bg(p.hover))
                .child(div().w(px(14.)).flex_none().child(if on { "\u{2713}" } else { "" }))
                .child(div().flex_1().min_w_0().truncate().text_color(p.fg).child(label))
                .child(div().flex_none().text_size(metrics::fs_small()).text_color(p.fg_muted).child(detail))
        };
        match self.picker {
            Some(Picker::Providers) => self
                .providers
                .iter()
                .filter(|p| self.offers(&p.id))
                .map(|provider| {
                    let id = provider.id.clone();
                    let detail = if provider.installed { "" } else { "not installed" };
                    row(
                        format!("agent-provider-{}", provider.id),
                        provider.name.clone(),
                        detail.into(),
                        self.provider.as_deref() == Some(&provider.id),
                    )
                    .when(provider.installed, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            if this.import.is_some() {
                                this.load_history(Some(id.clone()), cx);
                            }
                            this.picker = None;
                            this.choose_provider(&id, cx);
                        }))
                    })
                    .when(!provider.installed, |d| d.opacity(0.5))
                    .into_any_element()
                })
                .collect(),
            Some(Picker::Skills) => match &self.skills {
                None => vec![div().px_2().text_color(p.fg_muted).child("Loading\u{2026}").into_any_element()],
                Some(skills) if skills.is_empty() => {
                    vec![div().px_2().text_color(p.fg_muted).child("No skills found").into_any_element()]
                }
                Some(skills) => {
                    let overrides = self.skill_overrides();
                    let mut rows = Vec::new();
                    for &(source, label, paths) in &skills::GROUPS {
                        let items: Vec<&AgentSkillState> = skills.iter().filter(|s| s.skill.source == source).collect();
                        if items.is_empty() {
                            continue;
                        }
                        rows.push(
                            div()
                                .px_2()
                                .pt_1()
                                .text_size(metrics::fs_small())
                                .text_color(p.fg_muted)
                                .child(label)
                                .id(SharedString::from(format!("agent-skill-group-{label}-{paths}")))
                                .tooltip(theme::tooltip(paths.to_owned()))
                                .into_any_element(),
                        );
                        rows.extend(items.into_iter().map(|s| {
                            let (mode, overridden, locked) = skills::session_mode(s, &overrides);
                            let name = s.skill.name.clone();
                            let mut detail = match mode {
                                AgentSkillMode::Auto => "Auto",
                                AgentSkillMode::SlashOnly => "/Slash",
                                AgentSkillMode::Off => "",
                            }
                            .to_owned();
                            if overridden {
                                detail =
                                    if detail.is_empty() { "Session".into() } else { format!("{detail} · Session") };
                            }
                            if locked {
                                detail = "Untrusted".into();
                            }
                            row(format!("agent-skill-{name}"), name.clone(), detail, mode != AgentSkillMode::Off)
                                .when(locked, |d| d.opacity(0.5))
                                .when(!locked, |d| {
                                    d.on_click(cx.listener(move |this, _, _, cx| this.toggle_skill(&name, cx)))
                                })
                                .into_any_element()
                        }));
                    }
                    if !overrides.is_empty() {
                        rows.push(
                            row("agent-skill-reset".into(), "Reset to Settings".into(), String::new(), false)
                                .on_click(cx.listener(|this, _, _, cx| this.set_skill_overrides(BTreeMap::new(), cx)))
                                .into_any_element(),
                        );
                    }
                    rows.push(
                        row("agent-skill-settings".into(), "Skills\u{2026}".into(), String::new(), false)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.picker = None;
                                this.open_settings(mcp::SettingsTab::Skills, window, cx);
                            }))
                            .into_any_element(),
                    );
                    rows
                }
            },
            Some(Picker::Memory) => match &self.memory {
                None => vec![div().px_2().text_color(p.fg_muted).child("Loading\u{2026}").into_any_element()],
                Some(m) if m.entries.is_empty() => {
                    vec![
                        div().px_2().text_color(p.fg_muted).child("No memory or instructions found").into_any_element(),
                    ]
                }
                Some(m) => {
                    let overrides = self.memory_overrides();
                    m.entries
                        .iter()
                        .map(|e| {
                            let mode = overrides.entries.get(&e.entry.id).copied().unwrap_or(e.mode);
                            let id = e.entry.id.clone();
                            let detail = match mode {
                                AgentMemoryMode::Auto => "Auto",
                                AgentMemoryMode::Always => "Always",
                                AgentMemoryMode::Off => "Off",
                            };
                            row(
                                format!("agent-memory-{}", e.entry.title),
                                e.entry.title.clone(),
                                detail.into(),
                                mode != AgentMemoryMode::Off,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_memory(&id, cx)))
                            .into_any_element()
                        })
                        .chain(std::iter::once(
                            row("agent-memory-settings".into(), "Memory\u{2026}".into(), String::new(), false)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.picker = None;
                                    this.open_settings(mcp::SettingsTab::Memory, window, cx);
                                }))
                                .into_any_element(),
                        ))
                        .collect()
                }
            },
            Some(Picker::Config(n)) => match self.config_options().get(n) {
                None => Vec::new(),
                Some(option) if self.takes_typed_model() => {
                    let kept = self.typed_models().unwrap_or_default();
                    let (found, typed) = typed::matches(&option.values, &self.model_query(cx));
                    let mut rows: Vec<AnyElement> =
                        found
                            .into_iter()
                            .map(|v| {
                                let (id, value) = (option.id.clone(), v.value.clone());
                                let current = option.current.as_deref() == Some(v.value.as_str());
                                let removable = !current && kept.contains(&v.value);
                                let forget = v.value.clone();
                                row(
                                    format!("agent-config-value-{}", v.value),
                                    v.name.clone(),
                                    v.description.clone().unwrap_or_default(),
                                    current,
                                )
                                .when(removable, |d| {
                                    let selector = format!("agent-model-remove-{forget}");
                                    d.child(
                                        Button::new(SharedString::from(selector.clone()))
                                            .debug_selector(move || selector)
                                            .xsmall()
                                            .ghost()
                                            .child(crate::ui::icons::icon("close", metrics::fs_small(), cx))
                                            .tooltip("Remove model")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.forget_model(&forget, cx)
                                            })),
                                    )
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.choose_model(&id, value.clone(), window, cx)
                                }))
                                .into_any_element()
                            })
                            .collect();
                    if let Some(typed) = typed {
                        let id = option.id.clone();
                        let label = crate::app::locale::message("Use \"{id}\"", "id", &typed);
                        rows.push(
                            row("agent-model-use".into(), label, String::new(), false)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.choose_model(&id, typed.clone(), window, cx)
                                }))
                                .into_any_element(),
                        );
                    } else if rows.is_empty() {
                        rows.push(
                            div()
                                .px_2()
                                .text_color(p.fg_muted)
                                .child("No models reported by this agent.")
                                .into_any_element(),
                        );
                    }
                    rows
                }
                Some(option) => option
                    .values
                    .iter()
                    .map(|v| {
                        let (id, value) = (option.id.clone(), v.value.clone());
                        row(
                            format!("agent-config-value-{}", v.value),
                            v.name.clone(),
                            v.description.clone().unwrap_or_default(),
                            option.current.as_deref() == Some(v.value.as_str()),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.choose_config(&id, value.clone(), cx)))
                        .into_any_element()
                    })
                    .collect(),
            },
            Some(Picker::Mcp) => self.mcp_picker_rows(cx),
            Some(Picker::Schedule) => self.schedule_picker_rows(cx),
            Some(Picker::Branch) => {
                let current = self.base.clone().or_else(|| self.branches.as_ref().and_then(|b| b.first().cloned()));
                self.branches
                    .iter()
                    .flatten()
                    .map(|b| {
                        let name = b.clone();
                        row(format!("agent-branch-{b}"), b.clone(), String::new(), current.as_ref() == Some(b))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.base = Some(name.clone());
                                this.picker = None;
                                cx.notify();
                            }))
                            .into_any_element()
                    })
                    .collect()
            }
            None => Vec::new(),
        }
    }
}
