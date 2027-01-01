//! The text an edit is compared with.

use super::{Turn, format};
use crate::review::checkouts::Checkouts;
use crate::worktree;
use ide_core::IdeError;
use ide_core::error::ErrorKind;
use ide_vcs::{Checkout, Repo, diff_hunks};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What `turn` recorded of `path`: `None` when it covers no such path, `Some(None)` when what
/// was there is unknown, `Some(Some(None))` when there was no file.
pub(super) fn original(turn: &Turn, path: &Path, checkouts: &mut Checkouts) -> Option<Option<Option<String>>> {
    let at = turn.at.as_deref()?;
    let rel = turn.rel(path)?;
    let repo = at.owner(path)?;
    // A repository below that the turn did not list tracks files this record knows nothing of.
    let unlisted = path.ancestors().skip(1).take_while(|dir| *dir != repo.root()).any(|dir| dir.join(".git").exists());
    Some(if unlisted { None } else { recorded(at, turn, repo, &rel, path, checkouts) })
}

fn recorded(
    at: &worktree::TurnRepos,
    turn: &Turn,
    repo: &Repo,
    rel: &str,
    path: &Path,
    checkouts: &mut Checkouts,
) -> Option<Option<String>> {
    if turn.start.unknown.contains(rel) {
        return None;
    }
    let saved = worktree::saved_at_turn_start(rel, &turn.start, &turn.dir).ok()?;
    let entry = worktree::at_turn_start(at, rel, &turn.start, &turn.dir).ok()?;
    if let Some(entry) = entry {
        if entry.is_link() || entry.bytes.len() as u64 > worktree::SAVED_MAX || ide_vfs::looks_binary(&entry.bytes) {
            return None;
        }
        let bytes = match saved {
            Some(_) => entry.bytes,
            // A committed blob is not what the file held when Git converts it on checkout.
            None => match worktree::committed_at_turn_start(at, rel, &turn.start) {
                Some((repo, head, file)) if !turn.filtered(repo, &file) => match checkouts.get(repo, &file, head) {
                    Checkout::Bytes(bytes) => bytes,
                    // Only an external filter knows, and review runs none: the change is
                    // listed with nothing of the old text known, and Undo refuses it.
                    _ => return Some(Some(String::new())),
                },
                _ => return Some(Some(String::new())),
            },
        };
        return format::decode(&bytes).map(|(text, _)| Some(text));
    }
    if worktree::existed_at_turn_start(at, rel, &turn.start).ok()? {
        return None;
    }
    // Not listed and not committed: new, unless it was only hidden from Git then.
    if !turn.start.before.contains_key(rel) {
        let rules = turn.rules.get(repo.root())?;
        if turn.ignored_changed
            || worktree::is_regenerated(rel)
            || checkouts.ignored(repo, path)?
            || rules.is_none()
            || rules != checkouts.rules(repo)
        {
            return None;
        }
    }
    Some(None)
}

/// The file as it was before the turns (`Some(None)`: there was none, `None`: unknown).
pub(super) fn before_turns(
    turns: &BTreeMap<String, Turn>,
    path: &Path,
    checkouts: &mut Checkouts,
) -> Option<Option<String>> {
    let mut newest: Vec<_> = turns.values().collect();
    newest.sort_by_key(|t| std::cmp::Reverse(t.order));
    let records: Vec<_> = newest.into_iter().filter_map(|t| original(t, path, checkouts)).collect();
    // An older text stands for nothing once a later turn could not tell what was there.
    match records.first()?.as_ref()? {
        Some(text) => Some(Some(text.clone())),
        // Undo deletes a file that was not there: every turn has to agree that it was not.
        None => records.iter().all(|r| *r == Some(None)).then_some(None),
    }
}

/// The text and format `path` had on disk as `turn` began, when its bytes are known.
pub(super) fn on_disk_at_start(
    turn: &Turn,
    path: &Path,
    checkouts: &mut Checkouts,
) -> Option<(String, format::Format)> {
    let at = turn.at.as_deref()?;
    let rel = turn.rel(path)?;
    if turn.start.unknown.contains(&rel) {
        return None;
    }
    let bytes = match worktree::saved_at_turn_start(&rel, &turn.start, &turn.dir).ok()? {
        Some(entry) => entry.filter(|entry| !entry.is_link())?.bytes,
        // Unchanged then: what Git writes for the commit, if that is as long as the file was.
        // Attributes or settings changed since would otherwise pass for what was there.
        None => {
            let (repo, head, file) = worktree::committed_at_turn_start(at, &rel, &turn.start)?;
            let record = turn.index.get(repo.root())?;
            let tracked = file.strip_prefix(repo.root()).ok()?.to_str()?;
            let Checkout::Bytes(bytes) = checkouts.get(repo, &file, head) else { return None };
            if turn.filtered(repo, &file) || record.sizes.get(tracked) != Some(&(bytes.len() as u64)) {
                return None;
            }
            bytes
        }
    };
    format::decode(&bytes)
}

