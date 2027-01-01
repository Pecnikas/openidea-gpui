//! Staging and unstaging.

use super::decode_diff;
use crate::api::Repo;
use crate::cli;
use crate::cli::run;
use crate::repo::gx;
use crate::worktree::case_rename;
use crate::worktree::text_encoding::{TextEncoding, decode, encode, has_bom, is_binary};
use crate::write::blame::run_paths;
use gix::bstr::{BStr, ByteSlice};
use ide_core::{IdeError, IdeResult};
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

pub(crate) fn diff_text(r: &Repo, path: &Path, staged: bool, encoding: TextEncoding) -> IdeResult<String> {
    let rel = r.rel_path(path)?;
    if !crate::cli::execution::execution_allowed() {
        let old = r.file_at(path, Some(if staged { "HEAD" } else { ":0" }), encoding)?.unwrap_or_default();
        let new = if staged {
            r.file_at(path, Some(":0"), encoding)?.unwrap_or_default()
        } else {
            std::fs::read(r.abs_path(&rel)).map(|b| decode(&b, encoding).into_owned()).unwrap_or_default()
        };
        let selected: Vec<_> = (0..crate::worktree::diff::line_hunks(&old, &new).len()).collect();
        return Ok(crate::worktree::diff::build_partial_patch(&rel, &old, &new, &selected));
    }
    let base =
        ["-c", "diff.noprefix=false", "-c", "diff.mnemonicPrefix=false", "-c", "diff.external=", "--literal-pathspecs"];
    let in_index = {
        let repo = r.gix()?;
        let index = repo.index_or_empty().map_err(gx)?;
        index.entry_index_by_path(BStr::new(rel.as_bytes())).is_ok()
    };
    let mut args: Vec<&str> = base.to_vec();
    if !staged && !in_index {
        // Untracked: show the whole file as added.
        args.extend(["diff", "--no-color", "--no-ext-diff", "--no-index", "--", "/dev/null", &rel]);
        let out = cli::run_raw(r.root(), &args, None)?;
        return match out.code {
            Some(0) | Some(1) => Ok(decode_diff(&out.stdout, encoding)),
            code => Err(cli::failure(&args, &out.stderr, &out.stdout, code)),
        };
    }
    args.extend(["diff", "--no-color", "--no-ext-diff"]);
    if staged {
        args.push("--cached");
    }
    args.extend(["--", &rel]);
    Ok(decode_diff(&run(r.root(), &args, None)?.stdout, encoding))
}

pub(crate) fn stage(r: &Repo, paths: &[PathBuf]) -> IdeResult<()> {
    let rel = r.rel_paths(paths)?;
    run_paths(r, &["add", "-A"], &rel)
}

pub(crate) fn stage_without_content(r: &Repo, paths: &[PathBuf]) -> IdeResult<()> {
    run_paths(r, &["add", "--intent-to-add"], &r.rel_paths(paths)?)
}

pub(crate) fn restore_unstaged(r: &Repo, paths: &[PathBuf]) -> IdeResult<()> {
    use gix::index::entry::{Flags, Stage};
    let rel = r.rel_paths(paths)?;
    let repo = r.gix()?;
    let index = repo.index_or_empty().map_err(gx)?;
    for path in &rel {
        // An intent-to-add entry stands in for an absent file, even though Git gives it an empty blob.
        if index
            .entry_by_path_and_stage(BStr::new(path.as_bytes()), Stage::Unconflicted)
            .is_none_or(|entry| entry.flags.contains(Flags::INTENT_TO_ADD))
        {
            return Err(IdeError::invalid(format!("No staged version to restore for {path}")));
        }
    }
    run_paths(r, &["restore", "--worktree"], &rel)
}

/// Writes the content `paths` have in `source` to the working tree, as a checkout does (filters, modes and
/// links included); the index stays as it is.
pub(crate) fn restore_from(r: &Repo, source: &str, paths: &[PathBuf]) -> IdeResult<()> {
    if source.trim().is_empty() || source.starts_with('-') {
        return Err(IdeError::invalid("invalid revision"));
    }
    run_paths(r, &["restore", &format!("--source={source}"), "--worktree"], &r.rel_paths(paths)?)
}

