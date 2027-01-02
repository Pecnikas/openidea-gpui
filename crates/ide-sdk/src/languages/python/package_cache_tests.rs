use super::*;
use std::cell::Cell;

/// A fake virtualenv at `<tmp>/venv` with an interpreter, `pyvenv.cfg` and `site-packages`.
fn fake_venv(tmp: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let home = tmp.join("venv");
    let python = home.join(bin_dir()).join(exe("python"));
    std::fs::create_dir_all(python.parent().unwrap()).unwrap();
    std::fs::write(&python, "").unwrap();
    std::fs::write(home.join("pyvenv.cfg"), format!("home = {}\n", tmp.join("base").display())).unwrap();
    let site = home.join("Lib").join("site-packages");
    std::fs::create_dir_all(&site).unwrap();
    (home, python, site)
}

fn package(version: &str, latest: Option<&str>) -> Vec<PythonPackage> {
    vec![PythonPackage { name: "requests".into(), version: version.into(), latest_version: latest.map(str::to_owned) }]
}

fn counted(runs: &Cell<usize>, version: &str, latest: Option<&str>) -> IdeResult<Vec<PythonPackage>> {
    runs.set(runs.get() + 1);
    Ok(package(version, latest))
}

#[test]
fn installed_packages_are_reused_until_its_virtualenv_or_site_packages_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let (home, python, site) = fake_venv(tmp.path());
    let cache = Mutex::new(PackagesCache::new());
    let cancel = CancellationToken::new();
    let runs = Cell::new(0);

    let first = cached_list_packages_in(&cache, &python, &cancel, || counted(&runs, "2.31", None)).unwrap();
    assert_eq!(runs.get(), 1);
    assert_eq!(first[0].version, "2.31");
    // Same interpreter, virtualenv and site-packages: the cached list is returned.
    let reused = cached_list_packages_in(&cache, &python, &cancel, || counted(&runs, "9.9.9", None)).unwrap();
    assert_eq!(runs.get(), 1);
    assert_eq!(reused[0].version, "2.31");

    // Installing a package changes the site-packages folder's modification time.
    std::thread::sleep(Duration::from_millis(50));
    std::fs::create_dir(site.join("requests-2.32.dist-info")).unwrap();
    let installed = cached_list_packages_in(&cache, &python, &cancel, || counted(&runs, "2.32", None)).unwrap();
    assert_eq!(runs.get(), 2);
    assert_eq!(installed[0].version, "2.32");

    // Rewriting `pyvenv.cfg` with longer content changes the interpreter's fingerprint.
    let cfg = format!("home = {}\nversion_info = 3.12.1.final.0\n", tmp.path().join("base").display());
    std::fs::write(home.join("pyvenv.cfg"), cfg).unwrap();
    let changed = cached_list_packages_in(&cache, &python, &cancel, || counted(&runs, "2.33", None)).unwrap();
    assert_eq!(runs.get(), 3);
    assert_eq!(changed[0].version, "2.33");
}

#[test]
fn failed_or_cancelled_package_lists_are_not_cached() {
    let tmp = tempfile::tempdir().unwrap();
    let (home, python, _site) = fake_venv(tmp.path());
    let cache = Mutex::new(PackagesCache::new());
    let cancel = CancellationToken::new();
    let runs = Cell::new(0);

    let failed = cached_list_packages_in(&cache, &python, &cancel, || {
        runs.set(runs.get() + 1);
        Err(IdeError::unavailable("pip failed"))
    });
    assert_eq!(failed.err().map(|e| e.kind), Some(ide_core::error::ErrorKind::Unavailable));
    assert_eq!(runs.get(), 1);
    let found = cached_list_packages_in(&cache, &python, &cancel, || counted(&runs, "2.31", None)).unwrap();
    assert_eq!(runs.get(), 2);
    assert_eq!(found[0].version, "2.31");

    // A cancelled request is not answered from the cache, nor cached itself.
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let result = cached_list_packages_in(&cache, &python, &cancelled, || counted(&runs, "9.9.9", None));
    assert_eq!(result.err().map(|e| e.kind), Some(ide_core::error::ErrorKind::Cancelled));
    assert_eq!(runs.get(), 2);

    // Invalidate the cached list, then cancel while the list is being read.
    let cfg = format!("home = {}\nversion_info = 3.12.1.final.0\n", tmp.path().join("base").display());
    std::fs::write(home.join("pyvenv.cfg"), cfg).unwrap();
    let stopping = CancellationToken::new();
    let result = cached_list_packages_in(&cache, &python, &stopping, || {
        runs.set(runs.get() + 1);
        stopping.cancel();
        Err(IdeError::cancelled())
    });
    assert_eq!(result.err().map(|e| e.kind), Some(ide_core::error::ErrorKind::Cancelled));
    assert_eq!(runs.get(), 3);
    let recovered =
        cached_list_packages_in(&cache, &python, &CancellationToken::new(), || counted(&runs, "2.32", None)).unwrap();
    assert_eq!(runs.get(), 4);
    assert_eq!(recovered[0].version, "2.32");
}

