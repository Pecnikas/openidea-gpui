//! Moved, copied and renamed files, and the edits servers want for them.

use crate::*;

/// File moves may start a server (jdtls takes a while to import).
const FILE_OP_START_WAIT: Duration = Duration::from_secs(20);

/// Files of a moved folder looked at to find the languages involved.
const FILE_OP_SAMPLE: usize = 200;

/// Up to `limit` files below `dir` (hidden folders, `node_modules` and `target` skipped).
fn sample_files(dir: &Path, limit: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&d) else { continue };
        for entry in read.flatten() {
            if out.len() >= limit {
                return out;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            match entry.file_type() {
                Ok(ft) if ft.is_dir() => {
                    if !name.starts_with('.') && name != "node_modules" && name != "target" {
                        stack.push(entry.path());
                    }
                }
                Ok(ft) if ft.is_file() => out.push(entry.path()),
                _ => {}
            }
        }
    }
    out
}

impl LspManager {
    /// Servers that may care about `paths` (with `is_dir`) moving: those serving
    /// their languages (started when needed) and every other running server.
    fn servers_for_paths(&self, paths: &[(PathBuf, bool)]) -> Vec<Arc<Server>> {
        let mut out: Vec<Arc<Server>> = Vec::new();
        for (path, is_dir) in paths {
            let files = if *is_dir { sample_files(path, FILE_OP_SAMPLE) } else { vec![path.clone()] };
            let mut langs: Vec<LanguageId> = Vec::new();
            for f in &files {
                let l = self.languages.detect(f, None);
                if !langs.contains(&l) {
                    langs.push(l);
                }
            }
            for l in langs {
                for s in self.servers_for(&l, path) {
                    if !out.iter().any(|o| o.id == s.id) {
                        out.push(s);
                    }
                }
            }
        }
        let running: Vec<Arc<Server>> = self.servers.lock().iter().filter(|s| s.running().is_some()).cloned().collect();
        for s in running {
            if !out.iter().any(|o| o.id == s.id) {
                out.push(s);
            }
        }
        out
    }

    /// `{ files: [{ oldUri, newUri }] }` for the moves `t`'s `op` filters accept.
    fn file_op_params(t: &Target, op: &str, moves: &[(PathBuf, PathBuf, bool)]) -> Option<Value> {
        let caps = t.caps();
        let filters = file_ops::parse_filters(caps.file_operation(op))?;
        let files: Vec<Value> = moves
            .iter()
            .filter(|(from, _, is_dir)| file_ops::any_match(&filters, from, *is_dir))
            .map(|(from, to, _)| json!({ "oldUri": uri::path_to_uri(from), "newUri": uri::path_to_uri(to) }))
            .collect();
        (!files.is_empty()).then(|| json!({ "files": files }))
    }

