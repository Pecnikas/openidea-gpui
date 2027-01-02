//! GPUI applications (`gpui` 0.3 and later): each binary started with `dx serve --hot-patch`, which puts an edited
//! `render` into the running window. The `hot-reload` feature of GPUI is switched on for the run alone.

use super::{config, read, read_toml, relative};
use crate::RunConfig;
use std::path::Path;

/// The Dioxus CLI whose patches GPUI 0.3 reads, when `Cargo.lock` doesn't name one.
const DX: &str = "0.7.10";

/// The name the manifest gives GPUI, when its version can be patched.
fn dependency(manifest: &toml::Table, workspace: &toml::Table) -> Option<String> {
    let shared = workspace.get("workspace").and_then(|w| w.get("dependencies"));
    let (key, value) = manifest.get("dependencies")?.as_table()?.iter().find_map(|(key, value)| {
        // The workspace's entry has the package and the version of an inherited one.
        let inherited = value.get("workspace").and_then(toml::Value::as_bool) == Some(true);
        let value = if inherited { shared?.get(key)? } else { value };
        let named = value.get("package").and_then(toml::Value::as_str).unwrap_or(key);
        matches!(named, "gpui" | "gpui-pre").then_some((key, value))
    })?;
    let version = value.as_str().or_else(|| value.get("version")?.as_str()).unwrap_or_default();
    let version = version.trim_start_matches(['=', '^', '~', ' ']);
    (!["0.1", "0.2"].iter().any(|old| version == *old || version.starts_with(&format!("{old}.")))).then(|| key.clone())
}

pub(super) fn detect(
    root: &Path,
    workspace: &toml::Table,
    (package, dir, manifest): (&str, &Path, &toml::Table),
    bins: &[String],
    out: &mut Vec<RunConfig>,
) {
    let Some(gpui) = dependency(manifest, workspace) else { return };
    for bin in bins {
        let feature = format!("{gpui}/hot-reload");
        let args = arguments(package, bin, &feature);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let mut run = config(format!("gpui:{package}:{bin}"), format!("hot reload {bin}"), "gpui", "dx", &args);
        // It sends what is built to its makers otherwise.
        run.env.insert("DX_TELEMETRY_ENABLED".into(), "false".into());
        if dir != root {
            run.extras.module = Some(ide_core::ipc_path::to_ipc(&relative(root, dir)));
        }
        out.push(run);
    }
}

/// The arguments of `dx` that build `bin` of `package` for this machine and patch it while it runs.
pub fn arguments(package: &str, bin: &str, features: &str) -> Vec<String> {
    let platform = match std::env::consts::OS {
        "macos" => "--macos",
        "windows" => "--windows",
        _ => "--linux",
    };
    let mut args: Vec<String> = ["serve", "--hot-patch", platform, "--renderer", "native"].map(str::to_owned).into();
    args.extend(["--interactive", "false", "--open", "false"].map(str::to_owned));
    for (flag, value) in [("-p", package), ("--bin", bin), ("--features", features)] {
        if !value.is_empty() {
            args.extend([flag.to_owned(), value.to_owned()]);
        }
    }
    args
}

/// The version of the Dioxus CLI the project's GPUI needs: another one's patches are not understood.
pub fn dx_version(root: &Path) -> String {
    let lock = read(&root.join("Cargo.lock")).and_then(|text| text.parse::<toml::Table>().ok());
    let packages = lock.as_ref().and_then(|l| l.get("package")?.as_array());
    let of = |p: &toml::Value| {
        (p.get("name")?.as_str()? == "subsecond").then(|| p.get("version")?.as_str()).flatten().map(str::to_owned)
    };
    packages.and_then(|p| p.iter().find_map(of)).unwrap_or_else(|| DX.to_owned())
}

/// Whether `package` has its views where edits don't reach the running program: `dx` patches the binary and the
/// other crates of the workspace, not the library beside the binary.
pub fn has_library(root: &Path, package: &str) -> bool {
    let is_it = |dir: &Path| {
        let name = read_toml(&dir.join("Cargo.toml"))
            .and_then(|m| m.get("package")?.get("name")?.as_str().map(|n| n == package || package.is_empty()));
        name == Some(true) && dir.join("src/lib.rs").is_file()
    };
    if is_it(root) {
        return true;
    }
    let members = read_toml(&root.join("Cargo.toml"))
        .and_then(|m| Some(super::string_list(m.get("workspace")?.get("members"))))
        .unwrap_or_default();
    !package.is_empty()
        && ide_core::project_roots::expand_members(root, &members, "Cargo.toml").iter().any(|dir| is_it(dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::detect;

    #[test]
    fn gpui_binaries_run_with_hot_reload_and_others_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "Cargo.toml",
            "[workspace]\nmembers = [\"app\", \"tool\", \"old\"]\n[workspace.dependencies]\nui = { package = \"gpui\", version = \"=0.3.0\" }\n",
        );
        write("app/Cargo.toml", "[package]\nname = \"app\"\n[dependencies]\nui.workspace = true\n");
        write("app/src/main.rs", "fn main() {}");
        write("tool/Cargo.toml", "[package]\nname = \"tool\"\n");
        write("tool/src/main.rs", "fn main() {}");
        write("old/Cargo.toml", "[package]\nname = \"old\"\n[dependencies]\ngpui = \"0.2.2\"\n");
        write("old/src/main.rs", "fn main() {}");
        let found: Vec<_> = detect(dir.path()).into_iter().filter(|c| c.kind == "gpui").collect();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!((found[0].name.as_str(), found[0].command.as_str()), ("hot reload app", "dx"));
        let line = found[0].args.join(" ");
        assert!(
            line.starts_with("serve --hot-patch --") && line.ends_with("-p app --bin app --features ui/hot-reload"),
            "{line}"
        );
        assert_eq!(found[0].env.get("DX_TELEMETRY_ENABLED").map(String::as_str), Some("false"));

        assert!(!has_library(dir.path(), "app"));
        write("app/src/lib.rs", "");
        assert!(has_library(dir.path(), "app"));
        assert_eq!(dx_version(dir.path()), DX);
        write("Cargo.lock", "[[package]]\nname = \"subsecond\"\nversion = \"0.8.1\"\n");
        assert_eq!(dx_version(dir.path()), "0.8.1");
    }
}
