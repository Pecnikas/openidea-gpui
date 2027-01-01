//! CMake in the run configurations: configuring projects, profiles, and the targets that come from it.

use super::*;

impl Run {
    /// CLion loads a CMake project by itself: each root configure whose build directory CMake never described runs once
    /// in the background (web: `reloadCMakeProjects`), and its targets show up when it is done. A failed configure
    /// is not repeated until its command changes.
    pub(super) fn configure_cmake_projects(&mut self, cx: &mut Context<Self>) {
        let root = self.key.as_ref().map(|k| k.0.to_string_lossy().into_owned()).unwrap_or_default();
        let pending: Vec<RunConfig> = self
            .configs
            .iter()
            .filter(|c| cmake::configures_itself(c))
            .filter(|c| !self.tabs.iter().any(|t| t.config.id == c.id && t.exit.is_none()))
            .filter(|c| self.configured.insert(cmake::configure_key(&root, c)))
            .cloned()
            .collect();
        for config in pending {
            // Meson's introspection files are not reported by the file watcher: the targets are read again once
            // the setup is done.
            let done: Option<Done> = (config.kind == "meson").then(|| {
                Box::new(|this: &mut Run, ok: bool, cx: &mut Context<Run>| {
                    if ok {
                        this.reload(cx);
                    }
                }) as Done
            });
            self.start_job(config, Job { quiet: true, done, ..Job::default() }, cx);
        }
    }

    /// Settings › CMake and › Toolchains as the configurations were last detected with: the profiles, presets
    /// and toolchains, not the active profile (the switcher reloads by itself).
    pub(super) fn cmake_settings(&self) -> Option<String> {
        let settings = self.backend.host.project(&self.backend.window).ok()?.settings.effective();
        let cmake = &settings.cmake;
        serde_json::to_string(&(&cmake.profiles, cmake.ignore_presets, &cmake.enabled_presets, &settings.toolchains))
            .ok()
    }

    /// A change of the CMake profiles or toolchains (Settings, or a hand edit of `settings.toml`) detects the
    /// configurations again and configures the active profile's CMake projects with the new options.
    /// Whether they changed (and the configurations are being detected again).
    pub(super) fn cmake_settings_changed(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(before) = self.cmake_settings.clone() else { return false };
        if self.cmake_settings() == Some(before) {
            return false;
        }
        self.reconfigure = true;
        self.reload(cx);
        true
    }

    pub(super) fn configure_all_cmake_projects(&mut self, cx: &mut Context<Self>) {
        let root = self.key.as_ref().map(|k| k.0.to_string_lossy().into_owned()).unwrap_or_default();
        let configures: Vec<RunConfig> =
            cmake::configure_configs(&self.configs).into_iter().filter(|c| !self.is_running(&c.id)).cloned().collect();
        for config in configures {
            self.configured.insert(cmake::configure_key(&root, &config));
            self.start_job(config, Job { quiet: true, ..Job::default() }, cx);
        }
    }

    /// A CMake configure runs or has just ended.
    fn configuring(&self) -> bool {
        let running = self
            .tabs
            .iter()
            .any(|t| t.exit.is_none() && !cmake::configure_configs(std::slice::from_ref(&t.config)).is_empty());
        running || self.configure_ended.is_some_and(|at| at.elapsed() < CONFIGURE_SETTLE)
    }

    pub(super) fn cmake_build_dirs(&self) -> Vec<String> {
        let root = self.key.as_ref().map(|k| k.0.to_string_lossy().into_owned()).unwrap_or_default();
        cmake::configure_configs(&self.configs).into_iter().map(|c| cmake::build_directory(c, &root)).collect()
    }

    /// Configures again for changed project files. While a configure runs, or right after it, they may be its own work:
    /// then only for a file with other content than at its last change.
    pub(super) fn cmake_files_changed(&mut self, changed: Vec<PathBuf>, cx: &mut Context<Self>) {
        let own = self.configuring();
        let read = cx.background_executor().spawn(async move {
            let content = |p: &PathBuf| {
                use std::hash::{DefaultHasher, Hash, Hasher};
                let mut hasher = DefaultHasher::new();
                std::fs::read(p).ok()?.hash(&mut hasher);
                Some(hasher.finish())
            };
            changed.into_iter().map(|p| (content(&p), p)).collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let files = read.await;
            this.update(cx, |this, cx| {
                let mut edited = false;
                for (content, path) in files {
                    edited |= this.cmake_files.insert(path, content) != Some(content);
                }
                if !own {
                    (this.cmake_follow_ups, this.cmake_edited) = (0, false);
                } else if edited {
                    this.cmake_edited = true;
                } else {
                    return;
                }
                this.schedule_cmake_reload(cx);
            })
            .ok();
        })
        .detach();
    }

