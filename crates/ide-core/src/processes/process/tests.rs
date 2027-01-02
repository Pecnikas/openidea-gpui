use super::*;

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn startup_raises_the_soft_file_limit_in_a_child_process() {
    const CHILD_FLAG: &str = "OPENIDEA_TEST_RAISE_NOFILE_CHILD";
    if std::env::var_os(CHILD_FLAG).is_none() {
        // libtest names a test without the crate.
        let (_, module) = module_path!().split_once("::").unwrap();
        let result = Command::new("sh")
            .args(["-c", r#"ulimit -Sn 64 && exec "$0" --exact "$1""#])
            .arg(std::env::current_exe().unwrap())
            .arg(format!("{module}::startup_raises_the_soft_file_limit_in_a_child_process"))
            .env(CHILD_FLAG, "1")
            .output()
            .unwrap();
        let output = String::from_utf8_lossy(&result.stdout);
        // A name that matches no test also exits with 0.
        assert!(
            result.status.success() && output.contains("1 passed"),
            "{output}\n{}",
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }

    let before = nofile_limit().unwrap();
    assert_eq!(before.rlim_cur, 64);
    #[cfg(target_os = "linux")]
    let target = before.rlim_max.min(65_536);
    #[cfg(target_os = "macos")]
    let target = before.rlim_max.min(macos_nofile_cap().unwrap());
    assert!(target > before.rlim_cur);

    raise_open_file_limit();
    let after = nofile_limit().unwrap();
    assert_eq!(after.rlim_cur, target);
    assert_eq!(after.rlim_max, before.rlim_max);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn linux_file_limit_raise_respects_the_cap_and_inherited_limits() {
    assert_eq!(nofile_target(64, 524_288, LINUX_NOFILE_CAP), 65_536);
    assert_eq!(nofile_target(64, 8_192, LINUX_NOFILE_CAP), 8_192);
    assert_eq!(nofile_target(131_072, 524_288, LINUX_NOFILE_CAP), 131_072);
}

#[cfg(unix)]
#[test]
fn own_session_leaves_the_controlling_terminal_behind() {
    // `ps` prints `?` (Linux) or `??` (macOS) for a process without a controlling terminal.
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "ps -o tty= -p $$"]);
    let out = own_session(&mut cmd).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).trim().chars().all(|c| c == '?'), "{:?}", out.stdout);
    // Without a terminal (CI) the line above holds anyway: the child must lead a session
    // of its own, which only `setsid` makes it.
    let mut cmd = Command::new("sleep");
    cmd.arg("5");
    let mut child = own_session(&mut cmd).spawn().unwrap();
    let pid = libc::pid_t::try_from(child.id()).unwrap();
    // SAFETY: plain syscall on a child not reaped yet.
    let session = unsafe { libc::getsid(pid) };
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(session, pid, "the child leads its own session");
}

#[test]
fn a_variable_the_call_site_sets_is_kept_whatever_its_case_on_windows() {
    let mut cmd = Command::new("tool");
    cmd.env("PATH", "chosen");
    let fixes = vec![("Path".into(), Some("registry".into())), ("OTHER".into(), Some("new".into()))];
    add_unset(&mut cmd, fixes, vec![("path".into(), "shell".into())]);
    let get = |name: &str| cmd.get_envs().find(|(k, _)| *k == name).and_then(|(_, v)| v).map(OsStr::to_owned);
    assert_eq!(get("PATH"), Some("chosen".into()));
    assert_eq!(get("OTHER"), Some("new".into()));
    // Elsewhere they are three variables.
    assert_eq!(get("Path").is_none(), cfg!(windows));
    assert_eq!(get("path").is_none(), cfg!(windows));
}

/// Asks only the guard: a mistake in it must not end this process or the user's others.
#[test]
fn only_ids_of_other_programs_are_signalled() {
    for pid in [0, 1, -1, i64::from(i32::MIN), i64::from(i32::MAX) + 1, i64::from(u32::MAX), i64::MAX] {
        assert_eq!(signal_target(pid), None, "{pid}");
    }
    assert_eq!(signal_target(std::process::id().into()), None);
    #[cfg(unix)]
    assert_eq!(signal_target(unsafe { libc::getpgrp() }.into()), None);
    let child = if std::process::id() == 4242 { 4243 } else { 4242 };
    #[cfg(unix)]
    let child = if unsafe { libc::getpgrp() } == child { child + 2 } else { child };
    assert_eq!(signal_target(child.into()), Some(child));
}

#[test]
fn process_alive_tells_live_from_dead_pids() {
    assert!(process_alive(std::process::id()));
    assert!(!process_alive(0));
    let mut cmd = if cfg!(windows) {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "exit 0"]);
        cmd
    } else {
        Command::new("true")
    };
    let mut child = cmd.spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    drop(child);
    assert!(!process_alive(pid));
}

