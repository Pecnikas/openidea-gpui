//! Syncing Gradle builds.

use super::{SyncOptions, SyncProgress, command_line, read_cache, run, without_gradle_progress, write_cache};
use crate::gradle;
use crate::gradle::{GradleModel, GradleTask, ReportedProject, parse_reported_projects};
use crate::process::Output;
use crate::sync::errors::{error_summary, truncation_note};
use crate::sync::maven::now_ms;
use ide_core::{CancellationToken, IdeError, IdeResult};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct GradleCache {
    pub(super) hash: String,
    pub(super) at_ms: f64,
    pub(super) error: Option<String>,
    pub(super) tasks: Vec<(String, GradleTask)>,
    /// The projects as Gradle evaluated them; empty in caches from before they were read.
    #[serde(default)]
    pub(super) projects: Vec<ReportedProject>,
    /// The projects report how their resources are processed; older caches are stale.
    #[serde(default)]
    pub(super) resources: bool,
    /// `tasks` has those of included builds; older caches are stale when there is one.
    #[serde(default)]
    pub(super) included_tasks: bool,
    /// The projects report their Kotlin Multiplatform model; older caches are stale.
    #[serde(default)]
    pub(super) kotlin: bool,
    /// The source sets report the `Test` tasks running them; older caches are stale.
    #[serde(default)]
    pub(super) test_tasks: bool,
    /// The projects report their Android model (an ordinary project has none); older caches are stale.
    #[serde(default)]
    pub(super) android: bool,
    /// After a failed sync, the Android modules of the last successful one.
    #[serde(default)]
    pub(super) last_android: Vec<ReportedProject>,
}

/// Init script printing every project, its source sets and Java version once configured.
pub(super) const MODEL_INIT_SCRIPT: &str = include_str!("../gradle/scripts/model.gradle");

pub(super) const GRADLE_CACHE: &str = "gradle.json";

/// Identifies the scripts run with Isolated Projects kept: a build they failed on is tried again with newer ones.
fn isolated_scripts_key() -> String {
    let text = format!("{MODEL_INIT_SCRIPT}{}", gradle::CANONICAL_PATHS_SCRIPT);
    let hash = text.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3));
    format!("{hash:016x}")
}

/// Written by a sync that failed with Isolated Projects kept: the scripts and the build files' hash.
const ISOLATED_FAILED: &str = "isolated-failed";

/// Hashes the build files of the projects `projects` (a sync's report) adds to the build's settings,
/// whatever model the caller loaded: the writing sync, the next sync and the probe see the same set.
fn isolated_failed_stamp(root: &Path, dir: &str, projects: &[ReportedProject]) -> Option<String> {
    let mut model = gradle::load_build(root, Path::new(dir))?;
    gradle::merge_reported_projects(root, &mut model, projects);
    Some(format!("{} {}", isolated_scripts_key(), hash_gradle_files(&gradle::build_files(root, &model))))
}

/// Whether the last sync of this build failed with Isolated Projects kept and its build files haven't
/// changed since: the sync and the classpath probe then go straight to today's arguments.
pub(crate) fn isolated_projects_failed(root: &Path, cache: &Path, model: &GradleModel) -> bool {
    let cache = gradle::cache_dir(cache, &model.dir);
    std::fs::read_to_string(cache.join(ISOLATED_FAILED))
        .is_ok_and(|stamp| Some(stamp) == isolated_failed_stamp(root, &model.dir, &reported_gradle_projects(&cache)))
}

/// Like IDEA's auto-import CRC: editing a comment or reformatting a build script
/// does not make the last sync stale.
pub(crate) fn hash_gradle_files(files: &[PathBuf]) -> String {
    hash_contents(files, |f| {
        let text = std::fs::read_to_string(f).unwrap_or_default();
        let script = f.extension().is_some_and(|e| e == "gradle" || e == "kts");
        if script { gradle::script_fingerprint(&text) } else { text }.into_bytes()
    })
}

