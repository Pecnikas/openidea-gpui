//! The package index pip or uv is configured with.

use super::*;

/// Bounded cache of the configured package index, keyed by interpreter path.
const INDEX_CACHE_LIMIT: usize = 16;

/// What [`configured_index`] depends on besides the interpreter: the installer kind, the
/// package-index environment variables, the project and the configuration files.
#[derive(PartialEq)]
pub(crate) struct IndexStamp {
    pub(crate) uv: bool,
    pub(crate) project_root: Option<PathBuf>,
    pub(crate) env: Vec<(&'static str, Option<OsString>)>,
    pub(crate) files: crate::libraries::Stamp,
}

pub(crate) struct CachedIndex {
    pub(crate) fingerprint: crate::discover::Fingerprint,
    pub(crate) stamp: IndexStamp,
    pub(crate) index: Option<String>,
}

pub(crate) type IndexCache = HashMap<PathBuf, CachedIndex>;

static INDEX_CACHE: LazyLock<Mutex<IndexCache>> = LazyLock::new(Default::default);

/// A package index other than PyPI that installing from `python` uses, as configured for pip
/// (`pip config list`, `PIP_INDEX_URL`, `PIP_EXTRA_INDEX_URL`) or for uv (its environment
/// variables, `uv.toml`, `[tool.uv]` in the project's `pyproject.toml`). Package names should
/// then not be sent to PyPI unasked: a private package may have a public namesake.
pub fn configured_index(
    python: &Path,
    project_root: Option<&Path>,
    cancel: &CancellationToken,
) -> IdeResult<Option<String>> {
    let env = |key: &str| std::env::var(key).ok().and_then(|v| custom_index_url(&v).map(str::to_owned));
    for key in ["PIP_INDEX_URL", "PIP_EXTRA_INDEX_URL"] {
        if let Some(url) = env(key) {
            return Ok(Some(url));
        }
    }
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let installer = installer(python)?;
    let stamp = index_stamp(python, project_root, &installer);
    cached_configured_index(python, cancel, stamp, || read_configured_index(python, project_root, &installer, cancel))
}

/// The settings and configuration files the configured index depends on. Their modification
/// times and sizes invalidate the cached answer, so an edited `uv.toml` or `pyproject.toml` (or
/// pip config file) is read again on the next request.
pub(crate) fn index_stamp(python: &Path, project_root: Option<&Path>, installer: &Installer) -> IndexStamp {
    const ENV_KEYS: [&str; 9] = [
        "PIP_INDEX_URL",
        "PIP_EXTRA_INDEX_URL",
        "PIP_CONFIG_FILE",
        "UV_INDEX_URL",
        "UV_EXTRA_INDEX_URL",
        "UV_DEFAULT_INDEX",
        "UV_INDEX",
        "XDG_CONFIG_HOME",
        "XDG_CONFIG_DIRS",
    ];
    let env = ENV_KEYS.into_iter().map(|key| (key, std::env::var_os(key))).collect();
    let uv = matches!(installer, Installer::Uv(_));
    let files = if uv { uv_config_files(project_root) } else { pip_config_files(python) };
    IndexStamp { uv, project_root: project_root.map(Path::to_path_buf), env, files: crate::libraries::stamp(&files) }
}

/// The uv configuration files that can set the index for a project, in precedence order.
fn uv_config_files(project_root: Option<&Path>) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = Vec::new();
    if let Some(root) = project_root {
        files.push(root.join("uv.toml"));
        files.push(root.join("pyproject.toml"));
    }
    if let Some(config) =
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| dirs::home_dir().map(|h| h.join(".config")))
    {
        files.push(config.join("uv/uv.toml"));
    }
    if let Some(config) = dirs::config_dir() {
        files.push(config.join("uv/uv.toml"));
    }
    files.push(PathBuf::from("/etc/uv/uv.toml"));
    files
}

/// The configuration files `pip config list` reads for `python`: `PIP_CONFIG_FILE`, the
/// environment's (site) file, the user's and the global ones.
fn pip_config_files(python: &Path) -> Vec<PathBuf> {
    let name = if cfg!(windows) { "pip.ini" } else { "pip.conf" };
    let mut files = Vec::new();
    if let Some(file) = std::env::var_os("PIP_CONFIG_FILE").filter(|file| !file.is_empty()) {
        files.push(PathBuf::from(file));
    }
    if let Some(root) = venv_of(python).or_else(|| installation_root(python)) {
        files.push(root.join(name));
    }
    if let Some(config) = dirs::config_dir() {
        files.push(config.join("pip").join(name));
    }
    if let Some(home) = dirs::home_dir() {
        files.push(home.join(".pip").join(name));
    }
    #[cfg(unix)]
    {
        files.push(PathBuf::from("/etc/pip.conf"));
        if cfg!(target_os = "macos") {
            files.push(PathBuf::from("/Library/Application Support/pip/pip.conf"));
        }
        let dirs = std::env::var("XDG_CONFIG_DIRS").unwrap_or_else(|_| "/etc/xdg".to_owned());
        for dir in dirs.split(':').filter(|dir| !dir.is_empty()) {
            files.push(PathBuf::from(dir).join("pip").join(name));
        }
    }
    files
}