#[cfg(windows)]
#[test]
fn batch_launch_keeps_runtime_paths_when_cmd_would_drop_path() {
    let root = tempfile::tempdir().unwrap();
    let script = root.path().join("server.CMD");
    std::fs::write(&script, "@echo off\r\nif not defined PATH exit /b 42\r\n").unwrap();
    let selected = root.path().join("Selected Runtime");
    let fallback = root.path().join("Fallback Runtime");
    std::fs::create_dir(&selected).unwrap();
    std::fs::create_dir(&fallback).unwrap();
    let relative = Path::new("relative");
    let unc = Path::new(r"\\openidea-test\share\bin");
    let missing = root.path().join("uninstalled-".repeat(12));
    let path = std::env::join_paths(
        std::iter::once(selected.as_path()).chain(std::iter::repeat_n(missing.as_path(), 60)).chain([
            unc,
            relative,
            fallback.as_path(),
        ]),
    )
    .unwrap();
    let compact = std::env::join_paths([selected.as_path(), unc, relative, fallback.as_path()]).unwrap();

    let path_in = |cmd: &Command| {
        cmd.get_envs()
            .find_map(|(key, value)| key.eq_ignore_ascii_case("PATH").then(|| value.map(OsStr::to_owned)))
            .flatten()
    };
    let mut cmd = Command::new(&script);
    cmd.current_dir(root.path()).env("PATH", &path);
    prepare(&mut cmd);
    assert_eq!(path_in(&cmd), Some(compact));
    assert!(cmd.status().unwrap().success());

    let mut native = Command::new(root.path().join("server.exe"));
    assert_eq!(path_in(prepare(native.env("PATH", &path))), Some(path));
}

#[test]
fn a_long_path_loses_missing_folders_repeats_then_folders_without_programs_in_order() {
    let join = |dirs: &[&str]| std::env::join_paths(dirs).unwrap();
    let path = join(&["/gone", "/out1", "/bin", "/out2", "/BIN/", "/node", "/bin"]);
    let missing = |d: &Path| d == Path::new("/gone");
    let empty = |d: &Path| d.to_string_lossy().starts_with("/out");
    let fit = |limit| fit_path(&path, limit, missing, empty);
    assert_eq!(fit(100), Some(join(&["/out1", "/bin", "/out2", "/BIN/", "/node", "/bin"])));
    assert_eq!(fit(25), Some(join(&["/out1", "/bin", "/out2", "/node"])));
    assert_eq!(fit(10), Some(join(&["/bin", "/node"])));
    assert_eq!(fit(5), None);
}

#[cfg(unix)]
#[test]
fn process_alive_rejects_ids_that_are_not_a_single_process() {
    assert!(!process_alive(u32::MAX));
}

#[cfg(unix)]
#[test]
fn kill_tree_of_reaches_what_the_child_started() {
    use std::io::BufRead;
    let mut cmd = Command::new("sh");
    own_group(&mut cmd).args(["-c", "sleep 30 & echo $!; wait"]).stdout(std::process::Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let grandchild: libc::pid_t = line.trim().parse().unwrap();
    let alive = |pid: libc::pid_t| unsafe { libc::kill(pid, 0) } == 0;
    assert!(alive(grandchild));
    kill_tree_of(child.id());
    let _ = child.wait();
    // Reparented to init once its parent is gone, which reaps it.
    let gone = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(20));
        !alive(grandchild)
    });
    assert!(gone, "the grandchild {grandchild} survived");
}

#[cfg(windows)]
#[test]
fn a_child_is_read_and_terminated_by_its_command_line_and_environment() {
    use super::windows_tree::{command_line, environment, open_with};
    use windows_sys::Win32::System::Threading::PROCESS_VM_READ;

    let mut child = Command::new("cmd")
        .args(["/c", "pause", "marker-argument"])
        .env("Openidea_Test_Marker", "marker-value")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let process = open_with(child.id(), PROCESS_VM_READ).expect("a child of this process can be opened");
    let line = command_line(&process).expect("the command line");
    assert!(line.contains("marker-argument"), "{line}");
    let env = environment(&process).expect("the environment");
    assert!(env.iter().any(|e| e.eq_ignore_ascii_case("OPENIDEA_TEST_MARKER=marker-value")));

    let ours = |env: &[String]| env.iter().any(|e| e.eq_ignore_ascii_case("OPENIDEA_TEST_MARKER=other"));
    terminate_matching(|line| line.contains("marker-argument"), ours);
    assert!(child.try_wait().unwrap().is_none(), "a process with another value was terminated");
    let ours = |env: &[String]| env.iter().any(|e| e.eq_ignore_ascii_case("OPENIDEA_TEST_MARKER=marker-value"));
    terminate_matching(|line| line.contains("marker-argument"), ours);
    assert!(child.wait().is_ok());
}

