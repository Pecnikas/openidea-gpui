//! Finding installed interpreters and toolchains.

mod jvm;
mod native;
mod node;
mod php;
mod probes;
mod python;
use crate::exec::{executables_in, query, search_path, which};
use crate::python::hatch_env_paths;
use crate::{Sdk, SdkKind, bin_dir, exe, home_dir, pinned, venv_of};
use ide_core::process::{host_var_os, host_var_os_in};
use ide_core::version_managers::{self, Tool};
pub use jvm::jdk_sdk;
pub(crate) use jvm::{jdk, maven};
pub(crate) use native::{dotnet, dotnet_sdks, go, rust, xcode, zig};
#[cfg(test)]
pub(crate) use node::node_source;
#[cfg(any(windows, test))]
pub(crate) use node::nvm_windows_nodes;
pub(crate) use node::package_managers;
pub use node::{detect_node, node_version};
use parking_lot::Mutex;
pub(crate) use php::php;
#[cfg(test)]
pub(crate) use php::{is_versioned_php_name, php_source, versioned_php_in};
pub(crate) use probes::{Fingerprint, Probe, fingerprint, is_shim, version_cached};
pub use python::python_interpreter_sdk;
pub(crate) use python::{
    conda_env_home, conda_env_list_prefixes, conda_exe, conda_exe_for, conda_run_env, hatch_project_config, hatch_sdk,
    pipfile_dir, project_venv_python, python, python_sdk, python_sdk_from_version, pyvenv_value, pyvenv_version,
};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

const VERSION_TIMEOUT: Duration = Duration::from_secs(4);

/// Installed SDKs of `kind`, project-local ones (`root`) first. Blocking: runs
/// `--version` queries in parallel.
pub fn detect(kind: SdkKind, root: Option<&Path>) -> Vec<Sdk> {
    let mut out = match kind {
        SdkKind::Python => python(root, which),
        SdkKind::Node => detect_node(None),
        SdkKind::Php => php(),
        SdkKind::PackageManager => package_managers(),
        SdkKind::Rust => rust(),
        SdkKind::Go => go(),
        SdkKind::TypeScript => typescript(root),
        SdkKind::Jdk => jdk(),
        SdkKind::Maven => maven(),
        SdkKind::Ruby => crate::ruby::detect(root),
        SdkKind::Zig => zig(),
        SdkKind::Dotnet => dotnet(),
        SdkKind::Flutter => crate::flutter::detect(),
        SdkKind::Xcode => xcode(),
    };
    if let Some(root) = root {
        pinned_first(&mut out, kind, root);
    }
    out
}

fn tool_of(kind: SdkKind) -> Option<Tool> {
    match kind {
        SdkKind::Python => Some(Tool::Python),
        SdkKind::Node => Some(Tool::Node),
        SdkKind::Go => Some(Tool::Go),
        SdkKind::Jdk => Some(Tool::Java),
        SdkKind::Maven => Some(Tool::Maven),
        SdkKind::Ruby => Some(Tool::Ruby),
        SdkKind::Zig => Some(Tool::Zig),
        SdkKind::Php
        | SdkKind::PackageManager
        | SdkKind::Rust
        | SdkKind::TypeScript
        | SdkKind::Dotnet
        | SdkKind::Flutter
        | SdkKind::Xcode => None,
    }
}

/// Moves the install the project pins for mise / asdf after the project's own SDKs
/// (virtualenvs), ahead of the rest.
fn pinned_first(sdks: &mut Vec<Sdk>, kind: SdkKind, root: &Path) {
    let Some((dir, _)) = tool_of(kind).and_then(|t| pinned::pinned_install(root, t)) else { return };
    let Some(i) = sdks.iter().position(|s| s.path.starts_with(&dir)) else { return };
    let at = sdks.iter().take_while(|s| matches!(s.source.as_str(), "venv" | "pipenv" | "hatch")).count().min(i);
    let sdk = sdks.remove(i);
    sdks.insert(at, sdk);
}

/// Runs `f` over `items` on scoped threads (version queries spawn processes).
pub(crate) fn par_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> Option<R> + Sync) -> Vec<R> {
    std::thread::scope(|s| {
        let handles: Vec<_> = items.iter().map(|item| s.spawn(|| f(item))).collect();
        handles.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
    })
}

fn dedupe_by_real_path(paths: Vec<(PathBuf, &'static str)>) -> Vec<(PathBuf, &'static str)> {
    let mut seen = HashSet::new();
    paths
        .into_iter()
        .filter(|(p, _)| p.is_file() && seen.insert(p.canonicalize().unwrap_or_else(|_| p.clone())))
        .collect()
}

// ------------------------------------------------------------------ python probe cache

pub(crate) fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> =
        std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    out.sort();
    out
}

/// Newest version first, number by number (8.3.12 before 8.3.9); stable, so on equal
/// versions the `PATH` install stays first.
pub(crate) fn newest_first(sdks: &mut [Sdk]) {
    let key = |s: &Sdk| ide_core::tool_path::version_key(s.version.as_deref().unwrap_or(""));
    sdks.sort_by_key(|s| std::cmp::Reverse(key(s)));
}

// ------------------------------------------------------------------ go

// ------------------------------------------------------------------ typescript

/// `node_modules/typescript/lib` of the project (root or a direct workspace member).
pub(crate) fn workspace_tsdk(root: &Path) -> Option<PathBuf> {
    let lib = root.join("node_modules/typescript/lib");
    lib.join("tsserver.js").is_file().then_some(lib)
}

pub(crate) fn typescript_version(lib: &Path) -> Option<String> {
    let text = std::fs::read_to_string(lib.parent()?.join("package.json")).ok()?;
    let package: serde_json::Value = serde_json::from_str(&text).ok()?;
    package.get("version")?.as_str().map(str::to_owned)
}

fn typescript(root: Option<&Path>) -> Vec<Sdk> {
    let mut out = Vec::new();
    // TypeScript 7 has no `tsserver.js`; its package directory stands for it (`native_tsdk`).
    let native = || {
        let package = root?.join("node_modules/typescript");
        crate::languages::javascript::npm::native_typescript(&package).map(|_| package.join("lib"))
    };
    if let Some(lib) = root.and_then(workspace_tsdk).or_else(native) {
        let version = typescript_version(&lib);
        out.push(Sdk {
            path: lib.clone().into(),
            name: format!(
                "TypeScript {}{}",
                version.clone().unwrap_or_default(),
                if crate::languages::javascript::npm::has_ts_api(&lib) { "" } else { " (native)" }
            )
            .replace("  ", " ")
            .trim()
            .to_owned(),
            version,
            source: "workspace".into(),
            home: lib.parent().map(Into::into),
            extra: None,
        });
    }
    out
}

// ------------------------------------------------------------------ maven
