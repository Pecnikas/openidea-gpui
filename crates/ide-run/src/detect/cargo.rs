//! Cargo binaries, examples and benches.

use super::{ConfigExt, config, gpui, read_toml, relative, string_list};
use crate::RunConfig;
use ide_core::project_roots::expand_members;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

fn cargo_bins(dir: &Path, manifest: &toml::Table) -> Vec<String> {
    let package = manifest.get("package").and_then(toml::Value::as_table);
    let pkg_name = package.and_then(|p| p.get("name")).and_then(toml::Value::as_str).unwrap_or_default();
    let autobins = package.and_then(|p| p.get("autobins")).and_then(toml::Value::as_bool).unwrap_or(true);
    let mut bins = Vec::new();
    let mut explicit_paths = HashSet::new();
    if let Some(list) = manifest.get("bin").and_then(toml::Value::as_array) {
        for bin in list.iter().filter_map(toml::Value::as_table) {
            if let Some(name) = bin.get("name").and_then(toml::Value::as_str) {
                bins.push(name.to_owned());
            }
            if let Some(path) = bin.get("path").and_then(toml::Value::as_str) {
                explicit_paths.insert(path.trim_start_matches("./").replace('\\', "/"));
            }
        }
    }
    if autobins {
        if dir.join("src/main.rs").is_file() && !explicit_paths.contains("src/main.rs") && !pkg_name.is_empty() {
            bins.push(pkg_name.to_owned());
        }
        if let Ok(entries) = fs::read_dir(dir.join("src/bin")) {
            let mut extra: Vec<String> = entries
                .filter_map(Result::ok)
                .filter_map(|e| {
                    let path = e.path();
                    let name = e.file_name().to_string_lossy().into_owned();
                    if path.is_file() {
                        name.strip_suffix(".rs").map(str::to_owned)
                    } else if path.join("main.rs").is_file() {
                        Some(name)
                    } else {
                        None
                    }
                })
                .collect();
            extra.sort();
            bins.extend(extra);
        }
    }
    let mut seen = HashSet::new();
    bins.retain(|b| seen.insert(b.clone()));
    bins
}

/// The `required-features` the manifest gives the target `name` of `table` (`bin`, `example`, `bench`).
fn required_features(manifest: &toml::Table, table: &str, name: &str) -> Vec<String> {
    let entries = manifest.get(table).and_then(toml::Value::as_array).into_iter().flatten();
    let named = |e: &&toml::Value| e.get("name").and_then(toml::Value::as_str) == Some(name);
    entries.into_iter().find(named).map(|e| string_list(e.get("required-features"))).unwrap_or_default()
}

/// The examples (`table` is `example`) or benchmarks (`bench`) of the package in `dir`, as cargo names them: those of
/// the manifest, then the files and folders with a `main.rs` in `folder`, unless the manifest turns that off.
fn cargo_folder_targets(dir: &Path, manifest: &toml::Table, table: &str, folder: &str) -> Vec<String> {
    let entries: Vec<&toml::Table> = (manifest.get(table).and_then(toml::Value::as_array).into_iter().flatten())
        .filter_map(toml::Value::as_table)
        .collect();
    let text = |e: &toml::Table, key: &str| e.get(key).and_then(toml::Value::as_str).map(str::to_owned);
    let paths: HashSet<String> = (entries.iter().filter_map(|e| text(e, "path")))
        .map(|p| p.trim_start_matches("./").replace('\\', "/"))
        .collect();
    // An example built as a library has nothing to run.
    let library = |e: &toml::Table| {
        let kinds = string_list(e.get("crate-type").or_else(|| e.get("crate_type")));
        !kinds.is_empty() && !kinds.iter().any(|k| k == "bin")
    };
    let mut names: Vec<String> = entries.iter().filter(|e| !library(e)).filter_map(|e| text(e, "name")).collect();
    let libraries: Vec<String> = entries.iter().filter(|e| library(e)).filter_map(|e| text(e, "name")).collect();
    let auto = manifest.get("package").and_then(|p| p.get(format!("auto{folder}"))).and_then(toml::Value::as_bool);
    if auto != Some(false) {
        let mut found: Vec<String> = fs::read_dir(dir.join(folder))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let (path, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
                let (stem, file) = if path.is_file() {
                    (name.strip_suffix(".rs")?.to_owned(), name.clone())
                } else {
                    path.join("main.rs").is_file().then(|| (name.clone(), format!("{name}/main.rs")))?
                };
                (!stem.starts_with('.') && !paths.contains(&format!("{folder}/{file}"))).then_some(stem)
            })
            .filter(|name| !names.contains(name) && !libraries.contains(name))
            .collect();
        found.sort();
        names.extend(found);
    }
    names
}

