//! Downloading a release, checking it and putting it in place.

use crate::*;

/// Downloads `dl` from the best source that answers (Tools › Download sources) and checks its
/// SHA-256 when one is published; returns the downloaded file.
///
/// A mirror may only deliver bytes that can be checked: when neither the release nor its
/// checksum file gives a hash, an archive from a mirror is discarded and the official host is
/// tried, because a third party must not be the only word on what gets installed.
pub fn fetch_verified(
    downloads: &ToolDownloadSettings,
    http: &Http,
    dl: &sources::Download,
    staging: &Path,
    cancel: &CancellationToken,
    emit: Emit,
) -> IdeResult<PathBuf> {
    fetch_continuing(None, downloads, http, dl, staging, cancel, emit)
}

/// [`fetch_verified`], keeping in `partials` what each source delivered before the network failed
/// and continuing from it the next time. Only with a published SHA-256: nothing else tells whether
/// the two parts belong together.
fn fetch_continuing(
    partials: Option<&Path>,
    downloads: &ToolDownloadSettings,
    http: &Http,
    dl: &sources::Download,
    staging: &Path,
    cancel: &CancellationToken,
    emit: Emit,
) -> IdeResult<PathBuf> {
    let archive = staging.join("download");
    let candidates = mirror::candidates(&dl.url, downloads);
    let expected = expected_sha256(http, dl, cancel)?;
    let partials = partials.filter(|_| expected.is_some());
    let mut failures: Vec<String> = Vec::new();
    for (index, candidate) in candidates.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        // Bytes a failed source left behind must not be resumed or mistaken for this one's.
        if index > 0 {
            let _ = std::fs::remove_file(&archive);
        }
        // Only worth saying when there is a choice of source: with one candidate the line
        // would just repeat the download message that follows.
        if candidates.len() > 1 {
            emit(InstallEvent::Line {
                text: format!("Trying {} ({} of {})…", candidate.describe(), index + 1, candidates.len()),
            });
        }
        let continued = partials.is_some_and(|dir| install::partial::take(dir, &candidate.url, &archive));
        let mut attempt = http.download(&candidate.url, &archive, dl.size, cancel, emit);
        // The kept part was damaged, or the file behind the URL changed: once more, from zero.
        if continued && attempt.is_ok() && Some(sources::sha256_file(&archive)?) != expected {
            attempt = http.download(&candidate.url, &archive, dl.size, cancel, emit);
        }
        if let Some(dir) = partials
            && attempt.is_err()
            && !cancel.is_cancelled()
        {
            install::partial::keep(dir, &candidate.url, &archive);
        }
        if let Some(mirror) = &candidate.mirror
            && attempt.as_ref().err().is_none_or(|e| e.kind != ErrorKind::Cancelled)
        {
            mirror::report(mirror, attempt.is_ok());
        }
        match attempt {
            Ok(()) => match check_sha256(&archive, dl, expected.as_deref(), candidate.mirror.is_some(), emit) {
                Ok(()) => {
                    if cancel.is_cancelled() {
                        return Err(IdeError::cancelled());
                    }
                    return Ok(archive);
                }
                // A mismatch from a mirror is that mirror's failure: the official host below
                // still gets its chance. From the official host it is the download's failure.
                Err(e) if candidate.mirror.is_some() => {
                    failures.push(format!("{}: {}", candidate.describe(), e.message))
                }
                Err(e) => return Err(e),
            },
            // Cancelling stops the install: the remaining sources are not tried.
            Err(e) if e.kind == ErrorKind::Cancelled => return Err(e),
            Err(e) => failures.push(format!("{}: {}", candidate.describe(), e.message)),
        }
    }
    Err(IdeError::new(ErrorKind::Io, format!("could not download {} ({})", dl.name, failures.join("; "))))
}

/// The SHA-256 `dl` must match, when one is published.
///
/// The checksum file is read from its official URL, never through the mirror: otherwise a
/// mirror could vouch for bytes it chose itself.
pub(crate) fn expected_sha256(
    http: &Http,
    dl: &sources::Download,
    cancel: &CancellationToken,
) -> IdeResult<Option<String>> {
    match (&dl.sha256, &dl.checksum_url) {
        (Some(h), _) => Ok(Some(h.clone())),
        (None, Some(url)) => sources::parse_checksum(&http.get_text(url, cancel)?, &dl.name)
            .map(Some)
            .ok_or_else(|| IdeError::unavailable(format!("no SHA-256 for {} at {url}", dl.name))),
        (None, None) => Ok(None),
    }
}

