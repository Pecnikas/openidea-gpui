use super::saved_turns;
use super::*;
use crate::model::AgentChange;
use crate::worktree::accept::{Confined, accept};
use crate::worktree::changes::{
    MAX_SUMMARY_FILES, TaskBase, changed_between, file_at, text_at_task_start, turn_changes, without_untouched,
};
#[cfg(unix)]
use crate::worktree::changes::{made_by_task, turn_text};
use crate::worktree::copies::{
    CheckoutSnapshot, Stamp, UNTRACKED_COPIES_MAX, at_task_start, save_before, save_checkpoint_copies, saved_name,
    snapshot, snapshot_with_untracked,
};
use crate::worktree::entry::Entry;
use crate::worktree::names::{slugify, unique_slug};
use crate::worktree::repos::{TurnRepos, head_of, root_key, spans_repos};
use crate::worktree::restore::{plan_restore, plan_selected};
use crate::worktree::turn::{
    PutBack, TurnStart, at_turn_start, changed_in_turn, prune_turn_copies, put_back, rewind, start_turn,
};
use ide_core::IdeResult;
use ide_vcs::{ChangeKind, Repo};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use std::path::{Path, PathBuf};
use std::time::Duration;

fn put(path: &Path, native: &Path, rel: &str, content: Option<Entry>) -> IdeResult<()> {
    let item = PutBack { path: path.into(), native: native.into(), rel: rel.into(), content };
    put_back(vec![item], &BTreeMap::new(), None)?;
    Ok(())
}

fn restore(
    cwd: &Path,
    rev: Option<&str>,
    change: &AgentChange,
    before: &BTreeMap<String, Stamp>,
    saved: Option<&Path>,
) -> IdeResult<()> {
    let plan = plan_selected(cwd, rev, [change], before, saved)?;
    put_back(plan, before, saved)?;
    Ok(())
}

#[test]
fn baseline_keeps_completed_copies_when_a_source_grows_after_measurement() {
    let repo = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(repo.path()).unwrap();
    let copies = tempfile::tempdir().unwrap();
    let dir = copies.path();
    git(&root, &["init", "-q", "-b", "main"]);
    for rel in ["a.txt", "b.txt", "z.txt"] {
        std::fs::write(root.join(rel), "base").unwrap();
    }
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "init"]);
    std::fs::write(root.join("a.txt"), "mine").unwrap();
    std::fs::write(root.join("b.txt"), "longer edit").unwrap();
    std::fs::write(root.join("z.txt"), "later removed").unwrap();
    let snapshot = snapshot_with_untracked(&root).unwrap();
    assert!(snapshot.untracked.is_empty());
    std::fs::remove_file(root.join("z.txt")).unwrap();

    let saved = save_checkpoint_copies(&root, &snapshot.before, &snapshot.untracked, dir, |rel, _, _| {
        // The last path reaches name resolution after b.txt is measured, before copying starts.
        if rel == "z.txt" {
            std::fs::write(root.join("b.txt"), "edit grew after measurement").unwrap();
        }
        saved_name(rel)
    })
    .unwrap()
    .0;
    assert_eq!(saved, BTreeSet::from(["a.txt".into()]));
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1, "no partial copy left behind");

    let at = TaskBase::Local { cwd: root.clone(), start: None };
    let before = &snapshot.before;
    std::fs::write(root.join("a.txt"), "agent edit").unwrap();
    let error = plan_restore(&at, before, Some(dir), None).err().expect("missing copy must fail preflight");
    assert!(error.message.contains("b.txt"));
    assert!(error.message.contains("weren't saved"));
    assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "agent edit");
    assert_eq!(std::fs::read_to_string(root.join("b.txt")).unwrap(), "edit grew after measurement");

    let changes = at.changes(before, Some(dir), None).unwrap();
    let change = changes.iter().find(|change| change.rel_path == "a.txt").unwrap();
    restore(&root, None, change, before, Some(dir)).unwrap();
    assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "mine");
}

#[test]
fn the_start_of_a_task_is_its_copy_for_files_changed_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let before = BTreeMap::from([
        ("copied.txt".to_owned(), Some((5, 1))),
        ("deleted.txt".to_owned(), None),
        ("not-copied.txt".to_owned(), Some((5, 1))),
    ]);
    std::fs::write(dir.path().join(saved_name("copied.txt")), "mine\n").unwrap();
    let start = |rel: &str| at_task_start(rel, &before, Some(dir.path()));

    assert_eq!(start("copied.txt").unwrap(), Some(Some(Entry { bytes: b"mine\n".to_vec(), ..Entry::default() })));
    assert_eq!(start("deleted.txt").unwrap(), Some(None), "there was no file");
    assert_eq!(start("committed.txt").unwrap(), None, "as committed");
    assert!(start("not-copied.txt").unwrap_err().message.contains("not-copied.txt"));
    assert!(at_task_start("copied.txt", &before, None).is_err());
}

#[test]
fn removing_is_retried_while_a_file_is_still_in_use() {
    use std::io::{Error, ErrorKind};
    // A sharing violation as Windows reports it (os error 32), a vanished folder, other errors.
    let in_use = || Error::from_raw_os_error(32);
    for (fails, outcome) in [(0, true), (3, true), (REMOVE_ATTEMPTS - 1, true), (REMOVE_ATTEMPTS, false)] {
        let mut calls = 0;
        let r = retrying(REMOVE_ATTEMPTS, Duration::ZERO, || {
            calls += 1;
            if calls <= fails { Err(in_use()) } else { Ok(()) }
        });
        assert_eq!(r.is_ok(), outcome, "{fails} failures");
        assert_eq!(calls, (fails + 1).min(REMOVE_ATTEMPTS));
    }
    let mut calls = 0;
    let gone = retrying(REMOVE_ATTEMPTS, Duration::ZERO, || {
        calls += 1;
        if calls == 1 { Err(in_use()) } else { Err(Error::from(ErrorKind::NotFound)) }
    });
    assert!(gone.is_ok(), "deleted meanwhile: done");
    assert_eq!(calls, 2);
}

#[cfg(windows)]
#[test]
fn removing_waits_for_a_windows_file_lock_to_be_released() {
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let worktrees = tmp.path().join("wt");
    let created = create(&repo, &worktrees, "Locked file", None).unwrap();
    let file = std::fs::OpenOptions::new().read(true).share_mode(0).open(created.path.join("a.txt")).unwrap();
    assert_eq!(std::fs::remove_file(created.path.join("a.txt")).unwrap_err().raw_os_error(), Some(32));
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(800));
        drop(file);
    });
    let result = remove(&repo, &worktrees, &created.path);
    release.join().unwrap();
    result.unwrap();
    assert!(!created.path.exists());
}

#[test]
fn slugs_are_branch_safe() {
    assert_eq!(slugify("Fix lexer UTF-16 columns!"), "fix-lexer-utf-16-columns");
    assert_eq!(slugify("修复 lexer 越界"), "lexer");
    assert_eq!(slugify("修复越界"), "task");
    assert_eq!(slugify(&"a".repeat(50)).len(), 32);
    assert_eq!(unique_slug("x", |s| s == "x" || s == "x-2"), "x-3");
}