#[cfg(windows)]
#[test]
fn user_path_reads_the_current_users_path() {
    // This host has a user `Path` only when the test account set one; either way the call
    // must not fail, and a present value is a non-empty `;`-joined list of directories.
    if let Some(path) = user_path() {
        let dirs: Vec<_> = std::env::split_paths(&path).collect();
        assert!(!dirs.is_empty(), "user PATH should hold at least one directory");
    }
}

#[cfg(windows)]
#[test]
fn registry_strings_expand_and_stay_terminator_free() {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_EXPAND_SZ, REG_SZ, RegCloseKey, RegCreateKeyExW,
        RegDeleteTreeW, RegSetValueExW,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct TestState {
        key: HKEY,
        name: String,
        variable: String,
        previous: Option<OsString>,
    }
    impl Drop for TestState {
        fn drop(&mut self) {
            // SAFETY: the key belongs to this test; Windows environment mutation is safe.
            unsafe {
                RegCloseKey(self.key);
                RegDeleteTreeW(HKEY_CURRENT_USER, wide(&self.name).as_ptr());
                match &self.previous {
                    Some(value) => std::env::set_var(&self.variable, value),
                    None => std::env::remove_var(&self.variable),
                }
            }
        }
    }
    let name = format!("Software\\io.github.pecnikas.openidea-gpui.registry-read-test-{}", std::process::id());
    let variable = format!("OPENIDEA_TEST_REGVAR_{}", std::process::id());
    let long = "x".repeat(600);
    let mut key: HKEY = std::ptr::null_mut();
    let opened = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide(&name).as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_READ | KEY_WRITE,
            std::ptr::null(),
            &mut key,
            std::ptr::null_mut(),
        )
    };
    assert_eq!(opened, ERROR_SUCCESS, "the test key must be creatable under HKCU\\Software");
    let _cleanup = TestState { key, name, previous: std::env::var_os(&variable), variable: variable.clone() };
    // SAFETY: Windows permits environment mutation. No other test uses this process-specific name.
    unsafe { std::env::set_var(&variable, &long) };
    let set = |value: &str, kind: u32, data: &[u16]| {
        // SAFETY: `key` is open for writing and `data` holds `data.len() * 2` bytes.
        assert_eq!(
            unsafe {
                RegSetValueExW(key, wide(value).as_ptr(), 0, kind, data.as_ptr() as *const _, (data.len() * 2) as u32)
            },
            ERROR_SUCCESS
        );
    };
    let read = |value: &str| read_registry_string(key, &wide(value));
    set("Plain", REG_SZ, &wide("plain"));
    set("Expand", REG_EXPAND_SZ, &wide(&format!("%{variable}%\\bin")));
    set("ExpandLong", REG_EXPAND_SZ, &wide(&format!("%{variable}%")));
    // Reproduce the reported interior terminator followed by a stale UTF-16 unit.
    set("TrailingGarbage", REG_SZ, &wide("C:\\Zed\\bin\0n"));
    set("ExpandTrailingGarbage", REG_EXPAND_SZ, &wide(&format!("%{variable}%\\bin\0n")));
    set("Empty", REG_SZ, &wide(""));
    let plain = read("Plain");
    let expand = read("Expand");
    let expand_long = read("ExpandLong");
    assert_eq!(plain.as_deref(), Some("plain"));
    assert_eq!(expand.as_deref(), Some(format!("{long}\\bin")).as_deref());
    // Longer than its unexpanded form: needs the re-read at the expanded size.
    assert_eq!(expand_long.as_deref(), Some(long.as_str()));
    assert_eq!(read("TrailingGarbage").as_deref(), Some("C:\\Zed\\bin"));
    assert_eq!(read("ExpandTrailingGarbage").as_deref(), Some(format!("{long}\\bin")).as_deref());
    assert_eq!(read("Empty").as_deref(), Some(""));
    assert_eq!(read("Missing"), None);
}

#[test]
fn append_path_entries_keeps_the_order_and_adds_what_is_missing() {
    let join = |dirs: &[&str]| std::env::join_paths(dirs).unwrap();
    assert_eq!(append_path_entries(&join(&["a", "b"]), &join(&["b", "c"])), join(&["a", "b", "c"]));
    assert_eq!(append_path_entries(OsStr::new(""), &join(&["c"])), join(&["c"]));
}

