//! Go to definition, implementation and the like.

use crate::*;

pub(crate) fn goto_is_empty(r: &Option<lsp::GotoDefinitionResponse>) -> bool {
    match r {
        None => true,
        Some(lsp::GotoDefinitionResponse::Scalar(_)) => false,
        Some(lsp::GotoDefinitionResponse::Array(v)) => v.is_empty(),
        Some(lsp::GotoDefinitionResponse::Link(v)) => v.is_empty(),
    }
}

/// Whether every target of `r` lies in `uri`, the document asked about. While its semantic
/// server loads, vtsls answers from a single-file syntax server: a name imported from another
/// module (`import { getValue } from './lib'`) leads to its own import. Such an answer counts as
/// incomplete, so it is asked again once loading ends; afterwards a same-file answer is final.
fn goto_only_in(r: &Option<lsp::GotoDefinitionResponse>, uri: &lsp::Uri) -> bool {
    let own = |target: &lsp::Uri| target == uri || uri::uri_to_path(target.as_str()) == uri::uri_to_path(uri.as_str());
    match r {
        None => false,
        Some(lsp::GotoDefinitionResponse::Scalar(l)) => own(&l.uri),
        Some(lsp::GotoDefinitionResponse::Array(v)) => !v.is_empty() && v.iter().all(|l| own(&l.uri)),
        Some(lsp::GotoDefinitionResponse::Link(v)) => !v.is_empty() && v.iter().all(|l| own(&l.target_uri)),
    }
}

