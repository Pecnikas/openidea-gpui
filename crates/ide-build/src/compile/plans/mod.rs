//! Which commands build a project, a folder or a file.

pub(super) mod android;
pub mod compdb;
pub(super) mod dotnet;
pub(super) mod go;
mod jvm;
pub(super) mod maven;
pub(super) mod modules;
pub(super) mod native;
pub(super) mod tsc_watch;

use super::{BuildKind, BuildPlan, BuildStep, BuildSystem};
use crate::BuildModel;
use crate::compile::output::normalize;
use crate::compile::output::parse::Format;
use dotnet::{dotnet_steps, dotnet_target};
use go::{go_steps, has_build_script};
use ide_core::settings::CMakeProfile;
use ide_core::{CancellationToken, IdeError, IdeResult};
use jvm::{gradle_steps, sbt_project_for_module, sbt_steps};
use maven::maven_steps;
use native::{MAKEFILES, cmake_steps, make_steps, meson_steps};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------- planning

fn has(dir: &Path, names: &[&str]) -> bool {
    names.iter().any(|n| dir.join(n).is_file())
}

fn detect_dir(dir: &Path, model: &BuildModel, root: &Path) -> Option<BuildSystem> {
    let rel = rel_str(root, dir);
    if model.maven.as_ref().is_some_and(|m| m.projects.iter().any(|p| p.dir == rel)) || has(dir, &["pom.xml"]) {
        Some(BuildSystem::Maven)
    } else if model.gradle_for_module(root, dir).is_some()
        || has(dir, &["build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"])
    {
        Some(BuildSystem::Gradle)
    } else if sbt_project_for_module(root, model, dir).is_some() || has(dir, &["build.sbt"]) {
        Some(BuildSystem::Sbt)
    } else if dotnet_target(dir).is_some() {
        Some(BuildSystem::Dotnet)
    } else if has(dir, &["Cargo.toml"]) {
        Some(BuildSystem::Cargo)
    } else if has(dir, &["go.mod", "go.work"]) {
        Some(BuildSystem::Go)
    } else if has(dir, &["tsconfig.json", "package.json"]) {
        Some(BuildSystem::TypeScript)
    } else if has(dir, &["Package.swift"]) {
        Some(BuildSystem::SwiftPm)
    } else if has(dir, &["CMakeLists.txt"]) {
        Some(BuildSystem::CMake)
    } else if has(dir, &["meson.build"]) {
        Some(BuildSystem::Meson)
    } else if has(dir, MAKEFILES) {
        Some(BuildSystem::Make)
    } else {
        None
    }
}

/// Resolves a workspace-relative or absolute directory with native path separators.
pub(super) fn subdir(root: &Path, rel: &str) -> PathBuf {
    root.join(rel).components().collect()
}

pub(super) fn rel_str(root: &Path, dir: &Path) -> String {
    dir.strip_prefix(root).unwrap_or(dir).to_string_lossy().replace('\\', "/")
}

/// Directories from `file`'s folder up to `root` (inclusive).
fn ancestors_within<'a>(root: &'a Path, file: &'a Path) -> impl Iterator<Item = &'a Path> {
    let start = if file.is_dir() { Some(file) } else { file.parent() };
    start.into_iter().flat_map(Path::ancestors).take_while(move |d| d.starts_with(root))
}

/// Narrows a Maven `Build` of the project to the modules changed since the last one.
pub struct Narrowing<'a> {
    /// Holds the records of the last build.
    pub cache: &'a Path,
    /// Set by [`plan`] when it narrows: the inputs of the modules left out. What earlier builds reported in
    /// these files still holds, and this build won't report it again.
    pub unchanged: HashSet<PathBuf>,
}

