//! External Libraries: classpaths, SDKs, and the folders and archives they are in.

use super::*;

impl Tree {
    /// The library archives, in the order of the libraries.
    pub fn library_archives(&self) -> Vec<PathBuf> {
        self.library_folders().into_iter().filter(|p| ide_vfs::split_archive_path(p).is_some()).collect()
    }

    /// The folders and archives under External Libraries, an archive as the folder its entries are listed in.
    pub fn library_folders(&self) -> Vec<PathBuf> {
        let libs = self.libs.iter().flatten().filter_map(|(path, dir)| {
            if *dir { Some(path.clone()) } else { ide_vfs::is_archive_file(path).then(|| ide_vfs::archive_root(path)) }
        });
        // Several roots of an SDK are packages of one archive.
        let sdks = self.sdks.iter().flatten().flat_map(|g| &g.roots).map(|r| {
            ide_vfs::split_archive_path(&r.path)
                .map_or_else(|| r.path.to_path_buf(), |(a, _)| ide_vfs::archive_root(&a))
        });
        libs.chain(sdks.collect::<std::collections::BTreeSet<_>>()).collect()
    }

    /// The External Libraries node and, open, its library roots.
    pub(super) fn push_libraries(&self, rows: &mut Vec<Row>) {
        let node = libraries_node();
        rows.push(Row {
            path: node.to_path_buf(),
            name: crate::app::locale::text("External Libraries").to_string(),
            depth: 0,
            dir: true,
            dimmed: false,
            kind: icons::FolderKind::Plain,
            new: false,
            detail: None,
        });
        if self.expanded.contains(node) {
            for (lib, dir) in self.libs.iter().flatten() {
                let dir = *dir;
                rows.push(Row {
                    path: lib.clone(),
                    name: self.lib_names.get(lib).cloned().unwrap_or_else(|| {
                        lib.file_name().map_or_else(|| lib.display().to_string(), |n| n.to_string_lossy().into_owned())
                    }),
                    depth: 1,
                    dir: dir || ide_vfs::is_archive_file(lib),
                    dimmed: false,
                    kind: icons::FolderKind::Plain,
                    new: false,
                    detail: None,
                });
                if self.expanded.contains(lib) {
                    self.walk(lib, 2, rows);
                }
            }
            for group in self.sdks.iter().flatten() {
                let path = sdk_node(group);
                let note = [group.detail.clone(), group.note.as_ref().map(|n| home_relative(Path::new(n)))];
                let note = note.into_iter().flatten().collect::<Vec<_>>().join("  ");
                let open = self.expanded.contains(&path);
                let row = |path: PathBuf, name: &str, depth, dir, detail| Row {
                    path,
                    name: name.to_owned(),
                    depth,
                    dir,
                    dimmed: false,
                    kind: icons::FolderKind::Plain,
                    new: false,
                    detail,
                };
                rows.push(row(path, &group.name, 1, true, (!note.is_empty()).then_some(note)));
                for root in group.roots.iter().filter(|_| open) {
                    let path = root.path.to_path_buf();
                    let below = self.expanded.contains(&path);
                    rows.push(row(path.clone(), &root.name, 2, true, None));
                    if below {
                        self.walk(&path, 3, rows);
                    }
                }
            }
        }
    }

    /// A `go get` ended: the module folders and libraries are read again, also when no manifest changed.
    pub fn go_modules_changed(&mut self, cx: &mut Context<Self>) {
        self.load_extras(cx);
        if self.libs.is_some() {
            self.load_libs(cx);
        }
    }

    /// Include the package the user just resolved, even if External Libraries has yet to be expanded.
    pub fn swift_resolved(&mut self, package: PathBuf, cx: &mut Context<Self>) {
        if self.root.as_ref().is_none_or(|r| !package.starts_with(r)) {
            return;
        }
        if !self.swift_packages.contains(&package) {
            self.swift_packages.push(package);
        }
        if self.libs.is_some() || self.expanded.contains(libraries_node()) {
            self.load_libs(cx);
        }
    }

