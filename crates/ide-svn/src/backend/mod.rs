//! [`ide_vcs::Backend`] for a Subversion working copy: the Changes view, diff
//! viewer, annotate and log.
//!
//! Subversion has no index, so every change is reported as `unstaged`.
//! "Staging" schedules what svn must be told about (`svn add` for an
//! unversioned file, `svn rm` for a missing one); the commit is `svn commit` of
//! the chosen paths.

mod changes;
mod commit;
mod history;
mod revert;
#[cfg(test)]
mod tests;
mod track;

use crate::cli::{args, is_absent, not_committed, target, url_target};
use crate::unversioned::REPOSITORY_DIRS;
use crate::workspace::{BATCH, Rev, WorkingCopy, decode};
use crate::xml;
use crate::xml::{LogEntry, StatusEntry};
use changes::{git_form, list_id, list_name, truncate};
use history::revision_number;
use ide_core::error::ErrorKind;
use ide_core::{CancellationToken, IdeError, IdeResult};
use ide_vcs::{
    Backend, BackendChangelist, BlameLine, BlockHistory, Branch, ChangeKind, ChangedFile, Commit, CommitOptions,
    ConflictDetail, ConflictSide, FileStatus, LineHunk, LogDetails, LogQuery, MergeVersions, PendingChange,
    RevisionChange, TextEncoding, VcsKind, diff_hunks,
};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Bytes of commit targets passed as arguments; beyond it they go in a `--targets` file.
/// Windows allows a command line of 32767 characters.
const MAX_TARGET_ARGUMENTS: usize = 20_000;

/// Above this many paths, svn is asked about the whole working copy instead of each of them.
const MANY_TARGETS: usize = 50;

/// Revisions read to answer a filtered log page, at most.
const LOG_SCAN: u32 = 5000;

/// What a status entry shows in the Changes view; `None` for entries it leaves out.
pub(crate) fn change_kind(entry: &StatusEntry) -> Option<ChangeKind> {
    if entry.tree_conflicted || entry.props == "conflicted" {
        return Some(ChangeKind::Conflicted);
    }
    Some(match entry.item.as_str() {
        "added" if entry.moved_from.is_some() => ChangeKind::Renamed,
        "added" => ChangeKind::Added,
        // The source of a move is part of its destination's `Renamed` entry.
        "deleted" if entry.moved_to.is_some() => return None,
        "deleted" | "missing" => ChangeKind::Deleted,
        "modified" | "replaced" | "obstructed" => ChangeKind::Modified,
        "conflicted" => ChangeKind::Conflicted,
        "unversioned" => ChangeKind::Untracked,
        "normal" | "none" if entry.props == "modified" => ChangeKind::Modified,
        _ => return None,
    })
}

/// A folder entry whose change is its own (properties, a conflict), not that of
/// the files below it.
fn own_change(entry: &StatusEntry) -> bool {
    matches!(entry.item.as_str(), "normal" | "none" | "conflicted") || entry.tree_conflicted
}

/// What `svn commit` of a folder takes along from below it: every scheduled or
/// changed node, unversioned and ignored ones aside.
fn committable(entry: &StatusEntry) -> bool {
    match entry.item.as_str() {
        "unversioned" | "ignored" | "external" => false,
        "normal" | "none" => entry.props != "none" && entry.props != "normal",
        _ => true,
    }
}

/// Paths of `entries` that have other entries below them: folders.
fn parents(entries: &[StatusEntry]) -> HashSet<PathBuf> {
    let mut out = HashSet::new();
    for entry in entries {
        for dir in Path::new(&entry.path).ancestors().skip(1) {
            if !out.insert(dir.to_path_buf()) {
                break;
            }
        }
    }
    out
}

/// `paths` without those below another of them.
pub(crate) fn outermost(mut paths: Vec<PathBuf>) -> Vec<PathBuf> {
    paths.sort();
    paths.dedup();
    let mut out: Vec<PathBuf> = Vec::new();
    for path in paths {
        // Sorted by components, what is below a folder follows it: the last kept is enough.
        if !out.last().is_some_and(|kept| path.starts_with(kept)) {
            out.push(path);
        }
    }
    out
}

/// `path` is a checkout of a version control system itself.
fn is_checkout(path: &Path) -> bool {
    REPOSITORY_DIRS.iter().any(|name| path.join(name).exists())
}

