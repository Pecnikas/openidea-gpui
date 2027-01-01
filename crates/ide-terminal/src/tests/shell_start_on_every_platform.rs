use crate::busy::{is_git_launcher, runs_command};
#[cfg(windows)]
use crate::shell::shell_title;
use crate::shell::{apply_powershell_env, default_chere_invoking, default_msystem, resolve_shell};
use portable_pty::CommandBuilder;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[test]
fn a_shell_runs_a_command_while_it_has_a_child() {
    // (pid, parent): 10 is an idle shell, 20 runs 21, 30 is a launcher of 31.
    let processes = [(10, 1), (20, 1), (21, 20), (30, 1), (31, 30)];
    assert!(!runs_command(&processes, 10, false, false));
    assert!(runs_command(&processes, 20, false, false));
    // The launcher's own shell child is not a command; that shell's children are.
    assert!(runs_command(&processes, 30, false, false));
    assert!(!runs_command(&processes, 30, true, false));
    let running = [(30, 1), (31, 30), (32, 31)];
    assert!(runs_command(&running, 30, true, false));
    // A launcher that started more than its shell runs something.
    assert!(runs_command(&[(30, 1), (31, 30), (33, 30)], 30, true, false));
    // At its prompt no child counts: Windows still lists what the prompt itself forked.
    assert!(!runs_command(&running, 30, true, true));
    // Only a launched Git Bash is believed: other shells may mark prompts but not commands.
    assert!(runs_command(&processes, 20, false, true));
    // A process listed as its own parent (the idle process) is not its child.
    assert!(!runs_command(&[(0, 0)], 0, false, false));
}

#[test]
fn git_for_windows_bash_is_a_launcher() {
    let root = std::env::temp_dir().join(format!("openidea-git-launcher-{}", std::process::id()));
    let exe = |path: &Path| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"").unwrap();
    };
    exe(&root.join("Git").join("bin").join("bash.exe"));
    exe(&root.join("Git").join("usr").join("bin").join("bash.exe"));
    exe(&root.join("msys64").join("usr").join("bin").join("bash.exe"));
    let text = |p: PathBuf| p.to_string_lossy().into_owned();
    assert!(is_git_launcher(&text(root.join("Git").join("bin").join("bash.exe"))));
    // The real shell, and an MSYS2 bash without a launcher, are shells themselves.
    assert!(!is_git_launcher(&text(root.join("Git").join("usr").join("bin").join("bash.exe"))));
    assert!(!is_git_launcher(&text(root.join("msys64").join("usr").join("bin").join("bash.exe"))));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn powershell_update_notifications_default_to_off_on_windows() {
    for shell in ["pwsh", "pwsh.exe", "PWSH.EXE", "C:\\Program Files\\PowerShell\\7\\PwSh.ExE", "C:/pwsh/pwsh.exe"] {
        for value in [None, Some("")] {
            let mut cmd = CommandBuilder::new(shell);
            cmd.env_clear();
            if let Some(value) = value {
                cmd.env("POWERSHELL_UPDATECHECK", value);
            }
            apply_powershell_env(shell, &mut cmd);
            let want = if cfg!(windows) { Some("Off") } else { value };
            assert_eq!(cmd.get_env("POWERSHELL_UPDATECHECK"), want.map(std::ffi::OsStr::new), "{shell}");
        }
    }
}

#[test]
fn powershell_update_notification_preferences_are_preserved() {
    for value in ["Default", "LTS", "Off"] {
        let mut cmd = CommandBuilder::new("pwsh.exe");
        cmd.env_clear();
        cmd.env("POWERSHELL_UPDATECHECK", value);
        apply_powershell_env("pwsh.exe", &mut cmd);
        assert_eq!(cmd.get_env("POWERSHELL_UPDATECHECK"), Some(std::ffi::OsStr::new(value)));
    }
}

#[cfg(windows)]
#[test]
fn powershell_update_notification_preferences_ignore_key_case() {
    let mut cmd = CommandBuilder::new("pwsh.exe");
    cmd.env_clear();
    cmd.env("POWERSHELL_UPDATECHECK", "Off");
    cmd.env("powershell_updatecheck", "Default");
    apply_powershell_env("pwsh.exe", &mut cmd);
    assert_eq!(cmd.get_env("POWERSHELL_UPDATECHECK"), Some(std::ffi::OsStr::new("Default")));
    assert_eq!(cmd.iter_full_env_as_str().count(), 1);
}