#[test]
fn outdated_package_lists_bypass_the_cache() {
    let tmp = tempfile::tempdir().unwrap();
    let (_home, python, _site) = fake_venv(tmp.path());
    let cancel = CancellationToken::new();
    let runs = Cell::new(0);

    let installed = list_packages_cached(&python, false, &cancel, || counted(&runs, "2.31", None)).unwrap();
    assert_eq!(runs.get(), 1);
    assert_eq!(installed[0].latest_version, None);
    let reused = list_packages_cached(&python, false, &cancel, || counted(&runs, "9.9.9", None)).unwrap();
    assert_eq!(runs.get(), 1);
    assert_eq!(reused[0].version, "2.31");

    let outdated = list_packages_cached(&python, true, &cancel, || counted(&runs, "2.31", Some("2.32"))).unwrap();
    assert_eq!(runs.get(), 2);
    assert_eq!(outdated[0].latest_version.as_deref(), Some("2.32"));
    let again = list_packages_cached(&python, true, &cancel, || counted(&runs, "2.31", Some("2.33"))).unwrap();
    assert_eq!(runs.get(), 3);
    assert_eq!(again[0].latest_version.as_deref(), Some("2.33"));
    // The outdated answers did not replace the cached installed list.
    let still = list_packages_cached(&python, false, &cancel, || counted(&runs, "9.9.9", None)).unwrap();
    assert_eq!(runs.get(), 3);
    assert_eq!(still[0].version, "2.31");
    assert_eq!(still[0].latest_version, None);
}

#[test]
fn shims_and_interpreters_without_metadata_are_asked_every_time() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = Mutex::new(PackagesCache::new());
    let cancel = CancellationToken::new();
    let runs = Cell::new(0);

    // No metadata: the interpreter is gone.
    let gone = tmp.path().join("gone").join(exe("python"));
    cached_list_packages_in(&cache, &gone, &cancel, || counted(&runs, "1", None)).unwrap();
    cached_list_packages_in(&cache, &gone, &cancel, || counted(&runs, "2", None)).unwrap();
    assert_eq!(runs.get(), 2);

    // A version manager's shim runs whichever interpreter is currently selected.
    let shim = tmp.path().join("shims").join(exe("python"));
    std::fs::create_dir_all(shim.parent().unwrap()).unwrap();
    std::fs::write(&shim, "shim").unwrap();
    assert!(crate::discover::is_shim(&shim));
    cached_list_packages_in(&cache, &shim, &cancel, || counted(&runs, "3", None)).unwrap();
    cached_list_packages_in(&cache, &shim, &cancel, || counted(&runs, "4", None)).unwrap();
    assert_eq!(runs.get(), 4);
}

#[test]
fn interpreters_that_see_other_folders_are_asked_every_time() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = Mutex::new(PackagesCache::new());
    let cancel = CancellationToken::new();
    let runs = Cell::new(0);

    // A virtualenv that shares the system's packages, then an installation without a virtualenv.
    let (home, python, _site) = fake_venv(tmp.path());
    std::fs::write(home.join("pyvenv.cfg"), "home = /usr\ninclude-system-site-packages = true\n").unwrap();
    cached_list_packages_in(&cache, &python, &cancel, || counted(&runs, "1", None)).unwrap();
    cached_list_packages_in(&cache, &python, &cancel, || counted(&runs, "2", None)).unwrap();
    assert_eq!(runs.get(), 2);
    std::fs::remove_file(home.join("pyvenv.cfg")).unwrap();
    cached_list_packages_in(&cache, &python, &cancel, || counted(&runs, "3", None)).unwrap();
    cached_list_packages_in(&cache, &python, &cancel, || counted(&runs, "4", None)).unwrap();
    assert_eq!(runs.get(), 4);
}