/// The file at `rev` as text of the working tree; empty when absent there, `None` when
/// unknown.
pub(super) fn version(checkouts: &mut Checkouts, repo: &Repo, path: &Path, rev: &str) -> Option<String> {
    match checkouts.get(repo, path, rev) {
        Checkout::Absent => Some(String::new()),
        Checkout::Bytes(bytes) => Some(format::decode(&bytes)?.0),
        Checkout::Unknown => None,
    }
}

pub(super) fn unchanged_among(repo: &Repo, paths: &[PathBuf], rev: &str) -> BTreeSet<PathBuf> {
    if paths.is_empty() {
        return BTreeSet::new();
    }
    repo.unchanged_since(paths, rev).unwrap_or_default()
}

pub(super) fn inexact(path: &Path) -> IdeError {
    let message = format!(
        "{} cannot be put back exactly: its encoding, BOM or line endings changed, \
         or its earlier text cannot be read in full",
        path.display()
    );
    IdeError::invalid(message)
}

pub(super) fn moved(path: &Path) -> IdeError {
    let message = format!("{} no longer leads to the file that was changed", path.display());
    IdeError::new(ErrorKind::OutOfSync, message)
}

pub(super) fn committed_base(base: &str, current: &str, old: &str, new: &str) -> String {
    if old == new {
        return base.to_owned();
    }
    if new == current && old == base {
        return current.to_owned();
    }
    let changes = diff_hunks(old, new);
    let remaining = diff_hunks(new, current);
    let mut previous = None;
    let mut result: Vec<_> = base.split_inclusive('\n').collect();
    let text: Vec<_> = current.split_inclusive('\n').collect();
    for h in diff_hunks(base, current).into_iter().rev() {
        let start = h.old_start as usize;
        if h.lines == 0
            && let Some(rest) = remaining.iter().find(|r| r.lines == 0 && r.start == h.start)
        {
            // Both deletions share a gap in the current text. Only the lines
            // removed from the previous version of that gap were committed.
            let prior = previous.get_or_insert_with(|| diff_hunks(old, current));
            if prior.iter().any(|p| p.lines == 0 && p.start == h.start && p.old_text == h.old_text) {
                let mut deleted = h.old_text.split_inclusive('\n');
                if rest.old_text.split_inclusive('\n').all(|line| deleted.any(|d| d == line)) {
                    result.splice(start..start + h.old_lines as usize, rest.old_text.split_inclusive('\n'));
                }
            }
            continue;
        }
        let mut accepted = Vec::new();
        // A line already present in the previous commit stays pending, even on amend.
        for line in h.start..h.start + h.lines.max(1) {
            let mut mapped = i64::from(line);
            let mut present = true;
            for r in &remaining {
                if r.start + r.lines <= line {
                    mapped += i64::from(r.old_lines) - i64::from(r.lines);
                } else if r.start <= line {
                    present = false;
                }
            }
            if present
                && changes.iter().any(|c| {
                    let start = i64::from(c.start);
                    if h.lines == 0 {
                        // A replacement at the gap may only change its neighbour.
                        let removed: Vec<_> = c.old_text.split_inclusive('\n').collect();
                        let deleted = &result[h.old_start as usize..(h.old_start + h.old_lines) as usize];
                        mapped >= start
                            && mapped <= start + i64::from(c.lines)
                            && removed.windows(deleted.len()).any(|lines| lines == deleted)
                    } else {
                        mapped >= start && mapped < start + i64::from(c.lines)
                    }
                })
            {
                accepted.push(line);
            }
        }
        // Base lines the commit left in `HEAD`: with sides of unequal length, which new line
        // stands for which old one is unknown, so these are not given up.
        let kept: Vec<_> = result[start..start + h.old_lines as usize]
            .iter()
            .copied()
            .filter(|line| h.old_lines != h.lines && new.split_inclusive('\n').any(|n| n == *line))
            .collect();
        if accepted.len() == h.lines.max(1) as usize {
            let replacement = text[h.start as usize..(h.start + h.lines) as usize].iter().copied();
            // Those the working text no longer has are a removal still to decide on.
            let removed = kept
                .into_iter()
                .filter(|line| remaining.iter().any(|r| r.old_text.split_inclusive('\n').any(|gone| gone == *line)));
            let replacement: Vec<_> = replacement.chain(removed).collect();
            result.splice(start..start + h.old_lines as usize, replacement);
        } else {
            for line in accepted.into_iter().rev() {
                let offset = line - h.start;
                if offset < h.old_lines && !kept.contains(&result[start + offset as usize]) {
                    result[start + offset as usize] = text[line as usize];
                } else {
                    result.insert(start + (offset.min(h.old_lines)) as usize, text[line as usize]);
                }
            }
        }
    }
    result.concat()
}