/// `path` is (or holds) a checkout of a version control system: `.git`, `.svn`, `.hg` in it.
fn holds_repository(path: &Path) -> bool {
    // A link to a checkout is only a link.
    if !path.is_dir() || path.is_symlink() {
        return false;
    }
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if REPOSITORY_DIRS.iter().any(|name| dir.join(name).exists()) {
            return true;
        }
        let Ok(children) = std::fs::read_dir(&dir) else { continue };
        stack.extend(children.flatten().filter(|c| c.file_type().is_ok_and(|t| t.is_dir())).map(|c| c.path()));
    }
    false
}

/// Whether `dir` holds nothing but other repositories' checkouts (`.svn`, `.git`), directly
/// or in folders that hold nothing else, down to `depth` levels. An empty folder holds none.
fn only_checkouts(dir: &Path, depth: usize) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    let mut any = false;
    for entry in entries.flatten() {
        let path = entry.path();
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            return false;
        }
        let checkout = path.join(".svn").exists() || path.join(".git").exists();
        if !checkout && (depth == 0 || !only_checkouts(&path, depth - 1)) {
            return false;
        }
        any = true;
    }
    any
}

/// Removes the link itself (Windows removes a link to a folder as a folder).
pub(crate) fn remove_link(path: &Path) -> std::io::Result<()> {
    std::fs::remove_file(path).or_else(|_| std::fs::remove_dir(path))
}

fn remove(path: &Path) {
    let _ = if path.is_symlink() {
        remove_link(path)
    } else if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
}

fn unsupported(what: &str) -> IdeError {
    IdeError::new(ErrorKind::Unavailable, format!("{what} is not available for Subversion working copies"))
}

impl WorkingCopy {
    /// Log messages of `revisions`, read in one `svn log -c` per batch.
    fn messages(&self, revisions: &[u64]) -> IdeResult<HashMap<u64, LogEntry>> {
        self.log_entries(revisions, false, None)
    }
}

/// Whether `svn move` puts a file at `to` as written. svn splits a destination at its last
/// `@`, tidies the part before and joins them again: `sub/@a.txt` becomes `sub@a.txt` and, on
/// Windows, which drops a trailing space or dot from a name, `b @a.txt` becomes `b@a.txt`.
fn svn_keeps_destination(to: &Path) -> bool {
    let text = to.to_string_lossy();
    let Some(at) = text.rfind('@') else { return true };
    let head = &text[..at];
    let seg = head.rsplit(|c| c == '/' || (cfg!(windows) && c == '\\')).next().unwrap_or(head);
    !(seg.is_empty() || seg == "." || seg == ".." || cfg!(windows) && seg.ends_with([' ', '.']))
}

impl WorkingCopy {
    fn changelist_files(&self, name: &str) -> IdeResult<Vec<PathBuf>> {
        Ok(self
            .entries(&[])?
            .into_iter()
            .filter(|e| e.changelist.as_deref() == Some(name))
            .map(|e| PathBuf::from(e.path))
            .collect())
    }
}

impl Backend for WorkingCopy {
    fn root(&self) -> &Path {
        WorkingCopy::root(self)
    }

    fn kind(&self) -> VcsKind {
        VcsKind::Subversion
    }

    /// `trunk`, `branches/x`, `<container>/x` or `tags/x`; outside configured/standard layout, the last folder of the URL.
    fn head_label(&self) -> Option<String> {
        // Read again: the working copy may have been switched in a terminal.
        let repository = self.current_repository();
        if let Some(line) = self.current_line_name(&repository) {
            return Some(line);
        }
        let path = repository.path;
        path.rsplit('/')
            .find(|p| !p.is_empty())
            .map(str::to_owned)
            .or_else(|| repository.root_url.rsplit('/').find(|p| !p.is_empty()).map(str::to_owned))
    }

    fn file_bytes_at(&self, path: &Path, rev: Option<&str>) -> IdeResult<Option<Vec<u8>>> {
        WorkingCopy::file_bytes_at(self, path, rev)
    }

    fn log_details(&self, revision: &str) -> IdeResult<LogDetails> {
        let entry = self.revision_entry(revision_number(revision)?)?;
        Ok(LogDetails {
            message: entry.message.trim_end().to_owned(),
            containing_branches: Vec::new(),
            signature: String::new(),
            signer: String::new(),
            key: String::new(),
            fingerprint: String::new(),
        })
    }

