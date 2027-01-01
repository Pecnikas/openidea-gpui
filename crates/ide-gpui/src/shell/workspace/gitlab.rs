//! GitLab: cloning, sharing, snippets and merge requests.

use super::*;

/// The dialogs of Git › GitLab, each made when it is first asked for.
#[derive(Default)]
pub(super) struct GitLabDialogs {
    accounts: Option<Entity<crate::vcs::gitlab::accounts::AccountsDialog>>,
    clone: Option<Entity<crate::vcs::gitlab::clone::CloneDialog>>,
    share: Option<Entity<crate::vcs::gitlab::share::ShareDialog>>,
    create_mr: Option<Entity<crate::vcs::gitlab::create_mr::CreateMrDialog>>,
    snippet: Option<Entity<crate::vcs::gitlab::snippet::SnippetDialog>>,
}

impl GitLabDialogs {
    pub(super) fn views(&self) -> Vec<AnyView> {
        [
            self.accounts.clone().map(AnyView::from),
            self.clone.clone().map(AnyView::from),
            self.share.clone().map(AnyView::from),
            self.create_mr.clone().map(AnyView::from),
            self.snippet.clone().map(AnyView::from),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

impl Workspace {
    pub fn gitlab(&self) -> &Entity<crate::vcs::gitlab::GitLab> {
        &self.gitlab
    }

    /// How many dialogs of Git › GitLab were asked for so far.
    pub fn gitlab_dialogs_made(&self) -> usize {
        self.gitlab_dialogs.views().len()
    }

    /// The dialog, made now when this is its first use; so are the other `gitlab_*` dialogs.
    pub fn gitlab_accounts(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::vcs::gitlab::accounts::AccountsDialog> {
        if let Some(dialog) = &self.gitlab_dialogs.accounts {
            return dialog.clone();
        }
        let (gitlab, overlay) = (self.gitlab.clone(), self.overlay.clone());
        let dialog = cx.new(|cx| crate::vcs::gitlab::accounts::AccountsDialog::new(gitlab, overlay, window, cx));
        self.gitlab_dialogs.accounts = Some(dialog.clone());
        cx.notify();
        dialog
    }

    pub fn gitlab_clone(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::vcs::gitlab::clone::CloneDialog> {
        if let Some(dialog) = &self.gitlab_dialogs.clone {
            return dialog.clone();
        }
        let gitlab = self.gitlab.clone();
        let dialog = cx.new(|cx| crate::vcs::gitlab::clone::CloneDialog::new(gitlab, window, cx));
        cx.subscribe_in(&dialog, window, |this, _, event: &crate::vcs::gitlab::clone::Cloned, window, cx| {
            this.open_cloned(event.0.clone(), window, cx)
        })
        .detach();
        self.gitlab_dialogs.clone = Some(dialog.clone());
        cx.notify();
        dialog
    }

    /// Git › GitLab › Clone…: new clones go next to the most recent project.
    pub fn show_gitlab_clone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let recent = self.backend.recent.list_live();
        let parent = recent
            .first()
            .and_then(|r| r.path.parent().map(Path::to_path_buf))
            .or_else(|| self.backend.host.home_dir())
            .unwrap_or_default();
        self.gitlab_clone(window, cx).update(cx, |d, cx| d.open(parent, window, cx));
    }

    pub fn merge_requests(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::vcs::gitlab::mr::MrPanel> {
        self.make_panel(ToolId::MergeRequests, window, cx);
        self.panel(ToolId::MergeRequests).downcast().expect("the merge requests panel")
    }

    pub fn pipelines(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::vcs::gitlab::pipelines::PipelinesPanel> {
        self.make_panel(ToolId::Pipelines, window, cx);
        self.panel(ToolId::Pipelines).downcast().expect("the pipelines panel")
    }

    pub fn gitlab_share(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::vcs::gitlab::share::ShareDialog> {
        if let Some(dialog) = &self.gitlab_dialogs.share {
            return dialog.clone();
        }
        let gitlab = self.gitlab.clone();
        let dialog = cx.new(|cx| crate::vcs::gitlab::share::ShareDialog::new(gitlab, window, cx));
        cx.subscribe(&dialog, |this, _, event: &crate::vcs::gitlab::share::Shared, cx| {
            let url = event.0.clone();
            let open = std::rc::Rc::new(move |_: &mut Window, cx: &mut App| cx.open_url(&url));
            this.overlay.update(cx, |o, cx| {
                o.notify_with(
                    crate::ui::prompt::Level::Info,
                    "Project shared on GitLab",
                    vec![("Open in Browser", open)],
                    cx,
                )
            });
            this.git_bar.read(cx).git().clone().update(cx, |g, cx| g.refresh(cx));
        })
        .detach();
        self.gitlab_dialogs.share = Some(dialog.clone());
        cx.notify();
        dialog
    }

    /// Git › GitLab › Share Project on GitLab…: the project's folder name is the suggested name.
    pub fn show_gitlab_share(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.project.as_ref().map(|p| p.name.clone()) else { return };
        self.gitlab_share(window, cx).update(cx, |d, cx| d.open(name, window, cx));
    }

    pub fn gitlab_create_mr(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::vcs::gitlab::create_mr::CreateMrDialog> {
        if let Some(dialog) = &self.gitlab_dialogs.create_mr {
            return dialog.clone();
        }
        let gitlab = self.gitlab.clone();
        let dialog = cx.new(|cx| crate::vcs::gitlab::create_mr::CreateMrDialog::new(gitlab, window, cx));
        cx.subscribe_in(&dialog, window, |this, _, event: &crate::vcs::gitlab::create_mr::Created, window, cx| {
            let iid = event.0;
            this.open_tool(ToolId::MergeRequests, window, cx);
            this.merge_requests(window, cx).update(cx, |p, cx| {
                p.reload(cx);
                p.select(iid, cx);
            });
        })
        .detach();
        self.gitlab_dialogs.create_mr = Some(dialog.clone());
        cx.notify();
        dialog
    }

    /// Git › GitLab › Create Merge Request…: from the current branch.
    pub fn show_create_merge_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(branch) = self.git(cx).read(cx).branch_name().map(str::to_owned) else { return };
        self.gitlab_create_mr(window, cx).update(cx, |d, cx| d.open(branch, window, cx));
    }

    pub fn gitlab_snippet(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::vcs::gitlab::snippet::SnippetDialog> {
        if let Some(dialog) = &self.gitlab_dialogs.snippet {
            return dialog.clone();
        }
        let (gitlab, overlay) = (self.gitlab.clone(), self.overlay.clone());
        let dialog = cx.new(|cx| crate::vcs::gitlab::snippet::SnippetDialog::new(gitlab, overlay, window, cx));
        self.gitlab_dialogs.snippet = Some(dialog.clone());
        cx.notify();
        dialog
    }

    /// Git › GitLab › Create Snippet…: the active editor's selection (whole lines), or its whole file.
    pub fn show_gitlab_snippet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.active_editor(cx) else {
            self.overlay.update(cx, |o, cx| o.notify(Level::Info, "Open a file to make a snippet of it", cx));
            return;
        };
        let (name, text, selected) = {
            let view = view.read(cx);
            let state = view.state.read(cx);
            let name = view.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            (name, state.text().to_string(), state.selected_range())
        };
        let source = crate::vcs::gitlab::snippet::Source::new(name, &text, selected);
        self.gitlab_snippet(window, cx).update(cx, |d, cx| d.open(source, window, cx));
    }

    /// After a push of a branch with no open merge request (and not the default branch), offers one. The offer and
    /// its form keep the pushed branch and the GitLab project of the remote it went to, whatever is checked out later.
    pub(super) fn offer_merge_request(&mut self, pushed: crate::vcs::git::PushTarget, cx: &mut Context<Self>) {
        let gitlab = self.gitlab.clone();
        let Some(link) = gitlab.read(cx).link.clone() else { return };
        if pushed.branch.is_empty() || !pushed.remote.is_empty() && pushed.remote != link.remote_name {
            return;
        }
        let branch = pushed.branch;
        let key = link.key();
        let query = ide_gitlab::MrQuery { source_branch: Some(branch.clone()), limit: 1, ..Default::default() };
        let asked = branch.clone();
        let task = gitlab.read(cx).with_project_as(cx, key.clone(), move |client, link| async move {
            let project = client.project(&link.project).await?;
            if project.default_branch.as_deref() == Some(asked.as_str()) {
                return Ok(false);
            }
            Ok(client.merge_requests(&link.project, &query).await?.is_empty())
        });
        cx.spawn(async move |this, cx| {
            if !matches!(task.await, Ok(true)) {
                return;
            }
            this.update(cx, |this, cx| {
                let ws = cx.entity().downgrade();
                let source = branch.clone();
                let create = std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
                    let (source, key) = (source.clone(), key.clone());
                    ws.update(cx, |w, cx| {
                        w.gitlab_create_mr(window, cx).update(cx, |d, cx| d.open_for(source, Some(key), window, cx))
                    })
                    .ok();
                });
                let text = format!("Pushed {branch}. Create a merge request for it on GitLab?");
                this.overlay
                    .update(cx, |o, cx| o.notify_with(Level::Info, text, vec![("Create Merge Request", create)], cx));
            })
            .ok();
        })
        .detach();
    }
}
