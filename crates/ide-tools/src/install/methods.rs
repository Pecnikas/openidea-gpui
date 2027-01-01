//! Installing and removing a tool, by the method its definition names.

use crate::*;

/// How long a runtime that is slow to start may take to answer: the .NET CLI, pip.
const SLOW_QUERY_TIMEOUT: Duration = Duration::from_secs(20);

impl Tools {
    /// Installs (or reinstalls / updates) `name`, streaming output to `emit`.
    /// A second call for a name already installing joins that run: it gets the
    /// same live events and result instead of an "already installing" error,
    /// and cancelling either request cancels the shared run.
    pub fn install(
        &self,
        name: &str,
        langs: &[LanguageConfig],
        cancel: &CancellationToken,
        emit: Emit,
    ) -> IdeResult<ToolInfo> {
        match registry::find(name) {
            Some(spec) => self.for_tool(spec).install_for_runtime(name, langs, cancel, emit),
            None => self.install_for_runtime(name, langs, cancel, emit),
        }
    }

    fn install_for_runtime(
        &self,
        name: &str,
        langs: &[LanguageConfig],
        cancel: &CancellationToken,
        emit: Emit,
    ) -> IdeResult<ToolInfo> {
        let spec = registry::find(name).ok_or_else(|| {
            let hint = usages(langs).get(name).and_then(|u| u.install_hint.clone());
            IdeError::unavailable(match hint {
                Some(h) => format!("{name} cannot be installed automatically. {h}"),
                None => format!("{name} cannot be installed automatically"),
            })
        })?;
        if let Some(reason) = self.unavailable_reason(spec) {
            return Err(IdeError::unavailable(reason));
        }
        let install_key = self.install_key(name);
        let slot = match install_slot(&install_key, cancel) {
            Ok(slot) => slot,
            Err(slot) => return join_install(&slot, cancel, emit),
        };
        // The install uses the slot's token: every caller's cancel reaches it.
        let cancel = &slot.cancel;
        // Fan the events out to joined callers as well as this request's emit.
        let fan = |e: InstallEvent| {
            emit(e.clone());
            slot.broadcast(e);
        };
        let emit = &fan as Emit;
        let method = self.install_method(spec);
        // Declared outside: the lock is held until the previous copy is back or gone.
        let mut lock = None;
        // Held until the result is read: the next npm rearranges the `node_modules` it is read from.
        // No tool takes both locks, so waiting here cannot deadlock.
        let mut npm_lock = None;
        let mut replacement = None;
        let result = (|| {
            std::fs::create_dir_all(&self.root)?;
            emit(InstallEvent::Line {
                text: format!("Installing {} via {}…", spec.display, self.method_label(method)),
            });
            if owns_folder(method) {
                lock = Some(install::replace::lock_tool(&self.root, spec.name)?);
                install::replace::recover(&self.root, spec.name)?;
            }
            if matches!(method, Method::Npm { .. }) {
                npm_lock = Some(self.lock_npm(cancel, emit)?);
            }
            // A release download replaces the folder only once it has the new version.
            if !matches!(method, Method::Release { .. }) {
                self.before_replace(&self.root.join(spec.name));
                if owns_folder(method) {
                    replacement = Some(install::replace::Replacement::begin(&self.root, spec.name, cancel)?);
                }
            }
            match method {
                Method::Bundled { .. } => {
                    bundled::install(&self.root, spec)?;
                }
                Method::Rustup { component } => {
                    // In the project: the component goes to the toolchain it selects.
                    let mut c = self.command_in_project(self.required("rustup")?);
                    c.args(["component", "add", component]);
                    run_streamed(c, cancel, emit)?;
                }
                Method::Npm { packages } => {
                    if let Some(release) = &self.vue_version {
                        let primary = format!("{}@{release}", vue::PACKAGE);
                        let mut packages = packages.to_vec();
                        packages[0] = &primary;
                        self.install_npm(&packages, cancel, emit)?;
                    } else {
                        self.install_npm(packages, cancel, emit)?;
                    }
                }
                Method::Go { module } => self.install_go(spec, module, cancel, emit)?,
                Method::Gem { gem } => self.install_gem(spec, gem, cancel, emit)?,
                Method::GemActive { gem } => self.install_gem_active(gem, cancel, emit)?,
                Method::DotnetTool { package, prerelease, min_sdk } => {
                    let options = DotnetToolOptions { package, prerelease, min_sdk };
                    self.install_dotnet_tool(spec, options, langs, cancel, emit)?
                }
                Method::PipVenv { package } => self.install_venv(spec, package, cancel, emit)?,
                Method::PipUser { package, .. } => self.install_pip_user(package, cancel, emit)?,
                Method::PipTarget { package, module } => {
                    self.install_pip_target(spec, package, module, cancel, emit)?
                }
                Method::Release { source, assets, locate } => {
                    self.install_release(spec, source, assets, locate, cancel, emit)?
                }
            }
            // The IDE's own copy decides whether the new install is kept: `info` also reflects
            // the path chosen in settings and copies on `PATH`.
            if owns_folder(method) {
                if self.detect(spec).0 != ToolStatus::Installed {
                    return Err(not_found_after_install(spec.commands[0]));
                }
                if let Some(replacement) = replacement.take() {
                    replacement.commit();
                }
            }
            let info = self.info(name, langs)?;
            if info.status == ToolStatus::Missing {
                return Err(not_found_after_install(spec.commands[0]));
            }
            emit(InstallEvent::Line {
                text: format!("{} {} installed", spec.display, info.version.as_deref().unwrap_or(""))
                    .replace("  ", " "),
            });
            Ok(info)
        })();
        // Not committed: there is no complete new copy.
        if let Some(replacement) = replacement {
            match replacement.rollback() {
                Ok(true) => {
                    emit(InstallEvent::Line { text: format!("Kept the previously installed {}", spec.display) })
                }
                Ok(false) => {}
                Err(error) => emit(InstallEvent::Line {
                    text: format!(
                        "The previous {} could not be put back ({}); restarting OpenIDEA tries again",
                        spec.display, error.message
                    ),
                }),
            }
        }
        drop(lock);
        drop(npm_lock);
        release_install_slot(&install_key, &slot);
        slot.finish(result.clone());
        result
    }