#[test]
fn outside_a_repository_there_is_nothing_to_compare() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("plain");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();

    assert!(changes(&dir, "HEAD").unwrap().is_empty());
    assert!(snapshot(&dir).unwrap().is_empty());
    assert_eq!(file_at(&dir, &dir.join("a.txt"), "HEAD").unwrap(), None);
    assert!(create(&dir, &tmp.path().join("wt"), "Edit A", None).is_err());
    assert!(remove(&dir, tmp.path(), &dir).is_err());
}

fn git(dir: &Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            // Hermetic line endings: a developer or CI runner with
            // `core.autocrlf=true` would otherwise check the fixtures out as CRLF.
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

#[cfg(unix)]
#[test]
fn attributed_changes_only_diff_the_owning_checkout() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("project");
    for n in 0..15 {
        let repo = root.join(format!("repo{n:02}"));
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        git(&repo, &["add", "a.txt"]);
        git(&repo, &["commit", "-q", "-m", "initial"]);
        std::fs::write(repo.join("a.txt"), "two\n").unwrap();
    }
    // Count real Git diff processes, not walks to discover the topology.
    let git = tmp.path().join("count-git");
    let log = tmp.path().join("count-git.log");
    std::fs::write(
        &git,
        "#!/bin/sh\nfor arg do\nif [ \"$arg\" = diff ]; then pwd >> \"$0.log\"; break; fi\ndone\nexec git \"$@\"\n",
    )
    .unwrap();
    ide_core::script::make_executable(&git);
    let at = TaskBase::Local { cwd: root, start: None };
    let before = BTreeMap::new();
    let one = BTreeSet::from(["repo07/a.txt".to_owned()]);
    let read = |touched: Option<&BTreeSet<String>>| {
        std::fs::write(&log, "").unwrap();
        let start = std::time::Instant::now();
        let changes = ide_vcs::with_git_executable(Some(&git), || at.changes(&before, None, touched).unwrap());
        let elapsed = start.elapsed();
        let calls = std::fs::read_to_string(&log).unwrap();
        eprintln!("change read: touched={:?} elapsed={elapsed:?}", touched.map(BTreeSet::len));
        (changes, calls.lines().count())
    };
    let (all, full_calls) = read(None);
    let (selected, selected_calls) = read(Some(&one));
    let (empty, empty_calls) = read(Some(&BTreeSet::new()));
    assert_eq!(all.len(), 15);
    assert_eq!(serde_json::to_value(selected).unwrap(), serde_json::to_value(made_by_task(all, Some(&one))).unwrap());
    assert!(empty.is_empty());
    eprintln!("git diff children: full {full_calls}, one touched {selected_calls}, none touched {empty_calls}");
    assert!(selected_calls > 0);
    assert_eq!(selected_calls * 15, full_calls);
    assert_eq!(empty_calls, 0);
}

#[test]
fn a_project_with_nested_repositories_sees_changes_in_each_one() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let (nested, deeper) = (root.join("libs/validation"), root.join("libs/validation/pkg/sdk"));
    for repo in [&root, &nested, &deeper] {
        std::fs::create_dir_all(repo).unwrap();
        git(repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        git(repo, &["add", "a.txt"]);
        git(repo, &["commit", "-q", "-m", "init"]);
    }
    assert!(spans_repos(&root));
    std::fs::write(root.join("mine.txt"), "the user's\n").unwrap();
    let before = snapshot(&root).unwrap();
    assert_eq!(before.keys().collect::<Vec<_>>(), ["mine.txt"]);

    std::fs::write(root.join("a.txt"), "two\n").unwrap();
    std::fs::write(nested.join("a.txt"), "two\n").unwrap();
    std::fs::write(nested.join("b.txt"), "new\n").unwrap();
    std::fs::write(deeper.join("a.txt"), "two\n").unwrap();
    let at = TaskBase::Local { cwd: root.clone(), start: None };
    let changed = at.changes(&before, None, None).unwrap();
    let listed: Vec<(&str, &Path)> =
        changed.iter().map(|c| (c.rel_path.as_str(), c.repo.as_ref().unwrap().0.as_path())).collect();
    assert_eq!(
        listed,
        [
            ("a.txt", root.as_path()),
            ("libs/validation/a.txt", nested.as_path()),
            ("libs/validation/b.txt", nested.as_path()),
            ("libs/validation/pkg/sdk/a.txt", deeper.as_path()),
        ]
    );
    assert_eq!(at.grouped_changes(&before, None, None).unwrap().uncommitted.len(), 4);
    assert_eq!(file_at(&root, &nested.join("a.txt"), "HEAD").unwrap().as_deref(), Some("one\n"));

    let rev = at.rev().unwrap();
    for change in &changed {
        restore(&root, rev.as_deref(), change, &before, None).unwrap();
    }
    for repo in [&root, &nested, &deeper] {
        assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "one\n");
    }
    assert!(!nested.join("b.txt").exists());
    assert!(root.join("mine.txt").exists(), "the user's own change stays");
    // A deleted file cannot be canonicalized, but still belongs to its innermost repo.
    std::fs::remove_file(deeper.join("a.txt")).unwrap();
    let removed = at.changes(&before, None, Some(&BTreeSet::from(["libs/validation/pkg/sdk/a.txt".into()]))).unwrap();
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].repo.as_ref().unwrap().0, deeper);
    assert_eq!(removed[0].kind, ChangeKind::Deleted);
}

#[test]
fn repositories_in_folders_the_project_ignores_are_not_tracked() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let kept = root.join("libs").join("kept");
    let (excluded, ignored) = (root.join("research/clones/x"), root.join("scratch/y"));
    for repo in [&root, &kept, &excluded, &ignored] {
        std::fs::create_dir_all(repo).unwrap();
        git(repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        if repo == &root {
            std::fs::write(root.join(".gitignore"), "scratch/\n").unwrap();
        }
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-q", "-m", "init"]);
    }
    std::fs::write(root.join(".git/info/exclude"), "research/clones\n").unwrap();
    // Clones the user keeps aside, with work of their own in them.
    std::fs::remove_file(excluded.join("a.txt")).unwrap();
    std::fs::remove_file(ignored.join("a.txt")).unwrap();

    let dir = tmp.path().join("turns");
    let start = start_turn(&root, &dir).unwrap();
    let key = |p: &Path| root_key(p);
    assert_eq!(start.heads.keys().cloned().collect::<Vec<_>>(), [key(&root), key(&kept)]);
    assert!(start.before.is_empty(), "{:?}", start.before.keys().collect::<Vec<_>>());

    std::fs::write(kept.join("a.txt"), "two\n").unwrap();
    let (changed, _) = changed_in_turn(&root, &start).unwrap();
    assert_eq!(changed, ["libs/kept/a.txt"]);
}

