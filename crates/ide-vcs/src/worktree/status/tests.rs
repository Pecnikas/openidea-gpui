use super::*;
use crate::api::Repo;
use crate::model::status::{ChangeKind, FileStatus};
use crate::worktree::status::budget::{StatusBudget, StatusFlightKey, StatusFlights};
use crate::worktree::status::folding::{Entries, UNTRACKED_LIMIT};
use crate::worktree::status::git::{cli_status, parse_porcelain_v2};
use crate::worktree::status::in_process::gix_status;
use crate::worktree::status::line_endings::{
    BETWEEN_CHECK_AND_WRITE, BETWEEN_READ_AND_WRITE, crlf_to_lf, line_ending_reads, reset_line_ending_reads,
};
use ide_core::error::ErrorKind;
use ide_core::ignored::IgnoredNames;
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["-c", "init.defaultBranch=main", "-c", "core.autocrlf=false"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

fn commit_all(dir: &Path, msg: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", msg]);
}

/// #471: a status run that read the index before an external `git switch`
/// finished must not write its stale snapshot back over the new index.
#[test]
fn an_external_index_write_during_status_is_not_overwritten() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.name", "Test User"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("base.txt"), "base\n").unwrap();
    commit_all(dir, "base");
    // A branch that differs by a file and a deletion, so a switch rewrites the index.
    git(dir, &["checkout", "-q", "-b", "other"]);
    std::fs::write(dir.join("other.txt"), "other\n").unwrap();
    std::fs::remove_file(dir.join("base.txt")).unwrap();
    commit_all(dir, "other");
    git(dir, &["checkout", "-q", "main"]);
    // Rewrite a file with identical content: its stat info no longer matches the
    // index, so the status run refreshes it and has an index write-back to make.
    std::fs::write(dir.join("base.txt"), "base\n").unwrap();

    let repo = Repo::discover(dir).unwrap().expect("repository found");
    let switched = dir.to_path_buf();
    let hook_ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ran = hook_ran.clone();
    BETWEEN_READ_AND_WRITE.with(|h| {
        *h.borrow_mut() = Some(Box::new(move || {
            ran.store(true, std::sync::atomic::Ordering::SeqCst);
            git(&switched, &["switch", "-q", "--force", "other"]);
        }));
    });
    // The status result itself describes the tree as it was when it read the index
    // (base.txt still modified there); what matters is that it does not write that
    // snapshot back over the index `git switch` produced.
    repo.status().expect("status runs");
    assert!(hook_ran.load(std::sync::atomic::Ordering::SeqCst), "the external write landed mid-status");

    // The index on disk is the one `git switch` wrote: its entries match the new branch.
    let listed = Command::new("git").current_dir(dir).args(["ls-files"]).output().unwrap();
    let files = String::from_utf8_lossy(&listed.stdout);
    assert!(files.contains("other.txt"), "{files}");
    assert!(!files.contains("base.txt"), "{files}");
    // Nothing staged: HEAD and index agree.
    let staged = Command::new("git").current_dir(dir).args(["diff", "--cached", "--stat"]).output().unwrap();
    assert!(staged.stdout.is_empty(), "{}", String::from_utf8_lossy(&staged.stdout));
}

/// Two index writes within one tick of the file system's clock leave the index with the same
/// modification time (Linux stamps files from a coarse clock). Status must still read the newer
/// index, and must not write the older one back over it.
#[test]
fn an_index_rewritten_with_the_same_modification_time_is_read_again_and_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.name", "Test User"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    commit_all(dir, "base");
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();

    let index = dir.join(".git/index");
    let tick = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    let set_tick = || std::fs::File::options().write(true).open(&index).unwrap().set_modified(tick).unwrap();
    let repo = Repo::discover(dir).unwrap().expect("repository found");
    // A trusted repository keeps its gitoxide handle, and with it the loaded index, between runs.
    repo.set_execution_allowed(true);
    set_tick();
    let (before, _) = gix_status(&repo, &IgnoredNames::default()).unwrap();
    assert_eq!(before.get("b.txt").and_then(|e| e.unstaged), Some(ChangeKind::Untracked));

    git(dir, &["add", "b.txt"]);
    set_tick();
    // New stat data for an unchanged file: the status run has a refresh to write back.
    let a = std::fs::File::options().write(true).open(dir.join("a.txt")).unwrap();
    a.set_modified(tick - std::time::Duration::from_secs(1)).unwrap();
    let (after, _) = gix_status(&repo, &IgnoredNames::default()).unwrap();
    assert_eq!(after.get("b.txt").and_then(|e| e.staged), Some(ChangeKind::Added), "{:?}", after.keys());
    let staged = Command::new("git").current_dir(dir).args(["diff", "--cached", "--name-only"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&staged.stdout), "b.txt\n");
}

/// A `git add` that ends between the check that the index is still the one read and the
/// write-back is not undone: it cannot take `index.lock` while the status run holds it.
#[test]
fn a_git_add_after_the_check_is_not_undone_by_the_write_back() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.name", "Test User"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    commit_all(dir, "base");
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    // New stat data for an unchanged file: the status run has a refresh to write back.
    let a = std::fs::File::options().write(true).open(dir.join("a.txt")).unwrap();
    a.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(10)).unwrap();

    let repo = Repo::discover(dir).unwrap().expect("repository found");
    let added = std::sync::Arc::new(std::sync::Mutex::new(None));
    let result = added.clone();
    let root = dir.to_path_buf();
    BETWEEN_CHECK_AND_WRITE.with(|h| {
        *h.borrow_mut() = Some(Box::new(move || {
            let out = Command::new("git").current_dir(&root).args(["add", "b.txt"]).output().unwrap();
            *result.lock().unwrap() = Some(out.status.success());
        }));
    });
    gix_status(&repo, &IgnoredNames::default()).unwrap();
    let added = added.lock().unwrap().expect("the status run had a refresh to write back");
    let staged = Command::new("git").current_dir(dir).args(["diff", "--cached", "--name-only"]).output().unwrap();
    let staged = String::from_utf8_lossy(&staged.stdout);
    assert!(!added || staged == "b.txt\n", "git add succeeded, but the index has staged {staged:?}");
    assert!(!added, "git add took index.lock while the status run was writing the index");
    // The refresh was written: git finds no stale stat data without refreshing itself.
    let dirty = Command::new("git").current_dir(dir).args(["diff-files", "--name-only"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&dirty.stdout), "");
}

