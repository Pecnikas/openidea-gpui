use super::*;
use crate::worktree::entry::{Entry, keep_copy, read_copy};
use crate::worktree::restore::put_in;
#[cfg(windows)]
use crate::worktree::restore::{Held, hold_parent, hold_root, write_file};
use std::path::Path;

/// A link to a folder is a link to a folder when it comes back before the folder does.
#[test]
fn a_saved_folder_link_comes_back_as_one_while_its_folder_is_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    std::fs::create_dir(root.join("zdir")).unwrap();
    // Making links needs a privilege some machines don't give; CI has it, and a skip there
    // would pass without proving anything.
    if let Err(e) = std::os::windows::fs::symlink_dir("zdir", root.join("alink")) {
        assert!(std::env::var_os("CI").is_none(), "CI can't make links, so this test proves nothing: {e}");
        return;
    }
    let copy = root.join("copy");
    keep_copy(&root.join("alink"), &copy).unwrap();
    std::fs::remove_dir(root.join("alink")).unwrap();
    std::fs::remove_dir(root.join("zdir")).unwrap();

    let saved = read_copy(&copy).unwrap();
    assert_eq!(saved.dir, Some(true));
    put(&root.join("alink"), Path::new("alink"), "alink", Some(saved)).unwrap();
    std::fs::create_dir(root.join("zdir")).unwrap();

    assert!(std::fs::metadata(root.join("alink")).unwrap().is_dir());
}

fn file(bytes: &[u8]) -> Option<Entry> {
    Some(Entry { link: false, bytes: bytes.to_vec(), ..Default::default() })
}

/// A junction needs no privilege; `false` when it can't be made anyway.
fn junction(target: &Path, link: &Path) -> bool {
    std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(link)
        .arg(target)
        .output()
        .is_ok_and(|out| out.status.success())
}

