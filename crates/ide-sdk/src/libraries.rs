//! "External Libraries" of a project (IDEA's library / SDK roots in the
//! Project view): the folders holding the sources of the project's SDKs and
//! dependencies — the Python interpreter's standard library and site-packages,
//! the JDK, `node_modules` packages, Cargo crates and the Rust standard
//! library, GOROOT and the Go module cache, the Zig standard library and the
//! fetched packages of `build.zig.zon`.
//!
//! Ecosystems are detected in the project and its modules. SDK and graph probes
//! are cached until manifests or settings change; Node packages are read on refresh.
//!
//! Archives are listed as browsable roots (`<archive>!`, see `ide_vfs`): the
//! JDK's `src.zip` and the Maven / Gradle dependency jars (source attachments resolved by JDT).

mod cache;
mod go;
mod jvm;
mod node;
mod python;
mod rust;
mod zig;
use crate::exe;
use crate::exec::{QueryOutcome, query_in, query_in_cancellable, query_in_cancellable_outcome, which};
#[cfg(test)]
pub(crate) use cache::cached;
pub(crate) use cache::{
    CACHE, Cached, CachedPythonProbe, FAILED_CARGO_CACHE, FailedCargo, PYTHON_PROBE_CACHE, PYTHON_PROBE_CACHE_LIMIT,
    SOURCES_CACHE, SourceScan, Stamp, all_watched, cached_cancellable, cached_optional, canonical_or_owned,
    cargo_failure_stamp, cargo_home_dir, cargo_workspace, is_watched_path, last_found, stamp,
};
pub use cache::{WatchedLibraryRoot, invalidate_go, invalidate_watched_paths, watch_library_root};
pub(crate) use go::go_groups;
#[cfg(test)]
pub(crate) use go::parse_go_modules;
use ide_core::CancellationToken;
use ide_core::settings::Settings;
#[cfg(test)]
pub(crate) use jvm::dependency_libraries;
#[cfg(test)]
pub(crate) use jvm::{classpath_entries, jdk_library, jdk_name, jdk_suggested_name};
pub(crate) use jvm::{classpath_groups, jdk_groups, project_structure_groups};
pub use jvm::{dependency_groups, library_class_paths, published_version_catalog};
pub use node::node_libraries;
pub(crate) use node::{node_groups, package_dependencies};
use parking_lot::Mutex;
pub(crate) use python::python_groups;
#[cfg(test)]
pub(crate) use python::{parse_python_paths, python_library_paths, python_probe_version};
pub use python::{python_libraries, python_sys_path};
use quick_xml::{Reader, XmlVersion, events::Event};
pub use rust::cargo_packages;
pub(crate) use rust::rust_groups;
#[cfg(test)]
pub(crate) use rust::{cargo_lock_roots, parse_cargo_metadata};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};
pub(crate) use zig::zig_groups;

/// One SDK or library with its source folders (`< Python 3.12 (.venv) >`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LibraryGroup {
    /// Display name, e.g. `Python 3.12 (.venv)`.
    pub name: String,
    /// `python` | `jdk` | `nodeModules` | `nodeCore` | `rust` | `cargo` | `go` | `goModules` | `maven` | `gradle` | `classpath` | `zig` | `zigPackages`.
    pub kind: String,
    pub roots: Vec<LibraryRoot>,
    /// Grey text after the name (a JDK's full version, `17.0.9+9`).
    #[specta(optional)]
    pub detail: Option<String>,
    /// Untranslated grey text after `detail` (a JDK's home).
    #[specta(optional)]
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LibraryRoot {
    /// Folder name, e.g. `python3.12` or `site-packages`, the package (`serde 1.0.200`)
    /// or the archive (`src.zip`, `guava-33.0.0-jre-sources.jar`).
    pub name: String,
    /// A folder, or an archive's root (`<archive>!`).
    pub path: ide_core::IpcPath,
}

const QUERY_TIMEOUT: Duration = Duration::from_secs(10);
/// `cargo metadata` / `go list` load the whole dependency graph.
const GRAPH_TIMEOUT: Duration = Duration::from_secs(60);

