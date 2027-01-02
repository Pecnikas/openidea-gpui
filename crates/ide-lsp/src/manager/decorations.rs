//! What the editor draws over the text: inlay hints, semantic tokens, lenses, links and colours.

use crate::*;

/// rust-analyzer is asked for the semantic tokens of the lines on screen in a file longer than this.
const SEMANTIC_TOKENS_LINES: usize = 3000;

/// The `data` of a `SemanticTokens` answer.
fn semantic_token_array(v: &Value) -> Option<Vec<i64>> {
    Some(v.get("data")?.as_array()?.iter().map(|n| n.as_i64().unwrap_or(0)).collect())
}

impl LspManager {
    pub async fn inlay_hints(&self, doc: DocId, range: Range) -> IdeResult<Vec<InlayHint>> {
        let (snap, targets) = self.doc_targets(doc, "inlay hints", |c| c.has("inlayHintProvider")).await?;
        let angular = angular::serves_inlay_hints(snap.language.as_str(), snap.text.as_str());
        let requests = targets
            .iter()
            .filter(|t| (angular || t.server.name != angular::SERVER) && !t.server.roslyn_loading_workspace(&t.run))
            .map(|t| {
                let params = json!({ "textDocument": snap.ident(), "range": snap.range(t, range) });
                async move {
                    (
                        t,
                        self.call_retrying::<_, Option<Vec<lsp::InlayHint>>>(
                            t,
                            "textDocument/inlayHint",
                            params,
                            DEFAULT_TIMEOUT,
                        )
                        .await,
                    )
                }
            });
        let mut out = Outcome::new();
        for (t, r) in join_all(requests).await {
            match r {
                Ok(hints) => {
                    let conv = self.conv(t.enc());
                    let tsserver = t.server.config.tsserver_project;
                    let text = snap.text.as_str();
                    let acc = out.value.get_or_insert_with(Vec::new);
                    acc.extend(
                        hints
                            .unwrap_or_default()
                            .into_iter()
                            .map(|h| convert::inlay_hint(&conv, &snap.path, h))
                            // The TypeScript servers send all parameter names: keep WebStorm's.
                            .filter(|h| {
                                !tsserver
                                    || h.kind != InlayKind::Parameter
                                    || ts_parameter_hints::shown_at(&text[snap.text.byte_offset(h.position)..])
                            }),
                    );
                }
                Err(e) => out.fail(e),
            }
        }
        let mut v = out.finish(Vec::new())?;
        v.extend(self.closing_label_hints(doc, range));
        v.sort_by_key(|h| h.position);
        Ok(v)
    }

    pub async fn semantic_tokens(&self, doc: DocId) -> IdeResult<Option<SemanticTokens>> {
        let snap = self.snapshot(doc)?;
        let targets: Vec<_> = self
            .doc_ready_targets(&snap, &snap.servers, |c| {
                (c.semantic_tokens_full() || c.semantic_tokens_range()) && c.semantic_legend.is_some()
            })
            .await
            .into_iter()
            .filter(|t| !t.server.roslyn_loading_workspace(&t.run) && !t.server.is_first_loading())
            .collect();
        let Some(t) = targets.iter().find(|t| t.caps().semantic_tokens_full()).or(targets.first()) else {
            return Ok(None);
        };
        let by_range = |doc_state: Option<&DocState>| {
            !t.caps().semantic_tokens_full()
                // The whole of a file of ten thousand lines takes it seconds after every edit, the lines on screen a moment.
                || (t.server.name == "rust-analyzer"
                    && t.caps().semantic_tokens_range()
                    && snap.text.as_str().lines().nth(SEMANTIC_TOKENS_LINES).is_some())
                || doc_state.and_then(|d| d.semantic_by_range) == Some((t.server.id, t.run.generation))
        };
        if by_range(self.docs.lock().get(&doc)) {
            return Ok(Some(self.decoded_semantic_tokens(t, &snap, &[], true)));
        }
        let data = match self.semantic_token_data(doc, &snap, t).await {
            Ok(Some(data)) => data,
            Ok(None) => return Ok(None),
            // Any failure, not one server's wording: a size limit, a timeout on a huge file…
            Err(e)
                if t.caps().semantic_tokens_range()
                    && !matches!(e.kind, ErrorKind::Cancelled | ErrorKind::Unavailable) =>
            {
                tracing::debug!("{}: semanticTokens/full: {}; asking by range", t.server.name, e.message);
                if let Some(d) = self.docs.lock().get_mut(&doc) {
                    d.semantic_by_range = Some((t.server.id, t.run.generation));
                    d.semantic_tokens = None;
                }
                return Ok(Some(self.decoded_semantic_tokens(t, &snap, &[], true)));
            }
            Err(e) => return Err(e),
        };
        // The server said that it is loading after it was asked.
        if t.server.is_first_loading() {
            return Ok(None);
        }
        Ok(Some(self.decoded_semantic_tokens(t, &snap, &data, false)))
    }

