//! Node.js and Deno scripts.

use super::{ConfigExt, Search, config, first_existing, read, read_json, relative};
use crate::RunConfig;
use serde_json::Value as Json;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------- node

pub(crate) fn is_test_script(name: &str) -> bool {
    matches!(name, "test" | "vitest" | "jest") || name.starts_with("test:")
}

/// The test runner a `package.json` script starts, when its output and test selection differ
/// from Jest / Vitest's: `playwright test`, `cypress run`, `mocha`, or `node --test` (`tsx --test`) with Node's own
/// reporters (the IDE adds its reporter next to them, which a reporter chosen here would clash with).
fn script_test_runner(script: &str) -> Option<&'static str> {
    let tokens: Vec<&str> = script.split(|c: char| c.is_whitespace() || matches!(c, '&' | '|' | ';')).collect();
    if tokens.windows(2).any(|w| w[0] == "playwright" && w[1] == "test") {
        return Some("playwright");
    }
    if tokens.windows(2).any(|w| w[0] == "cypress" && w[1] == "run") {
        return Some("cypress");
    }
    if tokens.iter().any(|t| matches!(t.rsplit('/').next(), Some("mocha" | "_mocha"))) {
        return Some("mocha");
    }
    // Jasmine too, through the IDE's hook like Mocha.
    if tokens.iter().any(|t| matches!(t.rsplit('/').next(), Some("jasmine" | "jasmine.js"))) {
        return Some("jasmine");
    }
    let node = tokens.iter().position(|t| matches!(*t, "node" | "tsx"))?;
    // Node's own options: up to the script (`node server.js --test` passes `--test` to the program).
    let mut options = Vec::new();
    for t in &tokens[node + 1..] {
        let value = options.last().is_some_and(|o| NODE_VALUE_OPTIONS.contains(o));
        if !value && !t.starts_with('-') {
            break;
        }
        options.push(*t);
    }
    (options.contains(&"--test") && !options.iter().any(|t| t.starts_with("--test-reporter"))).then_some("node-test")
}

/// Node options whose value is the next argument.
const NODE_VALUE_OPTIONS: &[&str] =
    &["-r", "--require", "--import", "--loader", "--experimental-loader", "-C", "--conditions", "--env-file"];

const PLAYWRIGHT_CONFIGS: &[&str] = &[
    "playwright.config.ts",
    "playwright.config.js",
    "playwright.config.mts",
    "playwright.config.mjs",
    "playwright.config.cts",
    "playwright.config.cjs",
];

const CYPRESS_CONFIGS: &[&str] = &[
    "cypress.config.ts",
    "cypress.config.js",
    "cypress.config.mts",
    "cypress.config.mjs",
    "cypress.config.cts",
    "cypress.config.cjs",
];

/// Pushes the package's scripts; returns the test runners they start.
fn push_scripts(
    pkg: &Json,
    pm: &str,
    prefix: Option<&str>,
    cwd: Option<PathBuf>,
    out: &mut Vec<RunConfig>,
) -> HashSet<&'static str> {
    let mut runners = HashSet::new();
    let Some(scripts) = pkg.get("scripts").and_then(Json::as_object) else { return runners };
    let mut names: Vec<&String> = scripts.keys().collect();
    names.sort();
    for script in names {
        let (id, name) = match prefix {
            Some(p) => (format!("npm:{p}:{script}"), format!("{p}: {pm} run {script}")),
            None => (format!("npm:{script}"), format!("{pm} run {script}")),
        };
        // A package named like a sibling, or like a root script's prefix, would take its id: its folder tells them apart.
        let (id, name) = match cwd.as_deref().map(ide_core::ipc_path::to_ipc) {
            Some(folder) if out.iter().any(|c| c.id == id) => {
                (format!("npm:{folder}:{script}"), format!("{folder}: {pm} run {script}"))
            }
            _ => (id, name),
        };
        let mut c = config(id, name, "npm", pm, &["run", script]).in_dir(cwd.clone()).debug("js-debug");
        c.extras.module = cwd.as_deref().map(ide_core::ipc_path::to_ipc);
        let runner = scripts[script].as_str().and_then(script_test_runner);
        if is_test_script(script) || runner.is_some() {
            c = c.test();
        } else {
            // npm scripts prompt and read keys like a shell command: run them on a PTY (TERM set), so an
            // interactive script asks instead of erroring on a pipe stdin. Test scripts keep pipes for reporting.
            c.extras.emulate_terminal = true;
        }
        if let Some(runner) = runner {
            c.extras.test_runner = Some(runner.to_owned());
            runners.insert(runner);
        }
        out.push(c);
    }
    runners
}

