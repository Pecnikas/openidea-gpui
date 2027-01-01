//! What the workbench tells a plugin.

use super::*;

/// Most events per delivered batch.
const MAX_BATCH: usize = 1000;

/// An event the interface has no case of its own for.
fn other_event(kind: &str, data: &(impl serde::Serialize + ?Sized)) -> wit_events::Event {
    let data = serde_json::to_string(data).expect("events hold strings, numbers and lists of them");
    wit_events::Event::Other(wit_types::Extension { kind: kind.into(), data })
}

pub(crate) fn event_to_wit(e: WorkbenchEvent) -> wit_events::Event {
    match e {
        WorkbenchEvent::DocumentChanged(value) => other_event("document-changed", &value),
        WorkbenchEvent::WebsocketReady(value) => other_event("websocket-ready", &value),
        WorkbenchEvent::RunStarted(value) => other_event("run-started", &value),
        WorkbenchEvent::RunOutput(value) => other_event("run-output", &value),
        WorkbenchEvent::RunExited(value) => other_event("run-exited", &value),
        WorkbenchEvent::TerminalExited(value) => other_event("terminal-exited", &value),
        WorkbenchEvent::ContentTabAction(value) => other_event("content-tab-action", &value),
        WorkbenchEvent::DiffReviewAction(value) => other_event("diff-review-action", &value),
        WorkbenchEvent::FileClosed(p) => other_event("file-closed", &p),
        WorkbenchEvent::SettingsChanged(keys) => other_event("settings-changed", &keys),
        WorkbenchEvent::ExtensionsChanged(points) => other_event("extensions-changed", &points),
        WorkbenchEvent::InputModeChanged(mode) => other_event("input-mode-changed", &mode),
        WorkbenchEvent::EditorContextChanged(Some(snapshot)) => other_event("editor-context-changed", &snapshot),
        WorkbenchEvent::EditorContextChanged(None) => unreachable!("focus invalidations are not guest events"),
        WorkbenchEvent::CaretMoved(caret) => other_event(
            "caret-moved",
            &serde_json::json!({
                "path": caret.path,
                "line": caret.line,
                "col": caret.col,
                "settled": caret.settled,
            }),
        ),
        WorkbenchEvent::FileOpened(p) => wit_events::Event::FileOpened(p),
        WorkbenchEvent::FileSaved(p) => wit_events::Event::FileSaved(p),
        WorkbenchEvent::FilesChanged(batch) => other_event("files-changed", &batch),
        WorkbenchEvent::WatchedFilesChanged(batch) => other_event("watched-files-changed", &batch),
        WorkbenchEvent::JavaClassesRedefined(value) => other_event("java-classes-redefined", &value),
        WorkbenchEvent::AgentLimitsChanged(value) => other_event("agent-limits-changed", &value),
        WorkbenchEvent::HttpEnvironmentChanged(value) => other_event("http-environment-changed", &value),
        WorkbenchEvent::EditorFocused(p) => wit_events::Event::EditorFocused(p),
        WorkbenchEvent::VcsChanged(p) => wit_events::Event::VcsChanged(p),
        WorkbenchEvent::ProblemsChanged => other_event("problems-changed", &serde_json::json!({})),
        WorkbenchEvent::WindowFocused => other_event("window-focused", &serde_json::json!({})),
        WorkbenchEvent::ProblemsChangedPaths(value) => other_event("problems-changed-paths", &value),
        WorkbenchEvent::ProjectClosed(p) => other_event("project-closed", &p),
        WorkbenchEvent::ProjectTreeExpanded(paths) => other_event("project-tree-expanded", &paths),
        WorkbenchEvent::BuildSynced { tool, ok } => {
            other_event("build-synced", &serde_json::json!({ "tool": tool, "ok": ok }))
        }
        WorkbenchEvent::Scheduled => wit_events::Event::Scheduled,
        WorkbenchEvent::Timer(id) => other_event("timer", &id),
        WorkbenchEvent::ActionPerformed(a) => wit_events::Event::ActionPerformed(wit_events::ActionPerformed {
            action: a.action,
            title: a.title,
            source: a.source.name().to_owned(),
            shortcut: a.shortcut,
        }),
    }
}

impl Runtime {
    /// Delivers a batch of events (from the window in `invocation`).
    pub fn handle_events(&mut self, events: Vec<WorkbenchEvent>, invocation: Invocation) -> Result<(), CallError> {
        let events: Vec<wit_events::Event> = events
            .into_iter()
            .filter(|e| !matches!(e, WorkbenchEvent::EditorContextChanged(None)))
            .take(MAX_BATCH)
            .map(event_to_wit)
            .collect();
        self.deliver_events(&events, invocation)
    }

    /// A private notification from the owning window, never a broadcast workbench event.
    pub fn task_cancelled(&mut self, key: &str, invocation: Invocation) -> Result<(), CallError> {
        let event = other_event("task-cancelled", key);
        self.deliver_events(&[event], invocation)
    }

    fn deliver_events(&mut self, events: &[wit_events::Event], invocation: Invocation) -> Result<(), CallError> {
        self.call(invocation, self.limits.timeout, |e, store| {
            let ctx = store.data_mut().new_invocation()?;
            store.data_mut().interactive = true;
            let r = e.plugin.openidea_plugin_event_handler().call_handle(
                &mut *store,
                events,
                wasmtime::component::Resource::new_borrow(ctx.rep()),
            );
            store.data_mut().drop_invocation(ctx);
            r
        })
    }
}
