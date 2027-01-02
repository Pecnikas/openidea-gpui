//! The files under review and what is left of the agent's edits in them.

use super::{
    AgentReviewFile, Author, Changed, Edit, File, Left, Origin, Pending, Stamp, State, Turn, Unheard, Unsaved, Vouched,
    advance, format, hunk_count, read, store, text_hash,
};
use crate::review::baseline::{before_turns, committed_base, on_disk_at_start, unchanged_among, version};
use crate::worktree;
use ide_core::IpcPath;
use ide_vcs::{Checkout, Repo, diff_hunks};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

impl State {
    /// Whether document edits still matter to the queue.
    pub(super) fn active(&self) -> bool {
        !self.files.is_empty()
            || self.turns.values().any(|t| t.enabled)
            || !self.pending.is_empty()
            || self.unsaved.values().any(|u| u.outside.is_some())
    }

    pub(super) fn waits(&self, path: &Path) -> bool {
        self.conflicts(path) || self.pending.iter().any(|p| p.edit.path == path)
    }

    fn conflicts(&self, path: &Path) -> bool {
        self.unsaved.get(path).is_some_and(|u| u.outside.is_some())
    }

    /// The queued files with a change waiting to learn who made it.
    pub(super) fn waiting(&self) -> BTreeSet<PathBuf> {
        self.files.keys().filter(|p| self.waits(p)).cloned().collect()
    }

    pub(super) fn list(&self) -> Vec<AgentReviewFile> {
        self.files
            .iter()
            .filter(|(p, _)| !self.deleted.contains(*p))
            .map(|(path, f)| AgentReviewFile {
                path: IpcPath(path.clone()),
                revision: f.revision,
                new_file: f.base.is_none(),
                hunks: f.hunks,
                pending: self.waits(path),
                unconfirmed: f.base.is_none() && !f.confirmed,
            })
            .collect()
    }

    /// Whether a file the agent changed may enter the queue. One already there is never given up
    /// for the limit: the user has seen it wait.
    fn admits(&mut self, path: &Path, base: Option<&str>, text: &str) -> bool {
        if !self.left_out.contains(path) && self.files.has_room(base, text) {
            return true;
        }
        if self.left_out.insert(path.to_owned()) {
            tracing::warn!("no room in the review queue for {}", path.display());
        }
        // Nothing is compared with it any more.
        for turn in self.turns.values_mut() {
            turn.seen.remove(path);
        }
        false
    }

    pub(super) fn put(&mut self, path: PathBuf, base: Option<String>, text: String) {
        if self.files.get(&path).is_some_and(|f| f.base == base && f.text == text) {
            return;
        }
        self.revision = self.revision.wrapping_add(1);
        let hunks = hunk_count(base.as_deref(), &text) as u32;
        if hunks == 0 {
            self.files.remove(&path);
        } else {
            let previous = self.files.get(&path);
            let confirmed = previous.is_some_and(|f| f.confirmed);
            let format = previous.and_then(|f| f.format.clone());
            self.files.insert(path, File { confirmed, base, text, hunks, revision: self.revision, format });
        }
    }

    pub(super) fn ide_wrote(&mut self, path: PathBuf) {
        let Some(text) = read(&path) else { return };
        self.pending.retain(|p| p.edit.path != path);
        for turn in self.turns.values_mut() {
            turn.seen.insert(path.clone(), text.clone());
        }
        match self.files.get(&path) {
            // Over a file the agent created: what is there now is not its to delete.
            Some(file) if file.base.is_none() => {
                self.files.remove(&path);
                self.revision = self.revision.wrapping_add(1);
            }
            Some(_) => self.change(path, None, text, Author::Other),
            None => {}
        }
    }

    pub(super) fn stamp(&self) -> Stamp {
        (self.revision, self.mid_turn(), self.heads.clone(), self.unsaved.len())
    }

    /// A background command alone does not count: what changes while only it runs is taken
    /// for the user's.
    pub(super) fn mid_turn(&self) -> bool {
        self.turns.values().any(Turn::reviewed)
    }

