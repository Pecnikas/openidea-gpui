//! Deployment servers: uploading, synchronizing, SSH sign-in and the Remote Host tool window.

use super::*;

const DEPLOYMENT: &str = "deployment";
const SSH_CONFIGS: &str = "ssh.configs";

/// The password and whether to save it; `None` when cancelled.
type Password = Option<(String, bool)>;

/// A question for the password of a server, and who waits for the answer.
pub(super) struct PasswordRequest {
    title: String,
    view: Entity<crate::infra::deploy::PasswordPrompt>,
    waiting: Vec<futures::channel::oneshot::Sender<Password>>,
}

impl Workspace {
    /// The deployment settings in force for this window (the project's over the global ones), of the project's machine.
    pub fn deployment_settings(&self) -> ide_core::remote_settings::DeploymentSettings {
        self.backend.project_value(DEPLOYMENT, |s| s.deployment.clone())
    }

    /// The credential prompts of `ssh`, `git` and `svn` waiting for an answer.
    pub fn askpass(&self) -> &Entity<crate::infra::askpass::Askpass> {
        &self.askpass
    }

    /// Shows `view` as the window's modal dialog (Create Test), focusing `focus`; [`Self::close_dialog`] gives the focus back.
    pub fn show_dialog(
        &mut self,
        view: AnyView,
        focus: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_deploy_dialog(view, focus, window, cx);
    }

