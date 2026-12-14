//! Temporary Windows diagnostics for cloud-tests/windows-tests; never part of a pull request.

use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

fn git(log: &mut String, dir: &Path, args: &[&str]) {
    let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
    writeln!(
        log,
        "DIAG git {args:?} in {}: {} | {} | {}",
        dir.display(),
        out.status,
        String::from_utf8_lossy(&out.stdout).trim(),
        String::from_utf8_lossy(&out.stderr).trim()
    )
    .unwrap();
}

#[test]
fn diag_committer_identity() {
    let mut log = String::new();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    git(&mut log, path, &["init", "-q", "-b", "main"]);
    git(&mut log, path, &["config", "user.name", "T"]);
    git(&mut log, path, &["config", "user.email", "t@example.com"]);
    std::fs::write(path.join("a.txt"), "a\n").unwrap();
    git(&mut log, path, &["var", "GIT_COMMITTER_IDENT"]);
    git(&mut log, path, &["-c", "core.quotepath=off", "-c", "color.ui=false", "var", "GIT_COMMITTER_IDENT"]);
    git(&mut log, path, &["config", "--show-origin", "--list"]);
    let known = ide_vcs::committer_identity_known(path);
    let canon = std::fs::canonicalize(path).unwrap();
    let known_canon = ide_vcs::committer_identity_known(&canon);
    writeln!(log, "DIAG known(tmp) = {known}, known({}) = {known_canon}", canon.display()).unwrap();
    assert!(known && known_canon, "{log}");
}
