//! Gradle projects for the Gradle tool window: the project structure from
//! `settings.gradle(.kts)` (read statically) and the task list from
//! `gradle tasks --all` (after a sync; until then the usual tasks of the
//! applied plugins are shown).

pub(crate) mod android_plugin;
mod isolated_projects;
mod linked;
mod reported;
pub(crate) mod reported_android;
mod script;
mod settings;
#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;

use ide_core::gradle::strip_comments;
pub(crate) use isolated_projects::{
    ISOLATED_PROJECTS_ARG, ISOLATED_PROJECTS_SCRIPT, enables_isolated_projects, no_isolated_projects,
};
use linked::{build_dirs, builds, linked_dirs};
pub use linked::{
    explicit_links, external_roots, forget_build_dirs, internal_build_dirs, linked_dirs_cached, linked_project_key,
    normalize_linked_projects, scripts,
};
use reported::project_at;
pub(crate) use reported::{MODEL_LINE, restore_projects};
pub use reported::{
    ProcessedResources, ReportedProject, ReportedRoot, ReportedSourceSet, merge_reported_projects,
    parse_reported_projects, parse_reported_tasks, reported_source_roots,
};
pub use script::{applied_scripts, script_dependencies, script_java_version, script_properties, scripts_of};
pub(crate) use script::{file_properties, project_build_dir};
use serde::{Deserialize, Serialize};
pub use settings::{Settings, parse_settings};
use specta::Type;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
#[cfg(test)]
pub(crate) use testing::{run_test_gradle, test_gradle, write_test_builds};

pub const SETTINGS_FILES: &[&str] = &["settings.gradle.kts", "settings.gradle"];

pub const BUILD_FILES: &[&str] = &["build.gradle.kts", "build.gradle"];

/// Appended to those scripts for such a build.
pub(crate) const CANONICAL_PATHS_SCRIPT: &str = include_str!("scripts/canonical-paths.gradle");

