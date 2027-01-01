//! What the host tells the manager: hooks, project roots and the rules for linked Java builds.

use crate::*;

impl LspManager {
    pub fn set_content_roots(&self, roots: Vec<PathBuf>) {
        let changed = {
            let mut current = self.content_roots.write();
            let changed = *current != roots;
            *current = roots;
            changed
        };
        if changed
            && self.desired_jdtls_workspace().0
            && let Some(me) = self.me.upgrade()
        {
            me.reconfigure_soon();
        }
    }

    /// Directories of Maven projects linked from outside the opened root. The jdtls
    /// rooted at the opened project scans them together with that root. An empty list
    /// leaves discovery as the single `rootUri` scan.
    pub fn set_jdtls_import_roots(&self, mut roots: Vec<PathBuf>) {
        roots.retain(|root| root.is_absolute() && root.is_dir() && !root.starts_with(&self.project_root));
        roots.sort();
        roots.dedup();
        let changed = {
            let mut current = self.jdtls_import_roots.write();
            let changed = *current != roots;
            *current = roots;
            changed
        };
        if changed && let Some(me) = self.me.upgrade() {
            me.reconfigure_soon();
            // java-analyzer imports its workspace folders on initialization.
            // Link/unlink also changes which server owns an external file.
            if self.servers.lock().iter().any(|s| s.name == "java-analyzer") {
                self.runtime.spawn(async move { me.restart_java_analyzer().await });
            }
        }
    }

    /// Which of the next [`Self::set_jdtls_import_roots`] the project's own POM lists as modules.
    pub fn set_own_maven_modules(&self, modules: Vec<PathBuf>) {
        *self.own_maven_modules.write() = modules;
    }

    /// Folders whose build markers must not start a separate Java server.
    pub fn set_java_build_exclusions(&self, globs: &[String]) {
        *self.java_build_exclusions.write() = ide_vfs::ExcludeMatcher::new(globs);
    }

    /// Whether `path`, a removed file or folder, held one of the [`Self::set_linked_build_roots`].
    pub fn holds_linked_build(&self, path: &Path) -> bool {
        let current = self.linked_build_roots.read();
        let next = self.next_linked_build_roots.lock();
        next.as_ref().unwrap_or(&current).iter().any(|build| build.starts_with(path))
    }

    /// The Maven and Gradle builds inside the opened root ([`Self::linked_build_roots`]).
    pub fn set_linked_build_roots(&self, mut roots: Vec<PathBuf>) {
        roots.sort();
        roots.dedup();
        // Running java-analyzers change routes in `reconfigure`, which moves the open files with them.
        let changed = {
            let servers = self.servers.lock();
            let mut current = self.linked_build_roots.write();
            // One build is served alike whether it is listed or not.
            let changed = shared_builds(&current) != shared_builds(&roots);
            if changed && servers.iter().any(|s| s.name == "java-analyzer") {
                *self.next_linked_build_roots.lock() = Some(roots);
            } else {
                *self.next_linked_build_roots.lock() = None;
                *current = roots;
            }
            changed
        };
        if changed && let Some(me) = self.me.upgrade() {
            me.reconfigure_soon();
        }
    }