pub(super) fn hash_contents(files: &[PathBuf], read: impl Fn(&Path) -> Vec<u8>) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut feed = |bytes: &[u8]| {
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x100000001b3);
        }
    };
    for f in files {
        feed(f.to_string_lossy().as_bytes());
        feed(&[0]);
        feed(&read(f));
        feed(&[0]);
    }
    format!("{h:016x}")
}

/// Where the `settings.xml` of the Maven installation of `program` can be.
pub(super) fn installed_settings(program: &Path) -> Vec<PathBuf> {
    let home = dunce::canonicalize(program).ok().and_then(|p| Some(p.parent()?.parent()?.to_path_buf()));
    home.iter().flat_map(|home| ["conf", "libexec/conf"].map(|c| home.join(c).join("settings.xml"))).collect()
}

/// The projects of the last Gradle sync; after a failed one, the Android modules of the last
/// successful sync, so their variants, devices and source roots stay available.
/// Parsed once per change of the cache file (modification time and size): content and source
/// roots are read on hot paths (every references search, Find in Files, repository scans).
pub fn reported_gradle_projects(cache_dir: &Path) -> Arc<Vec<ReportedProject>> {
    reported_gradle_cache(cache_dir).0
}

/// What the last Gradle sync of a build says of its Android modules: `Some(true)` when it reported
/// one (or a failed sync kept one), `Some(false)` when a successful sync that read the Android
/// model reported none, `None` when it can't tell (no sync, a failed first one, an older cache).
pub fn reported_android(cache_dir: &Path) -> Option<bool> {
    let (projects, model_read) = reported_gradle_cache(cache_dir);
    if projects.iter().any(|p| p.android.is_some()) { Some(true) } else { model_read.then_some(false) }
}

/// The reported projects, and whether a successful sync that read the Android model reported them.
fn reported_gradle_cache(cache_dir: &Path) -> (Arc<Vec<ReportedProject>>, bool) {
    type Memo = HashMap<PathBuf, (Option<SystemTime>, u64, Arc<Vec<ReportedProject>>, bool)>;
    static MEMO: LazyLock<Mutex<Memo>> = LazyLock::new(Default::default);
    let path = cache_dir.join(GRADLE_CACHE);
    let Ok(meta) = std::fs::metadata(&path) else {
        MEMO.lock().unwrap_or_else(|e| e.into_inner()).remove(&path);
        return (Arc::default(), false);
    };
    let stamp = (meta.modified().ok(), meta.len());
    let mut memo = MEMO.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((modified, len, projects, model_read)) = memo.get(&path)
        && (*modified, *len) == stamp
    {
        return (projects.clone(), *model_read);
    }
    let (projects, model_read) = read_cache::<GradleCache>(cache_dir, GRADLE_CACHE).map_or_else(
        || (Vec::new(), false),
        |c| {
            if c.projects.is_empty() { (c.last_android, false) } else { (c.projects, c.android && c.error.is_none()) }
        },
    );
    let projects = Arc::new(projects);
    memo.insert(path, (stamp.0, stamp.1, projects.clone(), model_read));
    (projects, model_read)
}

