
use crate::ops::checkout::read_wc_format;
use crate::ops::conflict::tree_description;
use crate::ops::merge::{merge_revision_args, parse_merge_output, parse_svn_action_line};
use crate::ops::remote::{escape_path, resolve_export_dest};
use crate::ops::update::{
    parse_update, property_conflicts, reached_revision, shown_items, updated_items, with_repo_paths,
};
use crate::xml;
use std::path::{Path, PathBuf};

fn actions(items: &[ide_vcs::UpdatedItem]) -> Vec<(String, String)> {
    items.iter().map(|i| (i.path.display().to_string(), i.action.clone())).collect()
}

/// Review of #8212, H8: svn 1.15's output with an external at a newer revision than the
/// working copy, and a file name holding a quote.
#[test]
fn an_external_at_a_newer_revision_is_not_the_working_copys() {
    let out = "Updating '/w/wc':\nSkipped '/w/wc/don't.txt' -- Node remains in conflict\n\nFetching external item into '/w/wc/ext':\nExternal at revision 12.\n\nAt revision 4.\nSummary of conflicts:\n  Skipped paths: 1\n";
    assert_eq!(reached_revision(out), Some(4));
    let parsed = parse_update(out, Path::new("/w/wc"));
    assert_eq!(actions(&parsed.items), [("/w/wc/don't.txt".to_owned(), "skipped".to_owned())]);
    assert_eq!(parsed.externals, [(PathBuf::from("/w/wc/ext"), Vec::new(), Some(12))]);
}

/// H8: an external's files are its own, at its own revision, not the working copy's.
#[test]
fn an_externals_files_are_kept_apart() {
    let out = "Updating '/w/wc':\nU    /w/wc/a.txt\n\nFetching external item into '/w/wc/ext':\nU    /w/wc/ext/ext_file.txt\nUpdated external to revision 3.\n\nUpdated to revision 5.\n";
    assert_eq!(reached_revision(out), Some(5));
    let parsed = parse_update(out, Path::new("/w/wc"));
    assert_eq!(actions(&parsed.items), [("/w/wc/a.txt".to_owned(), "U   ".to_owned())]);
    let (root, items, reached) = &parsed.externals[0];
    assert_eq!(
        (root.as_path(), actions(items), *reached),
        (Path::new("/w/wc/ext"), vec![("/w/wc/ext/ext_file.txt".to_owned(), "U   ".to_owned())], Some(3))
    );
}

/// H8, M4: quotes and spaces of a name are kept; a name holding "revision 9" is no summary.
#[test]
fn names_with_quotes_spaces_and_revision_words() {
    let out = "Restored '/w/o'connor/it's.txt'\nSkipped missing target: '/w/a b'\nU    /w/ lead.txt\nU    /w/trail.txt \nU    /w/see revision 999\nE    /w/existed.txt\nU     \nAt revision 4.\n";
    assert_eq!(reached_revision(out), Some(4));
    assert_eq!(
        actions(&parse_update(out, Path::new("/w")).items),
        [
            ("/w/o'connor/it's.txt", "restored"),
            ("/w/a b", "skipped"),
            ("/w/ lead.txt", "U   "),
            ("/w/trail.txt ", "U   "),
            ("/w/see revision 999", "U   "),
            ("/w/existed.txt", "E   "),
        ]
        .map(|(p, a)| (p.to_owned(), a.to_owned()))
    );
}

/// M2, M11: property and tree conflicts, merges and updated properties keep their columns;
/// Update Info counts what it shows (all but `E`).
#[test]
fn conflicts_and_counts() {
    let out = " C   /w/props.txt\n   C /w/tree.txt\nCC   /w/both.txt\nGU   /w/gu.txt\nE    /w/e.txt\nD    /w/r.txt\nA    /w/r.txt\nUpdated to revision 3.\n";
    let items = parse_update(out, Path::new("/w")).items;
    assert_eq!(
        items.iter().map(|i| i.action.as_str()).collect::<Vec<_>>(),
        [" C  ", "   C", "CC  ", "GU  ", "E   ", "D   ", "A   "]
    );
    assert_eq!(shown_items(&items), 5, "r.txt replaced is one");
}

