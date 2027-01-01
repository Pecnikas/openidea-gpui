//! The details of the selected commit.

use super::*;

/// Ids of the upload entries in the menu of a commit's files, after those of plugins.
pub(super) const UPLOAD: usize = 1 << 20;

impl LogPanel {
    pub(super) fn details(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let git = self.git.read(cx);
        let pane = div()
            .id("git-details")
            .w(relative(0.28))
            .min_w(relative(0.15))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .debug_selector(|| "git-details-pane".to_owned())
            .border_l_1()
            .border_color(p.border)
            .p_2();
        let Some(c) = git.selected.as_ref().and_then(|id| git.log.iter().find(|c| &c.id == id)).cloned() else {
            return pane.text_color(p.fg_muted).child("Select a commit to view details");
        };
        let remotes: HashSet<String> = git.branches.iter().filter(|b| b.remote).map(|b| b.name.clone()).collect();
        let mut files = git.commit_files.clone();
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let mut dir = String::new();
        let mut file_rows = Vec::new();
        let base = git.root().map(Path::to_path_buf).unwrap_or_default();
        let chain: Vec<ChainFile> = files
            .iter()
            .map(|f| ChainFile { path: base.join(&f.path), old: f.old_path.as_ref().map(|o| base.join(o)) })
            .collect();
        for (n, f) in files.iter().enumerate() {
            let (parent, name) = f.path.rsplit_once('/').unwrap_or(("", &f.path));
            if parent != dir || file_rows.is_empty() && !parent.is_empty() {
                dir = parent.to_owned();
                if !parent.is_empty() {
                    file_rows.push((format!("{parent}/"), None));
                }
            }
            file_rows.push((
                if parent.is_empty() { String::new() } else { "  ".into() },
                Some((
                    match f.old_path.as_deref().filter(|o| *o != f.path) {
                        Some(old) => match old.rsplit_once('/') {
                            Some((dir, old)) if dir == parent => format!("{old} -> {name}"),
                            None if parent.is_empty() => format!("{old} -> {name}"),
                            _ => format!("{old} -> {}", f.path),
                        },
                        None => name.to_owned(),
                    },
                    f.kind,
                    n,
                )),
            ));
        }
        let count = file_rows.len();
        let commit_id = c.id.clone();
        let names: Rc<Vec<String>> = Rc::new(
            file_rows
                .iter()
                .map(|(lead, file)| match file {
                    None => lead.trim_end_matches('/').to_owned(),
                    Some((_, _, at)) => files[*at].path.rsplit('/').next().unwrap_or_default().to_owned(),
                })
                .collect(),
        );
        // The files each row stands for, a folder for all below it; deleted ones are gone.
        let paths: Rc<Vec<Vec<PathBuf>>> = Rc::new(
            file_rows
                .iter()
                .map(|(lead, file)| match file {
                    Some((_, _, at)) => std::slice::from_ref(&files[*at]).iter().collect::<Vec<_>>(),
                    None => {
                        let dir = lead.trim_end_matches('/');
                        files.iter().filter(|f| f.path.rsplit_once('/').is_some_and(|(d, _)| d == dir)).collect()
                    }
                })
                .map(|of| {
                    of.into_iter().filter(|f| f.kind != ChangeKind::Deleted).map(|f| base.join(&f.path)).collect()
                })
                .collect(),
        );
        let file_list = uniform_list(
            "git-details-files",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|n| {
                        let (lead, file) = &file_rows[n];
                        let row = div()
                            .id(("git-details-file", n))
                            .debug_selector(move || format!("git-details-file-{n}"))
                            .w_full()
                            .h(px(20.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .when(this.file_picked(&commit_id, n), |d| d.bg(p.selected))
                            .on_mouse_down(MouseButton::Right, {
                                let (id, paths) = (commit_id.clone(), paths.clone());
                                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                    if !this.file_picked(&id, n) {
                                        this.pick_file(&id, n, Modifiers::default(), window, cx);
                                    }
                                    let mut picked: Vec<PathBuf> = Vec::new();
                                    for (_, of) in paths.iter().enumerate().filter(|(i, _)| this.file_picked(&id, *i)) {
                                        of.iter().for_each(|p| {
                                            if !picked.contains(p) {
                                                picked.push(p.clone())
                                            }
                                        });
                                    }
                                    let backend = &this.git.read(cx).backend;
                                    if !ui::changes_menu(ui::LOG_CHANGES, &picked, backend, cx).is_empty()
                                        || !this.upload_servers(&picked, cx).is_empty()
                                    {
                                        this.menu = Some(Menu::Files(picked, id.clone(), e.position));
                                    }
                                    cx.notify();
                                })
                            });
                        match file {
                            None => {
                                let id = commit_id.clone();
                                row.text_color(p.fg_secondary)
                                    .child(lead.clone())
                                    .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                                        this.pick_file(&id, n, e.modifiers(), window, cx)
                                    }))
                                    .into_any_element()
                            }
                            Some((name, kind, at)) => {
                                let (at, id, chain) = (*at, commit_id.clone(), chain.clone());
                                let color = match kind {
                                    ChangeKind::Added | ChangeKind::Untracked => p.vcs_added,
                                    ChangeKind::Deleted => p.vcs_deleted,
                                    ChangeKind::Conflicted => p.vcs_conflict,
                                    _ => p.vcs_modified,
                                };
                                row.cursor_pointer()
                                    .hover(|d| d.bg(p.hover))
                                    .pl(px(if lead.is_empty() { 0. } else { 14. }))
                                    .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                                        this.pick_file(&id, n, e.modifiers(), window, cx);
                                        if e.click_count() == 2 {
                                            let (chain, from) = (chain.clone(), format!("{id}^"));
                                            this.workspace
                                                .update(cx, |w, cx| w.open_revs_diff(chain, at, from, id.clone(), cx))
                                                .ok();
                                        }
                                    }))
                                    .child(crate::ui::icons::file_icon(name, px(14.), cx))
                                    .child(div().truncate().text_color(color).child(name.clone()))
                                    .into_any_element()
                            }
                        }
                    })
                    .collect()
            }),
        )
        .flex_1()
        .min_h_0();
        let committed = (!c.committer.is_empty() && (c.committer != c.author || c.commit_time_ms != c.time_ms))
            .then(|| format!("Committed by {} {}", c.committer, date(c.commit_time_ms)));
        pane.flex()
            .flex_col()
            .gap_1()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(self.linked(
                "git-details-summary",
                c.summary.clone(),
                cx,
            )))
            .when(c.message.trim() != c.summary.trim(), |d| {
                d.child(
                    div()
                        .id("git-details-message")
                        .debug_selector(|| "git-details-message".to_string())
                        .max_h(px(160.))
                        .flex_none()
                        .overflow_y_scroll()
                        .whitespace_normal()
                        .child(self.linked("git-details-message-text", c.message.trim().to_owned(), cx)),
                )
            })
            .child(div().flex().flex_row().flex_wrap().gap(px(4.)).children(self.chips(&c.refs, &remotes, cx)))
            .child(
                div()
                    .text_color(p.fg_muted)
                    .text_size(metrics::fs_small())
                    .child(format!("{} <{}> {}", c.author, c.email, date(c.time_ms)))
                    .child(div().child(format!(
                        "{} {}",
                        c.short_id,
                        c.parents.iter().map(|p| p.chars().take(8).collect::<String>()).collect::<Vec<_>>().join(", ")
                    )))
                    .children(committed.map(|t| div().child(t))),
            )
            .child(match git.commit_files_error.clone() {
                Some(error) => div()
                    .debug_selector(|| "git-details-error".to_owned())
                    .mt_2()
                    .flex_none()
                    .whitespace_normal()
                    .text_color(p.danger)
                    .child(error),
                None => div().mt_2().flex_none().text_color(p.fg_secondary).child(match files.len() {
                    1 => crate::app::locale::text("1 file").to_string(),
                    n => crate::app::locale::message("{count} files", "count", &n.to_string()),
                }),
            })
            .child(
                div()
                    .flex_1()
                    .min_h(metrics::row() * 2.)
                    .flex()
                    .flex_col()
                    .key_context("GitLogFiles")
                    .track_focus(&self.files_focus)
                    .on_action({
                        let id = c.id.clone();
                        cx.listener(move |this, _: &CopyFiles, _, cx| this.copy_files(&id, &names, cx))
                    })
                    .child(file_list),
            )
            .child(self.containing(&c.id, cx))
    }

    /// The deployment servers a commit's `files` can be uploaded to, the default one first.
    pub(super) fn upload_servers(
        &self,
        files: &[PathBuf],
        cx: &App,
    ) -> Vec<ide_core::remote_settings::DeploymentServer> {
        let Some(workspace) = self.workspace.upgrade().filter(|_| !files.is_empty()) else { return Vec::new() };
        let workspace = workspace.read(cx);
        if !workspace.project().is_some_and(|p| files.iter().all(|f| f.starts_with(&p.root))) {
            return Vec::new();
        }
        let settings = workspace.deployment_settings();
        let mut servers = settings.servers;
        servers.sort_by_key(|s| s.id != settings.default_server);
        servers
    }
}

pub(super) fn joined(names: Vec<String>) -> Option<String> {
    (!names.is_empty()).then(|| names.join(", "))
}

pub(super) fn signature_label(code: &str) -> &'static str {
    match code {
        "G" => "Verified",
        "U" => "Good signature with unknown trust",
        "B" => "Bad signature",
        "X" => "Expired signature",
        "Y" => "Expired signing key",
        "R" => "Revoked signing key",
        _ => "Could not verify",
    }
}