    /// An undone change may have come back to a file nothing else is watched in.
    pub(super) fn recall(&mut self, path: &Path) {
        let Some(before) = self.removed.text(path).map(str::to_owned) else { return };
        let Some(after) = read(path).filter(|after| *after != before) else { return };
        self.change(path.to_owned(), Some(&before), after, Author::Other);
    }

    pub(super) fn confirm(&mut self, path: &Path) {
        if let Some(file) = self.files.get_mut(path)
            && !file.confirmed
        {
            file.confirmed = true;
            self.revision = self.revision.wrapping_add(1);
            file.revision = self.revision;
        }
    }

    /// Takes the mark off the new files an edit card names by now.
    pub(super) fn confirm_reported(&mut self) {
        if !self.files.values().any(|f| f.base.is_none() && !f.confirmed) {
            return;
        }
        let mut named = Vec::new();
        for turn in self.turns.values() {
            let Some(task) = turn.task.upgrade() else { continue };
            let (cwd, _, _) = task.last_turn();
            named.extend(task.reported_turn_files(&cwd, &cwd).into_iter().map(|rel| cwd.join(rel)));
        }
        for path in named {
            self.confirm(&path);
        }
    }

    pub(super) fn change(&mut self, path: PathBuf, before: Option<&str>, after: String, author: Author) {
        let previous = self.files.get(&path).map(|f| (f.base.clone(), f.text.clone()));
        let format = self.files.get(&path).and_then(|f| f.format.clone());
        let current = previous.as_ref().map_or(before.unwrap_or_default(), |(_, text)| text).to_owned();
        let restored = if author == Author::Agent { None } else { self.removed.restore(&path, &current, &after) };
        self.removed.follow(&path, &current, &after);
        let confirmed = self.files.get(&path).is_some_and(|f| f.confirmed);
        let returned = restored.as_ref().and_then(|r| r.new_file);
        let base = match (&previous, &restored) {
            (_, Some(restored)) if restored.new_file.is_some() => None,
            (Some((base, _)), restored) => {
                let rest = restored.as_ref().map_or(after.as_str(), |r| &r.rest);
                advance(base.as_deref(), &current, rest, author)
            }
            // The file had left the queue: everything but the returned hunks is accepted.
            (None, Some(restored)) => Some(restored.rest.clone()),
            (None, None) if author == Author::Agent => {
                if before != Some(after.as_str()) && !self.admits(&path, before, &after) {
                    return;
                }
                before.map(str::to_owned)
            }
            (None, None) => return,
        };
        if let Some((old, _)) = &previous
            && author != Author::Agent
        {
            self.removed.record(&path, old.as_deref(), &current, &after, confirmed);
        }
        let entered = !self.files.contains_key(&path);
        let text = text_hash(&after);
        self.put(path.clone(), base, after);
        if entered {
            self.take_format(&path);
        } else if !self.files.contains_key(&path) && previous.is_some_and(|(base, _)| base.is_some()) {
            self.left.insert(path.clone(), Left { text, format });
        }
        if returned == Some(true) {
            self.confirm(&path);
        }
    }

    /// Gives the base of a file entering the queue its format. The user's save or Keep of this
    /// very text during the turns says it best. Else two things vouch for one: the base that left
    /// the queue with this text, and the bytes on disk as the earliest turn under way began;
    /// where both speak, they have to agree.
    fn take_format(&mut self, path: &Path) {
        let Some(base) = self.files.get(path).and_then(|f| f.base.as_deref()) else { return };
        if let Some(vouched) = self.vouched.get(path).filter(|v| v.text == text_hash(base)) {
            let format = vouched.format.clone();
            if let Some(file) = self.files.get_mut(path) {
                file.format = format;
            }
            return;
        }
        let left = self.left.get(path).filter(|left| left.text == text_hash(base)).map(|left| left.format.clone());
        let earliest = self.turns.values().filter(|t| t.rel(path).is_some()).min_by_key(|t| t.order);
        let found = earliest
            .and_then(|turn| on_disk_at_start(turn, path, &mut self.checkouts))
            .filter(|(text, _)| text == base)
            .map(|(_, format)| format);
        let format = match (left, found) {
            (Some(left), Some(found)) => left.filter(|left| *left == found),
            (Some(left), None) => left,
            (None, found) => found,
        };
        if let Some(file) = self.files.get_mut(path) {
            file.format = format;
        }
    }

