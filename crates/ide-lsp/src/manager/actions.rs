//! Code actions and the commands behind them.

use crate::*;

/// Whole-file `source.*` actions (Optimize Imports, fix all) don't act on
/// diagnostics; passing them makes some servers hold back (tsserver keeps
/// unused imports while the file has errors).
fn source_actions_only(only: &[String]) -> bool {
    !only.is_empty() && only.iter().all(|k| k == "source" || k.starts_with("source."))
}

impl LspManager {
    pub async fn code_actions(&self, doc: DocId, range: Range, only: Vec<String>) -> IdeResult<Vec<CodeAction>> {
        self.query_code_actions(doc, range, only, None).await.map(|q| q.actions)
    }

    /// Like [`Self::code_actions`], only from servers that are already running and ready: never
    /// waits for a server that is still starting.
    pub async fn code_actions_now(&self, doc: DocId, range: Range, only: Vec<String>) -> IdeResult<Vec<CodeAction>> {
        let snap = self.snapshot(doc)?;
        let targets = self.doc_ready_now_targets(&snap, &snap.servers, |c| c.has("codeActionProvider"));
        if targets.is_empty() {
            return Err(unsupported(&snap.servers, "code actions"));
        }
        self.code_actions_for_targets(doc, &snap, &targets, range, &only, None).await.map(|q| q.actions)
    }

    /// Like [`Self::code_actions`], cancellable, with the servers' advertised kinds.
    pub async fn code_action_query(
        &self,
        doc: DocId,
        range: Range,
        only: Vec<String>,
        cancel: CancellationToken,
    ) -> IdeResult<CodeActionQuery> {
        let result = self.query_code_actions(doc, range, only, Some(&cancel)).await;
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        result
    }

    async fn query_code_actions(
        &self,
        doc: DocId,
        range: Range,
        only: Vec<String>,
        cancel: Option<&CancellationToken>,
    ) -> IdeResult<CodeActionQuery> {
        let (snap, targets) = self.doc_targets(doc, "code actions", |c| c.has("codeActionProvider")).await?;
        self.code_actions_for_targets(doc, &snap, &targets, range, &only, cancel).await
    }

    async fn code_actions_for_targets(
        &self,
        doc: DocId,
        snap: &DocSnap,
        targets: &[Target],
        range: Range,
        only: &[String],
        cancel: Option<&CancellationToken>,
    ) -> IdeResult<CodeActionQuery> {
        let advertised_kinds = targets.iter().try_fold(Vec::<String>::new(), |mut acc, t| {
            for k in t.caps().code_action_kinds()? {
                if !acc.contains(&k) {
                    acc.push(k);
                }
            }
            Some(acc)
        });
        let with_diagnostics = !source_actions_only(only);
        let requests = targets.iter().map(|t| {
            let lsp_range = snap.range(t, range);
            let diagnostics: Vec<lsp::Diagnostic> = if with_diagnostics {
                t.server.diagnostics_matching(&snap.path, |d| convert::ranges_overlap(d.range, lsp_range))
            } else {
                Vec::new()
            };
            let mut context = json!({ "diagnostics": diagnostics, "triggerKind": 1 });
            if !only.is_empty() {
                context["only"] = json!(only);
            }
            let params = json!({ "textDocument": snap.ident(), "range": lsp_range, "context": context });
            async move {
                (
                    t,
                    self.call::<_, Option<Vec<lsp::CodeActionOrCommand>>>(
                        t,
                        "textDocument/codeAction",
                        params,
                        cancel,
                        DEFAULT_TIMEOUT,
                    )
                    .await,
                )
            }
        });
        let mut out = Outcome::new();
        for (t, r) in join_all(requests).await {
            match r {
                Ok(actions) => {
                    let conv = self.conv(t.enc());
                    let acc = out.value.get_or_insert_with(Vec::new);
                    let caps = t.caps();
                    acc.extend(
                        actions
                            .unwrap_or_default()
                            .into_iter()
                            .map(|a| {
                                let mut action =
                                    convert::code_action(&conv, &snap.path, a, t.server.id, &t.server.name);
                                self.tag_injected_origin(doc, &mut action.data);
                                self.tag_injected_command(doc, action.server, &mut action.command);
                                action
                            })
                            // Servers may ignore `only`, and the kinds kept for this one.
                            .filter(|a| caps.restriction.keeps_action(a.kind.as_deref())),
                    );
                }
                Err(e) => out.fail(e),
            }
        }
        out.finish(Vec::new()).map(|actions| CodeActionQuery { actions, advertised_kinds })
    }