pub(crate) const JAVA_MANIFESTS: &[&str] =
    &["pom.xml", "build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"];
const PYTHON_MANIFESTS: &[&str] =
    &["pyproject.toml", "setup.py", "setup.cfg", "requirements.txt", "Pipfile", "environment.yml", ".python-version"];
const CARGO_MANIFESTS: &[&str] = &["Cargo.toml", "Cargo.lock", "rust-toolchain", "rust-toolchain.toml"];
const GO_MANIFESTS: &[&str] = &["go.mod", "go.sum", "go.work"];
const RUBY_MANIFESTS: &[&str] = &["Gemfile", "Gemfile.lock", ".ruby-version", ".tool-versions", "mise.toml"];
const ZIG_MANIFESTS: &[&str] = &["build.zig.zon", "build.zig"];

/// A Maven / Gradle dependency of the project, from the build model.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BuildDependency {
    /// Resolved by Gradle (else Maven): looked up in the Gradle cache first.
    pub gradle: bool,
    pub group: String,
    pub artifact: String,
    pub version: String,
}

/// The project's SDK and dependency library groups. Runs the
/// toolchains (in parallel), so call it off the UI / command thread.
/// `dependencies` (from the build model) are listed when their jars are in the local repositories.
pub fn project_libraries(root: &Path, settings: &Settings, dependencies: &[BuildDependency]) -> Vec<LibraryGroup> {
    project_libraries_stream(root, settings, dependencies, &|_| false, &CancellationToken::new(), &|_| {})
}

/// Publishes each ecosystem independently; a failed or slow graph cannot hide other libraries.
/// Package roots in directories `skip_dir` matches (the project's excluded folders) are not scanned.
pub fn project_libraries_stream(
    root: &Path,
    settings: &Settings,
    dependencies: &[BuildDependency],
    skip_dir: &dyn Fn(&Path) -> bool,
    cancel: &CancellationToken,
    on_groups: &(dyn Fn(Vec<LibraryGroup>) + Sync),
) -> Vec<LibraryGroup> {
    type Detect = fn(&Path, &Path, &Settings, &CancellationToken) -> Vec<LibraryGroup>;
    let detectors: [Detect; 6] = [python_groups, jdk_groups, node_groups, go_groups, ruby_groups, zig_groups];
    let roots = library_project_roots(root, skip_dir, &settings.project_structure.linked_dirs(root), cancel);
    let settings = module_settings(root, settings);
    std::thread::scope(|s| {
        let handles: Vec<_> = detectors
            .iter()
            .map(|d| {
                let (roots, settings) = (&roots, &settings);
                s.spawn(move || {
                    let mut groups = Vec::new();
                    for dir in roots {
                        if cancel.is_cancelled() {
                            break;
                        }
                        let batch = d(dir, root, settings, cancel);
                        if !cancel.is_cancelled() && !batch.is_empty() {
                            on_groups(batch.clone());
                            groups.extend(batch);
                        }
                    }
                    groups
                })
            })
            .collect();
        let rust = s.spawn(|| {
            let project = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
            let mut seen = std::collections::HashSet::new();
            let mut groups = Vec::new();
            for dir in &roots {
                if cancel.is_cancelled() {
                    break;
                }
                if !dir.join("Cargo.toml").is_file() {
                    continue;
                }
                let bin = crate::apply::rust_bin(dir, &settings).map(|(bin, _)| bin);
                let workspace =
                    tool(bin, "cargo").map(|cargo| cargo_workspace(dir, &cargo, cancel)).unwrap_or_else(|| dir.clone());
                if cancel.is_cancelled() {
                    break;
                }
                if !seen.insert(workspace.clone()) {
                    continue;
                }
                // Resolving writes a Cargo.lock. A crate outside the project's workspace (one in its
                // `exclude`) without its own keeps none, as RustRover leaves crates it doesn't attach.
                let locked = workspace.canonicalize().unwrap_or_else(|_| workspace.clone()) != project
                    && !workspace.join("Cargo.lock").is_file();
                let batch = rust_groups(&workspace, &project, &settings, locked, cancel);
                if !cancel.is_cancelled() && !batch.is_empty() {
                    on_groups(batch.clone());
                    groups.extend(batch);
                }
            }
            groups
        });
        let deps = s.spawn(|| {
            if cancel.is_cancelled() {
                return Vec::new();
            }
            let mut groups = dependency_groups(root, &settings, dependencies);
            groups.extend(classpath_groups(&roots));
            groups.extend(project_structure_groups(root, &settings));
            if !cancel.is_cancelled() && !groups.is_empty() {
                on_groups(groups.clone());
            }
            groups
        });
        merge_groups(
            handles
                .into_iter()
                .chain([rust, deps])
                .flat_map(|h| {
                    h.join().unwrap_or_else(|error| {
                        tracing::warn!(?error, "external libraries provider panicked");
                        Vec::new()
                    })
                })
                .collect(),
        )
    })
}

