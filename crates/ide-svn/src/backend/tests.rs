
use super::*;
use crate::backend::changes::git_form;
use crate::backend::commit::recursive_commit_check;
use crate::xml::StatusEntry;
use std::path::PathBuf;

#[test]
fn removing_a_link_to_a_folder_keeps_what_it_points_to() {
    let tmp = tempfile::tempdir().unwrap();
    let (real, link) = (tmp.path().join("real"), tmp.path().join("link"));
    std::fs::create_dir(&real).unwrap();
    std::fs::write(real.join("x.txt"), "kept").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, &link).unwrap();
    // A junction, which needs no privilege.
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).args([&link, &real]).status().unwrap().success()
    );
    remove(&link);
    assert!(link.symlink_metadata().is_err());
    assert_eq!(std::fs::read_to_string(real.join("x.txt")).unwrap(), "kept");
}

#[test]
fn rewrites_svn_diffs_in_git_form() {
    // svn 1.15: a deletion, a modified copy, an unchanged move, a binary file.
    let svn = "Index: a.txt\n===================================================================\n--- a.txt\t(revision 7)\n+++ a.txt\t(nonexistent)\n@@ -1,2 +0,0 @@\n-t2\n--- x\ty\nIndex: kcopy.txt\n===================================================================\n--- kcopy.txt\t(.../k.txt)\t(revision 7)\n+++ kcopy.txt\t(.../kcopy.txt)\t(working copy)\n@@ -1 +1,2 @@\n k\n+more\nIndex: moved.txt\n===================================================================\nIndex: img.png\n===================================================================\nCannot display: file marked as a binary type.\nsvn:mime-type = application/octet-stream\n";
    assert_eq!(
        git_form(svn),
        "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-t2\n--- x\ty\ndiff --git a/kcopy.txt b/kcopy.txt\n--- a/kcopy.txt\n+++ b/kcopy.txt\n@@ -1 +1,2 @@\n k\n+more\ndiff --git a/img.png b/img.png\nBinary files a/img.png and b/img.png differ\n"
    );
}

fn entry(path: &str, item: &str, props: &str) -> StatusEntry {
    StatusEntry {
        path: path.into(),
        item: item.into(),
        props: props.into(),
        tree_conflicted: false,
        copied: false,
        switched: false,
        moved_from: None,
        moved_to: None,
        revision: None,
        lock: None,
        changelist: None,
        repos_item: None,
        repos_props: None,
        repos_revision: None,
        repos_author: String::new(),
        repos_time_ms: 0.0,
        repos_lock: None,
    }
}

#[test]
fn a_recursive_commit_takes_only_the_selection() {
    // New folder `a` with x (chosen) and y (not); deleted folder `b`; `p` with a property change.
    let all = [
        entry("/w/a", "added", "none"),
        entry("/w/a/x.txt", "added", "none"),
        entry("/w/a/y.txt", "added", "none"),
        entry("/w/a/u.txt", "unversioned", "none"),
        entry("/w/b", "deleted", "none"),
        entry("/w/b/f.txt", "deleted", "none"),
        entry("/w/p", "normal", "modified"),
        entry("/w/p/m.txt", "modified", "none"),
    ];
    let paths = |list: &[&str]| list.iter().map(PathBuf::from).collect::<Vec<_>>();
    let err = recursive_commit_check(&paths(&["/w/a", "/w/a/x.txt", "/w/b"]), &all).unwrap_err();
    assert!(err.message.contains("/w/a/y.txt"), "{err:?}");
    let err = recursive_commit_check(&paths(&["/w/p", "/w/b"]), &all).unwrap_err();
    assert!(err.message.contains("/w/p/m.txt"), "{err:?}");
    // Unversioned files are never committed; the deleted folder's files are part of it.
    recursive_commit_check(&paths(&["/w/a", "/w/a/x.txt", "/w/a/y.txt", "/w/b"]), &all).unwrap();
    recursive_commit_check(&paths(&["/w/p", "/w/p/m.txt", "/w/b"]), &all).unwrap();
}

#[test]
fn keeps_outermost_paths() {
    let paths = vec![PathBuf::from("/w/a/b"), PathBuf::from("/w/a"), PathBuf::from("/w/ab"), PathBuf::from("/w/a")];
    assert_eq!(outermost(paths), [PathBuf::from("/w/a"), PathBuf::from("/w/ab")]);
}