#[test]
fn shell_env_adds_only_what_the_process_lacks_and_the_overlay_wins() {
    set_shell_env(vec![("OPENIDEA_SHELL_ONLY_VAR".into(), "1".into()), ("PATH".into(), "/from/shell".into())]);
    let vars: Vec<_> = shell_env().collect();
    assert_eq!(vars, [(OsString::from("OPENIDEA_SHELL_ONLY_VAR"), OsString::from("1"))]);

    // The overlay (process-wide too, hence the same test).
    set_shell_env(vec![("OPENIDEA_OVERLAY_A".into(), "shell".into()), ("OPENIDEA_OVERLAY_B".into(), "b".into())]);
    set_env_overlay(vec![
        ("OPENIDEA_OVERLAY_A".into(), Some("project".into())),
        ("PATH".into(), Some("/reloaded".into())),
        ("HOME".into(), None),
    ]);
    let mut cmd = Command::new("true");
    cmd.env("PATH", "/custom");
    host_env(&mut cmd);
    let get = |k: &str| cmd.get_envs().find(|(n, _)| *n == k).map(|(_, v)| v.map(OsStr::to_owned));
    assert_eq!(get("OPENIDEA_OVERLAY_A"), Some(Some("project".into())));
    assert_eq!(get("PATH"), Some(Some("/custom".into())), "the call site's value wins");
    assert_eq!(get("HOME"), Some(None));
    let shell: Vec<_> = shell_env().map(|(k, _)| k).collect();
    assert_eq!(shell, [OsString::from("OPENIDEA_OVERLAY_B")]);
    // Every child gets what the login shell exports and the IDE process lacks (a Finder
    // launch: `GOPATH`, `JAVA_HOME`...), unless the call site sets it.
    assert_eq!(get("OPENIDEA_OVERLAY_B"), Some(Some("b".into())));
    let mut own = Command::new("true");
    own.env("OPENIDEA_OVERLAY_B", "call site");
    host_env(&mut own);
    let value = own.get_envs().find(|(n, _)| *n == "OPENIDEA_OVERLAY_B").and_then(|(_, v)| v);
    assert_eq!(value, Some(OsStr::new("call site")));
    assert_eq!(host_var_os("OPENIDEA_OVERLAY_B"), Some("b".into()));
    assert_eq!(host_var_os("PATH"), Some("/reloaded".into()));
    assert!(host_vars().all(|(k, _)| k != "HOME"));
    assert!(host_vars().any(|(k, v)| k == "OPENIDEA_OVERLAY_A" && v == "project"));
    assert_eq!(host_env_fixes().len(), env_overlay().len());
    set_env_overlay(Vec::new());
}

#[test]
fn a_child_inside_a_project_gets_its_xcode() {
    let root = std::path::Path::new("/openidea-test-process/xcode");
    let xcode = "/Applications/Xcode-beta.app/Contents/Developer";
    crate::project_env::set_developer_dir(root, Some(xcode.into()));
    let developer_dir =
        |cmd: &Command| cmd.get_envs().find(|(n, _)| *n == "DEVELOPER_DIR").and_then(|(_, v)| v.map(OsStr::to_owned));
    // xcodebuild, xcrun, a language server: a `Command` started in the project.
    let mut tool = Command::new("xcodebuild");
    prepare(tool.current_dir(root.join("App")));
    assert_eq!(developer_dir(&tool), Some(xcode.into()));
    // A terminal: a PTY applies the fixes itself.
    assert!(host_env_fixes_in(root).contains(&("DEVELOPER_DIR".into(), Some(xcode.into()))));
    let mut elsewhere = Command::new("xcodebuild");
    prepare(elsewhere.current_dir("/openidea-test-process/other"));
    assert_eq!(developer_dir(&elsewhere), None);
    crate::project_env::set_developer_dir(root, None);
    let mut tool = Command::new("xcodebuild");
    prepare(tool.current_dir(root));
    assert_eq!(developer_dir(&tool), None, "empty: the system default");
}

