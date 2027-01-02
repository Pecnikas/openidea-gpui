//! Document symbols and highlights, workspace symbols, call and type hierarchies.

use crate::*;

/// A supertype JDT found as a class in a project's class folder (Kotlin compiled for Java code) is the project's
/// source file, whole, with the declaration as its selection.
fn project_source_item(root: &Path, mut item: HierarchyItem) -> HierarchyItem {
    let Some(uri) = item.uri.as_deref().filter(|u| u.starts_with("jdt://contents/") && u.contains(".class")) else {
        return item;
    };
    let Some(source) = library_source::folder_class(uri)
        .and_then(|(package, class)| library_source::project_class_source(root, &package, &class))
    else {
        return item;
    };
    let Ok(text) = std::fs::read_to_string(&source) else { return item };
    item.selection_range = library_source::declaration_range(&text, &item.name);
    item.range = Range { start: Pos::new(0, 0), end: Pos::new(text.lines().count() as u32, 0) };
    item.path = source.into();
    item.uri = None;
    item
}

/// Hands the Go code of a template to gopls. Of a place that has none in the generated code, as `package`, its answer
/// marks words that have nothing to do with it.
const TEMPL: &str = "templ";

fn keep_the_same_word(text: &DocText, pos: Pos, found: &mut Vec<Highlight>) {
    let written = |range: Range| text.as_str().get(text.byte_offset(range.start)..text.byte_offset(range.end));
    let word = text.word_range_at(pos).and_then(written);
    found.retain(|h| word.is_some() && written(h.range) == word);
}

/// Preparing a call / type hierarchy found no symbol at the position: the UI
/// then retries at the enclosing declaration.
fn no_hierarchy_target() -> IdeError {
    IdeError::not_found("No symbol to show the hierarchy of at the caret")
}

impl LspManager {
    pub async fn document_highlights(&self, doc: DocId, pos: Pos) -> IdeResult<Vec<Highlight>> {
        let (snap, targets) =
            self.doc_targets(doc, "document highlights", |c| c.has("documentHighlightProvider")).await?;
        let mut out = Outcome::new();
        for t in &targets {
            let r = self
                .call::<_, Option<Vec<lsp::DocumentHighlight>>>(
                    t,
                    "textDocument/documentHighlight",
                    snap.pos_params(t, pos),
                    None,
                    DEFAULT_TIMEOUT,
                )
                .await;
            match r {
                Ok(Some(hs)) if !hs.is_empty() => {
                    let conv = self.conv(t.enc());
                    let mut found: Vec<Highlight> = hs
                        .into_iter()
                        .filter_map(|h| {
                            let mut h = convert::highlight(&conv, &snap.path, h);
                            h.range = self.clip_injected_range(doc, h.range)?;
                            Some(h)
                        })
                        .collect();
                    if t.server.name == TEMPL {
                        keep_the_same_word(&snap.text, pos, &mut found);
                    }
                    return Ok(found);
                }
                Ok(_) => out.value = Some(Vec::new()),
                Err(e) => out.fail(e),
            }
        }
        out.finish(Vec::new())
    }

    pub async fn document_symbols(&self, doc: DocId) -> IdeResult<Option<Vec<OutlineItem>>> {
        let snap = self.snapshot(doc)?;
        let targets = self.doc_ready_targets(&snap, &snap.servers, |c| c.has("documentSymbolProvider")).await;
        let servers: Vec<_> = targets.iter().map(|t| (t.server.id, t.run.generation)).collect();
        let version = snap.version;
        let started = std::time::Instant::now();
        let me = self.me.upgrade().ok_or_else(IdeError::cancelled)?;
        let (answer, joined) = {
            let mut docs = self.docs.lock();
            // A notebook cell's version moves before its servers get the text: don't join across that.
            let mut d = docs.get_mut(&doc).filter(|d| d.version == version && d.notebook.is_none());
            let asking = d
                .as_ref()
                .and_then(|d| d.symbols.as_ref())
                .filter(|r| r.version == version && r.servers == servers)
                .and_then(|r| r.answer.upgrade())
                .filter(|s| s.peek().is_none());
            match asking {
                Some(shared) => (shared, Some((snap, targets))),
                None => {
                    let shared: SharedSymbols =
                        async move { me.ask_document_symbols(&snap, &targets).await }.boxed().shared();
                    if let Some(d) = d.as_mut() {
                        d.symbols = shared.downgrade().map(|answer| SymbolsRequest { version, servers, answer });
                    }
                    (shared, None)
                }
            }
        };
        let result = answer.clone().await;
        // Only requests in flight are shared: a server can answer differently for the same text
        // later (a build, a classpath or settings change), so the next caller asks again.
        {
            let mut docs = self.docs.lock();
            if let Some(d) = docs.get_mut(&doc)
                && d.symbols.as_ref().and_then(|r| r.answer.upgrade()).is_some_and(|s| s.ptr_eq(&answer))
            {
                d.symbols = None;
            }
        }
        // A caller that joined late would have had its own timeout: a failure isn't its answer.
        // It asks again within what is left of that timeout.
        match (result, joined) {
            (Err(e), Some((snap, targets))) => match DEFAULT_TIMEOUT.checked_sub(started.elapsed()) {
                Some(left) => {
                    tokio::time::timeout(left, self.ask_document_symbols(&snap, &targets)).await.unwrap_or(Err(e))
                }
                None => Err(e),
            },
            (result, _) => result,
        }
    }

