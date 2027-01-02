//! Starting, stopping and restarting server instances.

use crate::*;

/// How long `shutdown` + `exit` may take before the server is killed. jdtls saves its Eclipse
/// workspace on shutdown, which takes seconds for a large multi-module project; killed first, it
/// refreshes and rebuilds the whole workspace on the next start.
fn graceful_stop_budget(config: &LanguageServerConfig) -> Duration {
    Duration::from_secs(if is_local_jdtls(config) { 8 } else { 3 })
}

/// How long a server may take to answer `initialize`. Some import the whole
/// build there (kotlin-lsp, jdtls on a large Gradle project) and need minutes
/// on a cold start; the status shows "starting" meanwhile, and a crash still
/// ends the wait at once.
const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(300);

/// The version in tsserver's answer to `status`, as vtsls passes it on (the response, or only its body).
pub(crate) fn typescript_status_version(result: &Value) -> Option<String> {
    let body = result.get("body").unwrap_or(result);
    body.get("version").and_then(Value::as_str).map(str::to_owned)
}

impl LspManager {
    pub(crate) fn ensure_started(&self, server: &Arc<Server>) {
        if self.shutting_down.load(Ordering::Acquire) || !self.execution_allowed.load(Ordering::Acquire) {
            return;
        }
        // A server dropped meanwhile (disabled in settings, shadowed by another) must not come
        // back as a process nothing lists, serves or stops: a crash backoff can outlive it.
        if !self.servers.lock().iter().any(|s| s.id == server.id) {
            return;
        }
        let workspace = is_local_jdtls(&server.config).then(|| self.jdtls_workspace_state());
        if let Some(state) = &workspace {
            if state.transitioning {
                return;
            }
            let (shared, roots) = self.desired_jdtls_workspace();
            if state.shared != shared || (shared && state.roots != roots) {
                if let Some(me) = self.me.upgrade() {
                    me.reconfigure_soon();
                }
                return;
            }
        }
        let startup = if is_local_jdtls(&server.config) {
            match server.startup_lock.clone().try_lock_owned() {
                Ok(guard) => Some(guard),
                Err(_) => return,
            }
        } else {
            None
        };
        // `begin_start` only claims Idle servers, so a claimed server is never a
        // live one. Its root is the process's working directory: starting with
        // one deleted from disk fails (`os error 267` on Windows). Such a
        // server can never serve again, so drop it instead of leaving a
        // permanently "Crashed" entry behind (e.g. the root vanishing during
        // the crash-restart backoff, or an open-file request arriving later).
        let Some(generation) = server.begin_start() else { return };
        server.set_effective_locale(generation, self.current_locale());
        let Some(me) = self.me.upgrade() else { return };
        if !server.root.is_dir() {
            tracing::info!("{}: workspace root {} is gone, dropping", server.name, server.root.display());
            server.begin_stop(&self.sink, true);
            self.forget(std::slice::from_ref(server));
            return;
        }
        let server = server.clone();
        self.runtime.spawn(async move {
            let _startup = startup;
            me.run_instance(server, generation).await;
        });
    }

