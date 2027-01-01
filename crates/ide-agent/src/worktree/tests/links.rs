use super::*;
use crate::worktree::changes::TaskBase;
use crate::worktree::copies::{save_before, snapshot, snapshot_with_untracked};
use crate::worktree::entry::{Entry, at_rev};
use crate::worktree::repos::TurnRepos;
#[cfg(unix)]
use crate::worktree::restore::{Parent, open_dir, open_parent};
use crate::worktree::restore::{check_links, plan_restore, plan_selected, planned_root, put_at, put_in};
use crate::worktree::turn::{
    PutBack, TurnStart, at_turn_start, changed_in_turn, prune_turn_copies, put_back, rewind, start_turn,
};
use ide_core::IdeResult;
use ide_vcs::Repo;
use std::collections::{BTreeMap, BTreeSet};

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

#[test]
fn rollback_keeps_the_checkout_opened_through_an_alias() {
    let tmp = tempfile::tempdir().unwrap();
    let [repo, alias, outside] = ["repo", "alias", "outside"].map(|name| tmp.path().join(name));
    std::fs::create_dir(&repo).unwrap();
    std::fs::create_dir(&outside).unwrap();
    symlink(&repo, &alias).unwrap();
    let item = PutBack { rel: "f".into(), native: "f".into(), path: alias.join("f"), content: Some(Entry::default()) };
    let root = planned_root(std::slice::from_ref(&item)).unwrap();
    let anchor = open_dir(None, &root).unwrap();
    std::fs::remove_file(&alias).unwrap();
    symlink(&outside, &alias).unwrap();
    put_at(&anchor, &item.native, &item.rel, item.content).unwrap();
    assert!(repo.join("f").exists());
    assert!(!outside.join("f").exists());
}

/// The window between looking at a folder and writing into it is closed: a folder that is
/// swapped for a link once it is open is not followed.
#[test]
fn a_folder_swapped_for_a_link_after_it_is_opened_is_not_followed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let (repo, outside) = (root.join("repo"), root.join("outside"));
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(repo.join("sub/f.txt"), "old").unwrap();
    std::fs::write(outside.join("f.txt"), "outside").unwrap();

    for content in [
        Some(Entry { link: false, bytes: b"new".to_vec(), ..Default::default() }),
        Some(Entry { link: true, bytes: b"x".to_vec(), ..Default::default() }),
        None,
    ] {
        let Parent::Open(dir, name) = open_parent(&open_dir(None, &repo).unwrap(), "sub/f.txt", false).unwrap() else {
            panic!("not opened")
        };
        // What an attacker does once the folder has been looked at.
        std::fs::rename(repo.join("sub"), repo.join("moved")).unwrap();
        symlink(&outside, repo.join("sub")).unwrap();

        put_in(&dir, &name, content.clone()).unwrap();

        assert_eq!(std::fs::read_to_string(outside.join("f.txt")).unwrap(), "outside", "{content:?}");
        // The change landed in the folder that was opened.
        let landed = repo.join("moved/f.txt");
        match &content {
            Some(Entry { link: false, .. }) => assert_eq!(std::fs::read_to_string(&landed).unwrap(), "new"),
            Some(Entry { link: true, .. }) => {
                assert_eq!(std::fs::read_link(&landed).unwrap(), Path::new("x"))
            }
            None => assert!(landed.symlink_metadata().is_err()),
        }
        std::fs::remove_file(repo.join("sub")).unwrap();
        std::fs::rename(repo.join("moved"), repo.join("sub")).unwrap();
        std::fs::write(repo.join("sub/f.txt"), "old").unwrap();
    }
}

/// A name with a `\\` in it is listed with a `/` in its place, so the user's name for a file
/// isn't its path.
#[test]
fn a_file_is_found_by_its_path_not_by_the_name_the_user_sees() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let path = root.join("a\\b.txt");
    std::fs::write(&path, "old").unwrap();

    let content = Some(Entry { link: false, bytes: b"new".to_vec(), ..Default::default() });
    put(&path, Path::new("a\\b.txt"), "a/b.txt", content).unwrap();

    assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
    assert!(!root.join("a").exists());
}