    /// Callers after this don't join a symbols request of `path` (of every document for `None`)
    /// sent before: the server analysed again (a build, a classpath change).
    pub(crate) fn forget_document_symbols(&self, path: Option<&Path>) {
        for d in self.docs.lock().values_mut().filter(|d| path.is_none_or(|p| d.path == p)) {
            d.symbols = None;
        }
    }

    async fn ask_document_symbols(&self, snap: &DocSnap, targets: &[Target]) -> SymbolsAnswer {
        let mut out = Outcome::new();
        for t in targets {
            let params = json!({ "textDocument": snap.ident() });
            match self
                .call::<_, Option<lsp::DocumentSymbolResponse>>(
                    t,
                    "textDocument/documentSymbol",
                    params,
                    None,
                    DEFAULT_TIMEOUT,
                )
                .await
            {
                Ok(Some(r)) => return Ok(Some(convert::document_symbols(&self.conv(t.enc()), &snap.path, r))),
                Ok(None) => out.value = Some(Some(Vec::new())),
                Err(e) => out.fail(e),
            }
        }
        out.finish(None)
    }

    pub async fn workspace_symbols(&self, query: &str, cancel: CancellationToken) -> IdeResult<Vec<WorkspaceSymbol>> {
        let servers: Vec<Arc<Server>> = self.servers.lock().clone();
        let targets = self.ready_targets(&servers, |c| c.has("workspaceSymbolProvider")).await;
        if targets.is_empty() {
            return Err(unsupported(&servers, "workspace symbols"));
        }
        let requests = targets.iter().map(|t| {
            let cancel = &cancel;
            async move {
                let r = self
                    .call::<_, Option<lsp::WorkspaceSymbolResponse>>(
                        t,
                        "workspace/symbol",
                        json!({ "query": query }),
                        Some(cancel),
                        DEFAULT_TIMEOUT,
                    )
                    .await;
                (t, r)
            }
        });
        let mut out = Outcome::new();
        for (t, r) in join_all(requests).await {
            match r {
                Ok(r) => {
                    let acc = out.value.get_or_insert_with(Vec::new);
                    if let Some(r) = r {
                        let syms = convert::workspace_symbols(&self.conv(t.enc()), r);
                        self.note_virtual(&t.server, syms.iter().map(|s| s.location.uri.as_deref()));
                        acc.extend(syms);
                    }
                }
                Err(e) => out.fail(e),
            }
        }
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        out.finish(Vec::new())
    }

    pub async fn call_hierarchy(
        &self,
        doc: DocId,
        pos: Pos,
        direction: HierarchyDirection,
        cancel: CancellationToken,
    ) -> IdeResult<CallHierarchy> {
        let (snap, targets) = self.doc_targets(doc, "call hierarchy", |c| c.has("callHierarchyProvider")).await?;
        let t = &targets[0];
        let cancel = &cancel;
        let items: Option<Vec<lsp::CallHierarchyItem>> = self
            .call(t, "textDocument/prepareCallHierarchy", snap.pos_params(t, pos), Some(cancel), DEFAULT_TIMEOUT)
            .await?;
        let items = items.filter(|i| !i.is_empty()).ok_or_else(no_hierarchy_target)?;
        let root = convert::call_item(&self.conv(t.enc()), &items[0], Vec::new());
        let query = || async {
            let mut out = Vec::new();
            for item in &items {
                let params = json!({ "item": item });
                match direction {
                    HierarchyDirection::Incoming => {
                        let calls: Option<Vec<lsp::CallHierarchyIncomingCall>> =
                            self.call(t, "callHierarchy/incomingCalls", params, Some(cancel), LONG_TIMEOUT).await?;
                        let conv = self.conv(t.enc());
                        for c in calls.unwrap_or_default() {
                            let (path, _) = uri_target(c.from.uri.as_str());
                            let ranges = c.from_ranges.iter().map(|r| conv.range(&path, *r)).collect();
                            out.extend(convert::call_item(&conv, &c.from, ranges));
                        }
                    }
                    HierarchyDirection::Outgoing => {
                        let calls: Option<Vec<lsp::CallHierarchyOutgoingCall>> =
                            self.call(t, "callHierarchy/outgoingCalls", params, Some(cancel), LONG_TIMEOUT).await?;
                        let conv = self.conv(t.enc());
                        let (src, _) = uri_target(item.uri.as_str());
                        for c in calls.unwrap_or_default() {
                            let ranges = c.from_ranges.iter().map(|r| conv.range(&src, *r)).collect();
                            out.extend(
                                convert::call_item(&conv, &c.to, ranges)
                                    .map(|to| HierarchyItem { from_path: Some(src.clone().into()), ..to }),
                            );
                        }
                    }
                }
            }
            Ok(out)
        };
        let (out, mut incomplete) = match direction {
            // Callers are references: they may sit in files outside the server's scope.
            HierarchyDirection::Incoming => {
                let files = |v: &Vec<HierarchyItem>| {
                    v.iter().filter(|i| i.uri.is_none()).map(|i| i.path.to_path_buf()).collect()
                };
                let w = self.widened(&snap, t, pos, cancel, query, files, |_| {}).await?;
                (w.second.unwrap_or(w.first), w.incomplete)
            }
            HierarchyDirection::Outgoing => (query().await?, None),
        };
        let mut out = out;
        if direction == HierarchyDirection::Incoming {
            let kotlin = match root.as_ref().filter(|r| r.uri.is_none()) {
                Some(r) => {
                    let name = r.name.split('(').next().unwrap_or_default().to_owned();
                    let (callers, missing) =
                        self.kotlin_callers(&r.path, r.selection_range.start.line, &name, cancel).await;
                    incomplete = incomplete.or(missing);
                    callers
                }
                None => Vec::new(),
            };
            for caller in
                kotlin.into_iter().chain(self.go_mentions_beyond_search(&snap, t, pos, cancel, true).await.callers)
            {
                match out.iter_mut().find(|i| i.path == caller.path && i.range == caller.range) {
                    Some(item) => item.from_ranges.extend(caller.from_ranges),
                    None => out.push(caller),
                }
            }
        }
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        self.note_virtual(&t.server, out.iter().chain(&root).map(|i| i.uri.as_deref()));
        Ok(CallHierarchy { root, items: out, incomplete })
    }