#[test]
fn worktree_changes_are_listed_against_the_base() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "one\ntwo\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);

    let created = create(&repo, &tmp.path().join("wt"), "Edit A", None).unwrap();
    assert_eq!(created.branch, "agent/edit-a");
    assert_eq!(created.base, "main");
    std::fs::write(created.path.join("a.txt"), "one\nTWO\nthree\n").unwrap();
    std::fs::write(created.path.join("new.txt"), "x\ny\n").unwrap();

    let got = changes(&created.path, &created.base_commit).unwrap();
    let summary: Vec<_> = got.iter().map(|c| (c.rel_path.as_str(), c.kind, c.added, c.removed)).collect();
    assert_eq!(summary, [("a.txt", ChangeKind::Modified, 2, 1), ("new.txt", ChangeKind::Added, 2, 0)]);
    let base_text = file_at(&created.path, &created.path.join("a.txt"), &created.base_commit).unwrap();
    assert_eq!(base_text.as_deref(), Some("one\ntwo\n"));

    // Changes already in the checkout drop out until they are edited again.
    let before = snapshot(&created.path).unwrap();
    std::fs::write(created.path.join("b.txt"), "b\n").unwrap();
    let rels = |c: Vec<AgentChange>| c.into_iter().map(|c| c.rel_path).collect::<Vec<_>>();
    let after = changes(&created.path, "HEAD").unwrap();
    assert_eq!(rels(without_untouched(after, &before)), ["b.txt"]);
    std::thread::sleep(std::time::Duration::from_millis(10));
    std::fs::write(created.path.join("new.txt"), "x\ny\nz\n").unwrap();
    let after = changes(&created.path, "HEAD").unwrap();
    assert_eq!(rels(without_untouched(after, &before)), ["b.txt", "new.txt"]);

    // A second task with the same title gets its own worktree.
    assert_eq!(create(&repo, &tmp.path().join("wt"), "Edit A", None).unwrap().branch, "agent/edit-a-2");
    remove(&repo, &tmp.path().join("wt"), &created.path).unwrap();
    assert!(!created.path.exists());
}

#[test]
fn a_turn_copies_only_what_changed_since_the_last_one() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "base\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let dir = tmp.path().join("turn");
    let set = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<BTreeSet<_>>();
    let copy = |turn: &TurnStart, rel: &str| std::fs::read(dir.join(turn.copy_name(rel).unwrap())).ok();
    let at =
        |turn: &TurnStart, rel: &str| at_turn_start(&TurnRepos::of(&repo).unwrap().unwrap(), rel, turn, &dir).unwrap();

    std::fs::write(repo.join("a.txt"), "turn 1\n").unwrap();
    std::fs::write(repo.join("b.txt"), "b\n").unwrap();
    let first = start_turn(&repo, &dir).unwrap();
    assert_eq!(first.saved, set(&["a.txt", "b.txt"]));
    // A copy made again would replace this mark.
    std::fs::write(dir.join(first.copy_name("b.txt").unwrap()), "kept\n").unwrap();

    std::thread::sleep(std::time::Duration::from_millis(10));
    std::fs::write(repo.join("a.txt"), "turn two\n").unwrap();
    let second = start_turn(&repo, &dir).unwrap();
    assert_eq!(second.saved, set(&["a.txt", "b.txt"]));
    assert_eq!(copy(&second, "a.txt").as_deref(), Some(&b"turn two\n"[..]));
    assert_eq!(copy(&second, "b.txt").as_deref(), Some(&b"kept\n"[..]));
    // The first turn keeps its own copy of the file changed since.
    assert_eq!(at(&first, "a.txt").map(|e| e.bytes), Some(b"turn 1\n".to_vec()));

    // Back as committed: nothing to keep a copy of, and the committed text is the start.
    git(&repo, &["checkout", "--", "a.txt"]);
    let third = start_turn(&repo, &dir).unwrap();
    assert_eq!(third.saved, set(&["b.txt"]));
    assert_eq!(at(&third, "a.txt").map(|e| e.bytes), Some(b"base\n".to_vec()));

    // Dropping the earlier turns drops the copies only they used.
    prune_turn_copies(&dir, [&third]);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    assert_eq!(copy(&third, "b.txt").as_deref(), Some(&b"kept\n"[..]));
}

#[test]
fn put_back_removes_new_name_before_writing_old_name_for_case_only_rename() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("A.txt"), "upper\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);

    let dir = tmp.path().join("turn");
    let start = start_turn(&repo, &dir).unwrap();
    git(&repo, &["mv", "A.txt", "a.txt"]);
    let changed = changed_in_turn(&repo, &start).unwrap().1;
    let planned = rewind(&repo, &start, &dir, &changed).unwrap();
    put_back(planned, &BTreeMap::new(), None).unwrap();

    assert_eq!(std::fs::read_to_string(repo.join("A.txt")).unwrap(), "upper\n");
    let entries: Vec<String> = std::fs::read_dir(&repo)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n != ".git")
        .collect();
    assert_eq!(entries, ["A.txt"]);
}

#[cfg(unix)]
#[test]
fn a_turns_start_is_found_through_another_spelling_of_the_checkout() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = dunce::canonicalize(tmp.path()).unwrap().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "base\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    std::fs::write(repo.join("a.txt"), "turn 1\n").unwrap();
    let dir = tmp.path().join("turn");
    let start = start_turn(&repo, &dir).unwrap();
    std::fs::write(repo.join("a.txt"), "turn 2\n").unwrap();
    std::fs::write(repo.join("new.txt"), "new\n").unwrap();
    let link = tmp.path().join("link");
    std::os::unix::fs::symlink(&repo, &link).unwrap();
    for at in [&repo, &link] {
        assert_eq!(turn_text(&repo, &at.join("a.txt"), &start, &dir).unwrap().as_deref(), Some("turn 1\n"));
        assert_eq!(turn_text(&repo, &at.join("new.txt"), &start, &dir).unwrap(), None);
    }
    assert!(turn_text(&repo, &tmp.path().join("elsewhere.txt"), &start, &dir).is_err());
}