/// The same through a nested repository, where the file is listed under a name with a `/`
/// in place of the `\\`.
#[test]
fn a_nested_file_with_a_backslash_is_restored_where_it_is() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let nested = root.join("libs/validation");
    for repo in [&root, &nested] {
        std::fs::create_dir_all(repo).unwrap();
        git(repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a\\b.txt"), "one\n").unwrap();
        git(repo, &["add", "."]);
        git(repo, &["commit", "-q", "-m", "init"]);
    }
    let before = snapshot(&root).unwrap();
    std::fs::write(nested.join("a\\b.txt"), "two\n").unwrap();
    let at = TaskBase::Local { cwd: root.clone(), start: None };
    let changed = at.changes(&before, None, None).unwrap();
    let nested_change = changed.iter().find(|c| c.rel_path == "libs/validation/a/b.txt").unwrap();

    restore(&root, at.rev().unwrap().as_deref(), nested_change, &before, None).unwrap();
    assert_eq!(std::fs::read_to_string(nested.join("a\\b.txt")).unwrap(), "one\n");
    assert!(!root.join("libs/validation/a").exists());

    // Where the folder holding the nested repositories can't be found, nothing is guessed.
    std::fs::write(nested.join("a\\b.txt"), "two\n").unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    assert!(restore(elsewhere.path(), Some("HEAD"), nested_change, &before, None).is_err());
    assert_eq!(std::fs::read_to_string(nested.join("a\\b.txt")).unwrap(), "two\n");
}

/// A link and a file stamped alike (same size and time) don't share a copy.
#[test]
fn a_turn_does_not_reuse_the_copy_of_a_link_for_a_file_stamped_like_it() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = dunce::canonicalize(tmp.path()).unwrap().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let dir = repo.parent().unwrap().join("turn");
    let at = |turn: &TurnStart| at_turn_start(&TurnRepos::of(&repo).unwrap().unwrap(), "mine", turn, &dir).unwrap();

    symlink("dest", repo.join("mine")).unwrap();
    let first = start_turn(&repo, &dir).unwrap();
    let then = repo.join("mine").symlink_metadata().unwrap().modified().unwrap();

    std::fs::remove_file(repo.join("mine")).unwrap();
    std::fs::write(repo.join("mine"), "file").unwrap();
    std::fs::File::options().write(true).open(repo.join("mine")).unwrap().set_modified(then).unwrap();
    let second = start_turn(&repo, &dir).unwrap();

    assert_eq!(first.before.get("mine"), second.before.get("mine"));
    assert_eq!(at(&first), Some(Entry { link: true, bytes: b"dest".to_vec(), ..Default::default() }));
    assert_eq!(at(&second), Some(Entry { link: false, bytes: b"file".to_vec(), ..Default::default() }));
    // What the first turn kept stays while it is used.
    prune_turn_copies(&dir, [&first, &second]);
    assert_eq!(at(&first), Some(Entry { link: true, bytes: b"dest".to_vec(), ..Default::default() }));
}

/// A copy of a file is never read as a link kept under the same name by an earlier turn.
#[test]
fn a_file_copy_is_not_read_as_a_link_kept_under_its_name() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = dunce::canonicalize(tmp.path()).unwrap();
    let turn = TurnStart {
        stamped: true,
        before: BTreeMap::from([("mine".to_owned(), Some((4, 7)))]),
        saved: BTreeSet::from(["mine".to_owned()]),
        ..Default::default()
    };
    let name = turn.copy_name("mine").unwrap();
    std::fs::write(dir.join(format!("{name}.link")), "dest").unwrap();
    std::fs::write(dir.join(&name), "file").unwrap();

    assert_eq!(
        turn.saved_copy("mine", &dir),
        Some(Entry { link: false, bytes: b"file".to_vec(), ..Default::default() })
    );
}

