//! The packages on a Python interpreter's search path.

use super::*;

/// Prints the interpreter's library folders as two JSON lines: `[stdlib, platstdlib, purelib,
/// platlib]`, then `sys.path`, and its version as `python --version` prints it (`Python 3.12.3`).
/// On Debian and Ubuntu the system interpreter's `purelib` is the usually empty
/// `/usr/local/lib/python3.X/dist-packages`; the packages apt installs, and the user's
/// site-packages, are only on `sys.path` (#6042).
const PYTHON_PATHS: &str = "import json,sys,sysconfig;p=sysconfig.get_paths();\
print(json.dumps([p.get(k) for k in ('stdlib','platstdlib','purelib','platlib')]));\
print(json.dumps([x for x in sys.path if isinstance(x,str) and x]));\
print('Python %d.%d.%d' % sys.version_info[:3])";

/// The interpreter may come from global settings or a version pinned for the whole machine, which
/// doesn't make a Java or Rust project a Python one.
fn is_python_module(root: &Path, project: &Path, s: &Settings, cancel: &CancellationToken) -> bool {
    manifests(root, PYTHON_MANIFESTS).is_some()
        || crate::discover::project_venv_python(root).is_some()
        // The project's own scan covers its modules.
        || (root == project || manifests(root, &[".tool-versions", "mise.toml"]).is_some())
            && has_sources(SourceScan::Python, root, project, s, cancel)
}

pub(crate) fn python_groups(
    root: &Path,
    project: &Path,
    s: &Settings,
    cancel: &CancellationToken,
) -> Vec<LibraryGroup> {
    let Some(python) = crate::apply::python_interpreter(root, s) else { return Vec::new() };
    if !is_python_module(root, project, s, cancel) {
        return Vec::new();
    }
    let mut files = vec![python.clone()];
    files.extend(crate::venv_of(&python).map(|v| v.join("pyvenv.cfg")));
    let structure = &s.project_structure;
    let folders: Vec<PathBuf> = [root, project]
        .into_iter()
        .map(Path::to_path_buf)
        .chain(structure.content_roots.iter().chain(&structure.dependencies).map(|p| PathBuf::from(p.trim())))
        .collect();
    let user = outside_folders(crate::apply::interpreter_user_paths(&python, s), &folders);
    let key = std::iter::once(&python).chain(&user).map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n");
    cached_cancellable(root, "python", key, &files, cancel, || {
        let mut group = python_libraries_cancellable(&python, Some(root), &folders, cancel);
        if let Some(group) = &mut group {
            group.roots.extend(library_roots(user));
        }
        group.into_iter().collect()
    })
}

/// `paths` without the ones inside, or around, one of the project's `folders`: a library root
/// opens its files read-only, and the project's own code stays editable.
fn outside_folders(paths: Vec<PathBuf>, folders: &[PathBuf]) -> Vec<PathBuf> {
    paths.into_iter().filter(|p| !folders.iter().any(|f| p.starts_with(f) || f.starts_with(p))).collect()
}

/// Standard library and site-packages folders of a Python interpreter, then the other folders on
/// its `sys.path` (other site dirs, `lib-dynload`, `.pth` entries) outside the project's `folders`.
pub fn python_libraries(python: &Path, root: Option<&Path>, folders: &[PathBuf]) -> Option<LibraryGroup> {
    python_libraries_cancellable(python, root, folders, &CancellationToken::new())
}

/// Raw [`PYTHON_PATHS`] output from `python`, shared across project module roots and refreshes
/// until the interpreter or its virtualenv configuration changes. `None` when it cannot run or
/// was cancelled.
fn python_probe_output(python: &Path, cancel: &CancellationToken) -> Option<String> {
    cached_python_probe(python, cancel, || {
        // In a neutral directory and without the IDE's own `PYTHONPATH`: the working directory
        // comes first on `sys.path` for `-c`, and neither belongs to the interpreter.
        let dir = crate::python::neutral_dir();
        match dir.as_ref() {
            Some(dir) => query_in_cancellable(
                python,
                &["-c", PYTHON_PATHS],
                dir.path(),
                &[("PYTHONPATH", "")],
                QUERY_TIMEOUT,
                cancel,
            ),
            None => query_in(python, &["-c", PYTHON_PATHS], None, &[("PYTHONPATH", "")], QUERY_TIMEOUT),
        }
    })
}

