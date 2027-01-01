//! Hidden commits and the parents shown in their place.

use crate::log::history::select::TextFilter;
use crate::model::history::LogQuery;
use crate::repo::gx;
use gix::ObjectId;

use ide_core::{CancellationToken, IdeError, IdeResult};
use std::collections::{HashMap, HashSet};

/// Visibility and graph projection share exactly the same predicates. Revision parents
/// remain immutable; only graph parents skip hidden commits. Memoisation avoids walking
/// the same hidden ancestry for each visible child, without a truncation limit.
/// How many commits one ancestry check of [`without_redundant_parents`] may walk.
const REDUNDANT_PARENT_WALK: usize = 2_000;

/// How many shown commits a hidden commit's graph parents may project onto.
pub(super) const MAX_PROJECTED_PARENTS: usize = 8;

/// `parents` of a commit the graph hides, without those that are ancestors of another of them:
/// whatever such a parent leads to is reached through the other one too. Without this, hiding the
/// merges of a pull-request history (`M_k = merge(M_k-1, F_k)`) projects every merge onto all older
/// features, so the projection grows with each merge and a long history never finishes.
/// `lookup` gives a commit's parents and time (`None`: not available). Walks skip commits older
/// than the parents they look for and stop after [`REDUNDANT_PARENT_WALK`] commits per parent;
/// when unsure a parent is kept.
pub(super) fn without_redundant_parents(
    parents: Vec<ObjectId>,
    cancel: &CancellationToken,
    lookup: impl FnMut(ObjectId) -> IdeResult<Option<(Vec<ObjectId>, i64)>>,
) -> IdeResult<Vec<ObjectId>> {
    without_redundant_projections(parents.into_iter().map(|p| vec![p]).collect(), usize::MAX, cancel, lookup)
}

/// The union of `groups`, in order, without the commits that are ancestors of another of them.
/// Commits within one group are taken as already free of each other's ancestors (the projections of
/// a hidden commit's parents), so each group walks back once, only as far as the oldest commit of
/// the other groups. At most `limit` commits are kept, the newest: hiding the merges of a history
/// with hundreds of pull requests open at a time otherwise links every commit to all of them, and
/// No Merges never finished loading (#11403).
pub(super) fn without_redundant_projections(
    groups: Vec<Vec<ObjectId>>,
    limit: usize,
    cancel: &CancellationToken,
    mut lookup: impl FnMut(ObjectId) -> IdeResult<Option<(Vec<ObjectId>, i64)>>,
) -> IdeResult<Vec<ObjectId>> {
    let (mut parents, mut group_of) = (Vec::new(), Vec::new());
    let mut seen = HashSet::new();
    for (g, group) in groups.iter().enumerate() {
        for &id in group {
            if seen.insert(id) {
                parents.push(id);
                group_of.push(g);
            }
        }
    }
    if parents.len() < 2 {
        return Ok(parents);
    }
    let mut times = Vec::with_capacity(parents.len());
    for p in &parents {
        times.push(lookup(*p)?.map(|(_, t)| t));
    }
    let index: HashMap<ObjectId, usize> = parents.iter().enumerate().map(|(i, p)| (*p, i)).collect();
    let mut keep = vec![true; parents.len()];
    for g in 0..groups.len() {
        let starts: Vec<ObjectId> =
            (0..parents.len()).filter(|&i| group_of[i] == g && keep[i]).map(|i| parents[i]).collect();
        let others = (0..parents.len()).filter(|&i| group_of[i] != g && keep[i]);
        let Some(floor) = others.filter_map(|i| times[i]).min() else { continue };
        if starts.is_empty() {
            continue;
        }
        // Reachability is transitive: a commit reached from any start is expanded once.
        let budget = REDUNDANT_PARENT_WALK * starts.len();
        let mut visited: HashSet<ObjectId> = starts.iter().copied().collect();
        let (mut stack, mut walked) = (starts, 0);
        while let Some(id) = stack.pop() {
            if walked >= budget {
                break;
            }
            walked += 1;
            if walked % 1024 == 0 && cancel.is_cancelled() {
                return Err(IdeError::cancelled());
            }
            let Some((ps, time)) = lookup(id)? else { continue };
            if time < floor {
                continue;
            }
            for p in ps {
                if let Some(&i) = index.get(&p)
                    && times[i].is_some()
                {
                    keep[i] = false;
                }
                if visited.insert(p) {
                    stack.push(p);
                }
            }
        }
    }
    let mut kept: Vec<usize> = (0..parents.len()).filter(|&i| keep[i]).collect();
    if kept.len() > limit {
        kept.sort_by_key(|&i| std::cmp::Reverse(times[i].unwrap_or(i64::MAX)));
        for &i in &kept[limit..] {
            keep[i] = false;
        }
    }
    let mut keep = keep.into_iter();
    parents.retain(|_| keep.next().unwrap_or(true));
    Ok(parents)
}

