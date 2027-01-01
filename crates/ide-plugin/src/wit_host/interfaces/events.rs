//! `events` and `tasks`: subscriptions, timers, watched paths and background tasks.

use crate::wit_host::*;

impl events::Host for StoreData {
    fn subscribe(&mut self, kind: String) -> Fallible<()> {
        let Some(kind) = EventKind::parse(&kind) else {
            return Ok(Err(wit::Error::Invalid(format!("no event kind {kind:?} in this OpenIDEA"))));
        };
        if matches!(
            kind,
            EventKind::FileClosed
                | EventKind::SettingsChanged
                | EventKind::InputModeChanged
                | EventKind::RunExited
                | EventKind::TerminalExited
                | EventKind::ContentTabAction
        ) && let Err(e) = self.host.require_api(kind.name(), 4)
        {
            return Ok(Err(to_wit(e)));
        }
        if matches!(kind, EventKind::RunStarted | EventKind::RunOutput | EventKind::ProjectTreeExpanded)
            && let Err(e) = self.host.require_api(kind.name(), 21)
        {
            return Ok(Err(to_wit(e)));
        }
        if kind == EventKind::EditorContextChanged
            && let Err(e) = self.host.require_api(kind.name(), 27)
        {
            return Ok(Err(to_wit(e)));
        }
        if matches!(kind, EventKind::ProblemsChangedPaths | EventKind::WindowFocused)
            && let Err(e) = self.host.require_api(kind.name(), 26)
        {
            return Ok(Err(to_wit(e)));
        }
        if matches!(kind, EventKind::AgentLimitsChanged | EventKind::DiffReviewAction)
            && let Err(e) = self.host.require_api(kind.name(), 24)
        {
            return Ok(Err(to_wit(e)));
        }
        if matches!(kind, EventKind::BuildSynced | EventKind::JavaClassesRedefined)
            && let Err(e) = self.host.require_api(kind.name(), 23)
        {
            return Ok(Err(to_wit(e)));
        }
        if kind == EventKind::ExtensionsChanged
            && let Err(e) = self.host.require_api(kind.name(), 5)
        {
            return Ok(Err(to_wit(e)));
        }
        if kind == EventKind::ProjectClosed
            && let Err(e) = self.host.require_api(kind.name(), 18)
        {
            return Ok(Err(to_wit(e)));
        }
        if kind == EventKind::DocumentChanged {
            return Ok(Err(wit::Error::Invalid(
                "document-changed is delivered only for paths named with subscribe-paths".into(),
            )));
        }
        if let Some(cap) = kind.capability()
            && let Err(e) = self.require(cap)
        {
            return Ok(Err(e));
        }
        self.host.subscribe(kind);
        Ok(Ok(()))
    }

    fn subscribe_paths(&mut self, kind: String, globs: Vec<String>) -> Fallible<()> {
        if let Err(e) = self.require(Capability::Events) {
            return Ok(Err(e));
        }
        if kind == EventKind::DocumentChanged.name() {
            if let Err(e) = self.host.require_api(&kind, 6) {
                return Ok(Err(to_wit(e)));
            }
            if let Err(e) = self.require(Capability::ProjectRead).and_then(|_| self.require(Capability::EditorRead)) {
                return Ok(Err(e));
            }
        }
        Ok(self.host.subscribe_paths(&kind, globs).map_err(to_wit))
    }

    fn subscribe_paths_with_options(
        &mut self,
        kind: String,
        options: bindings::openidea::plugin::events::SubscriptionOptions,
    ) -> Fallible<()> {
        if let Err(e) = self.require(Capability::Events) {
            return Ok(Err(e));
        }
        if let Err(e) = self.host.require_api("subscribe-paths-with-options", 18) {
            return Ok(Err(to_wit(e)));
        }
        if kind == EventKind::DocumentChanged.name() {
            if let Err(e) = self.host.require_api(&kind, 6) {
                return Ok(Err(to_wit(e)));
            }
            if let Err(e) = self.require(Capability::ProjectRead).and_then(|_| self.require(Capability::EditorRead)) {
                return Ok(Err(e));
            }
        }
        Ok(self.host.subscribe_paths_with_options(&kind, options.globs, options.debounce_ms).map_err(to_wit))
    }

    fn unsubscribe(&mut self, kind: String) -> wasmtime::Result<()> {
        self.host.unsubscribe(&kind);
        Ok(())
    }

    fn schedule(&mut self, id: String, after_ms: u32) -> Fallible<()> {
        if let Err(e) = self.host.require_api("events.schedule", 21) {
            return Ok(Err(to_wit(e)));
        }
        if id.is_empty() || id.len() > 128 || id.chars().any(char::is_control) {
            return Ok(Err(wit::Error::Invalid("timer id must be 1-128 bytes without control characters".into())));
        }
        if !(MIN_TIMER_MS..=MAX_TIMER_MS).contains(&after_ms) {
            return Ok(Err(wit::Error::Invalid(format!(
                "a timer fires {MIN_TIMER_MS} ms to {MAX_TIMER_MS} ms from now"
            ))));
        }
        let client = self.client().map(str::to_owned);
        Ok(self
            .host
            .schedule(client.as_deref(), &id, std::time::Duration::from_millis(u64::from(after_ms)))
            .map_err(to_wit))
    }

