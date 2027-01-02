#![allow(dead_code)]

use gpui_kit::{
    AppContext as _, Bounds, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, TestAppContext,
    VisualTestContext, WindowOptions,
};
use ide_gpui::backend::{Backend, Dirs};
use ide_gpui::shell::workspace::Workspace;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub mod dap;
pub mod gh;
pub mod with_plugins;

pub const UNDO: &str = if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" };
pub const SELECT_ALL: &str = if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" };
pub const GO_TO_DECLARATION: &str = if cfg!(target_os = "macos") { "cmd-b" } else { "ctrl-b" };

/// The manifest of a program the debugger stops in. Its own profile wins over `CARGO_PROFILE_DEV_DEBUG=0` and
/// `CARGO_PROFILE_DEV_STRIP` in the environment of the tests, which save disk and would leave it without debug info.
pub fn debuggable_manifest(name: &str) -> String {
    format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [profile.dev.package.{name}]\ndebug = true\nstrip = false\n"
    )
}

pub struct Rig {
    pub dir: tempfile::TempDir,
    pub ws: Entity<Workspace>,
    pub cx: VisualTestContext,
}

impl Rig {
    pub fn project(&self) -> PathBuf {
        self.dir.path().join("project")
    }

    pub fn until(&mut self, what: &str, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
        let end = Instant::now() + Duration::from_secs(120);
        while !done(&mut self.cx) {
            if Instant::now() >= end {
                let log = self.ws.read_with(&self.cx, |w, cx| {
                    w.overlay().read(cx).log().iter().map(|e| e.text.clone()).collect::<Vec<_>>()
                });
                let window = covered(&mut self.cx, &self.ws);
                panic!("timed out waiting for {what}; the IDE said {log:?}; {window}");
            }
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// `until` with the test clock running as fast as the wall clock, so the timers of retrying code (`when_synced`)
    /// fire as they would in the app, and no sooner than the host can answer.
    pub fn until_clocked(&mut self, what: &str, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
        let mut last = Instant::now();
        self.until(what, |cx| {
            let now = Instant::now();
            cx.executor().advance_clock((now - last).min(Duration::from_millis(50)));
            last = now;
            done(cx)
        });
    }

    /// Runs the host and the test clock for `span` of wall time, to see that something does not happen.
    pub fn settle(&mut self, span: Duration) {
        let end = Instant::now() + span;
        self.until_clocked("the settle time", |_| Instant::now() >= end);
    }

    pub fn trust(&mut self) {
        self.cx.update(|_, cx| self.ws.update(cx, |w, cx| w.trust_project(cx)));
        let ws = self.ws.clone();
        self.until("trust", |cx| ws.read_with(cx, |w, _| w.project().is_some_and(|p| p.trusted)));
    }
}

/// The state of the window that decides whether a click arrives.
pub fn covered(cx: &mut VisualTestContext, ws: &Entity<Workspace>) -> String {
    let over = cx.update(|window, cx| ws.update(cx, |w, cx| w.covered_by(window, cx)));
    cx.update(|window, _| {
        format!("over the window: {over:?}, active {}, {:?}", window.is_window_active(), window.viewport_size())
    })
}

/// Where `selector` is once two frames in a row agree: a list that follows its end, for one, is laid out in one frame
/// and scrolled in the next, and a click at the first place misses.
pub fn settled(cx: &mut VisualTestContext, selector: &'static str) -> Option<Bounds<Pixels>> {
    let mut last = None;
    for frame in 0..20 {
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let now = cx.debug_bounds(selector);
        if frame > 0 && now == last {
            break;
        }
        last = now;
    }
    last
}

/// Presses `button` on `selector` and releases it where the element is by then: what is laid out again while it is
/// pressed can move from under the pointer, and that is no click. The output of a failed test shows the places.
pub fn press(
    cx: &mut VisualTestContext,
    selector: &'static str,
    button: MouseButton,
    modifiers: Modifiers,
    click_count: usize,
) {
    let place = settled(cx, selector).unwrap_or_else(|| panic!("{selector} is not on screen"));
    let position = place.center();
    cx.simulate_event(MouseDownEvent { position, button, modifiers, click_count, first_mouse: false });
    let now = cx.debug_bounds(selector);
    println!("{button:?} {click_count} on {selector} at {place:?}, then {now:?}");
    let position = now.map_or(position, |b| b.center());
    cx.simulate_event(MouseUpEvent { position, button, modifiers, click_count });
}

pub fn rig(cx: &mut TestAppContext) -> Rig {
    rig_with(cx, &[])
}

pub fn rig_with(cx: &mut TestAppContext, files: &[(&str, &[u8])]) -> Rig {
    rig_in(cx, files, false)
}

/// A rig whose `.fk` files are served by `fake_ls.py` (a stdio language server); the project is trusted.
/// Everything the server is asked goes to the returned log file.
pub fn rig_fake(cx: &mut TestAppContext, files: &[(&str, &[u8])]) -> (Rig, PathBuf) {
    rig_fake_with(cx, files, |_| {})
}

/// A trusted project whose Java server is the fake one, named java-analyzer, with `env` in its environment.
pub fn rig_java(cx: &mut TestAppContext, files: &[(&str, &[u8])], env: &str) -> (Rig, std::path::PathBuf) {
    rig_fake_with(cx, files, |project| {
        let languages = project.parent().unwrap().join("config/languages");
        let fake = std::fs::read_to_string(languages.join("fake.toml")).unwrap();
        let java = fake.replace("id = \"fake\"", "id = \"java\"").replace("[\"fk\"]", "[\"java\"]");
        let java = java.replace("name = \"fake-ls\"", "name = \"java-analyzer\"");
        let java = java.replace("FAKE_LS_LOG", &format!("{env}, FAKE_LS_LOG"));
        std::fs::write(languages.join("java.toml"), java).unwrap();
    })
}

/// `rig_fake` with `prepare` run on the project folder once the files are written, before the project opens.
pub fn rig_fake_with(
    cx: &mut TestAppContext,
    files: &[(&str, &[u8])],
    prepare: impl FnOnce(&std::path::Path),
) -> (Rig, PathBuf) {
    let mut rig = rig_prepared(cx, files, true, prepare);
    rig.trust();
    let log = rig.dir.path().join("fake_ls.log");
    (rig, log)
}

/// For `rig_fake_with`: `.py` files are served by `fake_ls.py` too.
pub fn fake_python(project: &std::path::Path) {
    let script = toml_str(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/common/fake_ls.py"));
    std::fs::write(
        project.parent().unwrap().join("config/languages/python.toml"),
        format!(
            "id = \"python\"\nname = \"Python\"\nextensions = [\"py\"]\ntree-sitter = \"python\"\n\n[[language-servers]]\nname = \"fake-py\"\ncommand = \"python3\"\nargs = [{script}]\n"
        ),
    )
    .unwrap();
}

impl Rig {
    pub fn asked(&self, method: &str) -> usize {
        asked_in(&self.dir.path().join("fake_ls.log"), method)
    }
}

pub fn asked_in(log: &std::path::Path, method: &str) -> usize {
    let log = std::fs::read_to_string(log).unwrap_or_default();
    log.lines().filter(|l| l.split(' ').next() == Some(method)).count()
}

fn rig_in(cx: &mut TestAppContext, files: &[(&str, &[u8])], fake: bool) -> Rig {
    rig_prepared(cx, files, fake, |_| {})
}

pub fn rig_prepared(
    cx: &mut TestAppContext,
    files: &[(&str, &[u8])],
    fake: bool,
    prepare: impl FnOnce(&std::path::Path),
) -> Rig {
    rig_opened(cx, files, fake, true, prepare)
}

/// A rig whose project nobody decided about yet: opening it asks whether to trust it.
pub fn rig_undecided(cx: &mut TestAppContext, files: &[(&str, &[u8])]) -> Rig {
    rig_opened(cx, files, false, false, |_| {})
}

/// `decided`: the project is recorded as restricted before it opens, so no trust question covers the window.
pub fn rig_opened(
    cx: &mut TestAppContext,
    files: &[(&str, &[u8])],
    fake: bool,
    decided: bool,
    prepare: impl FnOnce(&std::path::Path),
) -> Rig {
    #[cfg(unix)]
    ide_core::process::restore_interrupts();
    keep_git_line_endings();
    ignore_users_git_config();
    nobody_signed_in();
    stand_in_for_adb();
    stand_in_for_the_agent_registry();
    cx.executor().allow_parking();
    // Not under a `.tmpXYZ` folder: yaml-language-server's file globs skip dot segments.
    let dir = tempfile::Builder::new().prefix("gpui-test-").tempdir_in(temp_dir()).unwrap();
    if fake {
        let languages = dir.path().join("config/languages");
        std::fs::create_dir_all(&languages).unwrap();
        let script = toml_str(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/common/fake_ls.py"));
        let log = toml_str(dir.path().join("fake_ls.log").display().to_string());
        std::fs::write(
            languages.join("fake.toml"),
            format!(
                "id = \"fake\"\nname = \"Fake\"\nextensions = [\"fk\"]\n\n[[language-servers]]\nname = \"fake-ls\"\ncommand = \"python3\"\nargs = [{script}]\nenv = {{ FAKE_LS_LOG = {log} }}\n"
            ),
        )
        .unwrap();
        std::fs::write(
            languages.join("fakets.toml"),
            format!(
                "id = \"fakets\"\nname = \"Fake TS\"\nextensions = [\"fkt\"]\n\n[[language-servers]]\nname = \"fake-ts\"\ncommand = \"python3\"\nargs = [{script}]\ntsserver-project = true\nenv = {{ FAKE_LS_LOG = {log}, FAKE_LS_TSSERVER = \"1\" }}\n"
            ),
        )
        .unwrap();
    }
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    for (name, bytes) in files {
        std::fs::create_dir_all(project.join(name).parent().unwrap()).unwrap();
        std::fs::write(project.join(name), bytes).unwrap();
    }
    prepare(&project);
    let base = dir.path().to_path_buf();
    no_schemas(&Dirs::under(&base).data);
    if decided {
        ide_gpui::shell::entry::trust::record_restricted(&Dirs::under(&base).data, &project);
    }
    let start = project.clone();
    let (handle, ws) = cx.update(|cx| {
        // A test may open several rigs in its one app: a key bound twice would count twice.
        cx.clear_key_bindings();
        gpui_kit::init(cx);
        Backend::init(cx, Dirs::under(&base)).unwrap();
        // Never the developer's own ~/.ideavimrc.
        ide_gpui::edit::vim::set_rc_home(base.join("home"), cx);
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(Some(start), window, cx))
        })
        .unwrap()
    });
    dismiss_slow_sync(&ws, cx);
    let mut rig = Rig { dir, ws, cx: VisualTestContext::from_window(handle, cx) };
    let ws = rig.ws.clone();
    rig.until("the project", |cx| ws.read_with(cx, |w, _| w.project().is_some()));
    rig
}

/// The schemas a JSON, YAML or TOML file is matched with, as an app with its folders under `data` has kept them from
/// before: SchemaStore's list without an entry, and the schemas the language definitions name without a rule. The
/// tests need none, and theirs would depend on a server.
pub fn no_schemas(data: &Path) {
    const CATALOG: &str = "https://www.schemastore.org/api/json/catalog.json";
    const DEFINITIONS: [&str; 3] = [
        include_str!("../../../../languages/json.toml"),
        include_str!("../../../../languages/jsonc.toml"),
        include_str!("../../../../languages/yaml.toml"),
    ];
    let cache = data.join("cache/json-schemas");
    std::fs::create_dir_all(&cache).unwrap();
    let keep = |url: &str, text: &str| std::fs::write(ide_host::formats::copy_of(&cache, url), text).unwrap();
    keep(CATALOG, r#"{ "schemas": [] }"#);
    let quoted = DEFINITIONS.iter().flat_map(|text| text.split('"'));
    quoted.filter(|word| word.starts_with("https://")).for_each(|url| keep(url, "{}"));
}

/// Failing stand-ins first on `PATH` for the programs that act in somebody's name and on their bill: the agents and
/// the clients of GitHub and GitLab of whoever runs the tests, signed in as they are. Once per process; a test with a
/// program of its own under one of these names calls this first and then puts its own folder before it.
pub fn nobody_signed_in() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
        std::fs::create_dir_all(root).unwrap();
        let dir = root.join("no-accounts");
        if !dir.is_dir() {
            let build = tempfile::Builder::new().prefix("no-accounts-build-").tempdir_in(root).unwrap().keep();
            for name in ["claude", "codex", "copilot", "dsh", "gemini", "gh", "glab"] {
                let script = build.join(name);
                std::fs::write(&script, "#!/usr/bin/env python3\nimport sys\n\nsys.exit('not signed in')\n").unwrap();
                make_executable(&script);
                python_program(&script, &build, name);
            }
            // Another test process may have put it there first.
            if std::fs::rename(&build, &dir).is_err() {
                std::fs::remove_dir_all(&build).ok();
                assert!(dir.is_dir(), "the stand-ins were not moved to {}", dir.display());
            }
        }
        let path = std::env::var_os("PATH").unwrap_or_default();
        // On Windows cargo and nextest add a folder of `target/` per native library. Together they are longer than the
        // 8,191 characters that cmd reads, and a script started through it, such as npm's, finds no program.
        let target = root.parent().unwrap();
        let inherited = std::env::split_paths(&path).filter(|dir| !cfg!(windows) || !dir.starts_with(target));
        let path = std::env::join_paths(std::iter::once(dir).chain(inherited)).unwrap();
        // SAFETY: before the first window of the process opens and any program is looked up.
        unsafe { std::env::set_var("PATH", path) };
    });
}

