//! The Rust console's run configuration: `evcxr` on a terminal in the Cargo workspace of a file, with the project's Rust
//! toolchain first on its `PATH`.

use crate::{Host, ops};
use ide_command::command;
use ide_core::{IdeError, IdeResult};
use ide_run::RunConfig;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The id of the console's run configuration, which is never saved.
pub const CONFIG_ID: &str = "rust-console";

pub const MISSING: &str = "evcxr was not found. Install it with `cargo install evcxr_repl` and make sure its folder \
     (`bin` in the cargo home, usually ~/.cargo/bin) is on PATH, then open the Rust Console again.";

pub const NO_CARGO: &str =
    "The Rust Console needs a Cargo.toml: none was found above the open file or in the project folder.";

pub fn console_config(root: &Path, evcxr: &Path) -> RunConfig {
    let mut config = RunConfig {
        id: CONFIG_ID.into(),
        name: "Rust Console".into(),
        // The kind that gets the project's Rust toolchain on its `PATH`.
        kind: "cargo".into(),
        command: evcxr.to_string_lossy().into_owned(),
        args: Vec::new(),
        cwd: Some(root.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    config.extras.emulate_terminal = true;
    // Local, whatever the default run target is: the paths are this machine's.
    config.extras.target = Some(String::new());
    config
}

/// `evcxr` on `search`, else in `bin` of the cargo home.
pub fn find(search: &OsStr, cargo_home: Option<&Path>) -> Option<PathBuf> {
    let found = |dirs: &OsStr| ide_core::process::find_executable("evcxr", dirs);
    found(search).or_else(|| found(cargo_home?.join("bin").as_os_str()))
}

fn locate(root: &Path) -> Option<PathBuf> {
    let home = ide_core::process::host_var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".cargo")));
    find(&ide_core::tool_path::search_path_in(root), home.as_deref())
}

/// The Cargo workspace the console runs in: from the folder of `file` up to `root`, the nearest manifest with a
/// `[workspace]` (as cargo does), else the nearest manifest.
pub fn cargo_root(file: Option<&Path>, root: &Path) -> Option<PathBuf> {
    let start = file.and_then(Path::parent).filter(|d| d.starts_with(root)).unwrap_or(root);
    let manifests: Vec<&Path> =
        start.ancestors().take_while(|d| d.starts_with(root)).filter(|d| d.join("Cargo.toml").is_file()).collect();
    let workspace = manifests
        .iter()
        .find(|d| std::fs::read_to_string(d.join("Cargo.toml")).is_ok_and(|t| t.contains("[workspace]")));
    workspace.or(manifests.first()).map(|d| d.to_path_buf())
}

/// `config` with the project's Rust toolchain first on its `PATH`. evcxr asks `rustup which rustc` before `PATH`, so a
/// toolchain that rustup does not manage is named by its folder in `RUSTUP_TOOLCHAIN`. Nothing changes in a remote
/// window, whose server has done so.
pub fn with_toolchain(mut config: RunConfig, host: &Host, window: &str) -> RunConfig {
    let Ok(project) = host.project(window) else { return config };
    let settings = project.settings.effective();
    config.env.clear();
    ide_sdk::apply::apply_to_run_configs(std::slice::from_mut(&mut config), &project.root, &settings);
    if !config.env.contains_key("RUSTUP_TOOLCHAIN")
        && let Some(dir) = ide_sdk::apply::setting_path(&project.root, &settings.languages.rust.toolchain)
    {
        let home = if dir.join("bin").is_dir() { Some(dir) } else { dir.parent().map(Path::to_path_buf) };
        if let Some(home) = home {
            config.env.insert("RUSTUP_TOOLCHAIN".into(), home.to_string_lossy().into_owned());
        }
    }
    config
}

/// The console for the workspace of `file`, else of the project; what is missing is the error, nothing is installed.
#[command(trust = always)]
pub async fn rust_console_config(host: &Arc<Host>, window: &str, file: Option<PathBuf>) -> IdeResult<RunConfig> {
    let (host, window) = (host.clone(), window.to_owned());
    ops::blocking(move || config_here(&host, &window, file.as_deref())).await
}

/// [`rust_console_config`] at once, for a project on this machine.
pub fn config_here(host: &Host, window: &str, file: Option<&Path>) -> IdeResult<RunConfig> {
    let root = host.project(window)?.root.clone();
    let dir = cargo_root(file, &root).ok_or_else(|| IdeError::invalid(NO_CARGO))?;
    let evcxr = locate(&root).ok_or_else(|| IdeError::unavailable(MISSING))?;
    Ok(with_toolchain(console_config(&dir, &evcxr), host, window))
}

#[cfg(test)]
mod tests {
    use super::{MISSING, cargo_root, console_config, find, with_toolchain};
    use std::ffi::OsString;