pub(super) struct Visibility<'a> {
    pub(super) speed_refs: &'a HashMap<ObjectId, Vec<String>>,
    pub(super) query: &'a LogQuery,
    pub(super) path_ids: Option<HashSet<ObjectId>>,
    pub(super) range_ids: Option<HashSet<ObjectId>>,
    pub(super) authors: Vec<String>,
    pub(super) text: Option<TextFilter>,
    pub(super) matches: HashMap<ObjectId, bool>,
    pub(super) projected: HashMap<ObjectId, Vec<ObjectId>>,
    /// The parents a hidden commit projects through, between its two visits.
    pub(super) pruned: HashMap<ObjectId, Vec<ObjectId>>,
    pub(super) cancel: &'a CancellationToken,
    pub(super) index: &'a mut crate::log::log_index::LogIndex,
    pub(super) table: Option<&'a redb::ReadOnlyTable<&'static str, &'static [u8]>>,
    pub(super) shallow: HashSet<ObjectId>,
}

impl Visibility<'_> {
    pub(super) fn is_unfiltered(&self) -> bool {
        self.path_ids.is_none()
            && self.range_ids.is_none()
            && !self.query.no_merges
            && self.query.since_ms.is_none()
            && self.query.until_ms.is_none()
            && self.query.speed_search.is_none()
            && self.authors.is_empty()
            && self.text.is_none()
    }

    pub(super) fn shows(&mut self, repo: &gix::Repository, id: ObjectId) -> IdeResult<bool> {
        if self.cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        if let Some(shown) = self.matches.get(&id) {
            return Ok(*shown);
        }
        let shown = if (!self.index.has_cached(&id) && !repo.has_object(id))
            || self.path_ids.as_ref().is_some_and(|ids| !ids.contains(&id))
            || self.range_ids.as_ref().is_some_and(|ids| !ids.contains(&id))
        {
            false
        } else if self.authors.is_empty()
            && self.query.speed_search.is_none()
            && self.text.is_none()
            && let Some((parents, time_s)) = self.index.nodes.get(&id)
        {
            let time = (*time_s as f64) * 1000.0;
            !(self.query.no_merges && parents.len() > 1)
                && self.query.since_ms.is_none_or(|s| time >= s)
                && self.query.until_ms.is_none_or(|u| time < u)
        } else {
            let commit = self.index.get_with_table(repo, id, self.table)?;
            let time = commit.commit_time_ms;
            !(self.query.no_merges && commit.parents.len() > 1)
                && self.query.since_ms.is_none_or(|s| time >= s)
                && self.query.until_ms.is_none_or(|u| time < u)
                && self.query.speed_search.as_ref().is_none_or(|query| {
                    let mut columns =
                        vec![commit.summary.clone(), self.speed_refs.get(&id).cloned().unwrap_or_default().join(" ")];
                    if self.query.search_fields.iter().any(|f| f == "author") {
                        columns.push(commit.author.clone());
                    }
                    if self.query.search_fields.iter().any(|f| f == "hash") {
                        columns.push(commit.short_id.clone());
                    }
                    query.to_lowercase().split_whitespace().all(|word| {
                        columns.iter().any(|column| {
                            let mut chars = word.chars().peekable();
                            for c in column.to_lowercase().chars() {
                                if chars.peek() == Some(&c) {
                                    chars.next();
                                }
                            }
                            chars.peek().is_none()
                        })
                    })
                })
                && (self.authors.is_empty() || {
                    let name = commit.author.to_lowercase();
                    let email = commit.email.to_lowercase();
                    self.authors.iter().any(|a| {
                        if self.query.authors_exact {
                            crate::log::log_index::matches_user(a, &name, &email)
                        } else {
                            name.contains(a.as_str()) || email.contains(a.as_str())
                        }
                    })
                })
                && match &self.text {
                    Some(text) => text.matches(repo, self.index, id)?,
                    None => true,
                }
        };
        self.matches.insert(id, shown);
        Ok(shown)
    }

    /// `parents` of a hidden commit without those reachable through another of them.
    fn prune(&mut self, repo: &gix::Repository, groups: Vec<Vec<ObjectId>>, limit: usize) -> IdeResult<Vec<ObjectId>> {
        let (index, table, shallow) = (&mut *self.index, self.table, &self.shallow);
        without_redundant_projections(groups, limit, self.cancel, |id| {
            if let Some((ps, time)) = index.nodes.get(&id) {
                return Ok(Some((if shallow.contains(&id) { Vec::new() } else { ps.clone() }, *time)));
            }
            if !index.has_cached(&id) && !repo.has_object(id) {
                return Ok(None);
            }
            let commit = index.get_with_table(repo, id, table)?;
            let parents = if shallow.contains(&id) {
                Vec::new()
            } else {
                commit.parents.iter().map(|p| ObjectId::from_hex(p.as_bytes()).map_err(gx)).collect::<IdeResult<_>>()?
            };
            Ok(Some((parents, (commit.commit_time_ms / 1000.0) as i64)))
        })
    }

    pub(super) fn parents(&mut self, repo: &gix::Repository, parents: &[ObjectId]) -> IdeResult<Vec<ObjectId>> {
        let parents = if self.query.first_parent { &parents[..parents.len().min(1)] } else { parents };
        let mut out = Vec::new();
        for parent in parents {
            // Iterative postorder: a long hidden chain must not consume the call stack.
            let mut stack = vec![(*parent, false)];
            while let Some((id, expanded)) = stack.pop() {
                if self.projected.contains_key(&id) {
                    continue;
                }
                if self.shows(repo, id)? {
                    self.projected.insert(id, vec![id]);
                } else if !self.index.has_cached(&id) && !repo.has_object(id) {
                    self.projected.insert(id, Vec::new());
                } else {
                    let ancestors = if self.shallow.contains(&id) {
                        Vec::new()
                    } else if let Some((ps, _)) = self.index.nodes.get(&id) {
                        ps.iter().take(if self.query.first_parent { 1 } else { usize::MAX }).copied().collect()
                    } else {
                        let commit = self.index.get_with_table(repo, id, self.table)?;
                        commit
                            .parents
                            .iter()
                            .take(if self.query.first_parent { 1 } else { usize::MAX })
                            .map(|p| ObjectId::from_hex(p.as_bytes()).map_err(gx))
                            .collect::<IdeResult<Vec<_>>>()?
                    };
                    if !expanded {
                        let ancestors =
                            self.prune(repo, ancestors.into_iter().map(|p| vec![p]).collect(), usize::MAX)?;
                        stack.push((id, true));
                        stack.extend(ancestors.iter().rev().map(|p| (*p, false)));
                        self.pruned.insert(id, ancestors);
                    } else {
                        let sources = self.pruned.remove(&id).unwrap_or(ancestors);
                        let nearest = if sources.len() > 1 {
                            // Projections of several parents overlap: keep the commits not reachable through another.
                            let groups =
                                sources.iter().map(|p| self.projected.get(p).cloned().unwrap_or_default()).collect();
                            self.prune(repo, groups, MAX_PROJECTED_PARENTS)?
                        } else {
                            sources.first().and_then(|p| self.projected.get(p)).cloned().unwrap_or_default()
                        };
                        self.projected.insert(id, nearest);
                    }
                }
            }
            for ancestor in &self.projected[parent] {
                if !out.contains(ancestor) {
                    out.push(*ancestor);
                }
            }
        }
        Ok(out)
    }
}