/// Cache lookup for `probe`, keyed by the interpreter and the files whose changes can alter its
/// output (`python` and, in a virtualenv, `pyvenv.cfg`). Uncached when their metadata is
/// unavailable; failures and cancelled probes are not stored.
fn cached_python_probe(
    python: &Path,
    cancel: &CancellationToken,
    probe: impl FnOnce() -> Option<String>,
) -> Option<String> {
    if cancel.is_cancelled() {
        return None;
    }
    let mut files = vec![python.to_path_buf()];
    files.extend(crate::venv_of(python).map(|venv| venv.join("pyvenv.cfg")));
    let now = stamp(&files);
    if now.iter().any(|(_, meta)| meta.is_none()) {
        let output = probe()?;
        return (!cancel.is_cancelled()).then_some(output);
    }
    if let Some(cached) = PYTHON_PROBE_CACHE.lock().get(python).filter(|c| c.stamp == now) {
        return Some(cached.output.clone());
    }
    let output = probe()?;
    if cancel.is_cancelled() {
        return None;
    }
    let mut cache = PYTHON_PROBE_CACHE.lock();
    if cache.len() >= PYTHON_PROBE_CACHE_LIMIT {
        cache.clear();
    }
    cache.insert(python.to_path_buf(), CachedPythonProbe { stamp: now, output: output.clone() });
    Some(output)
}

fn python_libraries_cancellable(
    python: &Path,
    root: Option<&Path>,
    folders: &[PathBuf],
    cancel: &CancellationToken,
) -> Option<LibraryGroup> {
    let out = python_probe_output(python, cancel)?;
    if cancel.is_cancelled() {
        return None;
    }
    let name = match python_probe_version(&out) {
        Some(version) => crate::discover::python_sdk_from_version(python, "system", root, version).name,
        // An unexpected interpreter prints no usable version: ask it with `--version`,
        // which also falls back to `pyvenv.cfg`.
        None => crate::discover::python_sdk(python, "system", root).map(|s| s.name).unwrap_or_else(|| "Python".into()),
    };
    group(name, "python", library_roots(python_library_paths(&out, folders)))
}

/// The version [`PYTHON_PATHS`] printed (`3.12.3`), the same text `python --version` prints after
/// `Python `. The last valid version line wins, so hook output cannot shadow it; `None` lets the
/// caller probe `--version` instead.
pub(crate) fn python_probe_version(out: &str) -> Option<String> {
    out.lines()
        .rev()
        .filter_map(|l| l.trim().strip_prefix("Python "))
        .map(str::trim)
        .find(|v| is_python_version(v))
        .map(str::to_owned)
}

fn is_python_version(version: &str) -> bool {
    version.split('.').count() == 3
        && version.split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// The `sys.path` and `sysconfig` path lists [`PYTHON_PATHS`] printed, in that order. Hook output
/// may add lines; the last two `[`-prefixed lines are the probe's own.
fn python_probe_paths(out: &str) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut lists = out.lines().filter(|l| l.trim_start().starts_with('[')).rev().take(2).map(parse_python_paths);
    (lists.next().unwrap_or_default(), lists.next().unwrap_or_default())
}

/// The paths [`PYTHON_PATHS`] printed: the `sysconfig` folders, then the `sys.path` ones outside
/// `folders` (an editable install's `.pth` puts the project's own sources there).
pub(crate) fn python_library_paths(out: &str, folders: &[PathBuf]) -> Vec<PathBuf> {
    let (sys_path, sysconfig) = python_probe_paths(out);
    sysconfig.into_iter().chain(outside_folders(sys_path, folders)).collect()
}