    pub async fn resolve_code_action(&self, doc: DocId, mut action: CodeAction) -> IdeResult<CodeAction> {
        let original = action.clone();
        let host_doc = doc;
        let doc = self.resolve_injected_origin(doc, &mut action.data)?;
        let snap = self.snapshot(doc)?;
        let servers: Vec<Arc<Server>> = match snap.servers.iter().find(|s| s.id == action.server) {
            Some(s) => vec![s.clone()],
            None => self.servers.lock().iter().filter(|s| s.id == action.server).cloned().collect(),
        };
        let Some(t) =
            self.doc_ready_targets(&snap, &servers, |c| c.has_sub("codeActionProvider", "resolveProvider")).await.pop()
        else {
            return Ok(original);
        };
        if let Some(command) = action.command.take() {
            action.command = Some(self.injected_command(doc, command)?.1);
        }
        // rust-analyzer returns the action without its edit while it loads the project.
        let nothing = |a: &lsp::CodeAction| a.edit.is_none() && a.command.is_none();
        let resolved: lsp::CodeAction = loading::while_loading(&t.server, None, loading::LOADING_WAIT, nothing, || {
            self.call(&t, "codeAction/resolve", convert::lsp_code_action(&action), None, DEFAULT_TIMEOUT)
        })
        .await?;
        #[allow(clippy::print_stderr)]
        eprintln!("DIAG asked {} got {}", serde_json::json!(convert::lsp_code_action(&action)), serde_json::json!(resolved));
        if doc != host_doc {
            self.check_injected_request(doc, snap.version)?;
        }
        let mut action = convert::merge_code_action(&self.conv(t.enc()), action, resolved);
        self.tag_injected_origin(doc, &mut action.data);
        self.tag_injected_command(doc, action.server, &mut action.command);
        Ok(action)
    }

    pub async fn execute_command(&self, doc: DocId, command: Command) -> IdeResult<()> {
        if command.command == injections::COMMAND {
            self.refresh_injections(doc).await?;
        }
        let (doc, command, server) = self.injected_command(doc, command)?;
        let servers = match self.snapshot(doc) {
            Ok(snap) => snap.servers,
            Err(_) => self.servers.lock().clone(),
        };
        let name = command.command.clone();
        let servers: Vec<_> = servers.into_iter().filter(|s| server.is_none_or(|id| s.id == id)).collect();
        let targets = self.ready_targets(&servers, |c| c.commands().contains(&name)).await;
        let t = targets
            .first()
            .ok_or_else(|| IdeError::unavailable(format!("no language server provides command `{name}`")))?;
        let params = json!({ "command": command.command, "arguments": command.arguments });
        let _: Value = self.call(t, "workspace/executeCommand", params, None, LONG_TIMEOUT).await?;
        Ok(())
    }

    /// Runs vtsls' own `command` for `doc`. typescript-language-server, TypeScript 7 and the
    /// Vue / Astro servers have none of these commands: they need vtsls.
    pub(crate) async fn vtsls_command(
        &self,
        doc: DocId,
        command: &str,
        arguments: impl FnOnce(&DocSnap, &Target) -> Option<Value>,
        cancel: Option<&CancellationToken>,
    ) -> IdeResult<(Target, Value)> {
        let snap = self.snapshot(doc)?;
        let t = self
            .ready_targets(&snap.servers, |c| c.commands().iter().any(|c| c == command))
            .await
            .into_iter()
            .find(|t| t.server.name == "vtsls")
            .ok_or_else(|| IdeError::unavailable("This needs the vtsls TypeScript language server"))?;
        let arguments =
            arguments(&snap, &t).ok_or_else(|| IdeError::invalid(format!("invalid `{command}` arguments")))?;
        let params = json!({ "command": command, "arguments": arguments });
        let result = self.call(&t, "workspace/executeCommand", params, cancel, LONG_TIMEOUT).await?;
        Ok((t, result))
    }

    /// The version of the TypeScript that vtsls runs for `doc` (tsserver's `status`).
    pub async fn typescript_version(&self, doc: DocId) -> IdeResult<String> {
        let (_, result) = self
            .vtsls_command(
                doc,
                "typescript.tsserverRequest",
                |_, _| Some(json!(["status", {}, { "expectsResult": true }])),
                None,
            )
            .await?;
        typescript_status_version(&result).ok_or_else(|| IdeError::internal("tsserver did not report its version"))
    }

