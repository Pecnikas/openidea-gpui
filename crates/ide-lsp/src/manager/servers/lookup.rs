//! Which servers a document gets, by its language, its folder and the fallbacks of a definition.

use crate::*;

pub(crate) fn is_local_jdtls(config: &LanguageServerConfig) -> bool {
    config.name == "jdtls"
}

/// The linked builds one java-analyzer serves: a single one keeps its own server.
pub(crate) fn shared_builds(linked: &[PathBuf]) -> &[PathBuf] {
    if linked.len() >= 2 { linked } else { &[] }
}

impl LspManager {
    pub(crate) fn server_workspace_roots(&self, server: &Server) -> Vec<PathBuf> {
        if is_local_jdtls(&server.config) {
            let state = self.jdtls_workspace_state();
            if state.shared {
                return state.roots.clone();
            }
            // The opened project's server also scans linked external Maven projects.
            // Other in-root builds keep their own server and their own root.
            if server.root == self.project_root {
                return self.project_and_import_roots();
            }
        }
        // The members only: a container window's own folder holds no sources, and an attached
        // workspace's opened project is one of the members.
        let mut roots = server.java_workspace_folders.clone().unwrap_or_else(|| vec![server.root.clone()]);
        if server.name == "java-analyzer" {
            self.extend_analyzer_roots(server, &mut roots);
        }
        roots
    }

    fn project_and_import_roots(&self) -> Vec<PathBuf> {
        let mut roots = vec![self.project_root.clone()];
        for root in self.jdtls_import_roots.read().iter() {
            if root.is_absolute() && root.is_dir() && !roots.contains(root) {
                roots.push(root.clone());
            }
        }
        roots
    }

    fn imports_external_java(&self, config: &LanguageServerConfig, path: &Path) -> bool {
        (is_local_jdtls(config) || config.name == "java-analyzer")
            && self.jdtls_import_roots.read().iter().any(|root| path.starts_with(root))
    }

    pub(crate) fn project_root_for(&self, path: &Path) -> PathBuf {
        self.content_roots
            .read()
            .iter()
            .chain(std::iter::once(&self.project_root))
            .filter(|root| path.starts_with(root))
            .max_by_key(|root| root.components().count())
            .cloned()
            .unwrap_or_else(|| self.project_root.clone())
    }

