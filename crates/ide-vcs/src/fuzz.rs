//! What the fuzz targets in `fuzz/` run, one function for each; the test replays their saved inputs.

use std::path::Path;

pub fn patch(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    crate::patch::parse_patch(&text);
    let _ = crate::patch::rebase_patch(&text, Path::new("/project/module"), "module/", Path::new("/project"));
    crate::shelf::apply_hunks("one\ntwo\nthree\nfour", &text);
}

/// The old and the new text with a zero byte between them: the patch of every hunk makes the one from the other.
pub fn diff(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let (old, new) = text.split_once('\0').unwrap_or((&text, ""));
    let all: Vec<usize> = (0..crate::diff::line_hunks(old, new).len()).collect();
    let selected = crate::diff::selected_text(old, new, &all);
    let patch = crate::diff::build_partial_patch("a.txt", old, new, &all);
    crate::patch::parse_patch(&patch);
    let applied = crate::shelf::apply_hunks(old, &patch);
    if !text.contains('\r') {
        assert_eq!(selected, new);
        assert_eq!(applied.as_deref(), Some(new));
    }
}

pub fn git_output(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    crate::blame::parse_porcelain(&text, Path::new("/project"), "a.txt");
    crate::ops::parse_numstat(&text);
    crate::ops::parse_numstat_z(&text);
    crate::ops::parse_raw_diff(&text);
    crate::ops::parse_name_status(&text);
    crate::manage::parse_worktrees(&text);
}

#[cfg(test)]
#[path = "../../../fuzz/replay.rs"]
mod replay;

#[test]
fn saved_inputs_are_read() {
    replay::replay(&[("patch", patch), ("diff", diff), ("git_output", git_output)]);
}
