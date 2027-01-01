use super::init;
use crate::repo::roots::Repos;
use std::path::Path;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git").current_dir(dir).args(args).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

#[test]
fn commit_subject_handles_hash_mismatch_non_commits_empty_messages_and_encodings() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    init(root).unwrap();

    let commit = |extra: &[&str], msg: &[u8]| {
        let mut cmd = std::process::Command::new("git");
        cmd.current_dir(root)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false"])
            .args(extra)
            .args(["commit", "--allow-empty", "--allow-empty-message", "-F", "-"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        use std::io::Write;
        child.stdin.take().unwrap().write_all(msg).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        git(root, &["rev-parse", "HEAD"])
    };

    let normal = commit(&[], b"first line\n\nbody paragraph\n");
    let empty = commit(&[], b"");
    // ISO-8859-1 "caf\xe9" with explicit commit encoding.
    let latin1 = commit(&["-c", "i18n.commitEncoding=ISO-8859-1"], b"caf\xe9 fix\n");
    git(
        root,
        &["-c", "user.name=Test", "-c", "user.email=test@example.com", "tag", "-a", "v1", "-m", "release tag", &normal],
    );
    let tag_oid = git(root, &["rev-parse", "v1"]);
    let tree_oid = git(root, &["rev-parse", &format!("{normal}^{{tree}}")]);
    let blob_oid = git(root, &["hash-object", "-w", "--stdin"]);

    let repos = Repos::discover(root, &|_| false).unwrap();
    let repo = repos.primary().unwrap();

    assert_eq!(repo.commit_subject(&normal).unwrap().as_deref(), Some("first line"));
    assert_eq!(repo.commit_subject(&empty).unwrap().as_deref(), Some(""));
    assert_eq!(repo.commit_subject(&latin1).unwrap().as_deref(), Some("café fix"));
    // Non-commit objects and mismatched hash kind (SHA-256 against SHA-1 repo) return None/false without panicking.
    assert_eq!(repo.commit_subject(&tag_oid).unwrap(), None);
    assert_eq!(repo.commit_subject(&tree_oid).unwrap(), None);
    assert_eq!(repo.commit_subject(&blob_oid).unwrap(), None);
    assert_eq!(repo.commit_subject(&"0".repeat(64)).unwrap(), None);
    assert!(!repo.contains_commit_id(&"0".repeat(64)).unwrap());
}
