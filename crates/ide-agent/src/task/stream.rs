//! Sending changed entries to the views, as appends where possible.

use super::Task;
use crate::conversation::Session;
use crate::model::{AgentEntry, AgentEvent, AgentToolStatus};
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::Hasher;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// Entry changes are batched for this long before they are sent.
pub(crate) const FLUSH_DELAY: Duration = Duration::from_millis(40);

impl Task {
    pub(crate) fn mark_dirty(self: &Arc<Self>, indices: impl IntoIterator<Item = (Session, usize)>) {
        self.dirty.lock().extend(indices);
        if !self.flush_scheduled.swap(true, Ordering::AcqRel) {
            let task = self.clone();
            self.shared.runtime.spawn(async move {
                tokio::time::sleep(FLUSH_DELAY).await;
                task.flush_scheduled.store(false, Ordering::Release);
                task.flush();
            });
        }
    }

    pub(crate) fn flush(&self) {
        let indices = std::mem::take(&mut *self.dirty.lock());
        let events: Vec<AgentEvent> = {
            let s = self.state.lock();
            let mut streamed = self.streamed.lock();
            indices
                .into_iter()
                .filter_map(|(subagent, i)| {
                    let entry = s.history.conversation.timeline(&subagent)?.entries.get(i)?;
                    entry_event(&self.id, &mut streamed, subagent, i, entry)
                })
                .collect()
        };
        for e in events {
            self.shared.emit(e);
        }
    }

    /// Removes the task's own entries and returns them.
    pub(super) fn take_entries(self: &Arc<Self>) -> Vec<AgentEntry> {
        let entries = {
            let mut s = self.state.lock();
            let entries = s.history.conversation.main.entries.clone();
            s.history.conversation.truncate(0);
            entries
        };
        self.streamed.lock().clear();
        self.shared.emit(AgentEvent::Truncated { task: self.id.clone(), length: 0 });
        entries
    }

    pub(super) fn push_entry(self: &Arc<Self>, entry: AgentEntry) -> usize {
        let i = self.state.lock().history.conversation.main.push(entry);
        self.mark_dirty([(None, i)]);
        i
    }
}

/// What was sent of a streaming text: its first `bytes` (`utf16` UTF-16 units), hashed. The
/// text only grows while it streams; the hash tells one that went on from one that was replaced
/// (at its end or anywhere before) without keeping a copy of it.
struct Sent {
    index: usize,
    bytes: usize,
    utf16: usize,
    hash: u64,
}

impl Sent {
    fn new(index: usize, text: &str) -> Self {
        Self { index, bytes: text.len(), utf16: text.encode_utf16().count(), hash: Self::digest(text) }
    }

    fn digest(text: &str) -> u64 {
        let mut hasher = DefaultHasher::new();
        hasher.write(text.as_bytes());
        hasher.finish()
    }

    /// `text` at `index` as sent after this, when it is this text with more at the end.
    fn extended(&self, index: usize, text: &str) -> Option<Self> {
        if self.index != index || text.len() <= self.bytes || !text.is_char_boundary(self.bytes) {
            return None;
        }
        let mut hasher = DefaultHasher::new();
        hasher.write(&text.as_bytes()[..self.bytes]);
        if hasher.finish() != self.hash {
            return None;
        }
        let more = &text[self.bytes..];
        hasher.write(more.as_bytes());
        Some(Self { index, bytes: text.len(), utf16: self.utf16 + more.encode_utf16().count(), hash: hasher.finish() })
    }

    /// Whether `text` is exactly what was sent.
    fn is(&self, text: &str) -> bool {
        text.len() == self.bytes && Self::digest(text) == self.hash
    }
}

/// A running tool call as last sent: the entry without its output, and what was sent of that.
pub(crate) struct SentTool {
    call: AgentEntry,
    output: Sent,
}

