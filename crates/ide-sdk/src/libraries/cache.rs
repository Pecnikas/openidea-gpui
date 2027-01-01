//! What the library scans remember: results by manifest stamp, watched roots and Cargo workspaces.

use super::*;

/// Size and modification time of each manifest (`None`: missing).
pub(crate) type Stamp = Vec<(PathBuf, Option<(SystemTime, u64)>)>;

pub(crate) struct Cached {
    /// Settings the result depends on.
    pub(crate) key: String,
    pub(crate) stamp: Stamp,
    pub(crate) groups: Vec<LibraryGroup>,
}

pub(crate) struct CachedPythonProbe {
    pub(crate) stamp: Stamp,
    pub(crate) output: String,
}

pub(crate) const PYTHON_PROBE_CACHE_LIMIT: usize = 32;

pub(crate) static PYTHON_PROBE_CACHE: LazyLock<Mutex<HashMap<PathBuf, CachedPythonProbe>>> =
    LazyLock::new(Default::default);

pub(crate) static CACHE: LazyLock<Mutex<HashMap<(PathBuf, &'static str), Cached>>> = LazyLock::new(Default::default);

struct CachedWorkspace {
    pub(crate) stamp: Stamp,
    pub(crate) workspace: Option<PathBuf>,
}

static CARGO_WORKSPACE_CACHE: LazyLock<Mutex<HashMap<(PathBuf, PathBuf), CachedWorkspace>>> =
    LazyLock::new(Default::default);

pub(crate) struct FailedCargo {
    pub(crate) key: String,
    pub(crate) stamp: Stamp,
}

pub(crate) static FAILED_CARGO_CACHE: LazyLock<Mutex<HashMap<PathBuf, FailedCargo>>> = LazyLock::new(Default::default);

/// The sources that make a folder without a manifest a project of a language: their file
/// extensions, and how many entries are looked at to find one.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum SourceScan {
    Java,
    Python,
}

impl SourceScan {
    pub(crate) fn accepts(self, path: &Path) -> bool {
        let extensions: &[&str] = match self {
            Self::Java => &["java"],
            Self::Python => &["py", "pyw", "pyi", "ipynb"],
        };
        path.extension().is_some_and(|e| extensions.iter().any(|x| e.eq_ignore_ascii_case(x)))
    }

    pub(crate) fn limit(self) -> usize {
        match self {
            Self::Java => 4000,
            // Scripts of a project in another language are often few.
            Self::Python => 20_000,
        }
    }
}

type SourceScanKey = (SourceScan, PathBuf, Vec<PathBuf>);

pub(crate) static SOURCES_CACHE: LazyLock<Mutex<HashMap<SourceScanKey, bool>>> = LazyLock::new(Default::default);

/// Actively watched project roots (refcounted across open windows). Caches whose validity
/// depends on filesystem notifications (`has_sources`, failed `cargo metadata`) are
/// only populated for directories under a registered watched root and invalidated by the
/// watcher rather than by time-based TTLs.
static WATCHED_ROOTS: LazyLock<Mutex<HashMap<PathBuf, usize>>> = LazyLock::new(Default::default);

/// Guard keeping `root` registered as watcher-backed for library probe caches until dropped.
pub struct WatchedLibraryRoot {
    pub(crate) root: PathBuf,
}

impl Drop for WatchedLibraryRoot {
    fn drop(&mut self) {
        let mut watched = WATCHED_ROOTS.lock();
        let remove = match watched.get_mut(&self.root) {
            Some(count) if *count > 1 => {
                *count -= 1;
                false
            }
            Some(_) => {
                watched.remove(&self.root);
                true
            }
            None => false,
        };
        drop(watched);
        if remove {
            clear_watched_caches(&self.root);
        }
    }
}

pub(crate) fn canonical_or_owned(path: &Path) -> PathBuf {
    if let Ok(real) = dunce::canonicalize(path) {
        return real;
    }
    let mut existing = path.to_path_buf();
    let mut tail = Vec::new();
    while let Some(name) = existing.file_name().map(std::ffi::OsStr::to_os_string) {
        if !existing.pop() {
            return path.to_path_buf();
        }
        tail.push(name);
        if let Ok(mut real) = dunce::canonicalize(&existing) {
            for part in tail.into_iter().rev() {
                real.push(part);
            }
            return real;
        }
    }
    path.to_path_buf()
}