    /// Opens the `tsconfig.json` / `jsconfig.json` of `doc`'s project, or the TS Server log:
    /// vtsls answers with `window/showDocument` (or a message when there is none).
    pub async fn open_typescript_file(&self, doc: DocId, what: TypeScriptFile) -> IdeResult<()> {
        let (command, with_uri) = match what {
            TypeScriptFile::ProjectConfig => {
                let snap = self.snapshot(doc)?;
                let js = snap.language.as_str().starts_with("javascript");
                (if js { "javascript.goToProjectConfig" } else { "typescript.goToProjectConfig" }, true)
            }
            TypeScriptFile::ServerLog => ("typescript.openTsServerLog", false),
        };
        self.vtsls_command(doc, command, |snap, _| Some(if with_uri { json!([snap.uri]) } else { json!([]) }), None)
            .await?;
        Ok(())
    }

    /// The files tsserver suggests for vtsls' Move to File `command` (from a code action).
    pub async fn move_to_file_targets(
        &self,
        doc: DocId,
        command: Command,
        cancel: CancellationToken,
    ) -> IdeResult<Vec<PathBuf>> {
        let snap = self.snapshot(doc)?;
        let request = ts_file_moves::move_to_file_suggestions_request(&snap.path, &command.arguments)
            .ok_or_else(|| IdeError::invalid("invalid Move to File command"))?;
        let (_, result) = self
            .vtsls_command(doc, ts_file_moves::COMMAND, |_, _| request.get("arguments").cloned(), Some(&cancel))
            .await?;
        Ok(ts_file_moves::move_to_file_suggestions(&result))
    }

    /// Whether a server of `doc` (`server`, when given) provides the command `name`. Code actions
    /// can carry commands other editors' extensions run themselves after the edit (vtsls'
    /// `_typescript.didOrganizeImports`): no server provides those.
    pub async fn provides_command(&self, doc: DocId, server: Option<ide_core::ServerId>, name: &str) -> bool {
        if name == injections::COMMAND {
            return self.provides_injected_command(doc, server);
        }
        let servers = match self.snapshot(doc) {
            Ok(snap) => snap.servers,
            Err(_) => self.servers.lock().clone(),
        };
        self.ready_targets(&servers, |c| c.commands().iter().any(|c| c == name))
            .await
            .iter()
            .any(|t| server.is_none_or(|s| t.server.id == s))
    }

    async fn command_target(&self, doc: DocId, server: ide_core::ServerId, name: &str) -> IdeResult<Target> {
        let snap = self.snapshot(doc)?;
        self.ready_targets(&snap.servers, |c| c.commands().iter().any(|c| c == name))
            .await
            .into_iter()
            .find(|t| t.server.id == server)
            .ok_or_else(|| IdeError::unavailable(format!("no language server provides command `{name}`")))
    }

    /// The entries a lazyEnum form field offers for `query` (`interactive/listEnum`), on the
    /// interactive server of `doc`. An empty list when the server does not do interactive resolution.
    pub async fn resolve_enum(
        &self,
        doc: DocId,
        server: ide_core::ServerId,
        query: EnumQuery,
        cancel: CancellationToken,
    ) -> IdeResult<Vec<FormEnumEntry>> {
        let interactive = {
            let servers = match self.snapshot(doc) {
                Ok(snap) => snap.servers,
                Err(_) => self.servers.lock().clone(),
            };
            servers.iter().find(|s| s.id == server).and_then(|s| s.running()).is_some_and(|run| {
                run.caps
                    .read()
                    .raw
                    .pointer("/experimental/interactiveResolveProvider/kinds")
                    .and_then(Value::as_array)
                    .is_some_and(|k| k.iter().any(|v| v == "command"))
            })
        };
        if !interactive {
            return Ok(Vec::new());
        }
        let snap = self.snapshot(doc)?;
        let t = self
            .ready_targets(&snap.servers, |_| true)
            .await
            .into_iter()
            .find(|t| t.server.id == server)
            .ok_or_else(|| IdeError::unavailable("language server is not running"))?;
        let params = json!({ "source": query.source, "config": query.config, "query": query.query });
        self.call(&t, "interactive/listEnum", params, Some(&cancel), LONG_TIMEOUT).await
    }

