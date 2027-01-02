//! Saving and closing tabs.

use super::*;

impl EditorArea {
    /// Saves every unsaved notebook and file, then runs `then`; nothing runs when a save fails.
    pub fn save_everything_then(
        &mut self,
        then: impl FnOnce(&mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saves: Vec<_> =
            self.dirty_notebooks(cx).into_iter().map(|n| n.update(cx, |n, cx| n.save_task(window, cx))).collect();
        cx.spawn_in(window, async move |this, cx| {
            let mut ok = true;
            for save in saves {
                ok &= save.await;
            }
            if ok {
                this.update_in(cx, |a, window, cx| match a.to_save(cx).is_empty() {
                    true => window.defer(cx, then),
                    false => a.save_all_then(then, cx),
                })
                .ok();
            }
        })
        .detach();
    }

    pub fn save_active(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.active().or(self.active_tab()).cloned() {
            view.update(cx, |v, cx| v.save(cx));
        }
    }

    /// The automatic saves (leaving the window, starting a debug session): [`Self::to_save`].
    pub fn save_all(&mut self, cx: &mut Context<Self>) {
        for view in self.to_save(cx) {
            view.update(cx, |v, cx| v.autosave(cx));
        }
    }

    /// Saves these files alone, as an automatic save; `false` when one was not written.
    pub fn save_files(&mut self, paths: &HashSet<PathBuf>, cx: &mut Context<Self>) -> Task<bool> {
        let views = self.to_save(cx).into_iter().filter(|v| paths.contains(&v.read(cx).path));
        let mut saves = Vec::new();
        for view in views.collect::<Vec<_>>() {
            let (done, saved) = futures::channel::oneshot::channel();
            let mut done = Some(done);
            let events = cx.subscribe(&view, move |_, view, event: &DocEvent, cx| {
                let written = match event {
                    DocEvent::Saved => !view.read(cx).is_dirty(),
                    DocEvent::SaveFailed(_) | DocEvent::SaveRefused => false,
                    _ => return,
                };
                if let Some(done) = done.take() {
                    done.send(written).ok();
                }
            });
            saves.push((saved, events));
            view.update(cx, |v, cx| v.autosave(cx));
        }
        cx.spawn(async move |_, _| {
            let mut ok = true;
            for (saved, _events) in saves {
                ok &= saved.await.unwrap_or(false);
            }
            ok
        })
    }

    pub fn close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.diff_tab().is_some_and(|(_, front)| front) {
            return self.close_diff_asking(self.focus, window, cx);
        }
        if let Some(key) = self.front_extra() {
            return self.close_extra_asking(&key, window, cx);
        }
        if let Some(view) = self.active_tab().cloned() {
            self.close(&view, window, cx);
        }
    }

    /// Closes the other tabs of the group that holds `keep`.
    pub fn close_others(&mut self, keep: &Entity<DocView>, window: &mut Window, cx: &mut Context<Self>) {
        let gid = self.holder(keep, self.focus);
        let Some(i) = self.at(gid) else { return };
        for view in self.groups[i].tabs.clone() {
            if view != *keep {
                self.close_in(&view, Some(gid), window, cx);
            }
        }
    }

    /// Closes a tab in its group; a document that no other group shows is closed, and asks first when it has unsaved work.
    pub fn close(&mut self, view: &Entity<DocView>, window: &mut Window, cx: &mut Context<Self>) {
        let view = &self.tab_of(view, cx);
        let gid = self.holder(view, self.focus);
        self.close_in(view, Some(gid), window, cx);
    }

    /// Closes the document in every group that shows it.
    pub fn close_everywhere(&mut self, view: &Entity<DocView>, window: &mut Window, cx: &mut Context<Self>) {
        let view = &self.tab_of(view, cx);
        self.close_in(view, None, window, cx);
    }

