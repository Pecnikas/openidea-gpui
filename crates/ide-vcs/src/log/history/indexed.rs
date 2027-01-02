//! Log pages from the index.

use crate::api::Repo;
use crate::log::history::decorations::decorations;
use crate::log::history::select::{
    TextFilter, file_history, git_select, lock, range_ids, revision_args, run_log, tips,
};
use crate::log::history::visibility::{
    MAX_PROJECTED_PARENTS, Visibility, without_redundant_parents, without_redundant_projections,
};
use crate::model::history::{Commit, LogOrder, LogQuery};
use crate::repo::{gx, to_string};
use gix::ObjectId;
use gix::bstr::ByteSlice;
use ide_core::{CancellationToken, IdeError, IdeResult};
use redb::ReadableDatabase;
use std::collections::{HashMap, HashSet};

#[allow(clippy::too_many_arguments)]
pub(super) fn materialize_row(
    repo: &gix::Repository,
    index: &mut crate::log::log_index::LogIndex,
    table: Option<&redb::ReadOnlyTable<&str, &[u8]>>,
    row: &crate::log::log_index::IndexedRow,
    shallow: &HashSet<ObjectId>,
    decorations: &HashMap<ObjectId, Vec<String>>,
    summary_only: bool,
    position: Option<(u32, u32)>,
) -> IdeResult<Commit> {
    let record = index.get_with_table(repo, row.id, table)?;
    let mut commit = (*record).clone();
    let parents =
        commit.parents.iter().map(|p| ObjectId::from_hex(p.as_bytes()).map_err(gx)).collect::<IdeResult<Vec<_>>>()?;
    commit.graph_dashed = row.graph_parents.iter().map(|p| !parents.contains(p)).collect();
    commit.dashed = if commit.graph_dashed.iter().any(|d| *d) { commit.graph_dashed.clone() } else { Vec::new() };
    commit.graph_parents = Some(row.graph_parents.iter().map(ToString::to_string).collect());
    if shallow.contains(&row.id) {
        commit.graph_boundary_parents = commit.parents.clone();
    }
    commit.on_current_branch = Some(row.on_current_branch);
    commit.refs = decorations.get(&row.id).cloned().unwrap_or_default();
    commit.history_path = row.history_path.clone();
    if let Some((pos, total)) = position {
        commit.log_position = Some(pos);
        commit.log_total = Some(total);
        let merge_time_ms = row.merge_time_secs as f64 * 1000.0;
        commit.log_merge_time_ms = (merge_time_ms > commit.commit_time_ms).then_some(merge_time_ms);
    }
    if !summary_only {
        commit.message = index.message(repo, row.id)?;
        commit.message_truncated = false;
    }
    Ok(commit)
}

fn update_head_reachable(
    repo: &gix::Repository,
    index: &mut crate::log::log_index::LogIndex,
    head: Option<ObjectId>,
    cancel: &CancellationToken,
) -> IdeResult<()> {
    let shallow_stamp =
        repo.shallow_file().ok().and_then(|path| std::fs::metadata(path).ok()).and_then(|m| m.modified().ok());
    let stamp = head.map(|id| (id, shallow_stamp));
    if index.head == stamp {
        return Ok(());
    }
    let mut additions = Vec::new();
    let mut cursor = head;
    let old_head = index.head;
    if let (Some((old, old_shallow)), Some(_)) = (old_head, head)
        && old_shallow == shallow_stamp
    {
        while let Some(id) = cursor {
            if cancel.is_cancelled() {
                return Err(IdeError::cancelled());
            }
            if id == old {
                break;
            }
            let record = index.get(repo, id)?;
            if record.parents.len() != 1 {
                cursor = None;
                break;
            }
            additions.push(id);
            cursor = Some(ObjectId::from_hex(record.parents[0].as_bytes()).map_err(gx)?);
        }
    } else {
        cursor = None;
    }
    if cursor.is_some() && cursor == old_head.map(|(id, _)| id) {
        index.reachable.extend(additions);
        index.head = stamp;
    } else {
        let mut reachable = HashSet::new();
        if let Some(head) = head {
            for item in repo.rev_walk([head]).all().map_err(gx)? {
                if cancel.is_cancelled() {
                    return Err(IdeError::cancelled());
                }
                reachable.insert(item.map_err(gx)?.id);
            }
        }
        index.reachable = reachable;
        index.head = stamp;
    }
    Ok(())
}