/// `npx playwright test` for a package with a Playwright configuration that no script runs
/// (`npm init playwright` adds none).
fn push_playwright(
    dir: &Path,
    runners: &HashSet<&str>,
    prefix: Option<&str>,
    cwd: Option<PathBuf>,
    out: &mut Vec<RunConfig>,
) {
    if runners.contains("playwright") || first_existing(dir, PLAYWRIGHT_CONFIGS).is_none() {
        return;
    }
    let (id, name) = match prefix {
        Some(p) => (format!("playwright:{p}"), format!("{p}: playwright test")),
        None => ("playwright".to_owned(), "playwright test".to_owned()),
    };
    let mut c = config(id, name, "node", "npx", &["playwright", "test"]).in_dir(cwd.clone()).debug("js-debug").test();
    c.extras.module = cwd.as_deref().map(ide_core::ipc_path::to_ipc);
    c.extras.test_runner = Some("playwright".to_owned());
    out.push(c);
}

/// `npx cypress run` for a package that depends on Cypress or has its configuration, when no script runs it.
fn push_cypress(
    dir: &Path,
    pkg: &Json,
    runners: &HashSet<&str>,
    prefix: Option<&str>,
    cwd: Option<PathBuf>,
    out: &mut Vec<RunConfig>,
) {
    let depends =
        ["dependencies", "devDependencies"].iter().any(|k| pkg.get(k).and_then(|d| d.get("cypress")).is_some());
    if runners.contains("cypress") || !(depends || first_existing(dir, CYPRESS_CONFIGS).is_some()) {
        return;
    }
    let (id, name) = match prefix {
        Some(p) => (format!("cypress:{p}"), format!("{p}: cypress run")),
        None => ("cypress".to_owned(), "cypress run".to_owned()),
    };
    let mut c = config(id, name, "cypress", "npx", &["cypress", "run"]).in_dir(cwd.clone()).test();
    c.extras.module = cwd.as_deref().map(ide_core::ipc_path::to_ipc);
    out.push(c);
}

pub(super) fn detect_node(root: &Path, search: &Search, out: &mut Vec<RunConfig>) {
    let mut covered = HashSet::new();
    let projects = search.projects(root, false, |dir| dir.join("package.json").is_file());
    for dir in projects {
        if !covered.insert(dir.clone()) {
            continue;
        }
        let Some(pkg) = read_json(&dir.join("package.json")) else { continue };
        let pm = ide_core::project_roots::package_manager(&dir);
        let rel = relative(root, &dir);
        let label = ide_core::ipc_path::to_ipc(&rel);
        let prefix = (dir != root).then_some(label.as_str());
        let cwd = (dir != root).then_some(rel);
        let runners = push_scripts(&pkg, pm, prefix, cwd.clone(), out);
        push_playwright(&dir, &runners, prefix, cwd.clone(), out);
        push_cypress(&dir, &pkg, &runners, prefix, cwd, out);
        for member_dir in ide_core::project_roots::node_workspace_members(&dir) {
            if !covered.insert(member_dir.clone()) {
                continue;
            }
            let Some(member) = read_json(&member_dir.join("package.json")) else { continue };
            let rel = relative(root, &member_dir);
            let name = member
                .get("name")
                .and_then(Json::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| ide_core::ipc_path::to_ipc(&rel));
            let name = if dir == root { name } else { format!("{label}:{name}") };
            let runners = push_scripts(&member, pm, Some(&name), Some(rel.clone()), out);
            push_playwright(&member_dir, &runners, Some(&name), Some(rel.clone()), out);
            push_cypress(&member_dir, &member, &runners, Some(&name), Some(rel), out);
        }
    }
}

// ---------------------------------------------------------------- deno

pub(super) fn detect_deno(root: &Path, out: &mut Vec<RunConfig>) {
    let Some(path) = first_existing(root, &["deno.json", "deno.jsonc"]) else { return };
    let Some(json) = read(&path).and_then(|s| serde_json::from_str::<Json>(&ide_core::jsonc::strip(&s)).ok()) else {
        return;
    };
    let Some(tasks) = json.get("tasks").and_then(Json::as_object) else { return };
    let mut names: Vec<&String> = tasks.keys().collect();
    names.sort();
    for task in names {
        let mut c = config(format!("deno:{task}"), format!("deno task {task}"), "deno", "deno", &["task", task]);
        if is_test_script(task) {
            c = c.test();
        }
        out.push(c);
    }
}
