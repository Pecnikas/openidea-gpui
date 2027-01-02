//! A project on a machine with a disk of its own: a built `openidea-server` sees the project, its home and its programs
//! below a `/mnt` that nothing else on this machine has. What a window reads from its own disk, or starts here, instead
//! of asking is missing; the tests of `remote.rs` share one disk with their server and cannot see that.
//!
//! Each test skips itself, and says so, without `OPENIDEA_SERVER_BINARY` (`cargo build -p ide-host --bin
//! openidea-server`, then `$PWD/target/debug/openidea-server`) or without user namespaces.

use crate::common::Rig;
use crate::remote::{
    ALONE, Daemon, click, open, open_at, open_in_wsl, project, recovered, save, stand_in_for_wsl, temp, type_at_start,
};
use gpui_kit::{AppContext as _, Entity, Modifiers, MouseButton, Task, TestAppContext};
use ide_gpui::config::settings::{Draft, PageScope};
use ide_gpui::infra::deploy::{ConfigDialog, ServerForm};
use ide_gpui::shell::workspace::ToolId;
use ide_workspace::SettingsScope;
use std::cell::RefCell;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::MutexGuard;
use std::time::{Duration, Instant};

/// The project's folder on the other machine.
const FOLDER: &str = "/mnt/there";
/// Where the tools of Cargo are in a home.
const CARGO_BIN: &str = ".cargo/bin";

/// A script that gives each command of the "distribution" a `/mnt` of its own, with the test's folder `here` at
/// `folder` and `server_home` at `home`.
pub(crate) fn own_disk(here: &Path, folder: &Path, server_home: &Path, home: &Path) -> String {
    format!(
        r#"export HOME='{home}' TMPDIR='{home}' SHELL=/bin/sh OPENIDEA_SERVER_IDLE_TIMEOUT_SECONDS=5
unset CARGO_HOME RUSTUP_HOME XDG_CONFIG_HOME XDG_DATA_HOME
exec unshare -rm sh -c 'mount -t tmpfs none /mnt && mkdir "$2" "$3" && mount --bind "$0" "$2" \
  && mount --bind "$1" "$3" && shift 3 && exec "$@"' '{here}' '{server_home}' '{folder}' '{home}' "$@""#,
        home = home.display(),
        here = here.display(),
        folder = folder.display(),
        server_home = server_home.display(),
    )
}

/// A window on a trusted project that is on another machine.
struct Apart {
    // First: the server ends before its folders go.
    _server: Daemon,
    rig: Rig,
    /// The project over there.
    folder: PathBuf,
    /// Where this machine finds it, which the window does not know.
    here: PathBuf,
    /// The user's home over there.
    home: PathBuf,
    home_here: PathBuf,
    _alone: MutexGuard<'static, ()>,
}

/// The window, with `files` in the project and the scripts `programs` in `~/.cargo/bin` over there. `None`: the test skipped
/// itself.
#[track_caller]
fn apart(cx: &mut TestAppContext, files: &[(&str, &str)], programs: &[(&str, &str)]) -> Option<Apart> {
    ide_core::needs::variable("OPENIDEA_SERVER_BINARY", "openidea-server")?;
    if !ide_core::needs::works("user-namespaces", "unshare", &["-rm", "mount", "-t", "tmpfs", "none", "/mnt"]) {
        return None;
    }
    let alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = temp();
    let (here, home_here) = (project(dir.path()), dir.path().join("server-home"));
    for (name, text) in files {
        write(&here.join(name), text);
    }
    std::fs::create_dir_all(home_here.join(CARGO_BIN)).unwrap();
    for (name, script) in programs {
        ide_core::script::write_executable_script(
            &home_here.join(CARGO_BIN).join(name),
            format!("#!/bin/sh\n{script}"),
        );
    }
    let home = home();
    let folder = PathBuf::from(FOLDER);
    stand_in_for_wsl(dir.path(), &own_disk(&here, &folder, &home_here, &home));
    let rig = open_in_wsl(cx, dir, &folder);
    assert!(!folder.exists() && !home.exists(), "the paths exist on this machine, too");
    Some(Apart { _server: Daemon(home.clone()), rig, folder, here, home, home_here, _alone: alone })
}