/// A folder the plan replaces with a file is not a link in the way of what goes below it.
#[test]
fn what_is_below_a_file_the_plan_removes_is_put_back() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    std::fs::write(root.join("sub"), "now a file").unwrap();
    let file =
        |rel: &str, content| PutBack { rel: rel.to_owned(), native: PathBuf::from(rel), path: root.join(rel), content };
    let kept = Some(Entry { link: false, bytes: b"kept".to_vec(), ..Default::default() });
    let plan = vec![file("sub", None), file("sub/a/c.txt", kept.clone())];

    check_links(&plan).unwrap();
    put_back(plan, &BTreeMap::new(), None).unwrap();

    assert_eq!(std::fs::read_to_string(root.join("sub/a/c.txt")).unwrap(), "kept");
    // Without the removal the file is in the way, and nothing is written.
    std::fs::remove_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("sub"), "a file").unwrap();
    assert!(put(&root.join("sub/a/c.txt"), Path::new("sub/a/c.txt"), "sub/a/c.txt", kept).is_err());
    assert_eq!(std::fs::read_to_string(root.join("sub")).unwrap(), "a file");
}

/// A link kept from before the task comes back as a link whatever `core.symlinks` says;
/// only what Git holds is read through that setting.
#[test]
fn a_saved_link_is_a_link_and_git_links_follow_core_symlinks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.email", "t@t"]);
    git(&root, &["config", "user.name", "t"]);
    std::fs::write(root.join("a.txt"), "a").unwrap();
    symlink("a.txt", root.join("tracked")).unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "one"]);
    let repo = Repo::discover(&root).unwrap().unwrap();

    assert!(at_rev(&repo, &root.join("tracked"), "HEAD").unwrap().unwrap().link);
    git(&root, &["config", "core.symlinks", "false"]);
    let held = at_rev(&repo, &root.join("tracked"), "HEAD").unwrap().unwrap();
    assert!(!held.link);
    assert_eq!(held.bytes, b"a.txt");

    let saved = Some(Entry { link: true, bytes: b"a.txt".to_vec(), ..Default::default() });
    put(&root.join("mine"), Path::new("mine"), "mine", saved).unwrap();
    assert_eq!(std::fs::read_link(root.join("mine")).unwrap(), Path::new("a.txt"));
}

/// A folder that can be searched and written but not read is still a way to a known file.
#[cfg(target_os = "linux")]
#[test]
fn a_folder_that_cannot_be_read_is_still_searched() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    std::fs::create_dir(root.join("sub")).unwrap();
    std::fs::write(root.join("sub/f.txt"), "old").unwrap();
    std::fs::set_permissions(root.join("sub"), std::fs::Permissions::from_mode(0o300)).unwrap();

    let content = Some(Entry { link: false, bytes: b"new".to_vec(), ..Default::default() });
    let put = put(&root.join("sub/f.txt"), Path::new("sub/f.txt"), "sub/f.txt", content);

    std::fs::set_permissions(root.join("sub"), std::fs::Permissions::from_mode(0o700)).unwrap();
    put.unwrap();
    assert_eq!(std::fs::read_to_string(root.join("sub/f.txt")).unwrap(), "new");
}

#[test]
fn a_folder_that_is_a_link_is_never_opened_or_made_through() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let (repo, outside) = (root.join("repo"), root.join("outside"));
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(outside.join("deep")).unwrap();
    symlink(&outside, repo.join("sub")).unwrap();

    let anchor = open_dir(None, &repo).unwrap();
    assert!(matches!(open_parent(&anchor, "sub/deep/f.txt", true).unwrap(), Parent::Linked));
    assert!(matches!(open_parent(&anchor, "sub/f.txt", false).unwrap(), Parent::Linked));
    assert!(matches!(open_parent(&anchor, "gone/f.txt", false).unwrap(), Parent::Absent));
    assert!(!outside.join("f.txt").exists());
    // The checkout itself may be reached through a link.
    symlink(&repo, root.join("alias")).unwrap();
    let rel = "made/f.txt";
    put(&root.join("alias").join(rel), Path::new(rel), rel, Some(Entry::default())).unwrap();
    assert!(repo.join("made").is_dir());
}

#[derive(Clone, Copy, Debug)]
enum Rollback {
    Task,
    Planned,
    /// The last turn, or back to a message.
    Turn,
}
const ROLLBACKS: [Rollback; 3] = [Rollback::Task, Rollback::Planned, Rollback::Turn];