    /// The user's `bytes` are on disk: the source of the base should the agent change them.
    /// A queued file has its base already, and may hold the agent's lines.
    pub(super) fn vouch(&mut self, path: &Path, bytes: &[u8]) {
        if self.turns.is_empty() || self.files.contains_key(path) {
            return;
        }
        match format::decode(bytes) {
            Some((text, format)) => {
                self.vouched.insert(path.to_owned(), Vouched { text: text_hash(&text), format: Some(format) });
            }
            None => {
                self.vouched.remove(path);
            }
        }
    }

    /// The same text written another way since the user's: by someone else.
    fn check_vouched(&mut self, path: &Path, text: &str) {
        if let Some(vouched) = self.vouched.get_mut(path)
            && vouched.text == text_hash(text)
            && vouched.format != format::Format::of(path)
        {
            vouched.format = None;
        }
    }

    /// A file written another way with the same text has nothing to review, yet no later turn
    /// may take what it finds there for the original.
    fn remember_rewritten(&mut self, path: &Path, text: &str) {
        let earliest = self.turns.values().filter(|t| t.rel(path).is_some()).min_by_key(|t| t.order);
        if !self.files.contains_key(path)
            && let Some((found, format)) = earliest.and_then(|turn| on_disk_at_start(turn, path, &mut self.checkouts))
            && found == text
            && format::Format::of(path).is_some_and(|now| now != format)
        {
            self.left.insert(path.to_owned(), Left { text: text_hash(text), format: Some(format) });
        }
    }

    /// Whether what the file held before the agent is known to the byte. That the document
    /// writes those bytes is asked apart, by `saves_same`.
    pub(super) fn exact(&self, path: &Path) -> bool {
        let Some(File { base: Some(base), format, .. }) = self.files.get(path) else { return true };
        // A replacement character stands for bytes that are lost.
        !base.contains('\u{fffd}') && format.is_some()
    }

    /// The text at `path` to compare with the queue; `None` also while an edit the queue knows is
    /// still being written.
    fn on_disk(&self, path: &Path, unheard: &mut Unheard) -> Option<String> {
        if self.unwritten.contains(path) { None } else { unheard.read(path) }
    }

    /// Takes in what another program wrote where no watcher of the project looks.
    pub(super) fn catch_up(&mut self, path: &Path, unheard: &mut Unheard) {
        if self.unsaved.contains_key(path) || self.pending.iter().any(|p| p.edit.path == path) {
            return;
        }
        let Some(file) = self.files.get(path) else { return };
        let Some(after) = self.on_disk(path, unheard).filter(|text| *text != file.text) else { return };
        let before = file.text.clone();
        self.edit(Edit { path: path.to_owned(), origin: Origin::Disk, absent: false, before, after });
    }

    /// A buffer thrown away (closed without saving, or gone with the process) leaves the queue
    /// as if it was never typed: its file goes back to what it holds.
    fn give_up(&mut self, path: PathBuf) {
        let Some(unsaved) = self.unsaved.remove(&path) else { return };
        let Some(after) = read(&path) else { return };
        for turn in self.turns.values_mut() {
            turn.seen.insert(path.clone(), after.clone());
        }
        let edit = Edit { path, origin: Origin::Disk, absent: false, before: String::new(), after };
        self.reload(edit, unsaved);
    }

    pub(super) fn give_up_buffers(&mut self) {
        for path in self.unsaved.keys().cloned().collect::<Vec<_>>() {
            self.give_up(path);
        }
    }