pub(super) fn log_indexed(
    r: &Repo,
    q: &LogQuery,
    cancel: &CancellationToken,
    shared: &std::sync::Mutex<crate::log::log_index::LogIndex>,
) -> IdeResult<Vec<Commit>> {
    let repo = r.gix()?;
    if q.list_only {
        lock(shared).load_mailmap(&repo, r, true);
    } else {
        lock(shared).mailmap(&repo, r);
    }
    let shallow: HashSet<ObjectId> =
        repo.shallow_commits().map_err(gx)?.map(|ids| ids.iter().copied().collect()).unwrap_or_default();
    let (decorations, head, _) = r.ref_decorations(&repo)?;
    let range = q.range.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let revs: Vec<&str> = q.branch.iter().chain(&q.branches).map(|b| b.trim()).filter(|b| !b.is_empty()).collect();
    let ranges: Vec<_> = q.ranges.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    let tips =
        if range.is_some() || (!ranges.is_empty() && revs.is_empty()) { Vec::new() } else { tips(&repo, &revs, head)? };
    let paths: Vec<String> = q
        .path
        .iter()
        .chain(&q.paths)
        .map(|p| r.rel_path(p))
        .collect::<IdeResult<Vec<_>>>()?
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect();
    let authors: Vec<_> =
        q.author.iter().chain(&q.authors).map(|a| a.trim().to_lowercase()).filter(|a| !a.is_empty()).collect();
    if !q.summary_only
        && q.skip == 0
        && q.limit == 1
        && range.is_none()
        && ranges.is_empty()
        && tips.len() == 1
        && paths.is_empty()
        && authors.is_empty()
        && q.text.as_deref().is_none_or(|t| t.trim().is_empty())
        && q.speed_search.as_deref().is_none_or(|t| t.trim().is_empty())
        && !q.no_merges
        && q.since_ms.is_none()
        && q.until_ms.is_none()
    {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let mut guard = lock(shared);
        let index = &mut *guard;
        let id = tips[0];
        if q.list_only {
            let mut commit = (*index.get(&repo, id)?).clone();
            commit.refs = decorations.get(&id).cloned().unwrap_or_default();
            commit.message = index.message(&repo, id)?;
            commit.message_truncated = false;
            return Ok(vec![commit]);
        }
        update_head_reachable(&repo, index, head, cancel)?;
        let record = index.get(&repo, id)?;
        let mut commit = (*record).clone();
        let shown_parents: Vec<String> = if shallow.contains(&id) {
            Vec::new()
        } else {
            commit
                .parents
                .iter()
                .take(if q.first_parent { 1 } else { usize::MAX })
                .filter(|p| {
                    ObjectId::from_hex(p.as_bytes())
                        .ok()
                        .is_some_and(|oid| index.has_cached(&oid) || repo.has_object(oid))
                })
                .cloned()
                .collect()
        };
        commit.graph_dashed = vec![false; shown_parents.len()];
        commit.graph_parents = Some(shown_parents);
        if shallow.contains(&id) {
            commit.graph_boundary_parents = commit.parents.clone();
        }
        commit.on_current_branch = Some(index.reachable.contains(&id));
        commit.refs = decorations.get(&id).cloned().unwrap_or_default();
        commit.message = index.message(&repo, id)?;
        commit.message_truncated = false;
        // The same projection the paged path applies, so a single-commit query carries the
        // branch that colours it too.
        commit.containing_branches =
            index.colour_branches_batch(&repo, &[id], &shallow, cancel)?.pop().unwrap_or_default();
        return Ok(vec![commit]);
    }
    let rows = log_indexed_rows(r, q, head, cancel, shared)?;
    let mut guard = lock(shared);
    let index = &mut *guard;
    let db = index.db().cloned();
    let txn = db.as_ref().and_then(|db| db.begin_read().ok());
    let table = txn.as_ref().and_then(|t| t.open_table(crate::log::log_index::COMMITS).ok());
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        out.push(materialize_row(&repo, index, table.as_ref(), row, &shallow, &decorations, q.summary_only, None)?);
    }
    if q.list_only {
        for commit in &mut out {
            commit.graph_parents = None;
            commit.graph_boundary_parents.clear();
            commit.on_current_branch = None;
        }
        return Ok(out);
    }
    // The branch that colours each row, so a shared stretch takes the colour of the branch that
    // outranks the others even when that branch's own commits are outside the visible page.
    let ids: Vec<ObjectId> = rows.iter().map(|row| row.id).collect();
    let containing = index.colour_branches_batch(&repo, &ids, &shallow, cancel)?;
    for (commit, branches) in out.iter_mut().zip(containing) {
        commit.containing_branches = branches;
    }
    Ok(out)
}

