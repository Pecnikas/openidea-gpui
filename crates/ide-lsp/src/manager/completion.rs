//! Completion, inline completion, hover and signature help.

use crate::*;

pub(crate) const COMPLETION_TIMEOUT: Duration = Duration::from_secs(5);

impl LspManager {
    /// Trigger characters the language servers for `doc` declare for completion, in order and once each.
    pub async fn completion_triggers(&self, doc: DocId) -> IdeResult<Vec<String>> {
        let (_snap, targets) = self.popup_targets(doc, "completion", |c| c.has("completionProvider")).await?;
        let mut triggers = std::collections::BTreeSet::new();
        for target in targets {
            triggers.extend(target.caps().completion_triggers());
        }
        Ok(triggers.into_iter().collect())
    }

    pub async fn completion(
        &self,
        doc: DocId,
        pos: Pos,
        trigger: Option<String>,
        cancel: CancellationToken,
    ) -> IdeResult<CompletionList> {
        let snap = self.snapshot(doc)?;
        if snap.servers.is_empty() {
            let text = snap.text.as_str();
            let offset = snap.text.byte_offset(pos);
            if let Some(list) = unity_shaders::completion(&snap.language, text, offset, pos)
                .or_else(|| unity_ui::completion(&snap.language, text, offset, pos))
            {
                return Ok(list);
            }
        }
        let (snap, targets) = self.popup_targets(doc, "completion", |c| c.has("completionProvider")).await?;
        let requests = targets.iter().filter(|t| snap.asks(t, pos)).map(|t| {
            let context = match &trigger {
                Some(ch) if t.caps().completion_triggers().contains(ch) => {
                    json!({ "triggerKind": 2, "triggerCharacter": ch })
                }
                _ => json!({ "triggerKind": 1 }),
            };
            let mut params = snap.pos_params(t, pos);
            params["context"] = context;
            let cancel = &cancel;
            async move {
                let r = self.call_value(t, "textDocument/completion", params, Some(cancel), COMPLETION_TIMEOUT);
                (t, r.await)
            }
        });
        let mut out = Outcome::new();
        for (t, result) in join_all(requests).await {
            match result {
                Ok(v) => {
                    let (incomplete, mut items) = convert::parse_completion_response(v);
                    if t.server.name == jdtls::SERVER
                        && !cancel.is_cancelled()
                        && !items.iter().any(|i| i.kind == Some(lsp::CompletionItemKind::METHOD))
                        && jdtls::type_receiver(&snap.text.as_str()[..snap.text.byte_offset(pos)])
                        && t.caps().commands().iter().any(|c| c == jdtls::STATIC_METHODS)
                    {
                        let params = json!({
                            "command": jdtls::STATIC_METHODS,
                            "arguments": [snap.uri, pos.line, pos.col]
                        });
                        if let Ok(extra) = self
                            .call_value(t, "workspace/executeCommand", params, Some(&cancel), Duration::from_secs(1))
                            .await
                        {
                            items.extend(convert::parse_completion_response(extra).1);
                        }
                    }
                    let injected = self.is_injected_doc(doc);
                    let mut non_injected_bound: Option<bool> = None;
                    let conv = self.conv(t.enc());
                    let list = out.value.get_or_insert(CompletionList { is_incomplete: false, items: Vec::new() });
                    list.is_incomplete |= incomplete;
                    list.items.extend(items.into_iter().filter_map(|i| {
                        let mut item = convert::completion_item(&conv, &snap.path, i, t.server.id);
                        let keep = if injected {
                            self.bound_completion(doc, &mut item)
                        } else if let Some(keep) = non_injected_bound {
                            keep
                        } else {
                            let keep = self.bound_completion(doc, &mut item);
                            non_injected_bound = Some(keep);
                            keep
                        };
                        keep.then_some(item)
                    }));
                }
                Err(e) => out.fail(e),
            }
        }
        out.finish(CompletionList { is_incomplete: false, items: Vec::new() })
    }

    /// LSP 3.18 `textDocument/inlineCompletion` from every server advertising
    /// `inlineCompletionProvider` (`automatic`: triggered by typing, not explicitly).
    pub async fn inline_completion(
        &self,
        doc: DocId,
        pos: Pos,
        automatic: bool,
        cancel: CancellationToken,
    ) -> IdeResult<Vec<InlineCompletionItem>> {
        let (snap, targets) = self.doc_targets(doc, "inline completion", |c| c.has("inlineCompletionProvider")).await?;
        let requests = targets.iter().map(|t| {
            let mut params = snap.pos_params(t, pos);
            params["context"] = json!({ "triggerKind": if automatic { 2 } else { 1 } });
            let cancel = &cancel;
            async move {
                let r = self.call_value(t, "textDocument/inlineCompletion", params, Some(cancel), COMPLETION_TIMEOUT);
                (t, r.await)
            }
        });
        let mut out = Outcome::new();
        for (t, result) in join_all(requests).await {
            match result {
                Ok(v) => {
                    let conv = self.conv(t.enc());
                    let items = convert::inline_completion_items(&conv, &snap.path, v, t.server.id);
                    out.value.get_or_insert_with(Vec::new).extend(items);
                }
                Err(e) => out.fail(e),
            }
        }
        out.finish(Vec::new())
    }