    /// A queued new file is gone from disk (Redo of an Undo, the user's delete): should the
    /// same text come back, it is the agent's again, with what was known of its author.
    pub(super) fn forget_deleted(&mut self, path: &Path) {
        if let Some(file) = self.files.remove(path)
            && file.base.is_none()
        {
            self.removed.record(path, None, &file.text, "", file.confirmed);
            for turn in self.turns.values_mut() {
                turn.seen.remove(path);
            }
        }
    }

    fn attribute(&self, path: &Path, enabled: &BTreeSet<String>, tool: bool, modified: Option<f64>) -> Option<Author> {
        let mut reported = Vec::new();
        let mut likely = tool;

        for (id, turn) in &self.turns {
            let Some(task) = turn.task.upgrade() else { continue };
            let (cwd, _, _) = task.last_turn();
            if task.reported_turn_files(&cwd, &cwd).iter().any(|rel| cwd.join(rel) == path) {
                reported.push(id);
            }
            let state = task.state.lock();
            let entries = &state.history.conversation.main.entries;
            let windows = crate::task::turn::checkout::turn_starts(entries).last().and_then(|&i| {
                let crate::AgentEntry::User { sent_ms, .. } = &entries[i] else { return None };
                crate::task::turn::checkout::unreported_writes(&entries[i..], *sent_ms)
            });
            likely |= windows.zip(modified).is_none_or(|(w, m)| !w.written_by_others(m, crate::task::now_ms()));
        }
        let on = if let [id] = reported.as_slice() { enabled.contains(*id) } else { !enabled.is_empty() };
        if !on {
            Some(Author::Other)
        } else if likely || !reported.is_empty() {
            Some(Author::Agent)
        } else {
            None
        }
    }

    pub(super) fn edit(&mut self, edit: Edit) {
        if edit.origin == Origin::Closed {
            return self.give_up(edit.path);
        }
        if edit.origin == Origin::Disk && self.turns.values().any(|turn| turn.seen.get(&edit.path) == Some(&edit.after))
        {
            return;
        }
        for turn in self.turns.values_mut() {
            turn.seen.insert(edit.path.clone(), edit.after.clone());
        }
        match edit.origin {
            Origin::User => {
                // The first edit of a clean buffer: what it held is what the file held. The
                // file itself may have moved on by the time this runs.
                let base = self.files.get(&edit.path).map(|f| f.base.clone());
                self.unsaved.entry(edit.path.clone()).or_insert_with(|| Unsaved {
                    disk: edit.before.clone(),
                    base,
                    outside: None,
                });
            }
            Origin::Save => {
                self.unsaved.remove(&edit.path);
                return;
            }
            Origin::Disk => {
                if let Some(unsaved) = self.unsaved.remove(&edit.path)
                    && unsaved.disk != edit.before
                {
                    return self.reload(edit, unsaved);
                }
            }
            // `Closed` has returned above.
            Origin::AgentTool | Origin::Ide | Origin::Closed => {}
        }
        let enabled = self.turns.iter().filter(|(_, t)| t.reviewed()).map(|(id, _)| id.clone()).collect();
        let modified = (edit.origin == Origin::Disk)
            .then(|| std::fs::metadata(&edit.path).ok().map(|m| ide_vfs::mtime_ms(&m)))
            .flatten();
        let author = if matches!(edit.origin, Origin::Disk | Origin::AgentTool) {
            self.attribute(&edit.path, &enabled, edit.origin == Origin::AgentTool, modified)
        } else {
            Some(Author::Other)
        };
        if author == Some(Author::Other) && matches!(edit.origin, Origin::Disk | Origin::Ide) {
            let written = text_hash(&edit.after);
            if self.vouched.get(&edit.path).is_some_and(|v| v.text != written) {
                self.vouched.remove(&edit.path);
            }
        }
        if author.is_none() || self.pending.iter().any(|p| p.edit.path == edit.path) {
            self.pending.push(Pending { edit, modified, since: Instant::now(), enabled });
        } else if let Some(author) = author {
            let tool = (edit.origin == Origin::AgentTool).then(|| edit.path.clone());
            self.change(edit.path, (!edit.absent).then_some(edit.before.as_str()), edit.after, author);
            if let Some(path) = tool {
                self.confirm(&path);
            }
        }
    }

