//! Find usages: the servers' references, the files beyond their scope, reads and writes.

use crate::*;

/// Explicit project-wide Find/Show Usages (#7376): a large workspace (e.g. jdtls or Roslyn's
/// first solution compilation) can take longer than `LONG_TIMEOUT`, and the user cancels it from
/// the Find tool window or popup instead.
const USAGES_TIMEOUT: Duration = Duration::from_secs(300);

/// Finding out which usages write the symbol: the usages are shown already, so it has to be short.
const ACCESS_TIMEOUT: Duration = Duration::from_secs(5);

const MAX_ACCESS_FILES: usize = 200;

/// Normalizes URIs and clamps positions on an incoming LSP 3.17 `$/progress` partial
/// references payload, parsing per element so one malformed item never drops a whole batch.
fn parse_partial_locations(mut val: Value, conv: &convert::Conv<'_>, server_name: &str) -> Vec<Location> {
    virtual_doc::normalize_uris(&mut val);
    convert::clamp_positions(&mut val);
    let Value::Array(items) = val else {
        if !val.is_null() {
            tracing::warn!("{server_name}: ignoring non-array partial references payload");
        }
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match serde_json::from_value::<lsp::Location>(item) {
            Ok(loc) => {
                if let Some(converted) = conv.location(&loc) {
                    out.push(converted);
                }
            }
            Err(e) => {
                tracing::warn!("{server_name}: skipping invalid partial reference location: {e}");
            }
        }
    }
    out
}

/// Time between two updates of a streamed usage list. Every update carries the whole list, so the
/// time grows with it: a search with tens of thousands of usages doesn't keep resending them.
fn partial_interval(shown: usize) -> Duration {
    const BASE: Duration = Duration::from_millis(60);
    const LOCATIONS_PER_STEP: usize = 1000;
    BASE * u32::try_from(shown / LOCATIONS_PER_STEP).unwrap_or(u32::MAX).clamp(1, 50)
}

impl LspManager {
    /// References of the symbol at `pos`. With `project_wide`, files outside
    /// the servers' analysis scope that mention the name are opened for the
    /// search (see [`scope`]); without, only what the servers analyse counts
    /// (cheap, for bulk scans over many symbols). Java: without `libraries`,
    /// only the workspace's sources are searched (`libraries_skipped`); with
    /// it and `project_wide`, those found there arrive on `partial` before
    /// the dependencies and the JDK are searched.
    #[allow(clippy::too_many_arguments)]
    pub async fn references_streaming(
        &self,
        doc: DocId,
        pos: Pos,
        include_declaration: bool,
        project_wide: bool,
        libraries: bool,
        cancel: CancellationToken,
        partial: PartialReferences<'_>,
    ) -> IdeResult<References> {
        let snap = self.snapshot(doc)?;
        if snap.language.as_str() != "java"
            && let Some(result) = self.configuration_navigation(&snap, pos, true, include_declaration, &cancel).await?
        {
            return Ok(result);
        }
        // Scoped probes back code lenses and bulk analysis. Keep their native cost;
        // configuration indexing is reserved for explicit, project-wide usages.
        let configuration = async {
            if project_wide && snap.language.as_str() == "java" {
                self.configuration_navigation(&snap, pos, true, include_declaration, &cancel).await
            } else {
                Ok(None)
            }
        };
        let native =
            self.native_references(doc, pos, include_declaration, project_wide, libraries, cancel.clone(), partial);
        futures::pin_mut!(configuration, native);
        let (configuration, result) = match futures::future::select(configuration, native).await {
            futures::future::Either::Left((configuration, native)) => (configuration, native.await),
            futures::future::Either::Right((result, configuration)) => {
                // The configuration index is rebuilt after Java changes, which takes seconds in a
                // project with many dependencies: the usages found meanwhile are shown first.
                if let (Some(partial), Ok(found)) = (partial, &result)
                    && !found.locations.is_empty()
                {
                    partial(found.clone());
                }
                (configuration.await, result)
            }
        };
        let configuration = configuration?;
        let mut result = result?;
        if project_wide {
            let scan = self.kotlin_usages(&snap, pos, &cancel).await;
            result.incomplete = result.incomplete.or(scan.incomplete);
            let kotlin = scan.locations;
            result.classified.extend(kotlin.iter().map(|location| ClassifiedReference {
                location: location.clone(),
                kind: ReferenceKind::Unknown,
                access: None,
                text: None,
            }));
            result.locations.extend(kotlin);
            convert::dedup_locations(&mut result.locations);
            let mut seen = std::collections::HashSet::new();
            result.classified.retain(|r| seen.insert(r.location.clone()));
        }
        if let Some(configuration) = configuration {
            result.locations.extend(configuration.locations);
            result.incomplete = result.incomplete.or(configuration.incomplete);
            convert::dedup_locations(&mut result.locations);
        }
        Ok(result)
    }