#[test]
fn a_new_empty_parent_denies_write_access_only_while_held() {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let anchor = hold_root(&root).unwrap();
    let Held::Folders(held) = hold_parent(&root, Path::new("new/f.txt"), true).unwrap() else {
        panic!("new parent not held")
    };
    let parent = root.join("new");
    let open_writer =
        |path: &Path| std::fs::OpenOptions::new().write(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(path);
    for path in [&root, &parent] {
        assert_eq!(open_writer(path).unwrap_err().raw_os_error(), Some(ERROR_SHARING_VIOLATION));
    }
    drop(held);
    drop(anchor);
    for path in [&root, &parent] {
        open_writer(path).unwrap();
    }
}

/// The window between looking at a folder and writing into it is closed: a folder that is
/// held can't be swapped for a link (or anything) until the write is done, and the write
/// lands in it.
#[test]
fn a_held_folder_cannot_be_swapped_for_a_link() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let (repo, outside) = (root.join("repo"), root.join("outside"));
    std::fs::create_dir_all(repo.join("sub/deep")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(repo.join("sub/deep/f.txt"), "old").unwrap();
    std::fs::write(outside.join("f.txt"), "outside").unwrap();
    // Making links needs a privilege some machines don't give.
    let can_link = std::os::windows::fs::symlink_file("x", outside.join("probe")).is_ok();
    let _ = std::fs::remove_file(outside.join("probe"));

    for content in [file(b"new"), Some(Entry { link: true, bytes: b"x".to_vec(), ..Default::default() }), None] {
        if content.as_ref().is_some_and(|e| e.link) && !can_link {
            continue;
        }
        let Held::Folders(held) = hold_parent(&repo, Path::new("sub/deep/f.txt"), false).unwrap() else {
            panic!("not held")
        };
        // What an attacker does once the folders have been looked at.
        for folder in ["sub", "sub/deep"] {
            assert!(std::fs::rename(repo.join(folder), repo.join("moved")).is_err(), "{folder}");
        }

        let leaf = repo.join("sub/deep/f.txt");
        put_in(&leaf, content.clone()).unwrap();
        assert_eq!(std::fs::read_to_string(outside.join("f.txt")).unwrap(), "outside", "{content:?}");
        match &content {
            Some(Entry { link: false, .. }) => assert_eq!(std::fs::read_to_string(&leaf).unwrap(), "new"),
            Some(_) => assert!(leaf.symlink_metadata().unwrap().file_type().is_symlink()),
            None => assert!(leaf.symlink_metadata().is_err()),
        }
        drop(held);
        // Nothing holds the folders any more.
        std::fs::rename(repo.join("sub"), repo.join("moved")).unwrap();
        std::fs::rename(repo.join("moved"), repo.join("sub")).unwrap();
        let _ = std::fs::remove_dir(&leaf).or_else(|_| std::fs::remove_file(&leaf));
        std::fs::write(&leaf, "old").unwrap();
    }
}

#[test]
fn a_folder_that_is_a_link_is_never_held_or_made_through() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let (repo, outside) = (root.join("repo"), root.join("outside"));
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(outside.join("deep")).unwrap();
    if !junction(&outside, &repo.join("sub")) {
        assert!(std::env::var_os("CI").is_none(), "CI could not create the junction");
        return;
    }

    assert!(hold_root(&repo.join("sub")).is_err());
    let anchor = hold_root(&repo).unwrap();
    assert!(std::fs::rename(&repo, root.join("moved")).is_err());
    drop(anchor);
    std::fs::rename(&repo, root.join("moved")).unwrap();
    std::fs::rename(root.join("moved"), &repo).unwrap();
    assert!(matches!(hold_parent(&repo, Path::new("sub/deep/f.txt"), true).unwrap(), Held::Linked));
    assert!(matches!(hold_parent(&repo, Path::new("sub/f.txt"), false).unwrap(), Held::Linked));
    assert!(matches!(hold_parent(&repo, Path::new("gone/f.txt"), false).unwrap(), Held::Absent));
    assert!(!outside.join("f.txt").exists());
    // The checkout itself may be reached through a link.
    if junction(&repo, &root.join("alias")) {
        let rel = "made/f.txt";
        put(&root.join("alias").join(rel), Path::new(rel), rel, file(b"new")).unwrap();
        assert!(repo.join("made").is_dir());
    }

    // Putting back through the link is refused, and removing through it is nothing to do.
    put(&repo.join("sub/f.txt"), Path::new("sub/f.txt"), "sub/f.txt", file(b"new")).unwrap_err();
    put(&repo.join("sub/f.txt"), Path::new("sub/f.txt"), "sub/f.txt", None).unwrap();
    assert!(!outside.join("f.txt").exists());
}

#[test]
fn a_link_in_the_way_of_a_file_is_replaced_not_followed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let (repo, outside) = (root.join("repo"), root.join("outside"));
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("f.txt"), "outside").unwrap();
    let leaf = repo.join("f.txt");
    if std::os::windows::fs::symlink_file(outside.join("f.txt"), &leaf).is_err() {
        return;
    }

    // A link that takes the name after it was looked at is refused, not written through.
    write_file(&leaf, b"new").unwrap_err();
    assert_eq!(std::fs::read_to_string(outside.join("f.txt")).unwrap(), "outside");

    put(&leaf, Path::new("f.txt"), "f.txt", file(b"new")).unwrap();
    assert_eq!(std::fs::read_to_string(&leaf).unwrap(), "new");
    assert!(!leaf.symlink_metadata().unwrap().file_type().is_symlink());
    assert_eq!(std::fs::read_to_string(outside.join("f.txt")).unwrap(), "outside");

    // A link to a folder where a file was goes the same way.
    std::fs::remove_file(&leaf).unwrap();
    if junction(&outside, &leaf) {
        put(&leaf, Path::new("f.txt"), "f.txt", file(b"again")).unwrap();
        assert_eq!(std::fs::read_to_string(&leaf).unwrap(), "again");
        assert_eq!(std::fs::read_to_string(outside.join("f.txt")).unwrap(), "outside");
    }
}