    /// The user gave up an unsaved buffer for what the file holds: the change is the file's,
    /// from what it held when the buffer last matched it.
    fn reload(&mut self, edit: Edit, unsaved: Unsaved) {
        match unsaved.base {
            Some(base) => {
                let left = !self.files.contains_key(&edit.path);
                let format = self.files.get(&edit.path).and_then(|f| f.format.clone());
                let had_base = base.is_some();
                self.put(edit.path.clone(), base, unsaved.disk.clone());
                if left {
                    self.take_format(&edit.path);
                } else if had_base && !self.files.contains_key(&edit.path) {
                    let text = text_hash(&unsaved.disk);
                    self.left.insert(edit.path.clone(), Left { text, format });
                }
            }
            None => {
                self.files.remove(&edit.path);
            }
        }
        if edit.after == unsaved.disk {
            return;
        }
        // Attributed when it was written, while the turn's records were at hand.
        let author = match unsaved.outside {
            Some((text, Some(author))) if text == edit.after => author,
            _ => {
                let enabled = self.turns.iter().filter(|(_, t)| t.reviewed()).map(|(id, _)| id.clone()).collect();
                let modified = std::fs::metadata(&edit.path).ok().map(|m| ide_vfs::mtime_ms(&m));
                self.attribute(&edit.path, &enabled, false, modified).unwrap_or(Author::Other)
            }
        };
        self.change(edit.path, Some(&unsaved.disk), edit.after, author);
    }

    /// Notes what was written under an unsaved buffer: the queue keeps the buffer's text until
    /// the user chooses a version.
    pub(super) fn written_under(&mut self, path: &Path) {
        let enabled = self.turns.iter().filter(|(_, t)| t.reviewed()).map(|(id, _)| id.clone()).collect();
        let modified = std::fs::metadata(path).ok().map(|m| ide_vfs::mtime_ms(&m));
        let author = self.attribute(path, &enabled, false, modified);
        let Some(unsaved) = self.unsaved.get_mut(path) else { return };
        let Some(text) = read(path) else { return };
        if text == unsaved.disk {
            unsaved.outside = None;
        } else if unsaved.outside.as_ref().is_none_or(|(seen, _)| *seen != text) {
            unsaved.outside = Some((text, author));
        }
    }

    pub(super) fn flush(&mut self, finish: bool) {
        for pending in std::mem::take(&mut self.pending) {
            let e = &pending.edit;
            let author = match e.origin {
                Origin::Disk | Origin::AgentTool => {
                    self.attribute(&e.path, &pending.enabled, e.origin == Origin::AgentTool, pending.modified)
                }
                _ => Some(Author::Other),
            };
            if !finish
                && (author.is_none() && pending.since.elapsed() < Duration::from_secs(2)
                    || self.pending.iter().any(|p| p.edit.path == e.path))
            {
                self.pending.push(pending);
                continue;
            }
            let e = pending.edit;
            let tool = (e.origin == Origin::AgentTool).then(|| e.path.clone());
            self.change(e.path, (!e.absent).then_some(e.before.as_str()), e.after, author.unwrap_or(Author::Other));
            if let Some(path) = tool {
                self.confirm(&path);
            }
        }
    }
}

impl State {
    pub(super) fn head(&mut self, repo: &Repo) {
        if self.commits.get(repo.root()).is_some_and(|gate| gate.is_locked()) {
            return;
        }
        let Ok((_, head)) = repo.head() else { return };
        self.apply_head(repo, head, false);
    }

