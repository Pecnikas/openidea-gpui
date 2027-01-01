//! Builds linked by hand or found in the project.

use super::{BUILD_FILES, SETTINGS_FILES, load_build, read_first, rel};
use ide_core::gradle::strip_comments;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long [`cached_builds`] reuses a walk. Project roots, content roots and the index
/// ask for the builds many times while a project opens; on a network share each walk is
/// thousands of round trips. A build file changing in a project calls [`forget_build_dirs`].
const BUILD_DIRS_TTL: Duration = Duration::from_secs(30);

/// The builds of a project whose settings link none.
#[derive(Clone, Default)]
pub(super) struct Builds {
    pub(super) discovered: Vec<PathBuf>,
    /// Further builds IntelliJ IDEA links ([`idea_links`]), e.g. one nested in a discovered build.
    pub(super) idea: Vec<PathBuf>,
}

type BuildDirsCache = HashMap<PathBuf, (Instant, Builds)>;

static BUILD_DIRS: Mutex<Option<BuildDirsCache>> = Mutex::new(None);

/// Build folders `.idea/gradle.xml` links (`GradleProjectSettings`), without those that hold no
/// build now; in the form [`normalize_linked_projects`] saves them.
fn idea_links(root: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(root.join(".idea/gradle.xml")) else { return Vec::new() };
    let Ok(doc) = roxmltree::Document::parse(&text) else { return Vec::new() };
    let mut out = Vec::new();
    for option in doc.descendants().filter(|n| n.attribute("name") == Some("externalProjectPath")) {
        let Some(value) = option.attribute("value") else { continue };
        let dir = value.replace("$PROJECT_DIR$", &root.to_string_lossy());
        let dir = match dirs::home_dir() {
            Some(home) => dir.replace("$USER_HOME$", &home.to_string_lossy()),
            None => dir,
        };
        for dir in normalize_linked_projects(root, &[dir]).unwrap_or_default() {
            if !out.contains(&dir) {
                out.push(dir);
            }
        }
    }
    out
}

pub(super) fn build_dirs(root: &Path) -> Vec<PathBuf> {
    let builds = builds(root);
    builds.discovered.into_iter().chain(builds.idea).collect()
}

/// Walks for builds now; the result also refreshes [`cached_builds`].
pub(super) fn builds(root: &Path) -> Builds {
    let markers: Vec<_> = SETTINGS_FILES.iter().chain(BUILD_FILES).copied().collect();
    let discovered = ide_core::project_roots::discover_jvm(root, &markers, |_| false);
    let idea = idea_links(root).into_iter().map(|dir| root.join(dir)).filter(|dir| !discovered.contains(dir)).collect();
    let builds = Builds { discovered, idea };
    let now = Instant::now();
    let mut guard = BUILD_DIRS.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    map.retain(|_, (at, _)| now.duration_since(*at) < BUILD_DIRS_TTL);
    map.insert(root.to_path_buf(), (now, builds.clone()));
    builds
}

pub(super) fn cached_build_dirs(root: &Path) -> Vec<PathBuf> {
    let builds = cached_builds(root);
    builds.discovered.into_iter().chain(builds.idea).collect()
}

fn cached_builds(root: &Path) -> Builds {
    let cached = BUILD_DIRS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(root)).cloned();
    match cached {
        Some((at, builds)) if at.elapsed() < BUILD_DIRS_TTL => builds,
        _ => builds(root),
    }
}

/// Forgets the discovered Gradle builds of `root`, and of folders above or below it
/// (after a build or settings script appeared, changed or was removed there).
pub fn forget_build_dirs(root: &Path) {
    if let Some(map) = BUILD_DIRS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        map.retain(|dir, _| !dir.starts_with(root) && !root.starts_with(dir));
    }
}

/// Project directories outside `root`, outermost only (`../svc`, not also `../svc/sources/app`):
/// the folders IDEA shows as extra top-level module roots.
pub fn external_roots<'a>(root: &Path, dirs: impl IntoIterator<Item = &'a str>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = dirs.into_iter().map(|d| root.join(d)).filter(|d| !d.starts_with(root)).collect();
    dirs.sort();
    dirs.dedup();
    let mut out: Vec<PathBuf> = Vec::new();
    for d in dirs {
        if !out.iter().any(|o| d.starts_with(o)) {
            out.push(d);
        }
    }
    out
}