/// The groups that are no dependency graph: the interpreters and SDKs with their own libraries, Gems, Zig
/// packages, `.classpath` entries and Project Structure libraries. Runs the toolchains: call it off the UI thread.
/// `skip_dir`: excluded folders, not looked into.
pub fn sdk_groups(
    root: &Path,
    settings: &Settings,
    skip_dir: &(dyn Fn(&Path) -> bool + Sync),
    cancel: &CancellationToken,
) -> Vec<LibraryGroup> {
    let roots = library_project_roots(root, skip_dir, &settings.project_structure.linked_dirs(root), cancel);
    let settings = module_settings(root, settings);
    let detectors = [jdk_groups, python_groups, ruby_groups, go_groups, zig_groups];
    let mut groups: Vec<LibraryGroup> = std::thread::scope(|s| {
        let detect = |d: fn(&Path, &Path, &Settings, &CancellationToken) -> Vec<LibraryGroup>| {
            let (roots, settings) = (&roots, &settings);
            s.spawn(move || {
                let open = roots.iter().take_while(|_| !cancel.is_cancelled());
                open.flat_map(|dir| d(dir, root, settings, cancel)).collect::<Vec<_>>()
            })
        };
        let handles: Vec<_> = detectors.into_iter().map(|d| detect(d as _)).collect();
        handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    });
    groups.extend(classpath_groups(&roots));
    groups.extend(project_structure_groups(root, &settings));
    groups.retain(|g| g.kind != "goModules");
    merge_groups(groups)
}