/// A commit started while the status run writes the index back waits for it, instead of
/// failing on `index.lock`.
#[test]
fn a_commit_started_during_the_write_back_waits_for_it() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.name", "Test User"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    commit_all(dir, "base");
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    git(dir, &["add", "b.txt"]);
    let a = std::fs::File::options().write(true).open(dir.join("a.txt")).unwrap();
    a.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(10)).unwrap();

    let repo = Repo::discover(dir).unwrap().expect("repository found");
    let commit = std::sync::Arc::new(std::sync::Mutex::new(None));
    let started = commit.clone();
    let root = dir.to_path_buf();
    BETWEEN_CHECK_AND_WRITE.with(|h| {
        *h.borrow_mut() = Some(Box::new(move || {
            *started.lock().unwrap() = Some(std::thread::spawn(move || {
                crate::cli::run_raw(&root, &["commit", "-q", "-m", "second"], None).unwrap()
            }));
            std::thread::sleep(std::time::Duration::from_millis(500));
        }));
    });
    gix_status(&repo, &IgnoredNames::default()).unwrap();
    let out = commit.lock().unwrap().take().expect("the status run had a refresh to write back").join().unwrap();
    assert_eq!(out.code, Some(0), "{}", String::from_utf8_lossy(&out.stderr));
}

fn stale_repo(dir: &Path) -> Repo {
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.name", "Test User"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    commit_all(dir, "base");
    let a = std::fs::File::options().write(true).open(dir.join("a.txt")).unwrap();
    a.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(10)).unwrap();
    Repo::discover(dir).unwrap().expect("repository found")
}

/// Runs `command` on a thread while the status run of `repo` holds the write-back, and returns its result.
fn during_write_back<T: Send + 'static>(
    repo: &Repo,
    command: impl FnOnce() -> T + Send + 'static,
) -> Option<std::thread::JoinHandle<T>> {
    let started = std::sync::Arc::new(std::sync::Mutex::new(None));
    let slot = started.clone();
    BETWEEN_CHECK_AND_WRITE.with(|h| {
        *h.borrow_mut() = Some(Box::new(move || {
            *slot.lock().unwrap() = Some(std::thread::spawn(command));
            std::thread::sleep(std::time::Duration::from_millis(500));
        }));
    });
    gix_status(repo, &IgnoredNames::default()).unwrap();
    started.lock().unwrap().take()
}

/// A cherry-pick, which streams its output, waits for the write-back like a commit does.
#[test]
fn a_streaming_command_started_during_the_write_back_waits_for_it() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let repo = stale_repo(dir);
    git(dir, &["switch", "-q", "-c", "side"]);
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    commit_all(dir, "side");
    git(dir, &["switch", "-q", "-"]);
    let a = std::fs::File::options().write(true).open(dir.join("a.txt")).unwrap();
    a.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(20)).unwrap();
    let root = dir.to_path_buf();
    let pick = during_write_back(&repo, move || {
        crate::cli::run_streaming(&root, &["cherry-pick", "side"], &ide_core::CancellationToken::new(), &|_| {})
    })
    .expect("the status run had a refresh to write back");
    pick.join().unwrap().unwrap();
}

/// A restore of files, which takes `index.lock` and is not retried, waits for the write-back.
#[test]
fn a_restore_started_during_the_write_back_waits_for_it() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let repo = stale_repo(dir);
    let root = dir.to_path_buf();
    let restore = during_write_back(&repo, move || {
        crate::cli::run_raw(&root, &["restore", "--worktree", "--", "a.txt"], None).unwrap()
    })
    .expect("the status run had a refresh to write back");
    let out = restore.join().unwrap();
    assert_eq!(out.code, Some(0), "{}", String::from_utf8_lossy(&out.stderr));
}

/// A command running in one repository does not stop the write-back in another.
#[test]
fn a_command_in_another_repository_does_not_stop_the_write_back() {
    let (one, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let repo = stale_repo(one.path());
    stale_repo(other.path());
    let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = ran.clone();
    BETWEEN_CHECK_AND_WRITE
        .with(|h| h.borrow_mut().replace(Box::new(move || flag.store(true, std::sync::atomic::Ordering::SeqCst))));
    let _command = crate::worktree::index_writes::IndexCommand::begin(&other.path().join(".git/index"));
    gix_status(&repo, &IgnoredNames::default()).unwrap();
    assert!(ran.load(std::sync::atomic::Ordering::SeqCst));
}

/// A status run that finds one of our commands running leaves the index alone.
#[test]
fn no_write_back_while_a_command_of_ours_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.name", "Test User"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    commit_all(dir, "base");
    let a = std::fs::File::options().write(true).open(dir.join("a.txt")).unwrap();
    a.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(10)).unwrap();
    let repo = Repo::discover(dir).unwrap().expect("repository found");
    let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = ran.clone();
    BETWEEN_CHECK_AND_WRITE
        .with(|h| h.borrow_mut().replace(Box::new(move || flag.store(true, std::sync::atomic::Ordering::SeqCst))));
    let _command = crate::worktree::index_writes::IndexCommand::begin(&dir.join(".git/index"));
    gix_status(&repo, &IgnoredNames::default()).unwrap();
    assert!(!ran.load(std::sync::atomic::Ordering::SeqCst));
}