/// Merges the cached task list into `model`.
pub fn apply_gradle_cache(root: &Path, cache_dir: &Path, model: &mut GradleModel) {
    let Some(cache) = read_cache::<GradleCache>(cache_dir, GRADLE_CACHE) else { return };
    gradle::merge_reported_projects(root, model, &cache.projects);
    gradle::restore_projects(root, model, &cache.last_android);
    if !cache.tasks.is_empty() {
        for p in &mut model.projects {
            let tasks: Vec<GradleTask> =
                cache.tasks.iter().filter(|(path, _)| *path == p.path).map(|(_, t)| t.clone()).collect();
            if !tasks.is_empty() {
                p.tasks = tasks;
            }
        }
    }
    // A successful sync from before projects were cached has not seen computed includes,
    // nor, before resources were read, which launches need Gradle to process them, nor, before
    // test tasks were read, which task runs the tests of a test suite.
    // Nor, before they were read, the tasks of included builds, nor the Android modules and their build
    // variants (asked of Android builds only: every other one would offer a reload it doesn't need), nor,
    // before they were read, which variants have unit tests.
    let has_included_tasks = |p: &ReportedProject| p.build.as_ref().is_some_and(|b| !b.ends_with(":buildSrc"));
    let no_unit_test_tasks =
        |p: &ReportedProject| p.android.as_ref().is_some_and(|android| android.unit_test_tasks.is_none());
    let outdated = cache.error.is_none()
        && (cache.projects.is_empty()
            || !cache.resources
            || !cache.kotlin
            || !cache.test_tasks
            || (!cache.included_tasks && cache.projects.iter().any(has_included_tasks))
            || (!cache.android && gradle::android_plugin::build_names_android_plugin(&root.join(&model.dir)))
            || cache.projects.iter().any(no_unit_test_tasks));
    model.synced_at = Some(cache.at_ms);
    model.sync_error = cache.error;
    model.stale = outdated || cache.hash != hash_gradle_files(&gradle::build_files(root, model));
}

/// Runs `gradle tasks --all` and caches the task list.
pub fn sync_gradle(
    root: &Path,
    cache_dir: &Path,
    options: &SyncOptions,
    cancel: &CancellationToken,
    progress: &dyn Fn(SyncProgress),
) -> IdeResult<()> {
    let model = gradle::load(root).ok_or_else(|| IdeError::not_found("no Gradle build in this project"))?;
    sync_gradle_model(root, cache_dir, &model, options, cancel, progress)
}

/// Syncs this exact linked build; another build's task paths and cache cannot interfere.
pub fn sync_gradle_model(
    root: &Path,
    cache_dir: &Path,
    model: &GradleModel,
    options: &SyncOptions,
    cancel: &CancellationToken,
    progress: &dyn Fn(SyncProgress),
) -> IdeResult<()> {
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    crate::build_turn::with_build_slot(
        root,
        cancel,
        || progress(SyncProgress::step("Waiting for the running build of this project", None)),
        || sync_gradle_model_locked(root, cache_dir, model, options, cancel, progress),
    )
}

