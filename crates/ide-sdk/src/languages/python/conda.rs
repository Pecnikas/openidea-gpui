//! Packages of a Conda environment.

use super::*;

/// The conda to run for the conda environment `python` belongs to, and that environment's prefix.
pub(crate) fn conda_of_env(python: &Path) -> Option<(PathBuf, PathBuf)> {
    let prefix = conda_prefix(python)?;
    Some((crate::discover::conda_exe_for(python)?, prefix))
}

/// The prefix of the conda environment `python` belongs to (it holds `conda-meta/`).
pub(crate) fn conda_prefix(python: &Path) -> Option<PathBuf> {
    crate::discover::conda_env_home(python).filter(|p| p.join("conda-meta").is_dir())
}

/// Bounded cache of conda's package ownership maps, keyed by conda prefix.
pub(crate) const CONDA_OWNED_CACHE_LIMIT: usize = 16;

/// What a cached ownership map depends on: the `conda-meta` folder's modification time and its
/// record names. Reading the names is cheap; reading and parsing every record is not.
pub(crate) struct CondaMetaStamp {
    pub(crate) modified: Option<SystemTime>,
    pub(crate) records: Vec<OsString>,
}

pub(crate) struct CachedCondaOwned {
    pub(crate) stamp: CondaMetaStamp,
    pub(crate) owned: HashMap<String, String>,
}

pub(crate) type CondaOwnedCache = HashMap<PathBuf, CachedCondaOwned>;

static CONDA_OWNED_CACHE: LazyLock<Mutex<CondaOwnedCache>> = LazyLock::new(Default::default);

/// The Python distributions conda installed into the environment at `prefix`, each with the conda
/// package that brought it: conda keeps a `conda-meta/*.json` record per package listing its
/// files, including the distribution's `.dist-info` folder. pip-installed ones have no record.
/// The names can differ (`torch` comes from `pytorch`, `msgpack` from `msgpack-python`).
/// Reused while the `conda-meta` folder's modification time and record names are unchanged.
pub(crate) fn conda_owned(prefix: &Path) -> HashMap<String, String> {
    cached_conda_owned(prefix, || conda_meta_stamp(prefix), || read_conda_owned(prefix))
}

pub(crate) fn cached_conda_owned(
    prefix: &Path,
    stamp: impl FnOnce() -> Option<CondaMetaStamp>,
    parse: impl FnOnce() -> HashMap<String, String>,
) -> HashMap<String, String> {
    cached_conda_owned_in(&CONDA_OWNED_CACHE, prefix, stamp, parse)
}

pub(crate) fn cached_conda_owned_in(
    cache: &Mutex<CondaOwnedCache>,
    prefix: &Path,
    stamp: impl FnOnce() -> Option<CondaMetaStamp>,
    parse: impl FnOnce() -> HashMap<String, String>,
) -> HashMap<String, String> {
    let Some(stamp) = stamp() else { return parse() };
    {
        let cache = cache.lock();
        if let Some(cached) = cache.get(prefix)
            && cached.stamp.modified == stamp.modified
            && cached.stamp.records == stamp.records
        {
            return cached.owned.clone();
        }
    }
    let owned = parse();
    let mut cache = cache.lock();
    if cache.len() >= CONDA_OWNED_CACHE_LIMIT && !cache.contains_key(prefix) {
        cache.clear();
    }
    cache.insert(prefix.to_path_buf(), CachedCondaOwned { stamp, owned: owned.clone() });
    owned
}

/// The `conda-meta` stamp, `None` when the folder cannot be read (the answer is not cached then).
pub(crate) fn conda_meta_stamp(prefix: &Path) -> Option<CondaMetaStamp> {
    let dir = prefix.join("conda-meta");
    let entries = std::fs::read_dir(&dir).ok()?;
    let mut records: Vec<OsString> = entries
        .flatten()
        .map(|e| e.file_name())
        .filter(|name| Path::new(name).extension().is_some_and(|x| x == "json"))
        .collect();
    records.sort();
    Some(CondaMetaStamp { modified: dir_modified(&dir), records })
}