fn library_project_roots(
    root: &Path,
    skip_dir: &dyn Fn(&Path) -> bool,
    linked: &[PathBuf],
    cancel: &CancellationToken,
) -> Vec<PathBuf> {
    use ide_core::project_roots::{SEARCH_DEPTH, discover_matching_skipping, expand_members, node_workspace_members};
    // The walk itself never skips where it starts.
    if skip_dir(root) {
        return Vec::new();
    }
    let marked = |dir: &Path| {
        [
            "package.json",
            "pnpm-workspace.yaml",
            "Cargo.toml",
            "go.work",
            "Gemfile",
            ".ruby-version",
            "pyproject.toml",
            "setup.py",
            "requirements.txt",
            ".python-version",
            "build.zig",
            "build.zig.zon",
            ".tool-versions",
            "mise.toml",
        ]
        .iter()
        .chain(JAVA_MANIFESTS)
        .any(|name| dir.join(name).is_file())
            || [".venv", "venv", ".pixi"].iter().any(|name| dir.join(name).is_dir())
            || dir == root
    };
    let mut roots = discover_matching_skipping(root, SEARCH_DEPTH, false, cancel, skip_dir, marked);
    roots.extend(linked.iter().filter(|dir| marked(dir)).cloned());
    // A workspace lists its members explicitly below. Standalone modules can live
    // deeper than the other ecosystems' discovery limit.
    if !root.join("go.work").is_file() {
        roots.extend(ide_core::go::discover_modules(root, skip_dir, cancel));
    }
    let mut scanned = std::collections::HashSet::new();
    let mut index = 0;
    while index < roots.len() && !cancel.is_cancelled() {
        let dir = roots[index].clone();
        index += 1;
        if !scanned.insert(dir.clone()) {
            continue;
        }
        let mut members = node_workspace_members(&dir);
        if let Some(manifest) = std::fs::read_to_string(dir.join("Cargo.toml"))
            .ok()
            .and_then(|text| toml::from_str::<toml::Value>(&text).ok())
        {
            let patterns: Vec<String> = manifest
                .get("workspace")
                .and_then(|w| w.get("members"))
                .and_then(toml::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(toml::Value::as_str)
                .map(str::to_owned)
                .collect();
            members.extend(expand_members(&dir, &patterns, "Cargo.toml"));
        }
        if let Ok(work) = std::fs::read_to_string(dir.join("go.work")) {
            members.extend(ide_core::go::work_modules(&work).into_iter().map(|path| dir.join(path)));
        }
        roots.extend(
            members
                .into_iter()
                .map(|dir| ide_core::project_roots::resolve(&dir, Path::new("")))
                // A member is reached without walking its parents, which may be skipped.
                .filter(|dir| !scanned.contains(dir) && !dir.ancestors().take_while(|a| *a != root).any(skip_dir)),
        );
    }
    roots.sort();
    roots.dedup();
    roots
}

fn module_settings(root: &Path, settings: &Settings) -> Settings {
    let mut settings = settings.clone();
    let l = &mut settings.languages;
    for value in [
        &mut l.python.interpreter,
        &mut l.ruby.interpreter,
        &mut l.node.interpreter,
        &mut l.rust.toolchain,
        &mut l.rust.stdlib,
        &mut l.go.goroot,
        &mut l.go.gopath,
        &mut l.zig.zig,
        &mut l.java.jdk,
    ] {
        // `target:<id>` names a run target, not a path.
        if value.trim().starts_with(ide_core::settings::PythonSettings::TARGET_PREFIX) {
            continue;
        }
        if let Some(path) = crate::apply::setting_path(root, value) {
            *value = path.to_string_lossy().into_owned();
        }
    }
    settings
}

pub fn merge_groups(groups: Vec<LibraryGroup>) -> Vec<LibraryGroup> {
    let mut merged: Vec<LibraryGroup> = Vec::new();
    for group in groups {
        if let Some(existing) = merged.iter_mut().find(|g| g.kind == group.kind && g.name == group.name) {
            for root in group.roots {
                if !existing.roots.iter().any(|r| r.path == root.path) {
                    existing.roots.push(root);
                }
            }
        } else {
            merged.push(group);
        }
    }
    merged
}

/// `names` below `root` when at least one of them exists (the project uses that ecosystem).
fn manifests(root: &Path, names: &[&str]) -> Option<Vec<PathBuf>> {
    let files: Vec<PathBuf> = names.iter().map(|n| root.join(n)).collect();
    files.iter().any(|f| f.is_file()).then_some(files)
}

fn group(name: impl Into<String>, kind: &str, roots: Vec<LibraryRoot>) -> Option<LibraryGroup> {
    (!roots.is_empty()).then(|| LibraryGroup { name: name.into(), kind: kind.into(), roots, detail: None, note: None })
}

/// A configured toolchain `bin` dir's `name`, else `name` on the search path.
fn tool(bin: Option<PathBuf>, name: &str) -> Option<PathBuf> {
    bin.map(|b| b.join(exe(name))).filter(|p| p.is_file()).or_else(|| which(name))
}

/// Existing folders among `paths`, deduplicated (also through symlinks), in order.
pub(crate) fn library_roots(paths: Vec<PathBuf>) -> Vec<LibraryRoot> {
    named_roots(
        paths
            .into_iter()
            .map(|p| {
                (p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string()), p)
            })
            .collect(),
    )
}

/// Existing folders among `(name, path)`, deduplicated (also through symlinks), in order.
pub(crate) fn named_roots(roots: Vec<(String, PathBuf)>) -> Vec<LibraryRoot> {
    let mut seen = std::collections::HashSet::new();
    roots
        .into_iter()
        .filter(|(_, p)| p.is_dir() && seen.insert(dunce::canonicalize(p).unwrap_or_else(|_| p.clone())))
        .map(|(name, p)| LibraryRoot { name, path: p.into() })
        .collect()
}

