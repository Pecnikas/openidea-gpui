//! Commit history (topological walk) and per-commit changed files via gitoxide.

mod changes;
mod decorations;
mod indexed;
mod select;
mod signatures;
#[cfg(test)]
mod tests;
mod visibility;

use crate::api::Repo;
use crate::model::history::{Commit, LogQuery};
use crate::repo::{gx, resolve};
pub(crate) use changes::{commit_file_change, commit_files, commit_selection_changes, commits_changes};
pub(super) use decorations::decorations;
#[cfg(test)]
pub(super) use decorations::decorations_scans;
use gix::ObjectId;

use ide_core::{CancellationToken, IdeError, IdeResult};
use indexed::{log_indexed, log_indexed_rows, materialize_row};
use redb::ReadableDatabase;
use select::lock;
pub(crate) use signatures::{LogSignatureCache, log_signatures};
use std::collections::HashSet;

/// Source-side commits that have no equivalent on the target branch.
pub(crate) fn not_cherry_picked(
    r: &Repo,
    source: &str,
    target: &str,
    cancel: &CancellationToken,
) -> IdeResult<Option<Vec<String>>> {
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let repo = r.gix()?;
    let Some(source) = comparison_tip(&repo, source)? else { return Ok(None) };
    let Some(target) = comparison_tip(&repo, target)? else { return Ok(None) };
    if source == target {
        return Ok(Some(Vec::new()));
    }
    let out = crate::cli::run_cancellable(r.root(), &["cherry", "--no-abbrev", &target, &source], cancel)?;
    let mut unmatched =
        out.stdout_str().lines().filter_map(|line| line.strip_prefix("+ ").map(str::to_owned)).collect::<HashSet<_>>();
    if unmatched.is_empty() {
        return Ok(Some(Vec::new()));
    }

    // A pick resolved with conflicts can have a different patch-id. Match the recorded
    // origin or the original author, author time and message on the other side.
    let range = format!("{target}...{source}");
    let history = crate::cli::run_cancellable(
        r.root(),
        &[
            "log",
            "--left-right",
            "--no-merges",
            "--no-notes",
            "--no-show-signature",
            "-z",
            "--format=%m%H%x00%an%x00%ae%x00%at%x00%B",
            &range,
            "--",
        ],
        cancel,
    )?;
    let fields: Vec<_> = history.stdout.split(|byte| *byte == 0).collect();
    let records = fields.as_chunks::<5>().0.iter();
    let mut target_metadata = HashSet::new();
    for row in records.clone().filter(|row| row[0].starts_with(b"<")) {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        target_metadata.insert(&row[1..]);
        if let Some(origin) = String::from_utf8_lossy(row[4])
            .trim_end()
            .lines()
            .last()
            .and_then(|line| line.strip_prefix("(cherry picked from commit "))
            .and_then(|line| line.strip_suffix(')'))
        {
            unmatched.remove(origin);
        }
    }
    for row in records.filter(|row| row[0].starts_with(b">")) {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        if target_metadata.contains(&row[1..]) {
            unmatched.remove(String::from_utf8_lossy(&row[0][1..]).as_ref());
        }
    }
    let mut commits: Vec<_> = unmatched.into_iter().collect();
    commits.sort_unstable();
    Ok(Some(commits))
}

fn comparison_tip(repo: &gix::Repository, rev: &str) -> IdeResult<Option<String>> {
    if rev != "HEAD" && !rev.starts_with("refs/") {
        for namespace in ["heads", "remotes"] {
            let name = format!("refs/{namespace}/{rev}");
            if let Some(mut reference) = repo.try_find_reference(name.as_str()).map_err(gx)? {
                return reference.peel_to_id().map(|id| Some(id.to_string())).map_err(gx);
            }
        }
    }
    Ok(resolve(repo, rev).ok().map(|id| id.to_string()))
}

