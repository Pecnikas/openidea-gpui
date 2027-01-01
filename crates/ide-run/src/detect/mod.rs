//! Run configuration detection from build files at the project root, or from the
//! builds nested in a folder that holds several repositories.
//!
//! Detection never fails: unreadable or malformed files simply contribute nothing.

mod beam;
mod cargo;
pub(crate) mod cmake;
mod dotnet;
mod game_engines;
mod go;
pub(crate) mod gpui;
mod jvm;
mod make;
pub(crate) mod meson;
mod node;
mod php;
mod python;
mod ruby;
mod swiftpm;
#[cfg(test)]
mod tests;
pub(crate) mod xcode;
mod xcode_test;
mod zig;

use crate::RunConfig;
use beam::{detect_gleam, detect_mix, detect_rebar};
use cargo::detect_cargo;
pub use dotnet::{files as dotnet_files, project_files as dotnet_project_files};
use game_engines::{detect_godot, detect_unreal};
use go::detect_go;
use ide_core::project_roots::expand_members;
pub(crate) use jvm::detect_builds;
use jvm::{Scope, detect_gradle, detect_maven, detect_sbt};
use make::{MAKEFILES, detect_make, just_recipes};
pub(crate) use node::is_test_script;
use node::{detect_deno, detect_node};
use php::detect_php;
pub(crate) use python::project_python;
pub use python::{flask_app, python_string_lines, uses_pytest};
use python::{PyEnv, detect_python};
pub use ruby::uses_rspec;
use ruby::{detect_ruby, ruby_project};
use serde_json::Value as Json;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Where detectors look for projects: the folders discovery finds and the ones the user linked.
pub(crate) struct Search<'a> {
    skip_dir: &'a dyn Fn(&Path) -> bool,
    linked: &'a [PathBuf],
    linked_only: bool,
}

impl<'a> Search<'a> {
    pub(crate) fn new(skip_dir: &'a dyn Fn(&Path) -> bool, linked: &'a [PathBuf]) -> Self {
        Self { skip_dir, linked, linked_only: false }
    }

    fn projects(&self, root: &Path, stop_at_match: bool, marked: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        if !self.linked_only {
            dirs = ide_core::project_roots::discover_matching_skipping(
                root,
                ide_core::project_roots::SEARCH_DEPTH,
                stop_at_match,
                &ide_core::CancellationToken::new(),
                self.skip_dir,
                &marked,
            );
        }
        dirs.extend(self.linked.iter().filter(|dir| marked(dir)).cloned());
        dirs.sort();
        dirs.dedup();
        dirs
    }
}

/// What linking `dir` would add to `root`: configurations of its build files, without those of a
/// build above it (a CMake subdirectory, a recursive Makefile).
pub(crate) fn detect_linkable(
    root: &Path,
    dir: &Path,
    settings: &ide_core::settings::CMakeSettings,
    toolchains: &[ide_core::settings::Toolchain],
) -> Vec<RunConfig> {
    let linked = [dir.to_path_buf()];
    let search = Search { skip_dir: &|_| false, linked: &linked, linked_only: true };
    let mut out = detect_with_cmake_settings(root, None, None, Some((settings, toolchains)), &search);
    let below = |names: &[&str]| {
        dir.ancestors().skip(1).take_while(|a| a.starts_with(root)).any(|a| first_existing(a, names).is_some())
    };
    let (cmake, make) = (below(&["CMakeLists.txt"]), below(MAKEFILES));
    out.retain(|c| !(cmake && c.kind.starts_with("cmake") || make && c.kind == "make"));
    out
}

pub(crate) fn detect(root: &Path) -> Vec<RunConfig> {
    detect_excluding(root, &[])
}

pub(crate) fn detect_excluding(root: &Path, excluded_poms: &[PathBuf]) -> Vec<RunConfig> {
    detect_with_profiles(root, excluded_poms, None)
}

pub(crate) fn detect_with_profiles(
    root: &Path,
    excluded_poms: &[PathBuf],
    profiles: Option<&[ide_core::settings::CMakeProfile]>,
) -> Vec<RunConfig> {
    detect_with_cmake_settings(root, Some(excluded_poms), profiles, None, &Search::new(&|_| false, &[]))
}

/// The root CMake project uses the settings' profiles and its presets; nested CMake projects
/// (a folder of several repositories) use their own presets, filtered by the same settings.
pub(crate) fn detect_with_cmake(
    root: &Path,
    excluded_poms: &[PathBuf],
    settings: &ide_core::settings::CMakeSettings,
    toolchains: &[ide_core::settings::Toolchain],
) -> Vec<RunConfig> {
    detect_with_cmake_skipping(root, excluded_poms, settings, toolchains, &Search::new(&|_| false, &[]))
}