/// Whether the caret is on the method name of a Java method reference (`Type::method`).
/// A method reference can name a functional interface's method through JDT's selection-based
/// definition when the referenced method is inherited, so ask the AST binding command instead.
fn java_method_reference_at(text: &DocText, pos: Pos) -> bool {
    let line = text.line(pos.line as usize);
    let mut utf16 = 0u32;
    let mut at = line.len();
    for (i, c) in line.char_indices() {
        if utf16 >= pos.col {
            at = i;
            break;
        }
        utf16 += c.len_utf16() as u32;
    }
    let before = line[..at].trim_end();
    let Some(colon) = before.rfind("::") else { return false };
    before[colon + 2..].trim_start().chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

/// Library classes in `jar:` targets (the official Kotlin LSP) go to their source
/// in the artifact's sources jar when it is cached, at the declaration of the
/// name navigated from; [`LspManager::virtual_document`] serves it.
async fn library_sources(snap: &DocSnap, root: &Path, pos: Pos, locs: Vec<Location>) -> Vec<Location> {
    let jar_class = |u: &str| u.starts_with("jar:") && u.ends_with(".class");
    // The path names the class's source file (`Db.kt`); the handle in the query, the class.
    let jdt_class = |u: &str| u.starts_with("jdt://contents/") && u.contains(".class");
    if !locs.iter().any(|l| l.uri.as_deref().is_some_and(|u| jar_class(u) || jdt_class(u))) {
        return locs;
    }
    let name = library_source::identifier_at(snap.text.line(pos.line as usize), pos.col).map(str::to_owned);
    let root = root.to_owned();
    tokio::task::spawn_blocking(move || {
        locs.into_iter()
            .map(|loc| {
                // A class JDT finds in a project's class folder (Kotlin compiled for Java code):
                // the project's source file, not the decompiled class.
                if let Some(uri) = loc.uri.as_deref().filter(|u| jdt_class(u)) {
                    let source = library_source::folder_class(uri)
                        .and_then(|(package, class)| library_source::project_class_source(&root, &package, &class));
                    let Some(source) = source else { return loc };
                    let range = name
                        .as_deref()
                        .zip(std::fs::read_to_string(&source).ok())
                        .map(|(n, text)| library_source::declaration_range(&text, n))
                        .unwrap_or_default();
                    return Location { path: source.into(), range, uri: None };
                }
                let Some(uri) = loc.uri.as_deref().filter(|u| jar_class(u)) else {
                    return loc;
                };
                let Some((source, loaded)) = library_source::class_source(uri, name.as_deref(), None) else {
                    return loc;
                };
                let range =
                    name.as_deref().map(|n| library_source::declaration_range(&loaded.text, n)).unwrap_or_default();
                Location { path: source.clone().into(), range, uri: Some(source) }
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

const JAVA_IMPLEMENTATIONS: &str = "openidea.java.implementations";

/// jdtls' locations of the implementations of the method at a position in the classes named
/// with it, for implementation classes in dependencies: its standard request puts those at the
/// start of the decompiled class instead of at the method.
const JAVA_IMPLEMENTATION_LOCATIONS: &str = "openidea.java.implementationLocations";

/// jdtls command (`toolkits/java/java-usages`): the implementations of several types and methods of a
/// library class. The standard request searches the JDK too, for one of them at a time.
const JAVA_IMPLEMENTATION_MARKERS: &str = "openidea.java.implementationMarkers";

/// The answer of [`JAVA_IMPLEMENTATIONS`]: `complete` when the type is declared in the
/// sources, so no dependency can implement it.
#[derive(serde::Deserialize)]
struct SourceImplementations {
    pub(crate) locations: Vec<lsp::Location>,
    pub(crate) complete: bool,
}

/// The answer of [`JAVA_IMPLEMENTATION_LOCATIONS`]: one entry per requested class, `None` when
/// it has no implementation of the method.
#[derive(serde::Deserialize)]
struct TargetImplementations {
    pub(crate) locations: Vec<Option<lsp::Location>>,
}

pub(crate) fn goto_method(kind: GotoKind) -> (&'static str, &'static str, &'static str) {
    match kind {
        GotoKind::Definition => ("textDocument/definition", "definitionProvider", "go to definition"),
        GotoKind::Declaration => ("textDocument/declaration", "declarationProvider", "go to declaration"),
        GotoKind::TypeDefinition => ("textDocument/typeDefinition", "typeDefinitionProvider", "go to type definition"),
        GotoKind::Implementation => ("textDocument/implementation", "implementationProvider", "go to implementation"),
    }
}

/// Implementation requests of one line-marker pass in flight at once.
const IMPLEMENTATION_CONCURRENCY: usize = 4;

impl LspManager {
    pub async fn goto(&self, doc: DocId, pos: Pos, kind: GotoKind) -> IdeResult<Vec<Location>> {
        let mut asked_at = None;
        if matches!(kind, GotoKind::Definition) {
            let snap = self.snapshot(doc)?;
            asked_at = Some(snap.version);
            if let Some(found) = unity::guid_navigation(
                self.project_root.clone(),
                &snap.path,
                snap.text.as_str(),
                snap.text.byte_offset(pos),
            )
            .await
            {
                return Ok(vec![found]);
            }
            if let Some(found) = unity_shaders::include_navigation(
                &snap.language,
                &self.project_root,
                &snap.path,
                snap.text.as_str(),
                snap.text.byte_offset(pos),
            )
            .await
            {
                return Ok(vec![found]);
            }
            if let Some(result) =
                self.configuration_navigation(&snap, pos, false, false, &CancellationToken::new()).await?
                && !result.locations.is_empty()
            {
                return Ok(result.locations);
            }
            if let Some(found) = self.vue_ref_navigation(doc, &snap, pos).await {
                return Ok(found);
            }
        }
        let (method, cap, feature) = goto_method(kind);
        let (snap, targets) = self.doc_targets(doc, feature, |c| c.has(cap)).await?;
        let mut found_none = Vec::new();
        let result = self.goto_noting(&snap, &targets, method, pos, None, None, &mut found_none).await;
        // JDT's selection-based definition can name the functional interface method for an
        // inherited method reference. Ask the Java binding command when that is what came back,
        // when the caret is on a method reference, or when the server found no target at all.
        let method_reference = snap.language.as_str() == "java" && java_method_reference_at(&snap.text, pos);
        if kind == GotoKind::Definition
            && snap.language.as_str() == "java"
            && (method_reference
                || result.as_ref().is_ok_and(|locs| {
                    locs.is_empty()
                        || locs.iter().any(|l| {
                            let path = l.path.to_string_lossy().replace('\\', "/");
                            let uri = l.uri.as_deref().unwrap_or_default();
                            path.contains("java/util/function")
                                || path.contains("java.util.function")
                                || uri.contains("java/util/function")
                                || uri.contains("java.util.function")
                        })
                }))
            && let Ok(found) = self.java_method_reference_definition(&snap.path, pos).await
            && !found.is_empty()
        {
            return Ok(found);
        }
        if let Some(version) = asked_at
            && result.as_ref().is_ok_and(Vec::is_empty)
            && let Some(readers) = self.open_configuration_readers(doc, version, &snap, &found_none, pos).await
        {
            return Ok(readers);
        }
        result
    }

    /// Go to Implementation, with the implementations found first passed to `partial` while
    /// the search goes on: jdtls answers from the project's sources quickly, then searches every
    /// dependency jar for a type declared in one. Returns them all, the first ones first.
    pub async fn goto_implementation(
        &self,
        doc: DocId,
        pos: Pos,
        cancel: CancellationToken,
        partial: &(dyn Fn(Vec<Location>) + Send + Sync),
    ) -> IdeResult<Vec<Location>> {
        let (method, cap, feature) = goto_method(GotoKind::Implementation);
        let (snap, targets) = self.doc_targets(doc, feature, |c| c.has(cap)).await?;
        self.goto_in(&snap, &targets, method, pos, Some(&cancel), Some(partial)).await
    }

    /// Implementations of the symbols at each of `positions` (gutter line
    /// markers), one list per position in order. A position whose request
    /// fails gets an empty list; when every one fails, the first error is
    /// returned (an unavailable server is not "no implementations").
    pub async fn implementations(
        &self,
        doc: DocId,
        positions: &[Pos],
        cancel: CancellationToken,
    ) -> IdeResult<Vec<Vec<Location>>> {
        let mut found = self.goto_each(GotoKind::Implementation, doc, positions, cancel).await?;
        // basedpyright lists the class or method that was asked about as well, which would give each of them an heir.
        if let Ok(snap) = self.snapshot(doc) {
            for (pos, found) in positions.iter().zip(&mut found) {
                found.retain(|l| l.path != snap.path || *pos < l.range.start || *pos > l.range.end);
            }
        }
        Ok(found)
    }

    /// [`Self::implementations`] in a library class jdtls opened, in one request.
    async fn java_library_implementations(
        &self,
        doc: DocId,
        positions: &[Pos],
        cancel: CancellationToken,
    ) -> IdeResult<Vec<Vec<Location>>> {
        let (_, cap, feature) = goto_method(GotoKind::Implementation);
        let (snap, targets) = self.doc_targets(doc, feature, |c| c.has(cap)).await?;
        let supported = |t: &&Target| {
            t.server.name == jdtls::SERVER && t.caps().commands().iter().any(|c| c == JAVA_IMPLEMENTATION_MARKERS)
        };
        let Some(t) = targets.iter().find(supported) else {
            return Err(IdeError::unavailable("the language server lists no implementations for library classes"));
        };
        let at: Vec<_> = positions
            .iter()
            .map(|pos| {
                let position = &snap.pos_params(t, *pos)["position"];
                json!([position["line"], position["character"]])
            })
            .collect();
        let uri = snap.pos_params(t, Pos::default())["textDocument"]["uri"].clone();
        let found: Vec<Vec<lsp::Location>> = self
            .call(
                t,
                "workspace/executeCommand",
                json!({ "command": JAVA_IMPLEMENTATION_MARKERS, "arguments": [uri, at] }),
                Some(&cancel),
                LONG_TIMEOUT,
            )
            .await?;
        let mut out = Vec::with_capacity(positions.len());
        for locations in found {
            let locs = convert::goto_response(&self.conv(t.enc()), lsp::GotoDefinitionResponse::Array(locations));
            self.note_virtual(&t.server, locs.iter().map(|l| l.uri.as_deref()));
            out.push(locs);
        }
        out.resize_with(positions.len(), Vec::new);
        Ok(out)
    }

    /// The same `kind` of go-to request at each of `positions`, with the answers of
    /// [`Self::implementations`] (the ↑ gutter markers of languages without a type hierarchy).
    pub async fn goto_each(
        &self,
        kind: GotoKind,
        doc: DocId,
        positions: &[Pos],
        cancel: CancellationToken,
    ) -> IdeResult<Vec<Vec<Location>>> {
        if matches!(kind, GotoKind::Implementation)
            && self.snapshot(doc).is_ok_and(|snap| virtual_doc::scheme(snap.uri.as_str()) == "jdt")
        {
            return self.java_library_implementations(doc, positions, cancel).await;
        }
        let (method, cap, feature) = goto_method(kind);
        let (snap, targets) = self.doc_targets(doc, feature, |c| c.has(cap)).await?;
        let requests = positions.iter().copied().map(|pos| {
            let (snap, targets, cancel) = (&snap, &targets, &cancel);
            async move {
                if cancel.is_cancelled() {
                    return Err(IdeError::cancelled());
                }
                self.goto_in(snap, targets, method, pos, Some(cancel), None).await
            }
        });
        let results: Vec<IdeResult<Vec<Location>>> =
            futures::stream::iter(requests).buffered(IMPLEMENTATION_CONCURRENCY).collect().await;
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        if results.iter().all(Result::is_err)
            && let Some(Err(error)) = results.first()
        {
            return Err(error.clone());
        }
        Ok(results.into_iter().map(Result::unwrap_or_default).collect())
    }

    /// jdtls: the implementations in the project's sources (`openidea.java.implementations`),
    /// and whether they are all there are. Its standard request builds the type hierarchy over
    /// every dependency jar too, which takes long in a project with many dependencies.
    async fn java_source_implementations(
        &self,
        snap: &DocSnap,
        t: &Target,
        pos: Pos,
        cancel: Option<&CancellationToken>,
    ) -> (Vec<Location>, bool) {
        if t.server.name != "jdtls" || !t.caps().commands().iter().any(|c| c == JAVA_IMPLEMENTATIONS) {
            return (Vec::new(), false);
        }
        let params = snap.pos_params(t, pos);
        let arguments =
            json!([params["textDocument"]["uri"], params["position"]["line"], params["position"]["character"]]);
        let result: IdeResult<SourceImplementations> = self
            .call(
                t,
                "workspace/executeCommand",
                json!({ "command": JAVA_IMPLEMENTATIONS, "arguments": arguments }),
                cancel,
                DEFAULT_TIMEOUT,
            )
            .await;
        match result {
            Ok(found) => {
                let locs =
                    convert::goto_response(&self.conv(t.enc()), lsp::GotoDefinitionResponse::Array(found.locations));
                let locs = library_sources(snap, &self.project_root, pos, locs).await;
                self.note_virtual(&t.server, locs.iter().map(|l| l.uri.as_deref()));
                (locs, found.complete)
            }
            Err(e) => {
                tracing::debug!("{JAVA_IMPLEMENTATIONS}: {}", e.message);
                (Vec::new(), false)
            }
        }
    }

    /// Library classes in `jar:` targets that have no cached sources jar: the official Kotlin
    /// LSP decompiles them to signatures only (`/* compiled code */`). When jdtls is running,
    /// the same class from its Java model instead, decompiled with method bodies and navigable.
    /// Its documents belong to jdtls ([`Self::virtual_document`] records it).
    async fn jdt_library_classes(&self, snap: &DocSnap, pos: Pos, locs: Vec<Location>) -> Vec<Location> {
        let lib_class = |u: &str| {
            (u.starts_with("jar:") && u.ends_with(".class"))
                || (u.starts_with("jdt://contents/") && u.contains(".class"))
        };
        if !locs.iter().any(|l| l.uri.as_deref().is_some_and(lib_class))
            || !self.servers.lock().iter().any(|s| s.name == jdtls::SERVER && s.running().is_some())
        {
            return locs;
        }
        let name = library_source::identifier_at(snap.text.line(pos.line as usize), pos.col).map(str::to_owned);
        let mut out = Vec::with_capacity(locs.len());
        for loc in locs {
            let Some(original) = loc.uri.as_deref().filter(|u| lib_class(u)) else {
                out.push(loc);
                continue;
            };
            let jdt = original.starts_with("jdt:");
            let uri = if !jdt {
                let Some(entry) = library_source::parse(original) else {
                    out.push(loc);
                    continue;
                };
                // The Kotlin server may name the jar by another path than jdtls (its own copy of a
                // `system`-scope jar): its stub would be all the user gets, so take jdtls' only class
                // of that name.
                match self.archive_class(entry.jar, entry.entry, true).await {
                    Ok(uri) => uri,
                    Err(e) => {
                        tracing::info!("library class stays a stub: {}", e.message);
                        out.push(loc);
                        continue;
                    }
                }
            } else {
                original.to_owned()
            };
            let doc = self.virtual_document(&uri).await.ok();
            let range = match (&name, &doc) {
                // jdtls' own class: its range is exact (overloads included) unless it maps a
                // Lombok-generated member onto the annotation or class header, which doesn't
                // name the member; only then look the declaration up in the source.
                (Some(name), Some(doc)) if jdt => {
                    let line = doc.text.lines().nth(loc.range.start.line as usize).unwrap_or_default();
                    if library_source::identifier_at(line, loc.range.start.col) == Some(name.as_str()) {
                        loc.range
                    } else {
                        Some(library_source::declaration_range(&doc.text, name))
                            .filter(|r| *r != Range::default())
                            .unwrap_or(loc.range)
                    }
                }
                (Some(name), Some(doc)) => {
                    let range = library_source::declaration_range(&doc.text, name);
                    // Java cannot see every Kotlin declaration (a multi-file facade is empty): the
                    // Kotlin server's signature says more than a class without it.
                    if range == Range::default() {
                        out.push(loc);
                        continue;
                    }
                    range
                }
                _ if jdt => loc.range,
                _ => Range::default(),
            };
            out.push(if jdt {
                Location { range, ..loc }
            } else {
                Location { path: uri.clone().into(), range, uri: Some(uri) }
            });
        }
        out
    }

    /// jdtls: where the implementation methods of the method at `pos` are declared in the
    /// dependency classes `locs` point at. Its standard request answers those with `0:0`, the
    /// start of the class file's decompiled source; [`JAVA_IMPLEMENTATION_LOCATIONS`] resolves
    /// the declaration itself.
    async fn java_implementation_locations(
        &self,
        snap: &DocSnap,
        t: &Target,
        pos: Pos,
        locs: Vec<Location>,
        cancel: Option<&CancellationToken>,
    ) -> Vec<Location> {
        if t.server.name != "jdtls" || !t.caps().commands().iter().any(|c| c == JAVA_IMPLEMENTATION_LOCATIONS) {
            return locs;
        }
        let targets: Vec<(usize, String)> = locs
            .iter()
            .enumerate()
            .filter_map(|(i, l)| {
                let uri = l.uri.as_deref()?;
                (virtual_doc::scheme(uri) == "jdt" && l.range.start.line == 0).then(|| (i, uri.to_owned()))
            })
            .collect();
        if targets.is_empty() {
            return locs;
        }
        let params = snap.pos_params(t, pos);
        let arguments = json!([
            params["textDocument"]["uri"],
            params["position"]["line"],
            params["position"]["character"],
            targets.iter().map(|(_, uri)| uri).collect::<Vec<_>>(),
        ]);
        let result: IdeResult<TargetImplementations> = self
            .call(
                t,
                "workspace/executeCommand",
                json!({ "command": JAVA_IMPLEMENTATION_LOCATIONS, "arguments": arguments }),
                cancel,
                LONG_TIMEOUT,
            )
            .await;
        let found = match result {
            Ok(found) if found.locations.len() == targets.len() => found,
            Ok(_) => return locs,
            Err(e) => {
                tracing::debug!("{JAVA_IMPLEMENTATION_LOCATIONS}: {}", e.message);
                return locs;
            }
        };
        let mut out = locs;
        for ((i, _), loc) in targets.into_iter().zip(found.locations) {
            if let Some(loc) = loc.as_ref().and_then(|l| self.conv(t.enc()).location(l)) {
                out[i] = loc;
            }
        }
        out
    }

    /// Refines the implementation `locs` of the method at `pos`: jdtls puts an implementation in
    /// a dependency at the start of its decompiled class instead of at the method, which matters
    /// when the gutter marker's targets are opened one by one.
    pub async fn implementation_locations(
        &self,
        doc: DocId,
        pos: Pos,
        locs: Vec<Location>,
        cancel: CancellationToken,
    ) -> IdeResult<Vec<Location>> {
        let (_, cap, feature) = goto_method(GotoKind::Implementation);
        let (snap, targets) = self.doc_targets(doc, feature, |c| c.has(cap)).await?;
        let mut out = locs;
        for t in &targets {
            out = self.java_implementation_locations(&snap, t, pos, out, Some(&cancel)).await;
        }
        Ok(out)
    }

    pub(crate) async fn goto_in(
        &self,
        snap: &DocSnap,
        targets: &[Target],
        method: &str,
        pos: Pos,
        cancel: Option<&CancellationToken>,
        partial: Partial<'_>,
    ) -> IdeResult<Vec<Location>> {
        self.goto_noting(snap, targets, method, pos, cancel, partial, &mut Vec::new()).await
    }

    /// [`Self::goto_in`]; `found_none` receives the servers that answered with no location, unlike
    /// those that failed.
    #[allow(clippy::too_many_arguments)]
    async fn goto_noting<'t>(
        &self,
        snap: &DocSnap,
        targets: &'t [Target],
        method: &str,
        pos: Pos,
        cancel: Option<&CancellationToken>,
        partial: Partial<'_>,
        found_none: &mut Vec<&'t Target>,
    ) -> IdeResult<Vec<Location>> {
        let mut out = Outcome::new();
        for t in targets.iter().filter(|t| snap.asks(t, pos)) {
            // Found in the sources before the standard request searches the dependencies too.
            let mut first = Vec::new();
            if method == "textDocument/implementation" {
                let (locs, complete) = self.java_source_implementations(snap, t, pos, cancel).await;
                if complete && !locs.is_empty() {
                    return Ok(locs);
                }
                if let Some(partial) = partial
                    && !locs.is_empty()
                {
                    partial(locs.clone());
                    first = locs;
                }
            }
            let incomplete = |r: &Option<lsp::GotoDefinitionResponse>| {
                goto_is_empty(r) || (t.server.config.tsserver_project && goto_only_in(r, &snap.uri))
            };
            let r = loading::while_loading(&t.server, cancel, loading::LOADING_WAIT, incomplete, || {
                self.call::<_, Option<lsp::GotoDefinitionResponse>>(
                    t,
                    method,
                    snap.pos_params(t, pos),
                    cancel,
                    DEFAULT_TIMEOUT,
                )
            })
            .await;
            match r {
                Ok(Some(r)) => {
                    let locs = convert::goto_response(&self.conv(t.enc()), r);
                    let locs = library_sources(snap, &self.project_root, pos, locs).await;
                    // Only explicit Go to Implementation: gutter markers ask for every line.
                    let locs = if method == "textDocument/implementation" && partial.is_some() {
                        self.java_implementation_locations(snap, t, pos, locs, cancel).await
                    } else {
                        locs
                    };
                    self.note_virtual(&t.server, locs.iter().map(|l| l.uri.as_deref()));
                    self.note_arduino_sources(&t.server, &locs);
                    let locs = self.jdt_library_classes(snap, pos, locs).await;
                    let locs = merge_locations(first, locs);
                    if !locs.is_empty() {
                        return Ok(locs);
                    }
                    found_none.push(t);
                    out.value = Some(Vec::new());
                }
                Ok(None) if !first.is_empty() => return Ok(first),
                Ok(None) => {
                    found_none.push(t);
                    out.value = Some(Vec::new());
                }
                // Those shown stay valid when the rest can't be found.
                Err(e) if !first.is_empty() && e.kind != ErrorKind::Cancelled => {
                    tracing::debug!("go to implementation in the dependencies: {}", e.message);
                    return Ok(first);
                }
                Err(e) => out.fail(e),
            }
        }
        out.finish(Vec::new())
    }

    /// Go to Source Definition: the JavaScript implementation of what `pos` refers to, not its
    /// `.d.ts` declaration (vtsls' `typescript.goToSourceDefinition`).
    pub async fn source_definition(&self, doc: DocId, pos: Pos, cancel: CancellationToken) -> IdeResult<Vec<Location>> {
        let (t, result) = self
            .vtsls_command(
                doc,
                "typescript.goToSourceDefinition",
                |snap, t| Some(json!([snap.uri, snap.position(t, pos)])),
                Some(&cancel),
            )
            .await?;
        let locs: Vec<lsp::Location> = serde_json::from_value::<Option<_>>(result)
            .map_err(|e| IdeError::internal(format!("typescript.goToSourceDefinition: {e}")))?
            .unwrap_or_default();
        let conv = self.conv(t.enc());
        Ok(locs.iter().filter_map(|l| conv.location(l)).collect())
    }
}

#[cfg(test)]
mod java_method_reference_tests {
    use super::java_method_reference_at;
    use crate::protocol::text::DocText;
    use ide_core::Pos;

    #[test]
    fn finds_the_method_name_of_a_method_reference() {
        let text = DocText::new("wrapper.set(XbkBtbOutNotice::getUpdateTime, now);");
        let col = "wrapper.set(XbkBtbOutNotice::get".len() as u32;
        assert!(java_method_reference_at(&text, Pos::new(0, col)));
    }

    #[test]
    fn allows_whitespace_around_the_method_reference_operator() {
        let text = DocText::new("wrapper.set(XbkBtbOutNotice :: getUpdateTime, now);");
        let col = "wrapper.set(XbkBtbOutNotice :: get".len() as u32;
        assert!(java_method_reference_at(&text, Pos::new(0, col)));
    }

    #[test]
    fn ignores_regular_calls_and_the_referenced_type() {
        let text = DocText::new("wrapper.set(XbkBtbOutNotice::getUpdateTime, now);");
        let type_col = "wrapper.set(XbkBtbOutNotice".len() as u32;
        assert!(!java_method_reference_at(&text, Pos::new(0, type_col)));
        let call = DocText::new("wrapper.set(getUpdateTime(), now);");
        assert!(!java_method_reference_at(&call, Pos::new(0, "wrapper.set(get".len() as u32)));
    }
}

#[cfg(test)]
mod java_marker_tests {
    use super::*;

    #[tokio::test]
    async fn java_markers_ignore_nested_checkouts_and_excluded_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let languages = Arc::new(LanguageRegistry::load(None).unwrap());
        let manager = LspManager::new(root.to_owned(), languages, Arc::new(|_: ide_core::IdeEvent| {}));
        manager.set_java_build_exclusions(&["/scratch".into()]);
        let language = LanguageId::new("java");
        let config = manager.languages.get(&language).unwrap();
        for dir in ["app", "sub/wt/app", "scratch/app"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("pom.xml"), "<project/>").unwrap();
        }
        std::fs::write(root.join("sub/wt/.git"), "gitdir: ../../.git/worktrees/wt").unwrap();
        let servers = crate::jdtls::with_analyzer(&config.language_servers);
        for name in ["java-analyzer", "jdtls"] {
            let server = servers.iter().find(|s| s.name == name).unwrap();
            let route = |path: &str| manager.server_for(server, &language, &root.join(path)).root.clone();
            assert_eq!(route("sub/wt/app/A.java"), root);
            assert_eq!(route("scratch/app/A.java"), root);
            assert_eq!(route("app/A.java"), root.join("app"));
        }
    }
}