/// For a test that presses everything there is, Install and Sign In with it: no server is reached from this process or
/// from what it starts. Before the first window.
pub fn no_network() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: before the first window of the process opens and any program is started.
        unsafe {
            // It would name the real one past the stand-in.
            std::env::remove_var("OPENIDEA_GH");
            for name in ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"] {
                // Nothing listens on the discard port.
                std::env::set_var(name, "http://127.0.0.1:9");
                std::env::set_var(name.to_lowercase(), "http://127.0.0.1:9");
            }
            std::env::set_var("NO_PROXY", "localhost,127.0.0.1,::1");
            std::env::set_var("no_proxy", "localhost,127.0.0.1,::1");
        }
    });
}

/// An index of the ACP Registry that offers no agents.
pub const AGENT_REGISTRY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/acp-registry.json");

/// The page with the agents reads the ACP Registry when it opens: a server that can be down, and whose list changes.
/// Once per process, as a test may set an index of its own.
fn stand_in_for_the_agent_registry() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| ide_agent::registry::use_local_index(Some(AGENT_REGISTRY.into())));
}

/// The Logcat panel asks `adb devices` when it first renders, which starts the machine's adb server: a process that
/// outlives the test and holds the pipe of whoever runs it. Unless a test chose its own, `OPENIDEA_ADB` is a copy of
/// the fake alone in a folder of its own: no devices, and nothing is written into the source tree. The folder is one
/// per version of the fake under Cargo's temporary folder, shared by the test processes (built aside, then renamed).
fn stand_in_for_adb() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if std::env::var_os("OPENIDEA_ADB").is_some() {
            return;
        }
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/adb/fake-adb");
        let hash = fnv(&std::fs::read(&source).unwrap());
        // Cargo makes the folder when it builds the tests; a CI job that runs downloaded test binaries has none.
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
        // Cargo makes it when it builds; the binary may run on another machine (e2e.yml).
        std::fs::create_dir_all(root).unwrap();
        let dir = root.join(format!("no-adb-{hash:016x}"));
        if !dir.is_dir() {
            let build = tempfile::Builder::new().prefix("no-adb-build-").tempdir_in(root).unwrap().keep();
            std::fs::copy(&source, build.join("fake-adb")).unwrap();
            python_program(&build.join("fake-adb"), &build, "fake-adb");
            // Another test process may have put it there first.
            if std::fs::rename(&build, &dir).is_err() {
                let _ = std::fs::remove_dir_all(&build);
                assert!(dir.is_dir(), "the stand-in for adb was not moved to {}", dir.display());
            }
        }
        let script = dir.join("fake-adb");
        let adb = if cfg!(unix) { script } else { dir.join("fake-adb.exe") };
        // SAFETY: before the first window of the process opens and any adb lookup.
        unsafe { std::env::set_var("OPENIDEA_ADB", adb) };
    });
}

