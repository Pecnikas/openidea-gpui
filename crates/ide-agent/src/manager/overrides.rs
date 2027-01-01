//! The MCP servers, skills and memories chosen for one task.

use super::AgentManager;
use crate::model::{AgentMemoryOverrides, AgentStatus, AgentTask};
use crate::task::Task;
use ide_core::settings::{AgentMemoryMode, AgentSkillMode};
use ide_core::{IdeError, IdeResult};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

impl AgentManager {
    /// Updates per-session MCP server enable/disable overrides (`server_name` -> `enabled`).
    /// When the task is idle and holds a resumable live session without running background tasks,
    /// stops the idle process so the next turn reloads the session with the updated MCP servers;
    /// when busy, schedules the reload for as soon as the turn finishes.
    pub fn set_mcp_overrides(&self, id: &str, overrides: BTreeMap<String, bool>) -> IdeResult<AgentTask> {
        let task = self.task(id)?;
        let cleaned: BTreeMap<String, bool> = overrides
            .into_iter()
            .filter_map(|(k, v)| {
                let k = k.trim();
                (!k.is_empty()).then(|| (k.to_owned(), v))
            })
            .collect();
        let (changed, busy, has_bg, out) = {
            let mut s = task.state.lock();
            if s.task.status == AgentStatus::Archived {
                return Err(IdeError::invalid("the task is archived"));
            }
            let changed = s.task.mcp_overrides != cleaned;
            if changed {
                s.task.mcp_overrides = cleaned;
            }
            (changed, s.busy, !s.background_tasks.is_empty(), s.snapshot())
        };
        if changed {
            task.persist();
            task.emit_task();
            if busy || has_bg || !task.permissions.lock().is_empty() {
                task.mcp_reload_pending.store(true, Ordering::Release);
            } else {
                task.recycle_resumable_session();
            }
        }
        Ok(out)
    }

    /// Sets the session's skill modes; like MCP overrides, a change reaches the agent when
    /// its idle session is recycled and the next turn starts fresh.
    pub fn set_skill_overrides(&self, id: &str, overrides: BTreeMap<String, AgentSkillMode>) -> IdeResult<AgentTask> {
        let task = self.task(id)?;
        let cleaned: BTreeMap<String, AgentSkillMode> = overrides
            .into_iter()
            .filter_map(|(k, v)| (!k.trim().is_empty()).then(|| (k.trim().to_owned(), v)))
            .collect();
        let (changed, busy, has_bg, out) = {
            let mut s = task.state.lock();
            if s.task.status == AgentStatus::Archived {
                return Err(IdeError::invalid("the task is archived"));
            }
            let changed = s.task.skill_overrides != cleaned;
            if changed {
                s.task.skill_overrides = cleaned;
            }
            (changed, s.busy, !s.background_tasks.is_empty(), s.snapshot())
        };
        if changed {
            task.persist();
            task.emit_task();
            if busy || has_bg || !task.permissions.lock().is_empty() {
                task.skills_reload_pending.store(true, Ordering::Release);
            } else {
                task.recycle_resumable_session();
            }
        }
        Ok(out)
    }

    /// Sets the session's memory overrides (auto-memory mode and per-entry modes); like MCP
    /// and skill overrides, an idle resumable session recycles so the next turn starts with
    /// the updated delivery.
    pub fn set_memory_overrides(&self, id: &str, overrides: AgentMemoryOverrides) -> IdeResult<AgentTask> {
        let task = self.task(id)?;
        let cleaned_entries: BTreeMap<String, AgentMemoryMode> = overrides
            .entries
            .into_iter()
            .filter_map(|(k, v)| (!k.trim().is_empty()).then(|| (k.trim().to_owned(), v)))
            .collect();
        let cleaned = AgentMemoryOverrides { auto_memory: overrides.auto_memory, entries: cleaned_entries };
        let next_boxed = (!cleaned.is_empty()).then(|| Box::new(cleaned));
        let (changed, busy, has_bg, out) = {
            let mut s = task.state.lock();
            if s.task.status == AgentStatus::Archived {
                return Err(IdeError::invalid("the task is archived"));
            }
            let changed = s.task.memory_overrides != next_boxed;
            if changed {
                s.task.memory_overrides = next_boxed;
            }
            (changed, s.busy, !s.background_tasks.is_empty(), s.snapshot())
        };
        if changed {
            task.persist();
            task.emit_task();
            if busy || has_bg || !task.permissions.lock().is_empty() {
                task.memory_reload_pending.store(true, Ordering::Release);
            } else {
                task.recycle_resumable_session();
            }
        }
        Ok(out)
    }

    /// Recycles idle resumable live sessions (or schedules reload after the running turn) when
    /// global, workspace, or built-in IDE MCP server settings change.
    pub fn notify_mcp_servers_changed(&self) {
        let tasks: Vec<Arc<Task>> = self.tasks.read().values().cloned().collect();
        for task in tasks {
            let (archived, busy, has_bg) = {
                let s = task.state.lock();
                (s.task.status == AgentStatus::Archived, s.busy, !s.background_tasks.is_empty())
            };
            if archived {
                continue;
            }
            if busy || has_bg || !task.permissions.lock().is_empty() {
                task.mcp_reload_pending.store(true, Ordering::Release);
            } else {
                task.recycle_resumable_session();
            }
        }
    }
}