    /// Resolve only after explicit invocation; previews must never ask for input.
    pub async fn resolve_command(
        &self,
        doc: DocId,
        server: ide_core::ServerId,
        command: Command,
        answers: Vec<FormAnswer>,
        cancel: CancellationToken,
    ) -> IdeResult<Option<CommandForm>> {
        let (doc, command, pinned) = self.injected_command(doc, command)?;
        if pinned.is_some_and(|id| id != server) {
            return Err(IdeError::cancelled());
        }
        // Nothing to ask for a command its server doesn't provide (executing it decides).
        if !self.provides_command(doc, Some(server), &command.command).await {
            return Ok(None);
        }
        let t = self.command_target(doc, server, &command.command).await?;
        let interactive = t.server.name == "gopls"
            && t.caps()
                .raw
                .pointer("/experimental/interactiveResolveProvider/kinds")
                .and_then(Value::as_array)
                .is_some_and(|k| k.iter().any(|v| v == "command"));
        if !interactive {
            return Ok(None);
        }
        let params = json!({ "command": command.command, "arguments": command.arguments, "formAnswers": answers });
        let response: Value = self.call(&t, "command/resolve", params, Some(&cancel), LONG_TIMEOUT).await?;
        let parse_error = |e: serde_json::Error| IdeError::internal(format!("invalid command form: {e}"));
        let fields = response.get("formFields").filter(|v| !v.is_null()).cloned().unwrap_or(json!([]));
        for field in fields.as_array().into_iter().flatten() {
            if !matches!(
                field.pointer("/type/kind").and_then(Value::as_str),
                Some("string" | "enum" | "lazyEnum" | "file")
            ) {
                return Err(IdeError::unavailable("unsupported command input type"));
            }
        }
        let mut command = Some(Command {
            title: command.title,
            command: response
                .get("command")
                .and_then(Value::as_str)
                .ok_or_else(|| IdeError::internal("command form omitted command"))?
                .to_owned(),
            arguments: serde_json::from_value(response.get("arguments").cloned().unwrap_or(json!([])))
                .map_err(parse_error)?,
        });
        self.tag_injected_command(doc, server, &mut command);
        Ok(Some(CommandForm {
            command: command.expect("resolved command"),
            form_fields: serde_json::from_value(fields).map_err(parse_error)?,
            form_answers: serde_json::from_value(
                response.get("formAnswers").filter(|v| !v.is_null()).cloned().unwrap_or(json!([])),
            )
            .map_err(parse_error)?,
        }))
    }

    /// Execute on the originating server and return files from successfully applied edits.
    pub async fn execute_action_command(
        &self,
        doc: DocId,
        server: ide_core::ServerId,
        command: Command,
        answers: Vec<FormAnswer>,
        cancel: CancellationToken,
    ) -> IdeResult<Vec<PathBuf>> {
        if command.command == injections::COMMAND {
            self.refresh_injections(doc).await?;
        }
        let (doc, command, pinned) = self.injected_command(doc, command)?;
        if pinned.is_some_and(|id| id != server) {
            return Err(IdeError::cancelled());
        }
        let t = self.command_target(doc, server, &command.command).await?;
        let open_created = t.server.name == "gopls" && command.command == "gopls.add_test";
        let mut edits = self.applied_edits.subscribe();
        let mut params = json!({ "command": command.command, "arguments": command.arguments });
        if !answers.is_empty() {
            params["formAnswers"] = json!(answers);
        }
        let _: Value = self.call(&t, "workspace/executeCommand", params, Some(&cancel), LONG_TIMEOUT).await?;
        let mut created = Vec::new();
        while let Ok((origin, edit)) = edits.try_recv() {
            if open_created && origin == server {
                for file in edit.files {
                    if let ide_core::FileEdit::Create { path, .. } = file {
                        created.push(path.into());
                    }
                }
            }
        }
        Ok(created)
    }
}

#[cfg(test)]
mod code_action_tests {
    use super::source_actions_only;

    #[test]
    fn source_kinds_skip_diagnostics() {
        let kinds = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(source_actions_only(&kinds(&["source.organizeImports"])));
        assert!(source_actions_only(&kinds(&["source", "source.fixAll"])));
        assert!(!source_actions_only(&kinds(&[])));
        assert!(!source_actions_only(&kinds(&["quickfix"])));
        assert!(!source_actions_only(&kinds(&["source.organizeImports", "refactor"])));
        assert!(!source_actions_only(&kinds(&["sourcefoo"])));
    }
}