#[test]
fn commits_since_the_base_are_listed_with_their_files() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);

    let created = create(&repo, &tmp.path().join("wt"), "Edit A", None).unwrap();
    assert!(commits(&created.path, &created.base_commit, &created.base_commit).unwrap().is_empty());

    std::fs::write(created.path.join("a.txt"), "one\ntwo\n").unwrap();
    git(&created.path, &["add", "."]);
    git(&created.path, &["commit", "-q", "-m", "change a"]);
    std::fs::write(created.path.join("b.txt"), "b\n").unwrap();
    git(&created.path, &["add", "."]);
    git(&created.path, &["commit", "-q", "-m", "add b"]);

    let head = head_of(&created.path).unwrap().1;
    let log = commits(&created.path, &created.base_commit, &head).unwrap();
    assert_eq!(log.iter().map(|c| c.summary.as_str()).collect::<Vec<_>>(), ["add b", "change a"]);
    assert_eq!(log[0].files.iter().map(|f| f.rel_path.as_str()).collect::<Vec<_>>(), ["b.txt"]);
    assert_eq!((log[0].files[0].added, log[0].files[0].removed), (1, 0));
    assert_eq!(log[1].files.iter().map(|f| f.rel_path.as_str()).collect::<Vec<_>>(), ["a.txt"]);
    assert_eq!((log[1].files[0].added, log[1].files[0].removed), (1, 0));
    assert!(log.iter().all(|c| c.parent.is_some() && !c.message.is_empty()));

    // Nothing is uncommitted after the commits; editing a committed file brings it back.
    let at = TaskBase::Worktree { cwd: created.path.clone(), base: created.base_commit.clone() };
    let grouped = at.grouped_changes(&BTreeMap::new(), None, None).unwrap();
    assert!(grouped.uncommitted.is_empty());
    assert_eq!(grouped.commits.len(), 2);
    std::fs::write(created.path.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    let grouped = at.grouped_changes(&BTreeMap::new(), None, None).unwrap();
    assert_eq!(grouped.uncommitted.iter().map(|c| c.rel_path.as_str()).collect::<Vec<_>>(), ["a.txt"]);
    assert_eq!(grouped.commits.len(), 2);
}

#[test]
fn an_existing_worktrees_uncommitted_files_are_compared_with_how_the_task_found_them() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    std::fs::write(repo.join("b.txt"), "one\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let created = create(&repo, &root.join("wt"), "Edit A", None).unwrap();
    let file = |rel: &str| created.path.join(rel);
    for rel in ["a.txt", "b.txt"] {
        std::fs::write(file(rel), "one\nmine\n").unwrap();
    }
    std::fs::write(file("lost.txt"), "mine\n").unwrap();
    let snapshot = snapshot_with_untracked(&created.path).unwrap();
    let saved = root.join("saved");
    assert!(save_before(&created.path, &snapshot, &saved).unwrap());

    std::fs::write(file("a.txt"), "one\nmine\nagent\n").unwrap();
    git(&created.path, &["add", "a.txt"]);
    git(&created.path, &["commit", "-q", "-m", "agent"]);
    git(&created.path, &["checkout", "-q", "--", "b.txt"]);
    std::fs::remove_file(file("lost.txt")).unwrap();

    let at = TaskBase::Worktree { cwd: created.path.clone(), base: created.base_commit.clone() };
    let changes = at.changes(&snapshot.before, Some(&saved), None).unwrap();
    let rows: Vec<_> = changes.iter().map(|c| (c.rel_path.as_str(), c.kind, c.added, c.removed)).collect();
    // The commit is the task's own work here; the user's lines are not.
    assert_eq!(
        rows,
        [
            ("a.txt", ChangeKind::Modified, 1, 0),
            ("b.txt", ChangeKind::Modified, 0, 1),
            ("lost.txt", ChangeKind::Deleted, 0, 1),
        ]
    );
    let text = |rel: &str| {
        let rev = at.rev().unwrap();
        text_at_task_start(at.cwd(), &file(rel), rev.as_deref(), &snapshot.before, Some(&saved)).unwrap()
    };
    assert_eq!(text("a.txt"), Some(Some("one\nmine\n".into())));
    put_back(plan_restore(&at, &snapshot.before, Some(&saved), None).unwrap(), &snapshot.before, Some(&saved)).unwrap();
    assert_eq!(std::fs::read_to_string(file("a.txt")).unwrap(), "one\nmine\n");
    assert_eq!(std::fs::read_to_string(file("b.txt")).unwrap(), "one\nmine\n");
    assert_eq!(std::fs::read_to_string(file("lost.txt")).unwrap(), "mine\n");
}

#[test]
fn a_rename_in_a_commit_keeps_its_old_path() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "one\ntwo\nthree\nfour\nfive\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let base = head_of(&repo).unwrap().1;

    std::fs::rename(repo.join("a.txt"), repo.join("b.txt")).unwrap();
    std::fs::write(repo.join("b.txt"), "one\ntwo\nthree\nfour\nFIVE\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "rename a"]);

    let head = head_of(&repo).unwrap().1;
    let log = commits(&repo, &base, &head).unwrap();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].files.len(), 1);
    assert_eq!(log[0].files[0].rel_path, "b.txt");
    assert_eq!(log[0].files[0].old_path.as_deref(), Some("a.txt"));
    assert_eq!(log[0].files[0].kind, ChangeKind::Renamed);
}

#[test]
fn a_local_task_has_no_commits() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    std::fs::write(repo.join("a.txt"), "one\ntwo\n").unwrap();

    let at = TaskBase::Local { cwd: repo.clone(), start: None };
    let grouped = at.grouped_changes(&BTreeMap::new(), None, None).unwrap();
    assert!(grouped.commits.is_empty());
    assert_eq!(grouped.uncommitted.iter().map(|c| c.rel_path.as_str()).collect::<Vec<_>>(), ["a.txt"]);
}

#[test]
fn a_broken_worktree_registration_still_leaves_a_deletable_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);

    // A pruned registration (the repository moved, `git worktree prune` ran).
    let created = create(&repo, &tmp.path().join("wt"), "Edit A", None).unwrap();
    let registration = repo.join(".git/worktrees").join(created.path.file_name().unwrap());
    std::fs::remove_dir_all(registration).unwrap();
    remove(&repo, &tmp.path().join("wt"), &created.path).unwrap();
    assert!(!created.path.exists());

    // A deleted `.git` file in the worktree itself.
    let created = create(&repo, &tmp.path().join("wt"), "Edit B", None).unwrap();
    std::fs::remove_file(created.path.join(".git")).unwrap();
    remove(&repo, &tmp.path().join("wt"), &created.path).unwrap();
    assert!(!created.path.exists());

    // A folder outside the worktrees directory is never deleted by hand.
    let elsewhere = tmp.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("keep.txt"), "x\n").unwrap();
    assert!(remove(&repo, &tmp.path().join("wt"), &elsewhere).is_err());
    assert!(elsewhere.join("keep.txt").exists());
}

