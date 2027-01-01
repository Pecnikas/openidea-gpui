//! The `openidea-plugin` command, run as its own process.

use std::path::Path;
use std::process::Command;

fn link(plugin: &Path, env: &[(&str, &Path)]) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_openidea-plugin"));
    command.arg("link").arg(plugin).env_remove("OPENIDEA_PLUGINS_DIR").env_remove("OPENIDEA_GPUI_DATA_DIR");
    let out = command.envs(env.iter().copied()).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

/// The app reads `OPENIDEA_GPUI_DATA_DIR` and no other variable.
#[cfg(target_os = "linux")]
#[test]
fn plugins_are_linked_where_the_app_looks_for_them() {
    let tmp = tempfile::tempdir().unwrap();
    let plugin = tmp.path().join("plugin");
    std::fs::create_dir(&plugin).unwrap();
    std::fs::write(
        plugin.join("plugin.toml"),
        "id = \"test.linked\"\nname = \"Linked\"\nversion = \"1.0.0\"\nengines.openidea = \"^1.0\"\n",
    )
    .unwrap();
    let (system, data, other) = (tmp.path().join("system"), tmp.path().join("data"), tmp.path().join("other"));
    let links = |folder: &Path| folder.join("plugins/links.json");

    link(&plugin, &[("XDG_DATA_HOME", &system), ("OPENIDEA_DATA_DIR", &other)]);
    assert!(links(&system.join(ide_host::data_dirs::APP_ID)).is_file());
    assert!(!other.exists(), "not a variable of the app");

    link(&plugin, &[("XDG_DATA_HOME", &system), ("OPENIDEA_DATA_DIR", &other), ("OPENIDEA_GPUI_DATA_DIR", &data)]);
    assert!(links(&data).is_file());
}