/// Registers `root` as actively watched by a healthy filesystem watcher, enabling
/// watcher-invalidated library probe caches for paths under `root`.
pub fn watch_library_root(root: &Path) -> WatchedLibraryRoot {
    let root = canonical_or_owned(root);
    let mut watched = WATCHED_ROOTS.lock();
    *watched.entry(root.clone()).or_insert(0) += 1;
    WatchedLibraryRoot { root }
}

pub(crate) fn is_watched_path(path: &Path) -> bool {
    let path = canonical_or_owned(path);
    WATCHED_ROOTS.lock().keys().any(|root| path.starts_with(root))
}

pub(crate) fn all_watched(dirs: &[PathBuf]) -> bool {
    let watched = WATCHED_ROOTS.lock();
    if watched.is_empty() {
        return false;
    }
    dirs.iter().all(|dir| {
        let canon = canonical_or_owned(dir);
        watched.keys().any(|root| canon.starts_with(root))
    })
}

fn clear_watched_caches(root: &Path) {
    SOURCES_CACHE.lock().retain(|(_, _, dirs), _| !dirs.iter().any(|d| d.starts_with(root) || root.starts_with(d)));
    FAILED_CARGO_CACHE.lock().retain(|ws, _| !ws.starts_with(root));
    CARGO_WORKSPACE_CACHE
        .lock()
        .retain(|(dir, _), entry| entry.workspace.is_some() || !canonical_or_owned(dir).starts_with(root));
}

fn is_scanned_source(path: &Path) -> bool {
    SourceScan::Java.accepts(path) || SourceScan::Python.accepts(path)
}

fn is_cargo_input(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    CARGO_MANIFESTS.contains(&name)
        || (matches!(name, "config" | "config.toml")
            && path.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()) == Some(".cargo"))
}

/// Invalidates watcher-backed library probe caches for `root` after a watcher batch.
///
/// Pass `invalidate_all = true` when ignore rules or excluded directories changed.
pub fn invalidate_watched_paths(
    root: &Path,
    created: &[PathBuf],
    modified: &[PathBuf],
    removed: &[PathBuf],
    invalidate_all: bool,
) {
    let root = canonical_or_owned(root);
    if invalidate_all {
        clear_watched_caches(&root);
        return;
    }
    let source_paths: Vec<PathBuf> = created
        .iter()
        .filter(|p| is_scanned_source(p) || p.is_dir())
        .chain(modified.iter().filter(|p| is_scanned_source(p)))
        .chain(removed.iter())
        .map(|p| canonical_or_owned(p))
        .collect();
    if !source_paths.is_empty() {
        SOURCES_CACHE.lock().retain(|(_, _, dirs), _| {
            !dirs.iter().any(|dir| source_paths.iter().any(|p| dir.starts_with(p) || p.starts_with(dir)))
        });
    }
    let cargo_changed = created.iter().any(|p| is_cargo_input(p) || p.is_dir())
        || modified.iter().any(|p| is_cargo_input(p))
        || !removed.is_empty();
    if cargo_changed {
        FAILED_CARGO_CACHE.lock().retain(|ws, _| !ws.starts_with(&root));
        CARGO_WORKSPACE_CACHE
            .lock()
            .retain(|(dir, _), entry| entry.workspace.is_some() || !canonical_or_owned(dir).starts_with(&root));
    }
}

pub(crate) fn cargo_workspace(dir: &Path, cargo: &Path, cancel: &CancellationToken) -> PathBuf {
    let mut files = vec![cargo.to_path_buf()];
    files.extend(dir.ancestors().map(|ancestor| ancestor.join("Cargo.toml")));
    let now = stamp(&files);
    let id = (dir.to_path_buf(), cargo.to_path_buf());
    if let Some(entry) = CARGO_WORKSPACE_CACHE.lock().get(&id)
        && entry.stamp == now
        && (entry.workspace.is_some() || is_watched_path(dir))
    {
        return entry.workspace.clone().unwrap_or_else(|| dir.to_path_buf());
    }
    let outcome = query_in_cancellable_outcome(
        cargo,
        &["locate-project", "--workspace", "--message-format", "plain"],
        dir,
        &[],
        QUERY_TIMEOUT,
        cancel,
    );
    match outcome {
        QueryOutcome::Ok(out) => {
            let manifest = PathBuf::from(out);
            let workspace = manifest.is_file().then(|| manifest.parent().map(Path::to_path_buf)).flatten();
            CARGO_WORKSPACE_CACHE.lock().insert(id, CachedWorkspace { stamp: now, workspace: workspace.clone() });
            workspace.unwrap_or_else(|| dir.to_path_buf())
        }
        QueryOutcome::Failed => {
            if is_watched_path(dir) {
                CARGO_WORKSPACE_CACHE.lock().insert(id, CachedWorkspace { stamp: now, workspace: None });
            }
            dir.to_path_buf()
        }
        QueryOutcome::TimedOut | QueryOutcome::Cancelled => dir.to_path_buf(),
    }
}

