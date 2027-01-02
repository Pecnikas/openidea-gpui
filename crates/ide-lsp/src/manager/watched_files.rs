//! Changes on disk, sent to the servers that asked for them.

use crate::*;

impl LspManager {
    /// Files that changed on disk, outside the editor too (a checkout, another tool), sent to
    /// running servers through `workspace/didChangeWatchedFiles`. A server that registered file
    /// watchers hears of what they match, including `excluded_dirs` (folders in excluded or
    /// ignored trees whose entries came or went, reported as created): a package installed
    /// into `.venv` or a `go.mod` rewritten by `go get` is picked up without a restart. Other
    /// servers hear of their languages' files under their root; without it jdtls's incremental
    /// build never sees them, so a launch runs stale classes.
    ///
    /// Creates and changes for documents synced on a server's current instance are left out.
    /// Their text reaches the server through `didOpen`/`didChange`, including clean-buffer
    /// reloads. A server that re-reads the file on the watched change (csharp-ls) would apply
    /// the reload and then the `didChange` computed against the pre-reload copy, so it would
    /// keep analysing content that diverges from both the disk and the editor (#1780).
    /// Deletions still reach it: document sync does not describe workspace membership.
    pub fn watched_files_changed(
        &self,
        created: &[PathBuf],
        modified: &[PathBuf],
        removed: &[PathBuf],
        excluded_dirs: &[PathBuf],
    ) {
        self.watched_files_changed_for(None, created, modified, removed, excluded_dirs);
    }

    /// As `watched_files_changed`, with ignored paths that require a matching registered watcher.
    pub fn watched_files_changed_with_ignored(
        &self,
        created: &[PathBuf],
        modified: &[PathBuf],
        removed: &[PathBuf],
        excluded_dirs: &[PathBuf],
        ignored: [&[PathBuf]; 3],
    ) {
        self.dispatch_watched_files(None, created, modified, removed, excluded_dirs, ignored);
    }

    /// [`Self::watched_files_changed`] for the servers in `only` (all when `None`).
    pub(crate) fn watched_files_changed_for(
        &self,
        only: Option<&HashSet<ide_core::ServerId>>,
        created: &[PathBuf],
        modified: &[PathBuf],
        removed: &[PathBuf],
        excluded_dirs: &[PathBuf],
    ) {
        self.dispatch_watched_files(only, created, modified, removed, excluded_dirs, [&[]; 3]);
    }