    #[allow(clippy::too_many_arguments)]
    async fn native_references(
        &self,
        doc: DocId,
        pos: Pos,
        include_declaration: bool,
        project_wide: bool,
        libraries: bool,
        cancel: CancellationToken,
        partial: PartialReferences<'_>,
    ) -> IdeResult<References> {
        let (snap, targets) = self.doc_targets(doc, "find references", |c| c.has("referencesProvider")).await?;
        // The extension preserves method identity before JDT collapses references to locations.
        // Old/custom servers retain the standard protocol, including cancellation and scope widening.
        if targets.len() == 1
            && targets[0].server.name == "jdtls"
            && targets[0].caps().commands().iter().any(|c| c == "openidea.java.usages")
        {
            let classified = async {
                let t = &targets[0];
                let extension_error = Mutex::new(None);
                let (snap, cancel, extension_error) = (&snap, &cancel, &extension_error);
                // `sources`: the workspace's source folders only, without dependency jars and the JDK.
                let query = |sources: bool| async move {
                    if cancel.is_cancelled() || self.docs.lock().get(&doc).is_none_or(|d| d.version != snap.version) {
                        return Err(IdeError::cancelled());
                    }
                    let params = snap.pos_params(t, pos);
                    let mut arguments = vec![
                        params["textDocument"]["uri"].clone(),
                        params["position"]["line"].clone(),
                        params["position"]["character"].clone(),
                        json!(include_declaration),
                    ];
                    if sources {
                        arguments.push(json!("sources"));
                    }
                    #[derive(serde::Deserialize)]
                    struct JavaReference {
                        #[serde(default)]
                        access: Option<ReferenceAccess>,
                        location: lsp::Location,
                        kind: ReferenceKind,
                        #[serde(default)]
                        text: Option<String>,
                    }
                    let result: IdeResult<Vec<JavaReference>> = self
                        .call(
                            t,
                            "workspace/executeCommand",
                            json!({ "command": "openidea.java.usages", "arguments": arguments }),
                            Some(cancel),
                            if project_wide { USAGES_TIMEOUT } else { LONG_TIMEOUT },
                        )
                        .await;
                    if let Err(e) = &result {
                        *extension_error.lock() = Some(e.clone());
                    }
                    let rows = result?;
                    if cancel.is_cancelled() || self.docs.lock().get(&doc).is_none_or(|d| d.version != snap.version) {
                        return Err(IdeError::cancelled());
                    }
                    let conv = self.conv(t.enc());
                    Ok(rows
                        .into_iter()
                        .filter_map(|r| {
                            conv.location(&r.location).map(|location| ClassifiedReference {
                                location,
                                kind: r.kind,
                                access: r.access,
                                text: r.text,
                            })
                        })
                        .collect::<Vec<_>>())
                };
                let files = |v: &Vec<ClassifiedReference>| {
                    v.iter().filter(|r| r.location.uri.is_none()).map(|r| r.location.path.to_path_buf()).collect()
                };
                let mut libraries_skipped = false;
                let widened = if project_wide {
                    // A library method has thousands of usages in the dependencies and the JDK,
                    // which take seconds to search: those in the sources (where scope widening
                    // searches again) are shown first, then the rest are searched once.
                    let shown = |first: &Vec<ClassifiedReference>| {
                        if let Some(partial) = partial
                            && !first.is_empty()
                        {
                            partial(References {
                                locations: first.iter().map(|r| r.location.clone()).collect(),
                                classified: first.clone(),
                                incomplete: None,
                                libraries_skipped: false,
                            });
                        }
                    };
                    let sources = self.widened(snap, t, pos, cancel, || query(true), files, shown).await?;
                    if let Some(e) = extension_error.lock().take() {
                        return Err(e);
                    }
                    let mut seen = std::collections::HashSet::new();
                    let found: Vec<_> = sources
                        .second
                        .into_iter()
                        .flatten()
                        .chain(sources.first)
                        .filter(|r| seen.insert(r.location.clone()))
                        .collect();
                    let all = if !libraries {
                        libraries_skipped = true;
                        Vec::new()
                    } else {
                        if let Some(partial) = partial
                            && !found.is_empty()
                        {
                            partial(References {
                                locations: found.iter().map(|r| r.location.clone()).collect(),
                                classified: found.clone(),
                                incomplete: sources.incomplete,
                                libraries_skipped: false,
                            });
                        }
                        query(false).await?
                    };
                    scope::Widened { first: all, second: Some(found), incomplete: sources.incomplete }
                } else {
                    // Scoped probes (usage counts, bulk scans) run for many symbols at once:
                    // without `libraries`, the dependencies and the JDK are not searched.
                    libraries_skipped = !libraries;
                    let first = query(!libraries).await?;
                    let empty = first.is_empty();
                    scope::Widened::only(first, empty, &t.server)
                };
                // A changed source also invalidates an earlier answer retained by scope widening.
                if cancel.is_cancelled() || self.docs.lock().get(&doc).is_none_or(|d| d.version != snap.version) {
                    return Err(IdeError::cancelled());
                }
                // Scope widening can retain the first answer after a failed second query.
                if let Some(e) = extension_error.lock().take() {
                    return Err(e);
                }
                let mut seen = std::collections::HashSet::new();
                // Prefer the second query's metadata for repeated locations.
                let classified: Vec<_> = widened
                    .second
                    .into_iter()
                    .flatten()
                    .chain(widened.first)
                    .filter(|r| seen.insert(r.location.clone()))
                    .collect();
                let locations: Vec<Location> = classified.iter().map(|r| r.location.clone()).collect();
                self.note_virtual(&t.server, locations.iter().map(|l| l.uri.as_deref()));
                self.note_arduino_sources(&t.server, &locations);
                Ok(References { locations, classified, incomplete: widened.incomplete, libraries_skipped })
            }
            .await;
            match classified {
                Ok(references) => return Ok(references),
                Err(e) => {
                    if e.kind == ErrorKind::Cancelled
                        || cancel.is_cancelled()
                        || self.docs.lock().get(&doc).is_none_or(|d| d.version != snap.version)
                    {
                        return Err(IdeError::cancelled());
                    }
                    // The standard references search the same sources and the dependencies too:
                    // after a search that ran out of time, it would only make the wait longer.
                    if is_timeout(&e) {
                        return Err(e);
                    }
                    if !self.java_usages_warned.swap(true, Ordering::Relaxed) {
                        tracing::warn!("Java usages extension failed; using standard references: {e}");
                    }
                }
            }
        }
        if project_wide && targets.iter().all(|t| t.server.roslyn_loading_workspace(&t.run)) {
            return Err(IdeError::unavailable("C# workspace is still loading"));
        }
        let single = targets.len() == 1;
        let requests = targets.iter().map(|t| {
            let (snap, cancel) = (&snap, &cancel);
            async move {
                if t.server.roslyn_loading_workspace(&t.run) {
                    return (t, Ok(scope::Widened::only(Vec::new(), true, &t.server)));
                }
                // The Angular server searches the file's own project only: more open
                // files don't widen it.
                let angular = t.server.name == angular::SERVER;
                // Only project-wide single-server searches stream `partialResultToken` chunks;
                // scoped Code Vision probes (`project_wide == false`) stay quiet single-shot calls.
                let stream_partial =
                    partial.filter(|_| project_wide && single && t.server.name != CSS_SERVER && !angular);
                // Preserves pass-1 locations across `scope::widened`'s second pass so pass-2
                // partial updates never shrink or replace already-shown usages in the UI.
                let streamed_baseline: Mutex<Option<Vec<Location>>> = Mutex::new(None);
                // What a query that failed (out of time, the server gone) had received by then.
                let cut_short: Mutex<Option<Vec<Location>>> = Mutex::new(None);
                let query = || {
                    let (streamed_baseline, cut_short) = (&streamed_baseline, &cut_short);
                    async move {
                        let mut params = snap.pos_params(t, pos);
                        params["context"] = json!({ "includeDeclaration": include_declaration });
                        let roslyn = t.server.name == roslyn::NAME;
                        let timeout = if project_wide && roslyn { USAGES_TIMEOUT } else { LONG_TIMEOUT };
                        let conv = self.conv(t.enc());
                        if let Some(on_partial) = stream_partial {
                            let mut stream = t.server.begin_partial_results();
                            params["partialResultToken"] = json!(stream.token());
                            let baseline = streamed_baseline.lock().clone();
                            let indexing_at_start = baseline.is_none() && t.server.indexing();
                            let mut pass_deduper = convert::LocationDeduper::default();
                            let mut pass_locs: Vec<Location> = Vec::new();
                            let mut ui_deduper = convert::LocationDeduper::default();
                            let mut ui_locs: Vec<Location> = Vec::new();
                            if let Some(base) = baseline {
                                for mut loc in base {
                                    if ui_deduper.insert(&mut loc) {
                                        ui_locs.push(loc);
                                    }
                                }
                            }
                            let mut has_workspace_loc = pass_locs.iter().any(|l| l.uri.is_none());
                            let mut emitted_once = false;
                            let mut dirty = false;
                            let mut last_emit = tokio::time::Instant::now();
                            let mut stream_closed = false;

                            let ingest = |val: Value,
                                              pass_deduper: &mut convert::LocationDeduper,
                                              pass_locs: &mut Vec<Location>,
                                              ui_deduper: &mut convert::LocationDeduper,
                                              ui_locs: &mut Vec<Location>,
                                              has_workspace_loc: &mut bool,
                                              dirty: &mut bool| {
                                let batch = parse_partial_locations(val, &conv, &t.server.name);
                                if batch.is_empty() {
                                    return;
                                }
                                let mut new_uris: Vec<Option<String>> = Vec::new();
                                for mut loc in batch {
                                    if loc.uri.is_none() {
                                        *has_workspace_loc = true;
                                    }
                                    if pass_deduper.insert(&mut loc) {
                                        let mut ui_loc = loc.clone();
                                        pass_locs.push(loc);
                                        if ui_deduper.insert(&mut ui_loc) {
                                            new_uris.push(ui_loc.uri.clone());
                                            ui_locs.push(ui_loc);
                                            *dirty = true;
                                        }
                                    }
                                }
                                if !new_uris.is_empty() {
                                    self.note_virtual(&t.server, new_uris.iter().map(Option::as_deref));
                                }
                            };

                            let call = self.call::<_, Option<Vec<lsp::Location>>>(
                                t,
                                "textDocument/references",
                                params,
                                Some(cancel),
                                USAGES_TIMEOUT,
                            );
                            futures::pin_mut!(call);
                            let mut last_batch = tokio::time::Instant::now();
                            let answer = loop {
                                let can_emit = dirty && !cancel.is_cancelled() && !(indexing_at_start && !has_workspace_loc);
                                let flush_at = last_emit + partial_interval(ui_locs.len());
                                let wait_flush = can_emit && emitted_once;
                                tokio::select! {
                                    biased;
                                    res = &mut call => break res,
                                    maybe_val = stream.recv(), if !stream_closed => {
                                        match maybe_val {
                                            Some(val) => {
                                                last_batch = tokio::time::Instant::now();
                                                ingest(
                                                    val,
                                                    &mut pass_deduper,
                                                    &mut pass_locs,
                                                    &mut ui_deduper,
                                                    &mut ui_locs,
                                                    &mut has_workspace_loc,
                                                    &mut dirty,
                                                );
                                                while let Some(more) = stream.try_recv() {
                                                    ingest(
                                                        more,
                                                        &mut pass_deduper,
                                                        &mut pass_locs,
                                                        &mut ui_deduper,
                                                        &mut ui_locs,
                                                        &mut has_workspace_loc,
                                                        &mut dirty,
                                                    );
                                                }
                                                let ready_to_emit = dirty
                                                    && !cancel.is_cancelled()
                                                    && !(indexing_at_start && !has_workspace_loc)
                                                    && (!emitted_once || last_emit.elapsed() >= partial_interval(ui_locs.len()));
                                                if ready_to_emit {
                                                    on_partial(References {
                                                        locations: ui_locs.clone(),
                                                                        ..Default::default()
                                                    });
                                                    emitted_once = true;
                                                    dirty = false;
                                                    last_emit = tokio::time::Instant::now();
                                                }
                                            }
                                            None => stream_closed = true,
                                        }
                                    }
                                    () = tokio::time::sleep_until(last_batch + timeout) => {
                                        break Err(rpc_err(
                                            &t.server.name,
                                            "textDocument/references",
                                            RpcError::Timeout,
                                        ));
                                    }
                                    () = tokio::time::sleep_until(flush_at), if wait_flush => {
                                        if dirty && !cancel.is_cancelled() && !(indexing_at_start && !has_workspace_loc) {
                                            on_partial(References {
                                                locations: ui_locs.clone(),
                                                        ..Default::default()
                                            });
                                            dirty = false;
                                            last_emit = tokio::time::Instant::now();
                                        }
                                    }
                                }
                            };
                            while let Some(val) = stream.try_recv() {
                                for mut loc in parse_partial_locations(val, &conv, &t.server.name) {
                                    if pass_deduper.insert(&mut loc) {
                                        pass_locs.push(loc);
                                    }
                                }
                            }
                            let final_locs = match answer {
                                Ok(locations) => locations,
                                Err(e) => {
                                    if e.kind != ErrorKind::Cancelled {
                                        *cut_short.lock() = Some(pass_locs);
                                    }
                                    return Err(e);
                                }
                            };
                            if let Some(raw) = final_locs {
                                for loc in raw.iter().filter_map(|l| conv.location(l)) {
                                    let mut loc = loc;
                                    if pass_deduper.insert(&mut loc) {
                                        pass_locs.push(loc);
                                    }
                                }
                            }
                            return Ok(pass_locs);
                        }
                        let locs: Option<Vec<lsp::Location>> =
                            self.call(t, "textDocument/references", params, Some(cancel), timeout).await?;
                        Ok(locs.unwrap_or_default().iter().filter_map(|l| conv.location(l)).collect::<Vec<Location>>())
                    }
                };
                let files =
                    |v: &Vec<Location>| v.iter().filter(|l| l.uri.is_none()).map(|l| l.path.to_path_buf()).collect();
                // With one server, what it finds in its own scope is shown while the files beyond
                // it are searched. The CSS server's answer still loses the rule's own selector.
                let shown = |first: &Vec<Location>| {
                    *streamed_baseline.lock() = Some(first.clone());
                    if let Some(partial) = partial
                        && single
                        && t.server.name != CSS_SERVER
                        && !first.is_empty()
                    {
                        self.note_virtual(&t.server, first.iter().map(|l| l.uri.as_deref()));
                        partial(References { locations: first.clone(), ..Default::default() });
                    }
                };
                let result = if project_wide && !angular {
                    self.widened(snap, t, pos, cancel, query, files, shown).await
                } else {
                    query().await.map(|first| {
                        let empty = first.is_empty();
                        scope::Widened::only(first, empty, &t.server)
                    })
                };
                // The usages received before the search broke off stay, marked as not all of them.
                let result = match (result, cut_short.into_inner()) {
                    (Ok(w), Some(received)) => Ok(scope::Widened {
                        second: Some(w.second.into_iter().flatten().chain(received).collect()),
                        incomplete: Some(ReferencesIncomplete::ServerFailed),
                        ..w
                    }),
                    (Err(e), Some(received)) if e.kind != ErrorKind::Cancelled && !received.is_empty() => {
                        tracing::debug!("{}: usages cut short: {}", t.server.name, e.message);
                        Ok(scope::Widened {
                            first: received,
                            second: None,
                            incomplete: Some(ReferencesIncomplete::ServerFailed),
                        })
                    }
                    (result, _) => result,
                };
                (t, result)
            }
        });
        // The Angular server lists the declaration even when not asked to: the one
        // the definition at `pos` points to is taken out of its answer. So does the CSS server
        // with a selector's own rule (`.button`), always: where CSS Modules Kit defines the class
        // name (`button`), vtsls lists the declaration itself when asked.
        let declarations = async {
            let listed =
                |t: &Target| (t.server.name == angular::SERVER && !include_declaration) || t.server.name == CSS_SERVER;
            if !targets.iter().any(listed) {
                return Vec::new();
            }
            let defining = self.doc_ready_targets(&snap, &snap.servers, |c| c.has("definitionProvider")).await;
            self.goto_in(&snap, &defining, "textDocument/definition", pos, Some(&cancel), None)
                .await
                .unwrap_or_default()
        };
        let (results, declarations) = futures::join!(join_all(requests), declarations);
        let mut out = Outcome::new();
        for (t, r) in results {
            match r {
                Ok(w) => {
                    let acc = out.value.get_or_insert_with(References::default);
                    let mut locs: Vec<Location> = w.first.into_iter().chain(w.second.into_iter().flatten()).collect();
                    if t.server.name == angular::SERVER {
                        locs.retain(|l| !declarations.contains(l));
                    } else if t.server.name == CSS_SERVER {
                        let overlaps = |a: &Location, b: &Location| {
                            a.path == b.path
                                && a.uri == b.uri
                                && a.range.start <= b.range.end
                                && b.range.start <= a.range.end
                        };
                        locs.retain(|l| !declarations.iter().any(|d| overlaps(d, l)));
                    }
                    self.note_virtual(&t.server, locs.iter().map(|l| l.uri.as_deref()));
                    self.note_arduino_sources(&t.server, &locs);
                    acc.locations.extend(locs);
                    acc.incomplete = acc.incomplete.or(w.incomplete);
                }
                Err(e) => out.fail(e),
            }
        }
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let mut v = out.finish(References::default())?;
        convert::dedup_locations(&mut v.locations);
        if project_wide && let Some(t) = targets.first().filter(|_| snap.language.as_str() == "go") {
            // Usages in other modules take a view per module: those in reach come first.
            if let Some(partial) = partial
                && !v.locations.is_empty()
            {
                partial(v.clone());
            }
            let shown = v.locations.len();
            v.locations.extend(self.go_mentions_beyond_search(&snap, t, pos, &cancel, false).await.locations);
            if cancel.is_cancelled() {
                return Err(IdeError::cancelled());
            }
            convert::dedup_locations(&mut v.locations);
            if t.caps().has("documentHighlightProvider") {
                if let Some(partial) = partial.filter(|_| v.locations.len() > shown) {
                    partial(v.clone());
                }
                v.classified = self.reference_access(t, &v.locations, &cancel).await;
                if cancel.is_cancelled() {
                    return Err(IdeError::cancelled());
                }
            }
        }
        Ok(v)
    }