    pub(super) fn apply_head(&mut self, repo: &Repo, head: Option<String>, ide: bool) {
        let root = dunce::canonicalize(repo.root()).unwrap_or_else(|_| repo.root().to_owned());
        self.repos.insert(root, store::Mark::of(repo, head.clone()));
        let Some(old) = self.heads.insert(repo.root().to_owned(), head.clone()) else { return };
        if old == head {
            return;
        }
        let operation = repo.head_operation(old.as_deref(), head.as_deref());
        let moved = !ide
            && operation
                .as_deref()
                .is_some_and(|s| ["checkout", "reset", "pull", "rebase", "merge"].iter().any(|p| s.starts_with(p)));
        if moved {
            if let (Some(a), Some(b)) = (&old, &head)
                && let Ok(files) = repo.diff_revisions(a, b)
            {
                let paths: Vec<_> = files.into_iter().map(|file| repo.root().join(file.path)).collect();
                self.checkouts.ask(repo, paths.iter().cloned(), b);
                self.checkouts.ask(repo, paths.iter().filter(|p| self.files.contains_key(*p)).cloned(), a);
                let filtered: Vec<_> =
                    paths.iter().filter(|p| self.checkouts.get(repo, p, b) == Checkout::Unknown).cloned().collect();
                let unchanged = unchanged_among(repo, &filtered, b);
                for path in paths {
                    if self.unsaved.contains_key(&path) {
                        continue;
                    }
                    let Some(text) = read(&path) else { continue };
                    let filtered = filtered.contains(&path);
                    let committed = if filtered {
                        unchanged.contains(&path)
                    } else {
                        version(&mut self.checkouts, repo, &path, b).is_some_and(|committed| committed == text)
                    };
                    if committed {
                        self.pending.retain(|p| p.edit.path != path);
                        for turn in self.turns.values_mut() {
                            turn.seen.insert(path.clone(), text.clone());
                        }
                        if filtered {
                            self.left.remove(&path);
                            if self.files.contains_key(&path) {
                                self.put(path, Some(text.clone()), text);
                            }
                        } else if let Some(file) = self.files.get(&path) {
                            // A checkout can carry an unchanged hunk while replacing other lines.
                            let base = advance(file.base.as_deref(), &file.text, &text, Author::Other);
                            let Some(previous) = version(&mut self.checkouts, repo, &path, a) else { continue };
                            let next = committed_base(base.as_deref().unwrap_or_default(), &text, &previous, &text);
                            self.put(path.clone(), (base.is_some() || !next.is_empty()).then_some(next), text);
                            if !self.files.contains_key(&path) {
                                self.left.remove(&path);
                            }
                        }
                    }
                }
            }
            return;
        }
        if !ide && (!self.turns.is_empty() || !self.background.is_empty()) {
            return;
        }
        let Some(new) = head else { return };
        let queued: Vec<_> = self.files.keys().filter(|p| p.starts_with(repo.root())).cloned().collect();
        self.checkouts.ask(repo, queued.iter().cloned(), &new);
        if let Some(old) = &old {
            self.checkouts.ask(repo, queued.iter().cloned(), old);
        }
        // Without the filter a file's versions cannot be compared. A commit that changed it
        // and left nothing of it to commit took all of it.
        let filtered: Vec<_> =
            queued.iter().filter(|p| self.checkouts.get(repo, p, &new) == Checkout::Unknown).cloned().collect();
        let blob = |path: &Path, rev: &str| repo.file_bytes_at(path, Some(rev)).ok().flatten();
        let taken: Vec<_> =
            filtered.iter().filter(|p| old.as_deref().and_then(|old| blob(p, old)) != blob(p, &new)).cloned().collect();
        let unchanged = unchanged_among(repo, &taken, &new);
        for path in queued {
            if filtered.contains(&path) {
                if unchanged.contains(&path) {
                    let text = self.files[&path].text.clone();
                    self.left.remove(&path);
                    self.put(path, Some(text.clone()), text);
                }
                continue;
            }
            let before = match old.as_deref().map(|rev| version(&mut self.checkouts, repo, &path, rev)) {
                Some(None) => continue,
                before => before.flatten(),
            };
            let Some(after) = version(&mut self.checkouts, repo, &path, &new) else { continue };
            let f = &self.files[&path];
            let base = f.base.as_deref().unwrap_or_default();
            let next = committed_base(base, &f.text, &before.unwrap_or_default(), &after);
            if next != base {
                self.put(path.clone(), Some(next), f.text.clone());
                if !self.files.contains_key(&path) {
                    self.left.remove(&path);
                }
            }
        }
    }