    /// `path` as the project's roots spell it ([`ide_language::project_spelling`]).
    pub(crate) fn in_project_spelling<'a>(&self, path: &'a Path) -> std::borrow::Cow<'a, Path> {
        ide_language::project_spelling(path, |p| p.starts_with(self.project_root_for(p)))
    }

    /// Whether `path` is outside the project: a library source, served by some project's server.
    pub(crate) fn is_library(&self, path: &Path) -> bool {
        let path = self.in_project_spelling(path);
        !path.starts_with(self.project_root_for(&path))
    }

    pub(crate) fn server_for(&self, cfg: &LanguageServerConfig, language: &LanguageId, path: &Path) -> Arc<Server> {
        let shared = is_local_jdtls(cfg).then(|| self.jdtls_workspace_state());
        let mut servers = self.servers.lock();
        let project = self.project_root_for(path);
        let sketch = (cfg.name == arduino::SERVER).then(|| arduino::sketch_root(&project, path)).flatten();
        let (root, java_workspace_folders) =
            if shared.as_ref().is_some_and(|state| state.shared) || self.imports_external_java(cfg, path) {
                // One server for the opened root and an explicitly linked Maven
                // project, so completion and navigation see the live source graph.
                // Preserve the shared Maven workspace route rather than creating
                // a second analyzer at the same root for external source files.
                let folders = if cfg.name == "java-analyzer" {
                    let members = self.java_workspace_members.read();
                    (!members.is_empty()).then(|| members.clone())
                } else {
                    None
                };
                (self.project_root.clone(), folders)
            } else {
                sketch
                    .or_else(|| launch::find_root(&project, path, &cfg.root_markers))
                    .map(|root| self.java_route(cfg, root, &project))
                    .unwrap_or_else(|| {
                        // A configuration probe can register a root without starting it. Opening
                        // library sources should reuse a live module before importing that root.
                        servers
                            .iter()
                            .filter(|s| s.name == cfg.name)
                            .min_by_key(|s| (!s.is_starting() && s.running().is_none(), s.root != self.project_root))
                            .map(|s| (s.root.clone(), s.java_workspace_folders.clone()))
                            .unwrap_or_else(|| (self.project_root.clone(), None))
                    })
            };
        if let Some(s) = servers
            .iter()
            .find(|s| s.name == cfg.name && s.root == root && s.java_workspace_folders == java_workspace_folders)
        {
            if !path.starts_with(&project) {
                tracing::debug!(
                    server = ?s.id,
                    name = %s.name,
                    root = %s.root.display(),
                    "reusing language server for external file"
                );
            }
            let s = s.clone();
            drop(servers);
            if s.add_language(language) {
                s.announce_languages(&self.sink);
            }
            return s;
        }
        let mut server = Server::new(cfg.clone(), root, language.clone());
        server.java_workspace_folders = java_workspace_folders;
        let server = Arc::new(server);
        tracing::debug!(
            server = ?server.id,
            name = %server.name,
            root = %server.root.display(),
            external = !path.starts_with(&project),
            "created language server route"
        );
        servers.push(server.clone());
        server
    }

    /// The servers serving `path`: every regular one, and each `fallback` one
    /// only while all servers listed before it have given up (missing, not
    /// launchable, or crashed for good). One that requires a root marker serves
    /// only files below one, and stands in for no other. One that a server before
    /// it `replaces` is left out while that server serves the file.
    pub(crate) fn servers_for(&self, language: &LanguageId, path: &Path) -> Vec<Arc<Server>> {
        self.declared_servers_for(language, path, true)
    }

    fn declared_servers_for(&self, language: &LanguageId, path: &Path, allow_joins: bool) -> Vec<Arc<Server>> {
        let path = &*self.in_project_spelling(path);
        if let Some(servers) = self.arduino_servers(language, path) {
            return servers;
        }
        let mut out = Vec::new();
        let mut available_before = false;
        let mut replaced: Vec<String> = Vec::new();
        for sc in &self.language_servers(language) {
            if !self.in_scope(sc, path) {
                continue;
            }
            if let Some(host) = sc.joins.as_deref().map(LanguageId::new).filter(|host| host != language) {
                // The instance that serves the other language here, when this server is that one.
                if allow_joins
                    && let Some(server) =
                        self.declared_servers_for(&host, path, false).into_iter().find(|s| s.name == sc.name)
                {
                    server.add_language(language);
                    out.push(server);
                }
                continue;
            }
            if (sc.fallback && available_before) || replaced.contains(&sc.name) {
                continue;
            }
            let server = self.server_for(sc, language, path);
            available_before |= !sc.require_root_marker && !server.gave_up();
            if !server.gave_up() {
                replaced.extend(sc.replaces.iter().cloned());
            }
            out.push(server);
        }
        if self.execution_allowed.load(Ordering::Acquire) {
            for server in self.servers.lock().iter().filter(|s| s.config.dynamic_documents && path.starts_with(&s.root))
            {
                if !out.iter().any(|s| s.id == server.id)
                    && server.instance().is_some_and(|run| run.documents.read().opens(language.as_str(), path))
                {
                    server.add_language(language);
                    out.push(server.clone());
                }
            }
        }
        out
    }

    /// Whether `sc` may serve `path` at all: below a root marker when it needs one
    /// (also when it only joins another language's server), and among its `files`.
    pub(crate) fn in_scope(&self, sc: &LanguageServerConfig, path: &Path) -> bool {
        if (sc.require_root_marker || sc.joins.is_some())
            && launch::marked_root(&self.project_root_for(path), path, &sc.root_markers).is_none()
        {
            return false;
        }
        sc.files.is_empty() || {
            let path = path.to_string_lossy().replace('\\', "/");
            sc.files.iter().any(|pattern| {
                globset::GlobBuilder::new(pattern)
                    .literal_separator(true)
                    .build()
                    .is_ok_and(|glob| glob.compile_matcher().is_match(&path))
            })
        }
    }

    /// Starts the servers a language of `path` joins, and the ones listed before
    /// them there: whether a joined server serves the file is known once those
    /// before it run or turn out to be missing.
    pub(crate) fn wake_joined(&self, language: &LanguageId, path: &Path) {
        let path = &*self.in_project_spelling(path);
        for sc in self.language_servers(language).iter().filter(|sc| sc.joins.is_some() && self.in_scope(sc, path)) {
            let host = LanguageId::new(sc.joins.as_deref().unwrap_or_default());
            if &host == language {
                continue;
            }
            let chain = self.language_servers(&host);
            let upto = chain.iter().position(|c| c.name == sc.name).map_or(0, |at| at + 1);
            let servers = self.declared_servers_for(&host, path, false);
            // A fallback serves nothing next to an installed server: that one is not started just to learn so.
            let shadowed = |s: &Server| {
                chain[..upto - 1].iter().any(|c| c.name == s.name && !c.require_root_marker)
                    && !s.gave_up()
                    && self.launcher.available(&s.config, &s.root)
            };
            if upto > 0 && chain[upto - 1].fallback && servers.iter().any(|s| shadowed(s)) {
                continue;
            }
            for server in servers {
                if chain[..upto].iter().any(|c| c.name == server.name) {
                    self.ensure_started(&server);
                }
            }
        }
    }

    /// The definitions of the servers `language` uses.
    pub(crate) fn language_servers(&self, language: &LanguageId) -> Vec<LanguageServerConfig> {
        if !self.execution_allowed.load(Ordering::Acquire) {
            return Vec::new();
        }
        let Some(cfg) = self.languages.get(language) else { return Vec::new() };
        match self.servers_hook.read().clone() {
            Some(hook) => hook(language, &cfg.language_servers),
            None => cfg.language_servers,
        }
    }

    /// A server turned out to be missing: attach the fallbacks it was hiding
    /// to the open documents (and start them). Also attaches servers newly
    /// enabled in settings.
    pub(crate) fn attach_fallbacks(&self) {
        let _gate = self.injections.gate.lock();
        let open: Vec<(DocId, LanguageId, PathBuf)> = self
            .docs
            .lock()
            .iter()
            .filter(|(_, d)| d.notebook.is_none())
            .map(|(id, d)| (*id, d.language.clone(), d.path.clone()))
            .collect();
        let wanted: Vec<(DocId, Vec<Arc<Server>>)> =
            open.into_iter().map(|(id, language, path)| (id, self.servers_for(&language, &path))).collect();
        let mut start = Vec::new();
        let mut opened = Vec::new();
        {
            let mut docs = self.docs.lock();
            for (id, servers) in wanted {
                let Some(d) = docs.get_mut(&id) else { continue };
                let library = self.is_library(&d.path);
                for server in &servers {
                    if d.servers.iter().any(|a| {
                        a.server.id == server.id
                            // A library source has no server of its own: it stays on the one it has.
                            || (library
                                && server.name == "java-analyzer"
                                && a.server.name == server.name
                                && (a.server.is_starting() || a.server.running().is_some()))
                    }) {
                        continue;
                    }
                    let mut attached = Attached { server: server.clone(), opened_gen: None };
                    self.open_attachment(d, &mut attached);
                    if attached.opened_gen.is_some() {
                        opened.push((id, server.clone()));
                    }
                    d.servers.push(attached);
                    if !start.iter().any(|s: &Arc<Server>| s.id == server.id) {
                        start.push(server.clone());
                    }
                }
                // In definition order: the first server answers hover, rename and symbols.
                d.servers.sort_by_key(|a| servers.iter().position(|s| s.id == a.server.id).unwrap_or(usize::MAX));
            }
        }
        for (doc, server) in opened {
            self.schedule_pull(doc, Some(&server), Duration::ZERO);
        }
        for server in self.attach_notebook_servers() {
            if !start.iter().any(|s| s.id == server.id) {
                start.push(server);
            }
        }
        for server in &start {
            self.ensure_started(server);
        }
    }

    /// Reconciles open documents when a server registers or withdraws a selector.
    pub(crate) fn document_selectors_changed(&self) {
        if let Some(me) = self.me.upgrade() {
            self.runtime.spawn(async move { me.fallbacks_take_over().await });
        }
    }
}