#[test]
fn the_package_cache_is_bounded() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = Mutex::new(PackagesCache::new());
    let cancel = CancellationToken::new();
    let runs = Cell::new(0);
    let pythons: Vec<PathBuf> = (0..=PACKAGES_CACHE_LIMIT)
        .map(|i| {
            let dir = tmp.path().join(format!("venv{i}"));
            let (_, python, _) = fake_venv(&dir);
            python
        })
        .collect();
    for python in &pythons {
        cached_list_packages_in(&cache, python, &cancel, || counted(&runs, "1.0", None)).unwrap();
    }
    assert_eq!(runs.get(), PACKAGES_CACHE_LIMIT + 1);
    // The cache was cleared when full: the first interpreter is asked again.
    cached_list_packages_in(&cache, &pythons[0], &cancel, || counted(&runs, "1.0", None)).unwrap();
    assert_eq!(runs.get(), PACKAGES_CACHE_LIMIT + 2);
    // The last one is still cached.
    cached_list_packages_in(&cache, pythons.last().unwrap(), &cancel, || counted(&runs, "1.0", None)).unwrap();
    assert_eq!(runs.get(), PACKAGES_CACHE_LIMIT + 2);
}

/// A fake uv virtualenv at `<tmp>/venv`: `pyvenv.cfg` names the base with a fake `uv` there.
fn fake_uv_venv(tmp: &Path) -> (PathBuf, PathBuf) {
    let base = tmp.join("base");
    let uv = base.join(bin_dir()).join(exe("uv"));
    std::fs::create_dir_all(uv.parent().unwrap()).unwrap();
    std::fs::write(&uv, "").unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&uv, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let home = tmp.join("venv");
    let python = home.join(bin_dir()).join(exe("python"));
    std::fs::create_dir_all(python.parent().unwrap()).unwrap();
    std::fs::write(&python, "").unwrap();
    // `pyvenv.cfg` names the scripts folder on Unix, the installation root on Windows.
    let scripts = if cfg!(windows) { base.clone() } else { base.join(bin_dir()) };
    std::fs::write(home.join("pyvenv.cfg"), format!("home = {}\nuv = 0.1.0\n", scripts.display())).unwrap();
    (home, python)
}

#[test]
fn configured_index_is_reused_until_the_interpreter_or_config_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let (home, python) = fake_uv_venv(tmp.path());
    let project = tmp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let config = project.join("uv.toml");
    std::fs::write(&config, "index-url = \"https://pypi.acme.dev/simple\"\n").unwrap();

    let installer = installer(&python).unwrap();
    assert!(matches!(&installer, Installer::Uv(_)));
    let cache = Mutex::new(IndexCache::new());
    let cancel = CancellationToken::new();
    let runs = Cell::new(0);
    let read = |url: &str| -> IdeResult<Option<String>> {
        runs.set(runs.get() + 1);
        Ok(Some(url.to_owned()))
    };

    let stamp = index_stamp(&python, Some(&project), &installer);
    let first =
        cached_configured_index_in(&cache, &python, &cancel, stamp, || read("https://pypi.acme.dev/simple")).unwrap();
    assert_eq!(runs.get(), 1);
    assert_eq!(first.as_deref(), Some("https://pypi.acme.dev/simple"));

    // Same interpreter, project and configuration files: the cached answer, the read does not run.
    let stamp = index_stamp(&python, Some(&project), &installer);
    let reused =
        cached_configured_index_in(&cache, &python, &cancel, stamp, || read("https://pypi.other.example/simple"))
            .unwrap();
    assert_eq!(runs.get(), 1);
    assert_eq!(reused.as_deref(), Some("https://pypi.acme.dev/simple"));

    // Editing `uv.toml` changes its stamp, so the index is read again.
    std::fs::write(&config, "index-url = \"https://pypi.changed.example/simple\"\n").unwrap();
    let stamp = index_stamp(&python, Some(&project), &installer);
    let edited =
        cached_configured_index_in(&cache, &python, &cancel, stamp, || read("https://pypi.changed.example/simple"))
            .unwrap();
    assert_eq!(runs.get(), 2);
    assert_eq!(edited.as_deref(), Some("https://pypi.changed.example/simple"));

    // Rewriting `pyvenv.cfg` with longer content changes the interpreter's fingerprint.
    let cfg = format!("home = {}\nuv = 0.1.0\nversion_info = 3.12.1.final.0\n", tmp.path().join("base").display());
    std::fs::write(home.join("pyvenv.cfg"), cfg).unwrap();
    let stamp = index_stamp(&python, Some(&project), &installer);
    let changed =
        cached_configured_index_in(&cache, &python, &cancel, stamp, || read("https://pypi.new.example/simple"))
            .unwrap();
    assert_eq!(runs.get(), 3);
    assert_eq!(changed.as_deref(), Some("https://pypi.new.example/simple"));
}