    pub(crate) fn npm_manager(&self) -> IdeResult<(PathBuf, bool)> {
        let npm = self.which("npm");
        let pnpm = self.which("pnpm");
        let use_pnpm = self.root.join("pnpm-lock.yaml").exists() && pnpm.is_some() || npm.is_none();
        match (use_pnpm, npm, pnpm) {
            (true, _, Some(p)) => Ok((p, true)),
            (false, Some(n), _) => Ok((n, false)),
            _ => Err(IdeError::unavailable("npm or pnpm is required: install Node.js (https://nodejs.org)")),
        }
    }

    fn ensure_package_json(&self) -> IdeResult<()> {
        let pj = self.root.join("package.json");
        if !pj.exists() {
            std::fs::write(pj, "{\n  \"name\": \"openidea-tools\",\n  \"private\": true\n}\n")?;
        }
        Ok(())
    }

    /// Waits for its turn on the npm prefix: every npm tool shares its `package.json`, lock file
    /// and `node_modules`, and npm does not lock them itself.
    fn lock_npm(&self, cancel: &CancellationToken, emit: Emit) -> IdeResult<install::replace::ToolLock> {
        let mut waiting = false;
        loop {
            if cancel.is_cancelled() {
                return Err(IdeError::cancelled());
            }
            match install::replace::lock_tool(&self.root, NPM_LOCK) {
                Err(e) if e.kind == ErrorKind::AlreadyExists => {}
                result => return result,
            }
            if !waiting {
                waiting = true;
                emit(InstallEvent::Line { text: "Waiting for another npm install to finish…".into() });
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn install_npm(&self, packages: &[&str], cancel: &CancellationToken, emit: Emit) -> IdeResult<()> {
        let (manager, pnpm) = self.npm_manager()?;
        self.ensure_package_json()?;
        let specs: Vec<String> =
            packages.iter().map(|p| if npm_name(p) == *p { format!("{p}@latest") } else { (*p).to_string() }).collect();
        run_npm_with_public_fallback(
            |extra| {
                let mut c = self.command(&manager);
                if pnpm {
                    c.arg("add").arg("--dir").arg(&self.root).args(extra).args(&specs);
                } else {
                    c.args(["install", "--no-fund", "--no-audit", "--loglevel=http", "--prefix"])
                        .arg(&self.root)
                        .args(extra)
                        .args(&specs);
                }
                c.current_dir(&self.root);
                c
            },
            &specs,
            pnpm,
            !self.downloads.configured_registries_only,
            cancel,
            emit,
        )
        .map(drop)
    }

    fn install_go(&self, spec: &ToolSpec, module: &str, cancel: &CancellationToken, emit: Emit) -> IdeResult<()> {
        let dir = self.root.join(spec.name);
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin)?;
        let mut c = self.command(self.required("go")?);
        c.args(["install", "-v", module]).env("GOBIN", &bin).current_dir(&dir);
        run_streamed(c, cancel, emit)?;
        // Checked before the manifest, which marks the install as complete.
        let exe = self.exe_in(&bin, spec.commands[0]).ok_or_else(|| not_found_after_install(spec.commands[0]))?;
        let version = self.which("go").and_then(|go| {
            let mut c = self.command(go);
            c.args(["version", "-m"]).arg(exe);
            let (_, out) = run_quiet(c, QUERY_TIMEOUT)?;
            out.lines().find_map(|l| {
                let mut parts = l.split_whitespace();
                (parts.next() == Some("mod"))
                    .then(|| parts.nth(1))
                    .flatten()
                    .map(|v| v.trim_start_matches('v').to_string())
            })
        });
        self.write_manifest(spec.name, &Manifest { version, source: Some(module.to_string()) })
    }

    /// Where the project's Ruby installs gem executables (`Gem.bindir`, `Gem.user_dir`'s `bin`).
    fn gem_bin_dirs(&self) -> Vec<PathBuf> {
        let Some(ruby) = self.which("ruby") else { return Vec::new() };
        let mut c = self.command_in_project(ruby);
        c.args(["-e", ide_core::tool_path::RUBY_GEM_BIN_SCRIPT]);
        match run_quiet(c, QUERY_TIMEOUT) {
            Some((true, out)) => ide_core::tool_path::gem_bin_dirs(&out),
            _ => Vec::new(),
        }
    }

    /// An installed gem's executable: on the search path, else in one of the Ruby's gem bin directories.
    pub(crate) fn gem_executable(&self, cmd: &str) -> Option<PathBuf> {
        self.which(cmd).or_else(|| self.gem_bin_dirs().iter().find_map(|d| self.exe_in(d, cmd)))
    }

    /// `gem install` into the active Ruby, then makes version-manager shims see the new executable.
    fn install_gem_active(&self, gem: &str, cancel: &CancellationToken, emit: Emit) -> IdeResult<()> {
        let mut c = self.command_in_project(self.required("gem")?);
        c.args(["install", "--no-document", gem]);
        run_streamed(c, cancel, emit)?;
        // mise / asdf / rbenv list executables in shims written at install time; a gem installed
        // afterwards has none until they are regenerated. Best effort: the tool may not be installed.
        for (manager, args) in
            [("mise", &["reshim"][..]), ("asdf", &["reshim", "ruby"][..]), ("rbenv", &["rehash"][..])]
        {
            if let Some(path) = self.which(manager) {
                let mut c = self.command_in_project(path);
                c.args(args);
                let _ = run_quiet(c, Duration::from_secs(30));
            }
        }
        Ok(())
    }

    fn install_gem(&self, spec: &ToolSpec, gem: &str, cancel: &CancellationToken, emit: Emit) -> IdeResult<()> {
        let dir = self.root.join(spec.name);
        let home = dir.join("gems");
        std::fs::create_dir_all(&home)?;
        let mut c = self.command(self.required("gem")?);
        c.args(["install", "--no-document", "--install-dir"]).arg(&home).arg("--bindir").arg(home.join("bin")).arg(gem);
        run_streamed(c, cancel, emit)?;
        // RubyGems' stubs only find their gems through GEM_HOME / GEM_PATH.
        let env = [("GEM_HOME", home.as_path()), ("GEM_PATH", home.as_path())];
        for cmd in spec.commands {
            let stub = self
                .exe_in(&home.join("bin"), cmd)
                .ok_or_else(|| IdeError::new(ErrorKind::Io, format!("gem {gem} did not install `{cmd}`")))?;
            archive::env_wrapper(&dir.join("bin"), cmd, &stub, &env)?;
        }
        // `gems/gems/<gem>-<version>/`
        let version = std::fs::read_dir(home.join("gems")).ok().and_then(|entries| {
            entries.flatten().find_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.strip_prefix(&format!("{gem}-"))
                    .filter(|v| v.starts_with(|c: char| c.is_ascii_digit()))
                    .map(String::from)
            })
        });
        self.write_manifest(spec.name, &Manifest { version, source: Some(format!("rubygems:{gem}")) })
    }

