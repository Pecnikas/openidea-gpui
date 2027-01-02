//! The checkout before and after a turn.

use crate::conversation::Conversation;
use crate::manager::changes::vcs;
use crate::model::{AgentEntry, AgentTurnSummary};
use crate::task::state::TaskState;
use crate::task::{Task, now_ms};
use crate::worktree;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

/// What a turn's summary may read to count its lines.
pub(crate) const MAX_SUMMARY_BYTES: usize = 4 * 1024 * 1024;

/// The changed files of a checkout, stamped.
type Snapshot = BTreeMap<String, worktree::Stamp>;

impl Task {
    /// The files already changed when the task started, and the files its turns changed.
    pub(crate) fn attribution(&self) -> (Arc<Snapshot>, Option<Arc<BTreeSet<String>>>) {
        let s = self.state.lock();
        (s.before.clone(), s.touched.clone())
    }

    /// Where the copies of the files already changed as the task started are kept.
    pub(crate) fn saved_dir(&self) -> Option<PathBuf> {
        self.state.lock().saved.as_ref().map(|name| self.shared.paths.store_dir.join(name))
    }

    /// Where the copies of the files already changed as the turns started are kept.
    pub(crate) fn turn_dir(&self) -> PathBuf {
        self.shared.paths.store_dir.join(format!("{}.turn", self.id))
    }

    /// The checkout as the last turn started, with the folder of its copies.
    pub(crate) fn last_turn(&self) -> (PathBuf, Option<Arc<worktree::TurnStart>>, PathBuf) {
        let s = self.state.lock();
        (s.task.cwd.0.clone(), s.history.turns.last().cloned().flatten(), self.turn_dir())
    }

    /// Records the checkout as a turn starts (its message shown): what the turn's changes are
    /// compared with, and what rolling back to its message puts back.
    pub(super) async fn checkout_before_turn(self: &Arc<Self>, epoch: u64) {
        let (cwd, dir, index, earlier) = {
            let mut s = self.state.lock();
            s.turn_began(&self.shared);
            let index = turn_starts(&s.history.conversation.main.entries).len().saturating_sub(1);
            let earlier: Vec<_> = s.history.turns.iter().take(index).cloned().collect();
            (s.task.cwd.0.clone(), self.turn_dir(), index, earlier)
        };
        let kept = earlier.clone();
        let turn = match vcs(&self.shared, move || {
            let turn = worktree::start_turn(&cwd, &dir)?;
            worktree::prune_turn_copies(&dir, kept.iter().flatten().map(|t| &**t).chain([&turn]));
            Ok(turn)
        })
        .await
        {
            Ok(turn) => Some(Arc::new(turn)),
            Err(e) => {
                ide_core::warn_with_output!(e, "cannot record the checkout as a turn of agent task {} starts", self.id);
                None
            }
        };
        {
            let mut s = self.state.lock();
            if self.shared.shut_down_since(epoch) {
                return;
            }
            s.history.turns = earlier;
            s.history.turns.resize(index, None);
            s.history.turns.push(turn);
        }
        self.persist_soon_for_epoch(epoch);
    }

    /// Records the files that changed in the checkout while the turn ran: the turn's, and in
    /// the project's own checkout also the task's, with a summary on the message that started it.
    pub(super) async fn record_turn_changes(self: &Arc<Self>, epoch: u64) {
        let (cwd, turn, dir) = self.last_turn();
        let Some(turn) = turn else { return };
        let start = turn.clone();
        let task = self.clone();
        let read = vcs(&self.shared, move || {
            let (mut in_worktree, all) = worktree::changed_in_turn(&cwd, &start)?;
            let all = task.own_changes(&cwd, all, true);
            in_worktree.retain(|rel| all.contains(rel));
            // Over before its summary is counted, so that later turns don't overlap it.
            task.state.lock().turn_ended(&task.shared);
            let summary = match worktree::turn_changes(&cwd, &start, &dir, &all, Some(MAX_SUMMARY_BYTES)) {
                Ok(changes) => AgentTurnSummary::of(&changes),
                Err(e) => {
                    tracing::warn!("summarizing what a turn changed: {e}");
                    None
                }
            };
            Ok((in_worktree, all, summary))
        });
        let Ok((in_worktree, all, summary)) = read.await else { return };
        let mut summarized = None;
        {
            let mut s = self.state.lock();
            if self.shared.shut_down_since(epoch) {
                return;
            }
            if !in_worktree.is_empty()
                && let Some(touched) = &s.touched
            {
                let mut touched = (**touched).clone();
                touched.extend(in_worktree);
                s.touched = Some(Arc::new(touched));
            }
            if let Some(last) = s.history.turns.last_mut() {
                *last = Some(Arc::new(worktree::TurnStart { changed: Some(all), ..(*turn).clone() }));
            }
            if summary.is_some() {
                let entries = &mut s.history.conversation.main.entries;
                summarized = entries.iter().rposition(|e| matches!(e, AgentEntry::User { steered: false, .. }));
                if let Some(AgentEntry::User { turn_summary, .. }) = summarized.map(|i| &mut entries[i]) {
                    *turn_summary = summary;
                }
            }
        }
        self.mark_dirty(summarized.map(|i| (None, i)));
        self.persist_soon_for_epoch(epoch);
    }
}

