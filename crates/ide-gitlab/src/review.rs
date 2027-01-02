//! Positions of inline comments in a merge request's diff. GitLab wants the old line of a
//! removed line, the new line of an added one and both for an unchanged line, so the line the
//! user clicked on one side is looked up in the file's hunks.

use crate::model::{DiffRefs, FileDiff, LineRange, Position, RangeEnd};
use sha1::{Digest as _, Sha1};

/// Where a diff line stands on both sides: for a line that one side lacks, the next one it has.
fn places(diff: &str, pair: LinePair) -> (u32, u32) {
    let (mut old, mut new) = (0, 0);
    for text in diff.lines() {
        if let Some((o, n)) = text.strip_prefix("@@").and_then(parse_header) {
            (old, new) = (o, n);
            continue;
        }
        let first = text.as_bytes().first();
        match (pair.old, pair.new) {
            (None, Some(line)) if first == Some(&b'+') && new == line => return (old, new),
            (Some(line), None) if first == Some(&b'-') && old == line => return (old, new),
            _ => {}
        }
        match first {
            Some(b'+') => new += 1,
            Some(b'-') => old += 1,
            Some(b'\\') => {}
            _ => (old, new) = (old + 1, new + 1),
        }
    }
    (pair.old.unwrap_or(0), pair.new.unwrap_or(0))
}

fn range_end(file: &FileDiff, pair: LinePair) -> RangeEnd {
    let (old, new) = places(&file.diff, pair);
    let path = if file.new_path.is_empty() { &file.old_path } else { &file.new_path };
    let digest: String = Sha1::digest(path.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    let kind = match (pair.old, pair.new) {
        (None, Some(_)) => Some("new".to_owned()),
        (Some(_), None) => Some("old".to_owned()),
        _ => None,
    };
    RangeEnd { line_code: Some(format!("{digest}_{old}_{new}")), kind, old_line: pair.old, new_line: pair.new }
}

/// The line on each side of a diff line (`None` where it does not exist).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinePair {
    pub old: Option<u32>,
    pub new: Option<u32>,
}

/// Finds the line `line` of the new side (`new_side`) or the old side in the hunks of `diff`;
/// a line outside the hunks is unchanged and keeps the offset of the hunk before it.
pub fn line_pair(diff: &str, new_side: bool, line: u32) -> LinePair {
    let (mut old, mut new) = (0u32, 0u32);
    // Offset of new − old after the last hunk seen: the mapping of lines outside hunks.
    let mut offset: i64 = 0;
    let mut in_hunk = false;
    for text in diff.lines() {
        if let Some(header) = text.strip_prefix("@@") {
            let Some((o, n)) = parse_header(header) else { continue };
            // The line asked for lies before this hunk: unchanged.
            let (start, at) = if new_side { (n, line) } else { (o, line) };
            if at < start {
                break;
            }
            (old, new) = (o, n);
            in_hunk = true;
            continue;
        }
        if !in_hunk {
            continue;
        }
        match text.as_bytes().first() {
            Some(b'+') => {
                if new_side && new == line {
                    return LinePair { old: None, new: Some(line) };
                }
                new += 1;
            }
            Some(b'-') => {
                if !new_side && old == line {
                    return LinePair { old: Some(line), new: None };
                }
                old += 1;
            }
            Some(b'\\') => {}
            _ => {
                if (new_side && new == line) || (!new_side && old == line) {
                    return LinePair { old: Some(old), new: Some(new) };
                }
                old += 1;
                new += 1;
            }
        }
        offset = new as i64 - old as i64;
    }
    let other = |l: u32, by: i64| u32::try_from(l as i64 + by).ok().filter(|l| *l > 0);
    if new_side {
        LinePair { old: other(line, -offset), new: Some(line) }
    } else {
        LinePair { old: Some(line), new: other(line, offset) }
    }
}

fn parse_header(header: &str) -> Option<(u32, u32)> {
    // ` -12,7 +12,8 @@ fn x()`
    let mut parts = header.split_whitespace();
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    let start = |s: &str| s.split(',').next()?.parse::<u32>().ok();
    Some((start(old)?, start(new)?))
}

/// The position of a new comment on the lines `start` to `line` of the new side (`new_side`) or the old side of `file`.
pub fn position_for(file: &FileDiff, refs: &DiffRefs, new_side: bool, start: u32, line: u32) -> Position {
    let pair = line_pair(&file.diff, new_side, line);
    let line_range = (start < line).then(|| LineRange {
        start: range_end(file, line_pair(&file.diff, new_side, start)),
        end: range_end(file, pair),
    });
    Position {
        base_sha: refs.base_sha.clone(),
        start_sha: refs.start_sha.clone(),
        head_sha: refs.head_sha.clone(),
        position_type: "text".into(),
        old_path: Some(file.old_path.clone()),
        new_path: Some(file.new_path.clone()),
        old_line: pair.old,
        new_line: pair.new,
        line_range,
    }
}