pub(crate) fn unstage(r: &Repo, paths: &[PathBuf]) -> IdeResult<()> {
    let rel = case_rename::with_both_names(r, r.rel_paths(paths)?)?;
    if r.has_head()? {
        run_paths(r, &["restore", "--staged"], &rel)
    } else {
        run_paths(r, &["rm", "--cached", "-r", "-q", "--ignore-unmatch"], &rel)
    }
}

/// Whether the index may hold files at or below `rel` that HEAD doesn't. Deleting files asks this
/// for each of them, and most are untracked or committed: that is told without starting Git, which
/// takes long on some Windows machines. Many tracked files at once are left to Git.
pub(super) fn may_be_added(r: &Repo, rel: &[String]) -> IdeResult<bool> {
    const LOOKUPS: usize = 200;
    let repo = r.gix()?;
    if !repo.index_path().try_exists()? {
        return Ok(true);
    }
    let index = repo.open_index().map_err(gx)?;
    if index.is_sparse() {
        return Ok(true);
    }
    let mut tracked = Vec::new();
    for path in rel {
        if path.is_empty() {
            return Ok(true);
        }
        let below = format!("{}/", path.trim_end_matches('/'));
        tracked.extend(index.entry_index_by_path(path.as_str().into()).ok().map(|i| &index.entries()[i]));
        tracked.extend(index.prefixed_entries(below.as_str().into()).into_iter().flatten());
        if tracked.len() > LOOKUPS {
            return Ok(true);
        }
    }
    if tracked.is_empty() {
        return Ok(false);
    }
    let head = repo.head_tree().map_err(gx)?;
    for entry in tracked {
        let path = entry.path(&index).split(|b| *b == b'/');
        if head.lookup_entry(path).map_err(gx)?.is_none() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// IDEA: a deleted file that was only added (not yet committed) also leaves the index, rather
/// than staying staged as added while gone from disk (`AD`).
pub(crate) fn forget_deleted_added(r: &Repo, paths: &[PathBuf]) -> IdeResult<()> {
    let rel = r.rel_paths(paths)?;
    if !may_be_added(r, &rel).unwrap_or(true) {
        return Ok(());
    }
    let args =
        ["--literal-pathspecs", "diff", "--cached", "--name-only", "--no-renames", "--diff-filter=A", "-z", "--"];
    let out = cli::run_paths(r.root(), &args, &rel)?;
    let added: Vec<String> = out
        .stdout_str()
        .split('\0')
        .filter(|path| !path.is_empty() && std::fs::symlink_metadata(r.abs_path(path)).is_err())
        .map(str::to_owned)
        .collect();
    run_paths(r, &["rm", "--cached", "-q", "--ignore-unmatch"], &added)
}

/// The cache-tree and the entry offsets can be rebuilt after a move. Every other extension
/// needs to be preserved, including those that Gitoxide's reader skips.
fn rebuildable_index_extensions(mut extensions: &[u8]) -> bool {
    while !extensions.is_empty() {
        let Some((signature, data)) = extensions.split_first_chunk::<4>() else { return false };
        let Some((len, data)) = data.split_first_chunk::<4>() else { return false };
        if !matches!(signature, b"TREE" | b"EOIE" | b"IEOT") {
            return false;
        }
        let Some(rest) = data.get(u32::from_be_bytes(*len) as usize..) else { return false };
        extensions = rest;
    }
    true
}

/// A file or folder the IDE moved keeps its index entries under the new name, as `git mv` would
/// have: an added file stays added (also intent-to-add), a committed one shows as renamed, and
/// staged content stays staged. Left as they were: paths Git does not track, entries whose new
/// path the index already has (or has a file above or below), conflicted entries (`git mv` refuses
/// those), entries whose file was already gone from disk or is now a folder, entries marked
/// skip-worktree or assume-unchanged, intent-to-add entries whose file turned into a symlink or
/// back, what lies behind a symlink or inside another repository, and submodules (their
/// `.gitmodules` would need moving).
/// With `only`, just the entries at those paths move. Returns where the moved entries went.
pub(crate) fn move_index_entries(
    r: &Repo,
    from: &Path,
    to: &Path,
    only: Option<&HashSet<PathBuf>>,
) -> IdeResult<Vec<PathBuf>> {
    use gix::index::{
        entry::{Flags, Mode, Stage, Stat},
        write::{Extensions, Options},
    };
    fn under<'a>(path: &'a [u8], dir: &[u8]) -> Option<&'a [u8]> {
        path.strip_prefix(dir).filter(|rest| rest.is_empty() || rest.starts_with(b"/"))
    }
    let from = r.given_rel_path(from)?;
    let to = r.given_rel_path(to)?;
    if from.is_empty() || to.is_empty() || from == to || only.is_some_and(HashSet::is_empty) {
        return Ok(Vec::new());
    }
    let repo = r.gix()?;
    let fold = crate::repo::ignores_case(&repo);
    let key = |path: &[u8]| if fold { path.to_ascii_lowercase() } else { path.to_vec() };
    let index_path = repo.index_path();
    if !index_path.try_exists()? {
        return Ok(Vec::new());
    }
    // Hold Git's normal index lock from the planning read until publication so a concurrent
    // stage cannot be overwritten by a move planned from an earlier index.
    let mut lock = crate::worktree::staged_text::lock_index(&index_path)?;
    let _status_writes = crate::worktree::index_writes::lock();
    let mut index = repo.open_index().map_err(gx)?;
    // Only the source uses the index's spelling. The destination keeps the requested casing.
    let from = if fold { crate::repo::index_spelling(&index, &from).unwrap_or(from) } else { from };
    if from == to {
        return Ok(Vec::new());
    }
    let moved_link = std::fs::symlink_metadata(r.abs_path(&to)).is_ok_and(|m| m.file_type().is_symlink());
    // What stays in the index: the entries that are not moving, and the folders above them.
    let mut staying = std::collections::HashSet::new();
    let mut staying_dirs = std::collections::HashSet::new();
    for path in index.entries().iter().map(|e| e.path(&index)).filter(|path| under(path, from.as_bytes()).is_none()) {
        let path = key(path);
        for (i, _) in path.iter().enumerate().filter(|(_, b)| **b == b'/') {
            staying_dirs.insert(path[..i].to_vec());
        }
        staying.insert(path);
    }
    // A folder on the way that is a symlink or another repository is not where the entry's file
    // went, nor where it came from.
    let crossed = |rel: &str| {
        Path::new(rel).ancestors().skip(1).filter(|p| !p.as_os_str().is_empty()).any(|p| {
            let abs = r.abs_path(&p.to_string_lossy());
            abs.join(".git").exists() || std::fs::symlink_metadata(&abs).is_ok_and(|m| m.file_type().is_symlink())
        })
    };
    if crossed(&from) {
        return Ok(Vec::new());
    }
    let mut removed = HashSet::new();
    let mut replacements = Vec::new();
    let mut moved = Vec::new();
    for (position, entry) in index.entries().iter().enumerate() {
        let path: &[u8] = entry.path(&index);
        let Some(rest) = under(path, from.as_bytes()) else { continue };
        if only.is_some_and(|only| !only.contains(&r.abs_path(&String::from_utf8_lossy(path)))) {
            continue;
        }
        if entry.stage() != Stage::Unconflicted {
            return Ok(Vec::new());
        }
        let new = [to.as_bytes(), rest].concat();
        let Ok(new_rel) = std::str::from_utf8(&new) else { continue };
        let taken = staying_dirs.contains(&key(&new))
            || Path::new(new_rel)
                .ancestors()
                .filter(|p| !p.as_os_str().is_empty())
                .any(|p| staying.contains(&key(p.to_string_lossy().as_bytes())));
        let Ok(meta) = std::fs::symlink_metadata(r.abs_path(new_rel)) else { continue };
        let hidden = entry.flags.intersects(Flags::SKIP_WORKTREE | Flags::ASSUME_VALID);
        // An intent-to-add entry still describes the working file and must match its kind.
        let retyped = entry.flags.contains(Flags::INTENT_TO_ADD)
            && (entry.mode == Mode::SYMLINK) != meta.file_type().is_symlink();
        if taken
            || hidden
            || retyped
            || entry.mode == Mode::COMMIT
            || meta.is_dir()
            || (moved_link && !rest.is_empty())
            || crossed(new_rel)
        {
            continue;
        }
        moved.push(r.abs_path(new_rel));
        removed.insert(position);
        replacements.push((new, entry.id, entry.flags, entry.mode));
    }
    if replacements.is_empty() {
        return Ok(moved);
    }
    if index.link().is_some() || index.is_sparse() {
        return Err(IdeError::unavailable("The Git index uses a split or sparse representation"));
    }

    // Require a lossless round trip of the entry data so the writer cannot drop unsupported
    // flags or change an index version it cannot write. Check the extension bytes separately
    // because their caches may have a different encoding even when the entries are identical.
    let original = std::fs::read(&index_path)?;
    let hash = repo.object_hash();
    let skip_hash = original.ends_with(hash.null().as_bytes());
    let options = Options { extensions: Extensions::None, skip_hash };
    let mut encoded = Vec::with_capacity(original.len());
    index.write_to(&mut encoded, options).map_err(gx)?;
    let entries_end = encoded.len() - hash.len_in_bytes();
    let extension_end = original.len().saturating_sub(hash.len_in_bytes());
    if original.get(..entries_end) != Some(&encoded[..entries_end])
        || !original.get(entries_end..extension_end).is_some_and(rebuildable_index_extensions)
    {
        return Err(IdeError::unavailable("The Git index cannot be rewritten without losing information"));
    }

    index.remove_entries(|position, _, _| removed.contains(&position));
    let original_timestamp = index.timestamp();
    for entry in index.entries_mut() {
        // Once the index has a newer timestamp, Git won't check the contents of a racily clean
        // entry unless its cached stat data differs. Allow for Git builds that compare whole seconds.
        if entry.stat.is_racy(original_timestamp, Default::default()) {
            entry.stat.size = 0;
        }
    }
    for (path, id, flags, mode) in replacements {
        // Clear the stat cache so any unstaged changes at the new path are compared with its staged blob.
        index.dangerously_push_entry(Stat::default(), id, flags, mode, path.as_bstr());
    }
    index.sort_entries();
    // Both the old and new parent trees need rebuilding.
    index.remove_tree();
    encoded.clear();
    index.write_to(&mut encoded, options).map_err(gx)?;
    let permissions = std::fs::metadata(&index_path)?.permissions();
    lock.with_mut(|out| {
        out.write_all(&encoded)?;
        out.set_permissions(permissions)?;
        out.sync_all()
    })?;
    lock.commit().map_err(gx)?;
    Ok(moved)
}

