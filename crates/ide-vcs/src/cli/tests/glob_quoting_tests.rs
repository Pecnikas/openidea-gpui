use crate::cli::batch::quoted_against_globbing as quoted;

#[test]
fn arguments_cygwin_would_glob_are_quoted() {
    assert_eq!(quoted("refs/heads/main^{commit}").as_deref(), Some(r#""refs/heads/main^{commit}""#));
    assert_eq!(quoted("@{u}..HEAD").as_deref(), Some(r#""@{u}..HEAD""#));
    assert_eq!(quoted("*.rs").as_deref(), Some(r#""*.rs""#));
    assert_eq!(quoted("a[1]?").as_deref(), Some(r#""a[1]?""#));
    assert_eq!(quoted("don't (yet)").as_deref(), Some(r#""don't (yet)""#));
    assert_eq!(quoted("~/notes").as_deref(), Some(r#""~/notes""#));
    // Backslashes stay literal except before a quote and at the end (Windows rules).
    assert_eq!(quoted(r"C:\src\*.rs").as_deref(), Some(r#""C:\src\*.rs""#));
    assert_eq!(quoted(r"x{1}\").as_deref(), Some(r#""x{1}\\""#));
    assert_eq!(quoted(r#"say "{hi}""#).as_deref(), Some(r#""say \"{hi}\"""#));
    assert_eq!(quoted(r#"a\"{b}"#).as_deref(), Some(r#""a\\\"{b}""#));
    // Nothing to expand: left to the standard quoting.
    for plain in ["rev-parse", "--verify", "HEAD~2", "refs/heads/feature/x", r"C:\a b\c", "a~b", ""] {
        assert_eq!(quoted(plain), None, "{plain}");
    }
}

/// The quoted form reaches a program as the original argument.
#[cfg(windows)]
#[test]
fn quoted_arguments_reach_git_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let ok = |args: &[&str]| {
        let mut cmd = std::process::Command::new("git");
        cmd.current_dir(dir.path());
        crate::cli::add_args(&mut cmd, args);
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    ok(&["init", "-q"]);
    ok(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "{x} * don't"]);
    let head = ok(&["rev-parse", "HEAD"]);
    assert_eq!(ok(&["rev-parse", "--verify", "HEAD^{commit}"]), head);
    assert_eq!(ok(&["log", "-1", "--format=%s"]), "{x} * don't");
}
