//! Git mutations, blame and textual diffs.

mod blame;
mod branch;
mod checkout;
mod commit;
mod discard;
mod index;
mod merge;
mod push;
mod stash;
#[cfg(test)]
mod tests;
mod update;

use crate::cli;
use crate::worktree::text_encoding::TextEncoding;
pub(crate) use blame::{blame, blame_inputs_changed, ignore_blame_revision, mailmap_files};
pub(crate) use branch::{
    create_branch, delete_branch, delete_branch_restorable, delete_merged_branch, rename_branch, renamed_remote_start,
    restore_branch, unambiguous_branch_name, undo_branch_creation,
};
pub(crate) use checkout::{
    checkout, checkout_affected_files, checkout_with, merge_affected_files, restore_head, restore_rebase_checkout,
    switch_to_fetched,
};
pub use commit::PendingChange;
pub(crate) use commit::{
    commit, commit_crlf_paths, commit_large_files, commit_message_bytes, commit_metadata_flags, fill_commit_index,
    partial_commit_text, pending_changes, undo_commit,
};
pub(crate) use discard::discard;

use ide_core::{IdeError, IdeResult};
pub(crate) use index::{
    diff_text, forget_deleted_added, require_unfiltered, restore_from, restore_unstaged, stage, stage_hunks,
    stage_patch, stage_without_content, unmerged_paths, unstage, write_index_blob,
};
pub(crate) use merge::{checkout_rebase, merge, merge_attempt, rebase, rebase_branch};
pub(crate) use push::{
    delete_remote_branch, force_push_rejected, has_hook, push, push_branch, push_selected, require_checked_out_branch,
};
pub(crate) use stash::{
    drop_restored_stash, drop_selected_stash, lock_stashes, selected_stash_index, stash_apply, stash_branch,
    stash_drop, stash_push, unstash_selected,
};
use std::path::PathBuf;
pub(crate) use update::{reset_to_upstream, update_branches};

/// Hands on what the hooks of a successful commit printed; `git commit -q` itself is silent.
/// A failed one has it in its error.
pub(crate) fn report_output(out: &cli::Output, output: &dyn Fn(String)) {
    let text = [&out.stderr, &out.stdout].map(|bytes| String::from_utf8_lossy(bytes).trim_end().to_owned());
    let text = text.iter().filter(|text| !text.is_empty()).map(String::as_str).collect::<Vec<_>>().join("\n");
    if !text.is_empty() {
        output(text);
    }
}

/// Removes the temporary index however the partial commit ends.
struct TempIndex(PathBuf);

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(self.0.with_extension("lock"));
    }
}

fn check_rev(rev: &str) -> IdeResult<&str> {
    let rev = rev.trim();
    if rev.is_empty() || rev.starts_with('-') {
        return Err(IdeError::invalid(format!("invalid revision '{rev}'")));
    }
    Ok(rev)
}

// Git headers contain UTF-8 paths; only source lines use the file's encoding.
fn decode_diff(bytes: &[u8], encoding: TextEncoding) -> String {
    let mut hunks = false;
    let mut text = String::new();
    for line in bytes.split_inclusive(|&b| b == b'\n') {
        if line.starts_with(b"diff --git ") {
            hunks = false;
        }
        if line.starts_with(b"@@ ") {
            hunks = true;
        }
        if hunks {
            text.push_str(&crate::worktree::text_encoding::decode_raw(line, encoding));
        } else {
            text.push_str(&String::from_utf8_lossy(line));
        }
    }
    text
}