/// With `index.skipHash` the index has no checksum to show that it is still the one read.
#[test]
fn an_index_without_a_checksum_is_not_written_back() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.name", "Test User"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    git(dir, &["config", "index.skipHash", "true"]);
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    commit_all(dir, "base");
    let a = std::fs::File::options().write(true).open(dir.join("a.txt")).unwrap();
    a.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(10)).unwrap();
    let index = dir.join(".git/index");
    let before = std::fs::read(&index).unwrap();

    let repo = Repo::discover(dir).unwrap().expect("repository found");
    let (entries, _) = gix_status(&repo, &IgnoredNames::default()).unwrap();
    assert!(entries.is_empty(), "{:?}", entries.keys());
    assert_eq!(std::fs::read(&index).unwrap(), before, "the index was written back");
}

/// #4792: the dirty-scope `git status` must not rewrite the index after refreshing stale
/// stat data, or the watcher sees a foreign index write and refreshes again.
#[test]
fn git_status_of_paths_leaves_the_index_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.name", "Test User"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    commit_all(dir, "base");
    // Same content, new stat data: plain `git status` would refresh and write the index.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    let index = dir.join(".git/index");
    let before = std::fs::read(&index).unwrap();

    let repo = Repo::discover(dir).unwrap().expect("repository found");
    assert!(status_paths(&repo, &["a.txt".to_owned()]).unwrap().is_empty());
    assert_eq!(std::fs::read(&index).unwrap(), before, "git status rewrote the index");
}

/// git's porcelain answer (used when gitoxide can't read the tree) matches gitoxide's.
#[test]
fn git_and_gitoxide_report_the_same_status() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.name", "Test User"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    for f in ["modified.txt", "staged.txt", "deleted.txt", "staged_del.txt", "both.txt", "conflict.txt"] {
        std::fs::write(dir.join(f), "a\n").unwrap();
    }
    std::fs::write(dir.join("rename_me.txt"), "some longer content\nthat is stable\nfor rename detection\n").unwrap();
    commit_all(dir, "base");
    git(dir, &["checkout", "-q", "-b", "side"]);
    std::fs::write(dir.join("conflict.txt"), "side\n").unwrap();
    commit_all(dir, "side");
    git(dir, &["checkout", "-q", "main"]);
    std::fs::write(dir.join("conflict.txt"), "main\n").unwrap();
    commit_all(dir, "main");
    let merge = Command::new("git").current_dir(dir).args(["merge", "-q", "side"]).output().unwrap();
    assert!(!merge.status.success());

    std::fs::write(dir.join("modified.txt"), "b\n").unwrap();
    std::fs::write(dir.join("staged.txt"), "b\n").unwrap();
    git(dir, &["add", "staged.txt"]);
    std::fs::remove_file(dir.join("deleted.txt")).unwrap();
    git(dir, &["rm", "-q", "staged_del.txt"]);
    std::fs::write(dir.join("both.txt"), "b\n").unwrap();
    git(dir, &["add", "both.txt"]);
    std::fs::write(dir.join("both.txt"), "c\n").unwrap();
    git(dir, &["mv", "rename_me.txt", "renamed with space.txt"]);
    std::fs::create_dir_all(dir.join("new dir")).unwrap();
    std::fs::write(dir.join("new dir/untracked.txt"), "u\n").unwrap();
    std::fs::write(dir.join("intent.txt"), "i\n").unwrap();
    git(dir, &["add", "-N", "intent.txt"]);

    let repo = Repo::discover(dir).unwrap().expect("repository found");
    let ignored = IgnoredNames::default();
    let show = |(map, conflicts): Entries| {
        let mut c: Vec<_> = conflicts.into_iter().collect();
        c.sort();
        let m: Vec<_> = map
            .into_iter()
            .map(|(k, e)| format!("{k}: {:?} {:?} {:?}", e.staged, e.unstaged, e.renamed_from))
            .collect();
        (m, c)
    };
    let from_git = show(cli_status(&repo, &ignored).unwrap());
    assert_eq!(from_git, show(gix_status(&repo, &ignored).unwrap()));
    assert!(from_git.0.iter().any(|l| l.starts_with("renamed with space.txt: Some(Renamed)")), "{from_git:?}");
    assert_eq!(from_git.1, ["conflict.txt"]);
}

/// The record shapes git printed for the test below, so the parser stays covered even where a
/// git version would not pair the files.
#[test]
fn porcelain_v2_worktree_rename_lists_the_source_as_deleted() {
    let hash = "80c05672937255a517f4b7439a40d9038fc49d4b";
    let rename = format!("2 .R N... 100644 100644 100644 {hash} {hash} R100 a.txt\0b.txt\0");
    let staged = format!("1 M. N... 100644 100644 100644 {hash} {hash} b.txt\0");
    for out in [rename.clone(), rename.clone() + &staged, staged + &rename] {
        let (map, _) = parse_porcelain_v2(&out, &IgnoredNames::default());
        assert_eq!(map["a.txt"].unstaged, Some(ChangeKind::Added), "{out:?}");
        assert_eq!(map["b.txt"].unstaged, Some(ChangeKind::Deleted), "{out:?}");
    }
}