/// The build of `root`, or of the module containing `file` (Build Module / Recompile).
/// `cmake`: the CMake profiles of the settings (the first one is built), if any.
/// Without `narrowing`, a project build runs every module.
pub fn plan(
    root: &Path,
    model: &BuildModel,
    kind: BuildKind,
    file: Option<&Path>,
    cmake: Option<&[CMakeProfile]>,
    narrowing: Option<&mut Narrowing>,
    cancel: &CancellationToken,
) -> IdeResult<BuildPlan> {
    let project_name = root.file_name().map_or_else(|| "project".to_owned(), |n| n.to_string_lossy().into_owned());
    let module_dir = match file {
        Some(f) => {
            let maven_dirs = model.maven.iter().flat_map(|m| m.projects.iter().map(|p| normalize(&root.join(&p.dir))));
            let gradle_dirs = model.gradle.iter().flat_map(|g| {
                std::iter::once(normalize(&root.join(&g.dir)))
                    .chain(g.projects.iter().map(|p| normalize(&root.join(&p.dir))))
            });
            let sbt_dirs = model.sbt.iter().flat_map(|b| {
                let build_dir = root.join(&b.dir);
                std::iter::once(normalize(&build_dir))
                    .chain(b.projects.iter().map(move |p| normalize(&build_dir.join(&p.dir))))
            });
            let scope = maven_dirs
                .chain(gradle_dirs)
                .chain(sbt_dirs)
                .filter(|dir| f.starts_with(dir))
                .max_by_key(|dir| dir.components().count())
                .unwrap_or_else(|| root.to_path_buf());
            let dir = ancestors_within(&scope, f)
                .find(|d| detect_dir(d, model, root).is_some())
                .ok_or_else(|| IdeError::not_found(format!("{} is not in a module", f.display())))?;
            Some(dir.to_path_buf())
        }
        None => None,
    };
    let dir = module_dir.clone().unwrap_or_else(|| root.to_path_buf());
    let has_gradle = !model.gradle.is_empty();
    let has_maven = model.maven.as_ref().is_some_and(|m| !m.projects.is_empty());
    let has_sbt = !model.sbt.is_empty();
    // A root `package.json` that only holds scripts compiles nothing: the builds below it do.
    let scripts_only = module_dir.is_none() && (has_gradle || has_maven || has_sbt) && !has(&dir, &["tsconfig.json"]);
    let direct_system =
        detect_dir(&dir, model, root).filter(|system| !(scripts_only && *system == BuildSystem::TypeScript));
    // A folder of sibling projects has no build file itself; build every discovered project in it.
    let system = direct_system
        .or(has_gradle.then_some(BuildSystem::Gradle))
        .or(has_maven.then_some(BuildSystem::Maven))
        .or(has_sbt.then_some(BuildSystem::Sbt))
        .ok_or_else(|| {
            IdeError::not_found(
                "no supported build system (Maven, Gradle, sbt, .NET, Cargo, Go, Swift Package Manager, TypeScript, \
                 CMake, Meson, Make) found",
            )
        })?;
    let module = module_dir.as_deref().filter(|d| *d != root);
    let title = match module {
        Some(d) => format!(
            "{}: build module '{}'",
            project_name,
            d.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())
        ),
        None => project_name,
    };
    let steps = if module_dir.is_none()
        && direct_system.is_none()
        && (has_gradle as u8 + has_maven as u8 + has_sbt as u8) > 1
    {
        let mut combined = Vec::new();
        if has_gradle {
            combined.extend(gradle_steps(root, model, kind, None)?);
        }
        if has_maven {
            combined.extend(maven_steps(root, model, kind, None, narrowing, cancel)?);
        }
        if has_sbt {
            combined.extend(sbt_steps(root, model, kind, None));
        }
        combined
    } else {
        match system {
            BuildSystem::Maven => maven_steps(root, model, kind, module_dir.as_deref(), narrowing, cancel)?,
            BuildSystem::Gradle => gradle_steps(root, model, kind, module_dir.as_deref())?,
            BuildSystem::Sbt => sbt_steps(root, model, kind, module_dir.as_deref()),
            BuildSystem::Cargo => cargo_steps(&dir, kind),
            // Go builds the file's package (a module holds many); a directory target builds itself.
            BuildSystem::Go => {
                let pkg = file.map(|f| if f.is_dir() { f } else { f.parent().unwrap_or(f) }).unwrap_or(&dir);
                go_steps(pkg, kind)?
            }
            BuildSystem::TypeScript => ts_steps(&dir, kind),
            BuildSystem::CMake => cmake_steps(&dir, kind, cmake.and_then(<[_]>::first)),
            BuildSystem::Meson => meson_steps(&dir, kind),
            BuildSystem::Make => make_steps(&dir, kind),
            BuildSystem::Dotnet => dotnet_steps(&dir, kind, file)?,
            BuildSystem::SwiftPm => swiftpm_steps(&dir, kind),
            // Never detected from a folder: it comes from the Project Structure (`structure_plan`).
            BuildSystem::Javac => return Err(IdeError::invalid("no build tool to run")),
        }
    };
    Ok(BuildPlan { system, title, steps })
}

fn cargo_steps(dir: &Path, kind: BuildKind) -> Vec<BuildStep> {
    let build = |release: bool| {
        let mut args = vec!["build", "--all-targets", "--message-format=json"];
        if release {
            args = vec!["build", "--release", "--message-format=json"];
        }
        args.extend(["--manifest-path", "Cargo.toml"]);
        BuildStep::new("cargo", &args, dir, Format::Cargo)
    };
    match kind {
        BuildKind::Build => vec![build(false)],
        BuildKind::Rebuild => {
            vec![BuildStep::new("cargo", &["clean", "--manifest-path", "Cargo.toml"], dir, Format::Cargo), build(false)]
        }
        BuildKind::Artifacts => vec![build(true)],
    }
}

/// AppCode's Build Project for a Swift package: every target, tests included, as `swift test`
/// would build them. Artifacts is a release build of the products.
fn swiftpm_steps(dir: &Path, kind: BuildKind) -> Vec<BuildStep> {
    let build = BuildStep::new("swift", &["build", "--build-tests"], dir, Format::Swift);
    match kind {
        BuildKind::Build => vec![build],
        BuildKind::Rebuild => vec![BuildStep::new("swift", &["package", "clean"], dir, Format::Swift), build],
        BuildKind::Artifacts => vec![BuildStep::new("swift", &["build", "-c", "release"], dir, Format::Swift)],
    }
}

fn ts_steps(dir: &Path, kind: BuildKind) -> Vec<BuildStep> {
    let script = has_build_script(dir);
    if script && (kind == BuildKind::Artifacts || !dir.join("tsconfig.json").is_file()) {
        return vec![BuildStep::new(
            ide_core::project_roots::package_manager(dir),
            &["run", "build"],
            dir,
            Format::Tsc,
        )];
    }
    let local = dir.ancestors().map(|d| d.join("node_modules/.bin/tsc")).find(|p| p.is_file());
    let program = local.map_or_else(|| "tsc".to_owned(), |p| p.to_string_lossy().into_owned());
    vec![BuildStep::new(program, &["--noEmit", "--pretty", "false", "-p", "."], dir, Format::Tsc)]
}