    /// Update Project, Update File / Update Directory: `svn update` of the whole working copy
    /// or of `paths`, its output (the files it changed, the revision reached) sent to `output`.
    /// Conflicts stay for the merge editor.
    fn update(
        &self,
        paths: &[PathBuf],
        cancel: &CancellationToken,
        output: &dyn Fn(String),
    ) -> IdeResult<ide_vcs::UpdateSummary> {
        WorkingCopy::update_reporting(self, paths, None, cancel, output).map(|(_, summary)| summary)
    }

    fn branches(&self) -> IdeResult<Vec<Branch>> {
        // Read when the user opens a branch list (refreshes never read a working copy's lines).
        self.lines(&CancellationToken::new())
    }

    fn switch_to(&self, branch: &str) -> IdeResult<()> {
        self.switch_line(branch, &CancellationToken::new()).map(|_| ())
    }

    /// Files with `svn:needs-lock` stay read-only until locked: making one writable locks it.
    fn open_for_edit(&self, paths: &[PathBuf]) -> IdeResult<bool> {
        let mut locks = Vec::new();
        for path in self.inside(paths) {
            let read_only = std::fs::metadata(&path).is_ok_and(|m| m.permissions().readonly());
            if read_only && self.properties(&path).is_ok_and(|p| p.iter().any(|(name, _)| name == "svn:needs-lock")) {
                locks.push(path);
            }
        }
        if locks.is_empty() {
            return Ok(false);
        }
        self.lock(&locks, "", false, &CancellationToken::new())?;
        Ok(true)
    }

    fn conflict_versions(&self, path: &Path, encoding: TextEncoding) -> IdeResult<MergeVersions> {
        self.merge_versions(path, encoding)
    }

    /// Accept Yours / Accept Theirs. svn takes `mine-full` / `theirs-full` for text and
    /// property conflicts, but only `working` for a tree conflict: there Yours keeps the
    /// working copy as it is, and Theirs discards the local side, leaving what the update or
    /// switch brought (as IntelliJ's svn4idea does).
    fn accept_conflict_side(&self, paths: &[PathBuf], side: ConflictSide) -> IdeResult<()> {
        let tree: Vec<PathBuf> = self
            .entries_at(&self.inside(paths), &["--depth", "empty"])?
            .into_iter()
            .filter(|e| e.tree_conflicted)
            .map(|e| PathBuf::from(e.path))
            .collect();
        let rest: Vec<PathBuf> = paths.iter().filter(|p| !tree.contains(p)).cloned().collect();
        if !rest.is_empty() {
            self.resolve(
                &rest,
                match side {
                    ConflictSide::Ours => crate::ResolveAccept::MineFull,
                    ConflictSide::Theirs => crate::ResolveAccept::TheirsFull,
                },
            )?;
        }
        match side {
            _ if tree.is_empty() => Ok(()),
            ConflictSide::Ours => self.resolve(&tree, crate::ResolveAccept::Working),
            ConflictSide::Theirs => self.revert(&tree),
        }
    }

    fn mark_resolved(&self, paths: &[PathBuf]) -> IdeResult<()> {
        self.resolve(paths, crate::ResolveAccept::Working)
    }

    fn conflict_details(&self, path: &Path) -> IdeResult<Vec<ConflictDetail>> {
        WorkingCopy::conflict_details(self, path)
    }

    /// The svn changelists with their files; a list is its name. Files in no
    /// list are the default list's, which is not reported.
    fn changelists(&self) -> IdeResult<Option<Vec<BackendChangelist>>> {
        let mut lists: std::collections::BTreeMap<String, Vec<ide_core::IpcPath>> = Default::default();
        // The status the Changes view just read: one `svn status` per refresh, not two.
        for entry in self.recent_entries()? {
            if let Some(name) = entry.changelist {
                lists.entry(name).or_default().push(PathBuf::from(entry.path).into());
            }
        }
        Ok(Some(
            lists
                .into_iter()
                .map(|(name, files)| BackendChangelist { id: list_id(&name), name, comment: String::new(), files })
                .collect(),
        ))
    }

    /// svn has no empty changelists: the list exists once a file is moved to it.
    fn create_changelist(&self, name: &str, _comment: &str) -> IdeResult<String> {
        if name.trim().is_empty() {
            return Err(IdeError::invalid("a changelist needs a name of its own"));
        }
        Ok(list_id(name))
    }

    /// A rename moves the list's files to the new name; svn keeps no comment.
    fn edit_changelist(&self, id: &str, name: &str, _comment: &str) -> IdeResult<()> {
        let Some(old) = list_name(id)? else { return Err(IdeError::invalid("the default list has no svn list")) };
        if old == name {
            return Ok(());
        }
        let files = self.changelist_files(old)?;
        if files.is_empty() { Ok(()) } else { self.set_changelist(&files, Some(name)) }
    }

