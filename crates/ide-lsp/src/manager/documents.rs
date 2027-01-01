//! Open documents, kept in step on every server that has them.

use crate::*;

fn did_change_content(
    sync: SyncKind,
    in_sync: bool,
    key: u8,
    events: &HashMap<u8, Vec<Value>>,
    full: &OnceLock<Value>,
    text: &str,
) -> Value {
    if !in_sync || sync == SyncKind::Full {
        full.get_or_init(|| json!([{ "text": text }])).clone()
    } else {
        Value::Array(events.get(&key).cloned().unwrap_or_default())
    }
}

impl LspManager {
    /// Text of an open document by path, for position-encoding conversion.
    pub(crate) fn text_for_path(&self, path: &Path) -> Option<Arc<DocText>> {
        if let Some(t) = self.docs.lock().values().find(|d| d.path == path).map(|d| d.text.clone()) {
            return Some(t);
        }
        if let Ok(key) = dunce::canonicalize(path)
            && let Some(text) = self.docs.lock().values().find(|d| d.canonical == key).map(|d| d.text.clone())
        {
            return Some(text);
        }
        let key = path.to_str().filter(|s| ide_core::is_virtual_uri(s))?;
        self.virtual_docs.lock().get(key).map(|d| Arc::new(DocText::new(&d.text)))
    }

    pub fn did_open(&self, doc: DocId, path: &Path, language: &LanguageId, version: u32, text: &str) {
        let _gate = self.injections.gate.lock();
        if self.docs.lock().contains_key(&doc) {
            self.close_injections(doc);
            self.close_document(doc);
        }
        let servers = self.servers_for(language, path);
        let uri = uri::path_to_uri(path);
        if language.as_str() == "razor" {
            // Before Roslyn sees the document, which it answers with the document's HTML.
            self.open_razor_document(uri.as_str(), true);
        }
        self.attach(doc, path.to_owned(), uri, language, version, text, servers);
        self.wake_joined(language, path);
        self.schedule_injections(doc);
    }

