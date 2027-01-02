//! Tabs that are not documents: diffs, and the pages tool windows and plugins open.

use super::*;

impl EditorArea {
    /// The diff viewer `tab` shows `doc` in an editor of its own (or none any more).
    pub fn set_diff_doc(&mut self, tab: &Entity<DiffTab>, doc: Option<Entity<DocView>>, cx: &mut Context<Self>) {
        if let Some(g) = self.groups.iter_mut().find(|g| g.diff.as_ref() == Some(tab)) {
            g.diff_doc = doc;
            cx.notify();
        }
    }

    /// The diffs open in the groups.
    pub fn diffs(&self) -> impl Iterator<Item = &Entity<DiffTab>> {
        self.groups.iter().filter_map(|g| g.diff.as_ref())
    }

    /// The diff of the focused group, which the next one replaces.
    pub fn shown_diff(&self) -> Option<&Entity<DiffTab>> {
        self.cur().diff.as_ref()
    }

    /// Shows `tab` as the diff tab of the focused group, in place of the one it had. One with a comment that was written
    /// and not posted stays, as a tab of its own.
    pub fn open_diff(&mut self, tab: Entity<DiffTab>, cx: &mut Context<Self>) {
        let old = self.cur().diff.clone().filter(|old| *old != tab && old.read(cx).has_unsent_comment(cx));
        let g = self.cur_mut();
        if let Some(old) = old {
            g.extras.push(ExtraTab {
                key: format!("diff-with-comment:{}", old.entity_id()),
                title: old.read(cx).tab_name().into(),
                icon: "diff",
                view: old.into(),
                mark: None,
            });
        }
        (g.diff, g.diff_front, g.diff_doc) = (Some(tab), true, None);
        g.extra_front = None;
        self.changed(cx);
    }

    /// Shows the tab `key` in the focused group, adding `make()` as a new tab when no group has it.
    pub fn open_extra(
        &mut self,
        key: &str,
        title: impl Into<SharedString>,
        icon: &'static str,
        make: impl FnOnce(&mut Context<Self>) -> AnyView,
        cx: &mut Context<Self>,
    ) -> AnyView {
        if let Some((gi, i)) = self.find_extra(key) {
            let g = &mut self.groups[gi];
            (g.extra_front, g.diff_front) = (Some(i), false);
            g.extras[i].title = title.into();
            let view = g.extras[i].view.clone();
            self.focus = g.id;
            self.changed(cx);
            return view;
        }
        let view = make(cx);
        let g = self.cur_mut();
        g.extras.push(ExtraTab { key: key.to_owned(), title: title.into(), icon, view: view.clone(), mark: None });
        (g.extra_front, g.diff_front) = (Some(g.extras.len() - 1), false);
        self.changed(cx);
        view
    }

    /// As [`Self::open_extra`], in the group beside the active one, which keeps the keyboard; a lone group gets a
    /// neighbour on its right.
    pub fn open_extra_beside(
        &mut self,
        key: &str,
        title: impl Into<SharedString>,
        icon: &'static str,
        make: impl FnOnce(&mut Context<Self>) -> AnyView,
        cx: &mut Context<Self>,
    ) {
        if let Some((gi, i)) = self.find_extra(key) {
            let g = &mut self.groups[gi];
            (g.extra_front, g.diff_front) = (Some(i), false);
            return self.changed(cx);
        }
        let target = self.beside();
        let Some(gi) = self.at(target) else { return };
        let view = make(cx);
        let g = &mut self.groups[gi];
        g.extras.push(ExtraTab { key: key.to_owned(), title: title.into(), icon, view, mark: None });
        (g.extra_front, g.diff_front) = (Some(g.extras.len() - 1), false);
        self.maximized = false;
        self.changed(cx);
    }

    pub(super) fn find_extra(&self, key: &str) -> Option<(usize, usize)> {
        self.groups.iter().enumerate().find_map(|(gi, g)| g.extras.iter().position(|e| e.key == key).map(|i| (gi, i)))
    }

    pub fn set_extra_title(&mut self, key: &str, title: impl Into<SharedString>, cx: &mut Context<Self>) {
        if let Some((gi, i)) = self.find_extra(key) {
            self.groups[gi].extras[i].title = title.into();
            cx.notify();
        }
    }

    /// Sets or clears the status dot of the tab `key`.
    pub fn set_extra_mark(&mut self, key: &str, mark: Option<(TabMark, SharedString)>, cx: &mut Context<Self>) {
        if let Some((gi, i)) = self.find_extra(key)
            && self.groups[gi].extras[i].mark != mark
        {
            self.groups[gi].extras[i].mark = mark;
            cx.notify();
        }
    }