    fn delete_changelist(&self, id: &str) -> IdeResult<()> {
        let Some(name) = list_name(id)? else { return Ok(()) };
        let files = self.changelist_files(name)?;
        if files.is_empty() { Ok(()) } else { self.set_changelist(&files, None) }
    }

    /// Only versioned files can be in an svn changelist; unversioned files and
    /// folders are skipped (the IDE keeps its own list for them).
    fn move_to_changelist(&self, paths: &[PathBuf], id: &str) -> IdeResult<()> {
        let changed = self.entries_of(paths)?;
        let mut chosen = Vec::new();
        // Files only: svn keeps no folders in lists. A deleted file is no longer on disk.
        for path in self.inside(paths).into_iter().filter(|p| !p.is_dir()) {
            match changed.iter().find(|e| Path::new(&e.path) == path.as_path()) {
                Some(e) if matches!(e.item.as_str(), "unversioned" | "ignored" | "external") => {}
                Some(e) => {
                    // A rename's row stands for both halves; a commit of the list needs both.
                    chosen.extend(e.moved_from.iter().map(PathBuf::from));
                    chosen.push(path);
                }
                // An unchanged file is not in `svn status`; it can be in a list too.
                None if path.is_file()
                    && self.run(&[args(["info", "--xml"]), vec![target(&path)]].concat()).is_ok() =>
                {
                    chosen.push(path)
                }
                None => {}
            }
        }
        let name = list_name(id)?;
        if chosen.is_empty() {
            return Ok(());
        }
        self.set_changelist(&chosen, name)
    }

    fn status(&self) -> IdeResult<Vec<FileStatus>> {
        self.status_of(&[])
    }

    fn status_paths(&self, paths: &[PathBuf]) -> IdeResult<Vec<FileStatus>> {
        let inside = self.inside(paths);
        if inside.is_empty() { Ok(Vec::new()) } else { self.status_of(&inside) }
    }

    fn file_at(&self, path: &Path, rev: Option<&str>, encoding: TextEncoding) -> IdeResult<Option<String>> {
        self.text_at(path, &Rev::parse(rev), encoding)
    }

    fn file_mode_at(&self, path: &Path, rev: Option<&str>) -> IdeResult<Option<String>> {
        let rev = Rev::parse(rev);
        // The working side reads the working properties; an unversioned file is a plain file.
        let head = ["proplist", "--xml"];
        let result = match &rev {
            Rev::Other(rev) => self.pegged_at(&head, path, rev, None),
            Rev::Base => self.run(&[args(head), args(["-r", "BASE"]), vec![target(path)]].concat()),
            Rev::Working => self.run(&[args(head), vec![target(path)]].concat()),
        };
        let names = match result {
            Ok(out) => xml::property_names(&out)?,
            Err(e) if is_absent(&e) => {
                let on_disk = rev == Rev::Working && path.symlink_metadata().is_ok();
                return Ok(on_disk.then(|| "100644".to_owned()));
            }
            Err(e) => return Err(e),
        };
        // `svn cat` fails for a path absent at that revision; `proplist` may just print nothing.
        if rev != Rev::Working && names.is_empty() && self.bytes_at(path, &rev)?.is_none() {
            return Ok(None);
        }
        let mode = if names.iter().any(|n| n == "svn:special") {
            "120000"
        } else if names.iter().any(|n| n == "svn:executable") {
            "100755"
        } else {
            "100644"
        };
        Ok(Some(mode.to_owned()))
    }

    fn diff_text(&self, path: &Path, _staged: bool, encoding: TextEncoding) -> IdeResult<String> {
        let entry = self.entries_of(&[path.to_path_buf()])?.into_iter().find(|e| Path::new(&e.path) == path);
        if entry.as_ref().is_some_and(|e| e.item == "unversioned") {
            return Ok(String::new());
        }
        self.working_patch(entry.as_ref(), path, encoding)
    }

    fn working_tree_patch(
        &self,
        path: Option<&Path>,
        against: Option<&str>,
        max_bytes: usize,
        cancel: &CancellationToken,
    ) -> IdeResult<String> {
        let paths: Vec<PathBuf> = path.map(Path::to_path_buf).into_iter().collect();
        let bytes = self.diff(&paths, &Rev::parse(against), Some(cancel))?;
        let mut patch = git_form(&String::from_utf8_lossy(&bytes));
        truncate(&mut patch, max_bytes);
        Ok(patch)
    }

