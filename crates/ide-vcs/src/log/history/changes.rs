//! The files commits change.

use crate::api::Repo;
use crate::log::history::indexed::sort_subset;
use crate::model::history::LogOrder;
use crate::model::status::{ChangeKind, ChangedFile, RevisionChange};
use crate::repo::{gx, link_target, resolve, to_string};
use gix::ObjectId;

use ide_core::{CancellationToken, IdeError, IdeResult};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub(crate) fn commit_files(r: &Repo, rev: &str) -> IdeResult<Vec<ChangedFile>> {
    let repo = r.gix()?;
    Ok(first_parent_changes(&repo, rev)?.files)
}

struct CommitChanges {
    id: ObjectId,
    parent: Option<ObjectId>,
    files: Vec<ChangedFile>,
}

/// A commit's id, its first parent and the trees of both (`None` for a root commit).
fn commit_trees<'r>(
    repo: &'r gix::Repository,
    rev: &str,
) -> IdeResult<(ObjectId, Option<ObjectId>, gix::Tree<'r>, Option<gix::Tree<'r>>)> {
    let id = resolve(repo, rev)?;
    let commit = repo.find_object(id).map_err(gx)?.peel_to_commit().map_err(gx)?;
    let id = commit.id;
    let parent = commit.parent_ids().next().map(|p| p.detach());
    let new_tree = commit.tree().map_err(gx)?;
    let old_tree = match parent {
        Some(p) => Some(repo.find_commit(p).map_err(gx)?.tree().map_err(gx)?),
        None => None,
    };
    Ok((id, parent, new_tree, old_tree))
}

/// What `rev` did to the one file `path` (its path after the change) relative to the first parent,
/// as `commit_files` lists it, without reading the changes of the commit's other files: a modified
/// or deleted file is read off the two trees, and only an added one is checked for a rename, against
/// the commit's deletions. `None` when the commit left the file as it was.
pub(crate) fn commit_file_change(r: &Repo, rev: &str, path: &str) -> IdeResult<Option<ChangedFile>> {
    let repo = r.gix()?;
    let (_, _, new_tree, old_tree) = commit_trees(&repo, rev)?;
    let blob_at = |tree: Option<&gix::Tree<'_>>| -> IdeResult<Option<(gix::object::tree::EntryMode, ObjectId)>> {
        let Some(tree) = tree else { return Ok(None) };
        let entry = tree.lookup_entry_by_path(Path::new(path)).map_err(gx)?;
        Ok(entry.filter(|e| !e.mode().is_tree()).map(|e| (e.mode(), e.oid().to_owned())))
    };
    let (new, old) = (blob_at(Some(&new_tree))?, blob_at(old_tree.as_ref())?);
    let (kind, old_path, link_tree) = match (new, old) {
        (None, None) => return Ok(None),
        (Some(n), Some(o)) if n == o => return Ok(None),
        (Some(_), Some(_)) => (ChangeKind::Modified, None, Some(&new_tree)),
        // A deleted link is described as it was in the parent.
        (None, Some(_)) => (ChangeKind::Deleted, None, old_tree.as_ref()),
        (Some(_), None) => match renamed_source(&repo, old_tree.as_ref(), &new_tree, path)? {
            Some(source) => (ChangeKind::Renamed, Some(source), Some(&new_tree)),
            None => (ChangeKind::Added, None, Some(&new_tree)),
        },
    };
    let is_link = new.or(old).is_some_and(|(mode, _)| mode.is_link());
    let link = if is_link { link_tree.and_then(|t| link_target(&repo, t, path)) } else { None };
    Ok(Some(ChangedFile { path: path.to_string(), kind, old_path, link }))
}

