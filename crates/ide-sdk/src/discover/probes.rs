//! Versions of executables, kept while the file does not change.

use super::*;

/// Bounded set of successful interpreter probes, reused while the executable and its
/// virtualenv's `pyvenv.cfg` are unchanged.
const VERSION_CACHE_LIMIT: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Probe {
    /// `python --version` with the `pyvenv.cfg` fallback.
    Version,
    /// The strict `-I -c` probe that proves the runtime works.
    Strict,
}

/// Modified time and length of the interpreter and, in a virtualenv, its `pyvenv.cfg`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Fingerprint {
    pub(crate) exe: (SystemTime, u64),
    pub(crate) cfg: Option<(SystemTime, u64)>,
    /// Modified times of the base installation's folder and its standard library's parents
    /// (`Lib`, `../lib`): a virtualenv's own files stay when the base is removed.
    pub(crate) base: [Option<SystemTime>; 3],
}

pub(crate) type VersionCache = HashMap<(PathBuf, Probe, Fingerprint), String>;

static VERSION_CACHE: LazyLock<Mutex<VersionCache>> = LazyLock::new(Default::default);

pub(crate) fn fingerprint(path: &Path) -> Option<Fingerprint> {
    let stat = |file: &Path| -> Option<(SystemTime, u64)> {
        let meta = std::fs::metadata(file).ok()?;
        Some((meta.modified().ok()?, meta.len()))
    };
    let exe = stat(path)?;
    let (cfg, base) = match venv_of(path) {
        Some(venv) => (Some(stat(&venv.join("pyvenv.cfg"))?), pyvenv_value(&venv, &["home"]).map(PathBuf::from)),
        None => (None, dunce::canonicalize(path).ok().and_then(|p| p.parent().map(Path::to_path_buf))),
    };
    let modified = |dir: Option<PathBuf>| std::fs::metadata(dir?).ok()?.modified().ok();
    let base = [
        modified(base.clone()),
        modified(base.as_ref().map(|b| b.join("Lib"))),
        modified(base.as_ref().and_then(|b| b.parent()).map(|b| b.join("lib"))),
    ];
    Some(Fingerprint { exe, cfg, base })
}

/// Whether `path` is a version manager's shim: the same file runs whichever Python is selected.
pub(crate) fn is_shim(path: &Path) -> bool {
    path.parent().is_some_and(|dir| dir.file_name() == Some(OsStr::new("shims")) || version_managers::is_shims_dir(dir))
}

/// Probes `path` once and caches the successful answer; shims, failures and unreadable metadata
/// are probed again next time.
pub(crate) fn version_cached(path: &Path, probe: Probe, run: impl FnOnce() -> Option<String>) -> Option<String> {
    let Some(fingerprint) = fingerprint(path).filter(|_| !is_shim(path)) else { return run() };
    let key = (path.to_path_buf(), probe, fingerprint);
    if let Some(version) = VERSION_CACHE.lock().get(&key).cloned() {
        return Some(version);
    }
    let version = run()?;
    let mut cache = VERSION_CACHE.lock();
    if cache.len() >= VERSION_CACHE_LIMIT {
        cache.clear();
    }
    cache.insert(key, version.clone());
    Some(version)
}

#[cfg(test)]
mod python_probe_cache_tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn successful_probes_are_cached_by_file_and_probe_kind() {
        let tmp = tempfile::tempdir().unwrap();
        let python = tmp.path().join("python");
        std::fs::write(&python, "v1").unwrap();
        let calls = Cell::new(0);
        let probe = |version: Option<&str>| {
            calls.set(calls.get() + 1);
            version.map(str::to_owned)
        };

        // Failures are not cached.
        assert_eq!(version_cached(&python, Probe::Strict, || probe(None)), None);
        assert_eq!(version_cached(&python, Probe::Strict, || probe(None)), None);
        assert_eq!(calls.get(), 2);

        // Successes are reused for the same probe kind...
        assert_eq!(version_cached(&python, Probe::Strict, || probe(Some("3.12.1"))).as_deref(), Some("3.12.1"));
        assert_eq!(version_cached(&python, Probe::Strict, || probe(Some("9.9.9"))).as_deref(), Some("3.12.1"));
        assert_eq!(calls.get(), 3);

        // ...not across probe kinds...
        assert_eq!(version_cached(&python, Probe::Version, || probe(Some("3.11.0"))).as_deref(), Some("3.11.0"));
        assert_eq!(calls.get(), 4);

        // ...and a changed executable is probed again.
        std::fs::write(&python, "version two").unwrap();
        assert_eq!(version_cached(&python, Probe::Strict, || probe(Some("3.13.0"))).as_deref(), Some("3.13.0"));
        assert_eq!(calls.get(), 5);
    }

    #[test]
    fn a_shim_is_probed_every_time() {
        let tmp = tempfile::tempdir().unwrap();
        let python = tmp.path().join("shims").join("python");
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(&python, "shim").unwrap();
        // `pyenv global` selects another Python without touching the shim.
        for version in ["3.12.1", "3.13.0"] {
            assert_eq!(version_cached(&python, Probe::Version, || Some(version.into())).as_deref(), Some(version));
        }
    }

    #[test]
    fn removing_a_virtualenvs_base_installation_probes_it_again() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("base");
        for dir in [base.join("bin"), base.join("lib/python3.12"), tmp.path().join("venv/bin")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        // A copy, as on Windows: it stays when the base is gone.
        let python = tmp.path().join("venv/bin/python");
        std::fs::write(&python, "copy").unwrap();
        let cfg = format!("home = {}\n", base.join("bin").display());
        std::fs::write(tmp.path().join("venv/pyvenv.cfg"), cfg).unwrap();
        assert_eq!(version_cached(&python, Probe::Strict, || Some("3.12.1".into())).as_deref(), Some("3.12.1"));
        assert_eq!(version_cached(&python, Probe::Strict, || None).as_deref(), Some("3.12.1"));
        std::fs::remove_dir_all(&base).unwrap();
        assert_eq!(version_cached(&python, Probe::Strict, || None), None);
    }
}
