//! What a language's tools offer for the whole project: Go modules and generators, Rust's test runner and linter, Swift
//! packages, npm.

use super::*;

impl Workspace {
    /// Continues with `config`, a TypeScript script that was built before the Node.js of its folder answered (the
    /// project was only just trusted) rebuilt once it has: `npx tsx` would ask to install a package nobody sees.
    /// `tool` shows meanwhile; a second start of the same configuration is ignored until the first one goes on.
    pub(super) fn when_node_known(
        &mut self,
        config: ide_run::RunConfig,
        tool: ToolId,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, ide_run::RunConfig, &mut Context<Self>) + 'static,
    ) {
        let interpreter = crate::exec::targets::trusted_node_interpreter(&self.backend);
        let Some(interpreter) = interpreter.filter(|_| crate::exec::targets::awaits_node_version(&config)) else {
            return then(self, config, cx);
        };
        if !self.scripts_waiting.insert(config.id.clone()) {
            return;
        }
        self.show_tool(tool, cx);
        let root = self.project.as_ref().map(|p| p.root.clone());
        let id = config.id.clone();
        cx.spawn(async move |this, cx| {
            let config =
                cx.background_spawn(async move { crate::exec::targets::with_node_version(config, interpreter) }).await;
            this.update(cx, |this, cx| {
                this.scripts_waiting.remove(&id);
                if this.project.as_ref().map(|p| &p.root) == root.as_ref() {
                    then(this, config, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Go Generate File / Package on the active editor's file.
    pub fn go_generate(&mut self, scope: crate::lang::go::golang::Scope, cx: &mut Context<Self>) {
        let path = self.active_editor(cx).map(|v| v.read(cx).path.clone());
        if let Some(config) = path.and_then(|p| crate::lang::go::golang::generate(&p, scope, &[])) {
            self.run_config(config, cx);
        }
    }

    /// Run golangci-lint: lints the project's Go module and lists its issues in Problems (Project Errors).
    pub fn golangci_lint(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return };
        let project = root.clone();
        let task = self.backend.call_trusted(cx, move |_, _| async move {
            tokio::task::spawn_blocking(move || crate::lang::go::golint::run(&root))
                .await
                .map_err(|e| ide_core::IdeError::unavailable(e.to_string()))?
        });
        let events = self.backend.events.clone();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok((issues, failed)) => {
                    if !failed.is_empty() {
                        let text: Vec<_> = failed.iter().map(|(_, m)| m.as_str()).collect();
                        this.notify(Level::Error, text.join("; "), cx);
                    }
                    let dirs: Vec<_> = failed.into_iter().map(|(d, _)| d).collect();
                    let gone = crate::lang::go::golint::remember(&project, &issues, &dirs);
                    let count: usize = issues.values().map(Vec::len).sum();
                    events.update(cx, |_, cx| {
                        let empty = gone.into_iter().map(|p| (p, Vec::new()));
                        for (path, items) in empty.chain(issues) {
                            let source = crate::lang::go::golint::SOURCE.to_owned();
                            cx.emit(BackendEvent::Ide(IdeEvent::Diagnostics { path: path.into(), source, items }));
                        }
                    });
                    if count > 0 {
                        this.problems()
                            .update(cx, |p, cx| p.set_tab(crate::code::analysis::problems::Tab::Project, cx));
                        this.show_tool(ToolId::Problems, cx);
                    } else if dirs.is_empty() {
                        this.notify(Level::Info, "golangci-lint found no issues", cx);
                    }
                }
                Err(e) => this.notify(Level::Error, e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    /// A `go mod` / `go work` command on the `go.mod` or `go.work` at `path`; Add Directory asks which one first.
    pub fn go_module(
        &mut self,
        op: crate::lang::go::golang::ModOp,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if op == crate::lang::go::golang::ModOp::Get {
            return self.add_go_module(Some(path), window, cx);
        }
        if op != crate::lang::go::golang::ModOp::Use {
            let Some(config) = crate::lang::go::golang::module_command(op, &path, None) else { return };
            if op != crate::lang::go::golang::ModOp::Tidy {
                return self.run_config(config, cx);
            }
            // The banner goes once tidy succeeded on the go.mod as saved when it started.
            let saved: Vec<_> = self
                .editors
                .read(cx)
                .tabs()
                .iter()
                .filter_map(|view| Some((view.downgrade(), view.read(cx).tidy_revision(&path)?)))
                .collect();
            let run = self.run_bar.read(cx).run().clone();
            self.show_tool(ToolId::Run, cx);
            cx.defer(move |cx| {
                run.update(cx, |r, cx| {
                    r.start_then(
                        config,
                        move |_, exit, cx| {
                            if exit.is_some_and(|e| e.code == Some(0)) {
                                for (view, revision) in saved {
                                    view.update(cx, |v, cx| v.tidy_done(&path, revision, cx)).ok();
                                }
                            }
                        },
                        cx,
                    )
                })
            });
            return;
        }
        let ws = cx.entity();
        let prompt = crate::ui::prompt::Prompt {
            title: "Add Directory to Go Workspace".into(),
            body: "Module directory: relative to go.work, or an absolute folder that holds a go.mod.".into(),
            input: Some("./".into()),
            choices: vec![
                crate::ui::prompt::Choice::new("Add", move |answer, _, cx| {
                    let config = answer.and_then(|d| crate::lang::go::golang::module_command(op, &path, Some(&d)));
                    if let Some(config) = config {
                        ws.update(cx, |w, cx| w.run_config(config, cx));
                    }
                })
                .primary(),
                crate::ui::prompt::Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Add Go Module…: the dialog that finds a module, picks its version and the `go.mod`, and runs `go get`.
    pub fn add_go_module(&mut self, from: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.as_ref() else { return };
        if !project.trusted {
            let root = project.root.clone();
            self.notify(
                Level::Warning,
                "Adding a Go module is off in restricted mode. Trust the project to add modules.",
                cx,
            );
            return self.ask_trust(root, window, cx);
        }
        crate::lang::go::goadd::open(self, from, window, cx);
    }

    /// Asks whether this project's Rust tests (gutter, Rerun Failed) run with `cargo test` or `cargo nextest run`.
    pub fn choose_rust_test_runner(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let nextest = crate::exec::targets::nextest(&self.backend.host, &self.backend.window);
        let set = |runner: &'static str, backend: Backend| {
            move |_: Option<String>, _: &mut Window, cx: &mut App| {
                backend
                    .call(cx, move |host, w| async move {
                        use ide_workspace::SettingsScope::Project;
                        let runner = serde_json::Value::from(runner).to_string();
                        ops::project::settings_set(&host, &w, Project, "languages.rust.testRunner".into(), runner)
                            .map(drop)
                    })
                    .detach();
            }
        };
        let prompt = Prompt {
            title: "Rust Test Runner".into(),
            body: crate::app::locale::message(
                "Gutter test runs and Rerun Failed use {runner} in this project. cargo nextest run needs cargo-nextest \
                 (cargo install cargo-nextest); doctests always run with cargo test.",
                "runner",
                if nextest { "cargo nextest run" } else { "cargo test" },
            ),
            input: None,
            choices: vec![
                Choice::new("cargo test", set("cargo", self.backend.clone())).primary_if(!nextest),
                Choice::new("cargo nextest run", set("nextest", self.backend.clone())).primary_if(nextest),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Asks whether rust-analyzer's diagnostics come from `cargo check` or `cargo clippy`, with which extra
    /// arguments, and whether the check runs on save.
    pub fn choose_rust_linter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rust = self.backend.effective().languages.rust;
        let clippy = rust.check_command == "clippy";
        let set = |values: Vec<(&'static str, serde_json::Value)>, backend: Backend| {
            move |args: Option<String>, _: &mut Window, cx: &mut App| {
                let mut values = values;
                if let Some(args) = args {
                    values.push(("checkArgs", args.trim().into()));
                }
                backend
                    .call(cx, move |host, w| async move {
                        use ide_workspace::SettingsScope::Project;
                        for (key, value) in values {
                            let key = format!("languages.rust.{key}");
                            ops::project::settings_set(&host, &w, Project, key, value.to_string())?;
                        }
                        Ok(())
                    })
                    .detach();
            }
        };
        let command = |name: &'static str| vec![("checkCommand", serde_json::Value::from(name))];
        let on_save = !rust.check_on_save;
        let prompt = Prompt {
            title: "Rust External Linter".into(),
            body: crate::app::locale::message(
                if rust.check_on_save {
                    "rust-analyzer shows the warnings of {tool} in this project each time a file is saved, and their suggested fixes \
                     under Show Context Actions. Extra arguments go after the command, for example -- -W clippy::pedantic."
                } else {
                    "rust-analyzer shows the warnings of {tool} in this project; it does not run on save, and their suggested fixes \
                     under Show Context Actions. Extra arguments go after the command, for example -- -W clippy::pedantic."
                },
                "tool",
                if clippy { "cargo clippy" } else { "cargo check" },
            ),
            input: Some(rust.check_args.clone()),
            choices: vec![
                Choice::new("Cargo Check", set(command("check"), self.backend.clone())).primary_if(!clippy),
                Choice::new("Clippy", set(command("clippy"), self.backend.clone())).primary_if(clippy),
                Choice::new(
                    if on_save { "Run on Save" } else { "Don't Run on Save" },
                    set(vec![("checkOnSave", on_save.into())], self.backend.clone()),
                ),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Resolve or Update Swift Packages: `swift package resolve|update` in a Run tab, in the folder of
    /// `path`, else of the active editor's `Package.swift`, else of the project's. When it ends, the run
    /// configurations and External Libraries are read again.
    pub fn swift_package(
        &mut self,
        operation: crate::lang::native::swift::PackageOperation,
        path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let root = self.project.as_ref().map(|p| p.root.clone());
        let path = path.or_else(|| self.editors.read(cx).active().map(|d| d.read(cx).path.clone()));
        let config = crate::lang::native::swift::package_manifest(path.as_deref(), root.as_deref())
            .and_then(|manifest| crate::lang::native::swift::package_command(operation, &manifest));
        let Some(config) = config else {
            return self.notify(
                Level::Warning,
                "No Package.swift found. Open a Package.swift, or a project with one in its root folder.",
                cx,
            );
        };
        self.show_tool(ToolId::Run, cx);
        let (run, tree) = (self.run_bar.read(cx).run().clone(), self.tree.clone());
        let package = config.cwd.clone();
        cx.defer(move |cx| {
            run.update(cx, |r, cx| {
                r.start_then(
                    config,
                    move |r, _, cx| {
                        r.reload(cx);
                        if let Some(package) = package {
                            tree.update(cx, |t, cx| t.swift_resolved(package.0, cx));
                        }
                    },
                    cx,
                )
            })
        });
    }

    /// A trusted project's npm packages that are missing or older than package.json: offer to install them.
    /// `changed` limits the check to the packages of the changed manifests and lockfiles.
    pub(super) fn check_npm_install(&mut self, changed: Option<Vec<PathBuf>>, cx: &mut Context<Self>) {
        if self.remote.is_some() {
            return;
        }
        let Some(root) = self.project.as_ref().filter(|p| p.trusted).map(|p| p.root.clone()) else { return };
        let project = self.backend.host.project(&self.backend.window).ok();
        let manager = project.map(|p| p.settings.read_effective(|s| s.languages.node.package_manager.clone()));
        let task = cx.background_spawn({
            let root = root.clone();
            async move {
                let found = crate::lang::web::npm::npminstall::check(&root, changed.as_deref());
                crate::lang::web::npm::npminstall::with_manager(found, manager.as_deref().unwrap_or_default())
            }
        });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            this.update(cx, |this, cx| {
                if this.project.as_ref().is_none_or(|p| p.root != root) {
                    return;
                }
                type Action = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;
                for pending in found.into_iter().filter(crate::lang::web::npm::npminstall::take_new) {
                    let ws = cx.entity().downgrade();
                    let config = crate::lang::web::npm::npminstall::install_config(&pending.root, pending.manager);
                    let install: Action = std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
                        ws.update(cx, |w, cx| w.run_config(config.clone(), cx)).ok();
                    });
                    let text = crate::lang::web::npm::npminstall::message(&pending, &root);
                    let ignore: Action = std::rc::Rc::new(move |_: &mut Window, _: &mut App| {
                        crate::lang::web::npm::npminstall::ignore(&pending)
                    });
                    let topic =
                        crate::config::mutes::Topic { key: "npm-install".into(), name: "Install npm packages".into() };
                    let actions = vec![("Install", install), ("Ignore", ignore)];
                    crate::config::mutes::offer(&this.overlay, &this.backend, topic, Level::Warning, text, actions, cx);
                }
            })
            .ok();
        })
        .detach();
    }
}