/// The user's home over there. Of its own for each test: `Daemon` finds the server by it.
fn home() -> PathBuf {
    Path::new("/mnt").join(format!("home-{}", std::process::id()))
}

fn write(file: &Path, text: &str) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

impl Apart {
    /// The text of `name` in the home over there, once a program wrote it.
    fn told(&mut self, name: &str) -> String {
        let file = self.home_here.join(name);
        let mut text = String::new();
        self.rig.until_clocked(name, |_| {
            text = std::fs::read_to_string(&file).unwrap_or_default();
            text.ends_with('\n')
        });
        text
    }

    fn start(&mut self, config: serde_json::Value) {
        let config = serde_json::from_value(config).unwrap();
        let run = self.rig.ws.read_with(&self.rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
        self.rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
    }
}

/// What `task` answers.
fn finish<T: 'static>(rig: &mut Rig, task: Task<T>) -> T {
    let slot = Rc::<RefCell<Option<T>>>::default();
    let filled = slot.clone();
    rig.cx.update(|_, cx| cx.spawn(async move |_| *filled.borrow_mut() = Some(task.await)).detach());
    rig.until("the answer", |_| slot.borrow().is_some());
    slot.take().unwrap()
}

const MANIFEST: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
                        [features]\ntls = []\n\n[dependencies]\ntime = \"0.1\"\n";

/// A test run of the gutter.
fn gutter_test(home: &Path) -> serde_json::Value {
    serde_json::json!({
        "id": "gutter:src/main.rs:works", "name": "works", "kind": "cargo", "command": home.join(CARGO_BIN).join("cargo"),
        "args": ["test", "works"], "cwd": null, "env": {}, "detected": false, "isTest": false, "debugAdapter": null,
    })
}

/// The features, the profile, the test runner and the template of a Cargo run are the project's over there.
#[gpui_kit::test]
fn a_cargo_run_takes_its_options_from_the_other_machine(cx: &mut TestAppContext) {
    let settings = "[languages.rust]\nfeatures = [\"app/tls\", \"other/fast\"]\nprofile = \"release\"\n";
    let template = "[[templates]]\nid = \"t\"\nname = \"Cargo\"\nkind = \"cargo\"\ncommand = \"cargo\"\n\
                    args = [\"test\", \"--\", \"--nocapture\"]\n";
    let files = [
        ("Cargo.toml", MANIFEST),
        ("src/main.rs", "fn main() {}\n"),
        (".openidea/settings.toml", settings),
        (".openidea/run.toml", template),
    ];
    let cargo = "case \"$1\" in test|nextest) echo \"$*\" > \"$HOME/cargo-ran\" ;; esac\n";
    let Some(mut it) = apart(cx, &files, &[("cargo", cargo)]) else { return };
    let run = gutter_test(&it.home);
    it.start(run.clone());
    assert_eq!(it.told("cargo-ran"), "test --release --features app/tls works -- --nocapture\n");

    write(&it.here.join(".openidea/run.toml"), "");
    std::fs::remove_file(it.home_here.join("cargo-ran")).unwrap();
    let backend = it.rig.ws.read_with(&it.rig.cx, |w, _| w.backend().clone());
    let set = backend.clone();
    let stored = it.rig.cx.update(|_, cx| {
        set.change_project(
            "languages.rust",
            |_: serde_json::Value| vec![("languages.rust.testRunner", "nextest".into())],
            cx,
        )
    });
    finish(&mut it.rig, stored).unwrap();
    it.start(run);
    assert_eq!(it.told("cargo-ran"), "nextest run --release --features app/tls works\n");
}