fn ruby_groups(root: &Path, _project: &Path, s: &Settings, cancel: &CancellationToken) -> Vec<LibraryGroup> {
    let Some(files) = manifests(root, RUBY_MANIFESTS) else { return Vec::new() };
    if !root.join("Gemfile").is_file() && !root.join(".ruby-version").is_file() {
        return Vec::new();
    }
    let Some(ruby) = crate::apply::ruby_interpreter(root, s) else { return Vec::new() };
    cached_cancellable(root, "ruby", ruby.display().to_string(), &files, cancel, || {
        let name = crate::ruby::ruby_sdk(&ruby, "system").map(|s| s.name).unwrap_or_else(|| "Ruby".into());
        let (stdlib, gems) = crate::ruby::library_roots(&ruby, Some(root));
        let mut out = Vec::new();
        out.extend(group(name, "ruby", named_roots(stdlib)));
        out.extend(group("Gems", "gems", named_roots(gems)));
        out
    })
}

/// A source file of `kind` in a Project Structure source root or in `root`. Source roots are marked in
/// any project (a Rust crate's `src` too), so only the files they hold say the module is Java.
/// Bounded like jdtls's trigger search; gitignored, hidden, and skipped dependency/build folders
/// (`target`, `node_modules`, `venv`, `.git`) are skipped. Results are cached only when every
/// scanned directory is covered by an active watcher (`watch_library_root`), and invalidated by
/// watcher events rather than by time.
fn has_sources(kind: SourceScan, root: &Path, project: &Path, s: &Settings, cancel: &CancellationToken) -> bool {
    if cancel.is_cancelled() {
        return false;
    }
    let root_canon = canonical_or_owned(root);
    let mut scan_dirs: Vec<PathBuf> = s
        .project_structure
        .source_roots
        .iter()
        .filter_map(|r| crate::apply::setting_path(project, r))
        .map(|p| canonical_or_owned(&p))
        .collect();
    scan_dirs.push(root_canon.clone());
    scan_dirs.retain(|dir| dir.is_dir());
    if scan_dirs.is_empty() {
        return false;
    }
    let use_cache = all_watched(&scan_dirs);
    let cache_key = (kind, root_canon, scan_dirs.clone());
    if use_cache && let Some(&found) = SOURCES_CACHE.lock().get(&cache_key) {
        return found;
    }
    let mut found = false;
    'dirs: for dir in &scan_dirs {
        let walker = ignore::WalkBuilder::new(dir)
            .max_depth(Some(32))
            .filter_entry(|entry| {
                if entry.depth() == 0 {
                    return true;
                }
                if entry.file_type().is_some_and(|t| t.is_dir()) {
                    let name = entry.file_name().to_string_lossy();
                    return !ide_core::project_roots::is_skipped_dir(&name) && name != "__pycache__";
                }
                true
            })
            .build();
        for entry in walker.take(kind.limit()) {
            if cancel.is_cancelled() {
                return false;
            }
            if let Ok(e) = entry
                && e.file_type().is_some_and(|t| t.is_file())
                && kind.accepts(e.path())
            {
                found = true;
                break 'dirs;
            }
        }
    }
    if use_cache && !cancel.is_cancelled() {
        SOURCES_CACHE.lock().insert(cache_key, found);
    }
    found
}

// ------------------------------------------------------------------ node

/// Drops the path dependencies that lie inside the open project: a sibling crate of a separate
/// workspace (`vpn-core = { path = ".." }`) is the project's own code, not an external library.
/// A `vendor` copy stays a library, as for Go modules.
pub(crate) fn outside_project(roots: Vec<(String, PathBuf)>, project: &Path) -> Vec<(String, PathBuf)> {
    roots.into_iter().filter(|(_, dir)| !is_project_source(project, dir)).collect()
}

/// True when `path` is source the user owns: inside `project` and not a `vendor` copy.
fn is_project_source(project: &Path, path: &Path) -> bool {
    let project = project.canonicalize().unwrap_or_else(|_| project.to_path_buf());
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let Ok(relative) = path.strip_prefix(&project) else { return false };
    !relative.components().any(|component| component.as_os_str() == "vendor")
}