    fn install_dotnet_tool(
        &self,
        spec: &ToolSpec,
        options: DotnetToolOptions,
        langs: &[LanguageConfig],
        cancel: &CancellationToken,
        emit: Emit,
    ) -> IdeResult<()> {
        let DotnetToolOptions { package, prerelease, .. } = options;
        let dir = self.root.join(spec.name);
        let tool = dir.join("tool");
        std::fs::create_dir_all(&tool)?;
        let dotnet = self.required("dotnet")?;
        let version = self.dotnet_tool_version(spec, options, langs, &dotnet, cancel, emit)?;
        let mut c = self.command(&dotnet);
        c.args(["tool", "install", package, "--tool-path"]).arg(&tool);
        // Machines with only an offline source (Visual Studio's NuGetPackages) have no nuget.org.
        // It is added next to the configured sources, and a machine that can't reach it still
        // installs from them; "configured registries only" leaves the sources alone.
        if !self.downloads.configured_registries_only {
            c.args(["--add-source", dotnet::NUGET_ORG_SOURCE, "--ignore-failed-sources"]);
        }
        c.args(["--verbosity", "normal"]);
        match &version {
            Some(version) => {
                c.args(["--version", version]);
            }
            None if prerelease => {
                c.arg("--prerelease");
            }
            None => {}
        }
        run_streamed_picking(c, cancel, emit, dotnet::nuget_errors)?;
        // `Package Id      Version      Commands` table.
        let mut c = self.command(&dotnet);
        c.args(["tool", "list", "--tool-path"]).arg(&tool);
        let version = run_quiet(c, SLOW_QUERY_TIMEOUT).and_then(|(_, out)| {
            out.lines().find_map(|l| {
                let mut cols = l.split_whitespace();
                cols.next().filter(|id| id.eq_ignore_ascii_case(package))?;
                cols.next().map(String::from)
            })
        });
        // The tool's apphost looks for .NET in the default location only; a
        // Homebrew / user-local SDK must be named through DOTNET_ROOT.
        let root = self.dotnet_root(&dotnet);
        for cmd in spec.commands {
            let exe = self
                .exe_in(&tool, cmd)
                .ok_or_else(|| IdeError::new(ErrorKind::Io, format!("{package} did not install `{cmd}`")))?;
            let short = if self.platform.os == Os::Windows { dotnet::move_out_of_store(&dir, cmd) } else { None };
            let exe = short.unwrap_or(exe);
            match &root {
                Some(root) => archive::env_wrapper(&dir.join("bin"), cmd, &exe, &[("DOTNET_ROOT", root)])?,
                None => archive::link_executable(&dir.join("bin"), cmd, &exe)?,
            };
        }
        self.write_manifest(spec.name, &Manifest { version, source: Some(format!("nuget:{package}")) })
    }

