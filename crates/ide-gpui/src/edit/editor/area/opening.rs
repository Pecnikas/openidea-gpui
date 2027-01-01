//! Opening a file: in which group, as a preview or for good, at which place, and from a library.

use super::*;

impl EditorArea {
    /// The group that shows `view`: the active one when it does, else the first that does, else `fallback`.
    pub(super) fn holder(&self, view: &Entity<DocView>, fallback: usize) -> usize {
        if self.cur().tabs.contains(view) {
            return self.focus;
        }
        self.groups.iter().find(|g| g.tabs.contains(view)).map_or(fallback, |g| g.id)
    }

    /// Puts `view` into group `target` (or the group that already shows it), keeping keyboard focus in the tree for previews.
    pub(super) fn place(&mut self, view: &Entity<DocView>, target: usize, mode: OpenMode, cx: &mut Context<Self>) {
        let activate = matches!(mode, OpenMode::Focus | OpenMode::KeepTreeFocus);
        let target = if activate { self.holder(view, target) } else { target };
        let Some(gi) = self.at(target) else { return };
        let path = view.read(cx).path.clone();
        let order = self.restoring.order.get(&target).and_then(|o| Some((o, o.iter().position(|p| *p == path)?)));
        let group = &mut self.groups[gi];
        let i = match group.tabs.iter().position(|t| t == view) {
            Some(i) => i,
            None => {
                let at = order.map_or(group.tabs.len(), |(o, rank)| {
                    group
                        .tabs
                        .iter()
                        .filter(|t| o.iter().position(|p| *p == t.read(cx).path).is_some_and(|r| r < rank))
                        .count()
                });
                group.tabs.insert(at, view.clone());
                if at <= group.active && group.tabs.len() > 1 {
                    group.active += 1;
                }
                at
            }
        };
        if activate {
            self.diff_opened.retain(|t| t != view);
            let group = &mut self.groups[gi];
            group.active = i;
            group.show_files();
            self.focus = target;
            self.reveal = true;
            view.update(cx, |v, cx| {
                v.focus_pending = mode == OpenMode::Focus;
                cx.notify();
            });
        } else if let Some(k) =
            self.restoring.active.get(&target).and_then(|p| group.tabs.iter().position(|t| t.read(cx).path == *p))
        {
            group.active = k;
        }
    }

    /// Opens `path` as the preview tab, in place of the one the last preview open made; a file that is open stays as it is.
    pub fn open_preview(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.want_preview = (!self.tabs.iter().any(|t| t.read(cx).path == path)).then(|| path.clone());
        let group = self.focus;
        self.open_in(path, None, group, OpenMode::KeepTreeFocus, window, cx);
    }

    /// Autoscroll to Source: `open_preview` at `pos`, the keyboard stays in the list.
    pub fn reveal_source(&mut self, path: PathBuf, pos: Pos, window: &mut Window, cx: &mut Context<Self>) {
        self.want_preview = (!self.tabs.iter().any(|t| t.read(cx).path == path)).then(|| path.clone());
        self.open_in(path, Some(pos), self.focus, OpenMode::KeepTreeFocus, window, cx);
    }

    /// Opens `path` for an agent: as the preview tab when `preview` is set, in the next group when `beside` is
    /// set, and without taking the keyboard unless `focus` is set.
    pub(crate) fn open_shown(
        &mut self,
        path: PathBuf,
        focus: bool,
        preview: bool,
        beside: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = self.tabs.iter().any(|t| t.read(cx).path == path);
        if preview {
            self.want_preview = (!open).then(|| path.clone());
        } else {
            if self.preview_path(cx).as_ref() == Some(&path) {
                self.preview = None;
            }
            self.want_preview.take_if(|p| *p == path);
        }
        let group = if beside && !open { self.beside() } else { self.focus };
        self.open_in(path, None, group, if focus { OpenMode::Focus } else { OpenMode::KeepTreeFocus }, window, cx);
    }

    pub(crate) fn peek(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.peek_at(path, None, window, cx)
    }

    /// [`open`](Self::open) that leaves the keyboard focus where it is.
    pub(crate) fn peek_at(&mut self, path: PathBuf, pos: Option<Pos>, window: &mut Window, cx: &mut Context<Self>) {
        self.want_preview.take_if(|p| *p == path);
        self.open_in(path, pos, self.focus, OpenMode::KeepTreeFocus, window, cx);
    }

    pub fn preview_path(&self, cx: &App) -> Option<PathBuf> {
        let id = self.preview?;
        self.tabs.iter().find(|t| t.entity_id() == id).map(|t| t.read(cx).path.clone())
    }

