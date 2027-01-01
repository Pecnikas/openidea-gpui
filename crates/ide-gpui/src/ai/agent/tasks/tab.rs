//! A task in an editor tab (`SessionEditor.tsx`, `TaskStatusMark.tsx`): a second panel pinned to the task, with its
//! own subscription to the project's agent events, so the conversation, changes and composer stay in step with the
//! Agent window. Closing the tab only ends the subscription; the task keeps running.

use super::recovery;
use crate::ai::agent::{AgentPanel, busy, status_label};
use crate::edit::editor::TabMark;
use gpui_kit::*;
use ide_agent::{AgentStatus, AgentTask};

/// The editor tab key of `task`.
pub fn tab_key(task: &str) -> String {
    format!("agent-task:{task}")
}

/// The task an editor tab `key` shows.
pub fn tab_task(key: &str) -> Option<&str> {
    key.strip_prefix("agent-task:")
}

/// The tab's dot: busy while a turn runs, a warning while it waits for the user or was cut off, danger after a
/// failure, success for a reply not read yet; none otherwise.
pub fn tab_mark(task: &AgentTask, unread: bool) -> Option<TabMark> {
    match task.status {
        AgentStatus::Failed | AgentStatus::Limited => Some(TabMark::Danger),
        AgentStatus::NeedsInput => Some(TabMark::Warning),
        _ if recovery::is_interrupted(task) => Some(TabMark::Warning),
        _ if busy(task) => Some(TabMark::Busy),
        AgentStatus::Ready if unread => Some(TabMark::Success),
        _ => None,
    }
}

impl AgentPanel {
    /// A panel that shows only `task`, for an editor tab. Call [`AgentPanel::attach`] once it is an entity.
    pub fn pinned(
        backend: crate::app::backend::Backend,
        overlay: Entity<crate::ui::prompt::Overlay>,
        task: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut panel = Self::new(backend, overlay, window, cx);
        panel.pinned = Some(task.clone());
        panel.selected = Some(task.clone());
        panel.cursor = Some(task.clone());
        panel.load_entries(&task, cx);
        panel
    }

    /// The task a pinned panel shows.
    pub fn pinned_task(&self) -> Option<&str> {
        self.pinned.as_deref()
    }

    /// The pinned task's title and the dot of its tab, with the dot's tooltip.
    pub fn tab_state(&self) -> Option<(String, Option<(TabMark, SharedString)>)> {
        let task = self.task(self.pinned.as_deref()?)?;
        let mark = tab_mark(task, self.is_unread(task)).map(|m| (m, SharedString::from(status_label(task))));
        Some((task.title.clone(), mark))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn tab_keys_round_trip() {
        assert_eq!(tab_task(&tab_key("abc")), Some("abc"));
        assert_eq!(tab_task("terminal:1"), None);
    }
}