fn accept_repo() -> (tempfile::TempDir, PathBuf, Created) {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    // Hermetic line endings: a machine with `core.autocrlf=true` would check
    // the fixtures and the worktree out as CRLF.
    git(&repo, &["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join("a.txt"), "one\ntwo\n").unwrap();
    std::fs::write(repo.join("gone.txt"), "bye\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let created = create(&repo, &tmp.path().join("wt"), "Edit A", None).unwrap();
    (tmp, repo, created)
}

fn listed(cwd: &Path, base: &str) -> Vec<AgentChange> {
    without_untouched(changes(cwd, base).unwrap(), &BTreeMap::new())
}

#[test]
fn accept_moves_a_renamed_file_and_maps_paths_from_a_project_folder() {
    let (_tmp, repo, created) = accept_repo();
    std::fs::create_dir(created.path.join("app")).unwrap();
    git(&created.path, &["mv", "a.txt", "app/moved.txt"]);
    std::fs::write(created.path.join("app/new.txt"), "n\n").unwrap();
    git(&created.path, &["add", "."]);
    git(&created.path, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "move"]);

    // The task's project is the repository's `app` folder.
    let project = repo.join("app");
    std::fs::create_dir(&project).unwrap();
    let changes = listed(&created.path, &created.base_commit);
    let outcome = accept(&project, &created.path, &created.base_commit, &changes).unwrap();
    assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);
    assert_eq!(std::fs::read_to_string(repo.join("app/moved.txt")).unwrap(), "one\ntwo\n");
    assert_eq!(std::fs::read_to_string(repo.join("app/new.txt")).unwrap(), "n\n");
    assert!(!repo.join("a.txt").exists(), "the rename's old path is gone");
    assert!(!repo.join("app/app").exists());
}

#[test]
fn accept_treats_a_crlf_checkout_of_the_base_as_unchanged() {
    let (_tmp, repo, created) = accept_repo();
    // The checkout holds the committed text with CRLF line ends, as core.autocrlf leaves it.
    std::fs::write(repo.join("a.txt"), "one\r\ntwo\r\n").unwrap();
    std::fs::write(created.path.join("a.txt"), "one\nTWO\n").unwrap();
    git(&created.path, &["mv", "gone.txt", "kept.txt"]);
    std::fs::write(repo.join("gone.txt"), "bye\r\n").unwrap();
    let changes = listed(&created.path, &created.base_commit);
    let outcome = accept(&repo, &created.path, &created.base_commit, &changes).unwrap();
    assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "one\nTWO\n");
    assert!(repo.join("kept.txt").exists() && !repo.join("gone.txt").exists());
}

#[test]
fn accept_applies_a_case_only_rename() {
    let (_tmp, repo, created) = accept_repo();
    git(&created.path, &["mv", "a.txt", "A.txt"]);
    let changes = listed(&created.path, &created.base_commit);
    let outcome = accept(&repo, &created.path, &created.base_commit, &changes).unwrap();
    assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);
    let names: Vec<_> = std::fs::read_dir(&repo)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.eq_ignore_ascii_case("a.txt"))
        .collect();
    assert_eq!(names, ["A.txt"]);
}

#[test]
fn a_case_only_rename_keeps_a_file_the_checkout_has_at_the_new_name() {
    let (_tmp, repo, created) = accept_repo();
    std::fs::write(repo.join("A.txt"), "mine\n").unwrap();
    if std::fs::read_to_string(repo.join("a.txt")).unwrap() == "mine\n" {
        ide_core::needs::skipped("case-sensitive-disk", "this disk doesn't tell a.txt from A.txt");
        return;
    }
    git(&created.path, &["mv", "a.txt", "A.txt"]);
    let changes = listed(&created.path, &created.base_commit);
    let outcome = accept(&repo, &created.path, &created.base_commit, &changes).unwrap();
    assert_eq!(outcome.skipped.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(), ["A.txt"]);
    assert_eq!(std::fs::read_to_string(repo.join("A.txt")).unwrap(), "mine\n");
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "one\ntwo\n");
}

#[cfg(unix)]
#[test]
fn accept_leaves_a_checkout_file_it_cannot_read() {
    use std::os::unix::fs::PermissionsExt;
    let (_tmp, repo, created) = accept_repo();
    std::fs::write(created.path.join("new.txt"), "task\n").unwrap();
    std::fs::write(repo.join("new.txt"), "mine\n").unwrap();
    std::fs::set_permissions(repo.join("new.txt"), std::fs::Permissions::from_mode(0o200)).unwrap();
    if std::fs::read(repo.join("new.txt")).is_ok() {
        ide_core::needs::skipped("not-root", "root reads any file");
        return;
    }
    let changes = listed(&created.path, &created.base_commit);
    let outcome = accept(&repo, &created.path, &created.base_commit, &changes).unwrap();
    std::fs::set_permissions(repo.join("new.txt"), std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(outcome.skipped.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(), ["new.txt"]);
    assert_eq!(std::fs::read_to_string(repo.join("new.txt")).unwrap(), "mine\n");
}

#[cfg(windows)]
#[test]
fn accept_does_not_write_into_the_checkouts_git_folder_through_its_short_name() {
    let (_tmp, repo, created) = accept_repo();
    if !repo.join("GIT~1").join("HEAD").is_file() {
        ide_core::needs::skipped("short-names", "8.3 short names are disabled on this volume");
        return;
    }
    // Written in the worktree under the name the checkout's `.git` folder also has.
    let wt = &created.path;
    std::fs::rename(wt.join(".git"), wt.join("gitfile")).unwrap();
    std::fs::create_dir_all(wt.join("GIT~1").join("hooks")).unwrap();
    std::fs::write(wt.join("GIT~1").join("hooks").join("pre-commit"), "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::rename(wt.join("gitfile"), wt.join(".git")).unwrap();
    std::fs::write(wt.join("a.txt"), "one\nTWO\n").unwrap();

    let changes = listed(wt, &created.base_commit);
    assert!(changes.iter().any(|c| c.rel_path == "GIT~1/hooks/pre-commit"), "control: git lists it");
    let outcome = accept(&repo, wt, &created.base_commit, &changes).unwrap();
    assert!(!repo.join(".git").join("hooks").join("pre-commit").exists(), "{outcome:?}");
    assert_eq!(outcome.accepted, ["a.txt"]);
    assert_eq!(outcome.skipped.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(), ["GIT~1/hooks/pre-commit"]);
}

#[test]
fn accept_refuses_paths_that_lead_into_git_metadata_under_any_spelling() {
    let (tmp, repo, _created) = accept_repo();
    let checkout = Confined::new(&repo, Repo::discover(&repo).unwrap().as_ref()).unwrap();
    for rel in [
        ".git/hooks/pre-commit",
        ".GIT/hooks/pre-commit",
        ".git./hooks/pre-commit",
        ".git /hooks/pre-commit",
        ".git::$INDEX_ALLOCATION/hooks/pre-commit",
        "sub/.git/config",
        "../outside.txt",
    ] {
        assert!(!checkout.allows(rel), "{rel}");
    }
    assert!(checkout.allows("src/new.txt"));
    assert!(checkout.allows(".github/workflows/ci.yml"));

    // git's folder under another name inside the tree (`--separate-git-dir`).
    let separate = tmp.path().join("separate");
    std::fs::create_dir(&separate).unwrap();
    git(&separate, &["init", "-q", "--separate-git-dir", "meta", "-b", "main"]);
    let side = Confined::new(&separate, Repo::discover(&separate).unwrap().as_ref()).unwrap();
    assert!(!side.allows("meta/hooks/pre-commit"));
    assert!(side.allows("metadata.txt"));
}

/// A link the task left in its worktree, or a linked folder in the checkout: neither is followed.
#[test]
fn accept_does_not_follow_links_on_either_side() {
    let (tmp, repo, created) = accept_repo();
    let outside = tmp.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), "secret\n").unwrap();
    // A folder link in the checkout (a junction on Windows, which needs no privilege).
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, repo.join("linked")).unwrap();
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(repo.join("linked"))
            .arg(&outside)
            .output()
            .unwrap()
            .status
            .success()
    );
    std::fs::create_dir(created.path.join("linked")).unwrap();
    std::fs::write(created.path.join("linked/new.txt"), "x\n").unwrap();
    std::fs::write(created.path.join("a.txt"), "one\nTWO\n").unwrap();
    // A file link in the worktree, where the platform lets this user create one.
    #[cfg(unix)]
    let file_link = std::os::unix::fs::symlink(outside.join("secret.txt"), created.path.join("copied.txt"));
    #[cfg(windows)]
    let file_link = std::os::windows::fs::symlink_file(outside.join("secret.txt"), created.path.join("copied.txt"));
    if let Err(e) = &file_link {
        eprintln!("no file link ({e}); checking the folder link only");
    }

    let changes: Vec<_> = listed(&created.path, &created.base_commit);
    let outcome = accept(&repo, &created.path, &created.base_commit, &changes).unwrap();
    assert!(!outside.join("new.txt").exists(), "{outcome:?}");
    assert!(!repo.join("copied.txt").exists(), "{outcome:?}");
    assert!(outcome.accepted.contains(&"a.txt".to_owned()));
    let refused: Vec<_> = outcome.skipped.iter().map(|s| s.path.as_str()).collect();
    if file_link.is_ok() {
        assert_eq!(refused, ["copied.txt", "linked/new.txt"]);
    } else {
        assert_eq!(refused, ["linked/new.txt"]);
    }
}