struct Fixture {
    _tmp: tempfile::TempDir,
    repo: PathBuf,
    outside: PathBuf,
    saved: PathBuf,
    turns: PathBuf,
}

/// A repository with a file link (`link` → `a.txt`) and a folder link (`dirlink` → `sub`).
fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let (repo, outside) = (root.join("repo"), root.join("outside"));
    for dir in [&repo, &outside, &repo.join("sub"), &repo.join("other")] {
        std::fs::create_dir(dir).unwrap();
    }
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    for (name, text) in [("a.txt", "a\n"), ("b.txt", "b\n"), ("sub/c.txt", "c\n"), ("other/d.txt", "d\n")] {
        std::fs::write(repo.join(name), text).unwrap();
    }
    std::fs::write(outside.join("c.txt"), "theirs\n").unwrap();
    symlink("a.txt", repo.join("link")).unwrap();
    symlink("sub", repo.join("dirlink")).unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let (saved, turns) = (root.join("saved"), root.join("turns"));
    Fixture { _tmp: tmp, repo, outside, saved, turns }
}

fn point(path: &Path, to: Option<&str>) {
    std::fs::remove_file(path).unwrap();
    if let Some(to) = to {
        symlink(to, path).unwrap();
    }
}

/// Runs `agent` as the first turn of a task in `f`'s checkout, then rolls it back.
fn run(f: &Fixture, how: Rollback, agent: impl FnOnce()) -> IdeResult<()> {
    let snap = snapshot_with_untracked(&f.repo)?;
    save_before(&f.repo, &snap, &f.saved)?;
    let before = snap.before;
    let start = head_commit(&f.repo)?;
    let turn = start_turn(&f.repo, &f.turns)?;
    agent();
    let at = TaskBase::Local { cwd: f.repo.clone(), start };
    match how {
        Rollback::Task => {
            let rev = at.rev()?;
            let changes = at.changes(&before, Some(&f.saved), None)?;
            let plan = plan_selected(&f.repo, rev.as_deref(), &changes, &before, Some(&f.saved))?;
            put_back(plan, &before, Some(&f.saved))?;
        }
        Rollback::Planned => {
            put_back(plan_restore(&at, &before, Some(&f.saved), None)?, &before, Some(&f.saved))?;
        }
        Rollback::Turn => {
            let changed = changed_in_turn(&f.repo, &turn)?.1;
            put_back(rewind(&f.repo, &turn, &f.turns, &changed)?, &before, Some(&f.saved))?;
        }
    }
    Ok(())
}

/// What isn't as it should be in `f` with `link` pointing at `target`.
fn damage(f: &Fixture, link: &str, target: &str) -> Vec<String> {
    let mut out = Vec::new();
    let now = std::fs::read_link(f.repo.join(link));
    if !now.as_ref().is_ok_and(|now| now == Path::new(target)) {
        out.push(format!("{link} is {now:?}, not a link to {target}"));
    }
    for (name, text) in [("a.txt", "a\n"), ("b.txt", "b\n"), ("sub/c.txt", "c\n"), ("other/d.txt", "d\n")] {
        let now = std::fs::read_to_string(f.repo.join(name));
        if !now.as_ref().is_ok_and(|now| now == text) {
            out.push(format!("{name} holds {now:?}"));
        }
    }
    out
}