/// The tools run over there, and the problems are in the manifest over there.
#[gpui_kit::test]
fn cargo_dependencies_are_checked_on_the_other_machine(cx: &mut TestAppContext) {
    let lock = "[[package]]\nname = \"app\"\nversion = \"0.1.0\"\ndependencies = [\"time\"]\n\n\
                [[package]]\nname = \"time\"\nsource = \"registry\"\nversion = \"0.1.43\"\n";
    let audit = r#"{"vulnerabilities":{"list":[{"advisory":{"id":"RUSTSEC-2020-0071","title":"Segfault"},
"package":{"name":"time","version":"0.1.43"},"versions":{"patched":[">=0.2.23"]}}]},"warnings":{}}"#;
    let files = [("Cargo.toml", MANIFEST), ("Cargo.lock", lock), ("src/main.rs", "fn main() {}\n")];
    let Some(mut it) = apart(cx, &files, &[("cargo-audit", &format!("cat <<'END'\n{audit}\nEND\n"))]) else { return };
    it.rig.cx.dispatch_action(ide_gpui::lang::rust::packages::cargocheck::CheckDependencies);
    let (intel, manifest) = (it.rig.ws.read_with(&it.rig.cx, |w, _| w.intel().clone()), it.folder.join("Cargo.toml"));
    let mut found = Vec::new();
    it.rig.until("the problem", |cx| {
        found = intel.read_with(cx, |i, _| i.diagnostics_for(&manifest));
        found.retain(|d| d.source.as_deref() == Some("cargo-audit"));
        !found.is_empty()
    });
    assert_eq!(found[0].message, "time 0.1.43: Segfault. Fixed in >=0.2.23");
    assert_eq!(found[0].range.start, ide_core::Pos::new(9, 0), "at the entry of the crate");
}

/// The Cargo window lists what Cargo.lock over there has, and does not look for the sources of a crate here.
#[gpui_kit::test]
fn the_cargo_window_shows_the_dependencies_of_the_other_machine(cx: &mut TestAppContext) {
    let lock = "[[package]]\nname = \"app\"\nversion = \"0.1.0\"\ndependencies = [\"time\"]\n\n\
                [[package]]\nname = \"time\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n\
                version = \"0.1.43\"\n";
    let settings = format!("[languages.rust]\ntoolchain = \"{}\"\n", home().join(".cargo").display());
    let files = [("Cargo.toml", MANIFEST), ("Cargo.lock", lock), (".openidea/settings.toml", &settings)];
    let metadata = serde_json::json!({
        "workspace_root": FOLDER,
        "packages": [{
            "name": "app", "version": "0.1.0", "manifest_path": format!("{FOLDER}/Cargo.toml"), "targets": [],
            "features": {}, "dependencies": [], "publish": null,
        }],
    });
    let cargo = format!("case \"$1\" in metadata) cat <<'END'\n{metadata}\nEND\n;; esac\n");
    let Some(mut it) = apart(cx, &files, &[("cargo", &cargo)]) else { return };
    let ws = it.rig.ws.clone();
    it.rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.show_tool(ToolId::Cargo, cx)));
    let twice = |rig: &mut Rig, row: &'static str| {
        rig.until(row, |cx| cx.debug_bounds(row).is_some());
        for count in [1, 2] {
            crate::common::press(&mut rig.cx, row, MouseButton::Left, Modifiers::default(), count);
        }
        rig.cx.run_until_parked();
    };
    twice(&mut it.rig, "cargo-dependencies-app");
    twice(&mut it.rig, "cargo-dependency-app-time");
    it.rig.until("the message", |cx| {
        let text = ide_gpui::backend::NOT_HERE;
        ws.read_with(cx, |w, cx| w.overlay().read(cx).log().iter().any(|e| e.text == text))
    });
}

#[gpui_kit::test]
fn the_rust_console_runs_on_the_other_machine(cx: &mut TestAppContext) {
    let files = [("app/Cargo.toml", MANIFEST), ("app/src/main.rs", "fn main() {}\n")];
    let evcxr = "pwd > \"$HOME/evcxr-in\"\nexec cat\n";
    let Some(mut it) = apart(cx, &files, &[("evcxr", evcxr)]) else { return };
    open(&mut it.rig, &it.folder.join("app/src/main.rs"));
    it.rig.cx.dispatch_action(ide_gpui::lang::rust::evcxr::RunRustConsole);
    assert_eq!(it.told("evcxr-in"), "/mnt/there/app\n");
}

/// The console says what is missing over there, not what this machine lacks.
#[gpui_kit::test]
fn a_rust_console_without_evcxr_on_the_other_machine_says_so(cx: &mut TestAppContext) {
    let Some(mut it) = apart(cx, &[("Cargo.toml", MANIFEST)], &[]) else { return };
    it.rig.cx.dispatch_action(ide_gpui::lang::rust::evcxr::RunRustConsole);
    let ws = it.rig.ws.clone();
    it.rig.until("the message", |cx| {
        let missing = ide_gpui::lang::rust::evcxr::MISSING;
        ws.read_with(cx, |w, cx| w.overlay().read(cx).log().iter().any(|e| e.text == missing))
    });
}