    /// The type at `pos` as the server's type hierarchy names it (with its `detail`, the
    /// package for Java); `None` when there is no type there.
    pub async fn prepare_type_hierarchy(&self, doc: DocId, pos: Pos) -> IdeResult<Option<HierarchyItem>> {
        let (snap, targets) = self.doc_targets(doc, "type hierarchy", |c| c.has("typeHierarchyProvider")).await?;
        let t = &targets[0];
        let items: Option<Vec<serde_json::Value>> =
            self.call(t, "textDocument/prepareTypeHierarchy", snap.pos_params(t, pos), None, DEFAULT_TIMEOUT).await?;
        let conv = self.conv(t.enc());
        Ok(items
            .unwrap_or_default()
            .iter()
            .filter_map(convert::type_item_from_json)
            .find_map(|i| convert::type_item(&conv, &i)))
    }

    pub async fn type_hierarchy(
        &self,
        doc: DocId,
        pos: Pos,
        direction: HierarchyDirection,
        cancel: CancellationToken,
    ) -> IdeResult<Vec<HierarchyItem>> {
        let (snap, targets) = self.doc_targets(doc, "type hierarchy", |c| c.has("typeHierarchyProvider")).await?;
        let t = &targets[0];
        let cancel = Some(&cancel);
        // Items stay raw JSON: they go back to the server as they came (`data`),
        // and lsp-types mistypes `tags` (jdtls sends an array).
        let items: Option<Vec<serde_json::Value>> =
            self.call(t, "textDocument/prepareTypeHierarchy", snap.pos_params(t, pos), cancel, DEFAULT_TIMEOUT).await?;
        let items = items.filter(|i| !i.is_empty()).ok_or_else(no_hierarchy_target)?;
        let method = match direction {
            HierarchyDirection::Incoming => "typeHierarchy/supertypes",
            HierarchyDirection::Outgoing => "typeHierarchy/subtypes",
        };
        let mut out = Vec::new();
        for item in items {
            let related: Option<Vec<serde_json::Value>> =
                self.call(t, method, json!({ "item": item }), cancel, LONG_TIMEOUT).await?;
            let conv = self.conv(t.enc());
            out.extend(
                related
                    .unwrap_or_default()
                    .iter()
                    .filter_map(convert::type_item_from_json)
                    .filter_map(|i| convert::type_item(&conv, &i)),
            );
        }
        self.note_virtual(&t.server, out.iter().map(|i| i.uri.as_deref()));
        if direction == HierarchyDirection::Incoming {
            let root = self.project_root.clone();
            out = tokio::task::spawn_blocking(move || {
                out.into_iter().map(|item| project_source_item(&root, item)).collect::<Vec<_>>()
            })
            .await
            .map_err(|e| IdeError::internal(e.to_string()))?;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_word_at_the_caret_is_marked_in_a_template() {
        let text = DocText::new("package views\n\ntempl Row(name string) {\n\t<b>{ name }</b>\n}\n");
        let mark = |line, from, to| Highlight {
            range: Range { start: Pos::new(line, from), end: Pos::new(line, to) },
            kind: HighlightKind::Text,
        };
        let kept = |pos, mut found: Vec<Highlight>| {
            keep_the_same_word(&text, pos, &mut found);
            found.iter().map(|h| h.range.start.line).collect::<Vec<_>>()
        };
        assert_eq!(kept(Pos::new(0, 2), vec![mark(2, 10, 14), mark(3, 6, 10)]), [0; 0]);
        assert_eq!(kept(Pos::new(2, 11), vec![mark(2, 10, 14), mark(3, 6, 10)]), [2, 3]);
    }
}