    fn cancel_schedule(&mut self, id: String) -> wasmtime::Result<()> {
        if self.host.require_api("events.schedule", 21).is_ok() {
            self.host.cancel_schedule(&id);
        }
        Ok(())
    }

    fn watch_paths(&mut self, paths: Vec<String>) -> Fallible<()> {
        if let Err(e) = self.require(Capability::Events) {
            return Ok(Err(e));
        }
        if let Err(e) = self.host.require_api("watch-paths", 18) {
            return Ok(Err(to_wit(e)));
        }
        let project = self.invocation.workspace_root.clone().filter(|root| self.host.projects().contains(root));
        let (Some(client), Some(project)) = (self.client().map(str::to_owned), project) else {
            return Ok(Err(wit::Error::Invalid("watch-paths needs a call that serves a window's project".into())));
        };
        if paths.len() > MAX_WATCHED_PATHS {
            return Ok(Err(wit::Error::Invalid(format!("at most {MAX_WATCHED_PATHS} watched paths"))));
        }
        let real_project = dunce::canonicalize(&project).unwrap_or_else(|_| project.clone());
        let mut resolved = Vec::with_capacity(paths.len());
        for path in &paths {
            let real = match self.granted_file(path) {
                Ok(real) => real,
                // A path that cannot be watched is `invalid`, as in the SDK's `MockHost`.
                Err(wit::Error::NotFound(m)) => return Ok(Err(wit::Error::Invalid(m))),
                Err(e) => return Ok(Err(e)),
            };
            if real.starts_with(&real_project) {
                return Ok(Err(wit::Error::Invalid(format!(
                    "{path} is inside the project: subscribe to files-changed for it"
                ))));
            }
            if !resolved.contains(&real) {
                resolved.push(real);
            }
        }
        if !resolved.is_empty() {
            self.host.subscribe(EventKind::WatchedFilesChanged);
        }
        Ok(self.host.watch_paths(&client, &project, resolved).map_err(to_wit))
    }
}

/// The most paths one plugin watches outside one project (`events.watch-paths`).
const MAX_WATCHED_PATHS: usize = 32;

/// Bounds of `events.schedule`: the event loop's own period, and a day.
const MIN_TIMER_MS: u32 = 250;

const MAX_TIMER_MS: u32 = 24 * 60 * 60 * 1000;

impl tasks::Host for StoreData {
    fn begin(&mut self, title: String, cancellable: bool) -> wasmtime::Result<Resource<TaskRes>> {
        let token = self.cancel.token();
        let id = self.host.task_begin(self.client(), clip(title, crate::runtime::MAX_TITLE), cancellable, token);
        self.open_tasks.push(id);
        // The call may now run for the background budget.
        self.renew_background(self.call_started);
        self.push(TaskRes::Call(id))
    }

    fn begin_detached(&mut self, id: String, title: String) -> Fallible<Resource<TaskRes>> {
        if let Err(e) = self.host.require_api("tasks.begin-detached", 26) {
            return Ok(Err(to_wit(e)));
        }
        let Some(client) = self.client() else {
            return Ok(Err(wit::Error::Invalid("a detached task needs a window".into())));
        };
        match self.host.task_begin_detached(client, id, clip(title, MAX_TITLE)) {
            Ok(id) => self.push(TaskRes::Detached { id, host: self.host.clone(), last_report: None }).map(Ok),
            Err(e) => Ok(Err(to_wit(e))),
        }
    }
}

impl tasks::HostTask for StoreData {
    fn report(
        &mut self,
        this: Resource<TaskRes>,
        done: u32,
        total: Option<u32>,
        message: Option<String>,
    ) -> wasmtime::Result<()> {
        let now = Instant::now();
        let (id, last_report) = match self.table.get_mut(&this)? {
            TaskRes::Call(id) => {
                let id = *id;
                self.renew_background(now);
                (id, &mut self.last_report)
            }
            TaskRes::Detached { id, last_report, .. } => (*id, last_report),
        };
        // Detached tasks keep their own throttle across calls.
        if last_report.is_none_or(|t| now.duration_since(t).as_millis() >= 100) || total.is_some_and(|t| done >= t) {
            *last_report = Some(now);
            self.host.task_report(id, done, total, message.map(|m| clip(m, 256)));
        }
        Ok(())
    }

    fn is_cancelled(&mut self, this: Resource<TaskRes>) -> wasmtime::Result<bool> {
        let id = match self.table.get(&this)? {
            TaskRes::Detached { id, .. } => return Ok(self.host.task_cancelled(*id).unwrap_or(true)),
            TaskRes::Call(id) => *id,
        };
        // Asking whether to stop is the same sign of life as reporting is.
        self.renew_background(Instant::now());
        Ok(self.cancel.token().is_cancelled() || self.host.task_cancelled(id).unwrap_or(false))
    }

    fn drop(&mut self, rep: Resource<TaskRes>) -> wasmtime::Result<()> {
        if let TaskRes::Call(id) = self.table.delete(rep)? {
            self.open_tasks.retain(|t| *t != id);
            self.host.task_end(id);
        }
        Ok(())
    }
}
