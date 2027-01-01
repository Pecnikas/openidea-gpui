//! PHP executables.

use super::*;

/// Where a PHP on the search path comes from: its version manager or distribution,
/// "system" for one of the system's own bin directories, "path" for anything else.
pub(crate) fn php_source(path: &Path, home: Option<&Path>) -> &'static str {
    let under = |dir: &str| home.is_some_and(|h| path.starts_with(h.join(dir)));
    if under(".phpbrew") {
        "phpbrew"
    } else if under(".phpenv") {
        "phpenv"
    } else if under(".config/herd-lite") || under("Library/Application Support/Herd") {
        "herd"
    } else if path.starts_with("/opt/homebrew") || path.starts_with("/usr/local/opt") {
        "homebrew"
    } else if let Some(manager) = version_managers::manager_of(path) {
        manager
    } else if path.parent().is_some_and(ide_core::tool_path::is_system_dir) {
        "system"
    } else {
        "path"
    }
}

/// A PHP CLI named with its version, as Debian / Ubuntu (`ppa:ondrej/php`) install them:
/// `php8.1`, `php81`. Not `php-cgi8.1`, `phpize8.1` or `phpdbg8.1`.
pub(crate) fn is_versioned_php_name(name: &str) -> bool {
    let name = name.strip_suffix(".exe").unwrap_or(name);
    let Some(version) = name.strip_prefix("php") else { return false };
    let mut parts = version.splitn(2, '.');
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    parts.next().is_some_and(digits) && parts.next().is_none_or(digits)
}

/// The versioned PHP CLIs in `dirs`, in `PATH` order (sorted by name within a directory).
pub(crate) fn versioned_php_in(dirs: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for dir in dirs {
        if version_managers::is_shims_dir(&dir) {
            continue;
        }
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| is_versioned_php_name(n))
            .collect();
        names.sort();
        found.extend(names.into_iter().map(|n| dir.join(n)).filter(|p| p.is_file()));
    }
    found
}

/// `php` CLIs: every one on `PATH` (also versioned ones, `php8.1`), Homebrew's versioned
/// formulae, PHP version managers, Laravel Herd, and the usual Windows distributions (XAMPP, Laragon).
pub(crate) fn php() -> Vec<Sdk> {
    let mut found: Vec<(PathBuf, &'static str)> = Vec::new();
    let home = home_dir();
    for p in executables_in("php", std::env::split_paths(&search_path())) {
        if version_managers::is_shim(&p) {
            continue;
        }
        let source = php_source(&p, home.as_deref());
        found.push((p, source));
    }
    // After the plain `php`: deduplication keeps `/usr/bin/php` over the `php8.3` it links to.
    for p in versioned_php_in(std::env::split_paths(&search_path())) {
        let source = php_source(&p, home.as_deref());
        found.push((p, source));
    }
    let named = |dir: &Path, prefix: &str| -> Vec<PathBuf> {
        subdirs(dir)
            .into_iter()
            .filter(|d| d.file_name().is_some_and(|n| n.to_string_lossy().starts_with(prefix)))
            .collect()
    };
    for opt in ["/opt/homebrew/opt", "/usr/local/opt"] {
        for d in named(Path::new(opt), "php") {
            found.push((d.join("bin").join(exe("php")), "homebrew"));
        }
    }
    for d in named(Path::new("/usr/local"), "php") {
        found.push((d.join("bin").join(exe("php")), "system"));
    }
    if let Some(home) = &home {
        for v in subdirs(&home.join(".phpbrew/php")).into_iter().rev() {
            found.push((v.join("bin").join(exe("php")), "phpbrew"));
        }
        for v in subdirs(&home.join(".phpenv/versions")).into_iter().rev() {
            found.push((v.join("bin").join(exe("php")), "phpenv"));
        }
        found.push((home.join(".config/herd-lite/bin").join(exe("php")), "herd"));
        let herd = home.join("Library/Application Support/Herd/bin");
        for entry in std::fs::read_dir(&herd).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("php") && !name.contains('-') && entry.path().is_file() {
                found.push((entry.path(), "herd"));
            }
        }
    }
    if cfg!(windows) {
        found.push((PathBuf::from(r"C:\xampp\php\php.exe"), "xampp"));
        found.push((PathBuf::from(r"C:\php\php.exe"), "system"));
        for d in subdirs(Path::new(r"C:\laragon\bin\php")) {
            found.push((d.join("php.exe"), "laragon"));
        }
    }
    let found = dedupe_by_real_path(found);
    let mut sdks = par_map(&found, |(path, source)| {
        let version = query(path, &["-r", "echo PHP_VERSION;"], VERSION_TIMEOUT)?;
        let version = version.trim().to_owned();
        if version.is_empty() {
            return None;
        }
        Some(Sdk {
            path: path.clone().into(),
            name: format!("PHP {version}"),
            version: Some(version),
            source: (*source).to_owned(),
            home: path.parent().and_then(Path::parent).map(Into::into),
            extra: None,
        })
    });
    newest_first(&mut sdks);
    sdks
}