/// Checks `archive` against `expected`, if any. `via_mirror` refuses an archive nothing can
/// vouch for rather than installing unverifiable bytes from a third party.
pub(crate) fn check_sha256(
    archive: &Path,
    dl: &sources::Download,
    expected: Option<&str>,
    via_mirror: bool,
    emit: Emit,
) -> IdeResult<()> {
    let Some(expected) = expected else {
        if via_mirror {
            return Err(IdeError::new(
                ErrorKind::Io,
                format!("{} has no published checksum, so the mirror's copy is not trusted", dl.name),
            ));
        }
        emit(InstallEvent::Line { text: "No checksum published; skipping verification".into() });
        return Ok(());
    };
    let actual = sources::sha256_file(archive)?;
    if actual != expected {
        return Err(IdeError::new(
            ErrorKind::Io,
            format!("checksum mismatch for {}: expected {expected}, got {actual}", dl.name),
        ));
    }
    emit(InstallEvent::Line { text: "Checksum verified (SHA-256)".into() });
    Ok(())
}

/// Removes the quarantine flag archives may carry, so macOS runs what was unpacked.
/// Moves the unpacked `pkg` to `dest`, moving a previous install aside to `aside`.
/// Cancelling stops it until then: the last point where the previous install is untouched.
pub(crate) fn put_in_place(pkg: &Path, dest: &Path, aside: &Path, cancel: &CancellationToken) -> IdeResult<()> {
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let replaced = dest.exists();
    if replaced {
        move_aside(dest, aside, cancel)?;
    }
    if let Err(e) = std::fs::rename(pkg, dest) {
        if replaced {
            let _ = std::fs::rename(aside, dest);
        }
        return Err(e.into());
    }
    Ok(())
}

/// Renames an installed tool's folder out of the way.
pub(crate) fn move_aside(dest: &Path, aside: &Path, cancel: &CancellationToken) -> IdeResult<()> {
    match retry_while_locked(cancel, &LOCKED_RETRIES, is_locked, || std::fs::rename(dest, aside)) {
        Ok(()) => Ok(()),
        Err(e) if is_locked(&e) => {
            let name = dest.file_name().unwrap_or_default().to_string_lossy();
            Err(IdeError::new(
                ErrorKind::Io,
                format!(
                    "The installed {name} is still in use by another program (another OpenIDEA window or \
                     instance, a build daemon, or antivirus scanning it). Close it and install again. ({e})"
                ),
            ))
        }
        Err(e) => Err(e.into()),
    }
}

/// Waits between attempts to move a tool's folder that a program that just stopped (a
/// language server, the debug bundle it loaded) still holds: Windows releases a process's
/// files a moment after it exits, and antivirus scans hold new files briefly.
pub(crate) const LOCKED_RETRIES: [std::time::Duration; 8] = [std::time::Duration::from_millis(250); 8];

/// A file another process has open (Windows: access denied, sharing or lock violation).
pub(crate) fn is_locked(e: &std::io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

/// `op`, tried again after each delay while it fails with an error `locked` accepts.
pub(crate) fn retry_while_locked<T>(
    cancel: &CancellationToken,
    delays: &[std::time::Duration],
    locked: impl Fn(&std::io::Error) -> bool,
    mut op: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    let mut delays = delays.iter();
    loop {
        match op() {
            Err(e) if locked(&e) && !cancel.is_cancelled() => match delays.next() {
                Some(delay) => std::thread::sleep(*delay),
                None => return Err(e),
            },
            result => return result,
        }
    }
}

pub(crate) fn clear_quarantine(dir: &Path) {
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("xattr").args(["-dr", "com.apple.quarantine"]).arg(dir).output();
    }
    #[cfg(not(target_os = "macos"))]
    let _ = dir;
}