fn sync_gradle_model_locked(
    root: &Path,
    cache_dir: &Path,
    model: &GradleModel,
    options: &SyncOptions,
    cancel: &CancellationToken,
    progress: &dyn Fn(SyncProgress),
) -> IdeResult<()> {
    let known_failing = isolated_projects_failed(root, cache_dir, model);
    let mut model = model.clone();
    let cache_dir = gradle::cache_dir(cache_dir, &model.dir);
    std::fs::create_dir_all(&cache_dir)?;
    let build_dir = root.join(&model.dir);
    let unavailable = std::cell::Cell::new(false);
    progress(SyncProgress::step("Loading Gradle tasks", None));
    // `per_project`: the build enables Isolated Projects and keeps it, with the configuration cache.
    let attempt = |per_project: bool| -> IdeResult<Output> {
        let extra = if per_project { gradle::CANONICAL_PATHS_SCRIPT } else { "" };
        // Apart: another sync of this build may be reading the other version.
        let init_script =
            cache_dir.join(if per_project { "openidea-model-isolated.gradle" } else { "openidea-model.gradle" });
        std::fs::write(&init_script, format!("{MODEL_INIT_SCRIPT}{extra}"))?;
        // Not `-q`: the lifecycle lines (configured projects, downloads) are what the output shows.
        let mut args: Vec<String> = vec!["--console=plain".into()];
        if per_project {
            args.push(gradle::ISOLATED_PROJECTS_ARG.into());
        } else {
            // The init script reports the evaluated projects, even when a build enables the configuration cache.
            args.extend(gradle::NO_CONFIGURATION_CACHE.map(String::from));
            args.extend(gradle::no_isolated_projects(&build_dir, &options.env));
        }
        args.extend([
            "--init-script".into(),
            init_script.to_string_lossy().into_owned(),
            "tasks".into(),
            "--all".into(),
        ]);
        if options.offline {
            args.push("--offline".into());
        }
        let command = options.gradle_command.as_deref().unwrap_or(&model.command);
        progress(SyncProgress::line(command_line(command, &args)));
        let ran = run(command, &args, &build_dir, &options.env, cancel, |line| {
            // The model the init script reports is data for the parser, not something to read.
            if !line.starts_with(gradle::MODEL_LINE) {
                progress(SyncProgress::line(line));
            }
        });
        match ran {
            Ok(mut out) => {
                out.text = without_gradle_progress(&out.text);
                Ok(out)
            }
            Err(_) if cancel.is_cancelled() => Err(IdeError::cancelled()),
            Err(error) if error.kind == ide_core::error::ErrorKind::Unavailable => {
                progress(SyncProgress::line(&error.message));
                unavailable.set(true);
                Ok(Output { success: false, text: error.message, truncated: false })
            }
            Err(error) => Err(error),
        }
    };
    let isolated = gradle::enables_isolated_projects(&build_dir, &options.env);
    let mut out = attempt(isolated && !known_failing)?;
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let mut isolated_failed = false;
    // No report with Isolated Projects kept (a Gradle too old for the script, a build that disables
    // `tasks`, a violation of its own, a broken build): read it with Isolated Projects off.
    // Remembered until the build files change, so a failing build pays for the second run once.
    if isolated && !known_failing && (!out.success || parse_reported_projects(&out.text).is_empty()) {
        isolated_failed = !unavailable.get();
        out = attempt(false)?;
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
    }
    let projects = if out.success { parse_reported_projects(&out.text) } else { Vec::new() };
    // Hash the build files of the reported projects, or the model is stale right after the sync.
    gradle::merge_reported_projects(root, &mut model, &projects);
    // Read and replaced in one go: a sync of another window that succeeded meanwhile is the last one.
    static COMMIT: Mutex<()> = Mutex::new(());
    let _commit = COMMIT.lock().unwrap_or_else(|e| e.into_inner());
    let last_android = if out.success {
        Vec::new()
    } else {
        // A module whose folder is gone (moved, deleted) is not one to keep.
        let kept = |p: &&ReportedProject| p.android.is_some() && Path::new(&p.dir).is_dir();
        reported_gradle_projects(&cache_dir).iter().filter(kept).cloned().collect()
    };
    if !out.success {
        // Hash what `apply_gradle_cache` will see: the scripts as read, plus the modules kept.
        let dir = PathBuf::from(&model.dir);
        model = gradle::load_build(root, &dir).unwrap_or(model);
        gradle::restore_projects(root, &mut model, &last_android);
    }
    let cache = GradleCache {
        hash: hash_gradle_files(&gradle::build_files(root, &model)),
        at_ms: now_ms(),
        error: if !out.success { Some(error_summary(&out)) } else { truncation_note(&out) },
        tasks: if out.success {
            let mut tasks = gradle::parse_tasks(&out.text);
            tasks.extend(gradle::parse_reported_tasks(&out.text));
            tasks
        } else {
            Vec::new()
        },
        projects,
        resources: true,
        kotlin: true,
        test_tasks: true,
        included_tasks: true,
        android: true,
        last_android,
    };
    write_cache(&cache_dir, GRADLE_CACHE, &cache)?;
    // A fallback alone tells us nothing about isolated mode. Keep the original stamp so a
    // changed or missing project report invalidates it on the next sync or probe.
    if isolated && known_failing {
        return Ok(());
    }
    let stamp = cache_dir.join(ISOLATED_FAILED);
    // The projects as `isolated_projects_failed` reads them: a failed sync keeps the last Android modules.
    let reported = if cache.projects.is_empty() { &cache.last_android } else { &cache.projects };
    match isolated_failed.then(|| isolated_failed_stamp(root, &model.dir, reported)).flatten() {
        Some(text) => std::fs::write(&stamp, text)?,
        None => {
            let _ = std::fs::remove_file(&stamp);
        }
    }
    Ok(())
}