#[test]
fn a_child_inside_a_project_gets_its_environment() {
    let root = std::path::Path::new("/openidea-test-process/project");
    // Absolute on the platform: the search path drops relative entries.
    let devshell = if cfg!(windows) { r"C:\nix\store\x-devshell\bin" } else { "/nix/store/x-devshell/bin" };
    crate::project_env::set(
        root,
        vec![
            ("OPENIDEA_PROJECT_VAR".into(), Some("devshell".into())),
            ("PATH".into(), Some(devshell.into())),
            ("OPENIDEA_PROJECT_UNSET".into(), None),
        ],
    );
    let get = |cmd: &Command, k: &str| cmd.get_envs().find(|(n, _)| *n == k).map(|(_, v)| v.map(OsStr::to_owned));

    let mut inside = Command::new("true");
    inside.current_dir(root.join("src")).env("OPENIDEA_PROJECT_VAR", "call site");
    host_env(&mut inside);
    assert_eq!(get(&inside, "PATH"), Some(Some(devshell.into())));
    assert_eq!(get(&inside, "OPENIDEA_PROJECT_UNSET"), Some(None));
    assert_eq!(get(&inside, "OPENIDEA_PROJECT_VAR"), Some(Some("call site".into())), "the call site's value wins");

    let mut outside = Command::new("true");
    outside.current_dir("/openidea-test-process/other");
    host_env(&mut outside);
    assert_eq!(get(&outside, "OPENIDEA_PROJECT_VAR"), None);
    let mut no_dir = Command::new("true");
    host_env(&mut no_dir);
    assert_eq!(get(&no_dir, "OPENIDEA_PROJECT_VAR"), None);

    // Spawners that build the environment themselves (PTYs, runs) and `PATH` lookups.
    assert!(host_env_fixes_in(root).iter().any(|(k, v)| k == "OPENIDEA_PROJECT_VAR" && v.is_some()));
    assert!(host_vars_in(root).any(|(k, v)| k == "OPENIDEA_PROJECT_VAR" && v == "devshell"));
    assert_eq!(host_var_os_in(root, "OPENIDEA_PROJECT_VAR"), Some("devshell".into()));
    assert_eq!(host_var_os("OPENIDEA_PROJECT_VAR"), None);
    let search = crate::tool_path::search_path_in(root);
    assert_eq!(std::env::split_paths(&search).next(), Some(devshell.into()));
    crate::project_env::remove(root);
    assert!(host_vars_in(root).all(|(k, _)| k != "OPENIDEA_PROJECT_VAR"));
}

fn os_from_bytes(bytes: &[u8]) -> OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(bytes.to_vec())
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        OsString::from_wide(&bytes.iter().copied().map(u16::from).collect::<Vec<_>>())
    }
}

#[test]
fn spawnable_env_pairs_reject_empty_keys_equals_and_interior_nuls() {
    let ok_key = OsString::from("PATH");
    let ok_val = OsString::from("/bin");
    assert!(is_spawnable_env_pair(&ok_key, &ok_val));
    assert!(!is_spawnable_env_pair(OsStr::new(""), &ok_val));
    assert!(!is_spawnable_env_pair(OsStr::new("FOO=BAR"), &ok_val));
    // A REG_MULTI_SZ value's interior NUL would split the environment block,
    // leaving a fragment with no `=` (#6806). An empty name is also rejected.
    assert!(!is_spawnable_env_pair(&os_from_bytes(b""), &os_from_bytes(b"132786")));
    assert!(!is_spawnable_env_pair(&ok_key, &os_from_bytes(b"1788051509\x00132786")));
    assert!(!is_spawnable_env_pair(&os_from_bytes(b"132786\x00"), &ok_val));
    assert!(spawnable_host_vars().all(|(k, v)| is_spawnable_env_pair(&k, &v)));
    assert!(spawnable_host_vars().any(|(k, _)| k == "PATH" || k == "Path"));
}

#[test]
fn changes_apply_in_order() {
    let vars = apply_changes(
        env(&[("A", "1"), ("B", "2")]),
        &[("A".into(), Some("3".into())), ("B".into(), None), ("C".into(), Some("4".into())), ("D".into(), None)],
    );
    assert_eq!(vars, env(&[("A", "3"), ("C", "4")]));
}

fn env(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
    pairs.iter().map(|(k, v)| (OsString::from(k), OsString::from(v))).collect()
}

fn fixes(pairs: &[(&str, &str)]) -> Vec<(String, Option<String>)> {
    appimage_env_fixes(&env(pairs))
        .into_iter()
        .map(|(k, v)| (k.into_string().unwrap(), v.map(|v| v.into_string().unwrap())))
        .collect()
}

fn fix(name: &str, value: Option<&str>) -> (String, Option<String>) {
    (name.to_owned(), value.map(str::to_owned))
}

#[test]
fn appimage_entries_are_dropped_and_host_entries_kept() {
    let got = fixes(&[
        ("APPDIR", "/tmp/.mount_OpenIDabc"),
        (
            "LD_LIBRARY_PATH",
            "/tmp/.mount_OpenIDabc/usr/lib/:/tmp/.mount_OpenIDabc/usr/lib/x86_64-linux-gnu/:/opt/cuda/lib64:/usr/local/lib",
        ),
        ("PATH", "/tmp/.mount_OpenIDabc/usr/bin/:/tmp/.mount_OpenIDabc/usr/sbin/:/usr/local/bin:/usr/bin"),
        ("XDG_DATA_DIRS", "/tmp/.mount_OpenIDabc/usr/share:/usr/share:/usr/local/share:/usr/share"),
        ("HOME", "/home/me"),
        ("JAVA_HOME", "/opt/jdk"),
    ]);
    assert_eq!(
        got,
        [
            fix("APPDIR", None),
            fix("LD_LIBRARY_PATH", Some("/opt/cuda/lib64:/usr/local/lib")),
            fix("PATH", Some("/usr/local/bin:/usr/bin")),
            fix("XDG_DATA_DIRS", Some("/usr/share:/usr/local/share:/usr/share")),
        ]
    );
}