    /// The semantic tokens of `range` (`textDocument/semanticTokens/range`), for a document whose
    /// whole-file answer came back `by_range`.
    pub async fn semantic_tokens_range(
        &self,
        doc: DocId,
        range: Range,
        cancel: CancellationToken,
    ) -> IdeResult<Option<SemanticTokens>> {
        let snap = self.snapshot(doc)?;
        let targets: Vec<_> = self
            .doc_ready_targets(&snap, &snap.servers, |c| c.semantic_tokens_range() && c.semantic_legend.is_some())
            .await
            .into_iter()
            .filter(|t| !t.server.roslyn_loading_workspace(&t.run) && !t.server.is_first_loading())
            .collect();
        let Some(t) = targets.first() else { return Ok(None) };
        let params = json!({ "textDocument": snap.ident(), "range": snap.range(t, range) });
        // The first answer waits for the analysis of the whole workspace; a scroll or an edit cancels it.
        let timeout = Duration::from_secs(60);
        let r = self.call_value(t, "textDocument/semanticTokens/range", params, Some(&cancel), timeout).await?;
        let Some(data) = semantic_token_array(&r) else { return Ok(None) };
        Ok(Some(self.decoded_semantic_tokens(t, &snap, &data, false)))
    }

    fn decoded_semantic_tokens(&self, t: &Target, snap: &DocSnap, data: &[i64], by_range: bool) -> SemanticTokens {
        let (enc, legend) = {
            let caps = t.caps();
            (caps.encoding, caps.semantic_legend.clone().unwrap_or_default())
        };
        let text = (enc != Encoding::Utf16 && !data.is_empty())
            .then(|| self.text_for_path(&snap.path).unwrap_or(snap.text.clone()));
        SemanticTokens {
            data: convert::decode_semantic_tokens(data, enc, text.as_deref()),
            token_types: legend.0,
            token_modifiers: legend.1,
            server: Some(t.server.display_name().unwrap_or_else(|| t.server.name.clone())),
            plugin_tokens: Vec::new(),
            by_range,
        }
    }