/// An intent-to-add file that git pairs with a deleted tracked file comes out as a worktree
/// rename (`.R`); gitoxide, with worktree renames off, reports a new file and a deletion.
#[test]
fn git_and_gitoxide_agree_on_an_intent_to_add_rename() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.name", "Test User"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    let text = "some longer content\nthat is stable\nfor rename detection\n";
    std::fs::write(dir.join("b.txt"), text).unwrap();
    std::fs::write(dir.join("c.txt"), text.repeat(2)).unwrap();
    std::fs::write(dir.join("g.txt"), text.repeat(4)).unwrap();
    std::fs::write(dir.join("j.txt"), text.repeat(6)).unwrap();
    commit_all(dir, "base");
    // git lists this as `2 .R … R100 a.txt\0b.txt`.
    std::fs::rename(dir.join("b.txt"), dir.join("a.txt")).unwrap();
    git(dir, &["add", "-N", "a.txt"]);
    // A source with a staged change has its own `1 M.` record, here before the rename's.
    std::fs::write(dir.join("c.txt"), text.repeat(3)).unwrap();
    git(dir, &["add", "c.txt"]);
    std::fs::rename(dir.join("c.txt"), dir.join("e.txt")).unwrap();
    git(dir, &["add", "-N", "e.txt"]);
    // … and here after it.
    std::fs::write(dir.join("g.txt"), text.repeat(5)).unwrap();
    git(dir, &["add", "g.txt"]);
    std::fs::rename(dir.join("g.txt"), dir.join("f.txt")).unwrap();
    git(dir, &["add", "-N", "f.txt"]);
    // A staged rename renamed again in the worktree: `2 R. k.txt←j.txt` and `2 .R l.txt←k.txt`.
    git(dir, &["mv", "j.txt", "k.txt"]);
    std::fs::rename(dir.join("k.txt"), dir.join("l.txt")).unwrap();
    git(dir, &["add", "-N", "l.txt"]);

    let repo = Repo::discover(dir).unwrap().expect("repository found");
    let ignored = IgnoredNames::default();
    let show = |(map, _): Entries| -> Vec<String> {
        map.into_iter().map(|(k, e)| format!("{k}: {:?} {:?} {:?}", e.staged, e.unstaged, e.renamed_from)).collect()
    };
    let from_git = show(cli_status(&repo, &ignored).unwrap());
    assert_eq!(
        from_git,
        [
            "a.txt: None Some(Added) None",
            "b.txt: None Some(Deleted) None",
            "c.txt: Some(Modified) Some(Deleted) None",
            "e.txt: None Some(Added) None",
            "f.txt: None Some(Added) None",
            "g.txt: Some(Modified) Some(Deleted) None",
            "k.txt: Some(Renamed) Some(Deleted) Some(\"j.txt\")",
            "l.txt: None Some(Added) None",
        ]
    );
    assert_eq!(from_git, show(gix_status(&repo, &ignored).unwrap()));
}

/// A chmod-only change is a modification `git status` lists and `git commit`
/// records, so status keeps it (#2853): hidden, the Commit view could not show
/// or commit what a push would carry. `core.fileMode=false` reports nothing.
#[cfg(unix)]
#[test]
fn a_mode_only_change_is_reported_only_when_git_tracks_modes() {
    use std::os::unix::fs::PermissionsExt;
    for file_mode in ["true", "false"] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q"]);
        git(dir, &["config", "user.name", "Test User"]);
        git(dir, &["config", "user.email", "test@example.com"]);
        git(dir, &["config", "commit.gpgsign", "false"]);
        git(dir, &["config", "core.fileMode", file_mode]);
        std::fs::write(dir.join("script.sh"), "#!/bin/sh\n").unwrap();
        commit_all(dir, "base");
        std::fs::set_permissions(dir.join("script.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();

        let repo = Repo::discover(dir).unwrap().expect("repository found");
        let status = repo.status().unwrap();
        let entry = status.iter().find(|f| f.rel_path == "script.sh");
        if file_mode == "true" {
            assert_eq!(entry.and_then(|f| f.unstaged), Some(ChangeKind::Modified), "a mode-only change is modified");
        } else {
            assert!(entry.is_none(), "core.fileMode=false hides mode changes");
        }
    }
}

/// git answers status when gitoxide can't read a directory; in Restricted Mode that run
/// must not execute the repository's filters.
#[cfg(unix)]
#[test]
fn restricted_status_fallback_does_not_run_repository_filters() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.name", "Test User"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("a.txt"), "same\n").unwrap();
    commit_all(dir, "base");
    let marker = dir.join(".git/executed");
    let script = dir.join(".git/marker.sh");
    std::fs::write(&script, format!("#!/bin/sh\ntouch '{}'\ncat\n", marker.display())).unwrap();
    ide_core::script::make_executable(&script);
    git(dir, &["config", "filter.marker.clean", script.to_str().unwrap()]);
    std::fs::write(dir.join(".gitattributes"), "*.txt filter=marker\n").unwrap();
    // Same size, new mtime: git has to read (and clean) the file to tell whether it changed.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::write(dir.join("a.txt"), "diff\n").unwrap();

    let repo = Repo::discover(dir).unwrap().expect("repository found");
    let entries = {
        let _scope = crate::cli::execution::ExecutionScope::enter(false);
        cli_status(&repo, &IgnoredNames::default()).unwrap()
    };
    assert!(entries.0.contains_key("a.txt"), "the change is still listed");
    assert!(!marker.exists(), "Restricted Mode ran the repository's clean filter");
    // Control: a trusted run does use the filter, so the fixture is live.
    let _scope = crate::cli::execution::ExecutionScope::enter(true);
    cli_status(&repo, &IgnoredNames::default()).unwrap();
    assert!(marker.exists(), "control: git status did not run the filter");
}