/// The other tests can use up the machine's inotify instances. The balloon that says so covers part of the window,
/// and with the clock standing still it would stay: it goes as soon as it shows and keeps its log entry.
pub fn dismiss_slow_sync(ws: &Entity<Workspace>, cx: &mut TestAppContext) {
    let overlay = ws.read_with(cx, |w, _| w.overlay().clone());
    cx.update(|cx| {
        cx.observe(&overlay, |overlay, cx| {
            let slow =
                |text: &str| text.starts_with("External file changes sync may be slow") && text.contains("inotify");
            overlay.update(cx, |o, cx| {
                let ids: Vec<_> = o.balloons().iter().filter(|b| slow(&b.text)).map(|b| b.id).collect();
                ids.into_iter().for_each(|id| o.dismiss_balloon(id, cx));
            });
        })
        .detach();
    });
}

/// Runs git in `dir`, as a user would in a terminal next to the IDE, and returns its output; panics if it fails.
pub fn git_cli(dir: &Path, args: &[&str]) -> String {
    git_cli_env(dir, args, &[])
}

/// `git_cli` with `env` set for the command.
pub fn git_cli_env(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> String {
    let out = git_output(dir, args, env);
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Runs a merge, rebase or the like that has to stop at conflicts.
pub fn git_conflict(dir: &Path, args: &[&str]) {
    let out = git_output(dir, args, &[]);
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(!out.status.success() && said.contains("CONFLICT"), "git {args:?} did not stop at a conflict: {said}");
}

/// The IDE writes the stat data its status refreshed back to the index, as `git status` does, and holds
/// `index.lock` meanwhile. git refuses to start then; the commands run here take the lock before they change
/// anything, so the command runs again once the lock is gone. The IDE holds it for moments: a lock held longer
/// than the IDE's own index writes wait for it (2 s) is an error like any other, and a wait is reported with its
/// length.
fn git_output(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
    let (start, mut retried) = (Instant::now(), false);
    loop {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("LC_ALL", "C")
            .envs(env.iter().copied())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        let locked = stderr.lines().next().is_some_and(|line| {
            line.starts_with("fatal: Unable to create '") && line.ends_with("index.lock': File exists.")
        });
        let waited = start.elapsed();
        if out.status.success() || !locked || waited >= Duration::from_secs(2) {
            if retried {
                eprintln!("git {args:?} waited {waited:?} for the index lock");
            }
            return out;
        }
        retried = true;
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Git, the backend's included, checks files out with the line endings they were committed with. Git for Windows turns
/// `core.autocrlf` on in its system configuration, so the LF the tests commit would come back as CRLF.
pub fn keep_git_line_endings() {
    #[cfg(windows)]
    add_git_config("core.autocrlf", "false");
}

/// The git of the tests and the backend reads no user's `~/.gitconfig`: signing turned on there needs a key, and
/// changes what the signing settings show. A `GIT_CONFIG_GLOBAL` given to the test run is kept.
pub fn ignore_users_git_config() {
    #[cfg(unix)]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            if std::env::var_os("GIT_CONFIG_GLOBAL").is_none() {
                // SAFETY: set once, before this process starts its first git.
                unsafe { std::env::set_var("GIT_CONFIG_GLOBAL", "/dev/null") };
            }
        });
    }
}

