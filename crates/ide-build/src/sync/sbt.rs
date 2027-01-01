//! Syncing sbt builds.

use super::{SyncOptions, SyncProgress, command_line, read_cache, run, write_cache};
use crate::gradle;
use crate::process::Output;
use crate::sync::errors::{error_summary, truncation_note};
use crate::sync::gradle::hash_contents;
use crate::sync::maven::now_ms;
use ide_core::{CancellationToken, IdeError, IdeResult};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

/// What the sbt report plugin printed for the last sync of one build.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct SbtCache {
    at_ms: f64,
    pub(super) error: Option<String>,
    #[serde(default)]
    pub(super) projects: Vec<crate::sbt::ReportedSbtProject>,
    /// The build files as evaluated ([`hash_sbt_files`]); empty in caches written before it.
    #[serde(default)]
    hash: String,
    /// The resolved dependencies of the projects; empty in caches from before they were read.
    #[serde(default)]
    pub(super) deps: Vec<crate::sbt::ReportedSbtDependencies>,
}

/// Like [`hash_gradle_files`]: a comment or whitespace edit does not make the sync stale.
fn hash_sbt_files(files: &[PathBuf]) -> String {
    hash_contents(files, |f| {
        let text = std::fs::read_to_string(f).unwrap_or_default();
        let script = f.extension().is_some_and(|e| e == "sbt" || e == "scala");
        if script { gradle::script_fingerprint(&text) } else { text }.into_bytes()
    })
}

/// Marks `build` (in `root`) as evaluated and whether its build files changed since.
pub fn apply_sbt_cache(root: &Path, cache_dir: &Path, build: &mut crate::sbt::SbtBuild) {
    let Some(cache) = read_cache::<SbtCache>(&crate::sbt::cache_dir(cache_dir, &build.dir), SBT_CACHE) else {
        return;
    };
    build.synced_at = Some(cache.at_ms);
    build.stale = cache.hash != hash_sbt_files(&crate::sbt::build_files(&root.join(&build.dir)));
}

/// The projects of the last sbt sync of `cache_dir`, memoised on the cache file's mtime and
/// length so the UI's root lookups do not re-read it on every call.
pub fn reported_sbt_projects(cache_dir: &Path) -> Arc<Vec<crate::sbt::ReportedSbtProject>> {
    type Memo = HashMap<PathBuf, (Option<SystemTime>, u64, Arc<Vec<crate::sbt::ReportedSbtProject>>)>;
    static MEMO: LazyLock<Mutex<Memo>> = LazyLock::new(Default::default);
    let path = cache_dir.join(SBT_CACHE);
    let Ok(meta) = std::fs::metadata(&path) else {
        MEMO.lock().unwrap_or_else(|e| e.into_inner()).remove(&path);
        return Arc::default();
    };
    let stamp = (meta.modified().ok(), meta.len());
    let mut memo = MEMO.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((modified, len, projects)) = memo.get(&path)
        && (*modified, *len) == stamp
    {
        return projects.clone();
    }
    let projects = Arc::new(read_cache::<SbtCache>(cache_dir, SBT_CACHE).map(|c| c.projects).unwrap_or_default());
    memo.insert(path, (stamp.0, stamp.1, projects.clone()));
    projects
}

/// Merges the external libraries the last sbt sync of each build resolved into the model's
/// projects, so the tool window lists them without running sbt. Projects absent from the cache
/// keep none.
pub fn apply_sbt_dependencies(cache_dir: &Path, builds: &mut [crate::sbt::SbtBuild]) {
    for build in builds.iter_mut() {
        let dir = crate::sbt::cache_dir(cache_dir, &build.dir);
        let Some(cache) = read_cache::<SbtCache>(&dir, SBT_CACHE) else { continue };
        for deps in &cache.deps {
            if let Some(p) = build.projects.iter_mut().find(|p| p.id == deps.id) {
                p.dependencies = deps.dependencies.clone();
            }
        }
    }
}