pub(crate) fn detect_with_cmake_skipping(
    root: &Path,
    excluded_poms: &[PathBuf],
    settings: &ide_core::settings::CMakeSettings,
    toolchains: &[ide_core::settings::Toolchain],
    search: &Search,
) -> Vec<RunConfig> {
    let profiles = cmake::presets::profiles(root, settings, toolchains);
    detect_with_cmake_settings(root, Some(excluded_poms), profiles.as_deref(), Some((settings, toolchains)), search)
}

fn detect_with_cmake_settings(
    root: &Path,
    excluded_poms: Option<&[PathBuf]>,
    profiles: Option<&[ide_core::settings::CMakeProfile]>,
    cmake_settings: Option<(&ide_core::settings::CMakeSettings, &[ide_core::settings::Toolchain])>,
    search: &Search,
) -> Vec<RunConfig> {
    let mut out = Vec::new();
    detect_node(root, search, &mut out);
    detect_projects(root, &["deno.json", "deno.jsonc"], detect_deno, search, &mut out);
    detect_projects(root, &["Cargo.toml"], detect_cargo, search, &mut out);
    if !search.linked_only {
        detect_gradle(root, search, &mut out);
    }
    if let Some(excluded) = excluded_poms {
        detect_maven(root, excluded, search, &mut out);
    }
    if !search.linked_only {
        detect_go(root, search, &mut out);
    }
    detect_projects_matching(
        root,
        |dir| {
            ["pyproject.toml", "setup.py", "setup.cfg", "requirements.txt", "pytest.ini", "tox.ini", "manage.py"]
                .iter()
                .any(|name| dir.join(name).is_file())
                || [".venv", "venv"]
                    .iter()
                    .any(|name| dir.join(name).join(PyEnv::bin_dir()).join(PyEnv::python_exe()).is_file())
        },
        |dir, out| detect_python(root, dir, out),
        search,
        &mut out,
    );
    detect_projects(
        root,
        &["composer.json", "phpunit.xml", "phpunit.xml.dist", "phpunit.dist.xml"],
        detect_php,
        search,
        &mut out,
    );
    detect_projects_matching(root, ruby_project, detect_ruby, search, &mut out);
    detect_projects(root, &["rebar.config"], detect_rebar, search, &mut out);
    detect_projects(root, &["mix.exs"], detect_mix, search, &mut out);
    detect_projects(root, &["gleam.toml"], detect_gleam, search, &mut out);
    // A project's own `build.sbt` belongs to the build above it.
    detect_projects_matching(
        root,
        |dir| {
            dir.join("build.sbt").is_file()
                && !dir.ancestors().skip(1).take_while(|a| a.starts_with(root)).any(|a| a.join("build.sbt").is_file())
        },
        detect_sbt,
        search,
        &mut out,
    );
    detect_cmake_projects(root, profiles, cmake_settings, search, &mut out);
    for dir in search.projects(root, true, meson::is_project) {
        let start = out.len();
        meson::detect(&dir, &mut out);
        if dir != root {
            let scope = Scope::new(root, &dir);
            for config in &mut out[start..] {
                config.id = scope.id(&config.id);
                config.name = scope.name(&config.name);
                for task in &mut config.extras.before_launch {
                    task.target = scope.id(&task.target);
                }
                crate::config::scope::rebase(config, &dir, Some(root));
            }
        }
    }
    detect_projects(root, &["build.zig"], zig::detect, search, &mut out);
    detect_projects(root, &["Package.swift"], swiftpm::detect, search, &mut out);
    if !search.linked_only {
        xcode_test::detect(root, &mut out);
    }
    // A UE project's `.sln` lists the engine's own tool projects; expanding it would bury the
    // run menu under dozens of `.NET Project` entries that cannot run from here.
    if !search.linked_only && !ide_workspace::unreal::is_project(root) {
        dotnet::detect(root, &mut out);
    }
    detect_projects(root, MAKEFILES, detect_make, search, &mut out);
    detect_projects(root, &["justfile", "Justfile", ".justfile"], detect_just, search, &mut out);
    detect_godot(root, search, &mut out);
    detect_projects(root, &["pubspec.yaml"], detect_flutter, search, &mut out);
    detect_projects_matching(root, xcode::is_project, xcode::detect, search, &mut out);
    detect_unreal(root, search, &mut out);
    if !search.linked_only {
        crate::config::external::detect(root, &mut out);
    }

    let mut seen = HashSet::new();
    out.retain(|c| seen.insert(c.id.clone()));
    out
}