impl Repo {
    /// [`Backend::file_moved`](crate::Backend::file_moved) for Git, limited to the entries at
    /// `only` when given (an undo takes back just what the move carried). Returns where the
    /// moved entries went.
    pub fn move_index_entries(
        &self,
        from: &Path,
        to: &Path,
        only: Option<&HashSet<PathBuf>>,
    ) -> IdeResult<Vec<PathBuf>> {
        let _scope = self.execution_scope();
        if !crate::cli::execution::execution_allowed() {
            return Ok(Vec::new());
        }
        move_index_entries(self, from, to, only)
    }
}

pub(crate) fn stage_patch(r: &Repo, patch: &str, encoding: &dyn Fn(&Path) -> IdeResult<TextEncoding>) -> IdeResult<()> {
    if patch.trim().is_empty() {
        return Ok(());
    }
    let mut patch = patch.to_string();
    if !patch.ends_with('\n') {
        patch.push('\n');
    }
    if crate::changelist::patch::parse_patch(&patch)
        .iter()
        .any(|file| encoding(&r.abs_path(&file.path)).is_ok_and(TextEncoding::has_ascii_conversion))
    {
        return crate::changelist::patch::stage_converted_patch(r, &patch, encoding);
    }
    let bytes = crate::changelist::patch::encode_text_patch(r, &patch, encoding)?;
    let paths: Vec<String> = crate::changelist::patch::parse_patch(&patch)
        .into_iter()
        .flat_map(|file| [Some(file.path), file.old_path])
        .flatten()
        .collect();
    crate::worktree::staged_text::apply_to_index(r, &paths, &bytes)
}