pub(crate) fn log(r: &Repo, q: &LogQuery, cancel: &CancellationToken) -> IdeResult<Vec<Commit>> {
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    if q.list_only {
        // Its own index: a list neither waits for a Log that is loading nor changes its caches.
        return log_indexed(r, q, cancel, &Default::default());
    }
    let result = if q.summary_only {
        let mut all = q.clone();
        all.skip = 0;
        all.limit = 0;
        all.seek = None;
        all.retain_until = None;
        all.request = None;
        all.stop_at = None;
        let repo = r.gix()?;
        // The view is cached under these decorations: mark it for their HEAD, not the one
        // checked out when the walk ends.
        let (decorations, head, generation) = r.ref_decorations(&repo)?;
        let shallow_vec =
            repo.shallow_commits().map_err(gx)?.map(|ids| ids.iter().copied().collect::<Vec<_>>()).unwrap_or_default();
        let shallow: HashSet<ObjectId> = shallow_vec.iter().copied().collect();
        let query = serde_json::to_string(&all).map_err(gx)?;
        let (key, cached) = {
            let mut index = lock(&r.log_index);
            index.mailmap(&repo, r);
            let key = format!("{query}:{generation}:{}:{shallow_vec:?}", index.mailmap_generation);
            let cached = index.views.get(&key).cloned();
            (key, cached)
        };
        let view = if let Some(cached) = cached {
            cached
        } else {
            // Immutable metadata is reused across roots, filters, merges and ref changes.
            all.request = q.request;
            let rows = std::sync::Arc::new(crate::log::log_index::IndexedView::new(log_indexed_rows(
                r,
                &all,
                head,
                cancel,
                &r.log_index,
            )?));
            let mut index = lock(&r.log_index);
            if index.views.len() >= 4 {
                index.views.clear();
            }
            index.views.insert(key, rows.clone());
            rows
        };
        let find_pos = |id: &str| {
            ObjectId::from_hex(id.as_bytes())
                .ok()
                .and_then(|oid| view.positions.get(&oid).copied())
                .or_else(|| view.rows.iter().position(|row| row.id.to_string().starts_with(id)))
        };
        let start = q
            .seek
            .as_ref()
            .and_then(|id| find_pos(id))
            .map(|i| i.saturating_sub(if q.limit == 0 { 50 } else { 50.min(q.limit as usize / 2) }))
            .unwrap_or(q.skip as usize);
        let retain = q.retain_until.as_ref().and_then(|id| find_pos(id)).map(|i| i + 1).unwrap_or(0);
        let limit = if q.limit == 0 { usize::MAX } else { (q.limit as usize).max(retain.saturating_sub(start)) };
        let total = view.rows.len() as u32;
        let mut index = lock(&r.log_index);
        let db = index.db().cloned();
        let txn = db.as_ref().and_then(|db| db.begin_read().ok());
        let table = txn.as_ref().and_then(|t| t.open_table(crate::log::log_index::COMMITS).ok());
        let mut result = Vec::new();
        for (i, row) in view.rows.iter().enumerate().skip(start).take(limit) {
            if cancel.is_cancelled() {
                return Err(IdeError::cancelled());
            }
            let c = materialize_row(
                &repo,
                &mut index,
                table.as_ref(),
                row,
                &shallow,
                &decorations,
                true,
                Some((i as u32, total)),
            )?;
            let stop = q.stop_at.as_ref() == Some(&c.id);
            result.push(c);
            if stop {
                break;
            }
        }
        // The branch that colours each row, so a shared stretch takes the colour of the branch that
        // outranks the others even when that branch's own commits are outside the page.
        let ids: Vec<ObjectId> = view.rows.iter().skip(start).take(result.len()).map(|row| row.id).collect();
        let containing = index.colour_branches_batch(&repo, &ids, &shallow, cancel)?;
        for (commit, branches) in result.iter_mut().zip(containing) {
            commit.containing_branches = branches;
        }
        Ok(result)
    } else {
        log_indexed(r, q, cancel, &r.log_index)
    };
    lock(&r.log_index).flush();
    result
}
