//! Check Cargo Dependencies (Tools) puts what cargo-audit, cargo-deny and cargo-machete find on the project's machine
//! (`ide_host::ops::cargo_check`) into Problems.

use crate::backend::BackendEvent;
use crate::shell::workspace::{ToolId, Workspace};
use crate::ui::prompt::Level;
use gpui_kit::*;
use ide_core::{Diagnostic, IdeEvent};
use ide_host::ops::cargo_check::cargo_check_dependencies;
pub use ide_host::ops::cargo_check::{Report, SOURCES};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

actions!(cargo_check, [CheckDependencies]);

/// The files the last run on each project marked.
static MARKED: Mutex<BTreeMap<PathBuf, HashSet<PathBuf>>> = Mutex::new(BTreeMap::new());

/// What to publish for a run on `root`, by file and tool: the marks of the last run that are gone are cleared.
pub fn published(root: &Path, report: &Report) -> Vec<(PathBuf, String, Vec<Diagnostic>)> {
    let now: HashSet<PathBuf> = report.issues.values().flat_map(|i| i.keys().cloned()).collect();
    let mut marked = MARKED.lock().unwrap_or_else(|e| e.into_inner());
    let last = marked.insert(root.to_path_buf(), now.clone()).unwrap_or_default();
    let mut out = Vec::new();
    for path in last.union(&now) {
        for (tool, issues) in &report.issues {
            out.push((path.clone(), tool.clone(), issues.get(path).cloned().unwrap_or_default()));
        }
    }
    out
}

/// Runs the check on the open project and shows what it found.
pub fn check(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    let Some(project) = ws.project().map(|p| p.root.clone()) else { return };
    let task = ws.backend().call_trusted(cx, move |host, w| async move { cargo_check_dependencies(&host, &w).await });
    let events = ws.backend().events.clone();
    cx.spawn(async move |this, cx| {
        let result = task.await;
        this.update(cx, |ws, cx| {
            let report = match result {
                Ok(report) => report,
                Err(e) => return ws.notify(Level::Error, e.message, cx),
            };
            if !report.failed.is_empty() {
                ws.notify(Level::Error, report.failed.join("; "), cx);
            }
            if !report.missing.is_empty() {
                let tools = report.missing.join(" ");
                let text = "Not installed: {tools}. Install with: cargo install --locked {tools}";
                ws.notify(Level::Info, crate::app::locale::message(text, "tools", &tools), cx);
            }
            events.update(cx, |_, cx| {
                for (path, tool, items) in published(&project, &report) {
                    let path = path.into();
                    cx.emit(BackendEvent::Ide(IdeEvent::Diagnostics { path, source: tool, items }));
                }
            });
            if report.issues.values().any(|i| !i.is_empty()) {
                ws.problems().update(cx, |p, cx| p.set_tab(crate::code::analysis::problems::Tab::Project, cx));
                ws.show_tool(ToolId::Problems, cx);
            } else if !report.issues.is_empty() && report.failed.is_empty() {
                ws.notify(Level::Info, "No problems in the dependencies", cx);
            }
        })
        .ok();
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_second_run_clears_what_is_gone() {
        let root = PathBuf::from("/p/cargocheck-test");
        let start = ide_core::Pos::new(0, 0);
        let issue = Diagnostic {
            range: ide_core::Range::new(start, start),
            severity: ide_core::Severity::Error,
            message: "x".into(),
            source: Some("cargo-audit".into()),
            code: None,
            unnecessary: false,
            deprecated: false,
            server: None,
        };
        let report = |marked: bool| {
            let issues = BTreeMap::from_iter(marked.then(|| (root.join("Cargo.toml"), vec![issue.clone()])));
            Report { issues: BTreeMap::from([("cargo-audit".into(), issues)]), ..Default::default() }
        };
        assert_eq!(published(&root, &report(true))[0].2.len(), 1);
        assert_eq!(published(&root, &report(false)), [(root.join("Cargo.toml"), "cargo-audit".into(), Vec::new())]);
        assert!(published(&root, &report(false)).is_empty());
    }
}
