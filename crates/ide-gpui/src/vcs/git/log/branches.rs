//! The pane with the branches, remotes, tags and repositories on the left of the log.

use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BRow {
    Head,
    Section { key: String, name: &'static str },
    Folder { key: String, name: String, depth: usize },
    Branch { index: usize, name: String, depth: usize },
}

/// The rows of the branches pane: HEAD, then Local and Remote, each grouped into folders by the `/` in the names
/// when `group` is on.
pub fn branch_rows(branches: &[Branch], collapsed: &HashSet<String>, group: bool) -> Vec<BRow> {
    let mut rows = vec![BRow::Head];
    for (remote, key, name) in [(false, "local", "Local"), (true, "remote", "Remote")] {
        let mut own: Vec<(usize, &Branch)> = branches.iter().enumerate().filter(|(_, b)| b.remote == remote).collect();
        if own.is_empty() {
            continue;
        }
        own.sort_by(|a, b| a.1.name.cmp(&b.1.name));
        rows.push(BRow::Section { key: key.into(), name });
        let mut open: Vec<&str> = Vec::new();
        for (index, b) in own {
            let parts: Vec<&str> = if group { b.name.split('/').collect() } else { vec![&b.name] };
            let folders = &parts[..parts.len() - 1];
            let common = open.iter().zip(folders).take_while(|(a, b)| a == b).count();
            open.truncate(common);
            for (i, f) in folders.iter().enumerate().skip(common) {
                open.push(f);
                rows.push(BRow::Folder {
                    key: format!("{key}/{}", folders[..=i].join("/")),
                    name: (*f).into(),
                    depth: i + 1,
                });
            }
            rows.push(BRow::Branch { index, name: parts[parts.len() - 1].into(), depth: folders.len() + 1 });
        }
    }
    let mut hidden_below: Option<usize> = None;
    rows.into_iter()
        .filter(|row| {
            let (depth, key) = match row {
                BRow::Head => return true,
                BRow::Section { key, .. } => (0, Some(key)),
                BRow::Folder { key, depth, .. } => (*depth, Some(key)),
                BRow::Branch { depth, .. } => (*depth, None),
            };
            if hidden_below.is_some_and(|d| depth > d) {
                return false;
            }
            hidden_below = key.filter(|k| collapsed.contains(*k)).map(|_| depth);
            true
        })
        .collect()
}

impl LogPanel {
    pub(super) fn branches(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let (active, version) = {
            let git = self.git.read(cx);
            (git.filter.branches(), git.branches_version)
        };
        let stale = self.pane.as_ref().is_none_or(|c| {
            c.version != version || c.collapsed != self.collapsed || c.group != self.view.group_by_directory
        });
        if stale {
            let list = self.git.read(cx).branches.clone();
            let rows = branch_rows(&list, &self.collapsed, self.view.group_by_directory);
            self.pane = Some(PaneCache {
                version,
                collapsed: self.collapsed.clone(),
                group: self.view.group_by_directory,
                list: Rc::new(list),
                rows: Rc::new(rows),
            });
        }
        let cache = self.pane.as_ref().expect("the pane cache was just filled");
        let (list, rows) = (cache.list.clone(), cache.rows.clone());
        let count = rows.len();
        let rows_list = uniform_list(
            "git-bpane",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range.map(|n| this.branch_row(n, &rows[n], &list, &active, p, cx)).collect()
            }),
        )
        .flex_1()
        .min_h_0();
        let (fetching, git) = (self.git.read(cx).busy.is_some(), self.git.clone());
        let fetch = crate::edit::find::icon_button(
            "git-fetch",
            "git-fetch",
            if fetching { "Fetching\u{2026}" } else { "Fetch" }.into(),
            false,
            cx,
        )
        .debug_selector(|| "git-fetch".to_owned())
        .when(fetching, |d| d.opacity(0.5))
        .when(!fetching, |d| d.on_click(move |_, _, cx| git.update(cx, Git::fetch)));
        div()
            .id("git-branches")
            .flex()
            .flex_col()
            .w(relative(0.18))
            .min_w(px(120.))
            .flex_none()
            .h_full()
            .border_r_1()
            .border_color(p.border)
            .text_size(metrics::fs_ui())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .px_1()
                    .h(px(ROW))
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        crate::edit::find::icon_button(
                            "git-branches-group",
                            "folder",
                            crate::app::locale::text("Group by Directory").into(),
                            self.view.group_by_directory,
                            cx,
                        )
                        .debug_selector(|| "git-branches-group".to_owned())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_view(|v| v.group_by_directory = !v.group_by_directory, cx)
                        })),
                    )
                    .child(fetch)
                    .child(
                        crate::edit::find::icon_button(
                            "git-branches-view",
                            "more",
                            crate::app::locale::text("View Options").into(),
                            false,
                            cx,
                        )
                        .debug_selector(|| "git-branches-view".to_owned())
                        .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                            this.menu = Some(Menu::BranchesView(e.position()));
                            cx.notify();
                        })),
                    ),
            )
            .children(self.repositories(p, cx))
            .child(rows_list)
    }

    /// The repositories of the project when it has submodules: each one's folder and the branch it is on.
    fn repositories(&self, p: theme::Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let labels = self.git.read(cx).repository_labels();
        if labels.len() < 2 {
            return None;
        }
        let rows = labels.into_iter().enumerate().map(|(i, (name, head))| {
            div()
                .id(("git-bpane-repo", i))
                .h(px(24.))
                .pl(px(8.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .child(crate::ui::icons::icon("folder", px(14.), cx))
                .child(div().truncate().child(name))
                .child(div().flex_none().text_color(p.fg_muted).child(head))
        });
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .border_b_1()
                .border_color(p.border)
                .debug_selector(|| "git-bpane-repositories".to_owned())
                .child(
                    div().h(px(24.)).pl(px(4.)).flex().items_center().text_color(p.fg_secondary).child("Repositories"),
                )
                .children(rows)
                .into_any_element(),
        )
    }

    fn branch_row(
        &self,
        n: usize,
        row: &BRow,
        list: &[Branch],
        active: &[String],
        p: theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = div()
            .id(("git-bpane", n))
            .w_full()
            .h(px(24.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .cursor_pointer();
        let lit = |name: &str| {
            if self.branch_picks.is_empty() {
                active.iter().any(|a| a == name)
            } else {
                self.branch_picks.iter().any(|a| a == name)
            }
        };
        match row.clone() {
            BRow::Head => {
                let on = lit("HEAD");
                base.pl(px(8.))
                    .when(on, |d| d.bg(p.selected))
                    .hover(|d| d.bg(p.hover))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("HEAD (Current Branch)")
                    .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| this.click_branch("HEAD".into(), e, cx)))
                    .into_any_element()
            }
            BRow::Section { key, name } => self.group_row(base, key, name.to_owned(), 0, cx),
            BRow::Folder { key, name, depth } => self.group_row(base, key, name, depth, cx),
            BRow::Branch { index, name, depth } => {
                let b = &list[index];
                let full = b.name.clone();
                let on = lit(&full);
                let current = b.current;
                let menu_branch = b.clone();
                let selector = format!("git-branch-{full}");
                base.pl(px(8. + 14. * depth as f32))
                    .debug_selector(move || selector.clone())
                    .when(on, |d| d.bg(p.selected))
                    .hover(|d| d.bg(p.hover))
                    .when(current, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(crate::ui::icons::icon(
                        if current { "current-branch-label" } else { "branch-label" },
                        px(14.),
                        cx,
                    ))
                    .child(div().truncate().child(name))
                    // A local branch says which branch it tracks.
                    .when(!b.remote, |d| match b.upstream.clone() {
                        Some(upstream) => d.tooltip(theme::tooltip_raw(upstream)),
                        None => d.tooltip(theme::tooltip("No tracking branch")),
                    })
                    .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| this.click_branch(full.clone(), e, cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            this.menu =
                                Some(if this.branch_picks.len() > 1 && this.branch_picks.contains(&menu_branch.name) {
                                    Menu::PickedBranches(e.position)
                                } else {
                                    this.branch_picks.clear();
                                    Menu::Branch(Box::new(menu_branch.clone()), e.position)
                                });
                            cx.notify();
                        }),
                    )
                    .into_any_element()
            }
        }
    }

    fn group_row(
        &self,
        base: Stateful<Div>,
        key: String,
        name: String,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = !self.collapsed.contains(&key);
        let p = *theme::palette(cx);
        base.pl(px(4. + 14. * depth as f32))
            .hover(|d| d.bg(p.hover))
            .text_color(p.fg_secondary)
            .child(if open { "\u{25BE}" } else { "\u{25B8}" })
            .child(div().truncate().child(name))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.collapsed.remove(&key) {
                    this.collapsed.insert(key.clone());
                }
                cx.notify();
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{BRow, branch_rows};
    use ide_vcs::Branch;
    use std::collections::HashSet;

    fn branch(name: &str, remote: bool) -> Branch {
        Branch {
            name: name.into(),
            remote,
            current: false,
            upstream: None,
            tracked_tip: None,
            ahead: 0,
            behind: 0,
            outgoing: None,
            last_commit_ms: 0.,
            commit: String::new(),
        }
    }

    #[test]
    fn branches_group_into_folders_and_collapse() {
        let list = [
            branch("main", false),
            branch("feature/a", false),
            branch("feature/b", false),
            branch("origin/main", true),
        ];
        let rows = branch_rows(&list, &HashSet::new(), true);
        let names: Vec<String> = rows
            .iter()
            .map(|r| match r {
                BRow::Head => "HEAD".into(),
                BRow::Section { name, .. } => (*name).into(),
                BRow::Folder { name, depth, .. } => format!("{depth}:{name}/"),
                BRow::Branch { name, depth, .. } => format!("{depth}:{name}"),
            })
            .collect();
        assert_eq!(names, ["HEAD", "Local", "1:feature/", "2:a", "2:b", "1:main", "Remote", "1:origin/", "2:main"]);
        let closed = HashSet::from(["local/feature".to_owned()]);
        assert_eq!(branch_rows(&list, &closed, true).len(), rows.len() - 2);

        let flat = branch_rows(&list, &HashSet::new(), false);
        assert!(!flat.iter().any(|r| matches!(r, BRow::Folder { .. })));
        assert_eq!(flat.iter().filter(|r| matches!(r, BRow::Branch { depth: 1, .. })).count(), list.len());
    }
}