    /// Which of a symbol's `locations` read and which write it, as the server's document
    /// highlights say: one request per file, since the answer covers the file's other usages.
    /// One entry per location, `Unknown` where the server gives no kind; empty when nothing
    /// is written, as for a function or a type.
    async fn reference_access(
        &self,
        t: &Target,
        locations: &[Location],
        cancel: &CancellationToken,
    ) -> Vec<ClassifiedReference> {
        let mut seen = std::collections::HashSet::new();
        let firsts: Vec<Location> = locations
            .iter()
            .filter(|l| l.uri.is_none() && seen.insert(l.path.clone()))
            .take(MAX_ACCESS_FILES)
            .cloned()
            .collect();
        let mut answers = futures::stream::iter(firsts)
            .map(|l| async move {
                let conv = self.conv(t.enc());
                let params = json!({
                    "textDocument": { "uri": uri::path_to_uri_string(&l.path) },
                    "position": conv.lsp_pos(&l.path, l.range.start)?,
                });
                let highlights: Option<Vec<lsp::DocumentHighlight>> =
                    self.call(t, "textDocument/documentHighlight", params, Some(cancel), ACCESS_TIMEOUT).await.ok()?;
                let highlights = highlights?.into_iter().map(|h| convert::highlight(&conv, &l.path, h));
                Some(highlights.map(|h| ((l.path.clone(), h.range), h.kind)).collect::<Vec<_>>())
            })
            .buffer_unordered(8);
        let mut kinds = std::collections::HashMap::new();
        // The usages are complete already: what the server doesn't answer in time stays unknown.
        let _ = tokio::time::timeout(ACCESS_TIMEOUT, async {
            while let Some(found) = answers.next().await {
                kinds.extend(found.into_iter().flatten());
            }
        })
        .await;
        let access = |l: &Location| match kinds.get(&(l.path.clone(), l.range)).filter(|_| l.uri.is_none()) {
            Some(HighlightKind::Read) => ReferenceAccess::Read,
            Some(HighlightKind::Write) => ReferenceAccess::Write,
            Some(HighlightKind::Text) | None => ReferenceAccess::Unknown,
        };
        let classified: Vec<_> = locations
            .iter()
            .map(|l| ClassifiedReference {
                access: Some(access(l)),
                location: l.clone(),
                kind: ReferenceKind::Unknown,
                text: None,
            })
            .collect();
        if classified.iter().any(|r| matches!(r.access, Some(ReferenceAccess::Write))) {
            classified
        } else {
            Vec::new()
        }
    }