    fn dispatch_watched_files(
        &self,
        only: Option<&HashSet<ide_core::ServerId>>,
        created: &[PathBuf],
        modified: &[PathBuf],
        removed: &[PathBuf],
        excluded_dirs: &[PathBuf],
        [ignored_created, ignored_modified, ignored_removed]: [&[PathBuf]; 3],
    ) {
        use features::file_watch::Change;
        if !created.is_empty()
            || !removed.is_empty()
            || !excluded_dirs.is_empty()
            || !ignored_created.is_empty()
            || !ignored_removed.is_empty()
        {
            self.configuration_cache.lock().invalidate_paths();
        }
        let servers: Vec<Arc<Server>> = self.servers.lock().clone();
        let reload = if servers.iter().any(|s| s.name == roslyn::NAME) {
            roslyn::projects_under_new_editorconfigs(created)
        } else {
            Vec::new()
        };
        let open: HashMap<(ide_core::ServerId, u64), HashSet<PathBuf>> = {
            let docs = self.docs.lock();
            let mut open: HashMap<_, HashSet<_>> = HashMap::new();
            for d in docs.values() {
                for a in &d.servers {
                    if let Some(generation) = a.opened_gen {
                        open.entry((a.server.id, generation))
                            .or_default()
                            .extend([d.path.clone(), d.canonical.clone()]);
                    }
                }
            }
            open
        };
        let canonical: HashMap<_, _> = created
            .iter()
            .chain(modified)
            .chain(ignored_created)
            .chain(ignored_modified)
            .filter_map(|p| dunce::canonicalize(p).ok().map(|c| (p, c)))
            .collect();
        // The tree also reports an ignored removal when it cannot tell whether a directory vanished.
        let ignored_deletions: HashSet<_> = ignored_removed.iter().collect();
        for s in servers {
            if only.is_some_and(|only| !only.contains(&s.id)) {
                continue;
            }
            let Some(run) = s.running() else { continue };
            let open = open.get(&(s.id, run.generation)).filter(|_| run.caps.read().sync != SyncKind::None);
            // jdtls owns its annotation-processor output; javac's copy of those files is not an edit.
            let jdtls = s.name == "jdtls";
            let send = |p: &PathBuf, change: Change| {
                if jdtls && jdtls::is_processor_output(p) {
                    return false;
                }
                change == Change::Deleted
                    || !open
                        .is_some_and(|paths| paths.contains(p) || canonical.get(p).is_some_and(|c| paths.contains(c)))
            };
            let all = [(created, Change::Created), (modified, Change::Changed), (removed, Change::Deleted)]
                .into_iter()
                .flat_map(|(paths, change)| paths.iter().map(move |p| (p, change)))
                .filter(|(p, change)| *change != Change::Deleted || !ignored_deletions.contains(p));
            let watchers = run.watchers.read();
            let roots = self.server_workspace_roots(&s);
            let mut projects: Vec<PathBuf>;
            let mut changes: Vec<(&PathBuf, Change)> = if watchers.is_empty() {
                // Dart watches the filesystem itself and rejects this unregistered notification.
                if s.name == "dart" {
                    continue;
                }
                let languages = s.languages();
                all.filter(|(p, change)| {
                    roots.iter().any(|root| p.starts_with(root))
                        && languages.contains(&self.languages.detect(p, None))
                        && send(p, *change)
                })
                .collect()
            } else {
                let ignored = [
                    (ignored_created, Change::Created),
                    (ignored_modified, Change::Changed),
                    (ignored_removed, Change::Deleted),
                ]
                .into_iter()
                .flat_map(|(paths, change)| paths.iter().map(move |p| (p, change)));
                all.chain(excluded_dirs.iter().map(|p| (p, Change::Created)))
                    .chain(ignored)
                    .filter(|(p, change)| roots.iter().any(|root| watchers.wants(root, p, *change)) && send(p, *change))
                    .collect()
            };
            drop(watchers);
            let stale: Vec<PathBuf>;
            if s.name == roslyn::NAME {
                // Once each: Roslyn watches the projects it has loaded. One opened before a project
                // it references existed resolves the reference only when it reloads.
                let mut opened = run.opened_projects.lock();
                for path in removed.iter().chain(ignored_removed) {
                    opened.remove(path);
                }
                let mut new = roslyn::new_projects(&roots, created, ignored_created);
                new.retain(|p| !opened.contains(p));
                if !new.is_empty() {
                    stale = roslyn::projects_referencing(&opened, &new);
                    let uris: Vec<_> = new.iter().map(|p| uri::path_to_uri_string(p)).collect();
                    if let Err(e) = run.peer.notify("project/open", json!({ "projects": uris })) {
                        tracing::debug!("{}: project/open: {e}", s.name);
                    } else {
                        if new.iter().any(|p| roslyn::is_roslyn_project(p)) {
                            run.workspace_projects.store(true, Ordering::Release);
                        }
                        opened.extend(new);
                        changes.extend(stale.iter().map(|p| (p, Change::Changed)));
                    }
                }
                drop(opened);
                changes.extend(reload.iter().map(|p| (p, Change::Changed)));
                // Roslyn built its project model when the server started, so a source file
                // created outside the editor stays outside it (#9159): its declaration is
                // unresolved until the analyzer restarts. The projects above the file are
                // reported as changed, which has Roslyn reload them with the file. The same
                // open/canonical filter as above keeps a restored or atomic-replace copy of
                // an open document from reloading the project behind the editor's back.
                let languages = s.languages();
                // Each directory once: a checkout creates many files under the same folders.
                let dirs: std::collections::BTreeSet<&Path> = created
                    .iter()
                    .filter(|p| {
                        roots.iter().any(|root| p.starts_with(root))
                            && languages.contains(&self.languages.detect(p, None))
                            && send(p, Change::Created)
                    })
                    .flat_map(|p| {
                        p.ancestors().skip(1).take_while(|dir| roots.iter().any(|root| dir.starts_with(root)))
                    })
                    .collect();
                projects = dirs
                    .into_iter()
                    .filter_map(|dir| std::fs::read_dir(dir).ok())
                    .flatten()
                    .filter_map(|entry| entry.ok().map(|e| e.path()))
                    .filter(|path| {
                        path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| {
                            ["csproj", "fsproj", "vbproj"]
                                .iter()
                                .any(|project_ext| ext.eq_ignore_ascii_case(project_ext))
                        }) && path.is_file()
                    })
                    .collect();
                projects.sort();
                projects.dedup();
                let new: Vec<(&PathBuf, Change)> = projects
                    .iter()
                    .map(|p| (p, Change::Changed))
                    .filter(|(p, _)| !changes.iter().any(|(c, _)| c == p))
                    .collect();
                changes.extend(new);
            }
            if changes.is_empty() {
                continue;
            }
            // A Java server (jdtls, java-analyzer) rebuilds a source file that changed on disk but
            // keeps the diagnostics of the open files it checked before: a reference to a class
            // another tool adds (a code generator's output) stays "cannot be resolved" until the
            // file is edited or reopened. Sending the open files again makes it check them
            // against the new sources.
            let recheck_open = (jdtls || s.languages().iter().any(|l| l.as_str() == "java"))
                && changes.iter().any(|(p, _)| p.extension().is_some_and(|e| e == "java"));
            let changes: Vec<Value> =
                changes.iter().map(|(p, c)| json!({ "uri": uri::path_to_uri(p), "type": *c as u8 })).collect();
            if let Err(e) = run.peer.notify("workspace/didChangeWatchedFiles", json!({ "changes": changes })) {
                tracing::debug!("{}: didChangeWatchedFiles: {e}", s.name);
            } else if recheck_open {
                self.recheck_documents(&s, run.generation);
            }
        }
    }

    /// [`Self::resync_documents`], then pulls their diagnostics from `server` again.
    fn recheck_documents(&self, server: &Server, generation: u64) {
        self.resync_documents(server, generation);
        let docs: Vec<DocId> = self
            .docs
            .lock()
            .iter()
            .filter(|(_, d)| d.servers.iter().any(|a| a.server.id == server.id && a.opened_gen == Some(generation)))
            .map(|(id, _)| *id)
            .collect();
        for doc in docs {
            self.schedule_pull(doc, Some(server), pull::AFTER_EDIT);
        }
    }

    pub(crate) fn file_watch_roots_changed(&self) {
        let Some(hook) = self.watch_roots_hook.read().clone() else { return };
        let servers: Vec<Arc<Server>> = self.servers.lock().clone();
        let mut roots: Vec<PathBuf> = Vec::new();
        for run in servers.iter().filter_map(|s| s.instance()) {
            roots.extend(
                run.watchers.read().bases().filter(|b| !b.starts_with(&self.project_root)).map(Path::to_path_buf),
            );
        }
        roots.sort();
        roots.dedup();
        // Sorted, so a folder's subfolders follow it.
        let mut outer: Vec<PathBuf> = Vec::new();
        for r in roots {
            if !outer.last().is_some_and(|o| r.starts_with(o)) {
                outer.push(r);
            }
        }
        hook(outer);
    }
}

