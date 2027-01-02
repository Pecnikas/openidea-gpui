//! Splits: moving tabs between groups, and the layout a session keeps.

use super::*;

impl EditorArea {
    pub fn group_ids(&self) -> Vec<usize> {
        self.layout.leaves()
    }

    /// Moves the tab at `index` of group `from` into group `to` at slot `at` (in the slots before the move);
    /// within a group it is a reorder. Pinned tabs stay in front of the others.
    pub fn move_tab(&mut self, from: usize, index: usize, to: usize, at: usize, cx: &mut Context<Self>) {
        let (Some(fi), Some(ti)) = (self.at(from), self.at(to)) else { return };
        let Some(view) = self.groups[fi].tabs.get(index).cloned() else { return };
        let pins = self.groups[ti].tabs.iter().filter(|t| self.pinned.contains(&t.entity_id())).count();
        let pinned = self.pinned.contains(&view.entity_id());
        let g = &mut self.groups[ti];
        let active = g.tabs.get(g.active).cloned().filter(|a| *a != view).unwrap_or_else(|| view.clone());
        let mut at = at.min(g.tabs.len());
        let mut removed = false;
        if from == to {
            at -= usize::from(index < at);
            g.tabs.remove(index);
            removed = true;
        } else if let Some(i) = g.tabs.iter().position(|t| *t == view) {
            g.tabs.remove(i);
            at -= usize::from(i < at);
            removed = true;
        }
        let pins = pins - usize::from(pinned && removed);
        let at = if pinned { at.min(pins) } else { at.max(pins) }.min(g.tabs.len());
        g.tabs.insert(at, view.clone());
        g.active = g.tabs.iter().position(|t| *t == active).unwrap_or(0);
        if from != to {
            self.detach(&view, from);
        }
        self.focus_tab(to, &view, cx);
        self.changed(cx);
    }

    pub(super) fn drop_tab(&mut self, d: &DraggedDocTab, to: usize, at: usize, cx: &mut Context<Self>) {
        if let Some(i) = self.at(d.from).and_then(|g| self.groups[g].tabs.iter().position(|t| *t == d.view)) {
            self.move_tab(d.from, i, to, at, cx);
        }
    }

    pub(super) fn drop_split(
        &mut self,
        d: &DraggedDocTab,
        anchor: usize,
        dir: Dir,
        before: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(i) = self.at(d.from).and_then(|g| self.groups[g].tabs.iter().position(|t| *t == d.view)) {
            self.split_tab(d.from, i, anchor, dir, before, cx);
        }
    }

    /// Moves the tab at `index` of group `from` into a new group on the `before` or after side of group `anchor`.
    pub fn split_tab(
        &mut self,
        from: usize,
        index: usize,
        anchor: usize,
        dir: Dir,
        before: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(tabs) = self.at(from).map(|i| &self.groups[i].tabs) else { return };
        let (Some(view), alone) = (tabs.get(index).cloned(), tabs.len() < 2) else { return };
        let id = self.next_group;
        if (from == anchor && alone) || !self.layout.split_side(anchor, dir, id, before) {
            return;
        }
        self.next_group += 1;
        let mut group = Group::new(id);
        group.tabs.push(view.clone());
        self.groups.push(group);
        self.detach(&view, from);
        self.maximized = false;
        self.focus_tab(id, &view, cx);
        self.changed(cx);
    }

    pub fn group_count(&self) -> usize {
        self.groups.len()
    }

    /// Split Right / Down: a new group next to the active one shows the active tab; `move_tab` takes it out of the old group.
    pub fn split(&mut self, dir: Dir, move_tab: bool, cx: &mut Context<Self>) {
        let Some(view) = self.active_tab().cloned() else { return };
        let (from, id) = (self.focus, self.next_group);
        if !self.layout.split(from, dir, id) {
            return;
        }
        self.next_group += 1;
        let mut group = Group::new(id);
        group.tabs.push(view.clone());
        self.groups.push(group);
        self.focus = id;
        if move_tab {
            self.detach(&view, from);
        }
        self.maximized = false;
        view.update(cx, |v, cx| v.request_focus(cx));
        self.changed(cx);
    }

    /// Folds group `id` into its neighbour: its tabs move over (a document the neighbour has stays single).
    pub fn unsplit(&mut self, id: usize, cx: &mut Context<Self>) {
        let leaves = self.layout.leaves();
        let Some(at) = leaves.iter().position(|l| *l == id).filter(|_| leaves.len() > 1) else { return };
        let into = leaves[if at > 0 { at - 1 } else { 1 }];
        let (Some(from), Some(to)) = (self.at(id), self.at(into)) else { return };
        for view in std::mem::take(&mut self.groups[from].tabs) {
            if !self.groups[to].tabs.contains(&view) {
                self.groups[to].tabs.push(view);
            }
        }
        let extras = std::mem::take(&mut self.groups[from].extras);
        self.groups[to].extras.extend(extras);
        self.drop_group(id);
        self.focus_group(into, cx);
        self.changed(cx);
    }

    pub fn unsplit_all(&mut self, cx: &mut Context<Self>) {
        for id in self.layout.leaves().into_iter().skip(1).rev() {
            self.unsplit(id, cx);
        }
    }

    pub fn flip_split(&mut self, cx: &mut Context<Self>) {
        if self.layout.flip(self.focus) {
            self.changed(cx);
        }
    }

    pub fn toggle_maximized(&mut self, cx: &mut Context<Self>) {
        if self.groups.len() > 1 {
            self.maximized = !self.maximized;
            self.changed(cx);
        }
    }

    pub fn maximized(&self) -> bool {
        self.maximized
    }