#[test]
fn rolling_back_restores_links_and_never_writes_through_them() {
    // (link, as committed, the user's own retargeting before the task)
    let links: [(&str, &str, Option<&str>); 6] = [
        ("link", "a.txt", None),
        ("link", "a.txt", Some("b.txt")),
        ("link", "a.txt", Some("gone")),
        ("mine", "a.txt", Some("a.txt")),
        ("dirlink", "sub", None),
        ("dirlink", "sub", Some("other")),
    ];
    // What the agent leaves there: nothing, another link, or a file.
    let acts: [(&str, Option<&str>); 4] =
        [("delete", None), ("retarget", Some("b.txt")), ("dangle", Some("nowhere")), ("file", None)];
    let mut failures = Vec::new();
    for (link, committed, users) in links {
        for (act, to) in acts {
            for how in ROLLBACKS {
                // The whole task's changes are Git's, which can't see an untracked file
                // that is gone, a link or not.
                if link == "mine" && act == "delete" && matches!(how, Rollback::Task | Rollback::Planned) {
                    continue;
                }
                let f = fixture();
                let path = f.repo.join(link);
                if link == "mine" {
                    symlink(committed, &path).unwrap();
                } else if users.is_some() {
                    point(&path, users);
                }
                let result = run(&f, how, || {
                    point(&path, to);
                    if act == "file" {
                        std::fs::write(&path, "agent\n").unwrap();
                    }
                });
                let mut wrong = damage(&f, link, users.unwrap_or(committed));
                wrong.extend(result.err().map(|e| e.to_string()));
                if !wrong.is_empty() {
                    failures.push(format!("{link} (user: {users:?}) {act} {how:?}: {}", wrong.join("; ")));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{} cases:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn rolling_back_a_folder_replaced_by_a_link_leaves_what_it_points_at() {
    for how in ROLLBACKS {
        let f = fixture();
        run(&f, how, || {
            std::fs::remove_dir_all(f.repo.join("sub")).unwrap();
            symlink(&f.outside, f.repo.join("sub")).unwrap();
        })
        .unwrap_or_else(|e| panic!("{how:?}: {e}"));
        assert_eq!(std::fs::read_to_string(f.outside.join("c.txt")).unwrap(), "theirs\n", "{how:?}");
        assert!(f.repo.join("sub").symlink_metadata().unwrap().is_dir(), "{how:?}");
        assert_eq!(std::fs::read_to_string(f.repo.join("sub/c.txt")).unwrap(), "c\n", "{how:?}");
    }
}

#[test]
fn a_link_seen_only_through_a_removed_link_does_not_block_the_rollback() {
    for how in ROLLBACKS {
        let f = fixture();
        std::fs::create_dir(f.repo.join("sub/deep")).unwrap();
        std::fs::write(f.repo.join("sub/deep/e.txt"), "e\n").unwrap();
        git(&f.repo, &["add", "."]);
        git(&f.repo, &["commit", "-q", "-m", "deep"]);
        symlink(&f.outside, f.outside.join("deep")).unwrap();
        run(&f, how, || {
            std::fs::remove_dir_all(f.repo.join("sub")).unwrap();
            symlink(&f.outside, f.repo.join("sub")).unwrap();
        })
        .unwrap_or_else(|e| panic!("{how:?}: {e}"));
        assert_eq!(std::fs::read_to_string(f.repo.join("sub/deep/e.txt")).unwrap(), "e\n", "{how:?}");
        assert!(!f.outside.join("e.txt").exists(), "{how:?}");
    }
}

#[test]
fn a_plan_leaving_a_linked_folder_in_place_fails_before_writing() {
    let f = fixture();
    let turn = start_turn(&f.repo, &f.turns).unwrap();
    std::fs::write(f.repo.join("a.txt"), "agent\n").unwrap();
    std::fs::remove_dir_all(f.repo.join("sub")).unwrap();
    symlink(&f.outside, f.repo.join("sub")).unwrap();
    let rels = ["a.txt", "sub/c.txt"].map(str::to_owned).into();
    assert!(rewind(&f.repo, &turn, &f.turns, &rels).is_err());
}

#[test]
fn a_file_under_a_linked_folder_is_not_written_by_itself() {
    let f = fixture();
    let before = snapshot(&f.repo).unwrap();
    let rev = head_commit(&f.repo).unwrap();
    std::fs::remove_dir_all(f.repo.join("sub")).unwrap();
    symlink(&f.outside, f.repo.join("sub")).unwrap();
    let at = TaskBase::Local { cwd: f.repo.clone(), start: rev.clone() };
    let changes = at.changes(&before, None, None).unwrap();
    let file = changes.iter().find(|c| c.rel_path == "sub/c.txt").unwrap();
    restore(&f.repo, rev.as_deref(), file, &before, None).unwrap_err();
    assert_eq!(std::fs::read_to_string(f.outside.join("c.txt")).unwrap(), "theirs\n");
}
