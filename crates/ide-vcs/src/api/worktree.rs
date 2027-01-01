//! Status, staging and the files of the working tree.

use super::Repo;
use crate::changelist::patch;
use crate::model::status::{FileStatus, LineHunk};
use crate::worktree::text_encoding::TextEncoding;
use crate::worktree::{diff, status, text_encoding};
use crate::{cli, repo, write};
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::path::{Path, PathBuf};

impl Repo {
    /// The files outside the working tree that say what Git ignores here: `info/exclude` and
    /// the user's `core.excludesFile` (or its default place).
    pub fn ignore_rule_files(&self) -> IdeResult<Vec<PathBuf>> {
        let _scope = self.execution_scope();
        let ask = |args: &[&str]| -> IdeResult<Option<PathBuf>> {
            let result = cli::run_raw(self.root(), args, None)?;
            let text = String::from_utf8_lossy(&result.stdout);
            let line = text.trim_end_matches(['\r', '\n']);
            Ok((result.code == Some(0) && !line.is_empty()).then(|| self.root().join(line)))
        };
        let mut files: Vec<_> = ask(&["rev-parse", "--git-path", "info/exclude"])?.into_iter().collect();
        match ask(&["config", "--path", "core.excludesFile"])? {
            Some(file) => files.push(file),
            None => files.extend(
                std::env::var_os("XDG_CONFIG_HOME")
                    .filter(|dir| !dir.is_empty())
                    .map(PathBuf::from)
                    .or_else(|| std::env::home_dir().map(|home| home.join(".config")))
                    .map(|dir| dir.join("git/ignore")),
            ),
        }
        Ok(files)
    }

    /// Staged (HEAD↔index) and unstaged (index↔worktree, incl. untracked) changes,
    /// sorted by path. Conflicted files report `unstaged: Conflicted` and no staged kind.
    pub fn status(&self) -> IdeResult<Vec<FileStatus>> {
        let _scope = self.execution_scope();
        status::status(self)
    }

    /// Like [`Self::status`], stopping promptly when `cancel` is cancelled.
    pub fn status_cancellable(&self, cancel: &CancellationToken) -> IdeResult<Vec<FileStatus>> {
        let _scope = self.execution_scope();
        status::status_cancellable(self, Some(cancel))
    }

    pub fn ignored_files(&self) -> IdeResult<Vec<FileStatus>> {
        let _scope = self.execution_scope();
        status::ignored_files(self)
    }

    /// Status of `paths` only (absolute; those outside the repository are ignored), for the
    /// dirty-scope refresh after a watcher batch. An empty list is the full status.
    pub fn status_paths(&self, paths: &[PathBuf]) -> IdeResult<Vec<FileStatus>> {
        let _scope = self.execution_scope();
        // Answered in process, limited by the paths as a pathspec: a `git` process per batch
        // costs more than the walk itself (see `status::status_paths`).
        if paths.is_empty() {
            return status::status_paths(self, &[]);
        }
        let mut rel: Vec<String> = paths.iter().filter_map(|p| self.given_rel_path(p).ok()).collect();
        if rel.is_empty() {
            return Ok(Vec::new());
        }
        self.include_index_spellings(&mut rel);
        status::status_paths(self, &rel)
    }

    /// Like [`Self::status_paths`], stopping promptly when `cancel` is cancelled.
    pub fn status_paths_cancellable(
        &self,
        paths: &[PathBuf],
        cancel: &CancellationToken,
    ) -> IdeResult<Vec<FileStatus>> {
        let _scope = self.execution_scope();
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        if paths.is_empty() {
            return status::status_paths_cancellable(self, &[], Some(cancel));
        }
        let mut rel: Vec<String> = paths.iter().filter_map(|p| self.given_rel_path(p).ok()).collect();
        if rel.is_empty() {
            return Ok(Vec::new());
        }
        self.include_index_spellings(&mut rel);
        status::status_paths_cancellable(self, &rel, Some(cancel))
    }