/// `sys.path` of `python`; `None` when it cannot run or was cancelled. Always asks the interpreter,
/// for the module roots too: an editable install adds a `.pth` entry without changing any file the
/// cached probe is stamped with.
pub fn python_sys_path(python: &Path, cancel: &CancellationToken) -> Option<Vec<PathBuf>> {
    PYTHON_PROBE_CACHE.lock().remove(python);
    let out = python_probe_output(python, cancel)?;
    Some(python_probe_paths(&out).0)
}

pub(crate) fn parse_python_paths(out: &str) -> Vec<PathBuf> {
    let json = out.lines().rev().find(|l| l.trim_start().starts_with('[')).unwrap_or("[]");
    serde_json::from_str::<Vec<Option<String>>>(json)
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .map(PathBuf::from)
        .collect()
}

#[cfg(test)]
mod python_tests {
    use super::*;

    #[test]
    fn user_paths_inside_or_around_the_project_are_not_library_roots() {
        let folders = [PathBuf::from("/work/app"), PathBuf::from("/work/attached")];
        let paths = ["/work/app/stubs", "/work/app", "/work", "/work/attached/src", "/shared/lib", "/work/apple"];
        assert_eq!(
            outside_folders(paths.iter().map(PathBuf::from).collect(), &folders),
            [PathBuf::from("/shared/lib"), PathBuf::from("/work/apple")]
        );
    }

    #[test]
    fn external_libraries_list_user_paths_outside_the_project_only() {
        let Some(python) = ide_core::needs::program("python3") else { return };
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let (root, attached, shared) = (base.join("app"), base.join("attached"), base.join("shared"));
        for dir in [&root.join("stubs"), &attached.join("src"), &shared] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let text = |p: &Path| p.to_string_lossy().into_owned();
        std::fs::write(root.join("app.py"), "").unwrap();
        let mut s = Settings::default();
        s.languages.python.interpreter = text(&python);
        s.project_structure.dependencies = vec![text(&attached)];
        s.languages.python.interpreter_paths =
            [(text(&python), vec![text(&root.join("stubs")), text(&attached.join("src")), text(&base), text(&shared)])]
                .into();
        let groups = python_groups(&root, &root, &s, &CancellationToken::new());
        let roots: Vec<&Path> = groups.iter().flat_map(|g| &g.roots).map(|r| Path::new(&*r.path)).collect();
        assert!(roots.contains(&shared.as_path()), "{roots:?}");
        // The project's own folders stay editable: a library root opens read-only.
        for inside in [root.join("stubs"), attached.join("src"), base.clone()] {
            assert!(!roots.contains(&inside.as_path()), "{roots:?}");
        }
    }