/// Adds `key = value` to the configuration of every git this process starts (`GIT_CONFIG_COUNT` and its pairs),
/// after the entries already there, so a test's own entries (`protocol.file.allow`) stay. A key already there is kept.
pub fn add_git_config(key: &str, value: &str) {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let count: usize = std::env::var("GIT_CONFIG_COUNT").ok().and_then(|c| c.parse().ok()).unwrap_or(0);
    if (0..count).any(|i| std::env::var(format!("GIT_CONFIG_KEY_{i}")).is_ok_and(|k| k.eq_ignore_ascii_case(key))) {
        return;
    }
    // SAFETY: entries are only added, under the lock, and the count last: a git started meanwhile reads complete pairs.
    unsafe {
        std::env::set_var(format!("GIT_CONFIG_KEY_{count}"), key);
        std::env::set_var(format!("GIT_CONFIG_VALUE_{count}"), value);
        std::env::set_var("GIT_CONFIG_COUNT", (count + 1).to_string());
    }
}

/// The folder for the tests' projects. On Windows the long form of `%TEMP%`, which can hold 8.3 short names
/// (`RUNNER~1`): the IDE spells a project with long names, so paths the tests build from it match the IDE's.
pub fn temp_dir() -> PathBuf {
    let temp = std::env::temp_dir();
    if cfg!(windows) { dunce::canonicalize(&temp).unwrap_or(temp) } else { temp }
}