    pub(super) fn close_in(
        &mut self,
        view: &Entity<DocView>,
        gid: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(gid) = gid
            && self.groups.iter().any(|g| g.id != gid && g.tabs.contains(view))
        {
            self.detach(view, gid);
            if let Some(next) = self.active().cloned() {
                next.update(cx, |v, cx| v.request_focus(cx));
            }
            return self.changed(cx);
        }
        if !view.read(cx).is_dirty() {
            return self.remove(view, window, cx);
        }
        view.update(cx, |v, cx| v.drop_idle_save(cx));
        // A diff viewer that shows the document stays in front: the prompt names the file.
        if let Some(gi) = self.groups.iter().position(|g| g.tabs.contains(view)).filter(|_| !self.claimed(view)) {
            let (id, at) = (self.groups[gi].id, self.groups[gi].tabs.iter().position(|t| t == view).unwrap_or(0));
            self.focus = id;
            self.activate(at, cx);
        }
        let (area, save_view, drop_view) = (cx.entity(), view.clone(), view.clone());
        let area2 = area.clone();
        let prompt = Prompt {
            title: crate::app::locale::message("Save changes to {file}?", "file", &view.read(cx).name()),
            body: "Your changes will be lost if you do not save them.".into(),
            input: None,
            choices: vec![
                Choice::new("Save", move |_, _, cx| {
                    area.update(cx, |a, cx| {
                        a.close_when_clean.push(save_view.clone());
                        save_view.update(cx, |v, cx| v.save(cx));
                    })
                })
                .primary(),
                Choice::new("Don't Save", move |_, window, cx| {
                    area2.update(cx, |a, cx| {
                        if a.claimed(&drop_view) {
                            drop_view.update(cx, |v, cx| v.reload_from_disk(cx));
                        }
                        a.remove(&drop_view, window, cx)
                    })
                })
                .danger(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Takes `view` out of group `gid` only; an emptied group goes away unless it is the last.
    pub(super) fn detach(&mut self, view: &Entity<DocView>, gid: usize) {
        let Some(gi) = self.at(gid) else { return };
        let g = &mut self.groups[gi];
        let Some(t) = g.tabs.iter().position(|x| x == view) else { return };
        g.tabs.remove(t);
        g.active = g.active.saturating_sub(usize::from(t <= g.active && g.active > 0));
        if g.is_empty() {
            self.drop_group(gid);
        }
    }

    /// Removes group `id` from the layout; the keyboard goes to its neighbour. The last group stays.
    pub(super) fn drop_group(&mut self, id: usize) {
        let Some(i) = self.at(id).filter(|_| self.groups.len() > 1) else { return };
        let before = self.layout.leaves().iter().position(|l| *l == id).unwrap_or(0);
        self.groups.remove(i);
        self.layout = self.layout.clone().remove(id).unwrap_or(Node::Leaf(self.groups[0].id));
        if self.focus == id {
            let leaves = self.layout.leaves();
            self.focus = leaves[before.saturating_sub(1).min(leaves.len() - 1)];
        }
        if self.groups.len() == 1 {
            self.maximized = false;
        }
    }

    fn claimed(&self, view: &Entity<DocView>) -> bool {
        self.claims.iter().any(|(t, token)| t == view && token.strong_count() > 0)
    }

    /// Drops the document and its backend document from every group, whatever it holds. A document a diff viewer
    /// still shows only leaves the groups: the host keeps it open for the viewer, which lets go of it later.
    pub fn remove(&mut self, view: &Entity<DocView>, _: &mut Window, cx: &mut Context<Self>) {
        if self.claimed(view) {
            for id in self.groups.iter().map(|g| g.id).collect::<Vec<_>>() {
                self.detach(view, id);
            }
            self.close_when_clean.retain(|v| v != view);
            if !self.diff_opened.contains(view) {
                self.diff_opened.push(view.clone());
            }
            return self.changed(cx);
        }
        self.remove_tab(view, cx);
    }

    pub(super) fn remove_tab(&mut self, view: &Entity<DocView>, cx: &mut Context<Self>) {
        let Some(i) = self.tabs.iter().position(|t| t == view) else { return };
        let of_file = self.views_of(view.read(cx).doc, &view.read(cx).path, cx);
        self.file_move_undo |= of_file.iter().any(|v| v.read(cx).file_move_undo_asked());
        let gone = self.tabs.remove(i);
        gone.update(cx, |v, _| v.recovery_discard());
        let doc = gone.read(cx).doc;
        let place = gone.read(cx).view_state(cx);
        self.left_at.insert(gone.read(cx).path.clone(), place);
        self.pinned.remove(&gone.entity_id());
        self.preview = self.preview.filter(|id| *id != gone.entity_id());
        if gone.read(cx).backend.exists(&gone.read(cx).path) {
            self.closed.push(gone.read(cx).path.clone());
        }
        self.closed.drain(..self.closed.len().saturating_sub(20));
        self.close_when_clean.retain(|v| v != view);
        for id in self.groups.iter().map(|g| g.id).collect::<Vec<_>>() {
            self.detach(view, id);
        }
        self.docs.push(DocOp::Close(doc));
        self.changed(cx);
    }

    pub fn forget_under(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        for view in self.tabs.clone() {
            if view.read(cx).path.starts_with(path) && !view.read(cx).is_dirty() {
                self.remove(&view, window, cx);
            }
        }
    }

    /// Closes the tabs for a project switch; one typed in since the check keeps its text.
    pub fn close_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for view in self.tabs.clone() {
            if !view.read(cx).is_dirty() {
                self.remove(&view, window, cx);
            }
        }
    }

    /// Saves [`Self::to_save`], then runs `then`, which does not run when a save fails; callers run it at once when
    /// there is nothing to save.
    pub fn save_all_then(&mut self, then: impl FnOnce(&mut Window, &mut App) + 'static, cx: &mut Context<Self>) {
        self.when_clean = Some(Box::new(then));
        self.save_all(cx);
    }
}