#[test]
fn entries_of_a_previous_updates_mount_are_dropped() {
    // An in-app update restart inherits the old mount's entries: a child's curl
    // must not load the old image's libraries (they can still be mounted).
    let got = fixes(&[
        ("APPDIR", "/tmp/.mount_OpenIDjIlFFA"),
        ("LD_LIBRARY_PATH", "/tmp/.mount_OpenIDjIlFFA/usr/lib/:/tmp/.mount_OpenIDdaNGfM/usr/lib/:/usr/local/lib"),
        ("PATH", "/tmp/.mount_OpenIDjIlFFA/usr/bin/:/tmp/.mount_OpenIDdaNGfM/usr/bin/:/usr/bin"),
        ("GIO_MODULE_DIR", "/tmp/.mount_OpenIDdaNGfM/usr/lib/gio/modules"),
    ]);
    assert_eq!(
        got,
        [
            fix("APPDIR", None),
            fix("LD_LIBRARY_PATH", Some("/usr/local/lib")),
            fix("PATH", Some("/usr/bin")),
            fix("GIO_MODULE_DIR", None),
        ]
    );
}

#[test]
fn variables_left_empty_are_removed() {
    // AppRun prepends to an unset variable, leaving a trailing `:`; hooks set single paths.
    let got = fixes(&[
        ("APPIMAGE", "/opt/openidea/OpenIDEA.AppImage"),
        ("APPDIR", "/tmp/.mount_x/"),
        ("ARGV0", "/opt/openidea/OpenIDEA.AppImage"),
        ("OWD", "/home/me"),
        ("LD_LIBRARY_PATH", "/tmp/.mount_x/usr/lib/:/tmp/.mount_x/lib/:"),
        ("GIO_MODULE_DIR", "/tmp/.mount_x/usr/lib/gio/modules"),
        ("GTK_DATA_PREFIX", "/tmp/.mount_x"),
        ("GDK_PIXBUF_MODULE_FILE", "/tmp/.mount_x/usr/lib/gdk-pixbuf-2.0/2.10.0/loaders.cache"),
        ("GST_PLUGIN_SYSTEM_PATH_1_0", "/tmp/.mount_x/usr/lib/gstreamer-1.0"),
        ("GTK_THEME", ""),
    ]);
    let names: Vec<_> = got.iter().filter(|(_, v)| v.is_none()).map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        names,
        [
            "APPIMAGE",
            "APPDIR",
            "ARGV0",
            "OWD",
            "LD_LIBRARY_PATH",
            "GIO_MODULE_DIR",
            "GTK_DATA_PREFIX",
            "GDK_PIXBUF_MODULE_FILE",
            "GST_PLUGIN_SYSTEM_PATH_1_0",
            "GTK_THEME",
        ]
    );
    assert_eq!(names.len(), got.len());
}

#[test]
fn a_saved_original_value_wins() {
    let got = fixes(&[
        ("APPDIR", "/tmp/.mount_x"),
        ("LD_LIBRARY_PATH", "/tmp/.mount_x/usr/lib:/opt/lib"),
        ("LD_LIBRARY_PATH_ORIG", "/opt/lib:/home/me/lib"),
        ("PYTHONHOME", "/tmp/.mount_x/usr"),
        ("PYTHONHOME_ORIG", ""),
    ]);
    assert_eq!(
        got,
        [fix("APPDIR", None), fix("LD_LIBRARY_PATH", Some("/opt/lib:/home/me/lib")), fix("PYTHONHOME", None)]
    );
}

#[test]
fn outside_an_appimage_nothing_changes() {
    let plain = [("LD_LIBRARY_PATH", "/opt/lib:"), ("PATH", "/usr/bin"), ("GTK_THEME", "")];
    assert!(fixes(&plain).is_empty());
    assert!(fixes(&[("APPDIR", ""), ("PATH", "/usr/bin")]).is_empty());
    assert!(fixes(&[("APPDIR", "/"), ("PATH", "/usr/bin")]).is_empty());
}

fn os(vars: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
    vars.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect()
}

fn list(dirs: &[&str]) -> OsString {
    std::env::join_paths(dirs).unwrap()
}