#[test]
fn failed_or_cancelled_configured_index_is_not_cached() {
    let tmp = tempfile::tempdir().unwrap();
    let (_home, python) = fake_uv_venv(tmp.path());
    let project = tmp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let installer = installer(&python).unwrap();
    let cache = Mutex::new(IndexCache::new());
    let cancel = CancellationToken::new();
    let runs = Cell::new(0);

    let stamp = index_stamp(&python, Some(&project), &installer);
    let failed = cached_configured_index_in(&cache, &python, &cancel, stamp, || {
        runs.set(runs.get() + 1);
        Err(IdeError::unavailable("pip failed"))
    });
    assert_eq!(failed.err().map(|e| e.kind), Some(ide_core::error::ErrorKind::Unavailable));
    assert_eq!(runs.get(), 1);
    let stamp = index_stamp(&python, Some(&project), &installer);
    let found = cached_configured_index_in(&cache, &python, &cancel, stamp, || {
        runs.set(runs.get() + 1);
        Ok(Some("https://pypi.acme.dev/simple".to_owned()))
    })
    .unwrap();
    assert_eq!(runs.get(), 2);
    assert_eq!(found.as_deref(), Some("https://pypi.acme.dev/simple"));

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let stamp = index_stamp(&python, Some(&project), &installer);
    let result = cached_configured_index_in(&cache, &python, &cancelled, stamp, || {
        runs.set(runs.get() + 1);
        Ok(Some("https://pypi.other.example/simple".to_owned()))
    });
    assert_eq!(result.err().map(|e| e.kind), Some(ide_core::error::ErrorKind::Cancelled));
    assert_eq!(runs.get(), 2);
}