#[test]
fn other_shells_keep_their_update_notification_environment() {
    for shell in ["powershell.exe", "cmd.exe", "wsl.exe", "bash.exe", "C:\\pwsh.exe\\other.exe", "other-pwsh.exe"] {
        let mut cmd = CommandBuilder::new(shell);
        cmd.env_clear();
        apply_powershell_env(shell, &mut cmd);
        assert_eq!(cmd.get_env("POWERSHELL_UPDATECHECK"), None, "{shell}");
    }
}

#[test]
fn posix_shells_start_as_login_shells_everywhere() {
    let (shell, args) = resolve_shell(Some("C:\\Program Files\\Git\\bin\\bash.exe"), &[]);
    assert_eq!((shell.as_str(), args), ("C:\\Program Files\\Git\\bin\\bash.exe", vec!["-l".to_owned()]));
    let (_, args) = resolve_shell(Some("D:\\msys64\\usr\\bin\\sh.exe"), &[]);
    assert_eq!(args, vec!["-l".to_owned()]);
    // Non-POSIX shells keep their plain start.
    for shell in ["pwsh.exe", "C:\\Windows\\system32\\cmd.exe", "wsl.exe"] {
        assert!(resolve_shell(Some(shell), &[]).1.is_empty(), "{shell} must start without arguments");
    }
}

#[test]
fn windows_bash_defaults_to_the_mingw64_profile() {
    let none: BTreeMap<String, String> = BTreeMap::new();
    let chose = BTreeMap::from([("MSYSTEM".into(), "MSYS".into())]);
    assert_eq!(default_msystem("pwsh.exe", &none, None), None);
    assert_eq!(default_msystem("C:\\Windows\\system32\\cmd.exe", &none, None), None);
    // An MSYSTEM the user (terminal env) or the launching process set wins.
    assert_eq!(default_msystem("bash.exe", &chose, None), None);
    assert_eq!(default_msystem("bash.exe", &none, Some("UCRT64")), None);
    // On Unix there is no MSYSTEM concept: never defaulted.
    let (inherited, want) = if cfg!(windows) { (None, Some("MINGW64")) } else { (Some("MSYS"), None) };
    assert_eq!(default_msystem("bash.exe", &none, inherited), want);
}

#[test]
fn windows_bash_login_starts_in_the_working_directory() {
    let none: BTreeMap<String, String> = BTreeMap::new();
    let chose = BTreeMap::from([("CHERE_INVOKING".into(), "0".into())]);
    assert!(!default_chere_invoking("pwsh.exe", &none, None));
    assert!(!default_chere_invoking("C:\\Windows\\system32\\cmd.exe", &none, None));
    // A CHERE_INVOKING the user (terminal env) or the launching process set wins.
    assert!(!default_chere_invoking("bash.exe", &chose, None));
    assert!(!default_chere_invoking("bash.exe", &none, Some("0")));
    // On Unix there is no MSYS2 login cd: never defaulted.
    let (inherited, want) = if cfg!(windows) { (None, true) } else { (Some("1"), false) };
    assert_eq!(default_chere_invoking("bash.exe", &none, inherited), want);
}

/// Windows file names ignore case: a shell path typed as `Bash.EXE` is still bash.
#[test]
#[cfg(windows)]
fn windows_shell_names_ignore_case() {
    let none: BTreeMap<String, String> = BTreeMap::new();
    for shell in [r"C:\Program Files\Git\bin\Bash.EXE", "BASH.exe", r"D:\msys64\usr\bin\SH.Exe"] {
        assert_eq!(resolve_shell(Some(shell), &[]).1, vec!["-l".to_owned()], "{shell}");
        assert_eq!(default_msystem(shell, &none, None), Some("MINGW64"), "{shell}");
        assert!(default_chere_invoking(shell, &none, None), "{shell}");
    }
    assert_eq!(shell_title(r"C:\Program Files\PowerShell\7\PwSh.Exe"), "PwSh");
}