impl Tools {
    pub(crate) fn resolve_release(
        &self,
        http: &Http,
        source: ReleaseSource,
        assets: &[platform::AssetRule],
        cancel: &CancellationToken,
    ) -> IdeResult<sources::Download> {
        match source {
            ReleaseSource::Fixed { version, url, sha256 } => Ok(sources::Download {
                version: version.into(),
                name: url.rsplit('/').next().unwrap_or("download").into(),
                url: url.into(),
                size: None,
                sha256: Some(sha256.into()),
                checksum_url: None,
            }),
            ReleaseSource::GitHub { repo } => self.resolve_github_release(http, repo, None, assets, cancel),
            ReleaseSource::GitHubTag { repo, tag } => {
                self.resolve_github_release(http, repo, Some(tag), assets, cancel)
            }
            ReleaseSource::HashiCorp { product } => {
                let json = http.get_text(&sources::hashicorp_latest_url(product), cancel)?;
                sources::hashicorp_pick(&json, assets, self.platform)
            }
            ReleaseSource::EclipseJdtls => {
                let index = http.get_text(sources::JDTLS_MILESTONES, cancel)?;
                let version = sources::jdtls_latest_milestone(&index)
                    .ok_or_else(|| IdeError::new(ErrorKind::Protocol, "no JDT LS milestone found"))?;
                let latest = http.get_text(&format!("{}{version}/latest.txt", sources::JDTLS_MILESTONES), cancel)?;
                sources::jdtls_download(&version, &latest)
            }
            ReleaseSource::OpenVsx { namespace, extension } => {
                let json = http.get_text(&sources::openvsx_latest_url(namespace, extension), cancel)?;
                let json = match sources::openvsx_platform_url(&json, assets, self.platform)? {
                    Some(url) => http.get_text(&url, cancel)?,
                    None => json,
                };
                sources::openvsx_pick(&json, assets, self.platform)
            }
            ReleaseSource::MavenCentral { group, artifact } => {
                if self.downloads.configured_registries_only {
                    return Err(IdeError::unavailable(format!(
                        "{group}:{artifact} is downloaded from Maven Central, and Settings › Tools › Download Mirrors \
                         allows only the configured package registries"
                    )));
                }
                let xml = http.get_text(&sources::maven_metadata_url(group, artifact), cancel)?;
                sources::maven_pick(group, artifact, &xml)
            }
        }
    }

    fn resolve_github_release(
        &self,
        http: &Http,
        repo: &str,
        tag: Option<&str>,
        assets: &[platform::AssetRule],
        cancel: &CancellationToken,
    ) -> IdeResult<sources::Download> {
        let api_url = tag.map_or_else(|| sources::github_latest_url(repo), |tag| sources::github_tag_url(repo, tag));
        match http.get_text(&api_url, cancel) {
            Ok(json) => sources::github_pick(&json, assets, self.platform),
            Err(e) if e.kind == ErrorKind::Cancelled => Err(e),
            // Shared IP addresses can run out of unauthenticated API requests (403/429).
            Err(api) => self.resolve_github_web(http, repo, tag, assets, cancel).map_err(|web| {
                if web.kind == ErrorKind::Cancelled {
                    return web;
                }
                let page = tag.map_or_else(|| sources::github_latest_page(repo), |tag| sources::github_tag_page(repo, tag));
                tracing::warn!("GitHub release lookup for {repo} failed: {api}; web pages: {web}");
                IdeError::new(
                    api.kind,
                    format!(
                        "{}\nDownload it from {page} and set its Path in Settings › Languages & Frameworks › Language Servers.",
                        api.message
                    ),
                )
            }),
        }
    }

    /// Resolve a GitHub release from its web pages when the API is unavailable.
    fn resolve_github_web(
        &self,
        http: &Http,
        repo: &str,
        tag: Option<&str>,
        assets: &[platform::AssetRule],
        cancel: &CancellationToken,
    ) -> IdeResult<sources::Download> {
        let tag = match tag {
            Some(tag) => tag.to_owned(),
            None => {
                let page = http.effective_url(&sources::github_latest_page(repo), cancel)?;
                sources::github_tag_from_url(&page)
                    .ok_or_else(|| IdeError::unavailable(format!("{repo} has no published release")))?
            }
        };
        let list = http.get_text(&sources::github_assets_page(repo, &tag), cancel)?;
        match sources::github_pick_web(repo, &tag, &list, None, assets, self.platform) {
            Err(e) if e.kind == ErrorKind::Unavailable => {
                let notes = http.get_text(&sources::github_tag_page(repo, &tag), cancel)?;
                sources::github_pick_web(repo, &tag, &list, Some(&notes), assets, self.platform)
            }
            result => result,
        }
    }