    /// The `--version` to install `package` with: `None` for the latest, or the newest version
    /// the installed SDK supports. Fails when there is no SDK, it is older than `min_sdk`, or no
    /// version runs on it.
    fn dotnet_tool_version(
        &self,
        spec: &ToolSpec,
        options: DotnetToolOptions,
        langs: &[LanguageConfig],
        dotnet: &Path,
        cancel: &CancellationToken,
        emit: Emit,
    ) -> IdeResult<Option<String>> {
        let mut c = self.command(dotnet);
        c.arg("--list-sdks");
        let DotnetToolOptions { package, prerelease, min_sdk } = options;
        let Some((true, out)) = run_quiet(c, SLOW_QUERY_TIMEOUT) else { return Ok(None) };
        let Some(sdk) = dotnet::newest_sdk(&out) else {
            return Err(IdeError::unavailable(format!(
                "{} needs the .NET SDK, but `dotnet --list-sdks` lists none. Install it from {}",
                spec.display,
                dotnet::SDK_DOWNLOAD_URL
            )));
        };
        if sdk.major < min_sdk {
            // An alternative server for the same files that this SDK can install.
            let instead = usages(langs)
                .get(spec.name)
                .into_iter()
                .flat_map(|u| u.alternatives.iter())
                .filter(|name| *name != spec.name)
                .filter_map(|name| registry::find(name))
                .find(|alt| matches!(alt.method, Method::DotnetTool { min_sdk, .. } if min_sdk <= sdk.major))
                .map(|alt| format!(", or install {}, which runs on it", alt.display))
                .unwrap_or_default();
            return Err(IdeError::unavailable(format!(
                "{} needs the .NET {min_sdk} SDK or newer; found {}. Install it from {}{instead}",
                spec.display,
                sdk.version,
                dotnet::SDK_DOWNLOAD_URL
            )));
        }
        // nuget.org's version index used below lists SemVer 1 versions only, which leaves out
        // most prereleases: let `--prerelease` pick the newest one.
        if prerelease {
            return Ok(None);
        }
        let pick = self
            .http()
            .and_then(|http| dotnet::pick_tool_version(package, sdk.major, |url| http.get_text(url, cancel)));
        match pick {
            Ok(dotnet::ToolPick::Latest) => Ok(None),
            Ok(dotnet::ToolPick::Older { version, latest, needs }) => {
                emit(InstallEvent::Line {
                    text: format!(
                        "{package} {latest} needs the .NET {needs} SDK, found {}; installing {version}, the newest version that runs on it",
                        sdk.version
                    ),
                });
                Ok(Some(version))
            }
            Ok(dotnet::ToolPick::Incompatible { latest, needs }) => Err(IdeError::unavailable(format!(
                "{} {latest} requires the .NET {needs} SDK; found {}. Install it from {}",
                spec.display,
                sdk.version,
                dotnet::SDK_DOWNLOAD_URL
            ))),
            Err(e) if e.kind == ErrorKind::Cancelled => Err(e),
            Err(e) => {
                emit(InstallEvent::Line {
                    text: format!(
                        "Could not check which {package} version runs on .NET {}: {}",
                        sdk.version, e.message
                    ),
                });
                Ok(None)
            }
        }
    }