/// Detects only CMake configurations (root profile/presets plus nested CMake projects),
/// avoiding unrelated language detectors and SDK queries when planning a CMake build.
pub(crate) fn detect_cmake_only(
    root: &Path,
    settings: &ide_core::settings::CMakeSettings,
    toolchains: &[ide_core::settings::Toolchain],
    search: &Search,
) -> Vec<RunConfig> {
    let profiles = cmake::presets::profiles(root, settings, toolchains);
    let mut out = Vec::new();
    detect_cmake_projects(root, profiles.as_deref(), Some((settings, toolchains)), search, &mut out);
    let mut seen = HashSet::new();
    out.retain(|c| seen.insert(c.id.clone()));
    out
}

fn detect_cmake_projects(
    root: &Path,
    profiles: Option<&[ide_core::settings::CMakeProfile]>,
    cmake_settings: Option<(&ide_core::settings::CMakeSettings, &[ide_core::settings::Toolchain])>,
    search: &Search,
    out: &mut Vec<RunConfig>,
) {
    for dir in search.projects(root, true, |dir| dir.join("CMakeLists.txt").is_file()) {
        let start = out.len();
        if dir == root {
            cmake::detect(&dir, profiles, out);
        } else {
            // The settings' own profiles describe the root project's build directories only.
            let nested = cmake_settings.and_then(|(settings, toolchains)| {
                let presets_only = ide_core::settings::CMakeSettings { profiles: None, ..settings.clone() };
                cmake::presets::profiles(&dir, &presets_only, toolchains)
            });
            cmake::detect(&dir, nested.as_deref(), out);
        }
        if dir != root {
            let scope = Scope::new(root, &dir);
            for config in &mut out[start..] {
                config.id = scope.id(&config.id);
                config.name = scope.name(&config.name);
                for task in &mut config.extras.before_launch {
                    if matches!(task.kind.as_str(), "run" | "build") && !task.target.is_empty() {
                        task.target = scope.id(&task.target);
                    }
                }
                crate::config::scope::rebase(config, &dir, Some(root));
            }
        }
    }
}

fn detect_projects(
    root: &Path,
    markers: &[&str],
    detect: impl Fn(&Path, &mut Vec<RunConfig>),
    search: &Search,
    out: &mut Vec<RunConfig>,
) {
    detect_projects_matching(
        root,
        |dir| {
            markers.iter().any(|marker| dir.join(marker).is_file())
                && (markers != ["Cargo.toml"] || !cargo_workspace_owns(root, dir))
        },
        detect,
        search,
        out,
    );
}

fn detect_projects_matching(
    root: &Path,
    marked: impl Fn(&Path) -> bool,
    detect: impl Fn(&Path, &mut Vec<RunConfig>),
    search: &Search,
    out: &mut Vec<RunConfig>,
) {
    let mut covered = HashSet::new();
    for dir in search.projects(root, false, marked) {
        if covered.contains(&dir) {
            continue;
        }
        let mut configs = Vec::new();
        detect(&dir, &mut configs);
        for config in &configs {
            if let Some(module) = &config.extras.module {
                covered.insert(ide_core::project_roots::resolve(&dir, Path::new(module)));
            }
        }
        if dir != root {
            let scope = Scope::new(root, &dir);
            for config in &mut configs {
                config.id = scope.id(&config.id);
                config.name = scope.name(&config.name);
                for task in &mut config.extras.before_launch {
                    if task.kind == "run" {
                        task.target = scope.id(&task.target);
                    }
                }
                crate::config::scope::rebase(config, &dir, Some(root));
            }
        }
        out.extend(configs);
    }
}

fn cargo_workspace_owns(root: &Path, dir: &Path) -> bool {
    let Some(manifest) = read_toml(&dir.join("Cargo.toml")) else { return false };
    if manifest.contains_key("workspace") {
        return false;
    }
    dir.ancestors()
        .skip(1)
        .take_while(|parent| parent.starts_with(root))
        .find_map(|parent| {
            let manifest = read_toml(&parent.join("Cargo.toml"))?;
            let workspace = manifest.get("workspace")?;
            let excluded = string_list(workspace.get("exclude"));
            Some(
                !excluded.iter().any(|excluded| dir.starts_with(parent.join(excluded)))
                    && !expand_members(parent, &excluded, "Cargo.toml")
                        .iter()
                        .any(|excluded| dir.starts_with(excluded)),
            )
        })
        .unwrap_or(false)
}