/// The examples or benchmarks a project may have and still get a configuration for each.
const FOLDER_TARGETS: usize = 10;

/// A configuration for each example and each benchmark. A project with more than [`FOLDER_TARGETS`] of a kind has
/// those of its root package, when they are few enough: the list stays short, and the others run from their gutter.
/// The benchmarks left out run together with `cargo bench`.
fn cargo_examples_and_benches(
    root: &Path,
    is_workspace: bool,
    packages: &[(String, PathBuf, toml::Table)],
    out: &mut Vec<RunConfig>,
) {
    for (command, table, folder) in [("run", "example", "examples"), ("bench", "bench", "benches")] {
        let mut found: Vec<(&str, &Path, String, Vec<String>)> = Vec::new();
        for (pkg, dir, m) in packages {
            for name in cargo_folder_targets(dir, m, table, folder) {
                let features = required_features(m, table, &name);
                found.push((pkg, dir, name, features));
            }
        }
        let all = found.len();
        if all > FOLDER_TARGETS {
            found.retain(|(_, dir, ..)| *dir == root);
        }
        if found.len() > FOLDER_TARGETS {
            found.clear();
        }
        for (pkg, dir, name, features) in &found {
            let twice = found.iter().filter(|(_, _, other, _)| other == name).count() > 1;
            let (option, features) = (format!("--{table}"), features.join(","));
            let mut args = vec![command];
            if is_workspace {
                args.extend(["-p", pkg]);
            }
            args.extend([option.as_str(), name.as_str()]);
            if !features.is_empty() {
                args.extend(["--features", features.as_str()]);
            }
            let label = if table == "example" { "run --example" } else { "bench" };
            let suffix = if twice { format!(" ({pkg})") } else { String::new() };
            let id = format!("cargo:{table}:{pkg}:{name}");
            let mut run =
                config(id, format!("cargo {label} {name}{suffix}"), "cargo", "cargo", &args).debug("codelldb");
            run.is_test = table == "bench";
            if *dir != root {
                run.extras.module = Some(ide_core::ipc_path::to_ipc(&relative(root, dir)));
            }
            out.push(run);
        }
        if table == "bench" && found.len() < all {
            let args: &[&str] = if is_workspace { &["bench", "--workspace"] } else { &["bench"] };
            out.push(config("cargo:bench", "cargo bench", "cargo", "cargo", args).test());
        }
    }
}