    /// Content of `path` at `rev` (default HEAD); `None` if absent there.
    /// `rev` may be any revision git understands, or `":"` / `":0"` for the index.
    pub fn file_at(
        &self,
        path: &Path,
        rev: Option<&str>,
        encoding: impl Into<TextEncoding>,
    ) -> IdeResult<Option<String>> {
        let encoding = encoding.into();
        let _scope = self.execution_scope();
        Ok(self.blob_of(path, rev.unwrap_or("HEAD"))?.map(|b| text_encoding::decode(&b, encoding).into_owned()))
    }

    /// The file's git mode at `rev` as printed by git (`100644`, `100755`, `120000`…),
    /// `None` when absent there. `rev` follows `file_at`'s rules, `WT` reads the worktree.
    pub fn file_mode_at(&self, path: &Path, rev: Option<&str>) -> IdeResult<Option<String>> {
        let _scope = self.execution_scope();
        if rev == Some("WT") {
            return repo::worktree_mode(self.root(), &self.rel_path(path)?);
        }
        let rel = self.rel_path(path)?;
        let repo = self.gix()?;
        repo::mode_at(&repo, &rel, rev.unwrap_or("HEAD"))
    }

    /// Raw revision bytes, for encoding detection when the working file is absent.
    pub fn file_bytes_at(&self, path: &Path, rev: Option<&str>) -> IdeResult<Option<Vec<u8>>> {
        let _scope = self.execution_scope();
        self.blob_of(path, rev.unwrap_or("HEAD"))
    }

    /// Stage selected decoded hunks, retaining the index encoding, BOM and line endings.
    pub fn stage_hunks(
        &self,
        path: &Path,
        current: &str,
        selected: &[usize],
        encoding: impl Into<TextEncoding>,
    ) -> IdeResult<()> {
        let encoding = encoding.into();
        let _scope = self.execution_scope();
        write::stage_hunks(self, path, current, selected, encoding)
    }

    /// Hunks of `current_text` against HEAD (or the index when `against_index`).
    ///
    /// Deletions have `lines == 0` and `start` = the line of the current text that now
    /// follows the removed block (equal to the line count when removed at the end).
    /// Files absent from the base yield one `Added` hunk; ignored files, binary files and
    /// paths outside the worktree yield no hunks. A staged rename is compared with HEAD's
    /// copy under the name it was committed as.
    pub fn line_hunks(
        &self,
        path: &Path,
        current_text: &str,
        against_index: bool,
        encoding: impl Into<TextEncoding>,
    ) -> IdeResult<Vec<LineHunk>> {
        let encoding = encoding.into();
        let _scope = self.execution_scope();
        let Ok(rel) = self.rel_path(path) else { return Ok(Vec::new()) };
        if rel.is_empty() || rel == ".git" || rel.starts_with(".git/") {
            return Ok(Vec::new());
        }
        let repo = self.gix()?;
        let rev = if against_index { ":0" } else { "HEAD" };
        let mut base = repo::blob_at(&repo, &rel, rev)?;
        if base.is_none()
            && !against_index
            && let Some(committed) = self.committed_path(&rel)
        {
            base = repo::blob_at(&repo, &committed, rev)?;
        }
        match base {
            Some(base) if text_encoding::is_binary(&base, encoding) => Ok(Vec::new()),
            Some(base) => Ok(diff::line_hunks(&text_encoding::decode(&base, encoding), current_text)),
            None => {
                if repo::is_ignored(&repo, &rel)? {
                    return Ok(Vec::new());
                }
                Ok(diff::all_added(current_text))
            }
        }
    }

    /// Working tree against a revision, optionally restricted to a file. Bounded and cancellable.
    pub fn working_tree_patch(
        &self,
        path: Option<&Path>,
        against: Option<&str>,
        max_bytes: usize,
        cancel: &CancellationToken,
    ) -> IdeResult<String> {
        let _scope = self.execution_scope();
        let rev = against.unwrap_or("HEAD");
        if rev.is_empty() || rev.starts_with('-') || rev.contains('\0') {
            return Err(ide_core::IdeError::invalid("invalid revision"));
        }
        let rel = path.map(|p| self.rel_path(p)).transpose()?;
        let overrides = cli::filter_overrides(self.root(), cancel)?;
        let mut args: Vec<&str> = overrides.iter().map(String::as_str).collect();
        args.extend(["--literal-pathspecs", "--no-pager", "diff"]);
        args.extend(patch::DIFF_FORMAT);
        args.extend_from_slice(cli::submodule_guards());
        args.extend([rev, "--"]);
        if let Some(rel) = &rel {
            args.push(rel);
        }
        let out = cli::run_bounded(self.root(), &args, cancel, max_bytes)?;
        Ok(out.stdout_str())
    }