/// Paths with unresolved conflicts (index stages 1–3).
pub(crate) fn unmerged_paths(r: &Repo) -> IdeResult<Vec<String>> {
    let out = run(
        r.root(),
        &["diff", "--cached", "--no-ext-diff", "--no-textconv", "--name-only", "--diff-filter=U", "-z"],
        None,
    )?;
    Ok(out.stdout_str().split('\0').filter(|s| !s.is_empty()).map(str::to_string).collect())
}

pub(crate) fn write_index_blob(
    r: &Repo,
    rel: &str,
    bytes: &[u8],
    env: &[(&str, &std::ffi::OsStr)],
) -> IdeResult<String> {
    let entry =
        cli::run_env(r.root(), &["--literal-pathspecs", "ls-files", "--stage", "--", rel], None, env)?.stdout_str();
    let mode = entry.split_whitespace().next().unwrap_or("100644");
    let id = run(r.root(), &["hash-object", "-w", "--stdin"], Some(bytes))?.stdout_str();
    cli::run_env(r.root(), &["update-index", "--add", "--cacheinfo", mode, id.trim(), rel], None, env)?;
    Ok(id.trim().to_owned())
}

/// Refuses to stage a part of a file that has a clean filter (git-crypt, Git LFS): the part goes
/// into the index as it is, without the filter, so an encrypted file would be committed readable.
pub(crate) fn require_unfiltered(r: &Repo, rel: &str) -> IdeResult<()> {
    let repo = r.gix()?;
    let index = repo.index_or_empty().map_err(gx)?;
    let mut attributes = repo
        .attributes_only(&index, gix::worktree::stack::state::attributes::Source::WorktreeThenIdMapping)
        .map_err(gx)?;
    let mut matches = attributes.selected_attribute_matches(["filter"]);
    attributes.at_path(rel, None).map_err(gx)?.matching_attributes(&mut matches);
    let filter = matches.iter_selected().find_map(|m| m.assignment.state.as_bstr().map(ToString::to_string));
    let Some(filter) = filter else { return Ok(()) };
    for command in ["clean", "process"] {
        let out = cli::run_raw(r.root(), &["config", "--get", &format!("filter.{filter}.{command}")], None)?;
        if out.code == Some(0) && !out.stdout_str().trim().is_empty() {
            return Err(IdeError::invalid(format!(
                "{rel} goes through the Git filter `{filter}`, which staging a part of it would skip. Stage or commit the whole file"
            )));
        }
    }
    Ok(())
}

pub(crate) fn stage_hunks(
    r: &Repo,
    path: &Path,
    current: &str,
    selected: &[usize],
    encoding: TextEncoding,
) -> IdeResult<()> {
    if selected.is_empty() {
        return Ok(());
    }
    let rel = r.rel_path(path)?;
    require_unfiltered(r, &rel)?;
    let repo = r.gix()?;
    let staged = crate::worktree::staged_text::index_entry(&repo, &rel)?;
    let base = match staged {
        Some((mode, id)) if !mode.is_submodule() => crate::repo::blob_data(&repo, id)?,
        _ => Vec::new(),
    };
    if is_binary(&base, encoding) {
        return Err(IdeError::invalid("binary files cannot be staged partially"));
    }
    let old = decode(&base, encoding);
    let hunks = crate::worktree::diff::line_hunks(&old, current);
    if selected.iter().any(|&i| i >= hunks.len()) {
        return Err(IdeError::invalid("hunk no longer exists"));
    }
    let text = crate::worktree::diff::selected_text(&old, current, selected);
    let bytes = encode(&text, encoding, has_bom(&base, encoding))?;
    crate::worktree::staged_text::replace_staged_blob(r, &rel, staged, &bytes)
}
