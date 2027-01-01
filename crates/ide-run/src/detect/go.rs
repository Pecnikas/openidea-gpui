//! Go packages.

use super::{ConfigExt, Search, config, read, relative};
use crate::RunConfig;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------- go

fn is_go_main_package(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else { return false };
    entries.filter_map(Result::ok).any(|e| {
        let name = e.file_name().to_string_lossy().into_owned();
        name.ends_with(".go")
            && !name.ends_with("_test.go")
            && read(&e.path()).is_some_and(|src| {
                src.lines()
                    .map(str::trim)
                    .find(|l| l.starts_with("package "))
                    .is_some_and(|l| l.trim_start_matches("package ").split_whitespace().next() == Some("main"))
            })
    })
}

pub(super) fn detect_go(root: &Path, search: &Search, out: &mut Vec<RunConfig>) {
    if let Some(work) = read(&root.join("go.work")) {
        let mut seen = HashSet::new();
        for member in ide_core::go::work_modules(&work) {
            let dir = root.join(member);
            let dir = dunce::canonicalize(&dir).unwrap_or(dir);
            if dir.join("go.mod").is_file() && seen.insert(dir.clone()) {
                let canonical_root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
                let rel = dir.strip_prefix(&canonical_root).unwrap_or(&dir).to_path_buf();
                detect_go_module(&dir, (!rel.as_os_str().is_empty()).then_some(rel), search, out);
            }
        }
        return;
    }
    for dir in ide_core::go::discover_modules(root, search.skip_dir, &ide_core::CancellationToken::new()) {
        let rel = relative(root, &dir);
        detect_go_module(&dir, (!rel.as_os_str().is_empty()).then_some(rel), search, out);
    }
}

/// Configs for the module in `dir`; `rel` is its path from the project root when nested.
fn detect_go_module(dir: &Path, rel: Option<PathBuf>, search: &Search, out: &mut Vec<RunConfig>) {
    let label = rel.as_ref().map(|r| r.to_string_lossy().replace('\\', "/"));
    let id = |base: &str| match &label {
        Some(l) => format!("{base}:{l}"),
        None => base.to_owned(),
    };
    let name = |base: &str| match &label {
        Some(l) => format!("{l}: {base}"),
        None => base.to_owned(),
    };
    if is_go_main_package(dir) {
        out.push(config(id("go:run"), name("go run ."), "go", "go", &["run", "."]).in_dir(rel.clone()).debug("delve"));
    }
    // A nested module owns its own commands, even when it lives at cmd/<name>.
    let commands = dir.join("cmd");
    if commands.symlink_metadata().is_ok_and(|m| m.is_dir())
        && !(search.skip_dir)(&commands)
        && !commands.join("go.mod").is_file()
    {
        for sub in ide_core::project_roots::children(&commands) {
            if (search.skip_dir)(&sub) || sub.join("go.mod").is_file() || !is_go_main_package(&sub) {
                continue;
            }
            let cmd = sub.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let target = format!("./cmd/{cmd}");
            out.push(
                config(id(&format!("go:run:{cmd}")), name(&format!("go run {target}")), "go", "go", &["run", &target])
                    .in_dir(rel.clone())
                    .debug("delve"),
            );
        }
    }
    out.push(
        config(id("go:test"), name("go test ./..."), "go", "go", &["test", "./..."]).in_dir(rel).test().debug("delve"),
    );
}