    /// The .NET install `dotnet` runs from: `Microsoft.NETCore.App 9.0.1 [<root>/shared/Microsoft.NETCore.App]`.
    fn dotnet_root(&self, dotnet: &Path) -> Option<PathBuf> {
        let mut c = self.command(dotnet);
        c.arg("--list-runtimes");
        let (_, out) = run_quiet(c, SLOW_QUERY_TIMEOUT)?;
        let line = out.lines().find(|l| l.starts_with("Microsoft.NETCore.App "))?;
        let shared = line.rsplit_once('[')?.1.trim_end().strip_suffix(']')?;
        Path::new(shared).parent()?.parent().map(Path::to_path_buf)
    }

    pub(crate) fn install_venv(
        &self,
        spec: &ToolSpec,
        package: &str,
        cancel: &CancellationToken,
        emit: Emit,
    ) -> IdeResult<()> {
        let dir = self.root.join(spec.name);
        std::fs::create_dir_all(&dir)?;
        let venv = dir.join("venv");
        let python = venv.join(if self.platform.os == Os::Windows { "Scripts/python.exe" } else { "bin/python" });
        if let Some(uv) = self.which("uv") {
            let mut c = self.command(&uv);
            c.arg("venv").arg(&venv);
            if let Some(python) = self.runtime_commands.get("python") {
                c.arg("--python").arg(python);
            }
            run_streamed(c, cancel, emit)?;
            let mut c = self.command(&uv);
            c.args(["pip", "install", "--python"]).arg(&python).arg(package);
            run_streamed(c, cancel, emit)?;
        } else {
            let mut c = self.python_command(self.required_python()?);
            c.args(["-m", "venv"]).arg(&venv);
            run_streamed(c, cancel, emit)?;
            let mut c = self.python_command(&python);
            c.args(["-m", "pip", "install", "--upgrade", "--disable-pip-version-check", package]);
            run_streamed(c, cancel, emit)?;
        }
        let exe = self
            .exe_in(&venv.join(if self.platform.os == Os::Windows { "Scripts" } else { "bin" }), spec.commands[0])
            .ok_or_else(|| not_found_after_install(spec.commands[0]))?;
        let version = self.query_version(spec, &exe);
        self.write_manifest(spec.name, &Manifest { version, source: Some(format!("pypi:{package}")) })
    }