/// The shell a test types into: a POSIX `sh`, on Windows the PowerShell the host starts by default.
pub fn test_shell() -> Option<String> {
    (!cfg!(windows)).then(|| "/bin/sh".to_owned())
}

/// `text` as a TOML string, quoted and escaped: Windows paths hold backslashes.
pub fn toml_str(text: impl Into<String>) -> String {
    toml::Value::String(text.into()).to_string()
}

/// Links the directory `link` to `target`: a symlink, on Windows a junction (which needs no privilege).
pub fn dir_link(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let output = std::process::Command::new("cmd")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(link.to_string_lossy().replace('/', "\\"))
            .arg(target.to_string_lossy().replace('/', "\\"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }
}

/// Recreates the symlink `from` at `to`; on Windows a junction to its directory, or a copy of its file.
pub fn copy_link(from: &Path, to: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(std::fs::read_link(from).unwrap(), to).unwrap();
    #[cfg(windows)]
    if from.is_dir() {
        let target = from.parent().unwrap().join(std::fs::read_link(from).unwrap());
        dir_link(&std::path::absolute(target).unwrap(), to);
    } else {
        std::fs::copy(from, to).unwrap();
    }
}

/// A program that runs the Python `script` with its arguments: on Unix the script itself (its `#!` line runs it); on
/// Windows, which runs no script as a program, `dir/<name>.exe`, a launcher that runs `python3` with `dir/<name>.py`,
/// a copy of the script.
pub fn python_program(script: &Path, dir: &Path, name: &str) -> PathBuf {
    if cfg!(unix) {
        return script.to_path_buf();
    }
    std::fs::copy(script, dir.join(format!("{name}.py"))).unwrap();
    let exe = dir.join(format!("{name}.exe"));
    std::fs::copy(launcher(), &exe).unwrap();
    exe
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

/// `common/launcher.rs` built by `rustc` into Cargo's temporary folder, once per version of its source: test binaries
/// that run at the same time share it.
fn launcher() -> &'static Path {
    static EXE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    EXE.get_or_init(|| {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/common/launcher.rs");
        let hash = fnv(&std::fs::read(&source).unwrap());
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
        std::fs::create_dir_all(dir).unwrap();
        let exe = dir.join(format!("launcher-{hash:016x}{}", std::env::consts::EXE_SUFFIX));
        if !exe.is_file() {
            let build = tempfile::Builder::new().prefix("launcher-").tempdir_in(dir).unwrap();
            let built = build.path().join(format!("launcher{}", std::env::consts::EXE_SUFFIX));
            let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
            let out = std::process::Command::new(rustc)
                .args(["--edition", "2024", "-o"])
                .arg(&built)
                .arg(&source)
                .output()
                .unwrap();
            assert!(out.status.success(), "building the launcher: {}", String::from_utf8_lossy(&out.stderr));
            // Another test binary may have put it there first.
            if std::fs::rename(&built, &exe).is_err() {
                assert!(exe.is_file(), "the launcher was not moved to {}", exe.display());
            }
        }
        exe
    })
}

pub fn make_executable(path: &Path) {
    ide_core::script::make_executable(path);
}

/// [`ide_core::needs::skipped`], for the many files that have `common` at hand.
#[track_caller]
pub fn skipped(need: &str, why: &str) {
    ide_core::needs::skipped(need, why);
}