/// The settings script and the build scripts of the build in `dir` and of the modules it includes,
/// without their comments.
pub fn scripts(dir: &Path) -> Vec<String> {
    let modules = load_build(dir, Path::new("")).map(|b| b.projects).unwrap_or_default();
    let files = modules.into_iter().filter_map(|p| std::fs::read_to_string(dir.join(p.build_file?)).ok());
    read_first(dir, SETTINGS_FILES).map(|(_, text)| text).into_iter().chain(files).map(|t| strip_comments(&t)).collect()
}

/// Validates user-selected build folders and stores a stable, deduplicated identity.
pub fn normalize_linked_projects(root: &Path, dirs: &[String]) -> ide_core::IdeResult<Vec<String>> {
    let root = dunce::canonicalize(root)?;
    let mut out = Vec::new();
    for dir in dirs {
        let path = dunce::canonicalize(root.join(dir))?;
        if !path.is_dir() || !SETTINGS_FILES.iter().chain(BUILD_FILES).any(|name| path.join(name).is_file()) {
            return Err(ide_core::IdeError::invalid(format!("No Gradle build in {}", path.display())));
        }
        let dir = rel(&root, &path);
        if !out.contains(&dir) {
            out.push(dir);
        }
    }
    Ok(out)
}

/// The form `normalize_linked_projects` saves `dir` in, also for a folder that no longer
/// exists, so a path the UI sends (`C:\…` on Windows) matches the saved entry.
pub fn linked_project_key(root: &Path, dir: &str) -> String {
    match (dunce::canonicalize(root), dunce::canonicalize(root.join(dir))) {
        (Ok(root), Ok(path)) => rel(&root, &path),
        _ => dir.replace('\\', "/"),
    }
}

/// Directories of Gradle builds inside `root` (canonical): the linked ones when builds are
/// linked, the discovered ones otherwise. The root build itself (`""`) and builds outside
/// `root` are not listed.
pub fn internal_build_dirs(root: &Path, settings: &ide_core::settings::GradleSettings) -> Vec<PathBuf> {
    let base = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut out = Vec::new();
    for dir in linked_dirs_cached(root, settings) {
        let path = base.join(dir);
        if !crate::may_be_inside(&base, &path) {
            continue;
        }
        let Ok(path) = dunce::canonicalize(path) else { continue };
        if path != base && path.starts_with(&base) && !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

/// Linked build identities without reading their scripts, as of now (a sync, a build).
pub(crate) fn linked_dirs(root: &Path, settings: &ide_core::settings::GradleSettings) -> Vec<String> {
    linked_dirs_from(root, settings, build_dirs)
}

/// [`linked_dirs`] for hot paths (project and index roots): discovered builds are reused for a while.
pub fn linked_dirs_cached(root: &Path, settings: &ide_core::settings::GradleSettings) -> Vec<String> {
    linked_dirs_from(root, settings, cached_build_dirs)
}

/// The build folders to import one by one instead of leaving it to a tool's own discovery: the ones
/// the settings link or, when they link none, all builds once IntelliJ IDEA links one that
/// discovery does not find.
pub fn explicit_links(root: &Path, settings: &ide_core::settings::GradleSettings) -> Option<Vec<String>> {
    settings.linked_projects.clone().or_else(|| {
        let builds = cached_builds(root);
        (!builds.idea.is_empty())
            .then(|| builds.discovered.iter().chain(&builds.idea).map(|dir| rel(root, dir)).collect())
    })
}

fn linked_dirs_from(
    root: &Path,
    settings: &ide_core::settings::GradleSettings,
    discover: fn(&Path) -> Vec<PathBuf>,
) -> Vec<String> {
    match &settings.linked_projects {
        None => discover(root).iter().map(|dir| rel(root, dir)).collect(),
        Some(dirs) => {
            let mut out = Vec::new();
            for dir in dirs {
                if let Ok(dirs) = normalize_linked_projects(root, std::slice::from_ref(dir)) {
                    for dir in dirs {
                        if !out.contains(&dir) {
                            out.push(dir);
                        }
                    }
                }
            }
            out
        }
    }
}
