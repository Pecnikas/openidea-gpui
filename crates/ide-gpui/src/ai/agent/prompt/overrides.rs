//! A session's own MCP, skill and memory settings on their way to the backend: the choice shows at once, changes to one
//! setting are sent one after another, each built on the one before it, and a refused change shows the task's again.

use crate::ai::agent::AgentPanel;
use gpui_kit::*;
use ide_agent::{AgentEvent, AgentMemoryOverrides, AgentSkillMode};
use ide_host::ops;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone)]
pub(in crate::ai::agent) enum Overrides {
    Mcp(BTreeMap<String, bool>),
    Skills(BTreeMap<String, AgentSkillMode>),
    Memory(AgentMemoryOverrides),
}

/// The settings of a task being changed.
#[derive(Default)]
pub(in crate::ai::agent) struct Changing {
    mcp: Option<Change<BTreeMap<String, bool>>>,
    skills: Option<Change<BTreeMap<String, AgentSkillMode>>>,
    memory: Option<Change<AgentMemoryOverrides>>,
}

struct Change<T> {
    /// What the user chose last.
    chosen: T,
    /// Chosen after the change under way was sent.
    waits: bool,
}

/// Notes the choice; whether it is to be sent now.
fn choose<T>(slot: &mut Option<Change<T>>, chosen: T) -> bool {
    match slot {
        Some(change) => {
            (change.chosen, change.waits) = (chosen, true);
            false
        }
        None => {
            *slot = Some(Change { chosen, waits: false });
            true
        }
    }
}

/// The answer to the change under way came: the choice to send next, if there is one.
fn answered<T: Clone>(slot: &mut Option<Change<T>>) -> Option<T> {
    match slot.as_mut().filter(|c| c.waits) {
        Some(change) => {
            change.waits = false;
            Some(change.chosen.clone())
        }
        None => {
            *slot = None;
            None
        }
    }
}

impl AgentPanel {
    /// The MCP overrides of the shown task, or of the next new task.
    pub fn mcp_overrides(&self) -> BTreeMap<String, bool> {
        let Some(task) = self.selected_task() else { return self.new_mcp.clone() };
        let changing = self.changing.get(&task.id).and_then(|c| c.mcp.as_ref());
        changing.map_or_else(|| task.mcp_overrides.clone(), |c| c.chosen.clone())
    }

    /// The skill modes of the selected task, or of the next new task.
    pub fn skill_overrides(&self) -> BTreeMap<String, AgentSkillMode> {
        let Some(task) = self.selected_task() else { return self.new_skills.clone() };
        let changing = self.changing.get(&task.id).and_then(|c| c.skills.as_ref());
        changing.map_or_else(|| task.skill_overrides.clone(), |c| c.chosen.clone())
    }

    pub fn memory_overrides(&self) -> AgentMemoryOverrides {
        let Some(task) = self.selected_task() else { return self.new_memory.clone() };
        let changing = self.changing.get(&task.id).and_then(|c| c.memory.as_ref());
        changing.map_or_else(|| task.memory_overrides.as_deref().cloned().unwrap_or_default(), |c| c.chosen.clone())
    }

    /// Sets the session's MCP overrides: the shown task's (it reloads when idle), or the next new task's.
    pub fn set_session_mcp(&mut self, overrides: BTreeMap<String, bool>, cx: &mut Context<Self>) {
        self.set_overrides(Overrides::Mcp(overrides), cx);
    }

    /// Sets the session's skill overrides: on the selected task, or for the next new task.
    pub fn set_skill_overrides(&mut self, overrides: BTreeMap<String, AgentSkillMode>, cx: &mut Context<Self>) {
        self.set_overrides(Overrides::Skills(overrides), cx);
    }

    pub(in crate::ai::agent) fn set_overrides(&mut self, overrides: Overrides, cx: &mut Context<Self>) {
        match self.selected.clone() {
            Some(task) => {
                let changing = self.changing.entry(task.clone()).or_default();
                let send = match overrides.clone() {
                    Overrides::Mcp(chosen) => choose(&mut changing.mcp, chosen),
                    Overrides::Skills(chosen) => choose(&mut changing.skills, chosen),
                    Overrides::Memory(chosen) => choose(&mut changing.memory, chosen),
                };
                if send {
                    self.send_overrides(task, overrides, cx);
                }
            }
            None => match overrides {
                Overrides::Mcp(chosen) => self.new_mcp = chosen,
                Overrides::Skills(chosen) => self.new_skills = chosen,
                Overrides::Memory(chosen) => self.new_memory = chosen,
            },
        }
        cx.notify();
    }

    fn send_overrides(&mut self, task: String, overrides: Overrides, cx: &mut Context<Self>) {
        let Ok(project) = self.backend.host.project(&self.backend.window) else { return };
        let project = Arc::downgrade(&project);
        let (id, sent) = (task.clone(), overrides.clone());
        let call = self.backend.call(cx, move |host, w| async move {
            match sent {
                Overrides::Mcp(chosen) => ops::agent::agent_set_mcp_overrides(&host, &w, id, chosen),
                Overrides::Skills(chosen) => ops::agent::agent_set_skill_overrides(&host, &w, id, chosen),
                Overrides::Memory(chosen) => ops::agent::agent_set_memory_overrides(&host, &w, id, chosen),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                // The project or the task can be gone by now.
                if !this.same_project(&project) {
                    return;
                }
                let Some(changing) = this.changing.get_mut(&task) else { return };
                let next = match overrides {
                    Overrides::Mcp(_) => answered(&mut changing.mcp).map(Overrides::Mcp),
                    Overrides::Skills(_) => answered(&mut changing.skills).map(Overrides::Skills),
                    Overrides::Memory(_) => answered(&mut changing.memory).map(Overrides::Memory),
                };
                if changing.mcp.is_none() && changing.skills.is_none() && changing.memory.is_none() {
                    this.changing.remove(&task);
                }
                match result {
                    Ok(task) => this.apply(AgentEvent::Task { task: Box::new(task) }, cx),
                    Err(e) => this.error = Some(e.message),
                }
                if let Some(next) = next {
                    this.send_overrides(task, next, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}