pub(crate) fn cargo_home_dir(root: &Path) -> Option<PathBuf> {
    let home = ide_core::process::host_var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(crate::home_dir()?.join(".cargo")))?;
    Some(root.join(home))
}

/// Files and cache directories whose modification can turn an offline `cargo metadata`
/// failure into a success (manifests, `.cargo/config*`, `cargo` binary, and `$CARGO_HOME`
/// registry/git cache directories updated by `cargo fetch` / `cargo build`).
pub(crate) fn cargo_failure_stamp(
    root: &Path,
    cargo: &Path,
    manifests: &[PathBuf],
    cargo_home: Option<&Path>,
) -> Stamp {
    let mut paths: Vec<PathBuf> = manifests.to_vec();
    paths.push(cargo.to_path_buf());
    paths.push(root.join(".cargo/config.toml"));
    paths.push(root.join(".cargo/config"));
    if let Some(home) = cargo_home {
        for rel in ["registry/src", "registry/cache", "git/checkouts"] {
            let dir = home.join(rel);
            paths.push(dir.clone());
            if let Ok(entries) = std::fs::read_dir(&dir) {
                let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
                children.sort();
                paths.extend(children);
            }
        }
    }
    stamp(&paths)
}

pub fn invalidate_go(root: &Path) {
    CACHE.lock().remove(&(root.to_path_buf(), "go"));
}

pub(crate) fn stamp(files: &[PathBuf]) -> Stamp {
    files
        .iter()
        .map(|f| {
            let meta = std::fs::metadata(f).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
            (f.clone(), meta)
        })
        .collect()
}

pub(crate) fn cached_cancellable(
    root: &Path,
    ecosystem: &'static str,
    key: String,
    manifests: &[PathBuf],
    cancel: &CancellationToken,
    detect: impl FnOnce() -> Vec<LibraryGroup>,
) -> Vec<LibraryGroup> {
    cached_optional(root, ecosystem, key, manifests, || {
        let groups = detect();
        (!cancel.is_cancelled()).then_some(groups)
    })
    .unwrap_or_default()
}

/// What `ecosystem` last found under `root` with the same settings, from before its manifests changed.
pub(crate) fn last_found(root: &Path, ecosystem: &'static str, key: &str) -> Option<Vec<LibraryGroup>> {
    let cache = CACHE.lock();
    cache.get(&(root.to_path_buf(), ecosystem)).filter(|c| c.key == key).map(|c| c.groups.clone())
}

pub(crate) fn cached_optional(
    root: &Path,
    ecosystem: &'static str,
    key: String,
    manifests: &[PathBuf],
    detect: impl FnOnce() -> Option<Vec<LibraryGroup>>,
) -> Option<Vec<LibraryGroup>> {
    let id = (root.to_path_buf(), ecosystem);
    let now = stamp(manifests);
    if let Some(c) = CACHE.lock().get(&id)
        && c.key == key
        && c.stamp == now
    {
        return Some(c.groups.clone());
    }
    let groups = detect()?;
    CACHE.lock().insert(id, Cached { key, stamp: now, groups: groups.clone() });
    Some(groups)
}

/// `detect()` unless the last result for `(root, ecosystem)` was computed with
/// the same `key` and unchanged `manifests`.
#[cfg(test)]
pub(crate) fn cached(
    root: &Path,
    ecosystem: &'static str,
    key: String,
    manifests: &[PathBuf],
    detect: impl FnOnce() -> Vec<LibraryGroup>,
) -> Vec<LibraryGroup> {
    cached_optional(root, ecosystem, key, manifests, || Some(detect())).unwrap_or_default()
}
