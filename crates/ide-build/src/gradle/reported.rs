//! What Gradle itself reported in the last sync.

use super::{
    BUILD_FILES, GradleModel, GradleProject, GradleTask, KotlinProject, default_tasks, read_first, rel, test_tasks,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The project `path` in `pdir`, with the default tasks of its build script.
/// Outside `root` the directory stays absolute (`rel` falls back).
pub(super) fn project_at(root: &Path, path: String, name: String, pdir: &Path) -> GradleProject {
    let script = read_first(pdir, BUILD_FILES);
    let tasks = default_tasks(path == ":", script.as_ref().map(|(_, t)| t.as_str()).unwrap_or_default());
    GradleProject {
        build_file: script.map(|(n, _)| rel(root, &pdir.join(n))),
        dir: rel(root, pdir),
        path,
        name,
        tasks,
        resolvable_configurations: None,
        build: None,
        kotlin: None,
        test_tasks: None,
        android: false,
        android_variant: None,
    }
}

/// A project as Gradle evaluated it (the sync's init script, `gradle/scripts/model.gradle`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportedProject {
    pub path: String,
    /// Absolute, canonical.
    pub dir: String,
    /// Absolute output folder (`layout.buildDirectory`).
    #[serde(default)]
    pub build_dir: Option<String>,
    #[serde(default)]
    pub source_sets: Vec<ReportedSourceSet>,
    #[serde(default)]
    pub resolvable_configurations: Option<Vec<String>>,
    /// Toolchain language version, else target compatibility.
    #[serde(default)]
    pub java: Option<u32>,
    /// Identity path of the nested build (included build, buildSrc) reporting the project.
    #[serde(default)]
    pub build: Option<String>,
    /// Set for a Kotlin Multiplatform project.
    #[serde(default)]
    pub kotlin: Option<KotlinProject>,
    /// The Android Gradle plugin's model, for Android modules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android: Option<crate::gradle::reported_android::ReportedAndroid>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ReportedSourceSet {
    pub name: String,
    pub test: bool,
    /// Absolute source folders (Java, Kotlin, Groovy, …), which need not exist.
    #[serde(default)]
    pub src: Vec<String>,
    /// Absolute resource folders.
    #[serde(default)]
    pub res: Vec<String>,
    /// Set when Gradle changes the resources while copying them (filters, `expand`, renames,
    /// includes / excludes, extra sources), which the Java language server's copy does not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processed: Option<ProcessedResources>,
    /// The `Test` tasks whose `testClassesDirs` hold the set's classes.
    #[serde(default, rename = "testTasks", skip_serializing_if = "Vec::is_empty")]
    pub test_tasks: Vec<String>,
}

/// The task that copies a source set's resources, and where it writes them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessedResources {
    /// Task name in its project (`processResources`).
    pub task: String,
    /// Absolute output folder.
    pub dir: String,
}

pub(crate) const MODEL_LINE: &str = "@openidea-model\t";

/// The projects printed by `gradle/scripts/model.gradle`; malformed lines are skipped.
pub fn parse_reported_projects(output: &str) -> Vec<ReportedProject> {
    output.lines().filter_map(|l| serde_json::from_str(l.trim_end().strip_prefix(MODEL_LINE)?).ok()).collect()
}

/// `(project path, task)` of the included builds' projects printed by `gradle/scripts/model.gradle`:
/// `gradle tasks --all` lists only the root build's. Apart from [`ReportedProject`], which hot
/// paths clone.
pub fn parse_reported_tasks(output: &str) -> Vec<(String, GradleTask)> {
    #[derive(Deserialize)]
    struct Project {
        path: String,
        #[serde(default)]
        tasks: Vec<GradleTask>,
    }
    output
        .lines()
        .filter_map(|l| serde_json::from_str::<Project>(l.trim_end().strip_prefix(MODEL_LINE)?).ok())
        .flat_map(|p| p.tasks.into_iter().map(move |t| (p.path.clone(), t)))
        .collect()
}

/// Records `dir` as `kind` of the project at `owner`: the first role wins, except that any
/// role wins over [`ReportedRoot::Hidden`] (one module's other variant may be another's selected root).
/// `index` holds the first position of each folder in `out`: a large Android build reports tens of
/// thousands, and every search asks for them.
pub(super) fn claim(
    out: &mut Vec<(PathBuf, ReportedRoot, PathBuf)>,
    index: &mut HashMap<PathBuf, usize>,
    dir: PathBuf,
    kind: ReportedRoot,
    owner: &str,
) {
    match index.get(&dir).map(|&i| &mut out[i]) {
        None => {
            index.insert(dir.clone(), out.len());
            out.push((dir, kind, PathBuf::from(owner)));
        }
        Some(entry) if entry.1 == ReportedRoot::Hidden && kind != ReportedRoot::Hidden => {
            *entry = (dir, kind, PathBuf::from(owner));
        }
        Some(_) => {}
    }
}