#[gpui_kit::test]
fn a_new_rust_module_is_declared_on_the_other_machine(cx: &mut TestAppContext) {
    let files = [("Cargo.toml", MANIFEST), ("src/lib.rs", "pub fn a() {}\n")];
    let Some(mut it) = apart(cx, &files, &[]) else { return };
    let tree = it.rig.ws.read_with(&it.rig.cx, |w, _| w.tree().clone());
    let templates = ide_gpui::project::newfile::TEMPLATES;
    let rust = templates.iter().position(|t| t.name == "Rust File").unwrap();
    let kind = templates[rust].kinds.iter().position(|k| k.label == "Module").unwrap();
    let src = it.folder.join("src/lib.rs");
    let add = |rig: &mut Rig, name: &str| {
        rig.cx.update(|window, cx| {
            tree.update(cx, |t, cx| {
                t.select(src.clone(), cx);
                t.new_from_template(rust, kind, window, cx);
            })
        });
        let input = tree.read_with(&rig.cx, |t, _| t.inline_input()).expect("the name of the module");
        rig.cx.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.set_value(name.to_owned(), window, cx);
                cx.emit(gpui_kit::base::input::InputEvent::PressEnter { secondary: false, shift: false });
            })
        });
    };
    add(&mut it.rig, "net");
    let here = it.here.clone();
    let lib = || std::fs::read_to_string(here.join("src/lib.rs")).unwrap();
    it.rig.until("the declaration", |_| here.join("src/net.rs").is_file() && lib() == "pub fn a() {}\nmod net;\n");

    // The other layout of a module that is there already.
    write(&here.join("src/http/mod.rs"), "");
    add(&mut it.rig, "http");
    let ws = it.rig.ws.clone();
    it.rig.until("the refusal", |cx| {
        ws.read_with(cx, |w, cx| w.overlay().read(cx).log().iter().any(|e| e.text.contains("already exists at")))
    });
    assert!(!here.join("src/http.rs").exists());
}

/// The other machine uploads, so it has to know the host, its key and its password.
#[gpui_kit::test]
fn an_sftp_server_is_added_and_uploaded_to_from_the_other_machine(cx: &mut TestAppContext) {
    let site = tempfile::tempdir().unwrap();
    std::fs::create_dir(site.path().join("site")).unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let exec: ide_ssh::testing::ExecFn = std::sync::Arc::new(|_| (String::new(), 1));
    let port = runtime.block_on(ide_ssh::testing::sshd(site.path().to_owned(), exec));
    let Some(mut it) = apart(cx, &[], &[]) else { return };
    let ws = it.rig.ws.clone();
    it.rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.deployment_configuration(window, cx)));
    let config: Entity<ConfigDialog> = ws.read_with(&it.rig.cx, |w, _| w.deploy_dialog()).expect("the dialog");
    let form = ServerForm {
        name: "web".into(),
        host: "127.0.0.1".into(),
        port: Some(port),
        user: "dev".into(),
        password: "secret".into(),
        save_password: false,
        root: "/site".into(),
    };
    it.rig.cx.update(|window, cx| config.update(cx, |c, cx| c.fill(&form, window, cx)));
    click(&mut it.rig.cx, "deploy-add");
    it.rig.until("the server", |cx| config.read_with(cx, |c, _| c.servers.len() == 1));
    click(&mut it.rig.cx, "deploy-config-close");
    let local = std::fs::read_to_string(it.rig.dir.path().join("local/config/settings.toml")).unwrap_or_default();
    assert!(!local.contains("127.0.0.1"), "the host is kept on this machine: {local}");

    open(&mut it.rig, &it.folder.join("note.txt"));
    it.rig.cx.dispatch_action(ide_gpui::infra::deploy::UploadToDefaultServer);
    let overlay = ws.read_with(&it.rig.cx, |w, _| w.overlay().clone());
    it.rig.until("the host key question", |cx| overlay.read_with(cx, |o, _| o.is_open()));
    it.rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Trust and Connect", window, cx)));
    it.rig.until("the upload", |_| {
        std::fs::read_to_string(site.path().join("site/note.txt")).is_ok_and(|text| text == "text\n")
    });
    runtime.shutdown_background();
}