    /// The interpreter of global settings is not a library of every project (#13315).
    #[test]
    fn python_is_listed_for_python_modules_only() {
        let cases: &[(&str, &[&str], &str, bool)] = &[
            ("Maven", &["pom.xml", "src/main/java/A.java"], ".", false),
            ("Maven module", &["pom.xml", "scripts/a.py", "web/pom.xml"], "web", false),
            ("Maven with scripts", &["pom.xml", "tools/release/a.py"], ".", true),
            ("Python only in dependencies", &["package.json", "node_modules/gyp/a.py"], ".", false),
            ("Bare folder", &["main.py"], ".", true),
            ("Notebooks", &["a.ipynb"], ".", true),
            ("Manifest only", &["pyproject.toml"], ".", true),
            ("Python service", &["pom.xml", "ml/requirements.txt"], "ml", true),
        ];
        for (case, files, module, expected) in cases {
            let tmp = tempfile::tempdir().unwrap();
            let project = tmp.path().canonicalize().unwrap();
            for file in *files {
                let path = project.join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, "").unwrap();
            }
            let root = if *module == "." { project.clone() } else { project.join(module) };
            let listed = is_python_module(&root, &project, &Settings::default(), &CancellationToken::new());
            assert_eq!(listed, *expected, "{case}");
        }
    }

    #[test]
    fn sys_path_is_the_interpreters_own_and_can_be_cancelled() {
        let Some(python) = ide_core::needs::program("python3") else { return };
        let paths = python_sys_path(&python, &CancellationToken::new()).unwrap();
        // Site hooks can add non-filesystem entries for editable packages.
        assert!(paths.iter().any(|p| p.is_absolute()), "{paths:?}");
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert_eq!(python_sys_path(&python, &cancelled), None);
        assert_eq!(python_sys_path(Path::new("/no/such/python"), &CancellationToken::new()), None);
    }

    #[cfg(unix)]
    fn fake_python(dir: &Path, log: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let python = dir.join("fake-python");
        let script = format!("#!/bin/sh\necho \"$*\" >> '{}'\n{body}\n", log.display());
        std::fs::write(&python, script).unwrap();
        std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o755)).unwrap();
        python
    }

    /// A fake interpreter that answers `PYTHON_PATHS` and rejects other queries.
    #[cfg(unix)]
    fn probe_body(sysconfig: &[PathBuf], sys_path: &[PathBuf], version: &str) -> String {
        let sysconfig = serde_json::to_string(sysconfig).unwrap();
        let sys_path = serde_json::to_string(sys_path).unwrap();
        let prefix = "if [ \"$1\" = '-c' ]; then\ncat <<'PY'\n";
        let suffix = "PY\nelse\nexit 1\nfi";
        format!("{prefix}{sysconfig}\n{sys_path}\nPython {version}\n{suffix}")
    }

    /// Cold project cache: paths and version come from one interpreter spawn.
    #[cfg(unix)]
    #[test]
    fn python_libraries_probe_paths_and_version_in_one_spawn() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("app");
        let stdlib = base.join("lib/python3.12");
        let site = stdlib.join("site-packages");
        std::fs::create_dir_all(&site).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("pyproject.toml"), "").unwrap();
        let sysconfig = serde_json::to_string(&[Some(&stdlib), Some(&stdlib), Some(&site), None]).unwrap();
        let src = root.join("src");
        let sys_path = serde_json::to_string(&[Some(&stdlib), Some(&site), Some(&src)]).unwrap();
        let log = base.join("calls.log");
        let body = format!(
            "if [ \"$1\" = '-c' ]; then\ncat <<'PY'\n{sysconfig}\n{sys_path}\nPython 3.12.3\nPY\nelse\nexit 1\nfi"
        );
        let python = fake_python(&base, &log, &body);
        let mut s = Settings::default();
        s.languages.python.interpreter = python.to_string_lossy().into_owned();
        let groups = python_groups(&root, &root, &s, &CancellationToken::new());
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(calls.lines().count(), 1, "{calls}");
        assert!(calls.starts_with("-c "), "{calls}");
        assert_eq!(groups.len(), 1);
        assert_eq!((groups[0].name.as_str(), groups[0].kind.as_str()), ("Python 3.12", "python"));
        let roots: Vec<&str> = groups[0].roots.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(roots, ["python3.12", "site-packages"]);
    }

    /// Without a version line in the probe output, `--version` is queried as before.
    #[cfg(unix)]
    #[test]
    fn python_libraries_fall_back_to_a_version_query_without_a_probe_version() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let stdlib = base.join("lib/python3.11");
        let site = stdlib.join("site-packages");
        std::fs::create_dir_all(&site).unwrap();
        let sysconfig = serde_json::to_string(&[Some(&stdlib), Some(&site)]).unwrap();
        let log = base.join("calls.log");
        let body = format!(
            "if [ \"$1\" = '-c' ]; then\ncat <<'PY'\n{sysconfig}\n[]\nPY\nelif [ \"$1\" = '--version' ]; then\necho 'Python 3.11.2'\nelse\nexit 1\nfi"
        );
        let python = fake_python(&base, &log, &body);
        let group = python_libraries(&python, None, &[]).unwrap();
        assert_eq!(group.name, "Python 3.11");
        let calls = std::fs::read_to_string(&log).unwrap();
        let calls: Vec<&str> = calls.lines().collect();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(calls[0].starts_with("-c "), "{calls:?}");
        assert_eq!(calls[1], "--version");
    }

    /// Module roots sharing an interpreter spawn it once; each root filters its own folders.
    #[cfg(unix)]
    #[test]
    fn python_probe_output_is_shared_across_module_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root_a = base.join("shop/backend");
        let root_b = base.join("shop/frontend");
        let venv = root_a.join(".venv");
        let stdlib = base.join("lib/python3.12");
        let site = stdlib.join("site-packages");
        let src_a = root_a.join("src");
        let src_b = root_b.join("src");
        for dir in [&site, &src_a, &src_b, &venv.join("bin")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(venv.join("pyvenv.cfg"), "home = /usr/bin\n").unwrap();
        let log = base.join("calls.log");
        let body = probe_body(
            &[stdlib.clone(), site.clone()],
            &[stdlib.clone(), site.clone(), src_a.clone(), src_b.clone()],
            "3.12.3",
        );
        let python = fake_python(&venv.join("bin"), &log, &body);
        let group_a = python_libraries(&python, Some(&root_a), std::slice::from_ref(&root_a)).unwrap();
        let group_b = python_libraries(&python, Some(&root_b), std::slice::from_ref(&root_b)).unwrap();
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(calls.lines().count(), 1, "{calls}");
        assert_eq!(group_a.name, "Python 3.12 (backend)");
        assert_eq!(group_b.name, "Python 3.12 (.venv)");
        let roots =
            |group: &LibraryGroup| group.roots.iter().map(|r| Path::new(&*r.path).to_path_buf()).collect::<Vec<_>>();
        let (a, b) = (roots(&group_a), roots(&group_b));
        assert!(a.contains(&site) && a.contains(&src_b) && !a.contains(&src_a), "{a:?}");
        assert!(b.contains(&site) && b.contains(&src_a) && !b.contains(&src_b), "{b:?}");
    }

    /// Rewriting the interpreter or a virtualenv's `pyvenv.cfg` invalidates the shared probe.
    #[cfg(unix)]
    #[test]
    fn python_probe_output_follows_interpreter_and_venv_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let bin = base.join("bin");
        let stdlib = base.join("lib/python3.12");
        let site = stdlib.join("site-packages");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&site).unwrap();
        let log = base.join("calls.log");
        let calls = |log: &Path| std::fs::read_to_string(log).unwrap_or_default().lines().count();
        let body = probe_body(&[stdlib.clone(), site.clone()], &[stdlib.clone(), site.clone()], "3.12.3");
        let python = fake_python(&bin, &log, &body);
        assert_eq!(python_libraries(&python, None, &[]).unwrap().name, "Python 3.12");
        assert_eq!(calls(&log), 1);

        // Same path, rewritten with a different length and version: spawn again.
        let stdlib_13 = base.join("lib/python3.13");
        let site_13 = stdlib_13.join("site-packages");
        let dynload = stdlib_13.join("lib-dynload");
        std::fs::create_dir_all(&site_13).unwrap();
        std::fs::create_dir_all(&dynload).unwrap();
        let body_13 = probe_body(
            &[stdlib_13.clone(), site_13.clone()],
            &[stdlib_13.clone(), site_13.clone(), dynload.clone()],
            "3.13.0",
        );
        assert_ne!(body.len(), body_13.len());
        fake_python(&bin, &log, &body_13);
        let group = python_libraries(&python, None, &[]).unwrap();
        assert_eq!(group.name, "Python 3.13");
        assert!(group.roots.iter().any(|r| r.name == "lib-dynload"), "{group:?}");
        assert_eq!(calls(&log), 2);

        // A virtualenv's pyvenv.cfg is part of the key too.
        let venv = base.join(".venv");
        std::fs::create_dir_all(venv.join("bin")).unwrap();
        let cfg = venv.join("pyvenv.cfg");
        std::fs::write(&cfg, "home = /usr/bin\n").unwrap();
        let venv_log = base.join("venv-calls.log");
        let venv_body =
            probe_body(&[stdlib_13.clone(), site_13.clone()], &[stdlib_13.clone(), site_13.clone()], "3.13.0");
        let venv_python = fake_python(&venv.join("bin"), &venv_log, &venv_body);
        assert_eq!(python_libraries(&venv_python, None, &[]).unwrap().name, "Python 3.13 (.venv)");
        assert_eq!(calls(&venv_log), 1);
        std::fs::write(&cfg, "home = /usr/bin\nversion = 3.13.0\n").unwrap();
        assert_eq!(python_libraries(&venv_python, None, &[]).unwrap().name, "Python 3.13 (.venv)");
        assert_eq!(calls(&venv_log), 2);
    }

    /// Show Paths lists what an install just added to `sys.path`.
    #[cfg(unix)]
    #[test]
    fn python_sys_path_asks_the_interpreter_again() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let bin = base.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = base.join("calls.log");
        let list = base.join("sys-path.json");
        std::fs::write(&list, "[\"/one\"]\n").unwrap();
        let python = fake_python(&bin, &log, &format!("echo '[]'; cat '{}'; echo 'Python 3.12.3'", list.display()));
        let cancel = CancellationToken::new();
        assert_eq!(python_sys_path(&python, &cancel).unwrap(), [PathBuf::from("/one")]);
        std::fs::write(&list, "[\"/one\", \"/editable\"]\n").unwrap();
        assert_eq!(python_sys_path(&python, &cancel).unwrap(), [PathBuf::from("/one"), PathBuf::from("/editable")]);
    }

    #[test]
    fn cached_python_probe_shares_output_until_metadata_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let venv = tmp.path().join(".venv");
        std::fs::create_dir_all(venv.join("bin")).unwrap();
        let python = venv.join("bin/python");
        std::fs::write(&python, "one").unwrap();
        let cfg = venv.join("pyvenv.cfg");
        std::fs::write(&cfg, "home = /usr/bin\n").unwrap();
        let calls = std::cell::Cell::new(0);
        let probe = || {
            calls.set(calls.get() + 1);
            Some(format!("output {}", calls.get()))
        };
        let cancel = CancellationToken::new();
        assert_eq!(cached_python_probe(&python, &cancel, probe).as_deref(), Some("output 1"));
        assert_eq!(cached_python_probe(&python, &cancel, probe).as_deref(), Some("output 1"));
        assert_eq!(calls.get(), 1);

        // A rewritten interpreter (new length) invalidates the cached output.
        std::fs::write(&python, "version two").unwrap();
        assert_eq!(cached_python_probe(&python, &cancel, probe).as_deref(), Some("output 2"));
        assert_eq!(calls.get(), 2);

        // A rewritten virtualenv configuration invalidates it too.
        std::fs::write(&cfg, "home = /usr/bin\nversion = 3.13.0\n").unwrap();
        assert_eq!(cached_python_probe(&python, &cancel, probe).as_deref(), Some("output 3"));
        assert_eq!(calls.get(), 3);

        // Cancelling skips both the probe and the cached output.
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert_eq!(cached_python_probe(&python, &cancelled, probe), None);
        assert_eq!(calls.get(), 3);

        // Failures and probes cancelled before returning an output are not cached.
        let fresh = tmp.path().join("fresh/python");
        std::fs::create_dir_all(fresh.parent().unwrap()).unwrap();
        std::fs::write(&fresh, "one").unwrap();
        assert_eq!(cached_python_probe(&fresh, &cancel, || None), None);
        assert_eq!(cached_python_probe(&fresh, &cancel, probe).as_deref(), Some("output 4"));
        assert_eq!(calls.get(), 4);

        let later = tmp.path().join("later/python");
        std::fs::create_dir_all(later.parent().unwrap()).unwrap();
        std::fs::write(&later, "one").unwrap();
        let stop = CancellationToken::new();
        let cancelling = || {
            stop.cancel();
            Some("late".to_owned())
        };
        assert_eq!(cached_python_probe(&later, &stop, cancelling), None);
        assert_eq!(cached_python_probe(&later, &CancellationToken::new(), probe).as_deref(), Some("output 5"));
        assert_eq!(calls.get(), 5);
    }
}