#[test]
fn accept_copies_new_modified_and_deleted_files_into_the_checkout() {
    let (_tmp, repo, created) = accept_repo();
    std::fs::write(created.path.join("a.txt"), "one\nTWO\n").unwrap();
    std::fs::write(created.path.join("new.txt"), "x\n").unwrap();
    std::fs::remove_file(created.path.join("gone.txt")).unwrap();

    let outcome =
        accept(&repo, &created.path, &created.base_commit, &listed(&created.path, &created.base_commit)).unwrap();
    assert!(outcome.skipped.is_empty());
    assert_eq!(outcome.accepted, ["a.txt", "gone.txt", "new.txt"]);
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "one\nTWO\n");
    assert_eq!(std::fs::read_to_string(repo.join("new.txt")).unwrap(), "x\n");
    assert!(!repo.join("gone.txt").exists());

    // Accepting again changes nothing: the checkout already matches.
    let again =
        accept(&repo, &created.path, &created.base_commit, &listed(&created.path, &created.base_commit)).unwrap();
    assert!(again.skipped.is_empty());
    assert_eq!(again.accepted, ["a.txt", "gone.txt", "new.txt"]);
}

#[test]
fn a_local_task_goes_back_to_its_start_unless_the_user_committed_on_top_of_it() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    let local = |start: Option<&str>| TaskBase::Local { cwd: repo.clone(), start: start.map(str::to_owned) };
    let head = || head_of(&repo).unwrap().1;
    let commit = |name: &str| {
        std::fs::write(repo.join(name), "x\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", name]);
        head_of(&repo).unwrap().1
    };

    assert_eq!(local(None).rev().unwrap(), None, "no commits yet");
    let first = commit("a.txt");
    assert_eq!(local(None).rev().unwrap(), Some(first.clone()), "an imported session: HEAD");
    let start = commit("b.txt");
    assert_eq!(local(Some(&start)).rev().unwrap(), Some(start.clone()), "HEAD where it started");
    let ahead = commit("c.txt");
    assert_eq!(local(Some(&start)).rev().unwrap(), Some(ahead), "committed on top: HEAD");
    git(&repo, &["reset", "-q", "--soft", &first]);
    assert_eq!(local(Some(&start)).rev().unwrap(), Some(start.clone()), "moved back: the start");
    git(&repo, &["checkout", "-q", "-b", "side"]);
    commit("d.txt");
    assert_eq!(local(Some(&start)).rev().unwrap(), Some(start.clone()), "another branch: the start");
    let gone = "0123456789abcdef0123456789abcdef01234567";
    assert_eq!(local(Some(gone)).rev().unwrap(), Some(head()), "an unknown start: HEAD");
    let worktree = TaskBase::Worktree { cwd: repo.clone(), base: start.clone() };
    assert_eq!(worktree.rev().unwrap(), Some(start));
}

#[test]
fn accept_leaves_files_the_checkout_changed_itself() {
    let (_tmp, repo, created) = accept_repo();
    std::fs::write(created.path.join("a.txt"), "one\nTWO\n").unwrap();
    std::fs::write(created.path.join("gone.txt"), "bye\nbye\n").unwrap();
    std::fs::write(repo.join("a.txt"), "one\nMINE\n").unwrap();

    let outcome =
        accept(&repo, &created.path, &created.base_commit, &listed(&created.path, &created.base_commit)).unwrap();
    assert_eq!(outcome.accepted, ["gone.txt"]);
    assert_eq!(outcome.skipped.len(), 1);
    assert_eq!(outcome.skipped[0].path, "a.txt");
    assert!(!outcome.skipped[0].reason.is_empty());
    // The user's own edit survives; the other file comes over.
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "one\nMINE\n");
    assert_eq!(std::fs::read_to_string(repo.join("gone.txt")).unwrap(), "bye\nbye\n");
}

#[test]
fn a_turn_changed_the_files_whose_state_moved() {
    let start: BTreeMap<String, Stamp> = [("edited", Some((1, 1))), ("same", Some((2, 2))), ("reverted", Some((3, 3)))]
        .into_iter()
        .map(|(p, s)| (p.to_owned(), s))
        .collect();
    let end: BTreeMap<String, Stamp> = [("edited", Some((1, 9))), ("same", Some((2, 2))), ("new", Some((4, 4)))]
        .into_iter()
        .map(|(p, s)| (p.to_owned(), s))
        .collect();
    let mut changed = changed_between(&start, &end);
    changed.sort();
    assert_eq!(changed, ["edited", "new", "reverted"]);
}

#[test]
fn a_worktree_without_the_project_folder_is_removed_again() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("root.txt"), "root\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    // Not committed yet, so no worktree of the repository has it.
    let sub = repo.join("subapp");
    std::fs::create_dir(&sub).unwrap();

    let wt_dir = tmp.path().join("wt");
    let Err(error) = create_for_task(&sub, &wt_dir, "task-1", "Sub", None) else { panic!("no folder to work in") };
    assert!(error.message.contains("project folder subapp does not exist in base revision"), "{error}");
    assert_eq!(std::fs::read_dir(&wt_dir).unwrap().count(), 0);
}