    /// Records a turn found under way; `false` when its start has recorded it meanwhile. Making `turn` asks Git, and
    /// the agent may be writing already: the record of the start, on review, has to stay.
    pub(super) fn join(&mut self, id: &str, turn: Turn) -> bool {
        if self.turns.contains_key(id) {
            return false;
        }
        self.turns.insert(id.to_owned(), turn);
        true
    }

    /// Whether no other turn is on review. Beside one, what changed is its agent's: a second
    /// look at the checkout would take for seen what that agent wrote since the first.
    pub(super) fn alone(&self, id: &str) -> bool {
        !self.turns.iter().any(|(other, turn)| other != id && turn.reviewed())
    }

    /// The checkpoint is taken while the session starts, the prompt sent later: whatever
    /// changed in between was on disk before the agent was asked, whoever wrote it.
    pub(super) fn take_as_before_prompt(&mut self, id: &str, changed: BTreeSet<String>) {
        if !self.alone(id) {
            return;
        }
        let Some(at) = self.turns.get(id).and_then(|turn| turn.at.clone()) else { return };
        let mut gone = Vec::new();
        for rel in changed {
            let path = at.base.join(&rel);
            if let Some(text) = read(&path) {
                if let Ok(bytes) = std::fs::read(&path) {
                    self.vouch(&path, &bytes);
                }
                if let Some(turn) = self.turns.get_mut(id) {
                    turn.seen.insert(path, text);
                }
            } else if matches!(path.try_exists(), Ok(false)) {
                gone.push(rel);
            }
        }
        // Deleted by now: one the agent makes there is new.
        if !gone.is_empty()
            && let Some(turn) = self.turns.get_mut(id)
        {
            let start = Arc::make_mut(&mut turn.start);
            for rel in gone {
                start.before.insert(rel, None);
            }
        }
    }

