use crate::write::blame::append_revision;
use crate::write::checkout::branch_of_other_worktree;
use crate::write::index::may_be_added;
use std::process::Command;

#[test]
fn only_deletions_of_added_files_need_git() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let git = |args: &[&str]| {
        let identity = ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
        assert!(Command::new("git").current_dir(&root).args(identity).args(args).status().unwrap().success());
    };
    git(&["init", "-q"]);
    std::fs::create_dir(root.join("dir")).unwrap();
    std::fs::write(root.join("dir/committed.txt"), "a").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-qm", "base"]);
    std::fs::write(root.join("dir/added.txt"), "b").unwrap();
    git(&["add", "-A"]);
    std::fs::write(root.join("untracked.txt"), "c").unwrap();
    let repo = crate::api::Repo::discover(&root).unwrap().unwrap();
    for (path, expected) in
        [("untracked.txt", false), ("dir/committed.txt", false), ("dir/added.txt", true), ("dir", true), ("di", false)]
    {
        assert_eq!(may_be_added(&repo, &[path.to_owned()]).unwrap(), expected, "{path}");
    }
}

#[test]
fn the_worktree_holding_a_branch_is_read_from_each_git_wording() {
    let held = |b: &str, p: &str| Some((b.to_string(), p.to_string()));
    assert_eq!(
        branch_of_other_worktree("fatal: 'topic' is already used by worktree at '/w/t'\n"),
        held("topic", "/w/t")
    );
    assert_eq!(
        branch_of_other_worktree("fatal: cannot force update the branch 'topic' used by worktree at '/w/t'"),
        held("topic", "/w/t")
    );
    assert_eq!(branch_of_other_worktree("fatal: 'a/b' is already checked out at '/w/t'"), held("a/b", "/w/t"));
    assert_eq!(branch_of_other_worktree("fatal: invalid reference: x"), None);
}

#[test]
fn a_revision_is_appended_once_keeping_the_list() {
    let (a, b) = ("a".repeat(40), "b".repeat(40));
    assert_eq!(append_revision("", &b), format!("{b}\n"));
    assert_eq!(append_revision(&format!("{a}\n# comment\n"), &b), format!("{a}\n# comment\n{b}\n"));
    assert_eq!(append_revision(&a, &b), format!("{a}\n{b}\n"));
    let listed = format!("# reformat\n  {b}  \n{a}\n");
    assert_eq!(append_revision(&listed, &b), listed);
    assert_eq!(append_revision(&format!("{a}\r\n"), &b), format!("{a}\r\n{b}\r\n"));
}