pub(crate) fn read_conda_owned(prefix: &Path) -> HashMap<String, String> {
    #[derive(Deserialize)]
    struct Record {
        name: String,
        #[serde(default)]
        files: Vec<String>,
    }
    let mut owned = HashMap::new();
    let records = std::fs::read_dir(prefix.join("conda-meta")).into_iter().flatten().flatten();
    for entry in records.filter(|e| e.path().extension().is_some_and(|x| x == "json")) {
        let Ok(text) = std::fs::read_to_string(entry.path()) else { continue };
        let Ok(record) = serde_json::from_str::<Record>(&text) else { continue };
        for file in &record.files {
            let folder = file.split(['/', '\\']).find(|c| c.ends_with(".dist-info") || c.ends_with(".egg-info"));
            if let Some(dist) = folder.and_then(|f| f.split('-').next()) {
                owned.insert(dist_key(dist), record.name.clone());
            }
        }
    }
    owned
}

/// The version constraint of a requirement conda reads the same way pip does: none, or one
/// of `==`, `>=`, `<=`, `!=`, `>`, `<` with a plain version. `None` for what only pip reads
/// (extras, markers, URLs, `~=`).
pub(crate) fn conda_constraint(requirement: &str) -> Option<(&str, String)> {
    let name_end = requirement
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
        .unwrap_or(requirement.len());
    let (name, constraint) = requirement.split_at(name_end);
    let constraint = constraint.trim();
    let op = ["==", ">=", "<=", "!=", ">", "<"].into_iter().find(|op| constraint.starts_with(op));
    let version = op.map(|op| constraint[op.len()..].trim());
    let version_ok = |v: &str| !v.is_empty() && v.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '*'));
    let valid = !name.is_empty() && (constraint.is_empty() || version.is_some_and(version_ok));
    valid.then(|| (name, constraint.replace(' ', "")))
}

/// `conda <command> -p <prefix> -y <extra…> <spec>`.
pub(crate) fn conda_package_args(command: &str, prefix: &Path, extra: &[&str], spec: &str) -> Vec<String> {
    let prefix = prefix.to_string_lossy().into_owned();
    let mut args: Vec<String> = [command, "-p", &prefix, "-y"].map(str::to_owned).into();
    args.extend(extra.iter().map(|a| (*a).to_owned()));
    args.push(spec.to_owned());
    args
}

/// The conda command that changes `requirement` in a conda environment, when conda installed
/// that package: `update` for an upgrade, `install <package><constraint>` for another version.
/// `None` leaves it to pip: no conda environment, a package pip installed (conda would write
/// over pip's files), a new package (a PyPI name may be another conda package: conda-forge's
/// `graphviz` is the C library), or a requirement only pip reads.
pub(crate) fn conda_change(prefix: &Path, requirement: &str, upgrade: bool) -> Option<Vec<String>> {
    let (name, constraint) = conda_constraint(requirement)?;
    let package = conda_owned(prefix).remove(&dist_key(name))?;
    Some(if upgrade {
        conda_package_args("update", prefix, &[], &package)
    } else {
        conda_package_args("install", prefix, &[], &format!("{package}{constraint}"))
    })
}

/// Runs [`conda_change`] for `requirement` when it applies; `false` when pip should run instead.
pub(crate) fn conda_install(
    python: &Path,
    requirement: &str,
    upgrade: bool,
    cancel: &CancellationToken,
    on_line: &dyn Fn(String),
) -> IdeResult<bool> {
    let Some((conda, prefix)) = conda_of_env(python) else { return Ok(false) };
    let Some(args) = conda_change(&prefix, requirement, upgrade) else { return Ok(false) };
    let _busy = Busy::take(python)?;
    let env = crate::discover::conda_run_env(&conda);
    stream(&conda, &args, None, &env, cancel, on_line).map(|_| true)
}