    fn make_preview(&mut self, view: &Entity<DocView>, window: &mut Window, cx: &mut Context<Self>) {
        let old = self.preview.replace(view.entity_id()).filter(|id| *id != view.entity_id());
        if let Some(old) = self.tabs.iter().find(|t| Some(t.entity_id()) == old).cloned()
            && !old.read(cx).is_dirty()
        {
            self.remove(&old, window, cx);
        }
    }

    /// A server may request a regular tab without activating it. Keep existing tabs in
    /// their own group, and don't let closing a diff viewer discard this document.
    pub(crate) fn open_background(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.diff_wanted.remove(&path);
        if let Some(tab) = self.tabs.iter().find(|t| t.read(cx).path == path) {
            self.diff_opened.retain(|t| t != tab);
            return;
        }
        self.open_in(path, None, self.focus, OpenMode::Behind, window, cx);
    }

    /// Opens a background tab for a diff viewer, to be released with that viewer.
    pub fn open_behind(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let group = self.focus;
        if !self.tabs.iter().any(|t| t.read(cx).path == path) {
            self.diff_wanted.insert(path.clone());
        }
        self.open_in(path, None, group, OpenMode::Behind, window, cx);
    }

    /// A diff viewer holds on to `tab` for as long as it keeps the returned token.
    pub fn claim_doc(&mut self, tab: &Entity<DocView>) -> std::rc::Rc<()> {
        let token = std::rc::Rc::new(());
        self.claims.push((tab.clone(), std::rc::Rc::downgrade(&token)));
        token
    }

    /// As [`Self::claim_doc`]; a document only the viewer wanted has no tab until it is opened or keeps unsaved text.
    pub(crate) fn claim_hidden(&mut self, tab: &Entity<DocView>, cx: &mut Context<Self>) -> std::rc::Rc<()> {
        let token = self.claim_doc(tab);
        if self.diff_opened.contains(tab) {
            for id in self.groups.iter().map(|g| g.id).collect::<Vec<_>>() {
                self.detach(tab, id);
            }
            self.changed(cx);
        }
        token
    }

    pub fn open(&mut self, path: PathBuf, pos: Option<Pos>, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview_path(cx).as_ref() == Some(&path) {
            self.preview = None;
        }
        self.want_preview.take_if(|p| *p == path);
        let group = self.focus;
        self.open_in(path, pos, group, OpenMode::Focus, window, cx);
    }

    /// Shows `path` in group `gid`: its existing tab when the file is open (in the active group, else where it is),
    /// else a new one. `restore` opens belong to a session restore.
    /// The caret moves in the view the group shows: the second view of the file when it has one.
    fn goto_in(
        &mut self,
        tab: &Entity<DocView>,
        gid: usize,
        pos: Pos,
        mode: OpenMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = self.mirrors.get(&(gid, tab.entity_id())).unwrap_or(tab).clone();
        shown.update(cx, |view, cx| match mode {
            OpenMode::KeepTreeFocus => view.show_at(pos, cx),
            _ => view.goto(pos, window, cx),
        });
    }

