use crate::review::Author::*;
use crate::review::{advance, hunk_count};

const BASE: &str = "first\nold\nlast\n";
const EDITED: &str = "first\nnew\nlast\n";

#[test]
fn deletion_inside_replacement_stays_pending() {
    let base = "a\nX\nb\n";
    assert_eq!(advance(Some(base), "a\nb\n", "c\nd\n", Other).as_deref(), Some(base));
}

#[test]
fn offsets_cross_insertions_and_deletions() {
    let base = "a\nb\nc\nX\nY\nd\ne\n";
    let before = "a\nadded\nb\nc\nd\ne\n";
    let after = "A\nadded\nB\nc\nd\nE\n";
    assert_eq!(advance(Some(base), before, after, Other).unwrap(), "A\nB\nc\nX\nY\nd\nE\n");
    assert_eq!(crate::review::baseline::committed_base(base, before, base, "a\nb\nc\nd\ne\n"), "a\nb\nc\nd\ne\n");
}

#[test]
fn commit_deletes_only_part_of_a_gap() {
    let base = "a\nX\nY\nb\n";
    let new = "a\nY\nb\n";
    assert_eq!(crate::review::baseline::committed_base(base, "a\nb\n", base, new), new);
}

#[test]
fn a_partial_commit_of_an_unequal_replacement_keeps_the_lines_head_still_has() {
    // The agent replaced A with B and C; only the added B was committed, A is still in HEAD.
    assert_eq!(crate::review::baseline::committed_base("A\n", "B\nC\n", "A\n", "B\nA\n"), "B\nA\n");
    // Both added lines committed, the removal of A was not.
    assert_eq!(crate::review::baseline::committed_base("A\n", "B\nC\n", "A\n", "B\nC\nA\n"), "B\nC\nA\n");
    // A is gone from HEAD: it was committed along with B.
    assert_eq!(crate::review::baseline::committed_base("A\n", "B\nC\n", "A\n", "B\n"), "B\n");
}

#[test]
fn neighbouring_commit_does_not_accept_an_earlier_deletion() {
    let base = "a\nX\nB\n";
    assert_eq!(crate::review::baseline::committed_base(base, "a\nB\n", "a\nb\n", "a\nB\n"), base);
}

#[test]
fn agent_edit_keeps_the_original_base() {
    let base = advance(Some(BASE), BASE, EDITED, Agent);
    assert_eq!(base.as_deref(), Some(BASE));
    assert_eq!(hunk_count(base.as_deref(), EDITED), 1);
}

#[test]
fn outside_edits_follow_the_line_shift_across_a_hunk() {
    let before = "first\nnew\nextra\nlast\n";
    let after = "start\nnew\nextra\nend\n";
    let base = advance(Some(BASE), before, after, Other);
    assert_eq!(base.as_deref(), Some("start\nold\nend\n"));
    assert_eq!(hunk_count(base.as_deref(), after), 1);
}

#[test]
fn editing_inside_a_hunk_keeps_it_pending_until_restored() {
    let after = "first\nrevised\nlast\n";
    let base = advance(Some(BASE), EDITED, after, Other);
    assert_eq!(base.as_deref(), Some(BASE));
    assert_eq!(hunk_count(base.as_deref(), after), 1);
    let restored = advance(base.as_deref(), after, BASE, Other);
    assert_eq!(restored.as_deref(), Some(BASE));
    assert_eq!(hunk_count(restored.as_deref(), BASE), 0);
}

#[test]
fn insertions_at_either_edge_stay_outside_the_hunk() {
    for (after, expected) in
        [("first\nx\nnew\nlast\n", "first\nx\nold\nlast\n"), ("first\nnew\nx\nlast\n", "first\nold\nx\nlast\n")]
    {
        assert_eq!(advance(Some(BASE), EDITED, after, Other).as_deref(), Some(expected));
    }
}

#[test]
fn only_an_insertion_at_the_deletion_point_joins_the_deletion() {
    let before = "first\nlast\n";
    assert_eq!(hunk_count(Some(BASE), before), 1);
    let at = advance(Some(BASE), before, "first\nx\nlast\n", Other);
    assert_eq!(at.as_deref(), Some(BASE));
    let adjacent = advance(Some(BASE), before, "first\nend\n", Other);
    assert_eq!(adjacent.as_deref(), Some("first\nold\nend\n"));
}

#[test]
fn one_edit_spanning_a_hunk_and_its_neighbours_stays_pending_in_full() {
    let after = "start\nrevised\nend\n";
    let base = advance(Some(BASE), EDITED, after, Other);
    assert_eq!(base.as_deref(), Some(BASE));
    assert_eq!(hunk_count(base.as_deref(), after), 1);
}

#[test]
fn two_turns_share_the_first_base_and_count_separate_hunks() {
    let original = "a\nb\nc\n";
    let first = "A\nb\nc\n";
    let second = "again\nb\nC\n";
    let base = advance(Some(original), original, first, Agent);
    let base = advance(base.as_deref(), first, second, Agent);
    assert_eq!(base.as_deref(), Some(original));
    assert_eq!(hunk_count(base.as_deref(), second), 2);
}

#[test]
fn new_file_is_one_hunk_unless_empty() {
    let after = "a\n\nb\n";
    assert_eq!(advance(None, "", after, Agent), None);
    assert_eq!(hunk_count(None, after), 1);
    assert_eq!(hunk_count(None, ""), 0);
    assert_eq!(advance(Some(""), "", after, Agent).as_deref(), Some(""));
}

#[test]
fn crlf_alone_does_not_create_hunks() {
    let crlf = "first\r\nold\r\nlast\r\n";
    assert_eq!(hunk_count(Some(crlf), BASE), 0);
    assert_eq!(hunk_count(Some(crlf), EDITED), 1);
}
