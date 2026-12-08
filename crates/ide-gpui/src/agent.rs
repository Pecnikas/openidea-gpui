//! The Agent tool window (`features/agents`): the project's agent tasks, the conversation of the selected one as it
//! streams (replies, thoughts, tool calls, plans, permission requests), and a composer with file references, images,
//! and the session's skills and memory.

use crate::backend::Backend;
use crate::theme::{self, metrics};
use base64::Engine as _;
use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::{
    AgentEntry, AgentEvent, AgentImage, AgentMemoryCatalog, AgentMemoryOverrides, AgentPermissionOption, AgentPrompt,
    AgentProvider, AgentSkillState, AgentStatus, AgentTask, AgentToolStatus, Isolation, NewAgentTask,
};
use ide_core::IpcPath;
use ide_core::settings::{AgentMemoryMode, AgentSkillMode};
use ide_host::ops;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

actions!(agent, [ShowAgent, SendPrompt]);

/// Image types the composer attaches as images rather than as file references.
const IMAGE_TYPES: &[(&str, &str)] = &[
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
];

/// Longest tool output shown under a tool call.
const MAX_TOOL_OUTPUT: usize = 4000;

/// How a status reads in the task list (`statusLabel`).
pub fn status_label(task: &AgentTask) -> &'static str {
    if task.interrupted.is_some() {
        return "Interrupted";
    }
    match task.status {
        AgentStatus::Starting => "Starting",
        AgentStatus::Running => "Running",
        AgentStatus::NeedsInput => "Needs input",
        AgentStatus::Ready => "Ready",
        AgentStatus::Failed => "Failed",
        AgentStatus::Limited => "Usage limit",
        AgentStatus::Archived => "Archived",
    }
}

fn busy(task: &AgentTask) -> bool {
    matches!(task.status, AgentStatus::Starting | AgentStatus::Running | AgentStatus::NeedsInput)
}

/// `shown` with `text`, which follows its first `from` UTF-16 units, added; `None` when `shown` is too short to take
/// it (the conversation is read again).
pub fn grown(shown: &str, from: u32, text: &str) -> Option<String> {
    let have = shown.encode_utf16().count();
    let (from, len) = (from as usize, text.encode_utf16().count());
    if have < from {
        return None;
    }
    if have >= from + len {
        return Some(shown.to_owned());
    }
    let skip = have - from;
    let tail: Vec<u16> = text.encode_utf16().skip(skip).collect();
    Some(format!("{shown}{}", String::from_utf16_lossy(&tail)))
}

/// `entries` with `text` appended to the message (or tool output) at `index`; `false` when it can't take it.
pub fn append(entries: &mut [AgentEntry], index: u32, from: u32, text: &str) -> bool {
    match entries.get_mut(index as usize) {
        Some(AgentEntry::Agent { text: shown } | AgentEntry::Thought { text: shown, .. }) => {
            grown(shown, from, text).map(|t| *shown = t).is_some()
        }
        Some(AgentEntry::Tool { output, .. }) => {
            grown(output.as_deref().unwrap_or_default(), from, text).map(|t| *output = Some(t)).is_some()
        }
        _ => false,
    }
}

/// The image at `path`, when its extension is one the composer sends as an image.
pub fn image_of(path: &std::path::Path) -> Option<std::io::Result<AgentImage>> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let mime = IMAGE_TYPES.iter().find(|(e, _)| *e == ext)?.1;
    Some(std::fs::read(path).map(|bytes| AgentImage {
        mime_type: mime.into(),
        data: base64::engine::general_purpose::STANDARD.encode(bytes),
        name: path.file_name().map(|n| n.to_string_lossy().into_owned()),
        inline_number: None,
    }))
}

/// Which list the header's picker shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picker {
    Providers,
    Skills,
    Memory,
}