/// What each window was last sent of the entries that stream, so the next flush sends the rest.
#[derive(Default)]
pub(crate) struct Streamed {
    /// The message each session streams now.
    messages: HashMap<Session, Sent>,
    /// The tool calls still running, by session and entry index.
    pub(crate) tools: HashMap<(Session, usize), SentTool>,
}

impl Streamed {
    pub(crate) fn clear(&mut self) {
        self.messages.clear();
        self.tools.clear();
    }
}

/// The event that brings the UI's copy of entry `i` up to date: only the new text when
/// it extends the message (or the tool output) last sent, else the whole entry; `None`
/// when the UI's copy of a tool already is the entry.
pub(crate) fn entry_event(
    task: &str,
    streamed: &mut Streamed,
    subagent: Session,
    i: usize,
    entry: &AgentEntry,
) -> Option<AgentEvent> {
    let whole = |subagent| AgentEvent::Entry { task: task.to_owned(), subagent, index: i as u32, entry: entry.clone() };
    let text = match entry {
        AgentEntry::Agent { text, .. } | AgentEntry::Thought { text, .. } => Some(text),
        AgentEntry::Tool { .. } => return tool_event(task, streamed, subagent, i, entry),
        _ => None,
    };
    let Some(text) = text else {
        if matches!(entry, AgentEntry::Subagent { .. }) {
            streamed.tools.remove(&(subagent.clone(), i));
        }
        if streamed.messages.get(&subagent).is_some_and(|sent| sent.index == i) {
            streamed.messages.remove(&subagent);
        }
        return Some(whole(subagent));
    };
    match streamed.messages.get(&subagent).and_then(|sent| Some((sent.bytes, sent.utf16, sent.extended(i, text)?))) {
        Some((bytes, from, sent)) => {
            streamed.messages.insert(subagent.clone(), sent);
            Some(AgentEvent::Append {
                task: task.to_owned(),
                subagent,
                index: i as u32,
                from: from as u32,
                text: text[bytes..].to_owned(),
            })
        }
        None => {
            streamed.messages.insert(subagent.clone(), Sent::new(i, text));
            Some(whole(subagent))
        }
    }
}

/// [`entry_event`] for a tool call: the output it grew by while the rest of it is unchanged.
fn tool_event(
    task: &str,
    streamed: &mut Streamed,
    subagent: Session,
    i: usize,
    entry: &AgentEntry,
) -> Option<AgentEvent> {
    let AgentEntry::Tool {
        id,
        title,
        kind,
        status,
        locations,
        images,
        output,
        diffs,
        started_ms,
        ended_ms,
        command,
        compaction,
        raw_command,
        description,
    } = entry
    else {
        return None;
    };
    let call = AgentEntry::Tool {
        id: id.clone(),
        title: title.clone(),
        kind: kind.clone(),
        status: *status,
        locations: locations.clone(),
        images: images.clone(),
        output: None,
        diffs: diffs.clone(),
        started_ms: *started_ms,
        ended_ms: *ended_ms,
        command: command.clone(),
        compaction: compaction.clone(),
        raw_command: raw_command.clone(),
        description: description.clone(),
    };
    let text = output.as_deref().unwrap_or_default();
    let key = (subagent, i);
    if let Some(sent) = streamed.tools.get_mut(&key).filter(|sent| sent.call == call) {
        if let Some(output) = sent.output.extended(i, text) {
            let (bytes, from) = (sent.output.bytes, sent.output.utf16);
            sent.output = output;
            return Some(AgentEvent::ToolOutput {
                task: task.to_owned(),
                subagent: key.0,
                index: i as u32,
                from: from as u32,
                text: text[bytes..].to_owned(),
            });
        }
        if sent.output.is(text) {
            return None;
        }
    }
    if matches!(status, AgentToolStatus::Pending | AgentToolStatus::Running) {
        streamed.tools.insert(key.clone(), SentTool { call, output: Sent::new(i, text) });
    } else {
        streamed.tools.remove(&key);
    }
    Some(AgentEvent::Entry { task: task.to_owned(), subagent: key.0, index: i as u32, entry: entry.clone() })
}