    pub async fn resolve_completion(&self, doc: DocId, mut item: CompletionItem) -> IdeResult<CompletionItem> {
        let original = item.clone();
        let host_doc = doc;
        let doc = self.resolve_injected_origin(doc, &mut item.data)?;
        let snap = self.snapshot(doc)?;
        let Some(server) = snap.servers.iter().find(|s| s.id == item.server) else { return Ok(original) };
        let Some(t) = self
            .doc_ready_targets(&snap, std::slice::from_ref(server), |c| {
                c.has_sub("completionProvider", "resolveProvider")
            })
            .await
            .pop()
        else {
            return Ok(original);
        };
        if let Some(command) = item.command.take() {
            item.command = Some(self.injected_command(doc, command)?.1);
        }
        let lsp_item = convert::lsp_completion_item(&snap.text, t.enc(), &item);
        let resolved: lsp::CompletionItem =
            self.call(&t, "completionItem/resolve", lsp_item, None, DEFAULT_TIMEOUT).await?;
        if doc != host_doc {
            self.check_injected_request(doc, snap.version)?;
        }
        let mut out = item;
        convert::overlay_completion(&self.conv(t.enc()), &snap.path, &mut out, resolved, false);
        if !self.bound_completion(doc, &mut out) {
            return Err(IdeError::cancelled());
        }
        Ok(out)
    }

    pub async fn hover(&self, doc: DocId, pos: Pos, cancel: CancellationToken) -> IdeResult<Option<Hover>> {
        let snap = self.snapshot(doc)?;
        if snap.servers.is_empty() {
            let text = snap.text.as_str();
            let offset = snap.text.byte_offset(pos);
            if let Some(hover) = unity_shaders::hover(&snap.language, text, offset)
                .or_else(|| unity_ui::hover(&snap.language, text, offset))
            {
                return Ok(Some(hover));
            }
        }
        let (snap, targets) = self.popup_targets(doc, "hover", |c| c.has("hoverProvider")).await?;
        let mut out = Outcome::new();
        for t in targets.iter().filter(|t| snap.asks(t, pos)) {
            let r: IdeResult<Option<lsp::Hover>> =
                loading::while_loading(&t.server, Some(&cancel), loading::LOADING_WAIT, Option::is_none, || {
                    self.call(t, "textDocument/hover", snap.pos_params(t, pos), Some(&cancel), DEFAULT_TIMEOUT)
                })
                .await;
            match r {
                // Still loading: no documentation yet, not an error.
                Err(e) if e.kind == ErrorKind::TimedOut && t.server.is_loading() => out.value = Some(None),
                Ok(Some(h)) => {
                    if let Some(mut h) = convert::hover(&self.conv(t.enc()), &snap.path, h) {
                        if let Some(range) = h.range {
                            let Some(range) = self.clip_injected_range(doc, range) else { continue };
                            h.range = Some(range);
                        }
                        return Ok(Some(h));
                    }
                    out.value = Some(None);
                }
                Ok(None) => out.value = Some(None),
                Err(e) if e.kind == ErrorKind::Cancelled => return Err(e),
                Err(e) => out.fail(e),
            }
        }
        out.finish(None)
    }

    pub async fn signature_help(&self, doc: DocId, pos: Pos) -> IdeResult<Option<SignatureHelp>> {
        let (snap, targets) = self.popup_targets(doc, "signature help", |c| c.has("signatureHelpProvider")).await?;
        let mut out = Outcome::new();
        for t in targets.iter().filter(|t| snap.asks(t, pos)) {
            let mut params = snap.pos_params(t, pos);
            params["context"] = json!({ "triggerKind": 1, "isRetrigger": false });
            match self
                .call::<_, Option<lsp::SignatureHelp>>(t, "textDocument/signatureHelp", params, None, DEFAULT_TIMEOUT)
                .await
            {
                Ok(Some(h)) => {
                    if let Some(h) = convert::signature_help(t.enc(), h) {
                        return Ok(Some(h));
                    }
                    out.value = Some(None);
                }
                Ok(None) => out.value = Some(None),
                Err(e) => out.fail(e),
            }
        }
        out.finish(None)
    }
}