    /// Opens a read-only virtual document (`jdt://…`) on the server that
    /// returned its URI (`didOpen` only: it is never changed or saved).
    pub fn did_open_virtual(&self, doc: DocId, uri: &str, language: &LanguageId, version: u32, text: &str) {
        let _gate = self.injections.gate.lock();
        if self.docs.lock().contains_key(&doc) {
            self.close_injections(doc);
            self.close_document(doc);
        }
        let Ok(lsp_uri) = uri.parse::<lsp::Uri>() else {
            tracing::debug!("not a valid URI: {uri}");
            return;
        };
        let servers = match self.origin_server(uri) {
            Some(s) => vec![s],
            None => self.servers_for(language, &self.project_root),
        };
        self.attach(doc, PathBuf::from(uri), lsp_uri, language, version, text, servers);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn attach(
        &self,
        doc: DocId,
        path: PathBuf,
        uri: lsp::Uri,
        language: &LanguageId,
        version: u32,
        text: &str,
        servers: Vec<Arc<Server>>,
    ) {
        let canonical = dunce::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let canonical_path = canonical.clone();
        let helm_schema = if language.as_str() == "yaml" { compose::helm_values_schema(&path) } else { None };
        let detected_schema = if language.as_str() == "yaml" {
            compose::detected_schema_with(&path, helm_schema.as_deref(), text)
        } else {
            None
        };
        let now = std::time::Instant::now();
        let mut state = DocState {
            path,
            canonical,
            uri,
            language: language.clone(),
            version: version as i32,
            text: Arc::new(DocText::new(text)),
            servers: servers.iter().map(|s| Attached { server: s.clone(), opened_gen: None }).collect(),
            detected_schema: detected_schema.clone(),
            helm_schema,
            notebook: None,
            opened: now,
            changed: now,
            flutter_outline: None,
            symbols: None,
            closing_labels: None,
            semantic_tokens: None,
            semantic_by_range: None,
        };
        let compose_added = {
            let mut docs = self.docs.lock();
            let already_detected = detected_schema.is_some()
                && docs.values().any(|d| d.detected_schema == detected_schema && d.path == state.path);
            let mut servers = std::mem::take(&mut state.servers);
            for a in &mut servers {
                if let Some(run) = a.server.running() {
                    if run.opens_document(&state.language, &state.path) {
                        let language_id = self.languages.server_language_id(&state.language, &a.server.name);
                        let params = state.did_open_params(&language_id);
                        user_did_open(&a.server, &run, &state.path, &state.uri, params);
                    }
                    a.opened_gen = Some(run.generation);
                }
            }
            state.servers = servers;
            docs.insert(doc, state);
            detected_schema.is_some() && !already_detected
        };
        self.schedule_pull(doc, None, Duration::ZERO);
        for s in &servers {
            self.ensure_started(s);
            // Waits for a server still starting, so it is not tied to `running()` below.
            if s.name == "gopls"
                && let Some(me) = self.me.upgrade()
            {
                let (path, server) = (canonical_path.clone(), s.clone());
                self.runtime.spawn(async move { me.check_go_mod(doc, &path, server).await });
            }
            if s.running().is_some()
                && let Some(me) = self.me.upgrade()
            {
                if s.name == compose::SERVER && compose_added {
                    me.reconfigure_soon();
                }
                let hint = me.clone();
                let server = s.clone();
                self.runtime.spawn(async move { me.check_clang_tidy(&server).await });
                let server = s.clone();
                self.runtime.spawn(async move { hint.check_vue_navigation(&server).await });
            }
        }
    }

    /// Opens the document on the attachment's server when that runs.
    pub(crate) fn open_attachment(&self, doc: &DocState, attachment: &mut Attached) {
        if let Some(run) = attachment.server.running() {
            if run.opens_document(&doc.language, &doc.path) {
                let language_id = self.languages.server_language_id(&doc.language, &attachment.server.name);
                user_did_open(&attachment.server, &run, &doc.path, &doc.uri, doc.did_open_params(&language_id));
            }
            attachment.opened_gen = Some(run.generation);
        }
    }

    pub fn did_change(&self, doc: DocId, version: u32, changes: &[AppliedChange], full_text: &dyn Fn() -> String) {
        let _gate = self.injections.gate.lock();
        let mut docs = self.docs.lock();
        let Some(d) = docs.get_mut(&doc) else { return };
        d.version = version as i32;
        d.changed = std::time::Instant::now();
        d.closing_labels = None;
        d.symbols = None;

        // Servers that have this document open on their current instance.
        let targets: Vec<(Arc<Server>, Running, SyncKind, Encoding)> = d
            .servers
            .iter()
            .filter_map(|a| {
                let run = a.server.running()?;
                (a.opened_gen == Some(run.generation)).then_some(())?;
                let (sync, enc) = {
                    let caps = run.caps.read();
                    (caps.sync, caps.encoding)
                };
                (sync != SyncKind::None).then(|| (a.server.clone(), run, sync, enc))
            })
            .collect();
        let wants = |e: Encoding| targets.iter().any(|t| t.2 == SyncKind::Incremental && t.3 == e);
        let (need8, need16, need32) = (wants(Encoding::Utf8), wants(Encoding::Utf16), wants(Encoding::Utf32));

        let mut events: HashMap<u8, Vec<Value>> = HashMap::new();
        let text = Arc::make_mut(&mut d.text);
        let mut in_sync = true;
        for c in changes {
            for (need, enc, key) in
                [(need8, Encoding::Utf8, 8u8), (need16, Encoding::Utf16, 16), (need32, Encoding::Utf32, 32)]
            {
                if need {
                    let range = lsp_range(text, enc, c.range);
                    events.entry(key).or_default().push(json!({ "range": range, "text": c.text }));
                }
            }
            if text.apply(c.range, &c.text).is_err() {
                in_sync = false;
                break;
            }
        }
        if !in_sync {
            tracing::warn!("lsp text copy of {} out of sync; resending full text", d.path.display());
            text.set(&full_text());
        }
        let full = OnceLock::new();
        for (server, run, sync, enc) in targets {
            let key = match enc {
                Encoding::Utf8 => 8,
                Encoding::Utf16 => 16,
                Encoding::Utf32 => 32,
            };
            let content = did_change_content(sync, in_sync, key, &events, &full, text.as_str());
            let params = json!({
                "textDocument": { "uri": d.uri, "version": d.version },
                "contentChanges": content,
            });
            if let Err(e) = run.peer.notify("textDocument/didChange", params) {
                tracing::debug!("{}: didChange: {e}", server.name);
            }
        }
        // svelte-language-server reads TypeScript and JavaScript files from disk otherwise.
        self.notify_svelte_ts_or_js(&d.language, &d.canonical, Some(text.as_str()));
        let compose_changed = if d.language.as_str() == "yaml" && !compose::is_named_compose_file(&d.path) {
            let now = compose::detected_schema_with(&d.path, d.helm_schema.as_deref(), text.as_str());
            let was = std::mem::replace(&mut d.detected_schema, now.clone());
            let path = d.path.clone();
            // Another open copy of the same file keeps the association it had.
            was != now
                && !docs.iter().any(|(id, other)| *id != doc && other.path == path && other.detected_schema == was)
        } else {
            false
        };
        drop(docs);
        if compose_changed && let Some(me) = self.me.upgrade() {
            me.reconfigure_soon();
        }
        self.schedule_pull(doc, None, pull::AFTER_EDIT);
        self.pull_dependents_after_edit(doc);
        self.invalidate_injections(doc);
        self.schedule_injections(doc);
    }

    /// Sends the documents open on instance `generation` of `server` again, as a `didChange`
    /// with their unchanged text, so the server parses them with the settings it just read.
    pub(crate) fn resync_documents(&self, server: &Server, generation: u64) {
        self.resync_documents_except(server, generation, None);
    }

    /// [`Self::resync_documents`] without `except`, which was just saved and already notified.
    fn resync_documents_except(&self, server: &Server, generation: u64, except: Option<DocId>) {
        let Some(run) = server.running_gen(generation) else { return };
        if run.caps.read().sync == SyncKind::None {
            return;
        }
        let mut docs = self.docs.lock();
        for (id, d) in docs.iter_mut() {
            if Some(*id) == except || d.notebook.is_some() {
                continue;
            }
            if !d.servers.iter().any(|a| a.server.id == server.id && a.opened_gen == Some(generation)) {
                continue;
            }
            d.symbols = None;
            let params = json!({
                "textDocument": { "uri": d.uri, "version": d.version },
                "contentChanges": [{ "text": d.text.as_str() }],
            });
            if let Err(e) = run.peer.notify("textDocument/didChange", params) {
                tracing::debug!("{}: didChange: {e}", server.name);
            }
        }
    }

    /// Re-sends the open documents of servers attached to an editor over TCP (Godot's) when an
    /// IDE window regains focus. Such an editor scans the project when its window is focused and
    /// only publishes diagnostics for the documents it receives.
    pub fn recheck_editor_attached_documents(&self) {
        let servers: Vec<Arc<Server>> = self.servers.lock().clone();
        for server in servers {
            if server.config.connect.is_none() {
                continue;
            }
            let Some(run) = server.running() else { continue };
            if run.caps.read().has("diagnosticProvider") {
                continue;
            }
            let generation = run.generation;
            self.resync_documents(&server, generation);
        }
    }

    /// Reopens the Java files open on `server`'s instance `generation` (a `didClose`/`didOpen`
    /// pair each) once jdtls has imported the project. A file opened before the import resolves
    /// to the fallback standalone project, and jdtls never rebinds it to the real one: its later
    /// `didChange`s silently drop (the re-resolved compilation unit is no working copy), so the
    /// server's buffer keeps the text it was opened with and only workspace builds — nothing
    /// triggers one for an open file — refresh its diagnostics. Reopening resolves the file
    /// against the imported project; the document itself and its versions are unaffected.
    pub(crate) fn rebind_java_documents(&self, server: &Server, generation: u64) {
        let Some(run) = server.running_gen(generation) else { return };
        if run.caps.read().sync == SyncKind::None {
            return;
        }
        let mut docs = self.docs.lock();
        for d in
            docs.values_mut().filter(|d| d.notebook.is_none() && d.language.as_str() == "java" && d.path.is_absolute())
        {
            if !d.servers.iter().any(|a| a.server.id == server.id && a.opened_gen == Some(generation)) {
                continue;
            }
            if !run.opens_document(&d.language, &d.path) {
                continue;
            }
            d.symbols = None;
            if let Err(e) = run.peer.notify("textDocument/didClose", json!({ "textDocument": { "uri": d.uri } })) {
                tracing::debug!("{}: didClose: {e}", server.name);
                continue;
            }
            let language_id = self.languages.server_language_id(&d.language, &server.name);
            if let Err(e) = run.peer.notify("textDocument/didOpen", d.did_open_params(&language_id)) {
                tracing::debug!("{}: didOpen: {e}", server.name);
            }
        }
    }

    pub fn did_save(&self, doc: DocId, text: &str) {
        let mut docs = self.docs.lock();
        let Some(d) = docs.get_mut(&doc) else { return };
        // A save can rebuild the project (and the text may differ): ask for symbols again.
        d.symbols = None;
        if d.text.as_str() != text {
            Arc::make_mut(&mut d.text).set(text);
        }
        let mut recheck = Vec::new();
        for a in &d.servers {
            let Some(run) = a.server.running() else { continue };
            if a.opened_gen != Some(run.generation) {
                continue;
            }
            // An editor-attached server (Godot) only publishes diagnostics for the documents
            // it is sent; after a save the other open files may now be valid.
            if a.server.config.connect.is_some() && !run.caps.read().has("diagnosticProvider") {
                recheck.push((a.server.clone(), run.generation));
            }
            let Some(include_text) = run.caps.read().save else { continue };
            let mut params = json!({ "textDocument": { "uri": d.uri } });
            if include_text {
                params["text"] = json!(text);
            }
            if let Err(e) = run.peer.notify("textDocument/didSave", params) {
                tracing::debug!("{}: didSave: {e}", a.server.name);
            }
        }
        drop(docs);
        for (server, generation) in recheck {
            self.resync_documents_except(&server, generation, Some(doc));
        }
        self.schedule_pull(doc, None, Duration::ZERO);
        self.pull_dependents(doc);
        self.go_mod_saved(doc);
    }

    pub fn did_close(&self, doc: DocId) {
        let _gate = self.injections.gate.lock();
        self.close_injections(doc);
        self.close_document(doc);
    }

    pub(crate) fn close_document(&self, doc: DocId) {
        self.go_mod_queries.lock().cancel(doc);
        let (d, compose_removed, path_closed) = {
            let mut docs = self.docs.lock();
            let Some(d) = docs.remove(&doc) else { return };
            let removed = d.detected_schema.is_some()
                && !docs.values().any(|other| other.detected_schema == d.detected_schema && other.path == d.path);
            let path_closed = !docs.values().any(|other| other.path == d.path);
            (d, removed, path_closed)
        };
        if compose_removed && let Some(me) = self.me.upgrade() {
            me.reconfigure_soon();
        }
        if d.language.as_str() == "razor" {
            let servers: Vec<Arc<Server>> = d.servers.iter().map(|a| a.server.clone()).collect();
            self.close_razor_document(d.uri.as_str(), &servers);
        }
        if path_closed {
            // Unsaved text it was sent goes with the file's last document: it reads the file again.
            self.notify_svelte_ts_or_js(&d.language, &d.canonical, None);
        }
        for a in &d.servers {
            // A server that never answered the last text need not report the closed one: what it pushed is dropped.
            let unanswered = a.server.last_published(&d.path) < Some(d.changed);
            let pushed = unanswered.then(|| a.server.clear_pushed(&d.path)).flatten();
            if let Some(shown) = pushed {
                let enc = a.server.running().map(|r| r.caps.read().encoding).unwrap_or_default();
                self.emit_diagnostics(&a.server, d.path.clone(), shown, enc);
            }
            self.forget_pulled(&a.server, &d.path, a.server.running().as_ref());
            let Some(run) = a.server.running() else { continue };
            if a.opened_gen == Some(run.generation)
                && run.opens_document(&d.language, &d.path)
                && let Err(e) = run.peer.notify("textDocument/didClose", json!({ "textDocument": { "uri": d.uri } }))
            {
                tracing::debug!("{}: didClose: {e}", a.server.name);
            }
        }
    }
}

#[cfg(test)]
mod did_change_content_tests {
    use super::*;