pub struct AgentPanel {
    backend: Backend,
    /// Newest first.
    pub tasks: Vec<AgentTask>,
    pub providers: Vec<AgentProvider>,
    /// The agent new tasks start with.
    pub provider: Option<String>,
    pub selected: Option<String>,
    /// The conversations read so far, by task.
    pub entries: HashMap<String, Vec<AgentEntry>>,
    composer: Entity<TextareaState>,
    pub files: Vec<PathBuf>,
    pub images: Vec<AgentImage>,
    pub error: Option<String>,
    pub picker: Option<Picker>,
    pub skills: Option<Vec<AgentSkillState>>,
    pub memory: Option<AgentMemoryCatalog>,
    /// Skill and memory choices for the next new task.
    new_skills: BTreeMap<String, AgentSkillMode>,
    new_memory: AgentMemoryOverrides,
    /// The window's subscription to the project's agent events.
    subscriber: Option<String>,
    _events: Option<Task<()>>,
    focus: FocusHandle,
    timeline: ScrollHandle,
}

impl AgentPanel {
    pub fn new(backend: Backend, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx).auto_grow(2, 10).placeholder("Ask the agent, or describe a task\u{2026}")
        });
        cx.on_release(|this: &mut Self, cx| {
            if let Some(subscriber) = this.subscriber.take() {
                this.backend
                    .call(cx, move |host, w| async move { ops::agent::agent_unsubscribe(&host, &w, subscriber) })
                    .detach();
            }
        })
        .detach();
        Self {
            backend,
            tasks: Vec::new(),
            providers: Vec::new(),
            provider: None,
            selected: None,
            entries: HashMap::new(),
            composer,
            files: Vec::new(),
            images: Vec::new(),
            error: None,
            picker: None,
            skills: None,
            memory: None,
            new_skills: BTreeMap::new(),
            new_memory: AgentMemoryOverrides::default(),
            subscriber: None,
            _events: None,
            focus: cx.focus_handle(),
            timeline: ScrollHandle::new(),
        }
    }

    pub fn composer(&self) -> &Entity<TextareaState> {
        &self.composer
    }

    pub fn task(&self, id: &str) -> Option<&AgentTask> {
        self.tasks.iter().find(|t| t.id == id)
    }

    /// Follows the agent tasks of the window's project, and reads which agents can run.
    pub fn attach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let subscriber = self.backend.window.to_string();
        let (tx, mut rx) = unbounded::<AgentEvent>();
        let sub = subscriber.clone();
        let task = self.backend.call(cx, move |host, w| async move {
            let channel = ops::Channel::new(move |event: AgentEvent| {
                tx.unbounded_send(event).ok();
            });
            ops::agent::agent_subscribe(&host, &w, channel, sub)
        });
        self.subscriber = Some(subscriber);
        self._events = Some(cx.spawn_in(window, async move |this, cx| {
            match task.await {
                Ok(tasks) => {
                    if this
                        .update(cx, |this, cx| {
                            this.tasks = tasks;
                            this.error = None;
                            cx.notify();
                        })
                        .is_err()
                    {
                        return;
                    }
                }
                Err(e) => {
                    this.update(cx, |this, cx| {
                        this.error = Some(e.message);
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            }
            while let Some(event) = rx.next().await {
                let mut batch = vec![event];
                while let Ok(event) = rx.try_recv() {
                    batch.push(event);
                }
                if this
                    .update(cx, |this, cx| {
                        for event in batch {
                            this.apply(event, cx);
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
        }));
        self.load_providers(cx);
    }

    pub fn load_providers(&mut self, cx: &mut Context<Self>) {
        let task = self.backend.call(cx, |host, w| async move { ops::agent::agent_providers(&host, &w).await });
        cx.spawn(async move |this, cx| {
            if let Ok(providers) = task.await {
                this.update(cx, |this, cx| {
                    if this.provider.as_ref().is_none_or(|p| !providers.iter().any(|q| q.id == *p)) {
                        this.provider = providers.iter().find(|p| p.installed).map(|p| p.id.clone());
                    }
                    this.providers = providers;
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn apply(&mut self, event: AgentEvent, cx: &mut Context<Self>) {
        match event {
            AgentEvent::Task { task } => {
                let task = *task;
                match self.tasks.iter_mut().find(|t| t.id == task.id) {
                    Some(have) => *have = task,
                    None => self.tasks.push(task),
                }
                self.tasks.sort_by(|a, b| b.updated_ms.total_cmp(&a.updated_ms));
            }
            AgentEvent::Removed { id } => {
                self.tasks.retain(|t| t.id != id);
                self.entries.remove(&id);
                if self.selected.as_deref() == Some(&id) {
                    self.selected = None;
                }
            }
            AgentEvent::Truncated { task, length } => {
                if let Some(entries) = self.entries.get_mut(&task) {
                    entries.truncate(length as usize);
                }
            }
            AgentEvent::Entry { task, subagent: None, index, entry } => {
                let Some(entries) = self.entries.get_mut(&task) else { return };
                let index = index as usize;
                if index < entries.len() {
                    entries[index] = entry;
                } else if index == entries.len() {
                    entries.push(entry);
                } else {
                    self.load_entries(&task, cx);
                }
            }
            AgentEvent::Append { task, subagent: None, index, from, text }
            | AgentEvent::ToolOutput { task, subagent: None, index, from, text } => {
                let Some(entries) = self.entries.get_mut(&task) else { return };
                if !append(entries, index, from, &text) {
                    self.load_entries(&task, cx);
                }
            }
            AgentEvent::Providers => self.load_providers(cx),
            _ => {}
        }
    }

    fn load_entries(&mut self, task: &str, cx: &mut Context<Self>) {
        let id = task.to_owned();
        let read = self.backend.call(cx, {
            let id = id.clone();
            move |host, w| async move { ops::agent::agent_entries(&host, &w, id, None).await }
        });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(entries) => {
                        this.entries.insert(id, entries);
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Shows the conversation of `task` (`None`: the task list and a new task's composer).
    pub fn select(&mut self, task: Option<String>, cx: &mut Context<Self>) {
        self.picker = None;
        if let Some(id) = &task {
            if !self.entries.contains_key(id) {
                self.load_entries(id, cx);
            }
            if self.task(id).is_some_and(|t| t.unread) {
                let id = id.clone();
                self.backend
                    .call(cx, move |host, w| async move { ops::agent::agent_mark_read(&host, &w, id).await })
                    .detach();
            }
        }
        self.selected = task;
        self.timeline.scroll_to_bottom();
        cx.notify();
    }

    /// Sends the composer's message: to the selected task, or as a new task.
    pub fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().trim().to_owned();
        if text.is_empty() && self.files.is_empty() && self.images.is_empty() {
            return;
        }
        let prompt = AgentPrompt {
            text,
            files: self.files.iter().map(|p| IpcPath(p.clone())).collect(),
            images: self.images.clone(),
        };
        self.error = None;
        match self.selected.clone() {
            Some(task) => {
                let send = self.backend.call_trusted(cx, move |host, w| async move {
                    ops::agent::agent_prompt(&host, &w, task, prompt, false).await
                });
                self.after(send, |_, _, _| {}, cx);
            }
            None => {
                let Some(provider) = self.provider.clone() else {
                    self.error = Some("No agent is installed. Install one in Settings \u{203a} Agents.".into());
                    cx.notify();
                    return;
                };
                let request = NewAgentTask {
                    prompt,
                    provider,
                    isolation: Isolation::Local,
                    skill_overrides: std::mem::take(&mut self.new_skills),
                    memory_overrides: Some(std::mem::take(&mut self.new_memory)).filter(|m| !m.is_empty()),
                    ..Default::default()
                };
                let create = self
                    .backend
                    .call_trusted(cx, move |host, w| async move { ops::agent::agent_create(&host, &w, request).await });
                self.after(
                    create,
                    |this, task: AgentTask, cx| {
                        let id = task.id.clone();
                        if this.task(&id).is_none() {
                            this.tasks.insert(0, task);
                        }
                        this.entries.entry(id.clone()).or_default();
                        this.select(Some(id.clone()), cx);
                        this.load_entries(&id, cx);
                    },
                    cx,
                );
            }
        }
        self.composer.update(cx, |c, cx| c.set_value("", window, cx));
        self.files.clear();
        self.images.clear();
        cx.notify();
    }

    /// Runs `then` with the call's result, or shows its error.
    fn after<T: 'static>(
        &mut self,
        call: Task<ide_core::IdeResult<T>>,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(value) => then(this, value, cx),
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Answers permission request `permission` of `task` with `option` (`None` cancels it).
    pub fn respond(&mut self, task: &str, permission: u32, option: Option<String>, cx: &mut Context<Self>) {
        let task = task.to_owned();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_respond(&host, &w, task, permission, option)
        });
        self.after(call, |_, _, _| {}, cx);
    }

    /// Stops the selected task's turn.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        let Some(task) = self.selected.clone() else { return };
        let call = self.backend.call(cx, move |host, w| async move { ops::agent::agent_cancel(&host, &w, task, None) });
        self.after(call, |_, _, _| {}, cx);
    }

    pub fn archive(&mut self, task: &str, cx: &mut Context<Self>) {
        let task = task.to_owned();
        let call = self.backend.call(cx, move |host, w| async move { ops::agent::agent_archive(&host, &w, task) });
        self.after(call, |this, _, cx| this.select(None, cx), cx);
    }

    /// Adds files (as references) and images to the next message.
    pub fn attach_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        for path in paths {
            match image_of(&path) {
                Some(Ok(image)) => self.images.push(image),
                Some(Err(e)) => self.error = Some(format!("Could not read {}: {e}", path.display())),
                None if !self.files.contains(&path) => self.files.push(path),
                None => {}
            }
        }
        cx.notify();
    }

    fn pick_attachments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                this.update(cx, |this, cx| this.attach_paths(paths, cx)).ok();
            }
        })
        .detach();
    }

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
            Picker::Skills => {
                let call =
                    self.backend.call(cx, |host, w| async move { ops::agent::agent_skills_list(&host, &w).await });
                self.after(
                    call,
                    |this, skills, cx| {
                        this.skills = Some(skills);
                        cx.notify();
                    },
                    cx,
                );
            }
            Picker::Memory => {
                let call =
                    self.backend.call(cx, |host, w| async move { ops::agent::agent_memory_list(&host, &w).await });
                self.after(
                    call,
                    |this, memory, cx| {
                        this.memory = Some(memory);
                        cx.notify();
                    },
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// The skill modes of the selected task, or of the next new task.
    pub fn skill_overrides(&self) -> BTreeMap<String, AgentSkillMode> {
        match self.selected.as_deref().and_then(|id| self.task(id)) {
            Some(task) => task.skill_overrides.clone(),
            None => self.new_skills.clone(),
        }
    }

    pub fn memory_overrides(&self) -> AgentMemoryOverrides {
        match self.selected.as_deref().and_then(|id| self.task(id)) {
            Some(task) => task.memory_overrides.as_deref().cloned().unwrap_or_default(),
            None => self.new_memory.clone(),
        }
    }

    /// Turns a skill off for the session, or back on.
    pub fn toggle_skill(&mut self, name: &str, cx: &mut Context<Self>) {
        let base = self.skills.iter().flatten().find(|s| s.skill.name == name).map(|s| s.mode).unwrap_or_default();
        let mut overrides = self.skill_overrides();
        let now = overrides.get(name).copied().unwrap_or(base);
        let next = if now == AgentSkillMode::Off { AgentSkillMode::Auto } else { AgentSkillMode::Off };
        overrides.insert(name.to_owned(), next);
        match self.selected.clone() {
            Some(task) => {
                let call = self.backend.call(cx, move |host, w| async move {
                    ops::agent::agent_set_skill_overrides(&host, &w, task, overrides)
                });
                self.after(call, |this, task, cx| this.apply(AgentEvent::Task { task: Box::new(task) }, cx), cx);
            }
            None => self.new_skills = overrides,
        }
        cx.notify();
    }

    /// Leaves a memory entry out of the session, or puts it back.
    pub fn toggle_memory(&mut self, id: &str, cx: &mut Context<Self>) {
        let base = self.memory.iter().flat_map(|m| &m.entries).find(|e| e.entry.id == id).map(|e| e.mode);
        let mut overrides = self.memory_overrides();
        let now = overrides.entries.get(id).copied().or(base).unwrap_or_default();
        let next = if now == AgentMemoryMode::Off { AgentMemoryMode::Auto } else { AgentMemoryMode::Off };
        overrides.entries.insert(id.to_owned(), next);
        match self.selected.clone() {
            Some(task) => {
                let call = self.backend.call(cx, move |host, w| async move {
                    ops::agent::agent_set_memory_overrides(&host, &w, task, overrides)
                });
                self.after(call, |this, task, cx| this.apply(AgentEvent::Task { task: Box::new(task) }, cx), cx);
            }
            None => self.new_memory = overrides,
        }
        cx.notify();
    }

    fn picker_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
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
                            this.provider = Some(id.clone());
                            this.picker = None;
                            cx.notify();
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
                    skills
                        .iter()
                        .map(|s| {
                            let mode = overrides.get(&s.skill.name).copied().unwrap_or(s.mode);
                            let name = s.skill.name.clone();
                            let detail = match mode {
                                AgentSkillMode::Auto => "Auto",
                                AgentSkillMode::SlashOnly => "/Slash",
                                AgentSkillMode::Off => "Off",
                            };
                            row(format!("agent-skill-{name}"), name.clone(), detail.into(), mode != AgentSkillMode::Off)
                                .on_click(cx.listener(move |this, _, _, cx| this.toggle_skill(&name, cx)))
                                .into_any_element()
                        })
                        .collect()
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
                        .collect()
                }
            },
            None => Vec::new(),
        }
    }

    fn task_row(&self, task: &AgentTask, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let id = task.id.clone();
        let selector = format!("agent-task-{}", task.id);
        let status_color = match task.status {
            AgentStatus::Failed | AgentStatus::Limited => p.danger,
            AgentStatus::NeedsInput => p.warning,
            AgentStatus::Running | AgentStatus::Starting => p.accent,
            _ => p.fg_muted,
        };
        let provider =
            self.providers.iter().find(|pr| pr.id == task.provider).map_or(task.provider.as_str(), |pr| &pr.name);
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .flex()
            .flex_col()
            .gap_0p5()
            .px_3()
            .py_1p5()
            .cursor_pointer()
            .hover(|d| d.bg(p.hover))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().truncate().text_color(p.fg_strong).child(task.title.clone()))
                    .when(task.unread, |d| d.child(div().size(px(6.)).rounded_full().bg(p.accent))),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .text_size(metrics::fs_small())
                    .child(div().text_color(status_color).child(status_label(task)))
                    .child(div().text_color(p.fg_muted).child(provider.to_owned())),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.select(Some(id.clone()), cx)))
            .into_any_element()
    }

    fn entry_view(&self, task: &str, index: usize, entry: &AgentEntry, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let small = |text: String, color: Hsla| div().text_size(metrics::fs_small()).text_color(color).child(text);
        let selector = format!("agent-entry-{index}");
        let base = div().id(SharedString::from(selector.clone())).debug_selector(move || selector).px_3().py_1();
        match entry {
            AgentEntry::User { text, attachments, images, .. } => base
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
                        .child(text.clone())
                        .children(attachments.iter().map(|a| {
                            let name = std::path::Path::new(a)
                                .file_name()
                                .map_or(a.clone(), |n| n.to_string_lossy().into_owned());
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .child(crate::icons::icon(crate::icons::file_icon_name(&name), px(14.), cx))
                                .child(small(a.clone(), p.fg_secondary))
                        }))
                        .when(!images.is_empty(), |d| {
                            d.child(small(
                                format!("{} image{}", images.len(), if images.len() == 1 { "" } else { "s" }),
                                p.fg_secondary,
                            ))
                        }),
                )
                .into_any_element(),
            AgentEntry::Agent { text } | AgentEntry::Message { text, .. } => {
                base.text_color(p.fg).child(text.clone()).into_any_element()
            }
            AgentEntry::Thought { text, .. } => base
                .child(small(text.lines().next().unwrap_or_default().to_owned(), p.fg_muted).italic())
                .into_any_element(),
            AgentEntry::Tool { title, status, output, diffs, .. } => {
                let (mark, color) = match status {
                    AgentToolStatus::Pending => ("\u{25cb}", p.fg_muted),
                    AgentToolStatus::Running => ("\u{25d4}", p.accent),
                    AgentToolStatus::Completed => ("\u{2713}", p.success),
                    AgentToolStatus::Failed => ("\u{2715}", p.danger),
                };
                let output = output.as_deref().filter(|o| !o.trim().is_empty()).map(|o| {
                    let cut = o.char_indices().nth(MAX_TOOL_OUTPUT).map_or(o.len(), |(i, _)| i);
                    o[..cut].to_owned()
                });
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
                                .flex()
                                .flex_row()
                                .gap_2()
                                .child(div().text_color(color).child(mark))
                                .child(div().flex_1().min_w_0().text_color(p.fg).child(title.clone())),
                        )
                        .children(diffs.iter().map(|d| {
                            small(format!("{}  +{} \u{2212}{}", d.path.0.display(), d.added, d.removed), p.fg_secondary)
                        }))
                        .children(output.map(|o| {
                            div()
                                .font_family(theme::CODE_FONT)
                                .text_size(metrics::fs_small())
                                .text_color(p.fg_secondary)
                                .child(o)
                        })),
                )
                .into_any_element()
            }
            AgentEntry::Plan { items } => base
                .flex()
                .flex_col()
                .children(items.iter().map(|i| {
                    let mark = match i.status.as_str() {
                        "completed" => "\u{2611}",
                        "in_progress" => "\u{25b8}",
                        _ => "\u{2610}",
                    };
                    small(format!("{mark} {}", i.content), p.fg_secondary)
                }))
                .into_any_element(),
            AgentEntry::Subagent { title, description, status, .. } => base
                .child(small(
                    format!(
                        "Subagent: {} ({status:?})",
                        title.clone().or_else(|| description.clone()).unwrap_or_default()
                    ),
                    p.fg_secondary,
                ))
                .into_any_element(),
            AgentEntry::Permission { id, title, options, chosen, command, .. } => {
                self.permission(task, *id, title, command.as_deref(), options, chosen.as_deref(), base, cx)
            }
            AgentEntry::Question { title, chosen, .. } => base
                .child(small(
                    match chosen {
                        Some(answer) => format!("{title} \u{2014} {answer}"),
                        None => title.clone(),
                    },
                    p.fg_secondary,
                ))
                .into_any_element(),
            AgentEntry::Error { message } => base.text_color(p.danger).child(message.clone()).into_any_element(),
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
        let card = div()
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
            .children(
                command.map(|c| div().font_family(theme::CODE_FONT).text_size(metrics::fs_small()).child(c.to_owned())),
            );
        let card = match chosen {
            Some(answer) => card
                .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(format!("Answered: {answer}"))),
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