    /// What a restart needs to put the tabs back; `None` when nothing is open.
    pub fn snapshot(&self, cx: &App) -> Option<crate::app::session::Session> {
        use crate::app::session::{Layout, Session, View};
        fn walk(a: &EditorArea, node: &Node, cx: &App) -> Option<Layout> {
            match node {
                Node::Leaf(id) => {
                    let g = &a.groups[a.at(*id)?];
                    let tabs: Vec<String> = g.tabs.iter().map(|t| t.read(cx).path.display().to_string()).collect();
                    (!tabs.is_empty()).then(|| Layout::Pane { active: g.active.min(tabs.len() - 1), tabs })
                }
                Node::Split(dir, kids) => {
                    let mut kids: Vec<Layout> = kids.iter().filter_map(|k| walk(a, k, cx)).collect();
                    match kids.len() {
                        0 => None,
                        1 => kids.pop(),
                        _ => Some(Layout::Split {
                            dir: if *dir == Dir::Row { "row" } else { "column" }.into(),
                            children: kids,
                        }),
                    }
                }
            }
        }
        let layout = walk(self, &self.layout, cx)?;
        let filled: Vec<usize> = self
            .layout
            .leaves()
            .into_iter()
            .filter(|id| self.at(*id).is_some_and(|i| !self.groups[i].tabs.is_empty()))
            .collect();
        let files = self
            .tabs
            .iter()
            .map(|t| {
                let v = t.read(cx);
                (v.path.display().to_string(), v.view_state(cx))
            })
            .collect::<std::collections::BTreeMap<String, View>>();
        Some(Session {
            version: 1,
            layout,
            active_pane: filled.iter().position(|id| *id == self.focus).unwrap_or(0),
            files,
            tools: None,
        })
    }

    /// Rebuilds the groups of a saved session and opens their files. Does nothing while documents are open.
    pub fn restore(&mut self, session: &crate::app::session::Session, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.is_empty() {
            self.restore_layout(session, false, window, cx);
        }
    }

    /// Restores file tabs while keeping the original entities of unsaved documents, including
    /// deleted files. Extra tabs (notebooks, consoles, etc.) are outside the file layout.
    pub fn switch_context(
        &mut self,
        session: &crate::app::session::Session,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.restoring() {
            self.restore_layout(session, true, window, cx);
        }
    }

    fn restore_layout(
        &mut self,
        session: &crate::app::session::Session,
        switching: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::app::session::Layout;
        use std::collections::HashSet;
        fn build(
            l: &Layout,
            next: &mut usize,
            groups: &mut Vec<Group>,
            jobs: &mut Vec<(usize, PathBuf)>,
            r: &mut Restoring,
            dirty: &HashSet<PathBuf>,
            backend: &Backend,
        ) -> Option<Node> {
            match l {
                Layout::Pane { tabs, active } => {
                    let paths: Vec<PathBuf> =
                        tabs.iter().map(PathBuf::from).filter(|p| dirty.contains(p) || backend.is_file(p)).collect();
                    if paths.is_empty() {
                        return None;
                    }
                    let id = *next;
                    *next += 1;
                    groups.push(Group::new(id));
                    if let Some(p) = tabs.get(*active).map(PathBuf::from).filter(|p| paths.contains(p)) {
                        r.active.insert(id, p);
                    }
                    jobs.extend(paths.iter().map(|p| (id, p.clone())));
                    r.order.insert(id, paths);
                    Some(Node::Leaf(id))
                }
                Layout::Split { dir, children } => {
                    let mut kids: Vec<Node> =
                        children.iter().filter_map(|c| build(c, next, groups, jobs, r, dirty, backend)).collect();
                    match kids.len() {
                        0 => None,
                        1 => kids.pop(),
                        _ => Some(Node::Split(if dir == "row" { Dir::Row } else { Dir::Column }, kids)),
                    }
                }
            }
        }
        let (mut next, mut groups, mut jobs, mut restoring) =
            (self.next_group, Vec::new(), Vec::new(), Restoring::default());
        let dirty = self.dirty(cx).iter().map(|t| t.read(cx).path.clone()).collect();
        let layout = match build(
            &session.layout,
            &mut next,
            &mut groups,
            &mut jobs,
            &mut restoring,
            &dirty,
            &self.services.backend,
        ) {
            Some(layout) => layout,
            None if switching && session.files.is_empty() => {
                groups.push(Group::new(next));
                next += 1;
                Node::Leaf(next - 1)
            }
            None => return,
        };
        let leaves = layout.leaves();
        let focus = leaves[session.active_pane.min(leaves.len() - 1)];
        restoring.views = session.files.iter().map(|(p, v)| (PathBuf::from(p), *v)).collect();
        restoring.open = jobs.len();
        if switching {
            self.preview = None;
            self.want_preview = None;
            self.wanted = None;
            let keep: HashSet<_> = jobs.iter().map(|(_, path)| path.clone()).collect();
            let first = &mut groups[0];
            for group in &mut self.groups {
                first.extras.append(&mut group.extras);
            }
            for view in self.tabs.clone() {
                let path = &view.read(cx).path;
                if keep.contains(path) {
                    continue;
                }
                if dirty.contains(path) {
                    first.tabs.push(view);
                } else {
                    self.remove(&view, window, cx);
                }
            }
        }
        if !jobs.is_empty() {
            restoring.focus = Some(focus);
        }
        (self.groups, self.layout, self.focus, self.next_group, self.restoring) =
            (groups, layout, focus, next, restoring);
        self.maximized = false;
        for (id, path) in jobs {
            self.open_in(path, None, id, OpenMode::Restore, window, cx);
        }
        self.changed(cx);
    }
}