    fn line_hunks(
        &self,
        path: &Path,
        current_text: &str,
        _against_index: bool,
        encoding: TextEncoding,
    ) -> IdeResult<Vec<LineHunk>> {
        // A file that is not committed yet has no markers: all of it is new.
        let Some(base) = self.text_at(path, &Rev::Base, encoding)? else { return Ok(Vec::new()) };
        Ok(diff_hunks(&base, current_text))
    }

    fn blame(
        &self,
        path: &Path,
        text: Option<&str>,
        revision: Option<&str>,
        encoding: TextEncoding,
    ) -> IdeResult<Vec<BlameLine>> {
        let rev = Rev::parse(revision);
        let pending = BlameLine {
            commit: "0".repeat(40),
            author: "Not Committed Yet".into(),
            time_ms: 0.0,
            summary: String::new(),
            origin_path: None,
            origin_line: None,
        };
        // A file not committed yet (added): every line is new, and svn has nothing to annotate.
        if matches!(rev, Rev::Base | Rev::Working) && self.text_at(path, &Rev::Base, encoding)?.is_none() {
            let lines = match text {
                Some(text) => text.split_inclusive('\n').count(),
                None => String::from_utf8_lossy(&std::fs::read(path)?).split_inclusive('\n').count(),
            };
            return Ok(vec![pending; lines]);
        }
        // Without a buffer, svn annotates the working file and leaves its uncommitted lines blank;
        // with one, the base is annotated and the buffer mapped onto it below.
        let out = match (&rev, text) {
            (Rev::Base | Rev::Working, None) => {
                self.remote(&[args(["blame", "--xml"]), vec![target(path)]].concat(), None)?
            }
            (Rev::Base | Rev::Working, Some(_)) => {
                self.remote(&[args(["blame", "--xml", "-r", "BASE"]), vec![target(path)]].concat(), None)?
            }
            (Rev::Other(r), _) => self.pegged_at(&["blame", "--xml"], path, r, None)?,
        };
        let entries = xml::blame(&out)?;
        let mut revisions: Vec<u64> = entries.iter().filter_map(|e| e.revision).collect();
        revisions.sort_unstable();
        revisions.dedup();
        let messages = self.messages(&revisions)?;
        let annotated: Vec<BlameLine> = entries
            .iter()
            .map(|e| match e.revision {
                Some(r) => BlameLine {
                    commit: r.to_string(),
                    author: e.author.clone(),
                    time_ms: e.time_ms,
                    summary: messages.get(&r).and_then(|m| m.message.lines().next()).unwrap_or_default().to_owned(),
                    origin_path: None,
                    // `svn blame` does not tell the line's number in that revision.
                    origin_line: None,
                },
                None => pending.clone(),
            })
            .collect();
        let (Some(text), Rev::Base | Rev::Working) = (text, &rev) else { return Ok(annotated) };
        // Lines of the buffer that differ from the base are not committed yet.
        let base = self.text_at(path, &Rev::Base, encoding)?.unwrap_or_default();
        let total = text.split_inclusive('\n').count();
        let mut out = Vec::with_capacity(total);
        let (mut old, mut new) = (0usize, 0usize);
        for hunk in diff_hunks(&base, text) {
            let unchanged = (hunk.start as usize).saturating_sub(new);
            out.extend(annotated.iter().skip(old).take(unchanged).cloned());
            out.extend(std::iter::repeat_n(pending.clone(), hunk.lines as usize));
            old = hunk.old_start as usize + hunk.old_lines as usize;
            new = hunk.start as usize + hunk.lines as usize;
        }
        out.extend(annotated.iter().skip(old).take(total.saturating_sub(new)).cloned());
        out.resize(total, pending);
        Ok(out)
    }

    fn block_history(
        &self,
        _path: &Path,
        _text: Option<&str>,
        _lines: (u32, u32),
        _encoding: TextEncoding,
        _cancel: &CancellationToken,
    ) -> IdeResult<BlockHistory> {
        Err(unsupported("History for Selection"))
    }

