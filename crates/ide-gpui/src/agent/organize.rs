//! The task list's sections and filter (`model.ts` `groupTasks`, `taskSearch.ts`): what waits for the user first, the
//! archived last; search matches the title loosely and the folder and branch by word.

use ide_agent::{AgentAttentionReason, AgentStatus, AgentTask};

/// A section of the task list, in attention order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Group {
    NeedsInput,
    Failed,
    Limited,
    Running,
    Interrupted,
    Ready,
    Archived,
}

impl Group {
    pub const ALL: [Group; 7] = [
        Group::NeedsInput,
        Group::Failed,
        Group::Limited,
        Group::Running,
        Group::Interrupted,
        Group::Ready,
        Group::Archived,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Group::NeedsInput => "Needs Input",
            Group::Failed => "Failed",
            Group::Limited => "Usage Limit",
            Group::Running => "Running",
            Group::Interrupted => "Interrupted",
            Group::Ready => "Ready to Review",
            Group::Archived => "Archived",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Group::NeedsInput => "needs-input",
            Group::Failed => "failed",
            Group::Limited => "limited",
            Group::Running => "running",
            Group::Interrupted => "interrupted",
            Group::Ready => "ready",
            Group::Archived => "archived",
        }
    }
}

/// The section `task` is listed in (a ready task whose last turn was cut off is interrupted).
pub fn group_of(task: &AgentTask) -> Group {
    match task.status {
        AgentStatus::Ready if task.interrupted.is_some() => Group::Interrupted,
        AgentStatus::NeedsInput => Group::NeedsInput,
        AgentStatus::Failed => Group::Failed,
        AgentStatus::Limited => Group::Limited,
        AgentStatus::Running | AgentStatus::Starting => Group::Running,
        AgentStatus::Ready => Group::Ready,
        AgentStatus::Archived => Group::Archived,
    }
}

/// The non-empty sections of `tasks` that match `query`: active ones newest first, archived ones by last change.
pub fn sections<'a>(tasks: &'a [AgentTask], query: &str) -> Vec<(Group, Vec<&'a AgentTask>)> {
    Group::ALL
        .into_iter()
        .map(|group| {
            let mut members: Vec<&AgentTask> =
                tasks.iter().filter(|t| group_of(t) == group && matches(t, query)).collect();
            if group == Group::Archived {
                members.sort_by(|a, b| b.updated_ms.total_cmp(&a.updated_ms));
            } else {
                members
                    .sort_by(|a, b| b.created_ms.total_cmp(&a.created_ms).then(b.updated_ms.total_cmp(&a.updated_ms)));
            }
            (group, members)
        })
        .filter(|(_, members)| !members.is_empty())
        .collect()
}

/// Whether `task` matches the filter: its title holds the query's letters in order, or its folder or branch has a
/// word starting with it.
pub fn matches(task: &AgentTask, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let title = task.title.to_lowercase();
    if title.contains(&q) || subsequence(&title, &q) {
        return true;
    }
    let folder =
        task.project_root.as_ref().unwrap_or(&task.cwd).0.file_name().map(|n| n.to_string_lossy().into_owned());
    [folder, task.branch.clone()].into_iter().flatten().any(|text| word_start(&text, &q))
}

fn subsequence(text: &str, query: &str) -> bool {
    let mut chars = text.chars();
    query.chars().filter(|c| !c.is_whitespace()).all(|q| chars.any(|c| c == q))
}

fn word_start(text: &str, query: &str) -> bool {
    let lower = text.to_lowercase();
    lower
        .match_indices(query)
        .any(|(at, _)| at == 0 || lower[..at].ends_with(|c: char| c.is_whitespace() || "_-./\\:".contains(c)))
}

/// Whether `task` waits for the user: input, a failure, an interrupted turn, or a reply not seen yet.
pub fn wants_attention(task: &AgentTask) -> bool {
    task.status != AgentStatus::Archived
        && (task.unread || matches!(group_of(task), Group::NeedsInput | Group::Failed | Group::Interrupted))
}

/// What the notification of an attention event says.
pub fn attention_text(title: &str, reason: AgentAttentionReason) -> String {
    match reason {
        AgentAttentionReason::Finished => format!("Agent task \u{201c}{title}\u{201d} finished."),
        AgentAttentionReason::Input => format!("Agent task \u{201c}{title}\u{201d} needs your input."),
        AgentAttentionReason::Failed => format!("Agent task \u{201c}{title}\u{201d} failed."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_core::IpcPath;

    fn task(id: &str, title: &str, status: AgentStatus, created: f64) -> AgentTask {
        let mut t: AgentTask = serde_json::from_value(serde_json::json!({
            "id": id, "title": title, "provider": "p", "model": null, "status": status, "isolation": "local",
            "cwd": "/work/shop", "branch": "agent/fix-login", "base": null, "baseCommit": null, "error": null,
            "createdMs": created, "updatedMs": created, "config": [], "commands": [], "usage": null, "queue": []
        }))
        .unwrap();
        t.cwd = IpcPath("/work/shop".into());
        t
    }

    #[test]
    fn sections_put_waiting_tasks_first() {
        let tasks = vec![
            task("a", "Old ready", AgentStatus::Ready, 1.),
            task("b", "Asks", AgentStatus::NeedsInput, 2.),
            task("c", "New ready", AgentStatus::Ready, 3.),
            task("d", "Gone", AgentStatus::Archived, 4.),
        ];
        let shown: Vec<_> = sections(&tasks, "")
            .into_iter()
            .map(|(g, m)| (g, m.iter().map(|t| t.id.as_str()).collect::<Vec<_>>()))
            .collect();
        assert_eq!(
            shown,
            [(Group::NeedsInput, vec!["b"]), (Group::Ready, vec!["c", "a"]), (Group::Archived, vec!["d"])]
        );
    }

    #[test]
    fn search_matches_title_folder_and_branch() {
        let t = task("a", "Fix the login form", AgentStatus::Ready, 1.);
        assert!(matches(&t, "login"));
        assert!(matches(&t, "fxlgn"), "letters in order");
        assert!(matches(&t, "shop"), "the folder");
        assert!(matches(&t, "fix-l"), "the branch");
        assert!(!matches(&t, "ogin-x"));
        assert!(!matches(&t, "hop"), "not a word start of the folder, and not in the title");
    }
}
