//! Applying changed settings to the servers that run.

use crate::*;

/// Whether a server's launch names a path inside `dir` (a bundle it loads, a jar on its command line).
pub(crate) fn config_mentions(config: &LanguageServerConfig, dir: &Path) -> bool {
    let Ok(text) = serde_json::to_string(config) else { return false };
    let dir = dir.to_string_lossy();
    // In JSON a Windows path's backslashes are escaped; the launch may also use forward slashes.
    [dir.replace('\\', "\\\\"), dir.replace('\\', "/")].iter().any(|d| text.contains(d.as_str()))
}

impl LspManager {
    /// The server's base configuration with the settings hook applied.
    pub(crate) fn configured(&self, server: &Server) -> LanguageServerConfig {
        let mut cfg = server.config.clone();
        // A server instance can outlive a pin. Reconfigure from the owner's
        // current grant, never from a same-named executable on PATH.
        if let Some(previous) = &cfg.pinned {
            let current =
                server.languages().into_iter().flat_map(|language| self.language_servers(&language)).find(|c| {
                    c.name == cfg.name
                        && c.command == cfg.command
                        && c.pinned.as_ref().is_some_and(|p| p.plugin == previous.plugin)
                });
            let Some(current) = current else {
                cfg.launch_error = Some("The plugin's language server is no longer approved".into());
                return cfg;
            };
            cfg.pinned = current.pinned;
        }
        if !self.execution_allowed.load(Ordering::Acquire) {
            cfg.launch_error = Some("Project is in Restricted Mode".into());
            return cfg;
        }
        if let Some(hook) = self.config_hook.read().clone() {
            hook(&mut cfg, &server.root);
        }
        if cfg.name == compose::SERVER {
            compose::configure_detected_schemas(&mut cfg, &self.open_detected_schemas());
        }
        if cfg.name == xml_catalog::SERVER {
            xml_catalog::configure_lemminx_catalogs(&mut cfg);
        }
        cfg
    }

    fn open_detected_schemas(&self) -> Vec<(std::borrow::Cow<'static, str>, PathBuf)> {
        let mut files: Vec<_> =
            self.docs.lock().values().filter_map(|d| Some((d.detected_schema.clone()?, d.path.clone()))).collect();
        files.sort();
        files.dedup();
        files
    }

    /// Restarts running servers whose settings-derived configuration changed
    /// (e.g. a new project interpreter); stopped ones pick it up on their next start.
    /// A change of `settings` alone reaches a running server without a restart.
    /// Servers no longer enabled stop; newly enabled ones attach to open documents.
    pub fn set_execution_allowed(&self, allowed: bool) {
        let previous = self.execution_allowed.swap(allowed, Ordering::AcqRel);
        if !allowed {
            self.go_mod_queries.lock().cancel_all();
            for server in self.servers.lock().iter() {
                server.start_token().cancel();
            }
        }
        if allowed && !previous {
            let servers = self.servers.lock().clone();
            for server in &servers {
                server.reset_for_restart();
                self.ensure_started(server);
            }
        }
        if allowed != previous {
            self.injection_providers_changed();
        }
    }

    /// [`Self::reconfigure`] on the manager's runtime, for callers outside one (file watchers).
    pub fn reconfigure_soon(self: &Arc<Self>) {
        let me = self.clone();
        self.runtime.spawn(async move { me.reconfigure().await });
    }