#[test]
fn repository_paths_of_updated_items() {
    let mut items = parse_update("U    /w/src/a.txt\nU    /w\nAt revision 2.\n", Path::new("/w")).items;
    with_repo_paths(&mut items, Path::new("/w"), "/trunk");
    assert_eq!(
        items.iter().map(|i| i.repo_path.as_deref()).collect::<Vec<_>>(),
        [Some("/trunk/src/a.txt"), Some("/trunk")]
    );
}

#[test]
fn escapes_repository_paths_for_urls() {
    assert_eq!(escape_path("/branches/a%20b"), "/branches/a%2520b");
    assert_eq!(escape_path("/branches/my branch/分支"), "/branches/my%20branch/%E5%88%86%E6%94%AF");
    assert_eq!(escape_path("/tags/v1.0-rc+1@x"), "/tags/v1.0-rc+1@x");
}

#[test]
fn describes_tree_conflicts_as_svn_does() {
    let side = |kind: &str| Some(xml::ConflictVersion { revision: Some(2), path: "trunk/x".into(), kind: kind.into() });
    let conflict = |node: &str, reason: &str, action: &str, left, right| xml::Conflict {
        kind: "tree".into(),
        operation: "update".into(),
        base_file: None,
        mine_file: None,
        theirs_file: None,
        prop_file: None,
        node_kind: node.into(),
        reason: reason.into(),
        action: action.into(),
        left,
        right,
    };
    // A local file where a folder came in: the incoming side is the folder.
    let c = conflict("file", "unversioned", "add", None, side("dir"));
    assert_eq!(tree_description(&c), "local file unversioned, incoming dir add upon update");
    let c = conflict("file", "edited", "delete", side("file"), side("none"));
    assert_eq!(tree_description(&c), "local file edit, incoming file delete or move upon update");
    let c = conflict("file", "moved-away", "edit", side("file"), side("file"));
    assert_eq!(tree_description(&c), "local file moved away, incoming file edit upon update");
}

#[test]
fn reads_property_conflict_reports() {
    // p.txt.prej of svn 1.15.
    let report = "Trying to change property 'color'\nbut the property has already been locally changed to a different value.\n<<<<<<< (local property value)\nmine||||||| (incoming 'changed from' value)\nbase=======\ntheirs>>>>>>> (incoming 'changed to' value)\n";
    let conflicts = property_conflicts(report);
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].property.as_deref(), Some("color"));
    assert_eq!((conflicts[0].mine.as_deref(), conflicts[0].theirs.as_deref()), (Some("mine"), Some("theirs")));
    assert!(conflicts[0].description.starts_with("Trying to change property 'color' but the property"));
    let windows = property_conflicts(&report.replace('\n', "\r\n"));
    assert_eq!((windows[0].mine.as_deref(), windows[0].theirs.as_deref()), (Some("mine"), Some("theirs")));
    let deleted = "Trying to delete property 'x'\nbut the local property value is different.\n";
    assert_eq!(property_conflicts(deleted)[0].mine, None);
}

#[test]
fn counts_updated_items() {
    let out = "Updating '.':\nU    a.txt\nA    src\nA    src/c.txt\n U   b.txt\n   C d.txt\n  B  e.txt\nD    old\nUpdated to revision 7.\nSummary of conflicts:\n  Tree conflicts: 1\n";
    assert_eq!(updated_items(out), 6);
    assert_eq!(updated_items("Updating '.':\nAt revision 6.\n"), 0);
    assert_eq!(updated_items("Updating 'a.txt':\nRestored 'a.txt'\nAt revision 6.\n"), 0);
}