/// Arguments turning the configuration cache off for a step whose init script reads the evaluated
/// projects. Not `--no-configuration-cache`: Gradle before 6.6 doesn't know the option and stops.
/// The property had the second name until 8.1; Gradle 6.5 takes `off` for it but not `false`.
pub(crate) const NO_CONFIGURATION_CACHE: [&str; 2] =
    ["-Dorg.gradle.configuration-cache=false", "-Dorg.gradle.unsafe.configuration-cache=off"];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GradleModel {
    /// Project-relative directory of the build (where `settings.gradle` is); `""` = project root.
    pub dir: String,
    /// The root project first, then subprojects in `include` order.
    pub projects: Vec<GradleProject>,
    pub java_version: Option<u32>,
    /// `gradlew` of the build (absolute), else `gradle`.
    pub command: String,
    /// Environment for runs (`JAVA_HOME`); filled in by the shell.
    pub env: BTreeMap<String, String>,
    /// When the task list was last read from Gradle (Unix ms); `None` = static defaults.
    pub synced_at: Option<f64>,
    pub stale: bool,
    pub sync_error: Option<String>,
    /// Linked in IntelliJ IDEA (`.idea/gradle.xml`) and not found by discovery.
    #[serde(default)]
    #[specta(optional)]
    pub linked_in_idea: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GradleProject {
    /// Gradle path: `:` for the root project, `:app`, `:libs:core`; for a project of a
    /// nested build its identity path (`:lib:core`), which addresses its tasks from the root.
    pub path: String,
    pub name: String,
    /// Project-relative directory.
    pub dir: String,
    /// Project-relative build script, if any.
    pub build_file: Option<String>,
    pub tasks: Vec<GradleTask>,
    /// Configurations Gradle can resolve, or null before Gradle reports the project.
    #[serde(default)]
    #[specta(optional)]
    pub resolvable_configurations: Option<Vec<String>>,
    /// Identity path of the nested build holding the project (`:lib` for `includeBuild`,
    /// `:buildSrc`); null for the opened build.
    #[serde(default)]
    pub build: Option<String>,
    /// Source sets and targets of a Kotlin Multiplatform project, from the last sync.
    #[serde(default)]
    #[specta(optional)]
    pub kotlin: Option<KotlinProject>,
    /// The project's `Test` tasks, or null before Gradle reports the project.
    #[serde(default)]
    #[specta(optional)]
    pub test_tasks: Option<Vec<GradleTestTask>>,
    /// Whether the last sync reported an Android plugin in the project.
    #[serde(default)]
    #[specta(optional)]
    pub android: bool,
    /// The selected build variant of an Android module that has some.
    #[serde(skip)]
    pub android_variant: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct KotlinProject {
    pub sets: Vec<KotlinSourceSet>,
    pub targets: Vec<KotlinTarget>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct KotlinSourceSet {
    pub name: String,
    /// Absolute source folders.
    pub src: Vec<String>,
    pub depends_on: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct KotlinTarget {
    pub name: String,
    /// `jvm`, `androidJvm`, `js`, `wasm`, `native` or `common`.
    pub platform: String,
    /// Kotlin/Native target (`macos_arm64`) of a native target.
    pub konan: Option<String>,
    /// Source sets of the compilations that are no tests (the main one, custom ones, every Android variant), with
    /// the ones they depend on.
    pub sets: Vec<String>,
    /// Source sets of the test compilations, with the ones they depend on.
    pub test_sets: Vec<String>,
    /// Every compilation with its source sets.
    pub compilations: Vec<KotlinCompilation>,
    pub binaries: Vec<NativeBinary>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct KotlinCompilation {
    pub name: String,
    /// The compilation's source sets with the ones they depend on.
    pub sets: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct NativeBinary {
    pub name: String,
    pub build_type: String,
    /// The compilation the binary is linked from.
    pub compilation: String,
    /// The Gradle task running it; null where the plugin makes none.
    pub task: Option<String>,
    pub entry_point: Option<String>,
}

/// A `Test` task and the source folders of the source sets whose test classes it runs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GradleTestTask {
    /// Name in its project (`test`, `integrationTest`).
    pub name: String,
    /// Project-relative.
    pub source_folders: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GradleTask {
    pub name: String,
    /// Lower-case group (`build`, `build setup`, `other`).
    pub group: String,
    pub description: Option<String>,
}

fn task(group: &str, name: &str) -> GradleTask {
    GradleTask { name: name.to_owned(), group: group.to_owned(), description: None }
}

/// `a/b/../c` → `a/c`, without touching the filesystem.
pub(crate) fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir if out.file_name().is_some() => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

/// The first automatically discovered build, for callers operating on one build.
pub fn build_dir(root: &Path) -> Option<PathBuf> {
    build_dirs(root).into_iter().next()
}

fn wrapper(dir: &Path) -> String {
    let name = if cfg!(windows) { "gradlew.bat" } else { "gradlew" };
    if dir.join(name).is_file() {
        return dir.join(name).to_string_lossy().into_owned();
    }
    if cfg!(windows) { "gradle.bat".into() } else { "gradle".into() }
}

pub(crate) fn rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/")
}

/// The tasks Gradle's own plugins add, for display before the first sync.
pub fn default_tasks(is_root: bool, script: &str) -> Vec<GradleTask> {
    let mut out = Vec::new();
    if is_root {
        out.extend([task("build setup", "init"), task("build setup", "wrapper")]);
    }
    for t in [
        "buildEnvironment",
        "dependencies",
        "dependencyInsight",
        "help",
        "javaToolchains",
        "projects",
        "properties",
        "tasks",
    ] {
        out.push(task("help", t));
    }
    let jvm = [
        "java",
        "application",
        "kotlin(",
        "org.jetbrains.kotlin",
        "groovy",
        "scala",
        "org.springframework.boot",
        "war",
    ]
    .iter()
    .any(|k| script.contains(k));
    if jvm {
        for t in ["assemble", "build", "buildDependents", "buildNeeded", "classes", "clean", "jar", "testClasses"] {
            out.push(task("build", t));
        }
        out.extend([task("verification", "check"), task("verification", "test"), task("documentation", "javadoc")]);
    }
    if script.contains("application") {
        out.push(task("application", "run"));
    }
    if script.contains("org.springframework.boot") {
        out.extend([task("application", "bootRun"), task("build", "bootJar")]);
    }
    out
}

/// Reads the Gradle build under `root` (no Gradle run), or `None` when there is none.
fn read_first(d: &Path, names: &[&str]) -> Option<(String, String)> {
    names.iter().find_map(|n| std::fs::read_to_string(d.join(n)).ok().map(|t| (n.to_string(), t)))
}

fn test_tasks(root: &Path, p: &ReportedProject) -> Vec<GradleTestTask> {
    let mut out: Vec<GradleTestTask> = Vec::new();
    for set in &p.source_sets {
        for name in &set.test_tasks {
            let folders = set.src.iter().map(|dir| rel(root, Path::new(dir)));
            match out.iter_mut().find(|t| t.name == *name) {
                Some(task) => task.source_folders.extend(folders),
                None => out.push(GradleTestTask { name: name.clone(), source_folders: folders.collect() }),
            }
        }
    }
    out
}

pub fn load(root: &Path) -> Option<GradleModel> {
    let dir = build_dir(root)?;
    load_build(root, dir.strip_prefix(root).unwrap_or(&dir))
}

/// Loads exactly this build, without searching its child folders.
pub fn load_build(root: &Path, dir: &Path) -> Option<GradleModel> {
    // Linked builds are saved with forward slashes; rebuild the path so the launcher
    // and module folders use the platform's separators.
    let dir: PathBuf = root.join(dir).components().collect();
    if !SETTINGS_FILES.iter().chain(BUILD_FILES).any(|name| dir.join(name).is_file()) {
        return None;
    }
    let settings = read_first(&dir, SETTINGS_FILES).map(|(_, t)| parse_settings(&t)).unwrap_or_default();
    let root_name =
        settings.name.unwrap_or_else(|| dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    let mut projects = vec![project_at(root, ":".into(), root_name, &dir)];
    for path in settings.includes {
        let pdir = match settings.dirs.get(&path) {
            Some(d) => normalize(&dir.join(d)),
            None => dir.join(path.trim_start_matches(':').replace(':', "/")),
        };
        let name = path.rsplit(':').next().unwrap_or_default().to_owned();
        projects.push(project_at(root, path, name, &pdir));
    }
    let java_version = projects
        .iter()
        .filter_map(|p| p.build_file.as_ref())
        .filter_map(|f| std::fs::read_to_string(root.join(f)).ok())
        .find_map(|t| script_java_version(&strip_comments(&t)));
    Some(GradleModel { dir: rel(root, &dir), projects, java_version, command: wrapper(&dir), ..GradleModel::default() })
}

pub fn load_linked(root: &Path, settings: &ide_core::settings::GradleSettings) -> Vec<GradleModel> {
    load_linked_skipping(root, settings, |_| false)
}

/// Keep the directory cache independent of settings. Check discovered paths
/// before reading scripts, leaving explicit links alone.
pub fn load_linked_skipping(
    root: &Path,
    settings: &ide_core::settings::GradleSettings,
    skip_dir: impl Fn(&Path) -> bool,
) -> Vec<GradleModel> {
    if settings.linked_projects.is_some() {
        return linked_dirs(root, settings).iter().filter_map(|dir| load_build(root, Path::new(dir))).collect();
    }
    let builds = builds(root);
    let discovered = builds.discovered.iter().filter(|dir| *dir == root || !skip_dir(dir));
    let mut models: Vec<GradleModel> = discovered.filter_map(|dir| load_build(root, dir)).collect();
    models.extend(
        builds.idea.iter().filter_map(|dir| Some(GradleModel { linked_in_idea: true, ..load_build(root, dir)? })),
    );
    models
}

/// A build's task paths are local to it, so sync caches must be local to its identity too.
pub fn cache_dir(cache: &Path, build_dir: &str) -> PathBuf {
    if build_dir.is_empty() {
        return cache.to_path_buf();
    }
    cache.join("gradle").join(dir_key(build_dir))
}

/// A folder name standing for the path `dir`.
pub(crate) fn dir_key(dir: &str) -> String {
    let hash = dir.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3));
    format!("{hash:016x}")
}

/// Where the state of the project file or folder `path` is kept: always inside `base`, also when
/// `path` is outside the root (absolute, or through `..`).
pub(crate) fn state_path(base: &Path, path: &str) -> PathBuf {
    if Path::new(path).components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) {
        base.join(path)
    } else {
        base.join("_linked").join(dir_key(path))
    }
}

/// Every settings and build script of the model (for change detection).
pub fn build_files(root: &Path, model: &GradleModel) -> Vec<PathBuf> {
    let dir = root.join(&model.dir);
    let mut out: Vec<PathBuf> = SETTINGS_FILES.iter().map(|f| dir.join(f)).filter(|p| p.is_file()).collect();
    out.extend(model.projects.iter().filter_map(|p| p.build_file.as_ref().map(|f| root.join(f))));
    // Scripts a build script applies are build files too: editing one can change the model.
    for project in &model.projects {
        let Some(file) = project.build_file.as_deref() else { continue };
        let build_dir = project_build_dir(root, model, project);
        let properties = build_dir.join("gradle.properties");
        if properties.is_file() {
            out.push(properties);
        }
        let applied = scripts_of(root, &root.join(&project.dir), &build_dir, Path::new(file));
        out.extend(applied.into_iter().skip(1).map(|(path, _)| path));
    }
    // The settings of each nested build (its root project's folder).
    for p in model.projects.iter().filter(|p| p.build.as_deref() == Some(p.path.as_str())) {
        let nested = root.join(&p.dir);
        out.extend(SETTINGS_FILES.iter().map(|f| nested.join(f)).filter(|f| f.is_file()));
    }
    // What IDEA's auto-import also watches: properties, the wrapper and version catalogs.
    let extra = ["gradle.properties", "gradle/wrapper/gradle-wrapper.properties"].map(|f| dir.join(f));
    out.extend(extra.into_iter().filter(|p| p.is_file()));
    if let Ok(entries) = std::fs::read_dir(dir.join("gradle")) {
        let mut catalogs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.to_string_lossy().ends_with(".versions.toml") && p.is_file())
            .collect();
        catalogs.sort();
        out.extend(catalogs);
    }
    out.sort();
    out.dedup();
    out
}

/// A build script without comments and with whitespace runs collapsed, so editing a
/// comment or reformatting does not make a sync stale (IDEA hashes lexer tokens alike).
pub(crate) fn script_fingerprint(text: &str) -> String {
    strip_comments(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `(project path, task)` from `gradle tasks --all` console output; tasks listed as
/// `app:run` belong to `:app`, unqualified ones to the root project `:`.
pub fn parse_tasks(output: &str) -> Vec<(String, GradleTask)> {
    let lines: Vec<&str> = output.lines().collect();
    let mut out = Vec::new();
    let mut group: Option<String> = None;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim_end();
        let underline = lines.get(i + 1).map(|l| l.trim_end()).unwrap_or_default();
        if !line.is_empty() && underline.len() >= 3 && underline.chars().all(|c| c == '-') && !line.starts_with('-') {
            group = line.strip_suffix(" tasks").map(str::to_lowercase);
            i += 2;
            continue;
        }
        if line.is_empty() {
            group = None;
            i += 1;
            continue;
        }
        if let Some(g) = &group {
            let (name, description) = match line.split_once(" - ") {
                Some((n, d)) => (n.trim(), Some(d.trim().to_owned())),
                None => (line.trim(), None),
            };
            if !name.is_empty() && !name.contains(char::is_whitespace) {
                let (project, task_name) = match name.rsplit_once(':') {
                    Some((p, t)) => (format!(":{}", p.trim_start_matches(':')), t),
                    None => (":".to_owned(), name),
                };
                out.push((project, GradleTask { name: task_name.to_owned(), group: g.clone(), description }));
            }
        }
        i += 1;
    }
    out
}

/// Static fallback until Gradle has reported its tasks.
pub(crate) fn has_war_plugin(script: &str) -> bool {
    let script = strip_comments(script);
    script.split(|c: char| !c.is_alphanumeric() && c != '_').any(|word| word == "war")
}