    pub async fn reconfigure(&self) {
        let _reconfigure = self.reconfigure_lock.lock().await;
        if !self.execution_allowed.load(Ordering::Acquire) {
            let servers = self.servers.lock().clone();
            join_all(servers.iter().map(|s| self.stop_instance(s, true))).await;
            return;
        }
        let existing: Vec<ide_core::ServerId> = self.servers.lock().iter().map(|s| s.id).collect();
        self.apply_linked_build_roots().await;
        self.reconfigure_jdtls_workspace().await;
        self.stop_unlisted().await;
        let Some(me) = self.me.upgrade() else { return };
        let next_locale = self.current_locale();
        let servers: Vec<Arc<Server>> = self.servers.lock().clone();
        for s in servers {
            // Created in this pass (the jdtls of a new workspace layout): it starts with the
            // current configuration, though it may not have recorded it yet.
            if !existing.contains(&s.id) {
                continue;
            }
            // The settings hook may run tools (`npm root -g`), as when the server starts.
            let next = match tokio::task::spawn_blocking({
                let (me, s) = (me.clone(), s.clone());
                move || me.configured(&s)
            })
            .await
            {
                Ok(next) => next,
                Err(e) => {
                    tracing::warn!("{}: settings hook failed: {e}", s.name);
                    continue;
                }
            };
            let current = s.instance_config();
            let locale_changed = s.effective_locale().is_some_and(|l| l != next_locale);
            if next == current && !locale_changed {
                continue;
            }
            let without_settings = |c: &LanguageServerConfig| LanguageServerConfig { settings: None, ..c.clone() };
            if !locale_changed
                && let Some(run) = s.running()
                && without_settings(&next) == without_settings(&current)
                && !jdtls::source_paths_removed(&current, &next)
                && !jdtls::maven_settings_changed(&current, &next)
            {
                s.set_effective_config(run.generation, next);
                self.send_java_libraries(&s, &run, Some(&current));
                let params = json!({ "settings": handler::all_settings(&s.effective_config()) });
                if let Err(e) = run.peer.notify("workspace/didChangeConfiguration", params) {
                    tracing::debug!("{}: didChangeConfiguration: {e}", s.name);
                }
                // gopls and others do not ask for a refresh themselves; hints follow the new settings.
                let kind = ide_core::event::LspRefreshKind::InlayHints;
                self.sink.emit(ide_core::IdeEvent::LspRefresh { server: s.id, kind });
                continue;
            }
            match s.status() {
                ide_core::event::ServerStatus::Ready
                | ide_core::event::ServerStatus::Busy
                | ide_core::event::ServerStatus::Starting => {
                    tracing::info!(
                        "{}: {} changed, restarting",
                        s.name,
                        if locale_changed && next == current { "locale" } else { "configuration" }
                    );
                    self.stop_instance(&s, false).await;
                    s.reset_for_restart();
                    self.ensure_started(&s);
                }
                // Missing / crashed / misconfigured servers retry with the new configuration (e.g. a new PATH).
                ide_core::event::ServerStatus::Missing
                | ide_core::event::ServerStatus::Crashed
                | ide_core::event::ServerStatus::Misconfigured
                    if next != current =>
                {
                    s.reset_for_restart();
                    self.ensure_started(&s);
                }
                _ => {}
            }
        }
        self.attach_fallbacks();
        self.detach_shadowed_fallbacks().await;
        self.injection_providers_changed();
    }

    async fn reconfigure_jdtls_workspace(&self) {
        let (shared, roots) = self.desired_jdtls_workspace();
        let retired = {
            // Opens attach atomically with root selection; no document can acquire an old
            // instance between removing the registry entries and detaching its documents.
            let _gate = self.injections.gate.lock();
            let mut state = self.jdtls_workspace_state();
            if state.shared == shared && (!shared || state.roots == roots) {
                return;
            }
            state.transitioning = true;
            state.shared = shared;
            state.roots = roots;
            let mut servers = self.servers.lock();
            let retired: Vec<_> = servers.iter().filter(|s| is_local_jdtls(&s.config)).cloned().collect();
            servers.retain(|s| !is_local_jdtls(&s.config));
            for doc in self.docs.lock().values_mut() {
                doc.servers.retain(|a| !is_local_jdtls(&a.server.config));
            }
            retired
        };
        for server in &retired {
            self.stop_instance(server, true).await;
        }
        self.forget(&retired);
        self.jdtls_workspace.lock().transitioning = false;
        self.attach_fallbacks();
        let pending: Vec<_> = self.servers.lock().iter().filter(|s| is_local_jdtls(&s.config)).cloned().collect();
        for server in pending {
            self.ensure_started(&server);
        }
    }

    /// A server gave up: its fallbacks take over the open documents, and the servers
    /// they replace leave.
    pub(crate) async fn fallbacks_take_over(&self) {
        self.attach_fallbacks();
        self.detach_shadowed_fallbacks().await;
    }