/// The turns of a conversation: the user's messages that started one.
pub(crate) fn turn_starts(entries: &[AgentEntry]) -> Vec<usize> {
    entries
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e, AgentEntry::User { steered: false, .. }))
        .map(|(i, _)| i)
        .collect()
}

/// When the turn's tool calls that may write files without reporting them, and its subagents,
/// ran: a file the turn didn't write itself (the user's save, another task's edit) is told
/// apart by its modification time (#11694). `None` when a time is missing (tasks saved before).
pub(crate) fn unreported_writes(entries: &[AgentEntry], sent_ms: Option<f64>) -> Option<worktree::WriteWindows> {
    let now = now_ms();
    let mut windows = Vec::new();
    for entry in entries {
        match entry {
            AgentEntry::Tool { kind, diffs, started_ms, ended_ms, .. } if may_write_files(kind) && diffs.is_empty() => {
                windows.push(((*started_ms)?, ended_ms.unwrap_or(now)));
            }
            AgentEntry::Subagent { started_ms, ended_ms, .. } => windows.push((*started_ms, ended_ms.unwrap_or(now))),
            _ => {}
        }
    }
    Some(worktree::WriteWindows { turn_start: sent_ms?, windows })
}

/// Whether turn `turn` never reached `session/prompt`, so it changed no files and never entered
/// the agent's own turn history.
pub(crate) fn turn_never_ran(s: &TaskState, starts: &[usize], turn: usize) -> bool {
    if s.history.unsent_turns.contains(&(turn as u32)) {
        return true;
    }
    // Tasks persisted before `unsent_turns` existed: a turn cancelled during its pre-turn
    // checkpoint left no `TurnStart` and no entries after its user message.
    if s.history.turns.get(turn).and_then(Option::as_ref).is_some() {
        return false;
    }
    let Some(&entry_idx) = starts.get(turn) else { return false };
    let next = starts.get(turn + 1).copied().unwrap_or(s.history.conversation.main.entries.len());
    entry_idx + 1 == next
        && matches!(
            s.history.conversation.main.entries.get(entry_idx),
            Some(AgentEntry::User { done_ms: Some(_), turn_summary: None, .. })
        )
}

fn may_write_files(kind: &str) -> bool {
    is_edit_tool_kind(kind) || matches!(kind, "execute" | "other")
}

/// ACP tool kinds that modify files on disk (excluding read/search/fetch tools).
pub(crate) fn is_edit_tool_kind(kind: &str) -> bool {
    matches!(kind, "edit" | "write" | "create" | "delete" | "move")
}

pub(crate) fn walk_turn_entries<'a>(conv: &'a Conversation, start: usize, mut visit: impl FnMut(&'a AgentEntry)) {
    let entries = &conv.main.entries;
    if start >= entries.len() {
        return;
    }
    let turn_sent_ms = match &entries[start] {
        AgentEntry::User { sent_ms, .. } => *sent_ms,
        _ => None,
    };
    let subagents_by_id: HashMap<&str, &[AgentEntry]> = conv.subagent_entries().collect();
    let mut visited: HashSet<&str> = HashSet::new();
    let mut stack: Vec<&[AgentEntry]> = vec![&entries[start..]];
    // Also include subagents started in earlier turns that were still running during this turn.
    for entry in &entries[..start] {
        if let AgentEntry::Subagent { id, ended_ms, .. } = entry
            && (ended_ms.is_none() || (turn_sent_ms.is_some() && *ended_ms >= turn_sent_ms))
        {
            visit(entry);
            if visited.insert(id.as_str())
                && let Some(sub_entries) = subagents_by_id.get(id.as_str())
            {
                stack.push(sub_entries);
            }
        }
    }
    while let Some(slice) = stack.pop() {
        for entry in slice {
            visit(entry);
            if let AgentEntry::Subagent { id, .. } = entry
                && visited.insert(id.as_str())
                && let Some(sub_entries) = subagents_by_id.get(id.as_str())
            {
                stack.push(sub_entries);
            }
        }
    }
}

/// The turn running now: the last message that started one, until the turn ends.
pub(crate) fn running_turn(entries: &[AgentEntry]) -> Option<usize> {
    let last = *turn_starts(entries).last()?;
    matches!(entries[last], AgentEntry::User { done_ms: None, .. }).then_some(last)
}