fn committed_repo(dir: &Path) {
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.name", "Test User"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("a.txt"), "same\n").unwrap();
    std::fs::write(dir.join("b.txt"), "same\n").unwrap();
    commit_all(dir, "base");
}

/// The dirty-scope refresh in Restricted Mode reads the named paths only: it used to answer
/// with the full status, which walks the whole tree for one saved file.
#[test]
fn restricted_status_paths_reads_only_the_named_paths() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    committed_repo(dir);
    std::fs::write(dir.join("a.txt"), "changed\n").unwrap();
    std::fs::write(dir.join("b.txt"), "changed\n").unwrap();

    let repo = Repo::discover(dir).unwrap().expect("repository found");
    let one = repo.status_paths(&[repo.root().join("a.txt")]).unwrap();
    assert_eq!(one.iter().map(|s| s.rel_path.as_str()).collect::<Vec<_>>(), ["a.txt"]);
    assert_eq!(repo.status().unwrap().len(), 2, "the full status still lists both");
}

/// The scoped read is `git status`, which applies the repository's clean filters to compare
/// content: Restricted Mode must empty them there as it does for the full read.
#[cfg(unix)]
#[test]
fn restricted_status_paths_does_not_run_repository_filters() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    committed_repo(dir);
    let marker = dir.join(".git/executed");
    let script = dir.join(".git/marker.sh");
    std::fs::write(&script, format!("#!/bin/sh\ntouch '{}'\ncat\n", marker.display())).unwrap();
    ide_core::script::make_executable(&script);
    git(dir, &["config", "filter.marker.clean", script.to_str().unwrap()]);
    std::fs::write(dir.join(".gitattributes"), "*.txt filter=marker\n").unwrap();
    // Same size, new mtime: git has to read (and clean) the file to tell whether it changed.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::write(dir.join("a.txt"), "diff\n").unwrap();

    let repo = Repo::discover(dir).unwrap().expect("repository found");
    let paths = [repo.root().join("a.txt")];
    let listed = repo.status_paths(&paths).unwrap();
    assert_eq!(listed.len(), 1, "the change is still listed");
    assert!(!marker.exists(), "Restricted Mode ran the repository's clean filter");
    // Control: a trusted run does use the filter, so the fixture is live.
    repo.set_execution_allowed(true);
    repo.status_paths(&paths).unwrap();
    assert!(marker.exists(), "control: git status did not run the filter");
}

#[test]
fn crlf_compaction_matches_the_original_byte_filter() {
    for len in 0..=6 {
        for mut value in 0..4usize.pow(len) {
            let mut bytes: Vec<_> = (0..len)
                .map(|_| {
                    let b = [b'\r', b'\n', 0, 0xff][value % 4];
                    value /= 4;
                    b
                })
                .collect();
            let mut expected = Vec::new();
            let mut iter = bytes.iter().peekable();
            while let Some(&byte) = iter.next() {
                if byte != b'\r' || iter.peek() != Some(&&b'\n') {
                    expected.push(byte);
                }
            }
            assert_eq!(crlf_to_lf(&mut bytes), expected);
        }
    }
}

/// #9342: a worktree file whose text differs from the index only in line endings is listed by
/// `git status` (its size changed) while `git add` commits nothing, so the Commit view must not
/// offer it. A real edit next to it stays listed.
#[test]
fn a_line_ending_only_change_is_not_listed() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.name", "Test User"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    std::fs::write(dir.join(".gitattributes"), "*.js text eol=lf\n").unwrap();
    std::fs::write(dir.join("crlf.js"), "const a = 1;\nexport default a;\n").unwrap();
    std::fs::write(dir.join("raw.txt"), "one\ntwo\n").unwrap();
    std::fs::write(dir.join("edited.js"), "const b = 1;\nexport default b;\n").unwrap();
    commit_all(dir, "base");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    // Same text, CRLF on disk, next to a real edit under the same attribute.
    std::fs::write(dir.join("crlf.js"), "const a = 1;\r\nexport default a;\r\n").unwrap();
    std::fs::write(dir.join("edited.js"), "const b = 2;\r\nexport default b;\r\n").unwrap();
    // No `text` attribute: `git add` would store the CRLF, so this is a real change.
    std::fs::write(dir.join("raw.txt"), "one\r\ntwo\r\n").unwrap();

    let repo = Repo::discover(dir).unwrap().expect("repository found");
    repo.set_execution_allowed(true);
    let listed: Vec<String> = repo.status().unwrap().into_iter().map(|f| f.rel_path).collect();
    assert_eq!(listed, ["edited.js", "raw.txt"], "the real edits are listed");
    let scoped: Vec<String> =
        repo.status_paths(&[repo.root().join("crlf.js")]).unwrap().into_iter().map(|f| f.rel_path).collect();
    assert!(scoped.is_empty(), "the scoped read agrees");
    // Control: the line-ending-only file really would commit nothing.
    git(dir, &["add", "crlf.js"]);
    let after = Command::new("git")
        .current_dir(dir)
        .args(["-c", "core.autocrlf=false", "status", "--porcelain", "--", "crlf.js"])
        .output()
        .unwrap();
    assert!(after.stdout.is_empty(), "git add changed nothing: {}", String::from_utf8_lossy(&after.stdout));
}

fn trusted_repo(dir: &Path) -> Repo {
    let repo = Repo::discover(dir).unwrap().expect("repository found");
    repo.set_execution_allowed(true);
    repo
}