    /// A server enabled again shadows the fallbacks attached in its place, and a
    /// fallback that took over may replace a server attached earlier: they leave the
    /// open documents, and stop once no document uses them.
    pub(crate) async fn detach_shadowed_fallbacks(&self) {
        let open: Vec<(DocId, LanguageId, PathBuf)> =
            self.docs.lock().iter().map(|(id, d)| (*id, d.language.clone(), d.path.clone())).collect();
        let mut shadowed: Vec<(DocId, Vec<ide_core::ServerId>)> = Vec::new();
        for (id, language, path) in open {
            let configs = self.language_servers(&language);
            let wanted = self.servers_for(&language, &path);
            let docs = self.docs.lock();
            let Some(d) = docs.get(&id) else { continue };
            let gone: Vec<ide_core::ServerId> = d
                .servers
                .iter()
                .filter(|a| {
                    !wanted.iter().any(|w| w.id == a.server.id)
                        && (a.server.config.dynamic_documents
                            || configs.iter().any(|c| (c.fallback || c.joins.is_some()) && c.name == a.server.name)
                            || configs.iter().any(|c| c.replaces.contains(&a.server.name))
                            || (a.server.name == "clangd" && wanted.iter().any(|s| s.name == arduino::SERVER)))
                })
                .map(|a| a.server.id)
                .collect();
            if !gone.is_empty() {
                shadowed.push((id, gone));
            }
        }
        if shadowed.is_empty() {
            return;
        }
        let mut detached: Vec<Arc<Server>> = Vec::new();
        {
            let mut docs = self.docs.lock();
            for (id, gone) in shadowed {
                let Some(d) = docs.get_mut(&id) else { continue };
                let (leaving, staying): (Vec<Attached>, Vec<Attached>) =
                    d.servers.drain(..).partition(|a| gone.contains(&a.server.id));
                d.servers = staying;
                for a in leaving {
                    if let Some(run) = a.server.running()
                        && a.opened_gen == Some(run.generation)
                        && (a.server.config.dynamic_documents || run.caps.read().open_close)
                        && let Err(e) =
                            run.peer.notify("textDocument/didClose", json!({ "textDocument": { "uri": d.uri } }))
                    {
                        tracing::debug!("{}: didClose: {e}", a.server.name);
                    }
                    self.sink.emit(ide_core::IdeEvent::Diagnostics {
                        path: d.path.clone().into(),
                        source: a.server.name.clone(),
                        items: Vec::new(),
                    });
                    if !detached.iter().any(|s| s.id == a.server.id) {
                        detached.push(a.server);
                    }
                }
            }
            let in_use = |s: &Arc<Server>| docs.values().any(|d| d.servers.iter().any(|a| a.server.id == s.id));
            detached.retain(|s| !in_use(s));
        }
        if detached.is_empty() {
            return;
        }
        for s in &detached {
            tracing::info!("{}: shadowed by an enabled server, stopping", s.name);
            self.stop_instance(s, true).await;
        }
        self.forget(&detached);
    }

    /// Stops and forgets the servers that none of their languages uses any more.
    async fn stop_unlisted(&self) {
        let servers: Vec<Arc<Server>> = self.servers.lock().clone();
        let unlisted: Vec<Arc<Server>> = servers
            .into_iter()
            .filter(|s| !s.languages().iter().any(|l| self.language_servers(l).iter().any(|c| c.name == s.name)))
            .collect();
        if unlisted.is_empty() {
            return;
        }
        for s in &unlisted {
            tracing::info!("{}: no longer enabled, stopping", s.name);
            self.stop_instance(s, true).await;
        }
        let gone = |s: &Arc<Server>| unlisted.iter().any(|u| u.id == s.id);
        for d in self.docs.lock().values_mut() {
            d.servers.retain(|a| !gone(&a.server));
        }
        self.forget(&unlisted);
    }

    /// Drops stopped servers from the list and tells the UI they are gone.
    pub(crate) fn forget(&self, gone: &[Arc<Server>]) {
        self.servers.lock().retain(|s| !gone.iter().any(|g| g.id == s.id));
        for s in gone {
            self.sink.emit(ide_core::IdeEvent::LanguageServerRemoved { server: s.id });
        }
    }
}

#[cfg(test)]
mod tool_dir_tests {
    use super::*;

    #[test]
    fn a_launch_naming_a_file_of_the_tool_uses_it() {
        let mut config: LanguageServerConfig = toml::from_str(
            r#"name = "jdtls"
command = "jdtls""#,
        )
        .unwrap();
        let tool = Path::new(r"C:\Users\me\AppData\Roaming\openidea\tools\java-debug");
        assert!(!config_mentions(&config, tool));
        config.args = vec![r"-javaagent:C:\Users\me\AppData\Roaming\openidea\tools\java-debug\bin\x.jar".into()];
        assert!(config_mentions(&config, tool));
        config.args = vec!["--bundle=C:/Users/me/AppData/Roaming/openidea/tools/java-debug/bin/x.jar".into()];
        assert!(config_mentions(&config, tool));
        assert!(!config_mentions(&config, Path::new(r"C:\Users\me\AppData\Roaming\openidea\tools\jdtls")));
    }
}
