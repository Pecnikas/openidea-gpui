//! Trusting a project, and what a restricted one does not do.

use super::*;

impl Workspace {
    /// Trust Project: the root is trusted; the window leaves Restricted Mode once every attached project is too.
    pub fn trust_project(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return };
        let task = self.backend.call(cx, {
            let root = root.clone();
            move |host, w| async move {
                let restricting = host.trust.restricting_project(&root)?.unwrap_or(root);
                ops::project::project_trust_set(&host, restricting, true, false).await?;
                Ok(window_trusted(&host, &w))
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(trusted) => {
                    if let Some(p) = this.project.as_mut().filter(|p| p.root == root) {
                        p.trusted = trusted;
                    }
                    this.update_restricted_by();
                    if !trusted {
                        this.notify(Level::Warning, STILL_RESTRICTED, cx);
                    }
                    this.trust_granted(cx);
                    cx.notify();
                }
                Err(e) => this.notify(Level::Error, format!("Cannot trust the project: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn update_restricted_by(&mut self) {
        if let Some(p) = &mut self.project {
            let restricting = self.backend.host.trust.restricting_project(&p.root).ok().flatten();
            p.restricted_by = restricting.filter(|by| *by != p.root);
        }
    }

    /// The first open of a folder nobody decided about asks whether to trust it (`features/project-trust`).
    pub(super) fn ask_trust(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let status = self.backend.call(cx, {
            let root = root.clone();
            move |host, _| async move { ops::project::project_trust_status(&host, root) }
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(status) = status.await else { return };
            if status.decided {
                return;
            }
            this.update_in(cx, |this, window, cx| {
                // Trusted while the answer was on its way: nothing is left to ask.
                if this.project.as_ref().is_none_or(|p| p.root != root || p.trusted) {
                    return;
                }
                let question = cx.new(|cx| crate::shell::entry::trust::TrustQuestion::new(root.clone(), window, cx));
                cx.subscribe_in(
                    &question,
                    window,
                    move |this, _, event: &crate::shell::entry::trust::QuestionEvent, window, cx| {
                        this.trust_question = None;
                        if let crate::shell::entry::trust::QuestionEvent::Decided(d) = event {
                            this.decide_trust(root.clone(), *d, cx);
                        }
                        if !this.overlay.read(cx).is_open() {
                            window.focus(&this.focus, cx);
                        }
                        cx.notify();
                    },
                )
                .detach();
                this.trust_question = Some(question);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Reads what only a trusted project may be asked for.
    fn trust_granted(&mut self, cx: &mut Context<Self>) {
        self.gradle.update(cx, |g, cx| g.trusted(cx));
        self.maven.update(cx, |m, cx| m.trusted(cx));
        self.sbt.update(cx, |s, cx| s.trusted(cx));
        self.gitlab.update(cx, |g, cx| g.reload(cx));
        self.database_panel().update(cx, |d, cx| d.offer_idea_sources(cx));
        self.check_npm_install(None, cx);
    }

    pub fn decide_trust(
        &mut self,
        root: PathBuf,
        decision: crate::shell::entry::trust::Decision,
        cx: &mut Context<Self>,
    ) {
        let task = self.backend.call(cx, {
            let root = root.clone();
            move |host, w| async move {
                crate::shell::entry::trust::decide(&host, &root, decision).await?;
                Ok(window_trusted(&host, &w))
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(trusted) => {
                    if let Some(p) = this.project.as_mut().filter(|p| p.root == root) {
                        p.trusted = trusted;
                        p.banner_dismissed = false;
                    }
                    this.update_restricted_by();
                    if !trusted && decision != crate::shell::entry::trust::Decision::Restricted {
                        this.notify(Level::Warning, STILL_RESTRICTED, cx);
                    }
                    if trusted {
                        this.trust_granted(cx);
                    }
                    cx.notify();
                }
                Err(e) => this.notify(Level::Error, format!("Cannot record the trust decision: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Settings › Trusted Locations.
    pub fn manage_trusted_locations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.trust_dialog.is_some() {
            return;
        }
        let dialog = cx.new(|cx| crate::shell::entry::trust::TrustedLocations::new(self.backend.clone(), window, cx));
        cx.subscribe_in(&dialog, window, |this, _, _: &crate::shell::entry::trust::LocationsEvent, window, cx| {
            this.trust_dialog = None;
            window.focus(&this.focus, cx);
            cx.notify();
        })
        .detach();
        self.trust_dialog = Some(dialog);
        cx.notify();
    }

    pub fn trust_dialog(&self) -> Option<&Entity<crate::shell::entry::trust::TrustedLocations>> {
        self.trust_dialog.as_ref()
    }

    /// What lies over the window and takes its clicks, for the message of a UI test that waits in vain.
    #[cfg(feature = "test-support")]
    pub fn covered_by(&self, window: &mut Window, cx: &mut App) -> Vec<&'static str> {
        [
            ("loading", self.loading),
            ("kit dialog", window.has_active_dialog(cx)),
            ("drag", cx.has_active_drag()),
            ("prompt", self.overlay.read(cx).is_open()),
            ("notifications", self.overlay.read(cx).log_open()),
            ("balloon", !self.overlay.read(cx).balloons().is_empty()),
            ("quick open", self.quick.read(cx).is_open()),
            ("search everywhere", self.everywhere.read(cx).is_open()),
            ("chooser", self.chooser.read(cx).is_open()),
            ("push or update", self.sync_dialog.read(cx).mode().is_some()),
            ("conflicts", self.conflicts.read(cx).is_open()),
            ("stripe menu", self.stripe_menu.is_some()),
            ("options menu", self.options_menu.is_some()),
            ("toolbar menu", self.toolbar_menu.is_some()),
            ("bookmarks", self.bookmarks_popup.is_some()),
            ("trusted locations", self.trust_dialog.is_some()),
            ("trust question", self.trust_question.is_some()),
            ("mcp confirmation", self.mcp_confirm.is_some()),
            ("dialog", self.deploy_dialog.is_some()),
            ("askpass", self.askpass.read(cx).current().is_some()),
        ]
        .into_iter()
        .filter_map(|(name, open)| open.then_some(name))
        .collect()
    }

    pub fn trust_question(&self) -> Option<&Entity<crate::shell::entry::trust::TrustQuestion>> {
        self.trust_question.as_ref()
    }

    pub fn stay_restricted(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = self.project.as_mut() {
            p.banner_dismissed = true;
        }
        cx.notify();
    }
}

/// An update that needs no question keeps what the installed version was granted.
pub(super) fn granted_consent(preview: &ide_host::plugins::InstallPreview) -> ide_host::plugins::Consent {
    let optional = preview.capabilities.iter().filter(|c| c.optional && c.granted).map(|c| c.id.clone()).collect();
    let package = (!preview.digest.is_empty()).then(|| preview.digest.clone());
    ide_host::plugins::Consent { optional, signer_change: false, package }
}

/// Answers MCP request `id`: done, or why not.
pub(super) fn answer(backend: &Backend, id: u32, result: Result<(), String>, cx: &App) {
    let (allow, error) = match result {
        Ok(()) => (true, None),
        Err(e) => (false, Some(e)),
    };
    crate::ai::mcp::respond(backend, id, allow, error, cx).detach();
}

const STILL_RESTRICTED: &str = "An attached project is not trusted yet, so this window stays in Restricted Mode.";

/// Whether the host lets the project of window `w` run code: its root and every attached project trusted.
fn window_trusted(host: &ide_host::Host, w: &str) -> bool {
    host.require_trust(w).is_ok()
}