/// Settings shows and writes the project's own values, which are over there.
#[gpui_kit::test]
fn settings_has_the_project_layer_of_the_other_machine(cx: &mut TestAppContext) {
    let files = [(".openidea/settings.toml", "[languages.rust]\nprofile = \"release\"\n")];
    let Some(mut it) = apart(cx, &files, &[]) else { return };
    let backend = it.rig.ws.read_with(&it.rig.cx, |w, _| w.backend().clone());
    let draft = it.rig.cx.update(|_, cx| cx.new(|_| Draft::new(backend)));
    it.rig.until("the project's settings", |cx| {
        draft.update(cx, |d, _| {
            d.reload();
            d.has_project()
        })
    });
    const PROFILE: &str = "languages.rust.profile";
    draft.update(&mut it.rig.cx, |d, cx| {
        assert_eq!(d.get(PROFILE, PageScope::Project), "release");
        assert_ne!(d.get(PROFILE, PageScope::Global), "release", "the user's own is this machine's");
        d.set_scope(SettingsScope::Project, cx);
        d.set("editor.tabSize", 3.into(), PageScope::Chosen, cx);
    });
    let applied = it.rig.cx.update(|window, cx| Draft::apply(&draft, window, cx));
    let here = it.here.join(".openidea/settings.toml");
    it.rig.until("the write", |_| std::fs::read_to_string(&here).unwrap().contains("tabSize = 3"));
    assert!(finish(&mut it.rig, applied), "Apply failed");
    draft.read_with(&it.rig.cx, |d, _| {
        assert!(!d.modified());
        assert_eq!(d.saved("editor.tabSize", PageScope::Chosen), 3);
    });
}

/// A word is saved to the project's dictionary, which is over there.
#[gpui_kit::test]
fn a_word_goes_to_the_dictionary_of_the_other_machine(cx: &mut TestAppContext) {
    let Some(mut it) = apart(cx, &[("notes.md", "a wrongg word\n")], &[]) else { return };
    let view = open_at(&mut it.rig, &it.folder, "notes.md", "ongg");
    let state = view.read_with(&it.rig.cx, |v, _| v.state.clone());
    let mut found = None;
    it.rig.until_clocked("the offer", |cx| {
        found = state.read_with(cx, |s, _| {
            let menu = s.code_action_menu_state();
            menu.items.iter().position(|i| i.action.title == "Typo: Save 'wrongg' to Dictionary")
        });
        if found.is_none() {
            // The check of the text may not be back yet.
            cx.simulate_keystrokes("escape");
            cx.simulate_keystrokes("alt-enter");
        }
        found.is_some()
    });
    for _ in 0..found.unwrap() {
        it.rig.cx.simulate_keystrokes("down");
    }
    it.rig.cx.simulate_keystrokes("enter");
    let settings = it.here.join(".openidea/settings.toml");
    it.rig.until("the word", |_| std::fs::read_to_string(&settings).is_ok_and(|text| text.contains("wrongg")));
    let local = std::fs::read_to_string(it.rig.dir.path().join("local/config/settings.toml")).unwrap_or_default();
    assert!(!local.contains("wrongg"), "the word is kept on this machine: {local}");
}

/// Of a file whose permissions changed over there while it was open, the new ones are kept with the unsaved text.
#[gpui_kit::test]
fn recovered_text_follows_a_chmod_on_the_other_machine(cx: &mut TestAppContext) {
    let Some(mut it) = apart(cx, &[("run.sh", "echo\n")], &[]) else { return };
    let (script, there) = (it.here.join("run.sh"), it.folder.join("run.sh"));
    let chmod = |mode| std::fs::set_permissions(&script, std::fs::Permissions::from_mode(mode)).unwrap();
    chmod(0o755);
    let view = open(&mut it.rig, &there);
    chmod(0o640);
    type_at_start(&mut it.rig, &view, "one ");
    // The text is kept at once, with the permissions known then.
    let end = Instant::now() + Duration::from_secs(20);
    while recovered(&mut it.rig, &there).mode != Some(0o640) {
        assert!(Instant::now() < end, "the old permissions are kept");
        it.rig.settle(Duration::from_millis(50));
    }
    save(&mut it.rig, &view, &script, "one echo\n");
}