    /// The server's raw token data for the document: a delta on its previous answer when it
    /// supports them, else (or when the delta can't be used) everything.
    async fn semantic_token_data(&self, doc: DocId, snap: &DocSnap, t: &Target) -> IdeResult<Option<Arc<Vec<i64>>>> {
        let previous = t
            .caps()
            .semantic_tokens_delta()
            .then(|| {
                let docs = self.docs.lock();
                let p = docs.get(&doc)?.semantic_tokens.as_ref()?;
                (p.server == t.server.id && p.generation == t.run.generation)
                    .then(|| (p.result_id.clone(), p.data.clone()))
            })
            .flatten();
        let mut answer = None;
        if let Some((result_id, base)) = previous {
            let params = json!({ "textDocument": snap.ident(), "previousResultId": result_id });
            match self.call_value_retrying(t, "textDocument/semanticTokens/full/delta", params, DEFAULT_TIMEOUT).await {
                Ok(v) if !v.is_null() => {
                    let data = match v.get("edits").and_then(Value::as_array) {
                        Some(edits) => convert::apply_semantic_token_edits(&base, edits),
                        None => semantic_token_array(&v),
                    };
                    answer = data.map(|d| (v.get("resultId").and_then(Value::as_str).map(str::to_owned), d));
                }
                Ok(_) => {}
                Err(e) => tracing::debug!("{}: semanticTokens/full/delta: {}", t.server.name, e.message),
            }
        }
        if answer.is_none() {
            let params = json!({ "textDocument": snap.ident() });
            let r = self.call_value_retrying(t, "textDocument/semanticTokens/full", params, DEFAULT_TIMEOUT).await?;
            answer = (!r.is_null()).then_some(r).and_then(|v| {
                Some((v.get("resultId").and_then(Value::as_str).map(str::to_owned), semantic_token_array(&v)?))
            });
        }
        let Some((result_id, data)) = answer else {
            if let Some(d) = self.docs.lock().get_mut(&doc) {
                d.semantic_tokens = None;
            }
            return Ok(None);
        };
        let data = Arc::new(data);
        if let Some(d) = self.docs.lock().get_mut(&doc) {
            d.semantic_tokens = result_id.map(|result_id| SemanticTokensResult {
                server: t.server.id,
                generation: t.run.generation,
                result_id,
                data: data.clone(),
            });
        }
        Ok(Some(data))
    }

    /// The document's code lenses, resolved. Without `implementations`, java-analyzer's implementation
    /// counts are left out; its reference counts always are, as Code Vision counts usages itself.
    pub async fn code_lens(&self, doc: DocId, implementations: bool) -> IdeResult<Vec<CodeLens>> {
        let (snap, targets) = self.doc_targets(doc, "code lens", |c| c.has("codeLensProvider")).await?;
        let requests = targets.iter().filter(|t| !t.server.roslyn_loading_workspace(&t.run)).map(|t| {
            let params = json!({ "textDocument": snap.ident() });
            async move {
                let lenses = self
                    .call_retrying::<_, Option<Vec<lsp::CodeLens>>>(t, "textDocument/codeLens", params, DEFAULT_TIMEOUT)
                    .await?;
                let mut lenses = lenses.unwrap_or_default();
                // Counting them on resolve searches the whole project for every declaration.
                if t.server.name == "java-analyzer" {
                    lenses.retain(|l| {
                        let counts = l.data.as_ref().and_then(|d| d.get("implementations")).and_then(Value::as_bool);
                        l.command.is_some()
                            || counts.is_none_or(|of_implementations| of_implementations && implementations)
                    });
                }
                if !t.caps().has_sub("codeLensProvider", "resolveProvider") {
                    return Ok::<_, IdeError>((t, lenses));
                }
                let resolved = join_all(lenses.into_iter().map(|l| async move {
                    if l.command.is_some() {
                        return l;
                    }
                    let original = l.clone();
                    self.call::<_, lsp::CodeLens>(t, "codeLens/resolve", l, None, DEFAULT_TIMEOUT)
                        .await
                        .unwrap_or(original)
                }))
                .await;
                Ok((t, resolved))
            }
        });
        let mut out = Outcome::new();
        for r in join_all(requests).await {
            match r {
                Ok((t, lenses)) => {
                    let conv = self.conv(t.enc());
                    let acc = out.value.get_or_insert_with(Vec::new);
                    acc.extend(lenses.into_iter().map(|l| convert::code_lens(&conv, &snap.path, l)));
                }
                Err(e) => out.fail(e),
            }
        }
        out.finish(Vec::new())
    }

