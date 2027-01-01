//! Whose edits are whose when several local tasks work in the same checkout at once: a turn's changes are found by
//! comparing the working tree, which also holds what the other tasks' turns wrote meanwhile. A file belongs to the turn
//! whose tool calls reported it; one that nobody reported stays with a turn that ran a command which may have written it.

use crate::conversation::Conversation;
use crate::manager::shared::Shared;
use crate::model::{AgentEntry, AgentStatus, AgentToolStatus, Isolation};
use crate::task::Task;
use crate::task::state::TaskState;
use crate::task::turn::checkout::turn_starts;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// The local turn that changed a file last, and when it ended.
pub(crate) struct Claim {
    pub task: String,
    seq: u64,
}

#[derive(Default)]
struct Activity {
    reported: HashSet<PathBuf>,
    /// Ran something that writes files without naming them: a command, or a subagent still at work.
    unreported_writer: bool,
}

/// The files other tasks' overlapping turns own.
struct Siblings {
    activity: Activity,
    claimed: HashSet<PathBuf>,
}

impl Siblings {
    fn keeps(&self, own: &Activity, key: &Path) -> bool {
        own.reported.contains(key)
            || ((own.unreported_writer || own.reported.is_empty() && !self.activity.unreported_writer)
                && !self.activity.reported.contains(key)
                && !self.claimed.contains(key))
    }
}

/// `path` without `.` and `..`; the file may be gone, so the disk is not asked.
fn lexical(path: &Path) -> PathBuf {
    path.components().fold(PathBuf::new(), |mut out, part| {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => drop(out.pop()),
            part => out.push(part),
        }
        out
    })
}

fn is_edit(kind: &str) -> bool {
    matches!(kind, "edit" | "write" | "create" | "delete" | "move")
}

fn subagent_works(conversation: &Conversation) -> bool {
    let works =
        |entries: &[AgentEntry]| entries.iter().any(|e| matches!(e, AgentEntry::Subagent { ended_ms: None, .. }));
    works(&conversation.main.entries) || conversation.subagent_entries().any(|(_, entries)| works(entries))
}

/// Visits the last turn's entries, with those of the subagents it started or that were still at work as it began.
fn visit_turn(conversation: &Conversation, mut visit: impl FnMut(&AgentEntry)) {
    let entries = &conversation.main.entries;
    let Some(&start) = turn_starts(entries).last() else { return };
    let sent = match &entries[start] {
        AgentEntry::User { sent_ms, .. } => *sent_ms,
        _ => None,
    };
    let subagents: HashMap<&str, &[AgentEntry]> = conversation.subagent_entries().collect();
    let mut seen = HashSet::new();
    let mut stack = vec![&entries[start..]];
    for entry in &entries[..start] {
        if let AgentEntry::Subagent { id, ended_ms, .. } = entry
            && (ended_ms.is_none() || sent.is_some() && *ended_ms >= sent)
            && seen.insert(id.as_str())
        {
            visit(entry);
            stack.extend(subagents.get(id.as_str()));
        }
    }
    while let Some(entries) = stack.pop() {
        for entry in entries {
            visit(entry);
            if let AgentEntry::Subagent { id, .. } = entry
                && seen.insert(id.as_str())
            {
                stack.extend(subagents.get(id.as_str()));
            }
        }
    }
}

fn activity(conversation: &Conversation, cwd: &Path, root: &Path) -> Activity {
    let mut out = Activity::default();
    visit_turn(conversation, |entry| match entry {
        AgentEntry::Tool { kind, locations, diffs, status, .. } => {
            let edit = is_edit(kind);
            out.unreported_writer |= diffs.is_empty() && matches!(kind.as_str(), "execute" | "other");
            if *status == AgentToolStatus::Failed {
                return;
            }
            out.unreported_writer |= edit && diffs.is_empty() && locations.is_empty();
            let located = locations.iter().filter(|_| edit).map(|l| &l.0);
            for path in diffs.iter().map(|d| &d.path.0).chain(located) {
                if let Ok(rel) = crate::worktree::changes::rel_in(root, &lexical(&cwd.join(path)))
                    && !rel.is_empty()
                {
                    out.reported.insert(root.join(rel));
                }
            }
        }
        AgentEntry::Subagent { ended_ms: None, .. } => out.unreported_writer = true,
        _ => {}
    });
    out
}

impl TaskState {
    /// A local turn begins: what other turns do from now on overlaps it.
    pub(crate) fn turn_began(&mut self, shared: &Shared) {
        self.bump_context_usage_epoch();
        let mut writes = shared.ide_writes.lock();
        writes.remove(&self.turn_start_seq);
        self.turn_start_seq = shared.next_turn_seq();
        self.turn_end_seq = None;
        if self.task.isolation == Isolation::Local {
            writes.insert(self.turn_start_seq, HashSet::new());
        }
    }