/// A unified patch of `file` the diff view parses (GitLab sends only the hunks).
pub fn file_patch(file: &FileDiff) -> String {
    let old = if file.new_file { "/dev/null".to_owned() } else { format!("a/{}", file.old_path) };
    let new = if file.deleted_file { "/dev/null".to_owned() } else { format!("b/{}", file.new_path) };
    let mut patch = format!("diff --git a/{} b/{}\n", file.old_path, file.new_path);
    if file.new_file {
        patch.push_str("new file mode 100644\n");
    } else if file.deleted_file {
        patch.push_str("deleted file mode 100644\n");
    } else if file.renamed_file {
        patch.push_str(&format!("rename from {}\nrename to {}\n", file.old_path, file.new_path));
    }
    if !file.diff.is_empty() {
        patch.push_str(&format!("--- {old}\n+++ {new}\n"));
        patch.push_str(&file.diff);
        if !file.diff.ends_with('\n') {
            patch.push('\n');
        }
    }
    patch
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "@@ -10,4 +10,5 @@ fn main() {\n a\n-b\n+B\n+C\n c\n@@ -30,2 +31,2 @@\n x\n-y\n+Y\n";

    #[test]
    fn a_comment_on_several_lines_names_both_ends() {
        let file =
            FileDiff { old_path: "a.rs".into(), new_path: "a.rs".into(), diff: DIFF.into(), ..Default::default() };
        let refs = DiffRefs::default();
        let p = position_for(&file, &refs, true, 11, 13);
        let range = p.line_range.expect("a range");
        // echo -n a.rs | sha1sum
        let sha = "0973b0b779533bb9fb584987e16ebcddbfe706f1";
        let end = |e: &RangeEnd| (e.line_code.clone().unwrap(), e.kind.clone(), e.old_line, e.new_line);
        assert_eq!(end(&range.start), (format!("{sha}_12_11"), Some("new".into()), None, Some(11)), "an added line");
        assert_eq!(end(&range.end), (format!("{sha}_12_13"), None, Some(12), Some(13)), "an unchanged one");
        assert_eq!((p.old_line, p.new_line), (Some(12), Some(13)));
        let sent = serde_json::to_value(&range.end).unwrap();
        assert!(sent.get("type").is_none(), "GitLab wants it left out for an unchanged line: {sent}");
        assert_eq!(position_for(&file, &refs, true, 11, 11).line_range, None);
    }

    #[test]
    fn lines_map_through_the_hunks() {
        assert_eq!(line_pair(DIFF, true, 10), LinePair { old: Some(10), new: Some(10) });
        assert_eq!(line_pair(DIFF, false, 11), LinePair { old: Some(11), new: None });
        assert_eq!(line_pair(DIFF, true, 11), LinePair { old: None, new: Some(11) });
        assert_eq!(line_pair(DIFF, true, 12), LinePair { old: None, new: Some(12) });
        assert_eq!(line_pair(DIFF, true, 13), LinePair { old: Some(12), new: Some(13) });
        // Between the hunks and after them, unchanged lines keep the offset.
        assert_eq!(line_pair(DIFF, true, 20), LinePair { old: Some(19), new: Some(20) });
        assert_eq!(line_pair(DIFF, false, 3), LinePair { old: Some(3), new: Some(3) });
        assert_eq!(line_pair(DIFF, true, 32), LinePair { old: None, new: Some(32) });
        assert_eq!(line_pair(DIFF, false, 31), LinePair { old: Some(31), new: None });
        assert_eq!(line_pair(DIFF, true, 40), LinePair { old: Some(39), new: Some(40) });
    }

    #[test]
    fn patches_carry_headers_for_new_deleted_and_renamed_files() {
        let f = |new_file, deleted_file, renamed_file| FileDiff {
            old_path: "a.rs".into(),
            new_path: if renamed_file { "b.rs".into() } else { "a.rs".into() },
            diff: "@@ -1 +1 @@\n-x\n+y".into(),
            new_file,
            renamed_file,
            deleted_file,
            too_large: None,
        };
        assert!(file_patch(&f(true, false, false)).contains("--- /dev/null\n+++ b/a.rs\n@@ -1 +1 @@\n-x\n+y\n"));
        assert!(file_patch(&f(false, true, false)).contains("--- a/a.rs\n+++ /dev/null\n"));
        assert!(
            file_patch(&f(false, false, true)).contains("rename from a.rs\nrename to b.rs\n--- a/a.rs\n+++ b/b.rs\n")
        );
    }
}