    /// The document's links; ones without a target are resolved when the server can.
    pub async fn document_links(&self, doc: DocId) -> IdeResult<Vec<DocumentLink>> {
        let (snap, targets) = self.doc_targets(doc, "document links", |c| c.has("documentLinkProvider")).await?;
        let requests = targets.iter().map(|t| {
            let params = json!({ "textDocument": snap.ident() });
            async move {
                let links = self
                    .call::<_, Option<Vec<lsp::DocumentLink>>>(
                        t,
                        "textDocument/documentLink",
                        params,
                        None,
                        DEFAULT_TIMEOUT,
                    )
                    .await?
                    .unwrap_or_default();
                if !t.caps().has_sub("documentLinkProvider", "resolveProvider") {
                    return Ok::<_, IdeError>((t, links));
                }
                let resolved = join_all(links.into_iter().map(|l| async move {
                    if l.target.is_some() {
                        return l;
                    }
                    let original = l.clone();
                    self.call::<_, lsp::DocumentLink>(t, "documentLink/resolve", l, None, DEFAULT_TIMEOUT)
                        .await
                        .unwrap_or(original)
                }))
                .await;
                Ok((t, resolved))
            }
        });
        let mut out = Outcome::new();
        for r in join_all(requests).await {
            match r {
                Ok((t, links)) => {
                    let conv = self.conv(t.enc());
                    let acc = out.value.get_or_insert_with(Vec::new);
                    acc.extend(links.into_iter().filter_map(|l| convert::document_link(&conv, &snap.path, l)));
                }
                Err(e) => out.fail(e),
            }
        }
        out.finish(Vec::new())
    }

    /// The colors the servers find in the document (`textDocument/documentColor`), each tagged with
    /// its server for [`Self::color_presentations`]. An answer for an older version is dropped.
    pub async fn document_colors(&self, doc: DocId) -> IdeResult<Vec<DocumentColor>> {
        let (snap, targets) = self.doc_targets(doc, "document colors", |c| c.has("colorProvider")).await?;
        let requests = targets.iter().map(|t| {
            let params = json!({ "textDocument": snap.ident() });
            async move {
                let colors = self
                    .call_retrying::<_, Option<Vec<lsp::ColorInformation>>>(
                        t,
                        "textDocument/documentColor",
                        params,
                        DEFAULT_TIMEOUT,
                    )
                    .await;
                (t, colors)
            }
        });
        let mut out = Outcome::new();
        for (t, r) in join_all(requests).await {
            match r {
                Ok(colors) => {
                    let conv = self.conv(t.enc());
                    let acc = out.value.get_or_insert_with(Vec::new);
                    acc.extend(
                        colors
                            .unwrap_or_default()
                            .into_iter()
                            .map(|c| convert::document_color(&conv, &snap.path, t.server.id, c)),
                    );
                }
                Err(e) => out.fail(e),
            }
        }
        if self.docs.lock().get(&doc).is_none_or(|d| d.version != snap.version) {
            return Err(IdeError::cancelled());
        }
        out.finish(Vec::new())
    }

    /// How `color.server` would write `color` at its range (`textDocument/colorPresentation`).
    pub async fn color_presentations(&self, doc: DocId, color: DocumentColor) -> IdeResult<Vec<ColorPresentation>> {
        let snap = self.snapshot(doc)?;
        let Some(server) = snap.servers.iter().find(|s| s.id == color.server) else { return Ok(Vec::new()) };
        let Some(t) =
            self.doc_ready_targets(&snap, std::slice::from_ref(server), |c| c.has("colorProvider")).await.pop()
        else {
            return Ok(Vec::new());
        };
        let params = json!({
            "textDocument": snap.ident(),
            "color": { "red": color.red, "green": color.green, "blue": color.blue, "alpha": color.alpha },
            "range": snap.range(&t, color.range),
        });
        let list: Option<Vec<lsp::ColorPresentation>> =
            self.call(&t, "textDocument/colorPresentation", params, None, DEFAULT_TIMEOUT).await?;
        if self.docs.lock().get(&doc).is_none_or(|d| d.version != snap.version) {
            return Err(IdeError::cancelled());
        }
        let conv = self.conv(t.enc());
        Ok(list
            .unwrap_or_default()
            .into_iter()
            .map(|p| convert::color_presentation(&conv, &snap.path, color.range, p))
            .collect())
    }
}