#[test]
fn configured_index_reads_uv_configuration() {
    // Environment overrides win over config files; a developer machine setting one is not this test's subject.
    let overridden =
        ["PIP_INDEX_URL", "PIP_EXTRA_INDEX_URL", "UV_INDEX_URL", "UV_EXTRA_INDEX_URL", "UV_DEFAULT_INDEX", "UV_INDEX"];
    if overridden.iter().any(|key| std::env::var_os(key).is_some()) {
        ide_core::needs::skipped("no-python-index", "the environment names a package index");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (_home, python) = fake_uv_venv(tmp.path());
    let project = tmp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let config = project.join("uv.toml");
    let cancel = CancellationToken::new();
    std::fs::write(&config, "index-url = \"https://pypi.acme.dev/simple\"\n").unwrap();
    assert_eq!(
        configured_index(&python, Some(&project), &cancel).unwrap().as_deref(),
        Some("https://pypi.acme.dev/simple")
    );
    // Editing `uv.toml` invalidates the cached index.
    std::fs::write(&config, "index-url = \"https://pypi.changed.example/simple\"\n").unwrap();
    assert_eq!(
        configured_index(&python, Some(&project), &cancel).unwrap().as_deref(),
        Some("https://pypi.changed.example/simple")
    );
}

#[cfg(unix)]
mod fake_pip_tests {
    use crate::python::{configured_index, list_packages};
    use crate::{bin_dir, exe};
    use ide_core::CancellationToken;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::time::Duration;

    fn write_python(python: &Path, script: &str) {
        std::fs::write(python, script).unwrap();
        std::fs::set_permissions(python, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn list_packages_reuses_a_fake_pips_list_until_the_site_or_interpreter_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("venv");
        let python = home.join(bin_dir()).join(exe("python"));
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        let site = home.join("Lib").join("site-packages");
        std::fs::create_dir_all(&site).unwrap();
        std::fs::write(home.join("pyvenv.cfg"), format!("home = {}\n", tmp.path().join("base").display())).unwrap();
        let log = tmp.path().join("pip.log");
        let state = tmp.path().join("packages.json");
        let slow = tmp.path().join("slow");
        let fail = tmp.path().join("fail");
        std::fs::write(&state, r#"[{"name":"requests","version":"2.31.0"}]"#).unwrap();
        let script = |extra: &str| {
            let text = format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\ncase \"$*\" in\n\
                     *--version*) echo 'pip 24.0' ;;\n\
                     *'list --format json --outdated'*)\n\
                       if [ -f '{slow}' ]; then exec sleep 30; fi\n\
                       echo '[{{\"name\":\"requests\",\"version\":\"2.31.0\",\"latest_version\":\"2.32.0\"}}]' ;;\n\
                     *'list --format json'*)\n\
                       if [ -f '{slow}' ]; then exec sleep 30; fi\n\
                       if [ -f '{fail}' ]; then echo 'pip failed' >&2; exit 1; fi\n\
                       cat '{state}' ;;\n\
                     esac\n{extra}\n",
                log = log.display(),
                slow = slow.display(),
                fail = fail.display(),
                state = state.display(),
            );
            write_python(&python, &text);
        };
        script("");
        let spawns = || std::fs::read_to_string(&log).unwrap_or_default().lines().count();
        let list_spawns = || {
            std::fs::read_to_string(&log)
                .unwrap_or_default()
                .lines()
                .filter(|line| line.contains("list --format json"))
                .count()
        };
        let cancel = CancellationToken::new();

        let first = list_packages(&python, false, &cancel).unwrap();
        assert_eq!(first[0].version, "2.31.0");
        assert_eq!(list_spawns(), 1);
        let after_first = spawns();
        // A second look within the cache window does not spawn pip at all.
        let reused = list_packages(&python, false, &cancel).unwrap();
        assert_eq!(reused[0].version, "2.31.0");
        assert_eq!(spawns(), after_first);

        // Installing a package changes the site-packages folder's modification time.
        std::thread::sleep(Duration::from_millis(50));
        std::fs::create_dir(site.join("requests-2.32.dist-info")).unwrap();
        std::fs::write(&state, r#"[{"name":"requests","version":"2.32.0"}]"#).unwrap();
        let installed = list_packages(&python, false, &cancel).unwrap();
        assert_eq!(installed[0].version, "2.32.0");
        assert_eq!(list_spawns(), 2);

        // Rewriting the interpreter with longer content changes its fingerprint.
        script("# upgraded");
        std::fs::write(&state, r#"[{"name":"requests","version":"2.33.0"}]"#).unwrap();
        let changed = list_packages(&python, false, &cancel).unwrap();
        assert_eq!(changed[0].version, "2.33.0");
        assert_eq!(list_spawns(), 3);

        // A failure is not cached: after it clears, the next request asks pip again.
        std::thread::sleep(Duration::from_millis(50));
        std::fs::create_dir(site.join("requests-2.33.dist-info")).unwrap();
        std::fs::write(&state, r#"[{"name":"requests","version":"2.34.0"}]"#).unwrap();
        std::fs::write(&fail, "").unwrap();
        assert!(list_packages(&python, false, &cancel).is_err());
        std::fs::remove_file(&fail).unwrap();
        let recovered = list_packages(&python, false, &cancel).unwrap();
        assert_eq!(recovered[0].version, "2.34.0");

        // A cancelled request is not cached either: the next request reads the list again.
        std::thread::sleep(Duration::from_millis(50));
        std::fs::create_dir(site.join("requests-2.34.dist-info")).unwrap();
        std::fs::write(&state, r#"[{"name":"requests","version":"2.35.0"}]"#).unwrap();
        std::fs::write(&slow, "").unwrap();
        let stopping = CancellationToken::new();
        let trigger = stopping.clone();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            trigger.cancel();
        });
        let cancelled = list_packages(&python, false, &stopping);
        canceller.join().unwrap();
        assert_eq!(cancelled.err().map(|e| e.kind), Some(ide_core::error::ErrorKind::Cancelled));
        std::fs::remove_file(&slow).unwrap();
        let after_cancel = list_packages(&python, false, &cancel).unwrap();
        assert_eq!(after_cancel[0].version, "2.35.0");

        // A token cancelled before the request is not answered from the cache, and spawns nothing.
        let pre = CancellationToken::new();
        pre.cancel();
        let before = spawns();
        let cancelled = list_packages(&python, false, &pre);
        assert_eq!(cancelled.err().map(|e| e.kind), Some(ide_core::error::ErrorKind::Cancelled));
        assert_eq!(spawns(), before);

        // `outdated` always asks pip, leaving the cached installed list as it was.
        let before_outdated = list_spawns();
        let outdated = list_packages(&python, true, &cancel).unwrap();
        assert_eq!(outdated[0].latest_version.as_deref(), Some("2.32.0"));
        assert_eq!(list_spawns(), before_outdated + 1);
        let outdated = list_packages(&python, true, &cancel).unwrap();
        assert_eq!(outdated[0].latest_version.as_deref(), Some("2.32.0"));
        assert_eq!(list_spawns(), before_outdated + 2);
        let still = list_packages(&python, false, &cancel).unwrap();
        assert_eq!(still[0].version, "2.35.0");
        assert_eq!(still[0].latest_version, None);
        assert_eq!(list_spawns(), before_outdated + 2);
    }

    #[test]
    fn configured_index_reuses_a_fake_pips_config_until_the_config_or_interpreter_changes() {
        if ["PIP_INDEX_URL", "PIP_EXTRA_INDEX_URL"].iter().any(|key| std::env::var_os(key).is_some()) {
            ide_core::needs::skipped("no-python-index", "the environment names a package index");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("venv");
        let python = home.join(bin_dir()).join(exe("python"));
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(home.join("pyvenv.cfg"), format!("home = {}\n", tmp.path().join("base").display())).unwrap();
        let log = tmp.path().join("pip.log");
        let text = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\ncase \"$*\" in\n\
                 *--version*) echo 'pip 24.0' ;;\n\
                 *'config list'*)\n\
                   if [ -f '{home}/pip.conf' ]; then\n\
                     printf \"global.index-url='%s'\\n\" \"$(sed -n 's/^index-url *= *//p' '{home}/pip.conf')\"\n\
                   fi ;;\n\
                 esac\n",
            log = log.display(),
            home = home.display(),
        );
        write_python(&python, &text);
        std::fs::write(home.join("pip.conf"), "index-url = https://pypi.acme.dev/simple\n").unwrap();
        let cancel = CancellationToken::new();
        let configs = || {
            std::fs::read_to_string(&log)
                .unwrap_or_default()
                .lines()
                .filter(|line| line.contains("config list"))
                .count()
        };

        let first = configured_index(&python, None, &cancel).unwrap();
        assert_eq!(first.as_deref(), Some("https://pypi.acme.dev/simple"));
        assert_eq!(configs(), 1);
        let reused = configured_index(&python, None, &cancel).unwrap();
        assert_eq!(reused.as_deref(), Some("https://pypi.acme.dev/simple"));
        assert_eq!(configs(), 1, "the cached index does not run pip config again");

        std::fs::write(home.join("pip.conf"), "index-url = https://pypi.changed.example/simple\n").unwrap();
        let edited = configured_index(&python, None, &cancel).unwrap();
        assert_eq!(edited.as_deref(), Some("https://pypi.changed.example/simple"));
        assert_eq!(configs(), 2);

        let cfg = format!("home = {}\nversion_info = 3.12.1.final.0\n", tmp.path().join("base").display());
        std::fs::write(home.join("pyvenv.cfg"), cfg).unwrap();
        let changed = configured_index(&python, None, &cancel).unwrap();
        assert_eq!(changed.as_deref(), Some("https://pypi.changed.example/simple"));
        assert_eq!(configs(), 3);
    }
}