    /// Applies the last [`Self::set_linked_build_roots`]: the own server of a build that now shares
    /// one stops, and so does a shared server no build shares any more. Runs under `reconfigure_lock`.
    pub(crate) async fn apply_linked_build_roots(&self) {
        let (roots, left) = {
            let mut current = self.linked_build_roots.write();
            let Some(roots) = self.next_linked_build_roots.lock().take() else { return };
            let mut left = shared_builds(&current).to_vec();
            left.retain(|build| !shared_builds(&roots).contains(build));
            *current = roots.clone();
            (roots, left)
        };
        // A server with only library sources open has no project file that says where they go.
        let library_only: Vec<ide_core::ServerId> = {
            let docs = self.docs.lock();
            let ids = |library| {
                let docs = docs.values().filter(move |d| self.is_library(&d.path) == library);
                docs.flat_map(|d| d.servers.iter().map(|a| a.server.id)).collect::<Vec<_>>()
            };
            let project = ids(false);
            ids(true).into_iter().filter(|id| !project.contains(id)).collect()
        };
        self.replace_java_analyzers(|s| {
            s.java_workspace_folders.is_none()
                && !library_only.contains(&s.id)
                && dunce::canonicalize(&s.root).is_ok_and(|root| {
                    // An opened folder that is a project itself serves every file in it either way.
                    let shared = shared_builds(&roots).iter().any(|build| s.root == self.project_root_for(build));
                    !shared
                        && left.iter().any(|build| {
                            *build != root
                                && s.root == self.project_root_for(build)
                                && launch::marked_root(&s.root, &s.root, &s.config.root_markers).is_none()
                        })
                        || {
                            // Its files may belong to a build that appeared above it.
                            let project = self.project_root_for(&root);
                            let build = launch::marked_root(&project, &root, &s.config.root_markers);
                            s.root != project && shared_builds(&roots).contains(&build.unwrap_or(root))
                        }
                })
        })
        .await;
    }

    /// The projects of the workspace window ([`Self::java_workspace_projects`]). Their folders are
    /// resolved when the members are picked, so a folder created later still joins.
    pub fn set_java_workspace_projects(&self, mut projects: Vec<PathBuf>) {
        projects.sort();
        projects.dedup();
        *self.java_workspace_projects.write() = projects;
        self.recheck_java_workspace_members();
    }