pub(super) fn detect_cargo(root: &Path, out: &mut Vec<RunConfig>) {
    let Some(manifest) = read_toml(&root.join("Cargo.toml")) else { return };
    let workspace = manifest.get("workspace").and_then(toml::Value::as_table);
    let is_workspace = workspace.is_some();

    let mut packages: Vec<(String, PathBuf, toml::Table)> = Vec::new();
    if let Some(name) = manifest.get("package").and_then(|p| p.get("name")).and_then(toml::Value::as_str) {
        packages.push((name.to_owned(), root.to_path_buf(), manifest.clone()));
    }
    if let Some(ws) = workspace {
        let exclude: HashSet<PathBuf> =
            string_list(ws.get("exclude")).iter().map(|e| root.join(e.trim_end_matches('/'))).collect();
        for dir in expand_members(root, &string_list(ws.get("members")), "Cargo.toml") {
            if exclude.contains(&dir) || dir == root {
                continue;
            }
            let Some(m) = read_toml(&dir.join("Cargo.toml")) else { continue };
            if let Some(name) = m.get("package").and_then(|p| p.get("name")).and_then(toml::Value::as_str) {
                packages.push((name.to_owned(), dir, m));
            }
        }
    }

    let mut used = HashSet::new();
    for (pkg, dir, m) in &packages {
        let bins = cargo_bins(dir, m);
        for bin in &bins {
            let mut args = vec!["run"];
            if is_workspace {
                args.extend(["-p", pkg.as_str()]);
            }
            if is_workspace || bins.len() > 1 {
                args.extend(["--bin", bin.as_str()]);
            }
            let features = required_features(m, "bin", bin).join(",");
            if !features.is_empty() {
                args.extend(["--features", features.as_str()]);
            }
            let id = if used.insert(format!("cargo:run:{bin}")) {
                format!("cargo:run:{bin}")
            } else {
                format!("cargo:run:{pkg}:{bin}")
            };
            let mut run = config(id, format!("cargo run {bin}"), "cargo", "cargo", &args).debug("codelldb");
            if dir != root {
                run.extras.module = Some(ide_core::ipc_path::to_ipc(&relative(root, dir)));
            }
            out.push(run);
        }
    }
    for (pkg, dir, m) in &packages {
        gpui::detect(root, &manifest, (pkg, dir, m), &cargo_bins(dir, m), out);
    }
    // tokio-console shows the tasks of a program with `console-subscriber`, which needs an unstable part of Tokio.
    let watched = |m: &toml::Table| m.get("dependencies").is_some_and(|d| d.get("console-subscriber").is_some());
    for (pkg, dir, m) in packages.iter().filter(|(_, _, m)| watched(m)) {
        for bin in cargo_bins(dir, m) {
            let (id, name) = (format!("tokio-console:{pkg}:{bin}"), format!("cargo run {bin} for tokio-console"));
            let mut run = config(id, name, "cargo", "cargo", &["run", "-p", pkg, "--bin", &bin]).debug("codelldb");
            run.env.insert("RUSTFLAGS".into(), "--cfg tokio_unstable".into());
            out.push(run);
        }
    }
    if packages.iter().any(|(_, _, m)| watched(m)) {
        out.push(config("tokio-console", "tokio-console", "shell", "tokio-console", &[]));
    }
    // The Diesel CLI looks for `diesel.toml` from its folder upwards, and reads DATABASE_URL from `.env`.
    let mut diesel: Vec<(&str, &Path)> = packages.iter().map(|(pkg, dir, _)| (pkg.as_str(), dir.as_path())).collect();
    if !diesel.iter().any(|(_, dir)| *dir == root) {
        diesel.push(("workspace", root));
    }
    diesel.retain(|(_, dir)| dir.join("diesel.toml").is_file());
    for (pkg, dir) in &diesel {
        for (id, name, args) in [
            ("run", "run", &["migration", "run"][..]),
            ("redo", "redo", &["migration", "redo"]),
            ("revert", "revert", &["migration", "revert"]),
            ("pending", "list", &["migration", "list"]),
        ] {
            let suffix = if diesel.len() > 1 { format!(" ({pkg})") } else { String::new() };
            let id = format!("diesel:{pkg}:{id}");
            let mut run = config(id, format!("diesel migration {name}{suffix}"), "diesel", "diesel", args);
            if *dir != root {
                run = run.in_dir(Some(dir.to_path_buf()));
            }
            out.push(run);
        }
    }
    if packages.is_empty() && !is_workspace {
        return;
    }
    if is_workspace {
        for (pkg, dir, _) in &packages {
            let mut test = config(
                format!("cargo:test:{pkg}"),
                format!("cargo test {pkg}"),
                "cargo",
                "cargo",
                &["test", "-p", pkg],
            )
            .test()
            .debug("codelldb");
            test.extras.module = Some(ide_core::ipc_path::to_ipc(&relative(root, dir)));
            out.push(test);
        }
    }
    let ws_flag: &[&str] = if is_workspace { &["--workspace"] } else { &[] };
    let test_args: Vec<&str> = ["test"].iter().chain(ws_flag).copied().collect();
    let build_args: Vec<&str> = ["build"].iter().chain(ws_flag).copied().collect();
    out.push(config("cargo:test", "cargo test", "cargo", "cargo", &test_args).test().debug("codelldb"));
    out.push(config("cargo:build", "cargo build", "cargo", "cargo", &build_args));
    // Last: the first configuration is the one a project starts with.
    cargo_examples_and_benches(root, is_workspace, &packages, out);
}