    /// An edit of a `CMakeLists.txt` configures the project again in the background, once for a burst of saves,
    /// as CLion reloads a CMake project on its changes. It waits for a configure that runs: that one may have read the
    /// file before the edit.
    fn schedule_cmake_reload(&mut self, cx: &mut Context<Self>) {
        self.cmake_serial += 1;
        let serial = self.cmake_serial;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(CMAKE_RELOAD_AFTER).await;
                match this.read_with(cx, |this, _| this.cmake_serial == serial && this.configuring()) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(_) => return,
                }
            }
            this.update(cx, |this, cx| {
                if this.cmake_serial != serial || !this.trusted(cx) {
                    return;
                }
                if this.cmake_edited {
                    if this.cmake_follow_ups == CMAKE_FOLLOW_UPS {
                        let text = "The CMake files changed during each of the last configures. Reload the CMake project to use the last change.";
                        let warn = |w: &mut Workspace, cx: &mut Context<Workspace>| {
                            w.notify(crate::ui::prompt::Level::Warning, text, cx)
                        };
                        this.workspace.update(cx, warn).ok();
                        return;
                    }
                    this.cmake_follow_ups += 1;
                    this.cmake_edited = false;
                }
                let configures: Vec<RunConfig> = cmake::configure_configs(&this.configs)
                    .into_iter()
                    .filter(|c| !this.is_running(&c.id))
                    .cloned()
                    .collect();
                for config in configures {
                    this.start_job(config, Job { quiet: true, ..Job::default() }, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// clangd reads the active CMake profile's `compile_commands.json` (`--compile-commands-dir`, given when it starts):
    /// another profile, or the first configure of the active one, starts this window's clangd again.
    pub(super) fn restart_clangd(&mut self, cx: &mut Context<Self>) {
        self.clangd_restarts += 1;
        let task = self.backend.call_trusted(cx, |host, w| async move {
            for server in ops::lsp::lsp_servers(&host, &w)?.into_iter().filter(|s| s.name == "clangd") {
                ops::lsp::lsp_restart(&host, &w, server.id).await.ok();
            }
            Ok(())
        });
        cx.spawn(async move |_, _| task.await.ok()).detach();
    }

    pub fn clangd_restarts(&self) -> usize {
        self.clangd_restarts
    }

    /// The CMake profile the configurations come from, when the project has profiles or presets.
    pub fn cmake_profile(&self) -> Option<&str> {
        cmake::active_profile(&self.configs)
    }

    /// Makes `name` the active CMake profile (CLion's profile switcher): the configurations are detected again from it.
    pub fn select_cmake_profile(&mut self, name: String, cx: &mut Context<Self>) {
        let value = serde_json::Value::String(name).to_string();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let scope = ide_workspace::settings::SettingsScope::Project;
            ops::project::settings_set(&host, &w, scope, "cmake.activeProfile".into(), value).map(drop)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(()) => this.reload(cx),
                Err(e) => this.tell(format!("Cannot change the CMake profile: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Whether the project has a Makefile (its targets are detected as `make` configurations).
    pub fn has_makefile(&self) -> bool {
        self.configs.iter().any(|c| c.kind == "make")
    }

    /// Build › Generate Compilation Database (CLion's Makefile project import): the project's `compile_commands.json`
    /// for clangd, which the host restarts on it.
    pub fn generate_compile_database(&mut self, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, |host, w| async move {
            ops::build::build_compile_database(&host, &w, ide_core::RequestId::next()).await
        });
        let workspace = self.workspace.clone();
        cx.spawn(async move |_, cx| {
            let (level, text) = match task.await {
                Ok(db) => (
                    crate::ui::prompt::Level::Info,
                    format!("Compilation database written: {} ({} files)", db.path.display(), db.entries),
                ),
                Err(e) => (
                    crate::ui::prompt::Level::Error,
                    format!("Cannot generate the compilation database: {}", e.message),
                ),
            };
            workspace.update(cx, |w, cx| w.notify(level, text, cx)).ok();
        })
        .detach();
    }

    /// Whether the project has CMake projects to reload (the configure configurations of the active profile).
    pub fn has_cmake(&self) -> bool {
        !cmake::configure_configs(&self.configs).is_empty()
    }

    /// Build › CMake › Reload CMake Project, and Reset Cache and Reload Project with `reset` (web: `reloadCMakeProject`):
    /// configures each CMake project again, which refreshes its targets and `compile_commands.json`. A reset first
    /// deletes `CMakeCache.txt` and `CMakeFiles` and keeps the build type the cache held.
    pub fn reload_cmake(&mut self, reset: bool, cx: &mut Context<Self>) {
        let configures: Vec<RunConfig> = cmake::configure_configs(&self.configs).into_iter().cloned().collect();
        if configures.is_empty() {
            return self.tell("There is no CMake project to reload.".into(), cx);
        }
        if !reset {
            return configures.into_iter().for_each(|c| self.start(c, cx));
        }
        let root = self.key.as_ref().map(|k| k.0.to_string_lossy().into_owned()).unwrap_or_default();
        let dirs: Vec<String> = configures.iter().map(|c| cmake::build_directory(c, &root)).collect();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let mut types = Vec::new();
            for dir in dirs {
                types.push(ops::build::cmake_reset_cache(&host, &w, dir).await?);
            }
            Ok(types)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(types) => {
                    for (config, build_type) in configures.into_iter().zip(types) {
                        this.start(cmake::with_build_type(config, &build_type), cx);
                    }
                }
                Err(e) => this.tell(format!("Cannot reset the CMake cache: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }
}