    /// Creations and removals can change which workspace projects have a `pom.xml`.
    pub fn java_build_files_changed<'a>(&self, paths: impl IntoIterator<Item = &'a PathBuf>) {
        let relevant = {
            let projects = self.java_workspace_projects.read();
            let members = self.java_workspace_members.read();
            !projects.is_empty()
                && paths.into_iter().any(|path| {
                    if projects.contains(path) || members.contains(path) {
                        return true;
                    }
                    let Some(parent) =
                        path.parent().filter(|_| path.file_name().is_some_and(|n| n.eq_ignore_ascii_case("pom.xml")))
                    else {
                        return false;
                    };
                    // A removed directory can only match its declared or previously resolved path.
                    projects.iter().chain(members.iter()).any(|dir| dir == parent)
                        || dunce::canonicalize(parent).is_ok_and(|parent| {
                            projects.iter().any(|dir| dunce::canonicalize(dir).is_ok_and(|dir| dir == parent))
                        })
                })
        };
        if relevant {
            self.recheck_java_workspace_members();
        }
    }

    /// Updates [`Self::java_workspace_members`]. java-analyzer gets its workspace folders only when
    /// it starts, so a changed set restarts it: open files attach to the servers the new set picks.
    fn recheck_java_workspace_members(&self) {
        let changed = {
            let projects = self.java_workspace_projects.read();
            let mut current = self.java_workspace_members.write();
            let mut members: Vec<_> = projects
                .iter()
                .filter_map(|p| dunce::canonicalize(p).ok())
                .filter(|p| p.join("pom.xml").is_file())
                .collect();
            members.sort();
            members.dedup();
            if members.len() < 2 {
                members.clear();
            }
            let changed = *current != members;
            *current = members;
            changed
        };
        if changed
            && self.servers.lock().iter().any(|s| s.name == "java-analyzer")
            && let Some(me) = self.me.upgrade()
        {
            self.runtime.spawn(async move { me.restart_java_analyzer().await });
        }
    }

    pub(crate) async fn restart_java_analyzer(&self) {
        let _reconfigure = self.reconfigure_lock.lock().await;
        self.replace_java_analyzers(|_| true).await;
    }

    /// Stops the `stale` java-analyzers and attaches the open files to the servers they get now.
    async fn replace_java_analyzers(&self, stale: impl Fn(&Server) -> bool) {
        // Like `reconfigure`, under its lock: no start races a reconfiguration, and none follows a shutdown.
        if self.shutting_down.load(Ordering::Acquire) || !self.execution_allowed.load(Ordering::Acquire) {
            return;
        }
        let (retired, libraries) = {
            let _gate = self.injections.gate.lock();
            let mut servers = self.servers.lock();
            let retired: Vec<_> = servers.iter().filter(|s| s.name == "java-analyzer" && stale(s)).cloned().collect();
            let gone = |s: &Arc<Server>| retired.iter().any(|r| r.id == s.id);
            servers.retain(|s| !gone(s));
            let mut docs = self.docs.lock();
            // Library sources follow a project file of the server they were on.
            let mut libraries: Vec<(DocId, LanguageId, PathBuf)> = Vec::new();
            for (id, d) in docs.iter().filter(|(_, d)| self.is_library(&d.path)) {
                let Some(server) = d.servers.iter().map(|a| &a.server).find(|s| gone(s)) else { continue };
                let on_it =
                    |p: &&DocState| p.servers.iter().any(|a| a.server.id == server.id) && !self.is_library(&p.path);
                if let Some(project) = docs.values().find(on_it) {
                    libraries.push((*id, project.language.clone(), project.path.clone()));
                }
            }
            for doc in docs.values_mut() {
                doc.servers.retain(|a| !gone(&a.server));
            }
            (retired, libraries)
        };
        if retired.is_empty() {
            return;
        }
        for server in &retired {
            self.stop_instance(server, true).await;
        }
        self.forget(&retired);
        for (id, language, path) in libraries {
            let _gate = self.injections.gate.lock();
            let Some(server) = self.servers_for(&language, &path).into_iter().find(|s| s.name == "java-analyzer")
            else {
                continue;
            };
            if let Some(d) = self.docs.lock().get_mut(&id)
                && !d.servers.iter().any(|a| a.server.name == server.name)
            {
                let mut attached = Attached { server: server.clone(), opened_gen: None };
                self.open_attachment(d, &mut attached);
                d.servers.push(attached);
            }
            self.ensure_started(&server);
        }
        self.attach_fallbacks();
        // Stopping cleared the diagnostics of files that may be open on another java-analyzer by now.
        let running: Vec<_> = self.servers.lock().iter().filter(|s| s.name == "java-analyzer").cloned().collect();
        for server in running {
            self.resend_server_diagnostics(&server);
        }
    }

    /// The Java server root for a build marker, including the case of one java-analyzer
    /// shared by several Maven or Gradle builds; `project` is the root holding the file. java-analyzer
    /// imports one workspace: with several Maven projects linked side by side in the opened
    /// folder, their files are served from the opened root (which the server scans for every
    /// project), and in a workspace window the members' files are served from the window's
    /// root, which imports every member (#8224).
    pub(crate) fn java_route(
        &self,
        cfg: &LanguageServerConfig,
        root: PathBuf,
        project: &Path,
    ) -> (PathBuf, Option<Vec<PathBuf>>) {
        if matches!(cfg.name.as_str(), "java-analyzer" | "jdtls")
            && root != project
            && (root
                .strip_prefix(&self.project_root)
                .is_ok_and(|rel| self.java_build_exclusions.read().is_excluded(rel))
                || root.ancestors().take_while(|dir| *dir != project).any(ide_core::project_roots::is_linked_worktree))
        {
            return (project.to_path_buf(), None);
        }
        if cfg.name != "java-analyzer" {
            return (root, None);
        }
        let Ok(marked) = dunce::canonicalize(&root) else { return (root, None) };
        {
            let members = self.java_workspace_members.read();
            if !members.is_empty()
                && dunce::canonicalize(project).is_ok_and(|project| {
                    members.contains(&project)
                        && (marked == project || (marked.starts_with(&project) && marked.join("pom.xml").is_file()))
                })
            {
                return (self.project_root.clone(), Some(members.clone()));
            }
        }
        let linked = self.linked_build_roots.read();
        // A single in-window Maven reactor plus an explicit external reactor
        // is also a shared workspace, even if the opened folder has no POM.
        let external = project == self.project_root
            && !self.jdtls_import_roots.read().is_empty()
            && (marked == project || linked.contains(&marked));
        (if shared_builds(&linked).contains(&marked) || external { project.to_path_buf() } else { root }, None)
    }

    pub fn jdtls_import_roots(&self) -> Vec<PathBuf> {
        self.jdtls_import_roots.read().clone()
    }

    /// Coordinates Java builders across all project windows of the host.
    pub fn set_java_build_coordinator(&self, coordinator: Arc<JavaBuildCoordinator>) {
        *self.java_build_coordinator.write() = coordinator;
    }

    /// Shares JDT LS within this manager; callers reconfigure after the hook's value changes.
    pub fn set_jdtls_shared_hook(&self, hook: Box<JdtlsSharedFn>) {
        *self.jdtls_shared_hook.write() = Some(Arc::from(hook));
    }

    /// Provides the UI locale (`appearance.locale`) sent in LSP `initialize.locale`.
    /// Callers invoke [`Self::reconfigure`] when the locale changes so running servers restart.
    pub fn set_locale_hook(&self, hook: Box<LocaleFn>) {
        *self.locale_hook.write() = Some(Arc::from(hook));
    }

    /// Read before each request to a package registry that the user did not ask for.
    pub fn set_requests_blocked_hook(&self, hook: Box<RequestsBlockedFn>) {
        *self.requests_blocked_hook.write() = Some(Arc::from(hook));
    }

    pub(crate) fn background_requests_blocked(&self) -> bool {
        self.requests_blocked_hook.read().as_ref().is_some_and(|hook| hook())
    }

    pub(crate) fn current_locale(&self) -> String {
        self.locale_hook.read().as_ref().map(|hook| lsp_locale(&hook())).unwrap_or_else(|| "en".into())
    }

    pub(crate) fn desired_jdtls_workspace(&self) -> (bool, Vec<PathBuf>) {
        let shared = self.jdtls_shared_hook.read().as_ref().is_some_and(|hook| hook());
        let mut roots = Vec::new();
        if shared {
            roots.push(self.project_root.clone());
            for root in self.content_roots.read().iter() {
                if root.is_absolute() && root.is_dir() && !roots.contains(root) {
                    roots.push(root.clone());
                }
            }
        }
        (shared, roots)
    }

    pub(crate) fn jdtls_workspace_state(&self) -> parking_lot::MutexGuard<'_, JdtlsWorkspace> {
        let mut state = self.jdtls_workspace.lock();
        if !state.initialized {
            (state.shared, state.roots) = self.desired_jdtls_workspace();
            state.initialized = true;
        }
        state
    }

    /// Called with the folders outside the project that servers registered file watchers
    /// for (a virtualenv elsewhere, a path dependency), whenever they change. Changes
    /// below them go to [`Self::watched_files_changed`].
    pub fn set_file_watch_roots_hook(&self, hook: Box<WatchRootsFn>) {
        *self.watch_roots_hook.write() = Some(Arc::from(hook));
        self.file_watch_roots_changed();
    }

    /// Called when a server sends `workspace/applyEdit`; installed by the desktop app
    /// so edits flow through `ide-workspace::Documents`.
    pub fn set_config_hook(&self, hook: Box<ConfigFn>) {
        *self.config_hook.write() = Some(Arc::from(hook));
    }

    pub fn set_prepare_hook(&self, hook: Box<PrepareFn>) {
        *self.prepare_hook.write() = Some(Arc::from(hook));
    }

    /// Installed by the desktop app to apply the servers enabled / defined in settings.
    pub fn set_servers_hook(&self, hook: Box<ServersFn>) {
        *self.servers_hook.write() = Some(Arc::from(hook));
    }

    pub fn set_apply_edit_hook(&self, hook: Box<dyn Fn(WorkspaceEdit) -> bool + Send + Sync>) {
        *self.apply_edit_hook.write() = Some(Arc::from(hook));
    }
}