/// A refresh of an unchanged modified file must not read that file again for the CRLF check.
#[test]
fn a_second_status_does_not_reread_an_unchanged_file_for_the_crlf_check() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.name", "Test User"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    commit_all(dir, "base");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::write(dir.join("a.txt"), "two\n").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));

    let repo = trusted_repo(dir);
    reset_line_ending_reads();
    let first: Vec<String> = repo.status().unwrap().into_iter().map(|f| f.rel_path).collect();
    assert_eq!(first, ["a.txt"]);
    let after_first = line_ending_reads();
    assert!(after_first >= 1, "the first status reads the modified file for the CRLF check");

    let second: Vec<String> = repo.status().unwrap().into_iter().map(|f| f.rel_path).collect();
    assert_eq!(second, first);
    assert_eq!(line_ending_reads(), after_first, "an unchanged file is not read again for the CRLF check");
}

/// Cached CR flag and normalized hash must not keep the previous Changes answer after the
/// worktree bytes or the index blob change.
#[test]
fn changing_content_or_the_index_invalidates_the_cached_crlf_answer() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.name", "Test User"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    std::fs::write(dir.join(".gitattributes"), "*.js text eol=lf\n").unwrap();
    std::fs::write(dir.join("crlf.js"), "const a = 1;\nexport default a;\n").unwrap();
    commit_all(dir, "base");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::write(dir.join("crlf.js"), "const a = 1;\r\nexport default a;\r\n").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));

    let repo = trusted_repo(dir);
    assert!(repo.status().unwrap().is_empty(), "the line-ending-only file is hidden");
    assert!(repo.status().unwrap().is_empty(), "the same answer is reused while nothing changed");

    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::write(dir.join("crlf.js"), "const a = 2;\r\nexport default a;\r\n").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let listed: Vec<String> = repo.status().unwrap().into_iter().map(|f| f.rel_path).collect();
    assert_eq!(listed, ["crlf.js"], "a real edit is listed after the content change");

    // Restore a line-ending-only worktree, then point the index at another blob without
    // touching the worktree file. The cached hash must be checked against the new entry.
    std::fs::write(dir.join("crlf.js"), "const a = 1;\r\nexport default a;\r\n").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert!(repo.status().unwrap().is_empty(), "the restored CRLF-only file is hidden again");
    std::fs::write(dir.join("other.js"), "const other = 1;\n").unwrap();
    let hashed = Command::new("git").current_dir(dir).args(["hash-object", "-w", "other.js"]).output().unwrap();
    assert!(hashed.status.success(), "{}", String::from_utf8_lossy(&hashed.stderr));
    let blob = String::from_utf8(hashed.stdout).unwrap();
    git(dir, &["update-index", "--cacheinfo", &format!("100644,{},crlf.js", blob.trim())]);
    std::fs::remove_file(dir.join("other.js")).unwrap();
    let listed: Vec<String> = repo.status().unwrap().into_iter().map(|f| f.rel_path).collect();
    assert_eq!(listed, ["crlf.js"], "the index blob change is a real difference");
}

#[test]
fn status_budget_caps_concurrent_slots_and_cancels_waiters() {
    let budget = StatusBudget::with_total(6);
    let solo = budget.acquire(6, None).unwrap();
    assert_eq!(solo.slots, 6);
    assert_eq!(solo.stat_workers, 6);

    // While all 6 slots are held, a cancellable waiter aborts promptly without blocking.
    let cancel = CancellationToken::new();
    let cancel_clone = cancel.clone();
    std::thread::scope(|scope| {
        let waiter = scope.spawn(|| budget.acquire(2, Some(&cancel_clone)));
        std::thread::sleep(Duration::from_millis(25));
        cancel.cancel();
        let err = waiter.join().unwrap().err().expect("waiter must cancel");
        assert_eq!(err.kind, ErrorKind::Cancelled);
    });
    drop(solo);

    // Multiple concurrent acquisitions never exceed the total budget of 6 slots.
    let in_use = AtomicUsize::new(0);
    let peak = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let lease = budget.acquire(4, None).unwrap();
                let now = in_use.fetch_add(lease.slots, Ordering::SeqCst) + lease.slots;
                peak.fetch_max(now, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(10));
                in_use.fetch_sub(lease.slots, Ordering::SeqCst);
            });
        }
    });
    assert!(peak.load(Ordering::SeqCst) <= 6, "peak slots exceeded budget: {}", peak.load(Ordering::SeqCst));
    assert_eq!(budget.state.lock().unwrap().free, 6, "all slots returned on drop");
}

#[test]
fn status_flights_coalesce_overlapping_callers_without_stale_reads() {
    let flights = StatusFlights::default();
    let key = StatusFlightKey {
        git_dir: PathBuf::from("/synthetic/repo/.git"),
        ignored: IgnoredNames::default(),
        cli_status: false,
        execution_allowed: true,
    };
    let runs = Arc::new(AtomicUsize::new(0));
    let version = Arc::new(AtomicUsize::new(1));
    let first_entered = Arc::new(std::sync::Barrier::new(2));
    let release_first = Arc::new(std::sync::Barrier::new(2));

    let row = |v: usize| FileStatus {
        path: PathBuf::from(format!("/synthetic/repo/v{v}.txt")).into(),
        rel_path: format!("v{v}.txt"),
        staged: None,
        unstaged: Some(ChangeKind::Modified),
        renamed_from: None,
        dir: false,
    };

    std::thread::scope(|scope| {
        let first = scope.spawn({
            let (flights, key, runs, version, entered, release) =
                (&flights, key.clone(), runs.clone(), version.clone(), first_entered.clone(), release_first.clone());
            move || {
                flights.run(key, None, |_| {
                    runs.fetch_add(1, Ordering::SeqCst);
                    let v = version.load(Ordering::SeqCst);
                    entered.wait();
                    release.wait();
                    Ok(vec![row(v)])
                })
            }
        });

        // Wait until Flight 1 is actively running, then mutate state before Callers 2..5 arrive.
        first_entered.wait();
        version.store(2, Ordering::SeqCst);

        let queued: Vec<_> = (0..4)
            .map(|_| {
                let (flights, key, runs, version) = (&flights, key.clone(), runs.clone(), version.clone());
                scope.spawn(move || {
                    flights.run(key, None, |_| {
                        runs.fetch_add(1, Ordering::SeqCst);
                        let v = version.load(Ordering::SeqCst);
                        Ok(vec![row(v)])
                    })
                })
            })
            .collect();

        // Give the 4 arrivals a moment to queue on the same follow-up batch, then release Flight 1.
        std::thread::sleep(Duration::from_millis(25));
        release_first.wait();

        assert_eq!(first.join().unwrap().unwrap()[0].rel_path, "v1.txt");
        for handle in queued {
            let res = handle.join().unwrap().unwrap();
            assert_eq!(res[0].rel_path, "v2.txt", "queued callers must observe post-edit state");
        }
    });
    assert_eq!(runs.load(Ordering::SeqCst), 2, "4 overlapping arrivals must coalesce into 1 follow-up run");
}