pub(super) fn log_indexed_rows(
    r: &Repo,
    q: &LogQuery,
    head: Option<ObjectId>,
    cancel: &CancellationToken,
    shared: &std::sync::Mutex<crate::log::log_index::LogIndex>,
) -> IdeResult<Vec<crate::log::log_index::IndexedRow>> {
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let repo = r.gix()?;
    let shallow: HashSet<ObjectId> =
        repo.shallow_commits().map_err(gx)?.map(|ids| ids.iter().copied().collect()).unwrap_or_default();
    let range = q.range.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let revs: Vec<&str> = q.branch.iter().chain(&q.branches).map(|b| b.trim()).filter(|b| !b.is_empty()).collect();
    let ranges: Vec<_> = q.ranges.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    let tips =
        if range.is_some() || (!ranges.is_empty() && revs.is_empty()) { Vec::new() } else { tips(&repo, &revs, head)? };
    if tips.is_empty() && range.is_none() && ranges.is_empty() {
        return Ok(Vec::new());
    }
    let (decorations, _, _) = r.ref_decorations(&repo)?;
    let mut paths: Vec<String> = q
        .path
        .iter()
        .chain(&q.paths)
        .map(|p| r.rel_path(p))
        .collect::<IdeResult<Vec<_>>>()?
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect();
    // A staged rename's history is under the name HEAD has.
    if let [path] = paths.as_mut_slice()
        && let Some(committed) = r.committed_path(path)
    {
        *path = committed;
    }
    let range_ids = if let Some(range) = range {
        Some(range_ids(r, range, q.order, q.first_parent, cancel)?)
    } else if !ranges.is_empty() {
        let mut ids = Vec::new();
        let mut seen = HashSet::new();
        for range in &ranges {
            for id in range_ids(r, range, q.order, q.first_parent, cancel)? {
                if seen.insert(id) {
                    ids.push(id);
                }
            }
        }
        if !tips.is_empty() {
            for id in range_ids(
                r,
                &tips.iter().map(ToString::to_string).collect::<Vec<_>>().join(" "),
                q.order,
                q.first_parent,
                cancel,
            )? {
                if seen.insert(id) {
                    ids.push(id);
                }
            }
        }
        Some(sort_shared(&repo, ids, q, &shallow, cancel, shared)?)
    } else {
        None
    };
    let scopes = if let Some(range) = range {
        vec![range.to_string()]
    } else {
        let mut scopes = ranges.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        if !tips.is_empty() {
            scopes.push(tips.iter().map(ToString::to_string).collect::<Vec<_>>().join(" "));
        }
        scopes
    };
    let mut history_paths = HashMap::new();
    let path_ids = if paths.is_empty() {
        None
    } else if q.follow && paths.len() == 1 && !r.root().join(&paths[0]).is_dir() {
        // Following renames is for a file: a directory gains files all the time, and each
        // creation would cut its history short.
        let (ids, at) = file_history(r, &scopes, &paths[0], q.first_parent, cancel)?;
        history_paths = at;
        Some(ids)
    } else {
        Some(git_select(r, &scopes, &[], &paths, q.first_parent, cancel)?)
    };
    let authors: Vec<_> =
        q.author.iter().chain(&q.authors).map(|a| a.trim().to_lowercase()).filter(|a| !a.is_empty()).collect();
    let mut range_ids_set = range_ids.as_ref().map(|ids| ids.iter().copied().collect::<HashSet<_>>());
    type Walk<'a> = Box<dyn Iterator<Item = IdeResult<ObjectId>> + 'a>;
    let walk: Walk<'_> = if let Some(ids) = range_ids {
        Box::new(ids.into_iter().map(Ok))
    } else if q.summary_only {
        // One guard for both: a concurrent query with another shallow set resets `nodes`.
        let mut guard = lock(shared);
        let ids = guard.graph(&repo, &tips, &shallow, q.first_parent, cancel)?;
        let sorted = sort_subset(&repo, ids, q.order, q.first_parent, &shallow, cancel, &guard.nodes)?;
        drop(guard);
        Box::new(sorted.into_iter().map(Ok))
    } else if repo.is_shallow().unwrap_or(false) || q.request.is_some() {
        // The process can be interrupted even during indegree preparation. Git also
        // respects shallow boundaries while retaining a topological order.
        let mut args = vec![
            "rev-list".to_string(),
            match q.order {
                LogOrder::Topo | LogOrder::Standard => "--topo-order",
                LogOrder::Date => "--date-order",
            }
            .into(),
        ];
        if q.first_parent {
            args.push("--first-parent".into());
        }
        if q.limit > 0
            && q.order != LogOrder::Standard
            && paths.is_empty()
            && q.authors.is_empty()
            && q.author.is_none()
            && q.text.as_deref().is_none_or(|text| text.trim().is_empty())
            && !q.no_merges
            && q.since_ms.is_none()
            && q.until_ms.is_none()
        {
            args.push(format!("--max-count={}", u64::from(q.skip) + u64::from(q.limit)));
        }
        let revs: Vec<_> = tips.iter().map(ToString::to_string).collect();
        let stdin = revision_args(&mut args, &revs, &[], None);
        let result = run_log(r, args, stdin.as_deref(), cancel)?;
        let ids = result
            .stdout_str()
            .lines()
            .map(|line| ObjectId::from_hex(line.as_bytes()).map_err(gx))
            .collect::<IdeResult<Vec<_>>>()?;
        if repo.is_shallow().unwrap_or(false) {
            // A separately bounded walk provides the domain; pagination must never
            // turn a shallow boundary into a connection through a locally present object.
            let mut boundary_args = vec!["rev-list".to_string()];
            let stdin = revision_args(&mut boundary_args, &revs, &[], None);
            let boundaries = run_log(r, boundary_args, stdin.as_deref(), cancel)?;
            range_ids_set = Some(
                boundaries
                    .stdout_str()
                    .lines()
                    .map(|id| ObjectId::from_hex(id.as_bytes()).map_err(gx))
                    .collect::<IdeResult<HashSet<_>>>()?,
            );
        }
        Box::new(ids.into_iter().map(Ok))
    } else {
        use gix::traverse::commit::{Parents, topo};
        let graph = repo.commit_graph_if_enabled().ok().flatten();
        let sorting = match q.order {
            LogOrder::Topo | LogOrder::Standard => topo::Sorting::TopoOrder,
            LogOrder::Date => topo::Sorting::DateOrder,
        };
        let topo = topo::Builder::from_iters(&repo.objects, tips.clone(), None::<Vec<ObjectId>>)
            .sorting(sorting)
            .parents(if q.first_parent { Parents::First } else { Parents::All })
            .with_commit_graph(graph)
            .build()
            .map_err(gx)?;
        Box::new(topo.map(|info| info.map(|i| i.id).map_err(gx)))
    };
    let walk: Walk<'_> = if q.order == LogOrder::Standard {
        let ids = walk.collect::<IdeResult<Vec<_>>>()?;
        Box::new(sort_shared(&repo, ids, q, &shallow, cancel, shared)?.into_iter().map(Ok))
    } else {
        walk
    };
    let text = q.text.as_deref().map(|t| TextFilter::new(r, &scopes, q, t, cancel)).transpose()?.flatten();
    let mut guard = lock(shared);
    let index = &mut *guard;
    // Under the guard that builds the rows: a query run meanwhile (after a branch switch)
    // may have moved the shared set to another HEAD.
    if !q.list_only {
        update_head_reachable(&repo, index, head, cancel)?;
    }
    // A query started before a shallow change may have reset `nodes` to its older set.
    if !q.list_only && index.shallow != shallow {
        index.ensure_nodes(&repo, &tips, &shallow, cancel)?;
    }
    let db = index.db().cloned();
    let txn = db.as_ref().and_then(|db| db.begin_read().ok());
    let table = txn.as_ref().and_then(|t| t.open_table(crate::log::log_index::COMMITS).ok());
    let mut visibility = Visibility {
        speed_refs: &decorations,
        query: q,
        path_ids,
        range_ids: range_ids_set,
        authors,
        text,
        matches: HashMap::new(),
        projected: HashMap::new(),
        pruned: HashMap::new(),
        cancel,
        index,
        table: table.as_ref(),
        shallow: shallow.clone(),
    };
    let stop_id = q.stop_at.as_deref().and_then(|s| ObjectId::from_hex(s.as_bytes()).ok());
    let unfiltered = visibility.is_unfiltered();
    let mut out = Vec::new();
    let mut skip = q.skip as usize;
    let limit = if q.limit == 0 { usize::MAX } else { q.limit as usize };
    for item in walk {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let id = item?;
        if !unfiltered && !visibility.shows(&repo, id)? {
            continue;
        }
        if skip > 0 {
            skip -= 1;
            continue;
        }
        let (parents, commit_time_secs) = if let Some((parents, time)) = visibility.index.nodes.get(&id) {
            (parents.clone(), *time)
        } else {
            let record = visibility.index.get_with_table(&repo, id, visibility.table)?;
            let parents = record
                .parents
                .iter()
                .map(|p| ObjectId::from_hex(p.as_bytes()).map_err(gx))
                .collect::<IdeResult<Vec<_>>>()?;
            (parents, (record.commit_time_ms / 1000.0) as i64)
        };
        let shown_parents = if q.list_only || shallow.contains(&id) {
            Vec::new()
        } else if unfiltered {
            parents
                .into_iter()
                .take(if q.first_parent { 1 } else { usize::MAX })
                .filter(|oid| visibility.index.has_cached(oid) || repo.has_object(*oid))
                .collect()
        } else {
            visibility.parents(&repo, &parents)?
        };
        let on_current_branch = visibility.index.reachable.contains(&id);
        out.push(crate::log::log_index::IndexedRow {
            id,
            graph_parents: shown_parents,
            on_current_branch,
            history_path: history_paths.get(&id).cloned(),
            merge_time_secs: commit_time_secs,
        });
        if out.len() >= limit || stop_id == Some(id) {
            break;
        }
    }
    Ok(out)
}

