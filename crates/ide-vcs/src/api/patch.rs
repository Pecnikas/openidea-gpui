//! Patches and the shelf.

use super::Repo;
use crate::changelist::{patch, shelf};
use crate::model::patch::{ApplyOutcome, PatchFile, PatchFileDiff, ShelvedChangeList};
use crate::model::status::StagingPatchEntry;
use crate::worktree::text_encoding::TextEncoding;
use ide_core::IdeResult;
use std::path::{Path, PathBuf};

impl Repo {
    // ---- patches and shelf ----

    /// Patch of the local changes of `paths` against HEAD (untracked files included).
    pub fn create_patch(&self, paths: &[PathBuf], reverse: bool) -> IdeResult<String> {
        let _scope = self.execution_scope();
        let rel = self.rel_paths(paths)?;
        Ok(patch::working_patch(self, &rel, reverse, true)?.0)
    }

    /// Patch of the selected sides of the index, with paths relative to the export base.
    pub fn create_staging_patch(
        &self,
        entries: &[StagingPatchEntry],
        reverse: bool,
        prefix: &str,
    ) -> IdeResult<String> {
        let _scope = self.execution_scope();
        patch::staging_patch(self, entries, reverse, prefix)
    }

    /// Patch of the changes made by `commits` (oldest first).
    pub fn create_commits_patch(&self, commits: &[String], reverse: bool) -> IdeResult<String> {
        let _scope = self.execution_scope();
        patch::commits_patch(self, commits, reverse)
    }

    /// A binary-safe patch of the selected files between two revisions.
    pub fn create_revisions_patch(&self, before: &str, after: &str, paths: &[PathBuf]) -> IdeResult<String> {
        self.create_comparison_patch(Some(before), Some(after), paths)
    }

    /// A file comparison patch, optionally against the working tree on either side.
    pub fn create_comparison_patch(
        &self,
        before: Option<&str>,
        after: Option<&str>,
        paths: &[PathBuf],
    ) -> IdeResult<String> {
        let _scope = self.execution_scope();
        patch::revisions_patch(self, before, after, paths)
    }

    pub fn patch_preview(&self, patch: &str) -> IdeResult<Vec<PatchFile>> {
        let _scope = self.execution_scope();
        patch::preview(self, patch)
    }

    pub fn patch_file_diff(
        &self,
        patch: &str,
        path: &str,
        encoding: &dyn Fn(&Path, &[u8]) -> TextEncoding,
    ) -> IdeResult<PatchFileDiff> {
        let _scope = self.execution_scope();
        patch::file_diff::generate(self, patch, path, "", encoding)
    }

    /// Applies a patch to the working tree, 3-way merging when it does not apply cleanly.
    pub fn apply_patch(&self, patch: &str) -> IdeResult<ApplyOutcome> {
        let _scope = self.execution_scope();
        patch::apply_for_review(self, patch, "")
    }

    /// Applies the file sections with the selected destination paths.
    pub fn apply_selected_patch(&self, patch: &str, paths: &[String]) -> IdeResult<ApplyOutcome> {
        let _scope = self.execution_scope();
        patch::apply_selected(self, patch, paths, false)
    }

    /// Applies the patch, or the file sections of `paths`, replacing the files it creates that
    /// are already on disk.
    pub fn apply_patch_overwriting(&self, patch: &str, paths: Option<&[String]>) -> IdeResult<ApplyOutcome> {
        let _scope = self.execution_scope();
        match paths {
            Some(paths) => patch::apply_selected(self, patch, paths, true),
            None => patch::apply_overwriting(self, patch, ""),
        }
    }

    /// Saves the changes of `paths` under `shelf_dir` and reverts them.
    pub fn shelve(&self, shelf_dir: &Path, name: &str, paths: &[PathBuf]) -> IdeResult<ShelvedChangeList> {
        let _scope = self.execution_scope();
        let rel = self.rel_paths(paths)?;
        shelf::shelve(self, shelf_dir, name, &rel)
    }

    pub fn unshelve(&self, shelf_dir: &Path, id: &str, remove: bool) -> IdeResult<ApplyOutcome> {
        let _scope = self.execution_scope();
        shelf::unshelve(self, shelf_dir, id, remove)
    }
}