#[test]
fn status_flights_cancel_queued_and_solo_active_waiters() {
    let flights = StatusFlights::default();
    let key = StatusFlightKey {
        git_dir: PathBuf::from("/synthetic/cancel/.git"),
        ignored: IgnoredNames::default(),
        cli_status: false,
        execution_allowed: true,
    };
    let entered = Arc::new(std::sync::Barrier::new(2));
    let leader_cancel = CancellationToken::new();

    std::thread::scope(|scope| {
        let leader = scope.spawn({
            let (flights, key, entered, token) = (&flights, key.clone(), entered.clone(), leader_cancel.clone());
            move || {
                flights.run(key, Some(&token), |flight_cancel| {
                    let flight_cancel = flight_cancel.expect("cancellable leader receives flight token");
                    entered.wait();
                    while !flight_cancel.is_cancelled() {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(IdeError::cancelled())
                })
            }
        });

        entered.wait();

        // A queued waiter cancels immediately while the leader is still busy.
        let waiter_cancel = CancellationToken::new();
        let queued = scope.spawn({
            let (flights, key, token) = (&flights, key.clone(), waiter_cancel.clone());
            move || flights.run(key, Some(&token), |_| Ok(Vec::new()))
        });
        std::thread::sleep(Duration::from_millis(20));
        waiter_cancel.cancel();
        let err = queued.join().unwrap().expect_err("queued waiter must cancel");
        assert_eq!(err.kind, ErrorKind::Cancelled);

        // Now cancelling the solo leader propagates into `flight_cancel` and stops it promptly.
        leader_cancel.cancel();
        let err = leader.join().unwrap().expect_err("leader must cancel");
        assert_eq!(err.kind, ErrorKind::Cancelled);
    });
}

#[test]
fn status_cancellable_honours_token_and_matches_status() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    committed_repo(dir);
    std::fs::write(dir.join("a.txt"), "edited\n").unwrap();
    std::fs::write(dir.join("new.txt"), "untracked\n").unwrap();

    let repo = trusted_repo(dir);
    let cancelled = CancellationToken::new();
    cancelled.cancel();

    let err = repo.status_cancellable(&cancelled).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Cancelled);
    let err = repo.status_paths_cancellable(&[dir.join("a.txt")], &cancelled).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Cancelled);

    let live = CancellationToken::new();
    let key = |rows: Vec<FileStatus>| {
        rows.into_iter().map(|f| (f.rel_path, f.staged, f.unstaged, f.renamed_from, f.dir)).collect::<Vec<_>>()
    };
    assert_eq!(key(repo.status_cancellable(&live).unwrap()), key(repo.status().unwrap()));
    assert_eq!(
        key(repo.status_paths_cancellable(&[dir.join("a.txt")], &live).unwrap()),
        key(repo.status_paths(&[dir.join("a.txt")]).unwrap())
    );
}

#[test]
fn a_flood_of_untracked_files_is_named_by_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    committed_repo(dir);
    std::fs::write(dir.join("a.txt"), "edited\n").unwrap();
    std::fs::write(dir.join("new.txt"), "n\n").unwrap();
    std::fs::create_dir_all(dir.join("home/deep")).unwrap();
    for i in 0..=UNTRACKED_LIMIT {
        std::fs::write(dir.join(format!("home/deep/{i}.txt")), "x").unwrap();
    }
    let repo = trusted_repo(dir);
    let listed = |rows: IdeResult<Vec<FileStatus>>| -> Vec<(String, Option<ChangeKind>)> {
        rows.unwrap().into_iter().map(|f| (f.rel_path, f.unstaged)).collect()
    };
    let folded = [
        ("a.txt".to_owned(), Some(ChangeKind::Modified)),
        ("home/".to_owned(), Some(ChangeKind::Untracked)),
        ("new.txt".to_owned(), Some(ChangeKind::Untracked)),
    ];
    for cli in [false, true] {
        repo.set_cli_status(cli);
        assert_eq!(listed(repo.status()), folded, "cli={cli}");
        // Files saved below the folder don't come back one by one.
        assert_eq!(listed(repo.status_paths(&[dir.join("home/deep/1.txt")])), folded[1..2], "cli={cli}");
        assert_eq!(listed(repo.status_paths(&[dir.join("home")])), folded[1..2], "cli={cli}");
        assert_eq!(listed(repo.status_paths(&[dir.join("new.txt")])), folded[2..], "cli={cli}");
    }

    // The folder's row stages everything below it.
    repo.stage(&[dir.join("home/")]).unwrap();
    let staged = repo.status().unwrap().iter().filter(|f| f.staged == Some(ChangeKind::Added)).count();
    assert_eq!(staged, UNTRACKED_LIMIT + 1);
    repo.unstage(&[dir.join("home/")]).unwrap();
    assert_eq!(listed(repo.status()), folded);

    // Few enough again: every file is listed, by scoped reads too.
    std::fs::remove_dir_all(dir.join("home/deep")).unwrap();
    std::fs::write(dir.join("home/one.txt"), "x").unwrap();
    for cli in [false, true] {
        repo.set_cli_status(cli);
        assert_eq!(listed(repo.status())[1].0, "home/one.txt", "cli={cli}");
        assert_eq!(listed(repo.status_paths(&[dir.join("home/one.txt")]))[0].0, "home/one.txt", "cli={cli}");
    }
}