    fn log(&self, query: &LogQuery, cancel: &CancellationToken) -> IdeResult<Vec<Commit>> {
        // Direct lookups by revision (for example, the annotation popup) must not return HEAD.
        if query.path.is_none()
            && query.paths.is_empty()
            && let Some(revision) = query.branch.as_deref().and_then(|id| revision_number(id).ok())
        {
            let entries = self.log_entries(&[revision], false, Some(cancel))?;
            return Ok(entries.values().skip(query.skip as usize).map(|entry| Self::commit_of(entry, None)).collect());
        }
        let mut paths: Vec<PathBuf> = query.paths.iter().map(|p| p.0.clone()).collect();
        paths.extend(query.path.iter().map(|p| p.0.clone()));
        let paths = self.inside(&paths);
        let mut authors: Vec<String> = query.authors.clone();
        authors.extend(query.author.clone());
        let needle = query.text.as_deref().filter(|t| !t.is_empty());
        let filtered = needle.is_some() || !authors.is_empty() || query.since_ms.is_some() || query.until_ms.is_some();
        let wanted = query.skip.saturating_add(query.limit.max(1));
        // One more than shown: the last row's graph parent.
        let fetch = if filtered { LOG_SCAN } else { wanted.saturating_add(1) };
        let mut argv = args(["log", "--xml", "-r", "HEAD:0", "--limit", &fetch.to_string()]);
        match paths.as_slice() {
            // The whole working copy, as the repository has it.
            [] => argv.push(url_target(&self.current_repository().url)),
            // One path follows its own history back through renames.
            [one] => argv.push(target(one)),
            // Several: `svn log URL relative-path…`.
            // `--`: a name may start with `-` (the paths after a URL are taken as written, `@` too).
            many => {
                argv.push("--".into());
                argv.push(url_target(&self.current_repository().url));
                argv.extend(many.iter().map(|p| self.rel(p).into()).collect::<Vec<OsString>>());
            }
        }
        let entries = match self.remote(&argv, Some(cancel)) {
            Ok(out) => xml::log(&out)?,
            // One path the server renamed or deleted since the working copy's revision: its
            // history up to the working copy's base, as `svn log path` gives it.
            Err(e) if is_absent(&e) && paths.len() == 1 => {
                let base = args(["log", "--xml", "-r", "BASE:0", "--limit", &fetch.to_string()]);
                match self.remote(&[base, vec![target(&paths[0])]].concat(), Some(cancel)) {
                    Ok(out) => xml::log(&out)?,
                    // Not committed yet: no history.
                    Err(e) if is_absent(&e) => return Ok(Vec::new()),
                    Err(e) => return Err(e),
                }
            }
            // Not committed yet: no history.
            Err(e) if is_absent(&e) || not_committed(&e) => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        // `123` or `r123` also finds that revision, as a hash finds a Git commit.
        let revision = needle.and_then(|n| {
            let n = n.trim();
            n.strip_prefix(['r', 'R']).unwrap_or(n).parse::<u64>().ok()
        });
        let matches = |e: &LogEntry| {
            let text_ok = revision == Some(e.revision)
                || needle.is_none_or(|n| {
                    if query.text_match_case {
                        e.message.contains(n)
                    } else {
                        e.message.to_lowercase().contains(&n.to_lowercase())
                    }
                });
            let author_ok = authors.is_empty()
                || authors
                    .iter()
                    .any(|a| if query.authors_exact { *a == e.author } else { e.author.contains(a.as_str()) });
            e.revision > 0
                && text_ok
                && author_ok
                && query.since_ms.is_none_or(|since| e.time_ms >= since)
                && query.until_ms.is_none_or(|until| e.time_ms < until)
        };
        let entries: Vec<&LogEntry> = entries.iter().filter(|e| matches(e)).collect();
        Ok(entries
            .iter()
            .enumerate()
            .skip(query.skip as usize)
            .take(query.limit.max(1) as usize)
            .map(|(i, e)| Self::commit_of(e, entries.get(i + 1).map(|older| older.revision)))
            .collect())
    }

    fn commit_files(&self, commit: &str) -> IdeResult<Vec<ChangedFile>> {
        let entry = self.revision_entry(revision_number(commit)?)?;
        Ok(self.revision_files(&entry))
    }

    fn commits_changes(&self, commits: &[String]) -> IdeResult<Vec<RevisionChange>> {
        let mut numbers: Vec<u64> = commits.iter().map(|c| revision_number(c)).collect::<IdeResult<_>>()?;
        numbers.sort_unstable();
        numbers.dedup();
        // Oldest first, so a file touched by several revisions spans the first before and the last after.
        let mut spans: Vec<RevisionChange> = Vec::new();
        let repository = self.current_repository();
        for number in numbers {
            let entry = self.revision_entry(number)?;
            let files = self.revision_files(&entry);
            let previous: HashMap<_, _> = files
                .iter()
                .filter(|file| file.kind != ChangeKind::Added && !spans.iter().any(|span| span.path == file.path))
                .map(|file| {
                    let path = repository.path_of_relative(file.old_path.as_deref().unwrap_or(&file.path));
                    // A file edited under a copied directory was at the source before the copy.
                    let ancestor = entry
                        .paths
                        .iter()
                        .filter_map(|p| {
                            let suffix = path.strip_prefix(&p.path)?.strip_prefix('/')?;
                            p.copy_from.as_ref().map(|source| (p.path.len(), suffix, source))
                        })
                        .max_by_key(|(len, _, _)| *len);
                    let target = match ancestor {
                        Some((_, suffix, (source, revision))) => (format!("{source}/{suffix}"), *revision),
                        None => (path, number.saturating_sub(1)),
                    };
                    (file.path.clone(), target)
                })
                .collect();
            for file in files {
                let after = (file.kind != ChangeKind::Deleted).then(|| number.to_string());
                match spans.iter_mut().find(|s| s.path == file.path) {
                    Some(span) => {
                        span.after = after;
                        span.kind = match (span.before.is_some(), span.after.is_some()) {
                            (false, _) => ChangeKind::Added,
                            (true, false) => ChangeKind::Deleted,
                            (true, true) if span.old_path.is_some() => ChangeKind::Renamed,
                            (true, true) => ChangeKind::Modified,
                        };
                    }
                    None => {
                        let target = previous.get(&file.path);
                        // The revision before is enough to read the file, and costs no request: `svn info`
                        // for the one that last changed it takes a round trip per file.
                        let before = target.map(|(_, revision)| revision.to_string());
                        let old_path =
                            target.map(|(path, _)| self.rel_of_repo_path(path)).filter(|path| path != &file.path);
                        spans.push(RevisionChange {
                            path: file.path,
                            kind: file.kind,
                            old_path,
                            before,
                            after,
                            link: None,
                        });
                    }
                }
            }
        }
        spans.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(spans)
    }

    fn diff_revisions(&self, from: &str, to: &str) -> IdeResult<Vec<ChangedFile>> {
        self.summarize(&Rev::parse(Some(from)), Some(&Rev::parse(Some(to))))
    }

    fn diff_with_worktree(&self, rev: &str) -> IdeResult<Vec<ChangedFile>> {
        self.summarize(&Rev::parse(Some(rev)), None)
    }

    fn numstat_with_worktree(&self, rev: &str) -> IdeResult<Vec<(String, u32, u32)>> {
        let encoding = TextEncoding::from(encoding_rs::UTF_8);
        let rev = Rev::parse(Some(rev));
        let mut stats = Vec::new();
        for file in self.diff_with_worktree(rev.arg())? {
            let path = self.abs(&file.path);
            let old = self.text_at(&path, &rev, encoding)?.unwrap_or_default();
            let new = std::fs::read(&path).map(|b| decode(&b, encoding)).unwrap_or_default();
            let (mut added, mut removed) = (0, 0);
            for hunk in diff_hunks(&old, &new) {
                added += hunk.lines;
                removed += hunk.old_lines;
            }
            stats.push((file.path, added, removed));
        }
        Ok(stats)
    }

    /// `svn add` for unversioned paths, `svn delete` for missing ones, `svn
    /// resolve --accept working` for conflicted ones; changed files need nothing
    /// (there is no index).
    fn stage(&self, paths: &[PathBuf]) -> IdeResult<()> {
        // Its svn commands and the file steps between them run as one write.
        self.exclusively(|| {
            let entries = self.entries_selected(paths)?;
            let pick = |item: &str| {
                outermost(entries.iter().filter(|e| e.item == item).map(|e| PathBuf::from(&e.path)).collect())
            };
            let (new, missing) = (pick("unversioned"), pick("missing"));
            // Staging a conflicted file marks it resolved, as `git add` does after the merge editor.
            let conflicted: Vec<PathBuf> = entries
                .iter()
                .filter(|e| e.item == "conflicted" || e.tree_conflicted || e.props == "conflicted")
                .map(|e| PathBuf::from(&e.path))
                // Only a file that was named: staging a folder resolves nothing below it.
                .filter(|path| paths.contains(path))
                .collect();
            if !conflicted.is_empty() {
                self.resolve(&conflicted, crate::ResolveAccept::Working)?;
            }
            self.add(&new)?;
            for chunk in missing.chunks(BATCH) {
                self.run(&[args(["delete", "--force"]), chunk.iter().map(|p| target(p)).collect()].concat())?;
            }
            Ok(())
        })
    }

    fn unstage(&self, paths: &[PathBuf]) -> IdeResult<()> {
        self.exclusively(|| self.unschedule(paths))
    }

    fn discard(&self, paths: &[PathBuf]) -> IdeResult<()> {
        self.exclusively(|| self.revert(paths))
    }

    fn commit(
        &self,
        message: &str,
        options: &CommitOptions,
        _encoding: &dyn Fn(&Path) -> IdeResult<TextEncoding>,
    ) -> IdeResult<String> {
        if options.amend || options.amend_target.is_some() {
            return Err(unsupported("Amend"));
        }
        if !options.partial.is_empty() {
            return Err(unsupported("Committing only some changes of a file"));
        }
        // A commit is the logged-in user's, at the server's time: nothing to sign off or override.
        if options.sign_off {
            return Err(unsupported("Sign-off"));
        }
        if options.author.as_deref().is_some_and(|a| !a.trim().is_empty()) || options.author_date.is_some() {
            return Err(unsupported("Another author or date"));
        }
        self.exclusively(|| self.submit(message, options))
    }

    fn pending_changes(
        &self,
        options: &CommitOptions,
        max_bytes: usize,
        encoding: &dyn Fn(&Path) -> IdeResult<TextEncoding>,
    ) -> IdeResult<Vec<PendingChange>> {
        let mut budget = max_bytes;
        let mut changes = Vec::new();
        let selection = self.commit_selection(options)?;
        let versioned: Vec<PathBuf> = selection
            .iter()
            .filter(|e| e.item != "unversioned")
            .map(|e| PathBuf::from(&e.path))
            .filter(|p| !p.is_dir())
            .collect();
        let mut parts = self.diffs_of(&versioned)?;
        for entry in selection {
            let path = PathBuf::from(&entry.path);
            let status = match change_kind(&entry) {
                Some(ChangeKind::Added | ChangeKind::Untracked) => "added",
                Some(ChangeKind::Deleted) => "deleted",
                Some(ChangeKind::Renamed) => "renamed",
                _ => "modified",
            };
            let patch = if path.is_dir() {
                String::new()
            } else if entry.item == "unversioned" {
                self.working_patch(Some(&entry), &path, encoding(&path)?)?
            } else {
                let part = parts.remove(&crate::cli::native_bytes(&self.rel(&path))?).unwrap_or_default();
                git_form(&decode(&part, encoding(&path)?))
            };
            let binary = patch.lines().any(|l| l.starts_with("Binary files "));
            let mut truncated = false;
            let diff = (!binary).then(|| {
                let mut patch = patch;
                truncated = truncate(&mut patch, budget);
                budget -= patch.len();
                patch
            });
            changes.push(PendingChange {
                old_path: entry.moved_from.as_ref().map(PathBuf::from),
                path,
                status,
                diff,
                truncated,
            });
        }
        Ok(changes)
    }

    fn files_added(&self, paths: &[PathBuf]) -> IdeResult<()> {
        self.update_created_paths(paths, true)
    }

    fn files_deleted(&self, paths: &[PathBuf]) -> IdeResult<()> {
        let entries = self.entries_of(paths)?;
        // Only what was committed: a file added or moved here and gone is shown deleted as it
        // is, and keeps its schedule for an Undo of the Delete (`svn delete` dropped it: an
        // undone delete of a moved file left its source deleted and the file unversioned).
        let missing = outermost(
            entries
                .iter()
                .filter(|e| e.item == "missing" && e.revision.is_some())
                .map(|e| PathBuf::from(&e.path))
                .collect(),
        );
        for chunk in missing.chunks(BATCH) {
            self.run(&[args(["delete", "--force"]), chunk.iter().map(|p| target(p)).collect()].concat())?;
        }
        Ok(())
    }

    fn file_moved(&self, from: &Path, to: &Path) -> IdeResult<()> {
        self.exclusively(|| self.record_move(from, to))
    }

    fn file_size_at(&self, path: &Path, rev: Option<&str>) -> IdeResult<Option<u64>> {
        self.size_at(path, &Rev::parse(rev))
    }

    fn nested_roots(&self) -> Vec<PathBuf> {
        self.externals().unwrap_or_default()
    }
}