pub(super) const SBT_CACHE: &str = "sbt.json";

/// Runs this build's `openideaReport` task and caches what sbt evaluated. The report plugin is
/// injected from a temporary folder with `--addPluginSbtFile` (as IntelliJ does), so nothing is
/// written into the user's build; a build whose launcher cannot start is cached as an error
/// rather than failing the whole reload. Returns that error, if any.
pub fn sync_sbt(
    root: &Path,
    cache_dir: &Path,
    build: &crate::sbt::SbtBuild,
    options: &SyncOptions,
    cancel: &CancellationToken,
    progress: &dyn Fn(SyncProgress),
) -> IdeResult<Option<String>> {
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let build_root = root.join(&build.dir);
    let cache_dir = crate::sbt::cache_dir(cache_dir, &build.dir);
    std::fs::create_dir_all(&cache_dir)?;
    // One import at a time per build, across windows and processes: each loads and compiles
    // the same `project/` definition.
    let _lock = lock_sbt_build(&build_root, cancel, progress)?;
    // Removed when dropped, on every exit path.
    let plugin = tempfile::Builder::new().prefix("openidea-sbt-").tempdir()?;
    let plugin_sbt = crate::sbt::write_report_plugin(plugin.path())?;
    // The inputs sbt starts evaluating, not the files after it exits: an edit saved during the
    // run stays stale. Recorded after a failure too, so the banner waits for the next edit.
    let input_hash = hash_sbt_files(&crate::sbt::build_files(&build_root));
    let args: Vec<String> = vec![
        "-batch".into(),
        "-Dsbt.color=false".into(),
        format!("--addPluginSbtFile={}", plugin_sbt.display()),
        "openideaReport".into(),
    ];
    let scope = if build.dir.is_empty() { String::new() } else { format!(" in {}", build.dir) };
    progress(SyncProgress::step(format!("Reading sbt projects{scope}"), None));
    progress(SyncProgress::line(command_line(&build.command, &args)));
    let out = match run(&build.command, &args, &build_root, &options.env, cancel, |line| {
        if !crate::sbt::is_report_line(line) {
            progress(SyncProgress::line(line));
        }
    }) {
        Ok(out) => out,
        Err(_) if cancel.is_cancelled() => return Err(IdeError::cancelled()),
        Err(error) if error.kind == ide_core::error::ErrorKind::Unavailable => {
            Output { success: false, text: error.message, truncated: false }
        }
        Err(error) => return Err(error),
    };
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let projects = if out.success { crate::sbt::parse_reported_projects(&out.text) } else { Vec::new() };
    // The build's own modules are not libraries: a `dependsOn` sibling is filtered out here.
    let deps = if out.success {
        crate::sbt::external_dependencies(&crate::sbt::parse_reported_sbt_dependencies(&out.text), &projects)
    } else {
        Vec::new()
    };
    let error = if !out.success { Some(error_summary(&out)) } else { truncation_note(&out) };
    let cache = SbtCache { at_ms: now_ms(), error: error.clone(), projects, hash: input_hash, deps };
    write_cache(&cache_dir, SBT_CACHE, &cache)?;
    Ok(error)
}

/// An exclusive OS lock on a file in this user's temp folder named after the canonical build
/// folder, released when the returned file is dropped (or its process dies).
fn lock_sbt_build(
    build_root: &Path,
    cancel: &CancellationToken,
    progress: &dyn Fn(SyncProgress),
) -> IdeResult<std::fs::File> {
    let canonical = dunce::canonicalize(build_root).unwrap_or_else(|_| build_root.to_path_buf());
    let key = canonical
        .to_string_lossy()
        .bytes()
        .fold(0xcbf29ce484222325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3));
    let path = ide_core::private_temp::dir("sync")?.join(format!("sbt-import-{key:016x}.lock"));
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path)?;
    let mut told = false;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) => {}
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        }
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        if !told {
            progress(SyncProgress::step("Waiting for another sbt import of this build", None));
            told = true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}