/// A committed repository that ignores `build/`, with an untracked `new.txt`, and a folder
/// outside it for links to point at.
#[cfg(windows)]
fn repo_ignoring_build(tmp: &Path) -> (PathBuf, PathBuf) {
    let (dir, target) = (tmp.join("repo"), tmp.join("target"));
    std::fs::create_dir_all(dir.join("pkg")).unwrap();
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("a.txt"), "a\n").unwrap();
    std::fs::write(dir.join(".gitignore"), "build/\n").unwrap();
    committed_repo(&dir);
    std::fs::write(dir.join("new.txt"), "n\n").unwrap();
    (dir, target)
}

#[cfg(windows)]
fn junction(link: &Path, target: &Path) {
    let out = Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
    assert!(out.status.success(), "mklink /J: {}", String::from_utf8_lossy(&out.stderr));
}

#[cfg(windows)]
fn listed(rows: IdeResult<Vec<FileStatus>>) -> Vec<String> {
    rows.unwrap().into_iter().map(|f| f.rel_path).collect()
}

#[cfg(windows)]
fn untracked_by_git(dir: &Path) -> Vec<String> {
    let args = ["ls-files", "--others", "--exclude-standard"];
    let out = Command::new("git").current_dir(dir).args(args).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().lines().map(str::to_owned).collect()
}

#[cfg(windows)]
#[test]
fn a_junction_ignored_as_a_directory_is_not_listed() {
    let tmp = tempfile::tempdir().unwrap();
    let (dir, target) = repo_ignoring_build(tmp.path());
    junction(&dir.join("build"), &target);
    junction(&dir.join("pkg").join("build"), &target);

    let repo = trusted_repo(&dir);
    assert_eq!(untracked_by_git(&dir), ["new.txt"]);
    assert_eq!(listed(repo.status()), ["new.txt"]);
    assert!(listed(repo.status_paths(&[dir.join("build")])).is_empty());
    assert!(listed(repo.status_paths(&[dir.join("pkg")])).is_empty());
    // Gitoxide answered: such a junction must not cost a `git` process on every refresh.
    assert!(gix_status(&repo, &IgnoredNames::default()).is_ok());
}

#[cfg(windows)]
#[test]
fn a_junction_that_is_not_ignored_lists_the_changes_in_it() {
    let tmp = tempfile::tempdir().unwrap();
    let (dir, target) = repo_ignoring_build(tmp.path());
    std::fs::write(target.join("same.txt"), "same\n").unwrap();
    junction(&dir.join("linked"), &target);
    for args in
        [&["add", "linked"][..], &["-c", "user.name=t", "-c", "user.email=t@example.test", "commit", "-qm", "l"]]
    {
        assert!(Command::new("git").current_dir(&dir).args(args).status().unwrap().success());
    }
    std::fs::write(target.join("a.txt"), "changed\n").unwrap();
    std::fs::create_dir(target.join("build")).unwrap();
    std::fs::write(target.join("build/ignored.txt"), "i\n").unwrap();
    std::fs::write(target.join("b.txt"), "b\n").unwrap();

    let repo = trusted_repo(&dir);
    let changes = |rows: IdeResult<Vec<FileStatus>>| -> Vec<_> {
        rows.unwrap().into_iter().map(|f| (f.rel_path, f.unstaged.unwrap())).collect()
    };
    let modified = ("linked/a.txt".to_owned(), ChangeKind::Modified);
    let added = ("linked/b.txt".to_owned(), ChangeKind::Untracked);
    let new = ("new.txt".to_owned(), ChangeKind::Untracked);
    assert_eq!(changes(repo.status()), [modified.clone(), added.clone(), new.clone()]);
    // A refresh of paths in it, alone and with one outside it.
    assert_eq!(changes(repo.status_paths(&[dir.join("linked")])), [modified.clone(), added]);
    assert_eq!(changes(repo.status_paths(&[dir.join("linked/a.txt"), dir.join("new.txt")])), [modified, new]);
}

/// Git takes a symlink for a file, which a `build/` rule does not match.
#[cfg(windows)]
#[test]
fn a_directory_symlink_is_listed_despite_a_directory_rule() {
    let tmp = tempfile::tempdir().unwrap();
    let (dir, target) = repo_ignoring_build(tmp.path());
    // Without Developer Mode or elevation Windows refuses to create one.
    if let Err(e) = std::os::windows::fs::symlink_dir(&target, dir.join("build")) {
        ide_core::needs::skipped("links", &format!("this user may not make links: {e}"));
        return;
    }

    assert_eq!(untracked_by_git(&dir), ["build", "new.txt"]);
    assert_eq!(listed(trusted_repo(&dir).status()), ["build", "new.txt"]);
}
