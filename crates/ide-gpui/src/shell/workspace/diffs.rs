//! Diffs, revisions, the history of a file and putting labels.

use super::*;

impl Workspace {
    /// Opens the diff viewer of `path` as a tab of the focused editor group.
    pub fn open_diff(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.open_diff_at(path, None, cx);
    }

    /// As [`Self::open_diff`], showing `line` (0-based) of the working text first.
    pub fn open_diff_at(&mut self, path: PathBuf, line: Option<u32>, cx: &mut Context<Self>) {
        let (git, weak) = (self.git(cx), cx.weak_entity());
        let tab = cx.new(|cx| {
            let mut tab = crate::vcs::difftab::DiffTab::new(git, weak, path, cx);
            if let Some(line) = line {
                tab.show_line(gpui_kit::component::diff::DiffSide::Modified, line as usize + 1, cx);
            }
            tab
        });
        self.editors.update(cx, |a, cx| a.open_diff(tab, cx));
    }

    /// Compare Directories of `left` and `right`.
    pub fn compare_directories(
        &mut self,
        left: PathBuf,
        right: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::vcs::dircompare::DirCompareDialog> {
        let (backend, git) = (self.backend.clone(), self.git(cx));
        crate::vcs::dircompare::open_dir_compare(backend, git, cx.weak_entity(), left, right, window, cx)
    }

    /// Runs the entry `command` (a `tree::cmd` id) of the Subversion menu on `paths`.
    pub fn svn_command(&mut self, command: usize, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        use crate::project::tree::cmd::*;
        let git = self.git(cx);
        let Some(first) = paths.first().cloned() else { return };
        let Some(root) = git.read(cx).svn_root_of(&first) else { return };
        if command == SVN_PROPERTIES {
            crate::vcs::git::svn::open_properties(git, first, window, cx);
            return;
        }
        // A prompt is asked in the overlay of this workspace, which is being updated now.
        window.defer(cx, move |window, cx| {
            git.update(cx, |g, cx| match command {
                SVN_UPDATE => g.svn_update(paths, cx),
                SVN_IGNORE => g.ask_svn_ignore(paths, window, cx),
                SVN_LOCK => g.ask_svn_lock(paths, window, cx),
                SVN_UNLOCK => g.ask_svn_unlock(paths, window, cx),
                SVN_LINE => g.ask_svn_line(root, window, cx),
                SVN_MERGE => g.ask_svn_merge(root, window, cx),
                SVN_SWITCH => g.ask_svn_switch(root, window, cx),
                SVN_RELOCATE => g.ask_svn_relocate(root, window, cx),
                SVN_CLEANUP => g.svn_cleanup(root, cx),
                _ => {}
            })
        });
    }

    /// VCS › Subversion › Browse Repository: at the repository of the first working copy, if there is one.
    pub fn browse_subversion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (git, weak) = (self.git(cx), cx.weak_entity());
        let Some(root) = git.read(cx).svn_roots().into_iter().next() else {
            crate::vcs::git::svn::view::open_browser(git, weak, None, window, cx);
            return;
        };
        let info = self.backend.call_trusted(cx, move |host, w| async move {
            ide_host::ops::svn::svn_repository_info(&host, &w, Some(root)).await
        });
        cx.spawn_in(window, async move |_, cx| {
            let url = info.await.ok().map(|i| i.root_url);
            cx.update(|window, cx| {
                crate::vcs::git::svn::view::open_browser(git, weak, url, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Compare with Branch or Revision of the files and folders `paths`.
    pub fn compare_with_revision(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::vcs::branchcompare::BranchCompareDialog> {
        let (backend, git) = (self.backend.clone(), self.git(cx));
        crate::vcs::branchcompare::open_branch_compare(backend, git, cx.weak_entity(), paths, window, cx)
    }

    /// Opens `path` as a tab without showing it, so the diff viewer can edit its document.
    pub fn open_doc_behind(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<EditorArea> {
        self.editors.update(cx, |a, cx| a.open_behind(path, window, cx));
        self.editors.clone()
    }

    pub fn show_file_history(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.git(cx).update(cx, |g, cx| g.show_history(&path, cx));
        self.show_tool(ToolId::Git, cx);
    }

    pub fn show_selection_history(&mut self, path: PathBuf, lines: (u32, u32), cx: &mut Context<Self>) {
        self.git(cx).update(cx, |g, cx| g.show_selection_history(&path, lines, cx));
        self.show_tool(ToolId::Git, cx);
    }

    /// Opens the Local History of `path`: its revisions and the diff of the chosen one against the text on disk.
    pub fn open_local_history(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let (git, weak) = (self.git(cx), cx.weak_entity());
        let tab = cx.new(|cx| crate::vcs::difftab::DiffTab::local_history(git, weak, path, cx));
        self.show_revisions(tab, window, cx);
    }

    /// The keyboard goes to the revisions once the menu or popup that asked for them has closed.
    fn show_revisions(&self, tab: Entity<crate::vcs::difftab::DiffTab>, window: &mut Window, cx: &mut Context<Self>) {
        let focus = tab.focus_handle(cx);
        self.editors.update(cx, |a, cx| a.open_diff(tab, cx));
        window.defer(cx, move |window, cx| window.focus(&focus, cx));
    }

    /// Opens the Local History of the lines selected in the active editor, or of the caret line.
    pub fn open_local_selection_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.active_editor(cx) else { return };
        let (path, (from, to)) = view.read(cx).selected_lines(cx);
        let text = view.read(cx).text(cx);
        let (git, weak) = (self.git(cx), cx.weak_entity());
        let lines = (from as usize, to as usize);
        let tab = cx.new(|cx| crate::vcs::difftab::DiffTab::local_selection_history(git, weak, path, text, lines, cx));
        self.show_revisions(tab, window, cx);
    }

    /// Revert asks first, then writes the snapshot back and reads the history again.
    pub fn confirm_revert(
        &mut self,
        tab: WeakEntity<crate::vcs::difftab::DiffTab>,
        files: Vec<(PathBuf, String)>,
        question: String,
        restore: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (ws, label) = (cx.weak_entity(), if restore { "Restore" } else { "Revert" });
        let unsaved: Vec<String> = self
            .editors
            .read(cx)
            .dirty(cx)
            .iter()
            .map(|v| v.read(cx).path.clone())
            .filter(|p| files.iter().any(|(f, _)| f == p))
            .map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
            .collect();
        let question = if unsaved.is_empty() {
            question
        } else {
            format!("{question}\n\nUnsaved changes in {} will be replaced.", unsaved.join(", "))
        };
        let prompt = Prompt {
            title: label.into(),
            body: question,
            input: None,
            choices: vec![
                Choice::new(label, move |_, _, cx| {
                    ws.update(cx, |w, cx| {
                        let done = w.git(cx).read(cx).restore_history(files.clone(), cx);
                        cx.spawn(async move |w, cx| {
                            let result = done.await;
                            w.update(cx, |w, cx| match result {
                                Ok(()) => {
                                    let what = match files.as_slice() {
                                        [(path, _)] => path
                                            .file_name()
                                            .map(|n| n.to_string_lossy().into_owned())
                                            .unwrap_or_default(),
                                        many => format!("{} files", many.len()),
                                    };
                                    w.notify(Level::Info, format!("{what} reverted"), cx);
                                    tab.update(cx, |t, cx| t.load(cx)).ok();
                                }
                                Err(e) => w.notify(Level::Error, e.message, cx),
                            })
                            .ok();
                        })
                        .detach();
                    })
                    .ok();
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub fn show_recent_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return };
        let list = self.git(cx).read(cx).read_history(root.clone(), cx);
        let at = point(window.viewport_size().width / 2. - px(200.), px(120.));
        cx.spawn(async move |this, cx| {
            let Ok(found) = list.await else { return };
            this.update(cx, |this, cx| {
                this.recent = Some((at, crate::vcs::difftab::recent_changes(found.entries)));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Local History > Put Label...: names the state of every file of the project.
    pub fn put_label(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ws = cx.weak_entity();
        let prompt = Prompt {
            title: "Put Label".into(),
            body: "Label name:".into(),
            input: Some(String::new()),
            choices: vec![
                Choice::new("OK", move |name, _, cx| {
                    let Some(name) = name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()) else { return };
                    ws.update(cx, |w, cx| {
                        let done = w.git(cx).read(cx).put_label(name.clone(), cx);
                        cx.spawn(async move |w, cx| {
                            let result = done.await;
                            w.update(cx, |w, cx| match result {
                                Ok(()) => w.notify(Level::Info, format!("Label '{name}' added to Local History"), cx),
                                Err(e) => w.notify(Level::Error, e.message, cx),
                            })
                            .ok();
                        })
                        .detach();
                    })
                    .ok();
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Opens the diff viewer of what commit `id` changed in `path` as a tab of the focused editor group.
    pub fn open_commit_diff(&mut self, path: PathBuf, old: Option<PathBuf>, id: String, cx: &mut Context<Self>) {
        let (from, chain) = (format!("{id}^"), vec![ChainFile { path, old }]);
        self.open_revs_diff(chain, 0, from, id, cx);
    }

    /// Opens the diff viewer of a shelved change of `path` as a tab of the focused editor group.
    pub fn open_shelf_diff(&mut self, path: PathBuf, before: String, after: String, cx: &mut Context<Self>) {
        let (git, weak) = (self.git(cx), cx.weak_entity());
        let tab = cx.new(|cx| crate::vcs::difftab::DiffTab::shelved(git, weak, path, (before, after), cx));
        self.editors.update(cx, |a, cx| a.open_diff(tab, cx));
    }

    /// Opens a read-only diff of two texts of `path`, with the names of their sides, as a tab of the focused group.
    pub fn open_texts_diff(
        &mut self,
        path: PathBuf,
        sides: (String, String),
        names: (String, String),
        cx: &mut Context<Self>,
    ) {
        let (git, weak) = (self.git(cx), cx.weak_entity());
        let tab = cx.new(|cx| crate::vcs::difftab::DiffTab::texts(git, weak, path, sides, names, cx));
        self.editors.update(cx, |a, cx| a.open_diff(tab, cx));
    }

    /// Opens the diff viewer of `chain[at]` between revisions `from` and `to`; the tab steps through the chain.
    pub fn open_revs_diff(
        &mut self,
        chain: Vec<ChainFile>,
        at: usize,
        from: String,
        to: String,
        cx: &mut Context<Self>,
    ) {
        let (git, weak) = (self.git(cx), cx.weak_entity());
        let tab = cx.new(|cx| crate::vcs::difftab::DiffTab::between(git, weak, chain, at, from, to, cx));
        self.editors.update(cx, |a, cx| a.open_diff(tab, cx));
    }

    /// Opens a pull request's review diff like [`Self::open_revs_diff`]; the caller hands the tab its threads.
    pub fn open_review_diff(
        &mut self,
        chain: Vec<ChainFile>,
        at: usize,
        from: String,
        to: String,
        cx: &mut Context<Self>,
    ) -> Entity<crate::vcs::difftab::DiffTab> {
        let (git, weak) = (self.git(cx), cx.weak_entity());
        let tab = cx.new(|cx| crate::vcs::difftab::DiffTab::between(git, weak, chain, at, from, to, cx));
        self.editors.update(cx, |a, cx| a.open_diff(tab.clone(), cx));
        tab
    }

    pub(super) fn show_publish_order(
        &mut self,
        package: String,
        plan: ide_sdk::cargo::PublishPlan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.publish_restore.is_none() {
            self.publish_restore = window.focused(cx);
        }
        let dialog =
            cx.new(|cx| crate::lang::rust::packages::publishorder::PublishOrder::new(package, plan, window, cx));
        cx.subscribe_in(
            &dialog,
            window,
            |this, _, event: &crate::lang::rust::packages::publishorder::PublishEvent, window, cx| {
                this.publish_order = None;
                let restore = this.publish_restore.take();
                match event {
                    crate::lang::rust::packages::publishorder::PublishEvent::Close => {
                        if let Some(focus) = restore {
                            window.focus(&focus, cx);
                        }
                    }
                    crate::lang::rust::packages::publishorder::PublishEvent::Open(path) => {
                        let path = path.clone();
                        this.intel.update(cx, |i, cx| i.open(path, None, cx));
                    }
                }
                cx.notify();
            },
        )
        .detach();
        self.publish_order = Some(dialog);
        cx.notify();
    }
}