    fn install_pip_user(&self, package: &str, cancel: &CancellationToken, emit: Emit) -> IdeResult<()> {
        let python = self.required_python()?;
        let pip = |extra: &[&str]| {
            let mut c = self.python_command(&python);
            c.args(["-m", "pip", "install", "--user", "--upgrade", "--disable-pip-version-check"])
                .args(extra)
                .arg(package);
            run_collect(c, cancel, emit)
        };
        let (ok, out, status) = pip(&[])?;
        if ok {
            return Ok(());
        }
        if out.contains("externally-managed-environment") {
            emit(InstallEvent::Line {
                text: "This Python is externally managed; installing into the user site with --break-system-packages"
                    .into(),
            });
            let (ok, _, status) = pip(&["--break-system-packages"])?;
            if ok {
                return Ok(());
            }
            return Err(IdeError::new(ErrorKind::Io, format!("pip install {package} failed ({status})")));
        }
        Err(IdeError::new(ErrorKind::Io, format!("pip install {package} failed ({status})")))
    }

    /// A command running pip, before its arguments. The interpreter's own pip when it has one;
    /// a virtualenv made by uv has none, so then pip through `uv tool run`, or another Python
    /// on `PATH` that has it.
    fn pip_command(&self, python: PathBuf, emit: Emit) -> Command {
        let has_pip = |python: &Path| {
            let mut c = self.python_command(python);
            c.args(["-m", "pip", "--version"]);
            run_quiet(c, SLOW_QUERY_TIMEOUT).is_some_and(|(ok, _)| ok)
        };
        let module = |python: &Path| {
            let mut c = self.python_command(python);
            c.args(["-m", "pip"]);
            c
        };
        if has_pip(&python) {
            return module(&python);
        }
        let note = format!("{} has no pip", python.display());
        if let Some(uv) = self.which("uv") {
            emit(InstallEvent::Line { text: format!("{note}; running pip with uv") });
            // pip runs in uv's own Python: the same private working directory applies.
            let mut c = self.python_command(uv);
            c.args(["tool", "run", "pip"]);
            return c;
        }
        let other = ["python3", "python"]
            .into_iter()
            .filter_map(|name| ide_core::tool_path::find_command(name, &self.system_path, &self.root))
            .find(|p| *p != python && has_pip(p));
        if let Some(other) = other {
            emit(InstallEvent::Line { text: format!("{note}; using {}", other.display()) });
            return module(&other);
        }
        module(&python)
    }