#[test]
fn reads_reached_revision() {
    assert_eq!(reached_revision("Updating '.':\nU    a.txt\nUpdated to revision 7.\n"), Some(7));
    assert_eq!(reached_revision("Updating '.':\nAt revision 6.\n"), Some(6));
    assert_eq!(reached_revision("Summary of updates:\n  Updated 'a' to r5.\n  Updated 'b' to r6.\n"), Some(6));
    assert_eq!(reached_revision("A    wc/a.txt\nChecked out revision 3.\n"), Some(3));
    assert_eq!(reached_revision("nothing"), None);
    let externals = "Updating '.':\nFetching external item into 'ext':\nUpdated external to revision 90.\n\nUpdated to revision 7.\n";
    assert_eq!(reached_revision(externals), Some(7));
}

#[test]
fn parses_merge_action_lines_and_revision_specs() {
    assert_eq!(parse_svn_action_line("--- Merging r2 into '.':"), None);
    assert_eq!(parse_svn_action_line("Updated external to revision 90."), None);
    assert_eq!(parse_svn_action_line("U    src/main.rs"), Some((b'U', b' ', b' ')));
    assert_eq!(parse_svn_action_line("A    src/added.rs"), Some((b'A', b' ', b' ')));
    assert_eq!(parse_svn_action_line("D    src/gone.rs"), Some((b'D', b' ', b' ')));
    assert_eq!(parse_svn_action_line("C    src/conflict.rs"), Some((b'C', b' ', b' ')));
    assert_eq!(parse_svn_action_line("   C src/tree.rs"), Some((b' ', b' ', b'C')));

    let res = parse_merge_output(vec![
        "--- Merging r4 through r5 into '.':".into(),
        "U    src/main.rs".into(),
        "A    src/added.rs".into(),
        " D   src/gone.rs".into(),
        "G    src/merged.rs".into(),
        "C    src/conflict.rs".into(),
        "Summary of conflicts:".into(),
        "  Text conflicts: 1".into(),
    ]);
    assert_eq!((res.updated, res.added, res.deleted, res.conflicted), (2, 1, 0, 1));

    assert_eq!(merge_revision_args("100:120").unwrap(), vec!["-r", "100:120"]);
    assert_eq!(merge_revision_args("120:100").unwrap(), vec!["-r", "120:100"]);
    assert_eq!(merge_revision_args("r105, -c 108").unwrap(), vec!["-c", "105", "-c", "108"]);
    assert!(merge_revision_args("abc").is_err());
    assert!(merge_revision_args(" , ").is_err());
}

#[test]
fn reads_wc_format_from_sqlite_header_and_legacy_file() {
    let dir = tempfile::tempdir().unwrap();
    let svn = dir.path().join(".svn");
    std::fs::create_dir_all(&svn).unwrap();
    assert_eq!(read_wc_format(dir.path()), None);

    std::fs::write(svn.join("format"), "10\n").unwrap();
    assert_eq!(read_wc_format(dir.path()).as_deref(), Some("10"));

    let mut header = [0u8; 64];
    header[..16].copy_from_slice(b"SQLite format 3\0");
    header[60..64].copy_from_slice(&31u32.to_be_bytes());
    std::fs::write(svn.join("wc.db"), header).unwrap();
    assert_eq!(read_wc_format(dir.path()).as_deref(), Some("31"));

    std::fs::write(svn.join("wc.db"), b"not sqlite").unwrap();
    assert_eq!(read_wc_format(dir.path()).as_deref(), Some("10"));
}

#[test]
fn resolves_relative_export_destination_before_parent() {
    let cwd = std::env::current_dir().unwrap();
    let resolved = resolve_export_dest(Path::new("nested/export-dir")).unwrap();
    assert_eq!(resolved, cwd.join("nested/export-dir"));
    assert_eq!(resolved.parent(), Some(cwd.join("nested").as_path()));
}