    /// `changed` was read before the queue was locked. It only says where to look: the texts are
    /// read here. A turn missing from it began since, after whatever this scan is for.
    pub(super) fn scan(
        &mut self,
        at: &worktree::TurnRepos,
        paths: &[PathBuf],
        full: bool,
        open: &BTreeSet<PathBuf>,
        changed: &Changed,
        unheard: &mut Unheard,
    ) {
        let mut candidates: BTreeSet<_> = self.files.keys().cloned().collect();
        candidates.extend(self.removed.paths().filter(|p| full || paths.contains(*p)).cloned());
        for turn in self.turns.values_mut() {
            let Some(task) = turn.task.upgrade() else { continue };
            let (cwd, _, _) = task.last_turn();
            if let Some(changed) = changed.get(&turn.order)
                && let Some(own) = &turn.at
            {
                turn.ignored_changed |= changed.iter().any(|p| p == ".gitignore" || p.ends_with("/.gitignore"));
                candidates.extend(changed.iter().map(|p| own.base.join(p)));
            }
            candidates.extend(task.reported_turn_files(&cwd, &at.base).into_iter().map(|p| at.base.join(p)));
        }
        let missing: Vec<_> = candidates.iter().filter(|p| matches!(p.try_exists(), Ok(false))).cloned().collect();
        for path in &missing {
            if self.files.contains_key(path) && self.deleted.insert(path.clone()) {
                self.revision = self.revision.wrapping_add(1);
            }
        }
        // Documents dropped without being closed take their buffers with them too.
        for path in self.unsaved.keys().filter(|p| !open.contains(*p)).cloned().collect::<Vec<_>>() {
            self.give_up(path);
        }
        for path in candidates {
            if self.unsaved.contains_key(&path) {
                self.written_under(&path);
                continue;
            }
            if open.contains(&path) || missing.contains(&path) || at.owner(&path).is_none() {
                continue;
            }
            if self.left_out.contains(&path) {
                continue;
            }
            if !dunce::canonicalize(&path).is_ok_and(|canonical| canonical.starts_with(&at.base)) {
                continue;
            }
            let Some(text) = self.on_disk(&path, unheard) else { continue };
            self.check_vouched(&path, &text);
            if self.deleted.remove(&path) {
                self.revision = self.revision.wrapping_add(1);
            }
            if self.turns.values().any(|t| t.seen.get(&path) == Some(&text)) {
                continue;
            }
            let mut prior = self.files.get(&path).map(|f| Some(f.text.clone()));
            if prior.is_none() {
                prior = self.removed.text(&path).map(|text| Some(text.to_owned()));
            }
            if prior.is_none() {
                prior = self.turns.values().find_map(|t| t.seen.get(&path).cloned().map(Some));
            }
            if prior.is_none() {
                if self.turns.values().any(|t| t.rel(&path).is_some_and(|rel| t.start.unknown.contains(&rel))) {
                    continue;
                }
                prior = before_turns(&self.turns, &path, &mut self.checkouts);
            }
            if prior == Some(None) {
                let source = missing.iter().find(|p| self.files.get(*p).is_some_and(|f| similar(&f.text, &text)));
                if let Some(old) = source
                    && let Some(mut file) = self.files.remove(old)
                {
                    self.deleted.remove(old);
                    prior = Some(Some(file.text.clone()));
                    self.revision = self.revision.wrapping_add(1);
                    file.revision = self.revision;
                    self.files.insert(path.clone(), file);
                } else if let [old] = missing.as_slice()
                    && let Some(Some(base)) = before_turns(&self.turns, old, &mut self.checkouts)
                    && similar(&base, &text)
                {
                    prior = Some(Some(base));
                }
            }
            let Some(before) = prior else {
                tracing::warn!("unknown review baseline for {}", path.display());
                continue;
            };
            if before.as_ref() == Some(&text) {
                self.remember_rewritten(&path, &text);
                continue;
            }
            self.edit(Edit {
                path,
                origin: Origin::Disk,
                absent: before.is_none(),
                before: before.unwrap_or_default(),
                after: text,
            });
        }
    }
}

/// `path` as the queue names it, itself not followed should it be a link.
pub(super) fn known_as(path: &Path) -> PathBuf {
    let real = path
        .parent()
        .zip(path.file_name())
        .and_then(|(parent, name)| Some(dunce::canonicalize(parent).ok()?.join(name)));
    real.unwrap_or_else(|| path.to_owned())
}

/// The files at or under `path`, by the names the queue knows them by. Links are not followed:
/// what they point at did not move with `path`, and may lead anywhere.
pub(super) fn files_under(path: &Path) -> Vec<PathBuf> {
    let mut left = vec![known_as(path)];
    let mut files = Vec::new();
    while let Some(path) = left.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        if meta.is_file() {
            files.push(path);
        } else if meta.is_dir()
            && let Ok(entries) = std::fs::read_dir(&path)
        {
            left.extend(entries.flatten().map(|e| e.path()));
        }
    }
    files
}

fn similar(a: &str, b: &str) -> bool {
    let changed: usize = diff_hunks(a, b).iter().map(|h| (h.lines + h.old_lines) as usize).sum();
    changed * 2 <= a.lines().count() + b.lines().count()
}

// ACP notifications and session teardown are synchronous. The next notification
// must not overtake the disk or HEAD sample at this boundary.
pub(super) fn ordered_update(update: impl FnOnce()) {
    if tokio::runtime::Handle::try_current()
        .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
    {
        tokio::task::block_in_place(update);
    } else {
        update();
    }
}