    /// Some servers (tsserver) only answer for files of a loaded project: when
    /// `t` has no document open, one moved file of its languages is opened for the request.
    fn open_for_file_op(&self, t: &Target, moves: &[(PathBuf, PathBuf, bool)]) -> scope::TransientFiles<'_> {
        let mut opened = scope::TransientFiles::empty(self, t);
        if !t.caps().open_close {
            return opened;
        }
        let busy =
            self.docs.lock().values().any(|d| {
                d.servers.iter().any(|a| a.server.id == t.server.id && a.opened_gen == Some(t.run.generation))
            });
        if busy {
            return opened;
        }
        let languages = t.server.languages();
        let candidate =
            moves.iter().flat_map(
                |(from, _, is_dir)| {
                    if *is_dir { sample_files(from, FILE_OP_SAMPLE) } else { vec![from.clone()] }
                },
            );
        for file in candidate {
            // A move may have already removed the sampled entry on disk.
            if !file.is_file() {
                continue;
            }
            let language = self.languages.detect(&file, None);
            if !languages.contains(&language) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&file) else { continue };
            opened.hold(&file, &language, &text);
            break;
        }
        opened
    }

    /// Asks the servers for the edits that keep references intact when files or
    /// folders move (`moves`: from → to, before the move happens).
    pub async fn will_rename_files(
        &self,
        moves: &[(PathBuf, PathBuf)],
        cancel: CancellationToken,
    ) -> IdeResult<FileRenameEdits> {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let moves: Vec<(PathBuf, PathBuf, bool)> =
            moves.iter().map(|(f, t)| (f.clone(), t.clone(), f.is_dir())).collect();
        let servers = self.servers_for_paths(&moves.iter().map(|(f, _, d)| (f.clone(), *d)).collect::<Vec<_>>());
        for s in &servers {
            self.ensure_started(s);
        }
        // A server that is not installed or may not start (Restricted Mode) has no edits to offer,
        // and retrying the rename cannot change that. One that crashed is reported below.
        let allowed = self.execution_allowed.load(Ordering::Acquire);
        let servers: Vec<_> =
            servers.into_iter().filter(|s| !s.is_missing() && (allowed || s.may_become_ready())).collect();
        let ready = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(IdeError::cancelled()),
            runs = join_all(servers.iter().map(|s| s.wait_ready(FILE_OP_START_WAIT))) => runs,
        };
        let mut out = FileRenameEdits::default();
        let mut svelte = WorkspaceEdit::default();
        for (server, run) in servers.into_iter().zip(ready) {
            let Some(run) = run else {
                // It failed or timed out, unless its binary turned out to be missing.
                if !server.is_missing() {
                    out.errors.push(format!("{} was not ready to update imports", server.name));
                }
                continue;
            };
            let t = Target::new(server, run);
            let Some(params) = Self::file_op_params(&t, "willRename", &moves) else {
                if t.server.config.tsserver_project && t.caps().commands().iter().any(|c| c == ts_file_moves::COMMAND) {
                    out.servers.push(t.server.name.clone());
                    let opened = self.open_for_file_op(&t, &moves);
                    for (from, to, _) in &moves {
                        let r: IdeResult<Value> = self
                            .call(
                                &t,
                                "workspace/executeCommand",
                                ts_file_moves::request(from, to),
                                Some(&cancel),
                                LONG_TIMEOUT,
                            )
                            .await;
                        match r {
                            Ok(result) => out.edit.files.extend(ts_file_moves::edit(&result).files),
                            Err(e) if e.kind == ErrorKind::Cancelled && cancel.is_cancelled() => return Err(e),
                            Err(e) => out.errors.push(e.message),
                        }
                    }
                    drop(opened);
                } else if t.server.name == svelte_file_moves::SERVER {
                    out.servers.push(t.server.name.clone());
                    let opened = self.open_for_file_op(&t, &moves);
                    for (from, to, _) in &moves {
                        if cancel.is_cancelled() {
                            return Err(IdeError::cancelled());
                        }
                        let r: IdeResult<Option<lsp::WorkspaceEdit>> = self
                            .call(
                                &t,
                                svelte_file_moves::METHOD,
                                svelte_file_moves::request(from, to),
                                Some(&cancel),
                                LONG_TIMEOUT,
                            )
                            .await;
                        // VS Code asks after the move; here the edits join the move's preview and
                        // undo, so the request comes first. The server takes it for the move
                        // itself: its project then holds the file at `to`, read before anything is
                        // there. Asking for the way back restores its project, whether the move is
                        // made or not; the documents it dropped are sent again.
                        let back: IdeResult<Value> = self
                            .call(
                                &t,
                                svelte_file_moves::METHOD,
                                svelte_file_moves::request(to, from),
                                None,
                                LONG_TIMEOUT,
                            )
                            .await;
                        if let Err(e) = back {
                            tracing::debug!("{}: {}: {e:?}", t.server.name, svelte_file_moves::METHOD);
                        }
                        self.reopen_svelte_documents(&t, from);
                        match r {
                            Ok(Some(edit)) => {
                                svelte.files.extend(convert::workspace_edit(&self.conv(t.enc()), edit).files)
                            }
                            Ok(None) => {}
                            Err(e) if e.kind == ErrorKind::Cancelled && cancel.is_cancelled() => return Err(e),
                            Err(e) => out.errors.push(e.message),
                        }
                    }
                    drop(opened);
                }
                continue;
            };
            out.servers.push(t.server.name.clone());
            let opened = self.open_for_file_op(&t, &moves);
            let r: IdeResult<Option<lsp::WorkspaceEdit>> =
                self.call(&t, "workspace/willRenameFiles", params, Some(&cancel), LONG_TIMEOUT).await;
            drop(opened);
            match r {
                Ok(Some(edit)) => out.edit.files.extend(convert::workspace_edit(&self.conv(t.enc()), edit).files),
                Ok(None) => {}
                Err(e) if e.kind == ErrorKind::Cancelled && cancel.is_cancelled() => return Err(e),
                Err(e) => out.errors.push(e.message),
            }
        }
        // After the others: what they already update is left out.
        svelte_file_moves::merge(&mut out.edit, svelte, &moves);
        Ok(out)
    }

    /// Whether a running Java server serves one of `paths`.
    pub fn has_java_server(&self, paths: &[PathBuf]) -> bool {
        !self.java_targets(paths.iter()).is_empty()
    }

    fn java_targets<'a>(&self, paths: impl Iterator<Item = &'a PathBuf>) -> Vec<Target> {
        let java = LanguageId::new("java");
        let mut targets: Vec<Target> = Vec::new();
        for s in paths.flat_map(|path| self.servers_for(&java, path)) {
            if !targets.iter().any(|t| t.server.id == s.id)
                && let Some(run) = s.running()
            {
                targets.push(Target::new(s, run));
            }
        }
        targets
    }

    /// The edits a move would make for Java files and folders that are copied instead (`copies`: from → to, before
    /// the copy). A copy doesn't wait for a server to start: only the running ones are asked.
    ///
    /// `texts` is what the copy of each Java file will have. Edits are positions in the text the server has, and a
    /// server may read a file on disk differently, so each file is open there with that very text for the request.
    /// Fails when an editor has it open with another one.
    pub async fn java_copy_edits(
        &self,
        copies: &[(PathBuf, PathBuf)],
        texts: &[(PathBuf, String)],
    ) -> IdeResult<FileRenameEdits> {
        let java = LanguageId::new("java");
        let kinds: Vec<(PathBuf, PathBuf, bool)> =
            copies.iter().map(|(from, to)| (from.clone(), to.clone(), from.is_dir())).collect();
        let unsure = |path: &Path| {
            IdeError::invalid(format!(
                "{} has unsaved changes or is open in another way than as this Java file",
                path.display()
            ))
        };
        let mut out = FileRenameEdits::default();
        for t in &self.java_targets(copies.iter().map(|(from, _)| from)) {
            let Some(params) = Self::file_op_params(t, "willRename", &kinds) else { continue };
            if !t.caps().open_close {
                return Err(IdeError::invalid(format!("{} doesn't take the text of files", t.server.name)));
            }
            let mut opened = scope::TransientFiles::empty(self, t);
            let mut versions = Vec::with_capacity(texts.len());
            for (path, text) in texts {
                let version = self.served_version(t, path, text).ok_or_else(|| unsure(path))?;
                if version.is_none() && !opened.hold_alone(path, &java, text) {
                    return Err(unsure(path));
                }
                versions.push(version);
            }
            let edit = self.copy_edit(t, params).await?;
            for ((path, text), version) in texts.iter().zip(&versions) {
                // An editor may have opened, changed or closed the file meanwhile.
                let taken = version.is_none() && !t.server.suppresses_diagnostics(path);
                if taken || self.served_version(t, path, text).as_ref() != Some(version) {
                    return Err(IdeError::invalid(format!("{} was changed meanwhile", path.display())));
                }
            }
            out.servers.push(t.server.name.clone());
            out.edit.files.extend(edit.files);
        }
        Ok(out)
    }

    /// `workspace/willRenameFiles` with `params`, asked again while the server still takes in a file change and
    /// withdraws its answer (`ContentModified`).
    async fn copy_edit(&self, t: &Target, params: Value) -> IdeResult<WorkspaceEdit> {
        let start = std::time::Instant::now();
        let mut attempt = 0;
        loop {
            let left = DEFAULT_TIMEOUT.saturating_sub(start.elapsed());
            let r: IdeResult<Option<lsp::WorkspaceEdit>> =
                self.call(t, "workspace/willRenameFiles", params.clone(), None, left).await;
            match r {
                Err(e) if e.kind == ErrorKind::Cancelled => {
                    attempt += 1;
                    if attempt >= RENAME_ATTEMPTS || start.elapsed() + RENAME_RETRY_DELAY >= DEFAULT_TIMEOUT {
                        return Err(IdeError::invalid(format!(
                            "{} was still analysing a change and withdrew its answer",
                            t.server.name
                        )));
                    }
                    tokio::time::sleep(RENAME_RETRY_DELAY).await;
                }
                r => {
                    return Ok(r?.map(|edit| convert::workspace_edit(&self.conv(t.enc()), edit)).unwrap_or_default());
                }
            }
        }
    }

    /// The document and version at which an editor has `path` open on `t` with exactly `text`,
    /// `Some(None)` when no editor has it open. `None`: open with another text, on another server
    /// or through a link, or `t` was restarted.
    pub(crate) fn served_version(&self, t: &Target, path: &Path, text: &str) -> Option<Option<(DocId, i32)>> {
        t.server.running().filter(|run| run.generation == t.run.generation)?;
        let docs = self.docs.lock();
        let mut version = None;
        for (id, d) in docs.iter().filter(|(_, d)| d.path == path || d.canonical == path) {
            let served = d.servers.iter().any(|a| a.server.id == t.server.id && a.opened_gen == Some(t.run.generation));
            if d.path != path || !served || d.text.as_str() != text {
                return None;
            }
            version = Some((*id, d.version));
        }
        Some(version)
    }

    /// Tells running servers that files or folders moved (`moves`: from → to, after the move).
    pub fn did_rename_files(&self, moves: &[(PathBuf, PathBuf)]) {
        if !moves.is_empty() {
            self.configuration_cache.lock().invalidate_paths();
        }
        let moves: Vec<(PathBuf, PathBuf, bool)> =
            moves.iter().map(|(f, t)| (f.clone(), t.clone(), t.is_dir())).collect();
        let servers: Vec<Arc<Server>> = self.servers.lock().clone();
        for s in servers {
            let Some(run) = s.running() else { continue };
            let t = Target::new(s.clone(), run);
            let Some(params) = Self::file_op_params(&t, "didRename", &moves) else { continue };
            if let Err(e) = t.run.peer.notify("workspace/didRenameFiles", params) {
                tracing::debug!("{}: didRenameFiles: {e}", s.name);
            }
        }
    }
}