#[test]
fn registry_path_changes_keep_what_the_ide_added_to_path() {
    // The IDE put `tools` first at startup; meanwhile an installer appended `node`
    // and an uninstaller removed `old`.
    let process = list(&["tools", "sys", "old", "user"]);
    let rebased = rebase_path_list(&process, &list(&["sys", "old", "user"]), &list(&["sys", "user", "node"]));
    assert_eq!(rebased, list(&["tools", "sys", "user", "node"]));
    // Nothing to add when the entry is already there (a trailing separator aside).
    let sep = std::path::MAIN_SEPARATOR.to_string();
    let rebased = rebase_path_list(&list(&["sys", "node"]), &list(&["sys"]), &list(&["sys", &format!("node{sep}")]));
    assert_eq!(rebased, list(&["sys", "node"]));
}

#[test]
fn registry_changes_are_new_changed_and_removed_variables() {
    let old = os(&[("KEEP", "1"), ("CHANGED", "a"), ("GONE", "x"), ("OVERRIDDEN", "y"), ("PATH", "sys")]);
    let fresh = os(&[("KEEP", "1"), ("CHANGED", "b"), ("NEW", "n"), ("PATH", "sys")]);
    // The IDE was launched with `OVERRIDDEN` set otherwise: that value stays.
    let process = |k: &OsStr| match k.to_str()?.to_ascii_uppercase().as_str() {
        "KEEP" => Some("1".into()),
        "CHANGED" => Some("a".into()),
        "GONE" => Some("x".into()),
        "OVERRIDDEN" => Some("launcher".into()),
        "PATH" => Some(list(&["tools", "sys"])),
        _ => None,
    };
    let got = registry_diff(&process, &old, &fresh);
    let want: Vec<(OsString, Option<OsString>)> =
        vec![("CHANGED".into(), Some("b".into())), ("NEW".into(), Some("n".into())), ("GONE".into(), None)];
    assert_eq!(got, want);
    assert!(registry_diff(&process, &old, &old).is_empty());
    // A `Path` change reaches the process `PATH` (another case of the same variable).
    let got = registry_diff(&process, &os(&[("Path", "sys")]), &os(&[("Path", "sys;node")]));
    if cfg!(windows) {
        assert_eq!(got, vec![("Path".into(), Some(list(&["tools", "sys", "node"])))]);
    }
}

#[test]
fn changes_match_variable_names_as_the_platform_does() {
    let vars = os(&[("Path", "a")]);
    let got = apply_changes(vars, &[("PATH".into(), Some("b".into()))]);
    if cfg!(windows) {
        assert_eq!(got, os(&[("Path", "b")]));
    } else {
        assert_eq!(got, os(&[("Path", "a"), ("PATH", "b")]));
    }
}

/// A variable set in `HKCU\Environment` after startup (as an installer or the System
/// Properties dialog does) reaches the next child without a restart.
#[cfg(windows)]
#[test]
fn a_user_variable_set_after_startup_reaches_new_children() {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }
    struct Cleanup(Vec<u16>);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            // SAFETY: NUL-terminated names of a value this test created.
            unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide("Environment").as_ptr(), self.0.as_ptr()) };
        }
    }

    record_startup_registry_env();
    let name = format!("OPENIDEA_REGISTRY_ENV_TEST_{}", std::process::id());
    let value = wide("installed");
    let wide_name = wide(&name);
    // SAFETY: NUL-terminated names; the data is `value`'s bytes, NUL included.
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            wide("Environment").as_ptr(),
            wide_name.as_ptr(),
            REG_SZ,
            value.as_ptr().cast(),
            (value.len() * 2) as u32,
        )
    };
    assert_eq!(status, ERROR_SUCCESS);
    let cleanup = Cleanup(wide_name);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let seen = loop {
        let seen = host_var_os(&name);
        if seen.is_some() || std::time::Instant::now() >= deadline {
            break seen;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(seen.as_deref(), Some(OsStr::new("installed")));
    assert!(spawnable_host_vars().any(|(k, v)| k == name.as_str() && v == "installed"));
    drop(cleanup);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while host_var_os(&name).is_some() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(host_var_os(&name), None, "a removed variable is gone again");
}

#[test]
fn host_env_keeps_what_the_call_site_set() {
    let mut cmd = Command::new("true");
    cmd.env("PATH", "/custom");
    prepare(&mut cmd);
    assert_eq!(cmd.get_envs().find(|(k, _)| *k == "PATH").and_then(|(_, v)| v), Some(OsStr::new("/custom")));
}

#[test]
fn unix_uses_the_name_as_is() {
    assert_eq!(executable_names("kotlinc", false, Some(".BAT")), ["kotlinc"]);
}

#[test]
fn windows_appends_pathext_extensions() {
    assert_eq!(executable_names("kotlinc", true, None), ["kotlinc.com", "kotlinc.exe", "kotlinc.bat", "kotlinc.cmd"]);
    assert_eq!(executable_names("npx", true, Some(".EXE;.CMD;;")), ["npx.exe", "npx.cmd"]);
    assert_eq!(executable_names("npx", true, Some("  ")), executable_names("npx", true, None));
    // Already has an executable extension (any case): only that file.
    assert_eq!(executable_names("rustc.EXE", true, None), ["rustc.EXE"]);
    assert_eq!(executable_names("gradlew.bat", true, None), ["gradlew.bat"]);
    assert_eq!(wrapper_file("gradlew", true), "gradlew.bat");
    assert_eq!(wrapper_file("mvnw", true), "mvnw.cmd");
    assert_eq!(wrapper_file("gradlew", false), "gradlew");
    assert_eq!(wrapper_file("mvnw", false), "mvnw");
    assert_eq!(wrapper_file("make", true), "make");
    // A dot that is not an executable extension (`clang++`, `python3.12`).
    assert_eq!(executable_names("python3.12", true, Some(".EXE")), ["python3.12.exe"]);
}

#[test]
fn finds_batch_files_and_skips_extensionless_scripts_on_windows() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    // `node_modules/.bin` style: a POSIX script next to its `.cmd` shim.
    std::fs::write(a.join("tsx"), "#!/bin/sh\n").unwrap();
    std::fs::write(b.join("tsx.cmd"), "@echo off\n").unwrap();
    std::fs::write(b.join("kotlinc.bat"), "@echo off\n").unwrap();
    let search = std::env::join_paths([&a, &b]).unwrap();
    assert_eq!(find_executable_in("tsx", &search, true, None), Some(b.join("tsx.cmd")));
    assert_eq!(find_executable_in("kotlinc", &search, true, None), Some(b.join("kotlinc.bat")));
    assert_eq!(find_executable_in("tsx", &search, false, None), Some(a.join("tsx")));
    assert_eq!(find_executable_in("kotlinc", &search, false, None), None);
    assert_eq!(find_executable_in("nope", &search, true, None), None);
}