    fn tool(dir: &std::path::Path) {
        std::fs::create_dir_all(dir).unwrap();
        let name = if cfg!(windows) { "evcxr.exe" } else { "evcxr" };
        std::fs::write(dir.join(name), "").unwrap();
    }

    #[test]
    fn the_console_is_an_unsaved_terminal_run_in_the_project_root() {
        let config = console_config("/p".as_ref(), "/c/bin/evcxr".as_ref());
        assert_eq!((config.id.as_str(), config.name.as_str()), ("rust-console", "Rust Console"));
        assert_eq!((config.command.as_str(), config.args.len()), ("/c/bin/evcxr", 0));
        assert_eq!(config.cwd.clone().map(|c| c.0), Some(std::path::PathBuf::from("/p")));
        assert!(config.extras.emulate_terminal && !config.detected && !config.is_test);
        assert_eq!(config.extras.target.as_deref(), Some(""), "local, not the default run target");
    }

    #[test]
    fn evcxr_is_looked_up_on_the_path_then_in_the_cargo_home() {
        let dir = tempfile::tempdir().unwrap();
        let (on_path, home) = (dir.path().join("tools"), dir.path().join("cargo"));
        let search = OsString::from(&on_path);
        assert_eq!(find(&search, Some(&home)), None);
        tool(&home.join("bin"));
        assert_eq!(find(&search, Some(&home)).as_deref().and_then(|p| p.parent()), Some(home.join("bin").as_path()));
        assert_eq!(find(&search, None), None);
        tool(&on_path);
        assert_eq!(find(&search, Some(&home)).as_deref().and_then(|p| p.parent()), Some(on_path.as_path()));
    }

    #[test]
    fn the_workspace_is_the_nearest_manifest_with_a_workspace_table_else_the_nearest_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let write = |rel: &str, text: &str| {
            std::fs::create_dir_all(root.join(rel)).unwrap();
            std::fs::write(root.join(rel).join("Cargo.toml"), text).unwrap();
        };
        assert_eq!(cargo_root(None, root), None);
        write("app/crates/a", "[package]\n");
        let file = root.join("app/crates/a/src/lib.rs");
        assert_eq!(cargo_root(Some(&file), root), Some(root.join("app/crates/a")));
        write("app", "[workspace]\nmembers = [\"crates/a\"]\n");
        assert_eq!(cargo_root(Some(&file), root), Some(root.join("app")));
        write("app/crates", "[workspace]\n");
        assert_eq!(cargo_root(Some(&file), root), Some(root.join("app/crates")), "the nearest workspace wins");
        assert_eq!(cargo_root(None, root), None, "the project root itself has none");
        write("", "[package]\n");
        assert_eq!(cargo_root(Some(&root.join("elsewhere.rs")), root).as_deref(), Some(root));
    }

    #[tokio::test]
    async fn a_toolchain_rustup_does_not_manage_is_named_and_put_first_on_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap().join("proj");
        let toolchain = dunce::canonicalize(dir.path()).unwrap().join("custom");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(toolchain.join("bin")).unwrap();
        std::fs::write(toolchain.join("bin").join(if cfg!(windows) { "cargo.exe" } else { "cargo" }), "").unwrap();
        let host = std::sync::Arc::new(crate::Host::new(crate::HostConfig {
            config_dir: dir.path().join("config"),
            data_dir: dir.path().join("data"),
            local_data_dir: dir.path().join("data"),
            languages: std::sync::Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
            syntax: Default::default(),
            sink_for: Box::new(|_| std::sync::Arc::new(ide_core::NullSink)),
            owner: |w| w,
            runtime: tokio::runtime::Handle::current(),
            project_environment: false,
        }));
        host.trust.decide(&root, true, false).unwrap();
        crate::ops::project::open(&host, "w", &root).await.unwrap();
        crate::ops::project::settings_set(
            &host,
            "w",
            ide_workspace::settings::SettingsScope::Global,
            "languages.rust.toolchain".into(),
            serde_json::Value::from(toolchain.to_string_lossy().into_owned()).to_string(),
        )
        .unwrap();
        let config = with_toolchain(console_config(&root, "/c/bin/evcxr".as_ref()), &host, "w");
        assert_eq!(config.env.get("RUSTUP_TOOLCHAIN"), Some(&toolchain.to_string_lossy().into_owned()));
        let path = config.env.get("PATH").expect("a PATH");
        assert_eq!(std::env::split_paths(path).next(), Some(toolchain.join("bin")), "{path}");
    }

    #[test]
    fn the_missing_message_names_the_install_command_and_installs_nothing() {
        assert!(MISSING.starts_with("evcxr was not found") && MISSING.contains("cargo install evcxr_repl"));
    }
}

ide_command::domain!(
    rust_console:
    rust_console_config,
);