    pub fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_deploy_dialog(window, cx);
    }

    /// The open deployment dialog, when it is a `T`.
    pub fn deploy_dialog<T: 'static>(&self) -> Option<Entity<T>> {
        self.deploy_dialog.clone()?.downcast::<T>().ok()
    }

    fn show_deploy_dialog(
        &mut self,
        view: AnyView,
        focus: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.deploy_dialog.is_none() {
            self.deploy_restore = window.focused(cx);
        }
        self.deploy_dialog = Some(view);
        if let Some(focus) = focus {
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    fn close_deploy_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.deploy_dialog = None;
        if let Some(focus) = self.deploy_restore.take() {
            window.focus(&focus, cx);
        }
        // A question that waited for this dialog, or that it covered.
        if let Some(view) = self.passwords.first().map(|p| p.view.clone()) {
            view.update(cx, |v, cx| v.input.update(cx, |i, cx| i.focus(window, cx)));
            self.show_deploy_dialog(view.into(), None, window, cx);
        }
        cx.notify();
    }

    /// The SSH configurations of the machine that connects: the project's.
    pub(crate) fn ssh_configurations(&self) -> Vec<ide_core::remote_settings::SshConfiguration> {
        self.backend.project_value(SSH_CONFIGS, |s| s.ssh.configs.clone())
    }

    /// How the SSH configuration (or FTP server) `key` signs in, and the `user@host` it names.
    fn ssh_login(&self, key: &str) -> (ide_core::remote_settings::SshAuth, String) {
        self.ssh_configurations()
            .into_iter()
            .find(|c| c.id == key)
            .map(|c| (c.auth, c.label()))
            .unwrap_or((ide_core::remote_settings::SshAuth::Password, key.to_owned()))
    }

    /// Runs remote work for the SSH configuration (or FTP server) `key`; an unknown host key or a missing or wrong
    /// password is asked about and the work tried again.
    pub fn with_ssh<T: Send + 'static>(
        &mut self,
        key: String,
        run: impl Fn(&Backend, &mut App) -> Task<ide_core::IdeResult<T>> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<ide_core::IdeResult<T>> {
        use crate::infra::deploy::Remedy;
        let backend = self.backend.clone();
        let closed = |_| ide_core::IdeError::cancelled();
        cx.spawn_in(window, async move |this, cx| {
            let mut attempt = 0;
            loop {
                let result = cx.update(|_, cx| run(&backend, cx)).map_err(closed)?.await;
                let Err(error) = &result else { return result };
                let message = error.message.clone();
                attempt += 1;
                let (auth, login) = this.read_with(cx, |w, _| w.ssh_login(&key)).map_err(closed)?;
                match crate::infra::deploy::remedy(error, auth) {
                    _ if attempt > 3 => return result,
                    Some(Remedy::TrustHostKey) => {
                        let asked = this
                            .update_in(cx, |w, window, cx| w.ask_trust_host(message, window, cx))
                            .map_err(closed)?;
                        if !asked.await.unwrap_or(false) {
                            return result;
                        }
                        let key = key.clone();
                        let trust = cx
                            .update(|_, cx| {
                                backend
                                    .call(cx, move |host, _| async move { ops::ssh::ssh_trust_host(&host, key).await })
                            })
                            .map_err(closed)?;
                        // Another request may have trusted it first: try again either way.
                        trust.await.ok();
                    }
                    Some(Remedy::Secret) => {
                        let title = format!("Password for {login}");
                        let asked = this
                            .update_in(cx, |w, window, cx| w.ask_password(title, Some(message), window, cx))
                            .map_err(closed)?;
                        let Ok(Some((secret, save))) = asked.await else { return result };
                        let key = key.clone();
                        let set = cx
                            .update(|_, cx| {
                                backend.call(cx, move |host, w| async move {
                                    ops::ssh::ssh_set_secret(&host, &w, key, Some(secret), save).await;
                                    Ok(())
                                })
                            })
                            .map_err(closed)?;
                        set.await?;
                    }
                    None => return result,
                }
            }
        })
    }

    fn ask_trust_host(
        &mut self,
        message: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> futures::channel::oneshot::Receiver<bool> {
        let (tx, rx) = futures::channel::oneshot::channel();
        let prompt = Prompt {
            title: "Unknown Host Key".into(),
            body: message,
            input: None,
            choices: vec![
                Choice::cancel(),
                Choice::new("Trust and Connect", move |_, _, _| {
                    tx.send(true).ok();
                })
                .grant(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        rx
    }

    /// Asks for a password. Remote Host and an upload may need one at the same time: for the same server both get the
    /// one answer, for another one the question comes after the first.
    fn ask_password(
        &mut self,
        title: String,
        error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> futures::channel::oneshot::Receiver<Password> {
        let (tx, rx) = futures::channel::oneshot::channel();
        if let Some(asked) = self.passwords.iter_mut().find(|p| p.title == title) {
            asked.waiting.push(tx);
            return rx;
        }
        let view = cx.new(|cx| crate::infra::deploy::PasswordPrompt::new(title.clone(), error, window, cx));
        cx.subscribe_in(&view, window, |this, view, event: &crate::infra::deploy::PasswordEvent, window, cx| {
            let crate::infra::deploy::PasswordEvent::Answer(answer) = event;
            let Some(at) = this.passwords.iter().position(|p| p.view == *view) else { return };
            for waiting in this.passwords.remove(at).waiting {
                waiting.send(answer.clone()).ok();
            }
            this.close_deploy_dialog(window, cx);
        })
        .detach();
        self.passwords.push(PasswordRequest { title, view: view.clone(), waiting: vec![tx] });
        if self.passwords.len() == 1 {
            self.show_deploy_dialog(view.into(), None, window, cx);
        }
        rx
    }

    /// The files Upload acts on: the Project view's selection while it has the focus, else the active editor's file.
    pub fn deploy_targets(&self, window: &Window, cx: &App) -> Vec<PathBuf> {
        let tree = self.tree.read(cx);
        if tree.focus_handle(cx).contains_focused(window, cx) && !tree.selection().is_empty() {
            return tree.selection();
        }
        if let Some(key) = self.editors.read(cx).front_extra() {
            let notebook = self
                .editors
                .read(cx)
                .extra(&key)
                .and_then(|v| v.downcast::<crate::lang::py::notebook::NotebookView>().ok());
            return notebook.map(|n| vec![n.read(cx).path.clone()]).unwrap_or_default();
        }
        match self.active_editor(cx) {
            Some(view) => vec![view.read(cx).path.clone()],
            None => tree.selection(),
        }
    }

    /// Runs `then` with the server Upload and Sync use, or says why there is none. A project on another machine is
    /// asked for it each time: files must not go to one that was the default before.
    pub(crate) fn with_deploy_server(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, ide_core::remote_settings::DeploymentServer, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if !self.backend.is_remote() {
            let settings = self.deployment_settings();
            if let Some(server) = self.default_server(&settings, cx) {
                then(self, server, window, cx);
            }
            return;
        }
        let settings = self.backend.current_project_value(DEPLOYMENT, cx);
        cx.spawn_in(window, async move |this, cx| {
            let settings = settings.await;
            this.update_in(cx, |this, window, cx| match settings {
                Ok(settings) => {
                    if let Some(server) = this.default_server(&settings, cx) {
                        then(this, server, window, cx);
                    }
                }
                Err(e) => this.notify(Level::Error, e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    fn default_server(
        &mut self,
        settings: &ide_core::remote_settings::DeploymentSettings,
        cx: &mut Context<Self>,
    ) -> Option<ide_core::remote_settings::DeploymentServer> {
        if let Some(server) = crate::infra::deploy::default_server(settings) {
            return Some(server.clone());
        }
        let text = if settings.servers.is_empty() {
            "No deployment servers: add one with Tools \u{203a} Deployment \u{203a} Configuration\u{2026}"
        } else {
            "Choose the default deployment server in Tools \u{203a} Deployment \u{203a} Configuration\u{2026}"
        };
        self.notify(Level::Warning, text, cx);
        None
    }

    pub fn upload_to_default_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self.deploy_targets(window, cx);
        if paths.is_empty() {
            return self.notify(Level::Info, "Select files in the Project view or open a file in the editor", cx);
        }
        self.with_deploy_server(window, cx, move |this, server, window, cx| {
            this.upload_to(server, paths, None, window, cx)
        });
    }

    /// Uploads `paths` to `server`: as they are on disk, or as they were in the commit `revision`.
    pub fn upload_to(
        &mut self,
        server: ide_core::remote_settings::DeploymentServer,
        paths: Vec<PathBuf>,
        revision: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (id, name, files) = (server.id.clone(), server.name.clone(), crate::infra::deploy::ipc(&paths));
        let (shown, of) = (id.clone(), revision.clone());
        let task = self.with_ssh(
            crate::infra::deploy::secret_key(&server),
            move |backend, cx| {
                let (files, id, revision) = (files.clone(), id.clone(), revision.clone());
                backend.call_trusted(cx, move |host, w| async move {
                    let request = ide_core::RequestId::next();
                    let Some(revision) = revision else {
                        return ops::deploy::deploy_upload(&w, &host, files, Some(id), request).await;
                    };
                    let of = |path| ops::deploy::RevisionFile { path, revision: Some(revision.clone()) };
                    let files = files.into_iter().map(of).collect();
                    ops::deploy::deploy_upload_revisions(&w, &host, files, Some(id), request).await
                })
            },
            window,
            cx,
        );
        cx.spawn(async move |this, cx| {
            let result = task.await.and_then(|r| crate::infra::deploy::failure(&r).map_or(Ok(r), Err));
            this.update(cx, |this, cx| match result {
                Ok(report) => {
                    this.uploaded(report, &name, of, cx);
                    this.remote_host_panel().update(cx, |p, cx| {
                        if p.server.as_deref() == Some(shown.as_str()) {
                            p.refresh(cx)
                        }
                    });
                }
                Err(e) => this.notify(Level::Error, format!("Upload to {name} failed: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }

    pub fn sync_with_deployed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return };
        self.with_deploy_server(window, cx, move |this, server, window, cx| this.sync_paths(server, root, window, cx));
    }

    /// Compares `path` of the project with `server` and lists what differs.
    pub(crate) fn sync_paths(
        &mut self,
        server: ide_core::remote_settings::DeploymentServer,
        root: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (id, name) = (server.id.clone(), server.name.clone());
        let task = self.with_ssh(
            crate::infra::deploy::secret_key(&server),
            move |backend, cx| {
                let (path, id) = (ide_core::IpcPath::from(root.as_path()), id.clone());
                backend.call_trusted(cx, move |host, w| async move {
                    ops::deploy::deploy_compare(&w, &host, path, Some(id), ide_core::RequestId::next()).await
                })
            },
            window,
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(entries) => this.open_sync_dialog(server, entries, window, cx),
                Err(e) => this.notify(Level::Error, format!("Sync with {name} failed: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }

    fn open_sync_dialog(
        &mut self,
        server: ide_core::remote_settings::DeploymentServer,
        entries: Vec<ide_remote::SyncEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.new(|cx| crate::infra::deploy::SyncDialog::new(server.name.clone(), entries, cx));
        let focus = view.read(cx).focus_handle();
        cx.subscribe_in(&view, window, move |this, view, event: &crate::infra::deploy::SyncEvent, window, cx| {
            match event {
                crate::infra::deploy::SyncEvent::Close => this.close_deploy_dialog(window, cx),
                crate::infra::deploy::SyncEvent::Run(steps) => {
                    this.run_sync(server.clone(), steps.clone(), view.clone(), window, cx)
                }
            }
        })
        .detach();
        self.show_deploy_dialog(view.into(), Some(focus), window, cx);
    }

    fn run_sync(
        &mut self,
        server: ide_core::remote_settings::DeploymentServer,
        steps: Vec<ide_remote::SyncStep>,
        view: Entity<crate::infra::deploy::SyncDialog>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (id, name) = (server.id.clone(), server.name.clone());
        let shown = id.clone();
        let task = self.with_ssh(
            crate::infra::deploy::secret_key(&server),
            move |backend, cx| {
                let (steps, id) = (steps.clone(), id.clone());
                backend.call_trusted(cx, move |host, w| async move {
                    ops::deploy::deploy_sync(&w, &host, steps, Some(id), ide_core::RequestId::next()).await
                })
            },
            window,
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                let error = match result {
                    Ok(report) if report.errors.is_empty() => {
                        this.notify(
                            Level::Info,
                            crate::infra::deploy::report_text("synchronized with", &report, &name),
                            cx,
                        );
                        if this.deploy_dialog::<crate::infra::deploy::SyncDialog>().is_some_and(|d| d == view) {
                            this.close_deploy_dialog(window, cx);
                        }
                        this.remote_host_panel().update(cx, |p, cx| {
                            if p.server.as_deref() == Some(shown.as_str()) {
                                p.refresh(cx)
                            }
                        });
                        return;
                    }
                    Ok(report) => crate::infra::deploy::report_text("synchronized with", &report, &name),
                    Err(e) => e.message,
                };
                view.update(cx, |v, cx| {
                    v.running = false;
                    v.error = Some(error);
                    cx.notify();
                });
            })
            .ok();
        })
        .detach();
    }

    pub fn deployment_configuration(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.deployment_settings();
        let view = cx.new(|cx| crate::infra::deploy::ConfigDialog::new(&settings, window, cx));
        cx.subscribe_in(&view, window, |this, view, event: &crate::infra::deploy::ConfigEvent, window, cx| {
            use crate::infra::deploy::ConfigEvent as E;
            let task = match event.clone() {
                E::Add(form) => return this.add_deployment_server(&form, view, cx),
                E::Remove(id) => this.change_deployment(cx, move |d| {
                    d.servers.retain(|s| s.id != id);
                    d.groups.iter_mut().for_each(|g| g.servers.retain(|s| *s != id));
                    if d.default_server == id {
                        d.default_server.clear();
                    }
                }),
                E::SetDefault(id) => this.change_deployment(cx, move |d| d.default_server = id),
                E::AddGroup(name) => this.change_deployment(cx, move |d| {
                    // The default is a server or a group by id: the two kinds never share one.
                    let taken: Vec<String> =
                        d.groups.iter().map(|g| &g.id).chain(d.servers.iter().map(|s| &s.id)).cloned().collect();
                    let id = crate::infra::deploy::new_id(&format!("group-{name}"), &taken);
                    let group = ide_core::remote_settings::DeploymentGroup { id, name, servers: vec![] };
                    d.groups.push(group);
                }),
                E::RemoveGroup(id) => this.change_deployment(cx, move |d| {
                    d.groups.retain(|g| g.id != id);
                    if d.default_server == id {
                        d.default_server.clear();
                    }
                }),
                E::Member { group, server, on } => this.change_deployment(cx, move |d| {
                    for g in d.groups.iter_mut().filter(|g| g.id == group) {
                        g.servers.retain(|s| *s != server);
                        if on {
                            g.servers.push(server.clone());
                        }
                    }
                }),
                E::WarnOnOverwrite(on) => this.change_deployment(cx, move |d| d.warn_on_overwrite = on),
                E::Close => return this.close_deploy_dialog(window, cx),
            };
            this.show_deployment_change(view.clone(), task, cx);
        })
        .detach();
        self.show_deploy_dialog(view.into(), None, window, cx);
    }

    /// Writes what `change` changed of the deployment servers: to the project's settings when a project is open.
    fn change_deployment(
        &mut self,
        cx: &App,
        change: impl FnOnce(&mut ide_core::remote_settings::DeploymentSettings) + Send + 'static,
    ) -> Task<ide_core::IdeResult<()>> {
        let changed = move |before: ide_core::remote_settings::DeploymentSettings| {
            let mut after = before.clone();
            change(&mut after);
            let values = [
                ("deployment.servers", after.servers != before.servers, serde_json::json!(after.servers)),
                ("deployment.groups", after.groups != before.groups, serde_json::json!(after.groups)),
                (
                    "deployment.defaultServer",
                    after.default_server != before.default_server,
                    after.default_server.clone().into(),
                ),
                (
                    "deployment.warnOnOverwrite",
                    after.warn_on_overwrite != before.warn_on_overwrite,
                    after.warn_on_overwrite.into(),
                ),
            ];
            values
                .into_iter()
                .filter(|(_, changed, _)| *changed)
                .map(|(key, _, value)| (key, value))
                .collect::<Vec<_>>()
        };
        if self.project.is_some() {
            return self.backend.change_project(DEPLOYMENT, changed, cx);
        }
        let values = changed(self.backend.effective().deployment);
        self.backend.call(cx, move |host, w| async move {
            let scope = ide_workspace::SettingsScope::Global;
            for (key, value) in values {
                ops::project::settings_set(&host, &w, scope, key.into(), value.to_string())?;
            }
            Ok(())
        })
    }

    fn show_deployment_change(
        &mut self,
        view: Entity<crate::infra::deploy::ConfigDialog>,
        task: Task<ide_core::IdeResult<()>>,
        cx: &mut Context<Self>,
    ) {
        self.storing_servers += 1;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.storing_servers -= 1;
                this.deployment_changed(&view, result, cx)
            })
            .ok();
        })
        .detach();
    }

    /// Shows the servers after a change, or why it failed.
    fn deployment_changed(
        &mut self,
        view: &Entity<crate::infra::deploy::ConfigDialog>,
        result: ide_core::IdeResult<()>,
        cx: &mut Context<Self>,
    ) {
        if let Err(e) = result {
            view.update(cx, |v, cx| {
                v.error = Some(e.message);
                cx.notify();
            });
        }
        let settings = self.deployment_settings();
        view.update(cx, |v, cx| v.set_servers(&settings, cx));
        self.sync_remote_host(cx);
    }

    /// Shows the servers and SSH configurations of the settings in Remote Host. Not while a change is stored setting by
    /// setting: the SSH configuration of an added server comes first, and Remote Host would show that host instead.
    pub(super) fn sync_remote_host(&mut self, cx: &mut Context<Self>) {
        if self.storing_servers > 0 {
            return;
        }
        let (servers, ssh) = (self.deployment_settings(), self.ssh_configurations());
        self.remote_host_panel().update(cx, |p, cx| p.set_settings(&servers, &ssh, cx));
        if let Some(dialog) = self.deploy_dialog::<crate::infra::deploy::ConfigDialog>() {
            dialog.update(cx, |d, cx| d.set_servers(&servers, cx));
        }
    }

    /// Adds the server of the form once its password is stored, so that connecting to it finds the password.
    fn add_deployment_server(
        &mut self,
        form: &crate::infra::deploy::ServerForm,
        view: &Entity<crate::infra::deploy::ConfigDialog>,
        cx: &mut Context<Self>,
    ) {
        let configs = self.ssh_configurations();
        let ssh_ids: Vec<String> = configs.iter().map(|c| c.id.clone()).collect();
        let server_ids: Vec<String> = self.deployment_settings().servers.iter().map(|s| s.id.clone()).collect();
        let (ssh, server) = crate::infra::deploy::server_from(form, &ssh_ids, &server_ids);
        let (id, password, save) = (ssh.id.clone(), form.password.clone(), form.save_password);
        let stored = (!password.is_empty()).then(|| {
            self.backend.call(cx, move |host, w| async move {
                ops::ssh::ssh_set_secret(&host, &w, id, Some(password), save).await;
                Ok(())
            })
        });
        let view = view.clone();
        cx.spawn(async move |this, cx| {
            if let Some(stored) = stored {
                stored.await.ok();
            }
            this.update(cx, |this, cx| {
                let task = this.store_deployment_server(ssh, server, cx);
                this.show_deployment_change(view, task, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Stores the SSH configuration and its SFTP server; the first server becomes the default.
    fn store_deployment_server(
        &mut self,
        ssh: ide_core::remote_settings::SshConfiguration,
        server: ide_core::remote_settings::DeploymentServer,
        cx: &mut Context<Self>,
    ) -> Task<ide_core::IdeResult<()>> {
        let added = self.backend.call(cx, move |host, w| async move { ops::ssh::ssh_add_config(&host, &w, ssh).await });
        cx.spawn(async move |this, cx| {
            added.await?;
            let listed = this.update(cx, |this, cx| {
                let remote = this.backend.is_remote();
                remote.then(|| this.backend.current_project_value::<serde_json::Value>(SSH_CONFIGS, cx))
            });
            if let Ok(Some(listed)) = listed {
                listed.await?;
            }
            let stored = this.update(cx, |this, cx| {
                this.change_deployment(cx, move |d| {
                    if d.servers.is_empty() && d.default_server.is_empty() {
                        d.default_server = server.id.clone();
                    }
                    d.servers.push(server);
                })
            });
            stored.map_err(|_| ide_core::IdeError::cancelled())?.await
        })
    }

    /// The root of a server and its entries, for the Remote Host tool window; an empty id only takes the servers.
    pub(super) fn remote_host_load(&mut self, server: String, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.deployment_settings();
        let panel = self.remote_host_panel();
        let generation = panel.read(cx).generation();
        if server.is_empty() {
            let ssh = self.ssh_configurations();
            panel.update(cx, |p, cx| p.set_settings(&settings, &ssh, cx));
            return;
        }
        let Some(target) = panel.read(cx).targets.iter().find(|t| t.id() == server).cloned() else { return };
        let folder = panel.read(cx).folder.clone().unwrap_or_else(|| "~".to_owned());
        let task = self.with_ssh(
            target.secret_key(),
            move |backend, cx| {
                let (target, connection, folder) = (target.clone(), target.connection(), folder.clone());
                backend.call_trusted(cx, move |host, w| async move {
                    let root = match target {
                        crate::infra::deploy::HostTarget::Deployment(server) => {
                            ops::deploy::deploy_server_root(&w, &host, server.id).await?
                        }
                        crate::infra::deploy::HostTarget::Ssh(_) => {
                            let root = ops::deploy::remote_resolve_root(&host, connection.clone(), folder).await?;
                            ide_remote::DeploymentRoot { root, mappings: Vec::new() }
                        }
                    };
                    let entries = ops::deploy::remote_list(&host, connection, root.root.clone()).await?;
                    Ok((root, entries))
                })
            },
            window,
            cx,
        );
        cx.spawn(async move |_, cx| {
            let result = task.await;
            panel.update(cx, |p, cx| p.loaded(&server, generation, result, cx));
        })
        .detach();
    }

    /// Opens a remote file: a local copy in the editor.
    pub(super) fn remote_host_open(
        &mut self,
        server: String,
        entry: ide_ssh::RemoteEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = self.remote_host_panel();
        let Some(target) = panel.read(cx).targets.iter().find(|t| t.id() == server).cloned() else { return };
        let connection = target.connection();
        let task = self.with_ssh(
            target.secret_key(),
            move |backend, cx| {
                let (connection, path) = (connection.clone(), entry.path.clone());
                backend.call_trusted(cx, move |host, _| async move {
                    ops::deploy::remote_open(&host, connection, path).await
                })
            },
            window,
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(path) => this.open_file(path.to_path_buf(), None, window, cx),
                Err(e) => this.notify(Level::Error, format!("Cannot open the remote file: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }
}
