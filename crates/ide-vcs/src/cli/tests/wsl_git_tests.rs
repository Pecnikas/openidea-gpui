#[test]
fn wsl_git_runs_the_distros_git_with_the_prompt_and_locale_shared() {
    let cmd = crate::cli::stream::wsl_git_command("Ubuntu", "/home/me", &[("GIT_CONFIG_COUNT", "1".as_ref())]);
    assert_eq!(cmd.get_program(), ide_core::wsl::EXE);
    let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
    assert_eq!(&args[..7], ["-d", "Ubuntu", "--cd", "/home/me", "--exec", "git", "-c"]);
    let wslenv = cmd
        .get_envs()
        .find(|(k, _)| *k == "WSLENV")
        .and_then(|(_, v)| v)
        .map(|v| v.to_string_lossy().into_owned())
        .unwrap();
    for name in ["GIT_TERMINAL_PROMPT", "LC_ALL", "LANG", "GIT_CONFIG_COUNT"] {
        assert!(wslenv.split(':').any(|e| e == name), "{wslenv}");
    }
}