/// The path the added file `path` was renamed from in the commit: the rename search of
/// `first_parent_changes`, run over this file and the commit's deletions only.
fn renamed_source(
    repo: &gix::Repository,
    old_tree: Option<&gix::Tree<'_>>,
    new_tree: &gix::Tree<'_>,
    path: &str,
) -> IdeResult<Option<String>> {
    use gix::diff::tree::visit::Change as V;
    use gix::object::tree::diff::ChangeDetached as C;
    let Some(old_tree) = old_tree else { return Ok(None) };
    // Without rewrites this lists the changed entries cheaply: equal subtrees are skipped.
    let mut opts = gix::diff::Options::default();
    opts.track_path();
    let mut tracker = gix::diff::rewrites::Tracker::new(gix::diff::Rewrites::default());
    let mut deletions = false;
    for change in repo.diff_tree_to_tree(Some(old_tree), Some(new_tree), Some(opts)).map_err(gx)? {
        match change {
            C::Deletion { location, entry_mode, id, .. } if !entry_mode.is_tree() => {
                deletions = true;
                tracker.try_push_change(V::Deletion { entry_mode, oid: id, relation: None }, location.as_ref());
            }
            C::Addition { location, entry_mode, id, .. } if !entry_mode.is_tree() && location == path.as_bytes() => {
                tracker.try_push_change(V::Addition { entry_mode, oid: id, relation: None }, location.as_ref());
            }
            _ => {}
        }
    }
    if !deletions {
        return Ok(None);
    }
    let mut cache = repo.diff_resource_cache_for_tree_diff().map_err(gx)?;
    let mut source = None;
    tracker
        .emit(
            |dest, from| {
                if let Some(from) = from.filter(|_| dest.location == path.as_bytes()) {
                    source = Some(to_string(from.location));
                }
                std::ops::ControlFlow::Continue(())
            },
            &mut cache,
            &repo.objects,
            |_| Ok::<(), std::convert::Infallible>(()),
        )
        .map_err(gx)?;
    Ok(source)
}