#[cfg(test)]
mod external_go_routing_tests {
    use super::*;

    fn manager(root: &Path) -> Arc<LspManager> {
        LspManager::new(
            root.to_owned(),
            Arc::new(LanguageRegistry::load(None).unwrap()),
            Arc::new(|_: ide_core::IdeEvent| {}),
        )
    }

    fn route(manager: &LspManager, path: &Path) -> Arc<Server> {
        let language = LanguageId::new("go");
        let config = manager.languages.get(&language).unwrap();
        manager.server_for(&config.language_servers[0], &language, path)
    }

    fn module(root: &Path, name: &str) -> PathBuf {
        let root = root.join(name);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("go.mod"), format!("module example.test/{name}\n")).unwrap();
        root.join("main.go")
    }

    // Characterize the fallback, not a promise that this is the correct consumer
    // context for a shared dependency. No gopls process is launched in these tests.
    #[tokio::test]
    async fn external_go_file_reuses_first_module_without_creating_another_server() {
        let workspace = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let a = module(workspace.path(), "a");
        let b = module(workspace.path(), "b");
        let dependency = cache.path().join("dependency.go");
        for order in [[&a, &b], [&b, &a]] {
            let manager = manager(workspace.path());
            let first = route(&manager, order[0]);
            let second = route(&manager, order[1]);
            assert_ne!(first.id, second.id);
            assert_eq!(route(&manager, &dependency).id, first.id);
            assert_eq!(route(&manager, &dependency).id, first.id);
            assert_eq!(manager.servers.lock().len(), 2);
        }
    }

    #[tokio::test]
    async fn java_builds_of_nested_worktrees_get_no_server_of_their_own() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for dir in ["app", "sub/wt/app"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("pom.xml"), "<project/>").unwrap();
        }
        std::fs::write(root.join("sub/wt/.git"), "gitdir: ../../.git/worktrees/wt").unwrap();
        let manager = manager(root);
        let language = LanguageId::new("java");
        let config = manager.languages.get(&language).unwrap();
        let servers = crate::jdtls::with_analyzer(&config.language_servers);
        for server in servers.iter().filter(|s| matches!(s.name.as_str(), "java-analyzer" | "jdtls")) {
            let route = |path: &str| manager.server_for(server, &language, &root.join(path)).root.clone();
            assert_eq!(route("sub/wt/app/A.java"), root);
            assert_eq!(route("app/A.java"), root.join("app"));
        }
    }

    #[tokio::test]
    async fn external_go_file_restored_first_keeps_project_root_fallback() {
        let workspace = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let a = module(workspace.path(), "a");
        let dependency = cache.path().join("dependency.go");
        let manager = manager(workspace.path());
        let restored = route(&manager, &dependency);
        assert_eq!(restored.root, workspace.path());
        let consumer = route(&manager, &a);
        assert_ne!(restored.id, consumer.id);
        assert_eq!(route(&manager, &dependency).id, restored.id);
        assert_eq!(manager.servers.lock().len(), 2);
    }
}