    #[test]
    fn incremental_content_does_not_build_the_full_document() {
        let full = OnceLock::new();
        let key = 16;
        let events = HashMap::from([(
            key,
            vec![json!({
                "range": {
                    "start": { "line": 0, "character": 0 },
                    "end": { "line": 0, "character": 1 }
                },
                "text": "x"
            })],
        )]);

        let content = did_change_content(SyncKind::Incremental, true, key, &events, &full, "1 MB document");

        assert_eq!(content, Value::Array(events[&key].clone()));
        assert!(full.get().is_none(), "incremental sync must not materialize the full document");
    }

    #[test]
    fn full_sync_reuses_the_full_document_payload() {
        let full = OnceLock::new();
        let key = 16;
        let events = HashMap::new();

        let first = did_change_content(SyncKind::Full, true, key, &events, &full, "whole document");
        let second = did_change_content(SyncKind::Full, true, key, &events, &full, "whole document");

        assert_eq!(first, json!([{ "text": "whole document" }]));
        assert_eq!(second, first);
        assert!(full.get().is_some());
    }

    #[test]
    fn out_of_sync_incremental_change_sends_the_full_document() {
        let full = OnceLock::new();
        let events = HashMap::new();

        let content = did_change_content(SyncKind::Incremental, false, 16, &events, &full, "whole document");

        assert_eq!(content, json!([{ "text": "whole document" }]));
    }
}