fn config(id: impl Into<String>, name: impl Into<String>, kind: &str, command: &str, args: &[&str]) -> RunConfig {
    RunConfig {
        id: id.into(),
        name: name.into(),
        kind: kind.to_owned(),
        command: command.to_owned(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        cwd: None,
        env: BTreeMap::new(),
        detected: true,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

trait ConfigExt {
    fn test(self) -> Self;
    fn debug(self, adapter: &str) -> Self;
    fn in_dir(self, dir: Option<PathBuf>) -> Self;
}

impl ConfigExt for RunConfig {
    fn test(mut self) -> Self {
        self.is_test = true;
        self
    }
    fn debug(mut self, adapter: &str) -> Self {
        self.debug_adapter = Some(adapter.to_owned());
        self
    }
    fn in_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.cwd = dir.map(Into::into);
        self
    }
}

fn read(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

fn read_json(path: &Path) -> Option<Json> {
    serde_json::from_str(&read(path)?).ok()
}

fn read_toml(path: &Path) -> Option<toml::Table> {
    read(path)?.parse::<toml::Table>().ok()
}

fn first_existing(root: &Path, names: &[&str]) -> Option<PathBuf> {
    names.iter().map(|n| root.join(n)).find(|p| p.is_file())
}

fn relative(root: &Path, dir: &Path) -> PathBuf {
    dir.strip_prefix(root).map(Path::to_path_buf).unwrap_or_else(|_| dir.to_path_buf())
}

// ---------------------------------------------------------------- cargo

fn string_list(v: Option<&toml::Value>) -> Vec<String> {
    v.and_then(toml::Value::as_array)
        .map(|a| a.iter().filter_map(toml::Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default()
}

// ---------------------------------------------------------------- gradle / maven

pub(crate) fn wrapper(root: &Path, unix: &str, windows: &str, fallback: &str) -> String {
    if cfg!(windows) {
        if root.join(windows).is_file() {
            return windows.to_owned();
        }
    } else if root.join(unix).is_file() {
        return format!("./{unix}");
    }
    fallback.to_owned()
}

/// Root build file plus one level of subproject build files.
fn collect_texts(root: &Path, names: &[&str]) -> Option<String> {
    let mut text = names.iter().find_map(|n| read(&root.join(n)))?;
    for dir in ide_core::project_roots::children(root) {
        for name in names {
            if let Some(t) = read(&dir.join(name)) {
                text.push('\n');
                text.push_str(&t);
            }
        }
    }
    Some(text)
}

fn applies_application_plugin(text: &str) -> bool {
    text.lines().any(|line| {
        let compact: String =
            line.split("//").next().unwrap_or_default().chars().filter(|c| !c.is_whitespace()).collect();
        compact == "application"
            || compact.starts_with("application{")
            || ["id'application'", "id\"application\"", "id(\"application\")", "id('application')"]
                .iter()
                .any(|p| compact.contains(p))
            || ["plugin:'application'", "plugin:\"application\"", "plugin=\"application\""]
                .iter()
                .any(|p| compact.contains(p))
    })
}

/// A Flutter app: depends on the SDK and has the conventional entry point (packages have none).
fn is_flutter_app(root: &Path) -> bool {
    root.join("lib/main.dart").is_file()
        && read(&root.join("pubspec.yaml")).is_some_and(|pubspec| pubspec.contains("sdk: flutter"))
}

/// Whether the project at `root` lists no detected configuration of `kind`: like IDEA, a project
/// shows the defaults of its type. A Flutter app has `android/` Gradle builds, CMake projects in
/// `linux/` and `windows/`, Xcode projects in `ios/` and `macos/`, and often a `justfile` or
/// `Makefile`, that are not its run configurations; they stay available to add.
pub(crate) fn hides_detected_kind(root: &Path, kind: &str) -> bool {
    (matches!(kind, "gradle" | "just" | "make" | "xcode") || kind == "cmake" || kind.starts_with("cmake-"))
        && is_flutter_app(root)
}

fn detect_flutter(root: &Path, out: &mut Vec<RunConfig>) {
    if is_flutter_app(root) {
        out.push(
            config("flutter:run", "flutter run", "flutter", "flutter", &["run", "-t", "lib/main.dart"]).debug("dart"),
        );
    }
}

fn detect_just(root: &Path, out: &mut Vec<RunConfig>) {
    let Some(path) = first_existing(root, &["justfile", "Justfile", ".justfile"]) else { return };
    let Some(src) = read(&path) else { return };
    for recipe in just_recipes(&src) {
        let mut c = config(format!("just:{recipe}"), format!("just {recipe}"), "just", "just", &[&recipe]);
        if recipe == "test" {
            c = c.test();
        }
        out.push(c);
    }
}