    /// The view of the tab `key`, wherever it is open.
    pub fn extra(&self, key: &str) -> Option<AnyView> {
        self.find_extra(key).map(|(gi, i)| self.groups[gi].extras[i].view.clone())
    }

    /// The keys of the open tabs that are not files, groups in creation order.
    pub fn extra_keys(&self) -> Vec<String> {
        self.groups.iter().flat_map(|g| g.extras.iter().map(|e| e.key.clone())).collect()
    }

    /// The key of the tab in front of the focused group, when it is not a file.
    pub fn front_extra(&self) -> Option<String> {
        let g = self.cur();
        g.extra_front.and_then(|i| g.extras.get(i)).map(|e| e.key.clone())
    }

    /// Closes an extra tab; a notebook with unsaved edits asks Save / Don't Save / Cancel first.
    pub fn close_extra_asking(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let diff = self.extra(key).and_then(|v| v.downcast::<DiffTab>().ok());
        if diff.is_some_and(|d| d.read(cx).has_unsent_comment(cx)) {
            let key = key.to_owned();
            return self.ask_to_discard(move |a, cx| a.close_extra(&key, cx), window, cx);
        }
        let notebook = self.extra(key).and_then(|v| v.downcast::<crate::lang::py::notebook::NotebookView>().ok());
        let Some(notebook) = notebook.filter(|n| n.read(cx).is_dirty(cx)) else { return self.close_extra(key, cx) };
        let (area, area2, key, key2) = (cx.entity(), cx.entity(), key.to_owned(), key.to_owned());
        let prompt = Prompt {
            title: crate::app::locale::message(
                "Save changes to {file}?",
                "file",
                &notebook.read(cx).path.file_name().unwrap_or_default().to_string_lossy(),
            ),
            body: "Your changes will be lost if you do not save them.".into(),
            input: None,
            choices: vec![
                Choice::new("Save", move |_, window, cx| {
                    let saved = notebook.update(cx, |n, cx| n.save_task(window, cx));
                    area.update(cx, |_, cx| {
                        cx.spawn(async move |this, cx| {
                            if saved.await {
                                this.update(cx, |a, cx| a.close_extra(&key, cx)).ok();
                            }
                        })
                        .detach()
                    })
                })
                .primary(),
                Choice::new("Don't Save", move |_, _, cx| area2.update(cx, |a, cx| a.close_extra(&key2, cx))).danger(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub fn close_extra(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some((gi, i)) = self.find_extra(key) else { return };
        let g = &mut self.groups[gi];
        g.extras.remove(i);
        g.extra_front = match g.extra_front {
            Some(f) if f == i => None,
            Some(f) if f > i => Some(f - 1),
            other => other,
        };
        if g.is_empty() {
            let id = g.id;
            self.drop_group(id);
        }
        self.changed(cx);
    }

    /// Whether tab `i` of group `gi` is the one on screen: a diff tab in front hides the active file tab.
    pub(super) fn shows(&self, gi: usize, i: usize) -> bool {
        self.groups[gi].active == i && !self.groups[gi].diff_front && self.groups[gi].extra_front.is_none()
    }

    pub fn tab_is_shown(&self, i: usize) -> bool {
        self.at(self.focus).is_some_and(|gi| self.shows(gi, i))
    }

    /// The diff tab of the focused group and whether it is the shown one.
    pub fn diff_tab(&self) -> Option<(Entity<DiffTab>, bool)> {
        self.groups.get(self.at(self.focus)?).and_then(|g| Some((g.diff.clone()?, g.diff_front)))
    }

    /// The line and the column (from 1) of the caret in the diff in front.
    pub fn diff_caret(&self, cx: &App) -> Option<(usize, usize)> {
        let g = self.cur();
        g.diff.as_ref().filter(|_| g.diff_front && g.extra_front.is_none())?.read(cx).caret(cx)
    }

    /// The files whose uncommitted changes a diff tab shows, in any group.
    pub fn local_diffs(&self, cx: &App) -> Vec<PathBuf> {
        self.groups
            .iter()
            .filter_map(|g| g.diff.as_ref()?.read(cx).local_change().map(std::path::Path::to_path_buf))
            .collect()
    }

    /// Closes the diff tabs that show the uncommitted changes of `path`.
    pub fn close_local_diffs(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        let shows = |g: &&Group| g.diff.as_ref().is_some_and(|d| d.read(cx).local_change() == Some(path));
        let groups: Vec<usize> = self.groups.iter().filter(shows).map(|g| g.id).collect();
        for id in groups {
            self.close_diff(id, cx);
        }
    }

    /// Asks before a comment that was written and not posted goes with its diff.
    fn ask_to_discard(
        &mut self,
        close: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let area = cx.entity();
        let prompt = Prompt {
            title: crate::app::locale::text("Discard the comment?").into(),
            body: "The text you wrote was not posted.".into(),
            input: None,
            choices: vec![
                Choice::new("Discard", move |_, _, cx| area.update(cx, |a, cx| close(a, cx))).danger(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Closes the diff of a group; one with a comment that was not posted asks first.
    pub fn close_diff_asking(&mut self, gid: usize, window: &mut Window, cx: &mut Context<Self>) {
        let diff = self.at(gid).and_then(|gi| self.groups[gi].diff.as_ref());
        if diff.is_some_and(|d| d.read(cx).has_unsent_comment(cx)) {
            return self.ask_to_discard(move |a, cx| a.close_diff(gid, cx), window, cx);
        }
        self.close_diff(gid, cx);
    }

    pub fn close_diff(&mut self, gid: usize, cx: &mut Context<Self>) {
        if let Some(gi) = self.at(gid) {
            (self.groups[gi].diff, self.groups[gi].diff_front, self.groups[gi].diff_doc) = (None, false, None);
            if self.groups[gi].is_empty() {
                self.drop_group(gid);
            }
            self.changed(cx);
        }
    }

    /// Closes the diffs of the local changes of `paths`, which a commit left without any.
    pub fn close_committed_diffs(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        let done = |g: &&Group| {
            g.diff.as_ref().is_some_and(|d| {
                let d = d.read(cx);
                d.shows_local_changes() && paths.contains(&d.path)
            })
        };
        let groups: Vec<usize> = self.groups.iter().filter(done).map(|g| g.id).collect();
        for id in groups {
            self.close_diff(id, cx);
        }
    }

    /// A second view of the document of `tab` for a diff viewer; `None` when the document moved on meanwhile.
    pub fn diff_sibling(
        &mut self,
        tab: Entity<DocView>,
        claim: &std::rc::Rc<()>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Option<Entity<DocView>>> {
        let doc = tab.read(cx).doc;
        let claim = std::rc::Rc::downgrade(claim);
        let task =
            self.services.backend.call(cx, move |host, w| async move { ops::doc::doc_snapshot(&host, &w, doc).await });
        cx.spawn_in(window, async move |this, cx| {
            let info = task.await.ok()?;
            this.update_in(cx, |this, window, cx| {
                if info.version != tab.read(cx).sync_version() {
                    return None;
                }
                let (overlay, services) = (this.overlay.clone(), this.services.clone());
                let view = cx.new(|cx| DocView::new_sibling(info, &tab, overlay, services, window, cx));
                view.update(cx, |v, _| v.root = this.root.clone());
                cx.subscribe_in(&view, window, Self::on_doc_event).detach();
                tab.update(cx, |t, cx| t.watch_sibling(&view, cx));
                this.diff_views.push((view.clone(), claim));
                Some(view)
            })
            .ok()
            .flatten()
        })
    }

    /// Lets go of the tabs only a closed diff viewer opened, unless they hold unsaved text. The second views of a
    /// closed viewer stay until what was typed in them has reached the host.
    pub(super) fn sweep_diff_tabs(&mut self, cx: &mut Context<Self>) {
        self.claims.retain(|(_, token)| token.strong_count() > 0);
        self.diff_views.retain(|(v, token)| token.strong_count() > 0 || v.read(cx).sending());
        let ready: Vec<_> = self
            .diff_opened
            .iter()
            .filter(|tab| {
                let doc = tab.read(cx).doc;
                !self.claims.iter().any(|(t, _)| t == *tab)
                    && !self.inspecting.contains(&tab.read(cx).path)
                    && !self.diff_views.iter().any(|(v, _)| v.read(cx).doc == doc)
            })
            .cloned()
            .collect();
        for tab in ready {
            self.diff_opened.retain(|t| *t != tab);
            if !tab.read(cx).is_dirty() {
                self.remove_tab(&tab, cx);
            } else if !self.groups.iter().any(|g| g.tabs.contains(&tab)) {
                self.cur_mut().tabs.push(tab);
            }
        }
    }
}