    pub(crate) fn turn_ended(&mut self, shared: &Shared) {
        if self.turn_end_seq.is_none() {
            self.turn_end_seq = Some(shared.next_turn_seq());
            shared.ide_writes.lock().remove(&self.turn_start_seq);
        }
    }

    /// Whether its last turn ran, or something it started still runs, since `start`.
    fn overlaps(&self, start: u64) -> bool {
        let live = self.task.status != AgentStatus::Archived;
        self.task.isolation == Isolation::Local
            && (live && subagent_works(&self.history.conversation)
                || self.turn_start_seq > 0 && self.turn_end_seq.map_or(live, |end| start > 0 && end > start))
    }
}

impl TaskState {
    /// The files the user saved in the IDE during a turn from `from` on, which rolling back several files at once
    /// (`selection`, or all of them) leaves alone.
    pub(crate) fn protected_saves(&self, from: usize, selection: Option<&[String]>) -> BTreeSet<String> {
        let kept = |(rel, at): (&String, &usize)| {
            (*at >= from && selection.is_none_or(|paths| paths.contains(rel))).then(|| rel.clone())
        };
        self.ide_saves.iter().filter_map(kept).collect()
    }
}

impl Shared {
    /// The IDE wrote these canonical paths for the user while local turns ran.
    pub(crate) fn record_ide_writes(&self, paths: &[PathBuf]) {
        for writes in self.ide_writes.lock().values_mut() {
            writes.extend(paths.iter().cloned());
        }
    }

    fn next_turn_seq(&self) -> u64 {
        self.turn_seq.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// The files `rels` of the checkout at `root` were put back: whoever changes them next owns them.
    pub(crate) fn release_claims(&self, task: &str, root: &Path, rels: &[String]) {
        let mut claims = self.claims.lock();
        for rel in rels {
            let key = root.join(rel);
            if claims.get(&key).is_some_and(|c| c.task == task) {
                claims.remove(&key);
            }
        }
    }
}

impl Task {
    fn siblings(&self, root: &Path, start: u64) -> Siblings {
        let tasks = self.shared.all_tasks.get().and_then(std::sync::Weak::upgrade);
        let others: Vec<Arc<Task>> =
            tasks.map(|t| t.read().values().filter(|t| t.id != self.id).cloned().collect()).unwrap_or_default();
        let mut all = Activity::default();
        for other in others {
            let s = other.state.lock();
            if !s.overlaps(start) {
                continue;
            }
            let cwd = dunce::canonicalize(&s.task.cwd.0).unwrap_or_else(|_| s.task.cwd.0.clone());
            let other = activity(&s.history.conversation, &cwd, root);
            // One that has ended left claims for what it wrote.
            let running = s.turn_end_seq.is_none() || subagent_works(&s.history.conversation);
            all.reported.extend(other.reported);
            all.unreported_writer |=
                other.unreported_writer && running && (cwd.starts_with(root) || root.starts_with(&cwd));
        }
        let claims = self.shared.claims.lock();
        let claimed = claims.iter().filter(|(_, c)| c.task != self.id && c.seq > start).map(|(k, _)| k.clone());
        Siblings { activity: all, claimed: claimed.collect() }
    }

    /// The files among `changed`, found in the checkout at `cwd` since the last turn began, that this turn wrote. With
    /// `claim`, the turn has ended and they become its own. All of them in a worktree, which no other task shares.
    pub(crate) fn own_changes(&self, cwd: &Path, changed: BTreeSet<String>, claim: bool) -> BTreeSet<String> {
        let (local, start) = {
            let s = self.state.lock();
            (s.task.isolation == Isolation::Local, s.turn_start_seq)
        };
        if !local || changed.is_empty() {
            return changed;
        }
        let root = crate::worktree::repos::checkout_root(cwd);
        let own = {
            let cwd = dunce::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
            activity(&self.state.lock().history.conversation, &cwd, &root)
        };
        let siblings = self.siblings(&root, start);
        // A file the user saved meanwhile is the turn's only if a tool call named it, not because a command ran.
        let saved = self.shared.ide_writes.lock().get(&start).cloned().unwrap_or_default();
        let keeps = |key: &Path| siblings.keeps(&own, key) && (own.reported.contains(key) || !saved.contains(key));
        if claim && !saved.is_empty() {
            let mut s = self.state.lock();
            let turn = s.history.turns.len();
            s.ide_saves
                .extend(changed.iter().filter(|rel| saved.contains(&root.join(rel))).map(|rel| (rel.clone(), turn)));
        }
        let mine: BTreeSet<String> = changed.into_iter().filter(|rel| keeps(&root.join(rel))).collect();
        if claim {
            let seq = self.shared.next_turn_seq();
            let mut claims = self.shared.claims.lock();
            claims.extend(mine.iter().map(|rel| (root.join(rel), Claim { task: self.id.clone(), seq })));
        }
        mine
    }
}