fn cached_configured_index(
    python: &Path,
    cancel: &CancellationToken,
    stamp: IndexStamp,
    run: impl FnOnce() -> IdeResult<Option<String>>,
) -> IdeResult<Option<String>> {
    cached_configured_index_in(&INDEX_CACHE, python, cancel, stamp, run)
}

/// Returns the configured index, reusing a cached answer while the interpreter, the installer,
/// the package-index environment and the configuration files are unchanged. Shims and
/// interpreters whose metadata cannot be read are asked every time; failures and cancellations
/// are not cached.
pub(crate) fn cached_configured_index_in(
    cache: &Mutex<IndexCache>,
    python: &Path,
    cancel: &CancellationToken,
    stamp: IndexStamp,
    run: impl FnOnce() -> IdeResult<Option<String>>,
) -> IdeResult<Option<String>> {
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let Some(fingerprint) = crate::discover::fingerprint(python).filter(|_| !crate::discover::is_shim(python)) else {
        return run();
    };
    {
        let cache = cache.lock();
        if let Some(cached) = cache.get(python)
            && cached.fingerprint == fingerprint
            && cached.stamp == stamp
        {
            return Ok(cached.index.clone());
        }
    }
    let index = run()?;
    let mut cache = cache.lock();
    if cache.len() >= INDEX_CACHE_LIMIT && !cache.contains_key(python) {
        cache.clear();
    }
    cache.insert(python.to_path_buf(), CachedIndex { fingerprint, stamp, index: index.clone() });
    Ok(index)
}

fn read_configured_index(
    python: &Path,
    project_root: Option<&Path>,
    installer: &Installer,
    cancel: &CancellationToken,
) -> IdeResult<Option<String>> {
    match installer {
        Installer::Pip => {
            let (program, args) = pip_command(python, &Installer::Pip, &["config", "list"]);
            let dir = neutral_dir();
            let out = stream(&program, &args, dir.as_ref().map(|d| d.path()), &pip_env(python), cancel, &|_| {})?;
            Ok(pip_config_index(&out))
        }
        Installer::Uv(_) => {
            let env = |key: &str| std::env::var(key).ok().and_then(|v| custom_index_url(&v).map(str::to_owned));
            for key in ["UV_INDEX_URL", "UV_EXTRA_INDEX_URL", "UV_DEFAULT_INDEX", "UV_INDEX"] {
                if let Some(url) = env(key) {
                    return Ok(Some(url));
                }
            }
            let files = uv_config_files(project_root);
            Ok(files.iter().find_map(|f| uv_config_index(f.file_name()?.to_str()?, &std::fs::read_to_string(f).ok()?)))
        }
    }
}

fn custom_index_url(value: &str) -> Option<&str> {
    value.split_whitespace().find(|value| {
        !url::Url::parse(value)
            .is_ok_and(|url| url.scheme() == "https" && matches!(url.host_str(), Some("pypi.org" | "pypi.python.org")))
    })
}

/// The first non-PyPI `index-url` / `extra-index-url` in `pip config list` output
/// (`global.index-url='https://…'`, `:env:.extra-index-url='…'`).
pub(crate) fn pip_config_index(out: &str) -> Option<String> {
    out.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        if !key.ends_with(".index-url") && !key.ends_with(".extra-index-url") {
            return None;
        }
        custom_index_url(value.trim().trim_matches(['\'', '"'])).map(str::to_owned)
    })
}

/// An index configured in a uv config file: `index-url`, `extra-index-url` or `[[index]]`
/// in `uv.toml`, the same under `[tool.uv]` in `pyproject.toml`.
pub(crate) fn uv_config_index(file_name: &str, text: &str) -> Option<String> {
    let doc: toml::Table = text.parse().ok()?;
    let uv = if file_name == "pyproject.toml" { doc.get("tool")?.get("uv")?.as_table()? } else { &doc };
    let extras = uv.get("extra-index-url").and_then(toml::Value::as_array);
    let indexes = uv.get("index").and_then(toml::Value::as_array);
    uv.get("index-url")
        .into_iter()
        .chain(extras.into_iter().flatten())
        .chain(indexes.into_iter().flatten().filter_map(|index| index.get("url")))
        .filter_map(toml::Value::as_str)
        .find_map(custom_index_url)
        .map(str::to_owned)
}