/// Files changed by `rev` relative to its first parent (renames detected), sorted by path.
fn first_parent_changes(repo: &gix::Repository, rev: &str) -> IdeResult<CommitChanges> {
    let (id, parent, new_tree, old_tree) = commit_trees(repo, rev)?;
    let mut opts = gix::diff::Options::default();
    opts.track_path().track_rewrites(Some(gix::diff::Rewrites::default()));
    let changes = repo.diff_tree_to_tree(old_tree.as_ref(), Some(&new_tree), Some(opts)).map_err(gx)?;
    let mut out = Vec::new();
    for change in changes {
        use gix::object::tree::diff::ChangeDetached as C;
        let (mut file, link) = match change {
            C::Addition { location, entry_mode, .. } if !entry_mode.is_tree() => (
                ChangedFile { path: to_string(location.as_ref()), kind: ChangeKind::Added, old_path: None, link: None },
                entry_mode.is_link(),
            ),
            C::Deletion { location, entry_mode, .. } if !entry_mode.is_tree() => (
                ChangedFile {
                    path: to_string(location.as_ref()),
                    kind: ChangeKind::Deleted,
                    old_path: None,
                    link: None,
                },
                entry_mode.is_link(),
            ),
            C::Modification { location, entry_mode, .. } if !entry_mode.is_tree() => (
                ChangedFile {
                    path: to_string(location.as_ref()),
                    kind: ChangeKind::Modified,
                    old_path: None,
                    link: None,
                },
                entry_mode.is_link(),
            ),
            C::Rewrite { source_location, location, entry_mode, copy, .. } if !entry_mode.is_tree() => (
                ChangedFile {
                    path: to_string(location.as_ref()),
                    kind: if copy { ChangeKind::Added } else { ChangeKind::Renamed },
                    old_path: Some(to_string(source_location.as_ref())),
                    link: None,
                },
                entry_mode.is_link(),
            ),
            _ => continue,
        };
        if link {
            // A deleted link is described as it was in the parent.
            let tree = if file.kind == ChangeKind::Deleted { old_tree.as_ref() } else { Some(&new_tree) };
            file.link = tree.and_then(|t| link_target(repo, t, &file.path));
        }
        out.push(file);
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(CommitChanges { id, parent, files: out })
}

/// One file's change accumulated over several commits.
struct Merged {
    /// Commit before the first change and the file's path there; `None` when it was added.
    before: Option<(String, String)>,
    /// Commit of the last change; `None` when it was deleted.
    after: Option<String>,
    path: String,
    /// The last change's link target, when the entry is a symbolic link.
    link: Option<crate::model::status::LinkTarget>,
}

/// Combined changes of `commits` (oldest first), merged like IDEA merges a multi-commit Git
/// Log selection: per file, the state before the first selected commit that touched it ↔
/// after the last one, following renames. Files added and then deleted drop out.
pub(crate) fn commits_changes(r: &Repo, commits: &[String]) -> IdeResult<Vec<RevisionChange>> {
    let repo = r.gix()?;
    merge_commit_changes(&repo, commits, &CancellationToken::new())
}

pub(crate) fn commit_selection_changes(
    r: &Repo,
    commits: &[String],
    cancel: &CancellationToken,
) -> IdeResult<Vec<RevisionChange>> {
    let repo = r.gix()?;
    if commits.len() <= 1 {
        return merge_commit_changes(&repo, commits, cancel);
    }
    let mut ids = Vec::with_capacity(commits.len());
    let mut seen = HashSet::new();
    for rev in commits {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let id = resolve(&repo, rev)?;
        let id = repo.find_object(id).map_err(gx)?.peel_to_commit().map_err(gx)?.id;
        if seen.insert(id) {
            ids.push(id);
        }
    }
    let shallow = repo.shallow_commits().map_err(gx)?.map(|ids| ids.iter().copied().collect()).unwrap_or_default();
    let ordered = sort_subset(&repo, ids, LogOrder::Topo, false, &shallow, cancel, &HashMap::new())?;
    let commits: Vec<_> = ordered.into_iter().rev().map(|id| id.to_string()).collect();
    merge_commit_changes(&repo, &commits, cancel)
}

fn merge_commit_changes(
    repo: &gix::Repository,
    commits: &[String],
    cancel: &CancellationToken,
) -> IdeResult<Vec<RevisionChange>> {
    let mut merged: Vec<Merged> = Vec::new();
    let mut seen = HashSet::new();
    for rev in commits {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let c = first_parent_changes(repo, rev)?;
        if !seen.insert(c.id) {
            continue;
        }
        let id = c.id.to_string();
        for f in c.files {
            let from = match f.kind {
                ChangeKind::Renamed => f.old_path.as_deref().unwrap_or(&f.path),
                _ => &f.path,
            };
            // A live entry at the path this change starts from, else a deleted one being re-added.
            let existing = merged
                .iter()
                .position(|m| m.after.is_some() && m.path == from)
                .or_else(|| merged.iter().position(|m| m.after.is_none() && m.path == f.path));
            let i = existing.unwrap_or_else(|| {
                let before = match (f.kind, c.parent) {
                    (ChangeKind::Added, _) | (_, None) => None,
                    (_, Some(p)) => Some((p.to_string(), from.to_owned())),
                };
                merged.push(Merged { before, after: None, path: f.path.clone(), link: None });
                merged.len() - 1
            });
            let entry = &mut merged[i];
            entry.after = (f.kind != ChangeKind::Deleted).then(|| id.clone());
            entry.path = f.path;
            entry.link = f.link;
        }
    }
    let mut out: Vec<RevisionChange> = merged
        .into_iter()
        .filter_map(|m| {
            let (kind, path, old_path) = match (&m.before, &m.after) {
                (None, None) => return None,
                (None, Some(_)) => (ChangeKind::Added, m.path, None),
                (Some((_, old)), None) => (ChangeKind::Deleted, old.clone(), None),
                (Some((_, old)), Some(_)) if *old != m.path => (ChangeKind::Renamed, m.path, Some(old.clone())),
                (Some(_), Some(_)) => (ChangeKind::Modified, m.path, None),
            };
            Some(RevisionChange {
                path,
                kind,
                old_path,
                before: m.before.map(|(rev, _)| rev),
                after: m.after,
                link: m.link,
            })
        })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}