    pub(crate) fn install_release(
        &self,
        spec: &ToolSpec,
        source: ReleaseSource,
        assets: &[platform::AssetRule],
        locate: &[&str],
        cancel: &CancellationToken,
        emit: Emit,
    ) -> IdeResult<()> {
        let http = self.http()?;
        let message = match source {
            ReleaseSource::GitHubTag { tag, .. } => format!("Resolving release {tag}…"),
            _ => "Resolving the latest release…".into(),
        };
        emit(InstallEvent::Line { text: message });
        let dl = self.resolve_release(&http, source, assets, cancel)?;
        emit(InstallEvent::Line { text: format!("Downloading {} ({})", dl.name, dl.url) });
        let staging = self.root.join(format!(".staging-{}", spec.name));
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging)?;
        let result = self.download_and_unpack(spec, &http, &dl, locate, &staging, cancel, emit);
        let _ = std::fs::remove_dir_all(&staging);
        result
    }

    /// [`fetch_verified`], continuing a download of the same file that the network cut off.
    pub(crate) fn fetch_archive(
        &self,
        http: &Http,
        dl: &sources::Download,
        staging: &Path,
        cancel: &CancellationToken,
        emit: Emit,
    ) -> IdeResult<PathBuf> {
        let partials = install::partial::dir(&self.root);
        let result = fetch_continuing(Some(&partials), &self.downloads, http, dl, staging, cancel, emit);
        // Done or cancelled: whatever its other sources left is of no more use.
        if result.as_ref().err().is_none_or(|e| e.kind == ErrorKind::Cancelled) {
            for source in mirror::candidates(&dl.url, &self.downloads) {
                install::partial::forget(&partials, &source.url);
            }
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn download_and_unpack(
        &self,
        spec: &ToolSpec,
        http: &Http,
        dl: &sources::Download,
        locate: &[&str],
        staging: &Path,
        cancel: &CancellationToken,
        emit: Emit,
    ) -> IdeResult<()> {
        let archive = self.fetch_archive(http, dl, staging, cancel, emit)?;
        emit(InstallEvent::Line { text: "Extracting…".into() });
        let pkg = staging.join("pkg");
        let kind = archive::ArchiveKind::from_name(&dl.name);
        let main = spec.commands[0];
        // A PHP archive keeps its name and runs through `php` (Windows can't launch it itself).
        let phar = dl.name.ends_with(".phar");
        let exe_name = if phar { format!("{main}.phar") } else { self.platform.exe(main) };
        match kind {
            archive::ArchiveKind::Gz | archive::ArchiveKind::Raw => {
                archive::extract(&archive, kind, &pkg.join("bin"), &exe_name, cancel)?
            }
            _ => archive::extract(&archive, kind, &pkg, &exe_name, cancel)?,
        }
        let names: Vec<String> = locate
            .iter()
            .flat_map(|n| {
                if self.platform.os == Os::Windows && !n.contains('.') {
                    vec![format!("{n}.exe"), format!("{n}.cmd"), format!("{n}.bat")]
                } else {
                    vec![n.to_string()]
                }
            })
            .collect();
        let found = archive::locate(&pkg, &names)
            .ok_or_else(|| IdeError::new(ErrorKind::Io, format!("`{main}` was not found in {}", dl.name)))?;
        let rel = found.strip_prefix(&pkg).expect("located below pkg").to_path_buf();
        let final_dir = self.root.join(spec.name);
        // Downloads made by the IDE itself are not quarantined, but archives may carry the flag.
        clear_quarantine(&pkg);
        // The previous install is removed in the background once replaced: deleting a large
        // tool takes a while, and there is nothing left to cancel by then.
        let previous = install::replace::previous_dir(&self.root, spec.name);
        let _ = std::fs::remove_dir_all(&previous);
        self.before_replace(&final_dir);
        put_in_place(&pkg, &final_dir, &previous, cancel)?;
        install::replace::discard(&self.root, &previous);
        let target = final_dir.join(&rel);
        let bin = final_dir.join("bin");
        if is_bundle(main) {
            // A plugin jar loaded by another tool: a stable name, no launcher script.
            std::fs::create_dir_all(&bin)?;
            if target != bin.join(main) {
                std::fs::copy(&target, bin.join(main))?;
            }
        } else {
            archive::make_executable(&target)?;
            if self.exe_in(&bin, main).as_deref() != Some(target.as_path()) {
                if spec.name == "unity-debug" && cfg!(unix) {
                    archive::link_executable_with_runtime(&bin, main, &target, Some("mono"))?;
                } else if phar {
                    archive::link_executable_with_runtime(&bin, main, &target, Some("php"))?;
                } else {
                    archive::link_executable(&bin, main, &target)?;
                }
            }
        }
        self.write_manifest(spec.name, &Manifest { version: Some(dl.version.clone()), source: Some(dl.url.clone()) })
    }

    /// Newer versions of the tools the IDE installed into its tools folder, for the install
    /// sources that can be asked: release downloads (GitHub, Open VSX, Maven Central, …) and
    /// npm packages. A tool whose lookup fails (offline, rate limited) is left out.
    pub fn updates(&self, cancel: &CancellationToken) -> IdeResult<Vec<ToolUpdate>> {
        let installed: Vec<(&ToolSpec, Method, String)> = TOOLS
            .iter()
            .filter_map(|spec| {
                // Alternate Vue releases are version constraints, like pinned npm packages.
                if spec.name == vue::SERVER && self.vue_release() != "latest" {
                    return None;
                }
                let method = self.install_method(spec);
                Some((spec, method, self.installed_version(spec, method)?))
            })
            .collect();
        let started = Instant::now();
        let npm_slots = [const { Mutex::new(()) }; NPM_LOOKUPS];
        let (npm_turn, npm_answered) = (AtomicUsize::new(0), AtomicBool::new(false));
        let latest_version = |method: Method| {
            let tools = self.for_method(method);
            if !matches!(method, Method::Npm { .. }) {
                return tools.latest_version(method, cancel);
            }
            let _slot = npm_slots[npm_turn.fetch_add(1, Ordering::Relaxed) % NPM_LOOKUPS].lock();
            if cancel.is_cancelled() {
                return Err(IdeError::cancelled());
            }
            // Offline, every lookup runs into the timeout: the ones still waiting would add it up.
            if !npm_answered.load(Ordering::Relaxed) && started.elapsed() >= self.npm_view_timeout {
                return Err(IdeError::unavailable("npm answered no lookup in time"));
            }
            let latest = tools.latest_version(method, cancel);
            npm_answered.fetch_or(latest.is_ok(), Ordering::Relaxed);
            latest
        };
        let latest_version = &latest_version;
        let updates = std::thread::scope(|scope| {
            let lookups: Vec<_> = installed
                .iter()
                .map(|(spec, method, current)| {
                    scope.spawn(move || match latest_version(*method) {
                        Ok(Some(latest)) if ide_core::updates::is_newer(&latest, current) => {
                            Some(ToolUpdate { name: spec.name.into(), current: current.clone(), latest })
                        }
                        Ok(_) => None,
                        Err(e) => {
                            ide_core::warn_with_output!(e.message, "the update check for {} failed", spec.name);
                            None
                        }
                    })
                })
                .collect();
            lookups.into_iter().filter_map(|lookup| lookup.join().ok().flatten()).collect()
        });
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        Ok(updates)
    }

    /// The version of `spec` in the IDE's tools folder, when `method` (how it was installed)
    /// can tell the latest one.
    fn installed_version(&self, spec: &ToolSpec, method: Method) -> Option<String> {
        match method {
            Method::Release { .. } => {
                managed_bin_dir(&self.root, spec, self.platform).and_then(|dir| self.exe_in(&dir, spec.commands[0]))?;
                self.manifest(spec.name)?.version
            }
            // A pinned package (`typescript@6`) stays on its major version.
            Method::Npm { packages } if npm_name(packages[0]) == packages[0] => self.npm_package_version(packages[0]),
            _ => None,
        }
    }

    /// The version installing with `method` would get now.
    fn latest_version(&self, method: Method, cancel: &CancellationToken) -> IdeResult<Option<String>> {
        match method {
            Method::Release { source, assets, .. } => {
                let http = self.http()?;
                Ok(Some(self.resolve_release(&http, source, assets, cancel)?.version))
            }
            Method::Npm { packages } => {
                let (manager, pnpm) = self.npm_manager()?;
                let view = |extra: &[String]| {
                    let mut c = self.command(&manager);
                    c.args(["view", packages[0], "version"]).args(extra).current_dir(&self.root);
                    run_quiet(c, self.npm_view_timeout)
                };
                // The registry the user's npm configuration names (a mirror, a proxy). A cold npm
                // on a slow registry takes several seconds per package, more when run side by side.
                let out = match view(&[]) {
                    Some((true, out)) => Some(out),
                    Some((false, out)) if !self.downloads.configured_registries_only && is_npm_registry_miss(&out) => {
                        let extra = npm_public_registry_args([packages[0]], pnpm);
                        view(&extra).and_then(|(ok, retry)| ok.then_some(retry))
                    }
                    _ => None,
                };
                match out {
                    Some(out) => Ok(npm_view_version(&out)),
                    None => Err(IdeError::unavailable(format!(
                        "cannot look up the latest {} with npm (it uses the registry of the npm configuration: `npm config get registry`)",
                        packages[0]
                    ))),
                }
            }
            _ => Ok(None),
        }
    }
}