/// Sorts with the shared nodes only when they were built for this query's shallow set.
fn sort_shared(
    repo: &gix::Repository,
    ids: Vec<ObjectId>,
    q: &LogQuery,
    shallow: &HashSet<ObjectId>,
    cancel: &CancellationToken,
    shared: &std::sync::Mutex<crate::log::log_index::LogIndex>,
) -> IdeResult<Vec<ObjectId>> {
    let guard = lock(shared);
    let empty = HashMap::new();
    let nodes = if &guard.shallow == shallow { &guard.nodes } else { &empty };
    sort_subset(repo, ids, q.order, q.first_parent, shallow, cancel, nodes)
}

/// A ready-node stack gives incoming merge parents priority, while child counts
/// prevent an ancestor shared with another branch from moving ahead of its children.
pub(super) fn sort_subset(
    repo: &gix::Repository,
    ids: Vec<ObjectId>,
    order: LogOrder,
    first_parent: bool,
    shallow: &HashSet<ObjectId>,
    cancel: &CancellationToken,
    nodes: &HashMap<ObjectId, (Vec<ObjectId>, i64)>,
) -> IdeResult<Vec<ObjectId>> {
    let positions: HashMap<_, _> = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let mut parents = Vec::with_capacity(ids.len());
    let mut children = vec![0usize; ids.len()];
    let mut times = Vec::with_capacity(ids.len());
    let mut projected: HashMap<ObjectId, Vec<usize>> = HashMap::new();
    let mut pruned: HashMap<ObjectId, Vec<ObjectId>> = HashMap::new();
    let lookup = |id: ObjectId| -> IdeResult<Option<(Vec<ObjectId>, i64)>> {
        if let Some((ps, time)) = nodes.get(&id) {
            return Ok(Some((if shallow.contains(&id) { Vec::new() } else { ps.clone() }, *time)));
        }
        let Ok(commit) = repo.find_commit(id) else { return Ok(None) };
        let parents =
            if shallow.contains(&id) { Vec::new() } else { commit.parent_ids().map(|p| p.detach()).collect() };
        Ok(Some((parents, commit.time().map(|t| t.seconds).unwrap_or(0))))
    };
    for id in &ids {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let (all_parents, time) = if let Some(record) = nodes.get(id) {
            record.clone()
        } else {
            let commit = repo.find_commit(*id).map_err(gx)?;
            (commit.parent_ids().map(|p| p.detach()).collect(), commit.time().map(|t| t.seconds).unwrap_or(0))
        };
        times.push(time);
        let direct: Vec<_> = all_parents
            .into_iter()
            .take(if shallow.contains(id) {
                0
            } else if first_parent {
                1
            } else {
                usize::MAX
            })
            .collect();
        let mut ordered = Vec::with_capacity(direct.len());
        if direct.iter().all(|p| positions.contains_key(p)) {
            for p in direct {
                let pos = positions[&p];
                if !ordered.contains(&pos) {
                    ordered.push(pos);
                }
            }
        } else {
            for parent in direct {
                if let Some(&pos) = positions.get(&parent) {
                    if !ordered.contains(&pos) {
                        ordered.push(pos);
                    }
                    continue;
                }
                let mut stack = vec![(parent, false)];
                while let Some((curr, expanded)) = stack.pop() {
                    if cancel.is_cancelled() {
                        return Err(IdeError::cancelled());
                    }
                    if projected.contains_key(&curr) {
                        continue;
                    }
                    if let Some(&pos) = positions.get(&curr) {
                        projected.insert(curr, vec![pos]);
                    } else if shallow.contains(&curr) || (!nodes.contains_key(&curr) && !repo.has_object(curr)) {
                        projected.insert(curr, Vec::new());
                    } else {
                        let ancestors: Vec<_> = if let Some((ps, _)) = nodes.get(&curr) {
                            ps.iter().take(if first_parent { 1 } else { usize::MAX }).copied().collect()
                        } else {
                            repo.find_commit(curr)
                                .map_err(gx)?
                                .parent_ids()
                                .take(if first_parent { 1 } else { usize::MAX })
                                .map(|p| p.detach())
                                .collect()
                        };
                        if !expanded {
                            let ancestors = without_redundant_parents(ancestors, cancel, &lookup)?;
                            stack.push((curr, true));
                            stack.extend(ancestors.iter().rev().map(|&p| (p, false)));
                            pruned.insert(curr, ancestors);
                        } else {
                            let sources = pruned.remove(&curr).unwrap_or(ancestors);
                            let combined = if sources.len() > 1 {
                                // Projections of several parents overlap: keep the commits not reachable through another.
                                let groups = sources
                                    .iter()
                                    .map(|a| projected.get(a).into_iter().flatten().map(|&p| ids[p]).collect())
                                    .collect();
                                without_redundant_projections(groups, MAX_PROJECTED_PARENTS, cancel, &lookup)?
                                    .iter()
                                    .map(|id| positions[id])
                                    .collect()
                            } else {
                                sources.first().and_then(|a| projected.get(a)).cloned().unwrap_or_default()
                            };
                            projected.insert(curr, combined);
                        }
                    }
                }
                for &pos in projected.get(&parent).into_iter().flatten() {
                    if !ordered.contains(&pos) {
                        ordered.push(pos);
                    }
                }
            }
        }
        for &p in &ordered {
            children[p] += 1;
        }
        parents.push(ordered);
    }
    if order == LogOrder::Standard {
        let (refs, _) = decorations(repo)?;
        let mut remote_names = HashSet::new();
        for reference in repo.references().map_err(gx)?.remote_branches().map_err(gx)?.flatten() {
            if let Some(name) = reference.name().as_bstr().strip_prefix(b"refs/remotes/") {
                remote_names.insert(to_string(name.as_bstr()));
            }
        }
        let priority = |i: usize| {
            let labels = refs.get(&ids[i]);
            let best = labels
                .into_iter()
                .flatten()
                .map(|name| {
                    (
                        if name == "HEAD" {
                            0
                        } else if name == "main" || name == "master" {
                            1
                        } else if name.starts_with("tag: ") {
                            4
                        } else if remote_names.contains(name) {
                            3
                        } else {
                            2
                        },
                        name.clone(),
                    )
                })
                .min()
                .unwrap_or((5, ids[i].to_string()));
            (best, i)
        };
        let mut heads: Vec<_> = (0..ids.len()).filter(|i| children[*i] == 0 || refs.contains_key(&ids[*i])).collect();
        heads.sort_by_key(|i| priority(*i));
        let sorted = crate::log::bek::sort(&parents, &times, &heads);
        return Ok(sorted.into_iter().map(|i| ids[i]).collect());
    }
    let mut ready: std::collections::BTreeSet<_> =
        children.iter().enumerate().filter_map(|(i, count)| (*count == 0).then_some(i)).collect();
    let mut stack = Vec::new();
    let mut dates = std::collections::BinaryHeap::new();
    if order == LogOrder::Date {
        for &i in &ready {
            dates.push((times[i], std::cmp::Reverse(i)));
        }
    }
    let mut emitted = HashSet::new();
    let mut out = Vec::with_capacity(ids.len());
    while let Some(next) =
        if order == LogOrder::Date { dates.pop().map(|(_, i)| i.0) } else { stack.pop().or_else(|| ready.pop_first()) }
    {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        if !emitted.insert(next) {
            continue;
        }
        ready.remove(&next);
        out.push(ids[next]);
        let ordered: Vec<_> =
            if order == LogOrder::Topo { parents[next].iter().rev().copied().collect() } else { parents[next].clone() };
        for parent in ordered {
            children[parent] -= 1;
            if children[parent] == 0 {
                ready.insert(parent);
                stack.push(parent);
                if order == LogOrder::Date {
                    dates.push((times[parent], std::cmp::Reverse(parent)));
                }
            }
        }
    }
    Ok(out)
}
