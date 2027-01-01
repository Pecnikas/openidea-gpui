//! Node.js and its package managers.

use super::*;

/// Node's own version managers, by where they keep installs below the home directory.
const NODE_MANAGERS: &[(&str, &str)] =
    &[(".nvm/versions/node", "nvm"), (".volta/tools/image/node", "volta"), (".local/share/fnm/node-versions", "fnm")];

/// Where a Node on the search path comes from: its version manager, "system" for one
/// of the system's own bin directories, "path" for anything else the user put on `PATH`.
pub(crate) fn node_source(path: &Path, home: Option<&Path>) -> &'static str {
    let managed = home.and_then(|home| {
        NODE_MANAGERS.iter().find(|(dir, _)| path.starts_with(home.join(dir))).map(|(_, manager)| *manager)
    });
    managed.or_else(|| version_managers::manager_of(path)).unwrap_or_else(|| {
        if path.parent().is_some_and(ide_core::tool_path::is_system_dir) { "system" } else { "path" }
    })
}

/// Installed Node SDKs, optionally including directories from a child's PATH.
pub fn detect_node(child_path: Option<&OsStr>) -> Vec<Sdk> {
    let mut found: Vec<(PathBuf, &'static str)> = Vec::new();
    #[cfg(windows)]
    let nvm = {
        let home = host_var_os("NVM_HOME").map(PathBuf::from);
        let link = host_var_os("NVM_SYMLINK").map(PathBuf::from);
        let appdata = host_var_os("APPDATA").map(PathBuf::from);
        nvm_windows_nodes(home.as_deref(), link.as_deref(), appdata.as_deref())
    };
    // Every Node on the search path, not only the first one `which` finds: an SSH
    // session's minimal PATH puts /usr/bin ahead of the user's own ~/.local/bin, so
    // /usr/bin/node would be the only install listed (#440).
    let search = search_path();
    let dirs = child_path.into_iter().flat_map(std::env::split_paths).chain(std::env::split_paths(&search));
    for p in executables_in("node", dirs.filter(|dir| dir.is_absolute())) {
        // A mise / asdf shim picks the version by directory: its installs are listed instead.
        if version_managers::is_shim(&p) {
            continue;
        }
        #[cfg(windows)]
        if let Ok(real) = dunce::canonicalize(&p)
            && nvm.iter().any(|node| dunce::canonicalize(node).is_ok_and(|node| node == real))
        {
            found.push((real, "nvm"));
            continue;
        }
        let source = node_source(&p, home_dir().as_deref());
        found.push((p, source));
    }
    if let Some(home) = home_dir() {
        for v in subdirs(&home.join(".nvm/versions/node")).into_iter().rev() {
            found.push((v.join("bin").join(exe("node")), "nvm"));
        }
        for v in subdirs(&home.join(".volta/tools/image/node")).into_iter().rev() {
            found.push((v.join("bin").join(exe("node")), "volta"));
        }
        for v in subdirs(&home.join(".local/share/fnm/node-versions")).into_iter().rev() {
            found.push((v.join("installation/bin").join(exe("node")), "fnm"));
        }
    }
    for (v, manager) in version_managers::installs(Tool::Node).into_iter().rev() {
        found.push((v.join("bin").join(exe("node")), manager));
    }
    #[cfg(windows)]
    found.extend(nvm.into_iter().map(|p| (p, "nvm")));
    let found = dedupe_by_real_path(found);
    par_map(&found, |(path, source)| {
        let version = node_version(path, None, &[])?;
        Some(Sdk {
            path: path.clone().into(),
            name: format!("Node.js {version}"),
            version: Some(version),
            source: (*source).to_owned(),
            home: path
                .parent()
                .and_then(|bin| if cfg!(windows) && *source == "nvm" { Some(bin) } else { bin.parent() })
                .map(Into::into),
            extra: None,
        })
    })
}

/// Queries a resolved Node executable with the same timeout as SDK discovery.
pub fn node_version(program: &Path, cwd: Option<&Path>, env: &[(String, String)]) -> Option<String> {
    let mut command = std::process::Command::new(program);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    command.args(["--version"]).envs(env.iter().map(|(key, value)| {
        (if cfg!(windows) && key.eq_ignore_ascii_case("PATH") { "PATH" } else { key.as_str() }, value)
    }));
    crate::exec::query_command(command, VERSION_TIMEOUT).map(|version| version.trim_start_matches('v').to_owned())
}

#[cfg(any(windows, test))]
pub(crate) fn nvm_windows_nodes(home: Option<&Path>, link: Option<&Path>, appdata: Option<&Path>) -> Vec<PathBuf> {
    let default_home = appdata.map(|dir| dir.join("nvm"));
    let active_root = link
        .and_then(|link| dunce::canonicalize(link).ok())
        .filter(|real| real.file_name().and_then(OsStr::to_str).is_some_and(is_nvm_version));
    let mut roots = [home, default_home.as_deref(), active_root.as_deref().and_then(Path::parent)]
        .into_iter()
        .flatten()
        .map(Path::to_path_buf)
        .collect::<Vec<_>>();
    let settings_roots = roots.iter().map(PathBuf::as_path).chain(link).chain(link.and_then(Path::parent));
    let configured = settings_roots
        .filter_map(|dir| {
            let settings = std::fs::read_to_string(dir.join("settings.txt")).ok()?;
            settings.trim_start_matches('\u{feff}').lines().find_map(|line| {
                let (key, value) = line.split_once(':')?;
                (key.trim().eq_ignore_ascii_case("root") && !value.trim().is_empty())
                    .then(|| PathBuf::from(value.trim()))
            })
        })
        .collect::<Vec<_>>();
    roots.extend(configured);
    let mut seen = HashSet::new();
    roots
        .into_iter()
        .filter(|root| root.is_absolute() && seen.insert(root.clone()))
        .flat_map(|root| subdirs(&root))
        .filter(|dir| dir.file_name().and_then(OsStr::to_str).is_some_and(is_nvm_version))
        .map(|dir| dir.join("node.exe"))
        .filter(|program| program.is_file())
        .collect()
}

#[cfg(any(windows, test))]
fn is_nvm_version(name: &str) -> bool {
    name.strip_prefix('v').is_some_and(|version| {
        let mut parts = version.split('.');
        (0..3).all(|_| {
            parts.next().is_some_and(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        }) && parts.next().is_none()
    })
}

pub(crate) fn package_managers() -> Vec<Sdk> {
    let found: Vec<(&str, PathBuf)> =
        ["npm", "pnpm", "yarn", "bun"].iter().filter_map(|n| Some((*n, which(n)?))).collect();
    par_map(&found, |(name, path)| {
        let version = query(path, &["--version"], VERSION_TIMEOUT);
        Some(Sdk {
            path: path.clone().into(),
            name: (*name).to_owned(),
            version,
            source: "path".into(),
            home: None,
            extra: None,
        })
    })
}