    /// The universal (`py3-none-any`) wheel, so the copy works with every interpreter
    /// version a project selects, not just the one that installed it.
    fn install_pip_target(
        &self,
        spec: &ToolSpec,
        package: &str,
        module: &str,
        cancel: &CancellationToken,
        emit: Emit,
    ) -> IdeResult<()> {
        let lib = python_lib_dir(&self.root, spec.name);
        std::fs::create_dir_all(&lib)?;
        let mut c = self.pip_command(self.required_python()?, emit);
        c.args(["install", "--disable-pip-version-check", "--no-deps", "--upgrade", "--target"])
            .arg(&lib)
            .args(["--only-binary=:all:", "--platform", "any", "--implementation", "py"])
            .arg(package);
        run_streamed(c, cancel, emit)?;
        if !lib.join(module).join("__init__.py").is_file() {
            return Err(not_found_after_install(module));
        }
        let version = std::fs::read_dir(&lib).ok().and_then(|entries| {
            entries.flatten().find_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let rest = name.strip_suffix(".dist-info")?.strip_prefix(package)?.strip_prefix('-')?;
                Some(rest.to_owned())
            })
        });
        self.write_manifest(spec.name, &Manifest { version, source: Some(format!("pypi:{package}")) })
    }

    /// Removes a tool the IDE installed.
    pub fn uninstall(&self, name: &str, langs: &[LanguageConfig]) -> IdeResult<ToolInfo> {
        match registry::find(name) {
            Some(spec) => self.for_tool(spec).uninstall_for_runtime(name, langs),
            None => self.uninstall_for_runtime(name, langs),
        }
    }

    fn uninstall_for_runtime(&self, name: &str, langs: &[LanguageConfig]) -> IdeResult<ToolInfo> {
        let spec = registry::find(name).ok_or_else(|| IdeError::not_found(format!("unknown tool `{name}`")))?;
        // Uninstalling mid-install would tear down the directory under the running installer.
        let install_key = self.install_key(name);
        if INSTALLING.lock().as_ref().is_some_and(|m| m.contains_key(&install_key)) {
            return Err(IdeError::new(ErrorKind::AlreadyExists, format!("{name} is already being installed")));
        }
        let _guard = InstallGuard::acquire(&format!("uninstall-{install_key}"))?;
        let method = self.install_method(spec);
        let _lock = if owns_folder(method) {
            let lock = install::replace::lock_tool(&self.root, spec.name)?;
            // Otherwise the next start would bring back a tool the user removed.
            install::replace::recover(&self.root, spec.name)?;
            Some(lock)
        } else {
            None
        };
        let cancel = CancellationToken::new();
        let quiet = |_: InstallEvent| {};
        match method {
            // App-owned resources remain available for every project/window.
            Method::Bundled { .. } => {}
            Method::Rustup { component } => {
                let rustup = self.required("rustup")?;
                let mut c = self.command_in_project(rustup);
                c.args(["component", "remove", component]);
                run_streamed(c, &cancel, &quiet)?;
            }
            Method::PipUser { package, .. } => {
                let python = self.required_python()?;
                let pip = |extra: &[&str]| {
                    let mut c = self.python_command(&python);
                    c.args(["-m", "pip", "uninstall", "-y", "--disable-pip-version-check"]).args(extra).arg(package);
                    run_collect(c, &cancel, &quiet)
                };
                let (ok, out, status) = pip(&[])?;
                if !ok {
                    let retried =
                        out.contains("externally-managed-environment") && pip(&["--break-system-packages"])?.0;
                    if !retried {
                        return Err(IdeError::new(ErrorKind::Io, format!("pip uninstall {package} failed ({status})")));
                    }
                }
            }
            Method::Npm { packages } => {
                if self.root.join("node_modules").exists() {
                    // No waiting: a removal has neither a Cancel button nor a log to say why it hangs.
                    let _npm = install::replace::lock_tool(&self.root, NPM_LOCK).map_err(|e| {
                        IdeError::new(
                            e.kind,
                            "another npm tool is being installed or removed; try again when it finishes",
                        )
                    })?;
                    // Shared dependencies (`typescript`) stay while another installed tool needs them.
                    let packages: Vec<&str> = packages
                        .iter()
                        .enumerate()
                        .filter(|(i, p)| *i == 0 || !self.npm_dependency_in_use(spec.name, npm_name(p)))
                        .map(|(_, p)| npm_name(p))
                        .collect();
                    let (manager, pnpm) = self.npm_manager()?;
                    let mut c = self.command(manager);
                    if pnpm {
                        c.arg("remove").arg("--dir").arg(&self.root).args(&packages);
                    } else {
                        c.args(["uninstall", "--no-fund", "--no-audit", "--prefix"]).arg(&self.root).args(&packages);
                    }
                    c.current_dir(&self.root);
                    run_streamed(c, &cancel, &quiet)?;
                }
            }
            Method::GemActive { gem } => {
                if let Some(gem_cmd) = self.which("gem") {
                    let mut c = self.command_in_project(&gem_cmd);
                    c.args(["uninstall", "--all", "--executables", "--ignore-dependencies", gem]);
                    run_streamed(c, &cancel, &quiet)?;
                }
                // A copy an older version installed under the tools directory.
                let dir = self.root.join(spec.name);
                if dir.exists() {
                    std::fs::remove_dir_all(&dir)?;
                }
            }
            Method::Go { .. }
            | Method::Gem { .. }
            | Method::DotnetTool { .. }
            | Method::PipVenv { .. }
            | Method::PipTarget { .. }
            | Method::Release { .. } => {
                let dir = self.root.join(spec.name);
                if dir.exists() {
                    std::fs::remove_dir_all(&dir)?;
                }
                // Still there only when `recover` could not rename it away.
                let previous = install::replace::previous_dir(&self.root, spec.name);
                if previous.exists() {
                    std::fs::remove_dir_all(&previous)?;
                }
            }
        }
        self.info(name, langs)
    }
}