/// Source roots of the reported source sets: `(absolute folder, role, absolute folder of its project)`.
/// Android modules contribute the folders of the variant `variants` maps their Gradle path to.
pub fn reported_source_roots<'a>(
    reported: impl IntoIterator<Item = &'a ReportedProject>,
    variants: &std::collections::BTreeMap<String, String>,
) -> Vec<(PathBuf, ReportedRoot, PathBuf)> {
    let mut out: Vec<(PathBuf, ReportedRoot, PathBuf)> = Vec::new();
    let mut index = HashMap::new();
    for p in reported {
        if let Some(a) = &p.android
            && let Some(variant) = a.select(variants.get(&p.path).map(String::as_str))
        {
            for (dir, kind) in a.roots(&variant, p.build_dir.as_deref().map(Path::new)) {
                claim(&mut out, &mut index, dir, kind, &p.dir);
            }
        }
        for set in &p.source_sets {
            let (src, res) = if set.test {
                (ReportedRoot::Test, ReportedRoot::TestResources)
            } else {
                (ReportedRoot::Source, ReportedRoot::Resources)
            };
            for (dir, kind) in set.src.iter().map(|d| (d, src)).chain(set.res.iter().map(|d| (d, res))) {
                let dir = PathBuf::from(dir);
                // A folder shared by `main` and another set is `main`'s, as in IDEA.
                claim(&mut out, &mut index, dir, kind, &p.dir);
            }
        }
        // IDEA excludes the build folder of every module.
        if let Some(b) = &p.build_dir {
            index.entry(PathBuf::from(b)).or_insert(out.len());
            out.push((PathBuf::from(b), ReportedRoot::Excluded, PathBuf::from(&p.dir)));
        }
    }
    out
}

/// Role of a folder a Gradle sync reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportedRoot {
    Source,
    Test,
    Resources,
    TestResources,
    Excluded,
    /// Not a root, and not one static detection may guess either: another build variant's folder.
    Hidden,
}

fn reported_project(root: &Path, p: &ReportedProject, name: String) -> GradleProject {
    let mut project = project_at(root, p.path.clone(), name, Path::new(&p.dir));
    // buildSrc is built before the build, never addressable as `:buildSrc:<task>`.
    if p.build.as_deref().is_some_and(|b| b.ends_with(":buildSrc")) {
        project.tasks.clear();
    }
    project.resolvable_configurations = p.resolvable_configurations.clone();
    project.build = p.build.clone();
    project.kotlin = p.kotlin.clone();
    project.test_tasks = Some(test_tasks(root, p));
    project
}

/// Adds the projects of `kept`, from before a failed sync, that the build scripts do not show
/// (a computed `include`).
pub(crate) fn restore_projects(root: &Path, model: &mut GradleModel, kept: &[ReportedProject]) {
    for p in kept {
        if !model.projects.iter().any(|project| project.path == p.path) {
            let name = p.path.rsplit(':').next().unwrap_or_default().to_owned();
            model.projects.push(reported_project(root, p, name));
        }
    }
}

/// Replaces the statically read projects with the ones Gradle reported (root first):
/// settings scripts may compute their projects, which no static reading sees.
pub fn merge_reported_projects(root: &Path, model: &mut GradleModel, reported: &[ReportedProject]) {
    if reported.is_empty() {
        return;
    }
    let root_name = model.projects.iter().find(|p| p.path == ":").map(|p| p.name.clone());
    model.projects = reported
        .iter()
        .map(|p| {
            let name = match p.path.as_str() {
                ":" => root_name.clone().unwrap_or_default(),
                path => path.rsplit(':').next().unwrap_or_default().to_owned(),
            };
            reported_project(root, p, name)
        })
        .collect();
    // Each build reports its projects when it is evaluated (nested builds first).
    model.projects.sort_by(|a, b| a.path.cmp(&b.path));
    // One JDK runs the whole build: the newest any module needs.
    if let Some(v) = reported.iter().filter_map(|p| p.java).max() {
        model.java_version = Some(v);
    }
}