    /// Unified diff of a file: index↔worktree (`staged == false`, untracked files diff
    /// against /dev/null) or HEAD↔index (`staged == true`). Empty when unchanged.
    pub fn diff_text(&self, path: &Path, staged: bool, encoding: impl Into<TextEncoding>) -> IdeResult<String> {
        let encoding = encoding.into();
        let _scope = self.execution_scope();
        write::diff_text(self, path, staged, encoding)
    }

    // ---- writes (git CLI) ----
    pub fn stage(&self, paths: &[PathBuf]) -> IdeResult<()> {
        let _scope = self.execution_scope();
        write::stage(self, paths)
    }

    pub fn stage_without_content(&self, paths: &[PathBuf]) -> IdeResult<()> {
        let _scope = self.execution_scope();
        write::stage_without_content(self, paths)
    }

    pub fn unstage(&self, paths: &[PathBuf]) -> IdeResult<()> {
        let _scope = self.execution_scope();
        write::unstage(self, paths)
    }

    /// Restores the selected worktree files from the index.
    pub fn restore_unstaged(&self, paths: &[PathBuf]) -> IdeResult<()> {
        let _scope = self.execution_scope();
        write::restore_unstaged(self, paths)
    }

    /// Replaces the selected worktree files with their content in `source`.
    pub fn restore_from(&self, source: &str, paths: &[PathBuf]) -> IdeResult<()> {
        let _scope = self.execution_scope();
        write::restore_from(self, source, paths)
    }

    /// Applies a unified-diff patch to the index (partial staging of hunks/lines).
    /// Zero-context patches (see [`build_partial_patch`]) are accepted.
    pub fn stage_patch<E: Into<TextEncoding>>(
        &self,
        patch: &str,
        encoding: &dyn Fn(&Path) -> IdeResult<E>,
    ) -> IdeResult<()> {
        let _scope = self.execution_scope();
        for file in patch::parse_patch(patch) {
            write::require_unfiltered(self, &file.path)?;
        }
        write::stage_patch(self, patch, &|path| encoding(path).map(Into::into))
    }

    /// Stages a formatter's edits against the index text it started from.
    pub fn stage_formatted_text(
        &self,
        path: &Path,
        before: &str,
        after: &str,
        encoding: impl Into<TextEncoding>,
    ) -> IdeResult<()> {
        let encoding = encoding.into();
        let _scope = self.execution_scope();
        let rel = self.rel_path(path)?;
        let staged = self
            .blob_of(path, ":0")?
            .filter(|bytes| !text_encoding::is_binary(bytes, encoding))
            .ok_or_else(|| IdeError::invalid("The selected index text changed"))?;
        let staged = text_encoding::decode(&staged, encoding);
        if diff::normalize_eol(&staged) != before {
            return Err(IdeError::invalid("The selected index text changed"));
        }
        let hunks = diff::line_hunks(&staged, after);
        let selected: Vec<_> = (0..hunks.len()).collect();
        let patch = diff::build_partial_patch(&rel, &staged, after, &selected);
        write::stage_patch(self, &patch, &|_| Ok(encoding))
    }

    /// Discards unstaged changes: tracked paths are restored from the index (staged
    /// changes are kept), untracked files and directories are deleted. A submodule goes back
    /// to the commit the index records, with its tracked files restored.
    pub fn discard(&self, paths: &[PathBuf]) -> IdeResult<()> {
        let _scope = self.execution_scope();
        write::discard(self, paths)
    }

    /// Whether the repository has an executable hook `name` (e.g. `pre-push`), wherever
    /// `core.hooksPath` puts it: the Push dialog then offers to skip it.
    pub fn has_hook(&self, name: &str) -> IdeResult<bool> {
        let _scope = self.execution_scope();
        write::has_hook(self, name)
    }
}