    pub(super) fn open_in(
        &mut self,
        path: PathBuf,
        pos: Option<Pos>,
        gid: usize,
        mode: OpenMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let activate = matches!(mode, OpenMode::Focus | OpenMode::KeepTreeFocus);
        let restore = mode == OpenMode::Restore;
        // A notebook shows its cells; the diff viewer still reads it as text.
        if crate::lang::py::notebook::is_notebook(&path) && (activate || restore) && !self.diff_wanted.contains(&path) {
            if restore {
                self.restored_one(&path, None, cx);
            }
            cx.emit(AreaEvent::Notebook(path));
            return;
        }
        if (activate || restore) && crate::lang::dotnet::assembly::opens(&path) {
            if restore {
                self.restored_one(&path, None, cx);
            }
            cx.emit(AreaEvent::Assembly(path));
            return;
        }
        if (activate || restore) && crate::database::csvpreview::opens(&path) {
            if restore {
                self.restored_one(&path, None, cx);
            }
            cx.emit(AreaEvent::LargeTable(path));
            return;
        }
        if activate {
            self.wanted = Some((path.clone(), mode));
            if crate::project::librarypath::opens_through_server(&path)
                && !self.as_itself.remove(&path)
                && !self.tabs.iter().any(|t| t.read(cx).path == path)
            {
                return self.open_library_class(path, pos, gid, window, cx);
            }
        }
        if let Some(view) = self.tabs.iter().find(|t| t.read(cx).path == path).cloned() {
            self.apply_recovered(&view, window, cx);
            self.place(&view, gid, mode, cx);
            if let Some(pos) = pos {
                self.goto_in(&view, gid, pos, mode, window, cx);
            }
            if restore {
                self.restored_one(&path, Some(&view), cx);
            }
            return self.changed(cx);
        }
        let (reply, answer) = futures::channel::oneshot::channel();
        let missing =
            self.recovered.get(&path).filter(|_| !self.services.backend.exists(&path)).map(|found| found.entry.mode);
        self.docs.push(DocOp::Open(path.clone(), missing, reply));
        let backend = self.services.backend.clone();
        cx.spawn_in(window, async move |this, cx| {
            let opened = answer.await.unwrap_or_else(|_| Err(ide_core::IdeError::cancelled()));
            match opened {
                Ok((info, decompiled, library)) => {
                    backend.doc_opened(info.id, info.path.to_path_buf());
                    this.update_in(cx, |this, window, cx| {
                        let mode = if activate {
                            this.wanted.as_ref().filter(|(p, _)| p == &path).map_or(OpenMode::Behind, |(_, m)| *m)
                        } else {
                            mode
                        };
                        // The file is open already (two opens raced, or a link to it): the host counted this
                        // open as one more reference, give it back and show the tab that exists.
                        let view = match this.tabs.iter().find(|t| t.read(cx).doc == info.id).cloned() {
                            Some(view) => {
                                this.docs.push(DocOp::Close(info.id));
                                view
                            }
                            None => {
                                let (overlay, services) = (this.overlay.clone(), this.services.clone());
                                let virtual_doc = ide_core::is_virtual_uri(&path.to_string_lossy());
                                let view = cx.new(|cx| DocView::new(info, overlay, services, window, cx));
                                if let Some((id, _)) = this.file_move.take_if(|(_, p)| *p == path) {
                                    view.update(cx, |v, cx| v.remember_file_move(id, cx));
                                }
                                if let Some((id, undone)) = this.moved.remove(&path) {
                                    view.update(cx, |v, cx| v.remember_refactoring(id, undone, cx));
                                }
                                view.update(cx, |v, _| {
                                    v.root = this.root.clone();
                                    if mode == OpenMode::Behind {
                                        v.focus_pending = false;
                                    }
                                    if virtual_doc {
                                        v.library = Some(library);
                                        v.note = Some(if crate::lang::jvm::build::maven::effective_pom_of(&path).is_some() {
                                            "What Maven builds with (read-only): the POM together with its parents and defaults."
                                        } else if decompiled {
                                            "Decompiled .class file: sources are not available."
                                        } else {
                                            "Library source (read-only)."
                                        });
                                    }
                                });
                                if this.library_files.contains(&path) {
                                    view.update(cx, |v, cx| v.set_read_only(true, cx));
                                }
                                cx.subscribe_in(&view, window, Self::on_doc_event).detach();
                                cx.observe(&view, |this, view, cx| {
                                    if this.preview == Some(view.entity_id()) && view.read(cx).is_dirty() {
                                        this.preview = None;
                                    }
                                    cx.notify()
                                })
                                .detach();
                                if let Some(place) = this.left_at.get(&path).copied().filter(|_| pos.is_none()) {
                                    view.update(cx, |v, cx| v.set_view_state(place, cx));
                                }
                                this.tabs.push(view.clone());
                                if this.diff_wanted.remove(&path) {
                                    this.diff_opened.push(view.clone());
                                }
                                view
                            }
                        };
                        this.apply_recovered(&view, window, cx);
                        this.place(&view, gid, mode, cx);
                        if this.want_preview.take_if(|p| *p == path).is_some() {
                            this.make_preview(&view, window, cx);
                        }
                        if let Some(pos) = pos {
                            this.goto_in(&view, gid, pos, mode, window, cx);
                        }
                        if restore {
                            this.restored_one(&path, Some(&view), cx);
                        }
                        this.changed(cx);
                    })
                    .ok();
                }
                Err(e) => {
                    this.update(cx, |this, cx| {
                        this.want_preview.take_if(|p| *p == path);
                        if restore {
                            this.restored_one(&path, None, cx);
                        }
                        let message = match this.recovered.remove(&path) {
                            Some(found) => format!(
                                "Cannot restore {}: {}. Its unsaved text stays in {}",
                                path.display(),
                                e.message,
                                found.file.display()
                            ),
                            None => {
                                let name = crate::lang::jvm::build::maven::effective_title(&path);
                                let name = name.unwrap_or_else(|| path.display().to_string());
                                format!("Cannot open {name}: {}", e.message)
                            }
                        };
                        this.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx))
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    /// Opens the Java server's document of the class or library source `path`, or `path` itself when no server
    /// has one. A source does not wait long for a server that is starting: its tab is replaced later.
    fn open_library_class(
        &mut self,
        path: PathBuf,
        pos: Option<Pos>,
        gid: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use futures::FutureExt as _;
        let source = crate::project::librarypath::is_library_source(&path);
        let asked = path.clone();
        let mut request = self
            .services
            .backend
            .call_trusted(cx, move |host, w| async move {
                if source {
                    ops::lsp::lsp_resolve_library_source(&host, &w, asked).await
                } else {
                    let uri = ops::lsp::lsp_resolve_class_file(&host, &w, asked).await?;
                    Ok(ops::lsp::LibrarySourceDocument { uri, other_java: None })
                }
            })
            .fuse();
        cx.spawn_in(window, async move |this, cx| {
            let mut late = cx.background_executor().timer(LIBRARY_SOURCE_WAIT).fuse();
            let found = if source {
                futures::select_biased! {
                    found = request => Some(found),
                    _ = late => None,
                }
            } else {
                Some((&mut request).await)
            };
            let waiting = found.is_none();
            let shown = this.update_in(cx, |this, window, cx| {
                let mode = this.wanted.as_ref().filter(|(p, _)| *p == path).map_or(OpenMode::Behind, |(_, m)| *m);
                let target = found.and_then(Result::ok).map(|found| this.library_target(&path, found, cx));
                if target.is_none() {
                    this.as_itself.insert(path.clone());
                }
                let target = target.unwrap_or_else(|| path.clone());
                if this.want_preview.as_ref() == Some(&path) {
                    this.want_preview = Some(target.clone());
                }
                this.open_in(target, pos, gid, mode, window, cx);
            });
            if !waiting || shown.is_err() {
                return;
            }
            let Ok(found) = request.await else { return };
            this.update_in(cx, |this, window, cx| {
                let Some(view) = this.tabs.iter().find(|t| t.read(cx).path == path).cloned() else { return };
                let target = this.library_target(&path, found, cx);
                let at = view.read(cx).state.read(cx).cursor_position();
                let focused = view.read(cx).state.read(cx).focus_handle(cx).is_focused(window);
                let mode = match this.active() == Some(&view) {
                    true if focused => OpenMode::Focus,
                    true => OpenMode::KeepTreeFocus,
                    false => OpenMode::Behind,
                };
                this.open_in(target, Some(Pos::new(at.line, at.character)), gid, mode, window, cx);
                this.close_everywhere(&view, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// The path to open for what the Java server answered for `path`. The file a server keeps for a class of
    /// an archive is read-only.
    fn library_target(
        &mut self,
        path: &Path,
        found: ops::lsp::LibrarySourceDocument,
        cx: &mut Context<Self>,
    ) -> PathBuf {
        if let Some(version) = found.other_java.filter(|_| !std::mem::replace(&mut self.other_java_said, true)) {
            let title =
                crate::app::locale::message("JDK classes open from Java {version}", "version", &version.to_string());
            let hint = crate::app::locale::text(
                "The Java language server uses another JDK than this library. Choose the project JDK in Project Structure.",
            );
            self.overlay.update(cx, |o, cx| o.notify(Level::Info, format!("{title}. {hint}"), cx));
        }
        let target = PathBuf::from(found.uri);
        if ide_vfs::is_archive_path(path) && !ide_core::is_virtual_uri(&target.to_string_lossy()) {
            self.library_files.insert(target.clone());
        }
        target
    }

    /// One open of a session restore is over: the caret comes back, and with the last one the layout is final.
    fn restored_one(&mut self, path: &Path, view: Option<&Entity<DocView>>, cx: &mut Context<Self>) {
        if let (Some(view), Some(state)) = (view, self.restoring.views.get(path).copied()) {
            view.update(cx, |v, cx| v.set_view_state(state, cx));
        }
        self.restoring.open = self.restoring.open.saturating_sub(1);
        if self.restoring.open > 0 {
            return;
        }
        let focus = self.restoring.focus.take();
        self.restoring = Restoring::default();
        for id in self.groups.iter().filter(|g| g.is_empty()).map(|g| g.id).collect::<Vec<_>>() {
            self.drop_group(id);
        }
        if let Some(id) = focus.filter(|id| self.at(*id).is_some()) {
            self.focus_group(id, cx);
        }
        self.changed(cx);
    }

    /// A session restore has opens in flight.
    pub fn restoring(&self) -> bool {
        self.restoring.open > 0
    }

    /// Opens `found.entry.path` and puts the recovered text into its tab.
    pub fn open_recovered(&mut self, found: Found, window: &mut Window, cx: &mut Context<Self>) {
        let path = found.entry.path.clone();
        self.recovered.insert(path.clone(), found);
        self.open(path, None, window, cx);
    }

    fn apply_recovered(&mut self, view: &Entity<DocView>, window: &mut Window, cx: &mut Context<Self>) {
        let path = view.read(cx).path.clone();
        if let Some(found) = self.recovered.remove(&path) {
            view.update(cx, |v, cx| v.restore(found.entry.text, found.entry.base, window, cx));
        }
    }
}