    async fn run_instance(self: Arc<Self>, server: Arc<Server>, generation: u64) {
        let Some(cancel) = server.starting_status(generation, &self.sink) else { return };
        let registration = if is_local_jdtls(&server.config) {
            let coordinator = self.java_build_coordinator.read().clone();
            match coordinator.register(&server, generation, self.server_workspace_roots(&server), &cancel).await {
                Ok(registration) => Some(registration),
                Err(_) => return,
            }
        } else {
            None
        };
        // Includes settings/prepare, blocking-pool queueing, launch and initialize.
        let started = std::time::Instant::now();
        tracing::info!(server = ?server.id, generation, name = %server.name, "starting language server");
        let handler = Arc::new(handler::ClientHandler::new(self.me.clone(), server.clone(), generation));
        let me = self.clone();
        let tail = server.clone();
        let launch_cancel = cancel.clone();
        // The settings hook may touch the filesystem (e.g. scanning for JDKs); TCP
        // servers may take a while to start listening.
        let launched = tokio::task::spawn_blocking(move || {
            // The project's direnv environment (a Nix devshell) may hold the server and its
            // toolchain: start once it has loaded.
            ide_core::project_env::wait(&tail.root, &launch_cancel);
            if !me.execution_allowed.load(Ordering::Acquire) {
                return Err(LaunchError::Config("Project is in Restricted Mode".into()));
            }
            let mut cfg = me.configured(&tail);
            if !me.execution_allowed.load(Ordering::Acquire) || launch_cancel.is_cancelled() {
                return Err(LaunchError::Config("Project is in Restricted Mode".into()));
            }
            tail.set_effective_config(generation, cfg.clone());
            let prepare = me.prepare_hook.read().clone();
            if !launch_cancel.is_cancelled()
                && me.launcher.available(&cfg, &tail.root)
                && let Some(prepare) = prepare
            {
                prepare(&cfg, &tail.root, &launch_cancel);
                cfg = me.configured(&tail);
            }
            tail.set_effective_config(generation, cfg.clone());
            let root = tail.root.clone();
            if let Some(message) = &cfg.launch_error {
                // A missing binary still asks to be installed first.
                let missing = !me.launcher.available(&cfg, &root);
                return Err(if missing { LaunchError::Missing } else { LaunchError::Config(message.clone()) });
            }
            if cfg.name == "java-analyzer" && root == me.project_root && tail.java_workspace_folders.is_none() {
                let linked = me.linked_build_roots.read().clone();
                let excludes = me.java_build_exclusions.read().clone();
                let builds = java_project::nested_builds(&root, &linked, excludes, &launch_cancel);
                tail.set_nested_java_builds(generation, builds);
            }
            if !me.execution_allowed.load(Ordering::Acquire) || launch_cancel.is_cancelled() {
                return Err(LaunchError::Config("Project is in Restricted Mode".into()));
            }
            let log = server_log::ServerLog::open(&cfg.name, &root);
            me.launcher.launch_resolved(
                &cfg,
                &root,
                handler,
                Box::new(move |line| {
                    if let Some(log) = &log {
                        log.line(&line);
                    }
                    tail.push_stderr(generation, line)
                }),
                &launch_cancel,
            )
        })
        .await
        .unwrap_or_else(|e| Err(LaunchError::Failed(e.to_string())));

        let peer = match launched {
            Ok((peer, binary)) => {
                if !server.set_resolved_binary(generation, binary) {
                    Self::kill_peer(&server, &peer).await;
                    return;
                }
                peer
            }
            Err(LaunchError::Missing) => {
                let cfg = server.effective_config();
                let message =
                    cfg.install_hint.clone().unwrap_or_else(|| format!("{} was not found on PATH", cfg.command));
                if server.fail_start(
                    generation,
                    Conn::Missing,
                    &self.sink,
                    ide_core::event::ServerStatus::Missing,
                    Some(message),
                ) {
                    self.fallbacks_take_over().await;
                }
                return;
            }
            Err(LaunchError::Config(message)) => {
                tracing::warn!("{}: {message}", server.name);
                if server.fail_start(
                    generation,
                    Conn::Failed,
                    &self.sink,
                    ide_core::event::ServerStatus::Misconfigured,
                    Some(message),
                ) {
                    self.fallbacks_take_over().await;
                }
                return;
            }
            Err(LaunchError::Failed(message)) => {
                ide_core::warn_with_output!(message, "{} did not start", server.name);
                if server.fail_start(
                    generation,
                    Conn::Failed,
                    &self.sink,
                    ide_core::event::ServerStatus::Crashed,
                    Some(message),
                ) {
                    let cfg = server.instance_config();
                    if let Some(pin) = cfg.pinned {
                        self.sink.emit(ide_core::IdeEvent::PluginServerLaunchFailed {
                            plugin_id: pin.plugin,
                            program: cfg.command,
                        });
                    }
                    self.fallbacks_take_over().await;
                }
                return;
            }
        };

        let mut init = self.initialize_params(&server);
        if server.name == "jdtls"
            && init["initializationOptions"].get("triggerFiles").is_none()
            && let Some(paths) = init
                .pointer("/initializationOptions/settings/java/project/sourcePaths")
                .and_then(Value::as_array)
                .cloned()
        {
            let root = server.root.clone();
            if let Ok(Some(path)) = tokio::task::spawn_blocking(move || jdtls::source_trigger(&root, &paths)).await {
                init["initializationOptions"]["triggerFiles"] = json!([uri::path_to_uri_string(&path)]);
            }
        }
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                Self::kill_peer(&server, &peer).await;
                return;
            }
            result = server.trace.timed("initialize", INITIALIZE_TIMEOUT, peer.request::<_, Value>("initialize", init, Some(cancel.clone()))) => result.unwrap_or(Err(RpcError::Timeout)),
        };
        let caps = match result {
            Ok(result) => {
                tracing::info!(
                    server = ?server.id,
                    generation,
                    name = %server.name,
                    startup_to_initialize_ms = started.elapsed().as_millis() as u64,
                    "language server initialized"
                );
                if let Some(info) = result.get("serverInfo") {
                    tracing::info!(server = ?server.id, generation, "{} initialized: {info}", server.name);
                }
                let mut caps_val = result.get("capabilities").cloned().unwrap_or_else(|| json!({}));
                self.check_mdx_typescript(&server.name, &caps_val);
                if server.name == arduino::SERVER {
                    arduino::sanitize_server_capabilities(&mut caps_val);
                }
                let mut caps = ServerCaps::parse(caps_val);
                let cfg = server.effective_config();
                caps.restrict(caps::Restriction::new(&server.name, &cfg.features, &cfg.code_action_kinds));
                caps
            }
            Err(e) => {
                ide_core::warn_with_output!(e, "{}: initialize failed", server.name);
                match e {
                    // The server is exiting: let it, so the crash report has its exit code and last output.
                    RpcError::Closed => {
                        let _ = tokio::time::timeout(Duration::from_secs(3), peer.closed()).await;
                    }
                    RpcError::Timeout => {
                        server.set_start_error(
                            generation,
                            format!("it did not answer initialize within {} s", INITIALIZE_TIMEOUT.as_secs()),
                        );
                    }
                    e => server.set_start_error(generation, format!("initialize failed ({e})")),
                }
                Self::kill_peer(&server, &peer).await;
                // Treated like a crash so transient failures retry with backoff.
                self.spawn_supervisor(server, generation, peer, registration);
                return;
            }
        };
        let run = Running {
            generation,
            peer: peer.clone(),
            caps: Arc::new(RwLock::new(caps)),
            watchers: Default::default(),
            documents: Default::default(),
            trace: server.trace.clone(),
            opened_projects: Default::default(),
            workspace_projects: Default::default(),
            roslyn_projects_loaded: Default::default(),
        };
        if !server.set_initializing(run.clone()) {
            Self::kill_peer(&server, &peer).await;
            return;
        }
        if let Err(e) = peer.notify("initialized", json!({})) {
            tracing::warn!("{}: {e}", server.name);
        }
        server.trace_started(&run);
        // Sent even without settings: servers that don't ask with `workspace/configuration`
        // only learn settings this way, and Pyright, given workspace folders, waits for it
        // before asking and loading the workspace.
        let mut settings = handler::all_settings(&server.effective_config());
        if settings.is_null() {
            settings = json!({});
        }
        if let Err(e) = peer.notify("workspace/didChangeConfiguration", json!({ "settings": settings })) {
            tracing::debug!("{}: didChangeConfiguration: {e}", server.name);
        }
        if server.name == roslyn::NAME {
            let root = server.root.clone();
            let startup =
                tokio::task::spawn_blocking(move || roslyn::startup_projects(&root)).await.unwrap_or_default();
            run.opened_projects.lock().extend(startup.unresolved);
            if startup.has_workspace_projects {
                run.workspace_projects.store(true, Ordering::Release);
            }
            if !startup.outside.is_empty() {
                let projects: Vec<_> = startup.outside.iter().map(|p| uri::path_to_uri_string(p)).collect();
                if let Err(e) = peer.notify("project/open", json!({ "projects": projects })) {
                    tracing::debug!("{}: project/open: {e}", server.name);
                }
            }
        }

        self.refresh_external_project(&server, &run).await;
        self.send_java_libraries(&server, &run, None);

        // Publish readiness and (re)open attached documents atomically w.r.t. did_change.
        let mut reopened = Vec::new();
        let ready = {
            let mut docs = self.docs.lock();
            if !server.mark_ready(generation, run.clone()) {
                false
            } else {
                for (id, d) in docs.iter_mut().filter(|(_, d)| d.notebook.is_none()) {
                    let open_close = run.opens_document(&d.language, &d.path);
                    let params = d.did_open_params(&self.languages.server_language_id(&d.language, &server.name));
                    for a in
                        d.servers.iter_mut().filter(|a| a.server.id == server.id && a.opened_gen != Some(generation))
                    {
                        if open_close && let Err(e) = peer.notify("textDocument/didOpen", params.clone()) {
                            tracing::debug!("{}: didOpen: {e}", server.name);
                        }
                        a.opened_gen = Some(generation);
                        reopened.push(*id);
                    }
                }
                true
            }
        };
        if !ready {
            Self::kill_peer(&server, &peer).await;
            return;
        }
        for doc in reopened {
            self.schedule_pull(doc, Some(&server), Duration::ZERO);
        }
        self.reopen_notebooks(&server, &run);
        self.check_clang_tidy(&server).await;
        self.check_vue_navigation(&server).await;
        self.check_ts_ancestor_modules(&server).await;
        server.refresh_busy_status(&self.sink);
        server.announce_ready(generation);
        self.spawn_supervisor(server, generation, peer, registration);
    }

    fn spawn_supervisor(
        &self,
        server: Arc<Server>,
        generation: u64,
        peer: ide_jsonrpc::Peer,
        registration: Option<java_build_coordinator::Registration>,
    ) {
        let weak = self.me.clone();
        self.runtime.spawn(async move {
            let code = peer.closed().await;
            let stopped_reading = peer.stopped_reading();
            if registration.is_some() && peer.pid().is_some() {
                peer.kill();
                peer.exited().await;
            }
            drop(registration);
            if let Some(me) = weak.upgrade() {
                me.on_instance_closed(server, generation, code, stopped_reading).await;
            }
        });
    }

    async fn on_instance_closed(
        self: Arc<Self>,
        server: Arc<Server>,
        generation: u64,
        code: Option<i32>,
        stopped_reading: bool,
    ) {
        if self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        if stopped_reading {
            tracing::warn!("{} stopped reading its input", server.name);
            server.set_stopped_reading(generation);
        }
        // Read the stderr of this instance before `on_closed` retires it: a new instance may
        // start and clear the buffer before the notice below is emitted.
        let python_out_of_memory = python_lsp::SERVERS.contains(&server.name.as_str())
            && server.stderr_contains(python_lsp::HEAP_OUT_OF_MEMORY);
        let Some(delay) = server.on_closed(generation, &self.sink, code) else { return };
        if server.name == jdtls::SERVER
            && code == Some(jdtls::OUT_OF_MEMORY_EXIT)
            && self.first_message(&server.name, jdtls::OUT_OF_MEMORY)
        {
            self.sink.emit(ide_core::IdeEvent::Notify {
                level: ide_core::event::NotifyLevel::Error,
                title: "Java language server ran out of memory".into(),
                body: Some(jdtls::OUT_OF_MEMORY.into()),
            });
        }
        if python_out_of_memory && self.first_message(&server.name, python_lsp::OUT_OF_MEMORY) {
            self.sink.emit(ide_core::IdeEvent::Notify {
                level: ide_core::event::NotifyLevel::Error,
                title: "Python language server ran out of memory".into(),
                body: Some(python_lsp::OUT_OF_MEMORY.into()),
            });
        }
        self.file_watch_roots_changed();
        if server.config.dynamic_documents {
            self.document_selectors_changed();
        }
        if !server.root.is_dir() {
            self.forget(std::slice::from_ref(&server));
            return;
        }
        match delay {
            Some(delay) => {
                tokio::time::sleep(delay).await;
                if server.is_idle_gen(generation) {
                    self.ensure_started(&server);
                }
            }
            // Gave up (crashed repeatedly, or its build expired): the fallbacks it hid take over.
            None => self.fallbacks_take_over().await,
        }
    }

    fn initialize_params(&self, server: &Server) -> Value {
        let root_uri = uri::path_to_uri(&server.root);
        let cfg = server.effective_config();
        let mut init_options =
            cfg.initialization_options.as_ref().and_then(|v| serde_json::to_value(v).ok()).unwrap_or(Value::Null);
        if server.name == "jdtls" {
            if !init_options.is_object() {
                init_options = json!({});
            }
            init_options["settings"] = handler::all_settings(&cfg);
            let shared = is_local_jdtls(&server.config) && self.jdtls_workspace_state().shared;
            // jdtls imports `initializationOptions.workspaceFolders` by scanning each
            // directory. It ignores the LSP workspace folder list for that first import,
            // and a `projectConfigurations` list replaces the scan. Extra Maven projects
            // are therefore folders here, not an explicit build-file list, so projects
            // under the opened root are still discovered.
            let folders: Vec<String> =
                self.server_workspace_roots(server).iter().map(|root| uri::path_to_uri_string(root)).collect();
            if shared || folders.len() > 1 {
                init_options["workspaceFolders"] = json!(folders);
            }
            let triggers: Vec<_> = self
                .docs
                .lock()
                .values()
                .filter(|d| {
                    d.language.as_str() == "java"
                        && d.path.is_absolute()
                        && d.servers.iter().any(|a| a.server.id == server.id)
                })
                .map(|d| uri::path_to_uri_string(&d.path))
                .collect();
            if !triggers.is_empty() && init_options.get("triggerFiles").is_none() {
                // Re-import cached invisible projects with the current source model.
                init_options["triggerFiles"] = json!(triggers);
            }
        }
        if server.name == "java-analyzer" {
            // It imports the project right after `initialize`: with the Maven profiles only in the
            // `didChangeConfiguration` that follows, it would import twice.
            init_options = handler::all_settings(&cfg);
        }
        let locale = server.effective_locale().unwrap_or_else(|| self.current_locale());
        let mut params = json!({
            "processId": std::process::id(),
            "clientInfo": { "name": "OpenIDEA", "version": env!("CARGO_PKG_VERSION") },
            "locale": locale,
            "rootPath": server.root.to_string_lossy(),
            "rootUri": root_uri,
            "workspaceFolders": self.workspace_folders(server),
            "capabilities": caps::client_capabilities(),
            "trace": "off",
        });
        if server.name == arduino::SERVER {
            arduino::configure_client_capabilities(&mut params["capabilities"]);
        }
        if server.name == "gopls" {
            params["capabilities"]["experimental"]["interactiveResolve"] =
                json!({ "inputTypes": ["string", "enum", "lazyEnum", "file"] });
        }
        if server.name == "rust-analyzer" {
            // The commands of its lenses that the editor runs itself: without them it sends no Run, Debug or
            // implementations lens.
            let commands = ["rust-analyzer.runSingle", "rust-analyzer.debugSingle", "rust-analyzer.showReferences"];
            params["capabilities"]["experimental"]["commands"] = json!({ "commands": commands });
        }
        if server.name == "csharp-ls" {
            params["capabilities"]["experimental"]["csharp"]["metadataUris"] = json!(true);
        }
        if cfg.dynamic_documents {
            params["capabilities"]["textDocument"]["synchronization"]["dynamicRegistration"] = json!(true);
        }
        if server.name == razor::ROSLYN {
            razor::configure_client_capabilities(&mut params["capabilities"]);
        }
        if !init_options.is_null() {
            params["initializationOptions"] = init_options;
        }
        params
    }

    pub(crate) fn workspace_folders(&self, server: &Server) -> Value {
        json!(
            self.server_workspace_roots(server)
                .iter()
                .map(|root| {
                    let name =
                        root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "root".into());
                    json!({"uri": uri::path_to_uri(root), "name": name})
                })
                .collect::<Vec<_>>()
        )
    }

    /// Starts `server` again. One nothing has needed yet stays down: its first start uses the
    /// current settings anyway.
    pub async fn restart(&self, server: ide_core::ServerId) -> IdeResult<()> {
        let s = {
            // Only the restart itself holds the lock: a start can take minutes (a Gradle or
            // Maven import), and `reconfigure` and `shutdown_all` wait for it.
            let _reconfigure = self.reconfigure_lock.lock().await;
            let s = self
                .servers
                .lock()
                .iter()
                .find(|s| s.id == server)
                .cloned()
                .ok_or_else(|| IdeError::not_found(format!("unknown language server {server}")))?;
            if !s.root.is_dir() {
                return Err(IdeError::unavailable(format!(
                    "the workspace root of {} is gone: {}",
                    s.name,
                    s.root.display()
                )));
            }
            if s.generation() == 0 {
                return Ok(());
            }
            self.stop_instance(&s, false).await;
            s.reset_for_restart();
            self.ensure_started(&s);
            // Started again: it shadows the fallbacks that took over while it was down.
            self.detach_shadowed_fallbacks().await;
            s
        };
        match s.wait_ready(Duration::from_secs(60)).await {
            Some(_) => Ok(()),
            // Still importing the project: the restart worked, the server is just not ready yet.
            None if s.is_starting() => Ok(()),
            // Linking its project replaced it meanwhile.
            None if s.root.is_dir() && !self.servers.lock().iter().any(|r| r.id == s.id) => Ok(()),
            None => {
                Err(IdeError::unavailable(s.status_message().unwrap_or_else(|| format!("{} failed to start", s.name))))
            }
        }
    }

    /// Stops the running servers launched from `dir` or loading files from it, and returns
    /// them to be started again: Windows keeps a running program's files locked, so a tool
    /// can't be replaced under its server (updating jdtls while it runs).
    pub async fn stop_using(&self, dir: &Path) -> Vec<ide_core::ServerId> {
        let _reconfigure = self.reconfigure_lock.lock().await;
        let servers: Vec<Arc<Server>> = self
            .servers
            .lock()
            .iter()
            .filter(|s| s.running().is_some() || s.is_starting())
            .filter(|s| {
                s.resolved_binary.read().as_deref().is_some_and(|b| b.starts_with(dir))
                    || config_mentions(&s.effective_config(), dir)
            })
            .cloned()
            .collect();
        join_all(servers.iter().map(|s| self.stop_instance(s, true))).await;
        servers.iter().map(|s| s.id).collect()
    }

    /// Stops `server` on request. It stays down until a document it serves is opened again,
    /// which starts it like any first start.
    pub async fn stop(&self, server: ide_core::ServerId) -> IdeResult<()> {
        let _reconfigure = self.reconfigure_lock.lock().await;
        let s = self
            .servers
            .lock()
            .iter()
            .find(|s| s.id == server)
            .cloned()
            .ok_or_else(|| IdeError::not_found(format!("unknown language server {server}")))?;
        self.stop_instance(&s, true).await;
        Ok(())
    }

    /// Gracefully stops the current instance (`shutdown` + `exit`, then kill).
    pub(crate) async fn stop_instance(&self, server: &Arc<Server>, final_stop: bool) {
        let Some(run) = server.begin_stop(&self.sink, final_stop) else {
            if is_local_jdtls(&server.config) {
                let _startup = server.startup_lock.lock().await;
            }
            return;
        };
        let peer = run.peer.clone();
        // A server we connected to without starting it (an open Godot editor) is not
        // ours to shut down: only the connection closes.
        if peer.pid().is_none() && server.effective_config().connect.is_some() {
            peer.kill();
            server.end_stop(run.generation, &self.sink);
            self.file_watch_roots_changed();
            return;
        }
        let graceful = async {
            self.close_external_project(server, &run).await;
            server.trace.run_or_timeout("shutdown", peer.request::<_, Value>("shutdown", (), None)).await.ok();
            peer.notify("exit", ()).ok();
            // A server of ours reads EOF only once we close the write end; clangd waits for
            // it in a thread of its own and would otherwise never exit.
            if peer.pid().is_some() {
                peer.close_input();
            }
            peer.closed().await;
        };
        let budget = graceful_stop_budget(&server.config);
        if tokio::time::timeout(budget, graceful).await.is_err() {
            tracing::warn!(server = ?server.id, name = %server.name, "language server did not stop within {budget:?}; killing it");
            peer.kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), peer.closed()).await;
        }
        Self::kill_peer(server, &peer).await;
        if is_local_jdtls(&server.config) {
            let _startup = server.startup_lock.lock().await;
            self.java_build_coordinator.read().retire(server.id, run.generation);
        }
        server.end_stop(run.generation, &self.sink);
        self.file_watch_roots_changed();
    }

    async fn kill_peer(server: &Server, peer: &ide_jsonrpc::Peer) {
        peer.kill();
        if is_local_jdtls(&server.config) && peer.pid().is_some() {
            peer.exited().await;
        }
    }

    pub async fn shutdown_all(&self) {
        self.shutting_down.store(true, Ordering::Release);
        self.go_mod_queries.lock().cancel_all();
        let _reconfigure = self.reconfigure_lock.lock().await;
        let servers: Vec<Arc<Server>> = self.servers.lock().clone();
        join_all(servers.iter().map(|s| self.stop_instance(s, true))).await;
    }
}

#[cfg(test)]
mod typescript_status_tests {
    use super::typescript_status_version;
    use serde_json::json;

    #[test]
    fn the_version_of_a_status_answer() {
        let full = json!({ "success": true, "body": { "version": "6.0.3" } });
        assert_eq!(typescript_status_version(&full).as_deref(), Some("6.0.3"));
        assert_eq!(typescript_status_version(&json!({ "version": "5.9.2" })).as_deref(), Some("5.9.2"));
        assert_eq!(typescript_status_version(&json!({ "success": false })), None);
    }
}