#[test]
fn find_executable_finds_bare_names_on_the_given_path() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    std::fs::write(a.join("agent"), "#!/bin/sh\n").unwrap();
    std::fs::write(b.join("agent.cmd"), "@echo off\n").unwrap();
    let search = std::env::join_paths([&a, &b]).unwrap();
    if cfg!(windows) {
        // The `.cmd` shim wins over a POSIX script `Command` can't start.
        assert_eq!(find_executable("agent", &search), Some(b.join("agent.cmd")));
    } else {
        assert_eq!(find_executable("agent", &search), Some(a.join("agent")));
    }
    assert_eq!(find_executable("nope", &search), None);
}

#[cfg(unix)]
#[test]
fn only_what_a_process_started_counts_as_started_by_it() {
    let me = std::process::id();
    assert!(started_by(me, &[me]));
    // The shell stays and its child names itself; the second one's parent is gone at once.
    let mut shell = Command::new("sh")
        .args(["-c", "sleep 30 & echo $!; wait"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(shell.stdout.take().unwrap()), &mut line).unwrap();
    let grandchild: u32 = line.trim().parse().unwrap();
    let out = Command::new("sh").args(["-c", "sleep 30 >/dev/null 2>&1 & echo $!"]).output().unwrap();
    let orphan: u32 = String::from_utf8(out.stdout).unwrap().trim().parse().unwrap();

    let found = [
        started_by(shell.id(), &[me]),
        started_by(grandchild, &[me]),
        started_by(grandchild, &[1_000_000_000, shell.id()]),
        started_by(shell.id(), &[grandchild]),
        started_by(me, &[shell.id()]),
        started_by(orphan, &[me]),
        started_by(grandchild, &[]),
    ];
    for pid in [grandchild, orphan] {
        // SAFETY: ends the processes this test started.
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    }
    shell.wait().unwrap();
    assert_eq!(found, [true, true, true, false, false, false, false]);
    assert!(!started_by(i32::MAX as u32, &[me, i32::MAX as u32]), "no process has this id");
}

#[cfg(unix)]
#[test]
fn process_tree_lists_the_child_of_a_shell() {
    let mut cmd = Command::new("sh");
    own_group(&mut cmd).args(["-c", "sleep 5 & wait"]);
    let mut child = cmd.spawn().unwrap();
    let sh_pid = child.id() as i32;
    // The shell forks `sleep` after it starts, so the tree grows a moment later.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut tree = process_tree(sh_pid);
    while tree.len() < 2 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        tree = process_tree(sh_pid);
    }
    kill_tree(&mut child);
    assert_eq!(tree[0], sh_pid, "the pid itself comes first");
    assert!(tree.len() >= 2 && tree[1..].iter().all(|p| *p != sh_pid), "the shell's child follows: {tree:?}");
}