    /// Asks the running Java server for the jars of the Gradle modules. The jars the build files and
    /// reports name are listed meanwhile; the resolved ones replace them when the server answers.
    pub(super) fn load_classpaths(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let started = root.clone();
        // A newer request cancels this one, and so does closing the project.
        let cancel = ide_core::CancellationToken::new();
        std::mem::replace(&mut self.classpaths_cancel, cancel.clone()).cancel();
        let token = cancel.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let build = ops::build::build_model(&host, &w).await?;
            let modules = build.gradle.iter().flat_map(|g| &g.projects).map(|p| root.join(&p.dir)).collect();
            Ok(crate::backend::project_here(&host, &w)?.lsp.imported_java_libraries(modules, &token).await)
        });
        cx.spawn(async move |this, cx| {
            let Ok(classpaths) = task.await else { return };
            this.update(cx, |this, cx| {
                if cancel.is_cancelled() || this.root.as_ref() != Some(&started) || classpaths.is_empty() {
                    return;
                }
                if this.caches.classpaths != classpaths {
                    this.caches.classpaths = classpaths;
                    this.load_libs(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The library roots of the project, read off the UI thread. The project's documents learn them
    /// too: a tab of a library file opened before they were known turns read-only.
    pub(super) fn load_libs(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        self.libs_request += 1;
        let request = self.libs_request;
        let packages = self.swift_packages.clone();
        let known = self.libs.is_some();
        let sdks: Vec<PathBuf> =
            self.sdks.iter().flatten().flat_map(|g| &g.roots).map(|r| r.path.to_path_buf()).collect();
        let mut caches = self.caches.clone();
        let task = self.backend.call(cx, move |host, w| async move {
            let build = ops::build::build_model(&host, &w).await.ok();
            let project = host.project(&w).ok();
            caches.build_cache = project.as_ref().map(|p| p.build_cache_dir());
            Ok(tokio::task::spawn_blocking(move || {
                // The last good roots stay while a manifest is half-typed or has merge markers.
                if known && crate::project::modules::manifests_unreadable(&root) {
                    return None;
                }
                let (libs, names, local) =
                    crate::project::modules::libraries(&root, build.as_ref(), &caches, &packages);
                let own: Vec<PathBuf> = std::iter::once(root.clone())
                    .chain(project.iter().flat_map(|p| p.content_roots()))
                    .chain(local)
                    .collect();
                let roots = LibraryRoots::new(&own, libs.iter().cloned().chain(sdks));
                let locked =
                    project.map(|p| p.documents.set_libraries(request as u64, roots.clone())).unwrap_or_default();
                let libs = libs
                    .into_iter()
                    .map(|l| {
                        let dir = l.is_dir();
                        (l, dir)
                    })
                    .collect::<Vec<_>>();
                Some((libs, names, roots, locked))
            })
            .await
            .unwrap_or_default())
        });
        cx.spawn(async move |this, cx| {
            let Some((libs, names, roots, locked)) = task.await.ok().flatten() else { return };
            this.update(cx, |this, cx| {
                // The state of the document now, not the one the scan saw: scans may finish in any order.
                let project = this.backend.host.project(&this.backend.window).ok();
                let editors = this.editors.read(cx);
                for view in editors.views().into_iter().chain(editors.diff_views()) {
                    let doc = view.read(cx).doc;
                    if locked.contains(&doc)
                        && let Some(read_only) = project.as_ref().and_then(|p| p.documents.is_read_only(doc).ok())
                    {
                        view.update(cx, |v, cx| v.set_read_only(read_only, cx));
                    }
                }
                if this.libs_request != request {
                    return;
                }
                this.libs = Some(libs);
                this.library_roots = roots;
                this.lib_names = names;
                this.publish_library_roots();
                this.rebuild();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// How many times the libraries of the SDKs were asked for.
    pub fn library_loads(&self) -> usize {
        self.sdks_request
    }

    /// The project's SDKs. A project that is not trusted runs none of its tools and shows none.
    pub(super) fn load_sdks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sdks_request += 1;
        self.sdks_loading = true;
        let request = self.sdks_request;
        let task = self.backend.call_trusted(cx, |host, w| async move {
            ops::sdk::sdk_groups(&host, &w, ide_core::RequestId::next()).await
        });
        cx.spawn_in(window, async move |this, cx| {
            let sdks = task.await;
            this.update_in(cx, |this, window, cx| {
                if this.sdks_request != request {
                    return;
                }
                this.sdks_loading = false;
                if let Ok(sdks) = sdks {
                    this.sdks = Some(sdks);
                    this.publish_library_roots();
                    // Their files open read-only, as those of the other libraries.
                    this.load_libs(cx);
                    if let Some(path) = this.locate_later.take()
                        && this.library_of(&path).is_some()
                    {
                        this.select_library_file(&path, window, cx);
                    }
                    this.rebuild();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Shows a file outside the project under External Libraries, when they hold it: an entry of an
    /// archive, a class a language server opened, or a file of java-analyzer's cache, whose place the
    /// server knows. Archives are read and the server is asked off the UI thread.
    pub(super) fn select_library_file(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let request = self.locate_request;
        let name = path.to_string_lossy().into_owned();
        let known = if ide_core::is_virtual_uri(&name) {
            crate::project::librarypath::entry_paths(&name, &self.library_archives())
        } else {
            // An archive's row is the archive.
            let row = ide_vfs::split_archive_path(path).filter(|(archive, entry)| {
                entry.is_empty() && self.libs.iter().flatten().any(|(lib, dir)| !dir && lib == archive)
            });
            vec![row.map_or_else(|| name.clone(), |(archive, _)| archive.to_string_lossy().into_owned())]
        };
        let known: Vec<PathBuf> =
            known.into_iter().map(PathBuf::from).filter(|p| self.library_of(p).is_some()).collect();
        let cached = known.is_empty() && !ide_core::is_virtual_uri(&name) && name.ends_with(".java");
        if known.is_empty() && self.sdks.is_none() {
            // An SDK may hold it: they are read once one is needed.
            self.locate_later = Some(path.to_path_buf());
            if !self.sdks_loading {
                self.load_sdks(window, cx);
            }
        }
        if known.is_empty() && !cached {
            return;
        }
        let path = path.to_path_buf();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let paths = if cached {
                let origin = ops::lsp::lsp_library_source_origin(&host, &w, path).await?;
                origin.iter().flat_map(crate::project::librarypath::origin_paths).map(PathBuf::from).collect()
            } else {
                known
            };
            host.blocking(move || {
                Ok(paths.into_iter().filter(|p| crate::project::librarypath::exists(p)).collect::<Vec<_>>())
            })
            .await
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(paths) = task.await else { return };
            this.update_in(cx, |this, window, cx| {
                // Another file was looked for, or the project changed meanwhile.
                if this.locate_request != request {
                    return;
                }
                let Some((path, above)) = paths.into_iter().find_map(|p| this.library_of(&p).map(|above| (p, above)))
                else {
                    return;
                };
                for dir in above {
                    if dir != libraries_node() && !this.is_sdk_node(&dir) && !this.children.contains_key(&dir) {
                        this.load(dir.clone(), window, cx);
                    }
                    this.expanded.insert(dir);
                }
                this.reveal = Some(path);
                this.rebuild();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether External Libraries lists `path` or a folder above it.
    pub fn in_library(&self, path: &Path) -> bool {
        self.library_of(path).is_some()
    }

    /// Tells the editors which folders and archives hold library packages: the JDK's sources first.
    fn publish_library_roots(&self) {
        let sdks = || self.sdks.iter().flatten();
        let jdk = sdks().filter(|g| g.kind == "jdk").flat_map(|g| &g.roots).map(|r| r.path.to_path_buf());
        // A JDK's home folder holds no packages.
        let jdk = jdk.filter(|p| ide_vfs::is_archive_path(p));
        let own = sdks().filter(|g| matches!(g.kind.as_str(), "classpath" | "library")).flat_map(|g| &g.roots);
        let archives = self.libs.iter().flatten().filter(|(path, dir)| !dir && ide_vfs::is_archive_file(path));
        let archives = archives.map(|(path, _)| ide_vfs::archive_root(path));
        let roots = jdk.chain(archives).chain(own.map(|r| r.path.to_path_buf())).collect();
        *self.backend.library_roots.lock() = roots;
    }

    fn is_sdk_node(&self, path: &Path) -> bool {
        self.sdks.iter().flatten().any(|g| sdk_node(g) == path)
    }

    /// The rows above `path` under External Libraries, from the outermost; `None` when no library or SDK holds it.
    fn library_of(&self, path: &Path) -> Option<Vec<PathBuf>> {
        let below = |root: &Path| -> Vec<PathBuf> {
            let mut dirs: Vec<PathBuf> = path
                .ancestors()
                .skip(1)
                .take_while(|d| *d != root && d.starts_with(root))
                .map(Path::to_path_buf)
                .collect();
            dirs.reverse();
            dirs
        };
        let node = libraries_node().to_path_buf();
        for (lib, dir) in self.libs.iter().flatten() {
            // An archive's row is the archive; its entries lie below `<archive>!`.
            let inside = if *dir { lib.clone() } else { ide_vfs::archive_root(lib) };
            if path == lib || path == inside {
                return Some(vec![node]);
            }
            if path.starts_with(&inside) {
                return Some([node, lib.clone()].into_iter().chain(below(&inside)).collect());
            }
        }
        for group in self.sdks.iter().flatten() {
            if group.roots.iter().any(|r| path == &*r.path) {
                return Some(vec![node, sdk_node(group)]);
            }
            if let Some(root) = group.roots.iter().find(|r| path.starts_with(&*r.path)) {
                return Some(
                    [node, sdk_node(group), root.path.to_path_buf()].into_iter().chain(below(&root.path)).collect(),
                );
            }
        }
        None
    }
}