impl Focusable for AgentPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for AgentPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let selected = self.selected.as_deref().and_then(|id| self.task(id)).cloned();
        let provider_name = self
            .provider
            .as_deref()
            .and_then(|id| self.providers.iter().find(|pr| pr.id == id))
            .map_or("No agent".to_owned(), |pr| pr.name.clone());
        let header =
            div().flex().flex_row().items_center().gap_1().px_2().py_1().border_b_1().border_color(p.border).map(|d| {
                match &selected {
                    Some(task) => d
                        .child(
                            Button::new("agent-back")
                                .debug_selector(|| "agent-back".into())
                                .small()
                                .ghost()
                                .label("\u{2039} Tasks")
                                .on_click(cx.listener(|this, _, _, cx| this.select(None, cx))),
                        )
                        .child(div().flex_1().min_w_0().truncate().text_color(p.fg_strong).child(task.title.clone()))
                        .when(busy(task), |d| {
                            d.child(
                                Button::new("agent-stop")
                                    .debug_selector(|| "agent-stop".into())
                                    .small()
                                    .label("Stop")
                                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                            )
                        })
                        .when(!busy(task), |d| {
                            let id = task.id.clone();
                            d.child(
                                Button::new("agent-archive")
                                    .debug_selector(|| "agent-archive".into())
                                    .small()
                                    .ghost()
                                    .label("Archive")
                                    .on_click(cx.listener(move |this, _, _, cx| this.archive(&id, cx))),
                            )
                        }),
                    None => d.child(div().flex_1().text_color(p.fg_strong).child("Agent tasks")).child(
                        Button::new("agent-provider")
                            .debug_selector(|| "agent-provider".into())
                            .small()
                            .ghost()
                            .label(format!("{provider_name} \u{25be}"))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_picker(Picker::Providers, cx))),
                    ),
                }
            });
        let body: AnyElement = match &selected {
            Some(task) => {
                let entries = self.entries.get(&task.id).cloned();
                let rows: Vec<AnyElement> = match entries {
                    None => vec![div().p_3().text_color(p.fg_muted).child("Loading\u{2026}").into_any_element()],
                    Some(entries) => {
                        entries.iter().enumerate().map(|(i, e)| self.entry_view(&task.id, i, e, cx)).collect()
                    }
                };
                div()
                    .id("agent-timeline")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.timeline)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .py_2()
                    .children(rows)
                    .when_some(task.error.clone(), |d, e| d.child(div().px_3().text_color(p.danger).child(e)))
                    .when(busy(task), |d| {
                        d.child(
                            div()
                                .px_3()
                                .text_size(metrics::fs_small())
                                .text_color(p.fg_muted)
                                .child(format!("{}\u{2026}", status_label(task))),
                        )
                    })
                    .into_any_element()
            }
            None => {
                let rows: Vec<AnyElement> = self
                    .tasks
                    .clone()
                    .iter()
                    .filter(|t| t.status != AgentStatus::Archived)
                    .map(|t| self.task_row(t, cx))
                    .collect();
                div()
                    .id("agent-tasks")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .when(rows.is_empty(), |d| {
                        d.child(div().p_3().text_color(p.fg_muted).child("No tasks yet. Describe one below to start."))
                    })
                    .children(rows)
                    .into_any_element()
            }
        };
        let picker = self.picker.map(|_| {
            div()
                .id("agent-picker")
                .debug_selector(|| "agent-picker".into())
                .max_h(px(240.))
                .overflow_y_scroll()
                .mx_2()
                .p_1()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(p.border_popup)
                .bg(p.popup)
                .children(self.picker_rows(cx))
        });
        let chips = self
            .files
            .iter()
            .map(|f| f.file_name().map_or_else(|| f.display().to_string(), |n| n.to_string_lossy().into_owned()))
            .chain(self.images.iter().map(|i| i.name.clone().unwrap_or_else(|| "image".into())))
            .enumerate()
            .map(|(i, name)| {
                let selector = format!("agent-chip-{i}");
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_1p5()
                    .rounded(metrics::control_radius())
                    .bg(p.hover)
                    .text_size(metrics::fs_small())
                    .child(name)
                    .child(
                        div()
                            .id(SharedString::from(format!("agent-chip-remove-{i}")))
                            .cursor_pointer()
                            .text_color(p.fg_muted)
                            .child("\u{2715}")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if i < this.files.len() {
                                    this.files.remove(i);
                                } else if i - this.files.len() < this.images.len() {
                                    let at = i - this.files.len();
                                    this.images.remove(at);
                                }
                                cx.notify();
                            })),
                    )
            })
            .collect::<Vec<_>>();
        let can_send = selected.as_ref().is_none_or(|t| t.status != AgentStatus::Archived);
        let composer = div()
            .key_context("AgentComposer")
            .on_action(cx.listener(|this, _: &SendPrompt, window, cx| this.send(window, cx)))
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .border_t_1()
            .border_color(p.border)
            .when(!chips.is_empty(), |d| d.child(div().flex().flex_row().flex_wrap().gap_1().children(chips)))
            .child(Textarea::new(&self.composer).aria_label("Message to the agent"))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(
                        Button::new("agent-attach")
                            .debug_selector(|| "agent-attach".into())
                            .small()
                            .ghost()
                            .label("Attach\u{2026}")
                            .tooltip("Reference files or attach images")
                            .on_click(cx.listener(|this, _, window, cx| this.pick_attachments(window, cx))),
                    )
                    .child(
                        Button::new("agent-skills")
                            .debug_selector(|| "agent-skills".into())
                            .small()
                            .ghost()
                            .label("Skills")
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_picker(Picker::Skills, cx))),
                    )
                    .child(
                        Button::new("agent-memory")
                            .debug_selector(|| "agent-memory".into())
                            .small()
                            .ghost()
                            .label("Memory")
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_picker(Picker::Memory, cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("agent-send")
                            .debug_selector(|| "agent-send".into())
                            .small()
                            .primary()
                            .label(if selected.is_some() { "Send" } else { "Start Task" })
                            .disabled(!can_send)
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                    ),
            );
        div()
            .id("agent-panel")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(p.island)
            .text_size(metrics::fs_ui())
            .text_color(p.fg)
            .child(header)
            .children(self.error.clone().map(|e| {
                div()
                    .debug_selector(|| "agent-error".into())
                    .px_3()
                    .py_1()
                    .bg(p.feedback_error)
                    .text_color(p.fg_strong)
                    .child(e)
            }))
            .child(body)
            .children(picker)
            .child(composer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn appends_by_utf16_units() {
        assert_eq!(grown("Hé", 2, " 👋 there").as_deref(), Some("Hé 👋 there"));
        assert_eq!(grown("Hé 👋", 2, " 👋 there").as_deref(), Some("Hé 👋 there"), "a copy read mid-stream");
        assert_eq!(grown("Hé 👋 there", 2, " 👋").as_deref(), Some("Hé 👋 there"), "already holds it");
        assert_eq!(grown("H", 2, "x"), None, "a gap: read again");
        let mut entries = vec![AgentEntry::Agent { text: "Hel".into() }];
        assert!(append(&mut entries, 0, 3, "lo"));
        assert_eq!(entries[0], AgentEntry::Agent { text: "Hello".into() });
        assert!(!append(&mut entries, 1, 0, "x"));
    }

    #[test]
    fn images_attach_by_type() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("shot.PNG");
        std::fs::write(&png, [1u8, 2, 3]).unwrap();
        let image = image_of(&png).unwrap().unwrap();
        assert_eq!((image.mime_type.as_str(), image.data.as_str()), ("image/png", "AQID"));
        assert!(image_of(&dir.path().join("main.rs")).is_none());
    }
}
