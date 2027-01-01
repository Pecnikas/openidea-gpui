//! The crates `cargo metadata` names.

use super::*;

/// The packages from outside the project that the Cargo workspace of the manifest in `dir` resolves
/// to, each named `name version`; the ones External Libraries lists. Never writes a lock file.
pub fn cargo_packages(dir: &Path, project: &Path, settings: &Settings, cancel: &CancellationToken) -> Vec<LibraryRoot> {
    let settings = module_settings(project, settings);
    let bin = crate::apply::rust_bin(dir, &settings).map(|(bin, _)| bin);
    let Some(cargo) = tool(bin, "cargo") else { return Vec::new() };
    let workspace = cargo_workspace(dir, &cargo, cancel);
    let project = project.canonicalize().unwrap_or_else(|_| project.to_path_buf());
    let groups = rust_groups(&workspace, &project, &settings, true, cancel);
    groups.into_iter().filter(|group| group.kind == "cargo").flat_map(|group| group.roots).collect()
}

/// `locked`: `cargo metadata --locked`, which fails instead of writing a Cargo.lock.
pub(crate) fn rust_groups(
    root: &Path,
    project: &Path,
    s: &Settings,
    locked: bool,
    cancel: &CancellationToken,
) -> Vec<LibraryGroup> {
    let Some(files) = manifests(root, CARGO_MANIFESTS) else { return Vec::new() };
    if !root.join("Cargo.toml").is_file() {
        return Vec::new();
    }
    let r = &s.languages.rust;
    let bin = crate::apply::rust_bin(root, s).map(|(b, _)| b);
    let mut out = cached_cancellable(root, "rust", format!("{}\n{}", r.toolchain, r.stdlib), &files, cancel, || {
        let mut out = Vec::new();
        if let Some(rustc) = tool(bin.clone(), "rustc") {
            let version = query_in_cancellable(&rustc, &["--version"], root, &[], QUERY_TIMEOUT, cancel);
            let library = crate::apply::setting_path(root, &r.stdlib).or_else(|| {
                let sysroot = query_in_cancellable(&rustc, &["--print", "sysroot"], root, &[], QUERY_TIMEOUT, cancel)?;
                Some(PathBuf::from(sysroot).join("lib/rustlib/src/rust/library"))
            });
            let name = match version.as_deref().and_then(|v| v.split_whitespace().nth(1)) {
                Some(v) => format!("Rust {v}"),
                None => "Rust".into(),
            };
            out.extend(library.and_then(|l| group(name, "rust", library_roots(vec![l]))));
        }
        out
    });
    if let Some(cargo) = tool(bin, "cargo") {
        let mut cargo_files = files.clone();
        cargo_files.push(cargo.clone());
        let workspace_canon = canonical_or_owned(root);
        let cargo_home = cargo_home_dir(root);
        let cache_failures = is_watched_path(project) && is_watched_path(&workspace_canon);
        let failure_key = format!(
            "{}\n{locked}\n{}",
            r.toolchain,
            cargo_home.as_ref().map(|h| h.display().to_string()).unwrap_or_default()
        );
        let graph = cached_optional(root, "cargo", r.toolchain.clone(), &cargo_files, || {
            let failure_stamp =
                cache_failures.then(|| cargo_failure_stamp(root, &cargo, &files, cargo_home.as_deref()));
            if let Some(now) = &failure_stamp
                && let Some(failed) = FAILED_CARGO_CACHE.lock().get(&workspace_canon)
                && failed.key == failure_key
                && failed.stamp == *now
            {
                return None;
            }
            let mut args = vec!["metadata", "--format-version", "1", "--offline"];
            if locked {
                args.push("--locked");
            }
            match query_in_cancellable_outcome(&cargo, &args, root, &[], GRAPH_TIMEOUT, cancel) {
                QueryOutcome::Ok(json) => {
                    FAILED_CARGO_CACHE.lock().remove(&workspace_canon);
                    let roots = outside_project(parse_cargo_metadata(&json)?, project);
                    Some(group("Cargo dependencies", "cargo", named_roots(roots)).into_iter().collect())
                }
                QueryOutcome::Failed => {
                    if let Some(now) = failure_stamp {
                        FAILED_CARGO_CACHE
                            .lock()
                            .insert(workspace_canon.clone(), FailedCargo { key: failure_key, stamp: now });
                    }
                    None
                }
                QueryOutcome::TimedOut | QueryOutcome::Cancelled => None,
            }
        });
        // An edited manifest that names crates not downloaded yet fails offline until the next
        // resolution writes Cargo.lock: the last graph stays meanwhile, as a failed sync keeps the model.
        let graph = graph.or_else(|| last_found(root, "cargo", &r.toolchain));
        out.extend(graph.unwrap_or_else(|| {
            let roots = cargo_home.map(|home| cargo_lock_roots(root, &home)).unwrap_or_default();
            group("Cargo dependencies", "cargo", named_roots(roots)).into_iter().collect()
        }));
    }
    out
}

/// An incomplete offline graph still has useful downloaded sources recorded in Cargo.lock.
pub(crate) fn cargo_lock_roots(root: &Path, home: &Path) -> Vec<(String, PathBuf)> {
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).ok();
    let Some(lock) = lock.and_then(|s| toml::from_str::<toml::Value>(&s).ok()) else {
        return Vec::new();
    };
    let Some(packages) = lock.get("package").and_then(toml::Value::as_array) else {
        return Vec::new();
    };
    let sources: Vec<PathBuf> =
        std::fs::read_dir(home.join("registry/src")).into_iter().flatten().flatten().map(|e| e.path()).collect();
    packages
        .iter()
        .filter_map(|p| {
            let source = p.get("source")?.as_str()?;
            // Other registries cannot be identified safely from a hashed cache folder alone.
            if source != "registry+https://github.com/rust-lang/crates.io-index" {
                return None;
            }
            let name = p.get("name")?.as_str()?;
            let version = p.get("version")?.as_str()?;
            let path = sources
                .iter()
                .filter(|dir| {
                    dir.file_name().is_some_and(|n| {
                        let n = n.to_string_lossy();
                        n.starts_with("index.crates.io-") || n.starts_with("github.com-")
                    })
                })
                .map(|dir| dir.join(format!("{name}-{version}")))
                .find(|dir| dir.join("Cargo.toml").is_file())?;
            Some((format!("{name} {version}"), path))
        })
        .collect()
}

/// `(name version, source dir)` of the non-workspace packages in `cargo metadata` output, by name.
pub(crate) fn parse_cargo_metadata(json: &str) -> Option<Vec<(String, PathBuf)>> {
    #[derive(Deserialize)]
    struct Package {
        name: String,
        version: String,
        id: Option<String>,
        source: Option<String>,
        manifest_path: PathBuf,
    }
    #[derive(Deserialize)]
    struct Metadata {
        packages: Vec<Package>,
        #[serde(default)]
        workspace_members: Vec<String>,
    }
    let meta = match serde_json::from_str::<Metadata>(json) {
        Ok(meta) => meta,
        Err(error) => {
            tracing::warn!(%error, "cannot parse Cargo metadata for external libraries");
            return None;
        }
    };
    let mut out: Vec<(String, PathBuf)> = meta
        .packages
        .into_iter()
        .filter(|p| p.source.is_some() || p.id.as_ref().is_some_and(|id| !meta.workspace_members.contains(id)))
        .filter_map(|p| Some((format!("{} {}", p.name, p.version), p.manifest_path.parent()?.to_path_buf())))
        .collect();
    out.sort_by_cached_key(|(name, _)| name.to_lowercase());
    Some(out)
}