#[test]
fn owned_worktree_cleanup_preserves_subproject_cwd_catches_staged_changes_and_verifies_ownership() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let sub = repo.join("packages").join("subapp");
    std::fs::create_dir_all(&sub).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join("root.txt"), "root\n").unwrap();
    std::fs::write(sub.join("index.ts"), "export const x = 1;\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);

    let wt_dir = tmp.path().join("wt");
    let created = create_for_task(&sub, &wt_dir, "task-1", "Sub Audit", None).unwrap();
    assert_eq!(
        dunce::canonicalize(&created.cwd).unwrap(),
        dunce::canonicalize(&created.path).unwrap().join("packages").join("subapp"),
        "project-relative cwd inside parent repo must be preserved inside worktree"
    );

    // Wrong task_id is refused and keeps the checkout untouched.
    assert!(
        remove_owned_automation_worktree(&sub, &wt_dir, &created.cwd, "wrong-task", Some(&created.base_commit), true,)
            .is_err()
    );
    assert!(created.path.exists());

    // Staged-only change (index differs from HEAD while working tree matches HEAD!) is NOT clean!
    std::fs::write(created.cwd.join("index.ts"), "export const x = 2;\n").unwrap();
    git(&created.path, &["add", "packages/subapp/index.ts"]);
    std::fs::write(created.cwd.join("index.ts"), "export const x = 1;\n").unwrap();
    std::fs::write(created.path.join("new.txt"), "outside the subproject").unwrap();
    assert_eq!(removal_preview(&wt_dir, &created.cwd).unwrap(), ["new.txt", "packages/subapp/index.ts"]);
    std::fs::remove_file(created.path.join("new.txt")).unwrap();
    let removed_staged =
        remove_owned_automation_worktree(&sub, &wt_dir, &created.cwd, "task-1", Some(&created.base_commit), true)
            .unwrap();
    assert!(!removed_staged, "staged-only index change must prevent zero-diff worktree GC");
    assert!(created.path.exists());

    // Reset index back to HEAD -> zero-diff GC removes the worktree via non-forced `git worktree remove`.
    git(&created.path, &["reset", "-q", "HEAD", "--", "packages/subapp/index.ts"]);
    let removed_clean =
        remove_owned_automation_worktree(&sub, &wt_dir, &created.cwd, "task-1", Some(&created.base_commit), true)
            .unwrap();
    assert!(removed_clean);
    assert!(!created.path.exists());

    // Foreign / manually created git worktree inside `wt_dir` without ownership marker is NEVER deleted.
    let manual_wt = wt_dir.join("foreign");
    git(&repo, &["worktree", "add", "-q", "-b", "manual-branch", manual_wt.to_str().unwrap(), "HEAD"]);
    assert!(
        remove_owned_automation_worktree(&repo, &wt_dir, &manual_wt, "task-2", Some(&created.base_commit), false,)
            .is_err()
    );
    assert!(manual_wt.exists(), "worktree without OpenIDEA ownership marker must never be deleted");
}

/// A held file stops Git deleting the folder after it already dropped the registration (and the
/// ownership marker with it); the verified folder is still deleted once the holder lets go.
#[cfg(unix)]
#[test]
fn owned_worktree_removal_retries_a_folder_git_could_not_delete_at_once() {
    use std::os::unix::fs::PermissionsExt as _;
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("root.txt"), "root\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let wt_dir = tmp.path().join("wt");
    let created = create_for_task(&repo, &wt_dir, "task-1", "Held", None).unwrap();
    let held = created.path.join("held");
    std::fs::create_dir_all(&held).unwrap();
    std::fs::write(held.join("open.log"), "busy").unwrap();
    std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o555)).unwrap();
    // Root ignores the mode, so there nothing holds the folder and it is gone already.
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        let _ = std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o755));
    });
    let removed = remove_owned_automation_worktree(&repo, &wt_dir, &created.cwd, "task-1", None, false);
    release.join().unwrap();
    assert!(removed.unwrap());
    assert!(!created.path.exists());
}

#[cfg(unix)]
#[test]
fn symlinked_subproject_cwd_escaping_worktree_is_rejected_on_create_and_reuse() {
    let tmp = tempfile::tempdir().unwrap();
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), "nope\n").unwrap();

    let repo = tmp.path().join("repo");
    let packages = repo.join("packages");
    std::fs::create_dir_all(&packages).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "core.autocrlf", "false"]);

    // 1a. Direct symlink pointing outside git is rejected immediately.
    let escape_link = packages.join("escape");
    std::os::unix::fs::symlink(&outside, &escape_link).unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "symlink escape"]);

    let wt_dir = tmp.path().join("wt");
    assert!(create_for_task(&escape_link, &wt_dir, "task-escape-direct", "Escape", None).is_err());

    // 1b. Committed symlink in `HEAD` (`packages/tricky -> ../../outside`) while the main
    //     checkout temporarily has a real directory at `packages/tricky`: `git worktree add`
    //     checks out `HEAD`'s symlink inside the worktree, and `verify_confined_worktree_subdir`
    //     must catch the escape and clean up the worktree!
    let tricky = packages.join("tricky");
    std::os::unix::fs::symlink(&outside, &tricky).unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "committed tricky symlink"]);
    std::fs::remove_file(&tricky).unwrap();
    std::fs::create_dir_all(&tricky).unwrap();

    let Err(err) = create_for_task(&tricky, &wt_dir, "task-escape-head", "Tricky", None) else {
        panic!("expected committed symlink escaping worktree root to be rejected");
    };
    assert!(
        err.to_string().contains("outside worktree") || err.to_string().contains("escapes worktree root"),
        "unexpected error for committed symlink cwd: {err}"
    );

    // 2. Normal directory at creation time, later replaced with an escaping symlink before reuse,
    //    must be rejected by `verify_confined_worktree_cwd`!
    let legit_sub = packages.join("legit");
    std::fs::create_dir_all(&legit_sub).unwrap();
    std::fs::write(legit_sub.join("ok.txt"), "ok\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "legit sub"]);

    let created = create_for_task(&legit_sub, &wt_dir, "task-reuse", "Legit", None).unwrap();
    let verified = super::verify_confined_worktree_cwd(&wt_dir, &created.cwd).unwrap();
    assert!(verified.starts_with(dunce::canonicalize(&created.path).unwrap()));

    std::fs::remove_dir_all(&created.cwd).unwrap();
    std::os::unix::fs::symlink(&outside, &created.cwd).unwrap();
    let reuse_err = super::verify_confined_worktree_cwd(&wt_dir, &created.cwd).unwrap_err();
    assert!(
        reuse_err.to_string().contains("outside worktree") || reuse_err.to_string().contains("escapes"),
        "symlink swap on worktree reuse must be rejected: {reuse_err}"
    );
}

#[cfg(windows)]
mod windows_links;

#[cfg(unix)]
mod links;