    /// Where other files import `doc`'s file (VS Code's Find File References): tsserver's
    /// `fileReferences` through vtsls' `typescript.tsserverRequest`, which also answers for a
    /// `.vue` component with the Vue TypeScript plugin (vtsls' own command refuses non-TS
    /// documents). A Svelte component's usages come from svelte-language-server instead
    /// ([`Self::svelte_component_references`]). Unavailable when neither server serves the document.
    pub async fn file_references(&self, doc: DocId, cancel: CancellationToken) -> IdeResult<Vec<Location>> {
        let snap = self.snapshot(doc)?;
        // Only the TypeScript servers are waited for, not every server of the document (linters).
        let ts: Vec<_> = snap.servers.iter().filter(|s| s.config.tsserver_project).cloned().collect();
        let targets = self.ready_targets(&ts, |c| c.commands().iter().any(|c| c == ts_file_moves::COMMAND)).await;
        let Some(t) = targets.first() else {
            return self.svelte_component_references(&snap, &cancel).await;
        };
        let params = json!({
            "command": ts_file_moves::COMMAND,
            "arguments": ["fileReferences", { "file": snap.path }],
        });
        let result: Value = self.call(t, "workspace/executeCommand", params, Some(&cancel), LONG_TIMEOUT).await?;
        Ok(ts_file_moves::file_references(&result))
    }
}

#[cfg(test)]
mod partial_interval_tests {
    use super::*;

    #[test]
    fn long_usage_lists_are_resent_less_often() {
        assert_eq!(partial_interval(0), Duration::from_millis(60));
        assert_eq!(partial_interval(1999), Duration::from_millis(60));
        assert_eq!(partial_interval(10_000), Duration::from_millis(600));
        assert_eq!(partial_interval(usize::MAX), Duration::from_secs(3));
    }
}