#[test]
fn checkpoints_leave_out_copies_of_regenerated_and_excess_untracked_files() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = dunce::canonicalize(tmp.path()).unwrap();
    let repo = workspace.join("repo-a");
    std::fs::create_dir_all(repo.join("node_modules/pkg")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("node_modules/pkg/tracked.js"), "base\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    std::fs::write(repo.join("node_modules/pkg/tracked.js"), "patched\n").unwrap();
    std::fs::write(repo.join("node_modules/pkg/index.js"), "dependency\n").unwrap();
    std::fs::create_dir_all(repo.join("bin")).unwrap();
    std::fs::write(repo.join("bin/deploy.sh"), "mine\n").unwrap();

    let snapshot = snapshot_with_untracked(&workspace).unwrap();
    let dependency = "repo-a/node_modules/pkg/index.js";
    // Still in the snapshot: otherwise it would count as made by the agent.
    assert!(snapshot.before.contains_key(dependency));
    let copies = tempfile::tempdir().unwrap();
    let save = |snapshot: &CheckoutSnapshot| {
        save_checkpoint_copies(&workspace, &snapshot.before, &snapshot.untracked, copies.path(), |rel, _, _| {
            saved_name(rel)
        })
        .unwrap()
        .0
    };
    let own = ["repo-a/bin/deploy.sh", "repo-a/node_modules/pkg/tracked.js"].map(str::to_owned);
    assert_eq!(save(&snapshot), BTreeSet::from(own.clone()));
    let task = TaskBase::Local { cwd: workspace.clone(), start: None };
    std::fs::write(workspace.join(dependency), "changed\n").unwrap();
    let error = plan_restore(&task, &snapshot.before, Some(copies.path()), None).err().expect("no copy to restore");
    assert!(error.message.contains(dependency), "{}", error.message);
    assert_eq!(std::fs::read_to_string(workspace.join(dependency)).unwrap(), "changed\n");

    for n in 0..UNTRACKED_COPIES_MAX {
        std::fs::write(repo.join(format!("bin/{n:05}.tmp")), "").unwrap();
    }
    let snapshot = snapshot_with_untracked(&workspace).unwrap();
    assert_eq!(snapshot.untracked.len(), UNTRACKED_COPIES_MAX + 2);
    // The copies of an earlier turn count too.
    for _ in 0..2 {
        let saved = save(&snapshot);
        assert_eq!(saved.iter().filter(|rel| snapshot.untracked.contains(*rel)).count(), UNTRACKED_COPIES_MAX);
        assert!(own.iter().all(|rel| saved.contains(rel)));
    }
}

#[test]
fn a_file_ignored_during_a_turn_is_not_changed_by_it() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = dunce::canonicalize(tmp.path()).unwrap().join("repo");
    std::fs::create_dir_all(repo.join("cache")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    for name in ["cache/kept", "cache/edited", "cache/gone", "added"] {
        std::fs::write(repo.join(name), "old\n").unwrap();
    }
    std::fs::write(repo.join("a.txt"), "two\n").unwrap();

    let start = start_turn(&repo, &repo.parent().unwrap().join("turn")).unwrap();
    std::fs::write(repo.join(".gitignore"), "cache/\n").unwrap();
    std::fs::write(repo.join("cache/edited"), "longer than before\n").unwrap();
    std::fs::remove_file(repo.join("cache/gone")).unwrap();
    // Committed as they were: out of the status and unchanged on disk too, but the turn's work.
    git(&repo, &["add", "added", "a.txt", ".gitignore"]);
    git(&repo, &["commit", "-q", "-m", "turn"]);

    let (worktree, all) = changed_in_turn(&repo, &start).unwrap();
    let expected = ["a.txt", "added", "cache/edited", "cache/gone"];
    assert_eq!(BTreeSet::from_iter(worktree.iter().map(String::as_str)), BTreeSet::from(expected));
    assert!(all.contains(".gitignore") && !all.contains("cache/kept"), "{all:?}");
}

#[test]
fn turns_with_long_lists_are_saved_as_differences() {
    #[derive(Serialize, Deserialize)]
    struct File {
        #[serde(with = "saved_turns")]
        turns: Vec<Option<TurnStart>>,
    }
    let name = |i: usize| format!("coverage/{i}.html");
    let mut turn = TurnStart { stamped: true, ..Default::default() };
    for i in 0..saved_turns::LONG * 10 {
        turn.before.insert(name(i), Some((i as u64, 1_800_000_000_000_000_000 + i as u128)));
        turn.saved.insert(name(i));
    }
    let first = turn.clone();
    turn.before.insert(name(0), None);
    turn.before.remove(&name(1));
    turn.saved.remove(&name(1));
    turn.before.insert("src/new.rs".into(), Some((3, 4)));
    turn.saved.insert("src/new.rs".into());
    turn.changed = Some(BTreeSet::from(["src/new.rs".to_owned()]));
    let short = TurnStart { before: BTreeMap::from([(name(2), Some((1, 1)))]), ..Default::default() };
    let turns = vec![None, Some(first.clone()), None, Some(turn.clone()), Some(short), Some(turn)];

    let one = serde_json::to_vec(&first).unwrap().len();
    let bytes = serde_json::to_vec(&File { turns: turns.clone() }).unwrap();
    assert!(bytes.len() < one * 5 / 2, "{} bytes for turns of {one}", bytes.len());
    let read: File = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(serde_json::to_value(&read.turns).unwrap(), serde_json::to_value(&turns).unwrap());
    // A file from before lists were shortened reads the same.
    let whole = serde_json::to_vec(&serde_json::json!({ "turns": turns })).unwrap();
    let read: File = serde_json::from_slice(&whole).unwrap();
    assert_eq!(serde_json::to_value(&read.turns).unwrap(), serde_json::to_value(&turns).unwrap());
}

#[test]
fn a_turn_summary_stops_reading_files_once_its_budget_is_spent() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, dir) = (tmp.path().join("repo"), tmp.path().join("turn"));
    std::fs::create_dir(&repo).unwrap();
    ide_vcs::init(&repo).unwrap();
    let start = start_turn(&repo, &dir).unwrap();
    let summarized = |files: usize, text: &str, budget| {
        let changed: BTreeSet<String> = (0..files).map(|n| format!("{n:04}.txt")).collect();
        changed.iter().for_each(|rel| std::fs::write(repo.join(rel), text).unwrap());
        std::fs::remove_file(repo.join(changed.last().unwrap())).unwrap();
        turn_changes(&repo, &start, &dir, &changed, budget).unwrap()
    };

    let many = MAX_SUMMARY_FILES + 3;
    let out = summarized(many, "line\n", Some(1024 * 1024));
    assert_eq!(out.len(), many);
    assert_eq!((out[0].kind, out[0].added), (ChangeKind::Added, 1));
    assert_eq!((out[MAX_SUMMARY_FILES].kind, out[MAX_SUMMARY_FILES].added), (ChangeKind::Modified, 0));
    assert_eq!(out[many - 1].kind, ChangeKind::Deleted);
    assert_eq!(summarized(many, "line\n", None)[MAX_SUMMARY_FILES].added, 1, "the Changes tab counts them all");

    let out = summarized(5, &"a\n".repeat(20), Some(100));
    assert_eq!(out[..4].iter().map(|c| c.added).collect::<Vec<_>>(), [20, 20, 0, 0]);
    assert_eq!(out[3].kind, ChangeKind::Modified, "its baseline is not read");
}
