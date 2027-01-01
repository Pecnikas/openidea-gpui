//! Read-only contents a server or an archive provides.

use crate::*;

/// jdtls' source attachment of a `jdt:` class (`java.project.resolveSourceAttachment`).
struct SourceAttachment {
    pub(crate) path: Option<String>,
    pub(crate) encoding: Option<String>,
    pub(crate) can_edit_encoding: bool,
}

/// Reads a `jar:` document's source: an entry as is, a class from the sources
/// jar next to its binary. `encoding` decodes with it instead of detecting.
fn read_jar_source(uri: &str, encoding: Option<&str>) -> Option<(String, ide_vfs::LoadedText)> {
    match library_source::parse(uri) {
        Some(e) if !e.entry.ends_with(".class") => {
            library_source::read_entry(&e.jar, &e.entry, encoding).map(|loaded| (e.entry, loaded))
        }
        Some(_) => library_source::class_source(uri, None, encoding)
            .and_then(|(source, loaded)| Some((library_source::parse(&source)?.entry, loaded))),
        None => None,
    }
}

/// Fetched virtual documents kept before the cache is reset.
const VIRTUAL_CACHE_LIMIT: usize = 256;

impl LspManager {
    /// Remembers which server returned virtual URIs, so their contents and
    /// requests inside them go back to it.
    pub(crate) fn note_virtual<'u>(&self, server: &Arc<Server>, uris: impl Iterator<Item = Option<&'u str>>) {
        let mut origins = None;
        for uri in uris.flatten() {
            origins.get_or_insert_with(|| self.virtual_origins.lock()).insert(uri.to_owned(), server.id);
        }
    }

    pub(crate) fn origin_server(&self, uri: &str) -> Option<Arc<Server>> {
        let id = *self.virtual_origins.lock().get(uri)?;
        self.servers.lock().iter().find(|s| s.id == id).cloned()
    }

    /// The binary archive behind a library document, never its displayed tab title.
    pub fn library_archive(uri: &str) -> Option<PathBuf> {
        if virtual_doc::scheme(uri) == "jar" {
            return library_source::parse(uri).map(|e| e.jar);
        }
        virtual_doc::description(uri).filter(|p| p.ends_with(".jar") && Path::new(p).is_absolute()).map(PathBuf::from)
    }

    /// Open an attached archive at the declaration under the decompiled editor's caret.
    pub async fn library_source_location(
        &self,
        uri: &str,
        sources: PathBuf,
        pos: Pos,
        cancel: &CancellationToken,
    ) -> IdeResult<Option<Location>> {
        let previous = tokio::select! {
            result = self.virtual_document(uri) => result?,
            _ = cancel.cancelled() => return Err(IdeError::cancelled()),
        };
        let name = previous
            .text
            .lines()
            .nth(pos.line as usize)
            .and_then(|line| library_source::identifier_at(line, pos.col))
            .map(str::to_owned);
        let original = uri.to_owned();
        let archive = sources.clone();
        let found = tokio::task::spawn_blocking(move || {
            library_source::source_in_archive(&original, &archive, name.as_deref(), None).map(|(uri, loaded)| {
                let range =
                    name.as_deref().map(|n| library_source::declaration_range(&loaded.text, n)).unwrap_or_default();
                Location { path: uri.clone().into(), uri: Some(uri), range }
            })
        })
        .await
        .map_err(|e| IdeError::internal(e.to_string()))?;
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        if found.is_some() {
            if virtual_doc::scheme(uri) == "jdt" {
                let result = self
                    .jdtls_command_cancellable(
                        &self.project_root,
                        "java.project.updateSourceAttachment",
                        vec![json!({ "classFileUri": uri, "attributes": { "sourceAttachmentPath": sources } })],
                        cancel,
                    )
                    .await?;
                if let Some(error) = result.get("errorMessage").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    return Err(IdeError::unavailable(error));
                }
            }
            self.virtual_docs.lock().remove(uri);
        }
        Ok(found)
    }

    /// Whether the archive (or class file) behind a cached class changed since it was read.
    /// Stats it: call from a blocking worker.
    pub fn library_class_changed(&self, uri: &str) -> bool {
        let Some(stamp) = self.virtual_stamps.lock().get(uri).copied() else { return false };
        virtual_doc::archive_modified(uri) != Some(stamp)
    }

    /// Archives behind cached library classes that changed since they were read.
    /// Stats each archive: call from a blocking worker.
    pub fn changed_library_archives(&self) -> Vec<PathBuf> {
        let uris: Vec<String> = self.virtual_stamps.lock().keys().cloned().collect();
        let mut archives: Vec<PathBuf> = uris
            .iter()
            .filter(|uri| self.library_class_changed(uri))
            .filter_map(|uri| virtual_doc::archive(uri))
            .collect();
        archives.sort();
        archives.dedup();
        archives
    }

    /// Drop cached text after JDT LS reopens the archives. A request could have
    /// read the old attachment while the binary already had its new timestamp.
    pub fn invalidate_library_archives(&self, archives: &std::collections::HashSet<PathBuf>) {
        if !archives.is_empty() {
            self.virtual_docs
                .lock()
                .retain(|uri, _| !virtual_doc::archive(uri).is_some_and(|archive| archives.contains(&archive)));
        }
    }

    /// Contents of a virtual document, from the server that owns `uri`:
    /// `workspace/textDocumentContent` (LSP 3.18) when the server serves the
    /// scheme, jdtls' `java/classFileContents` for `jdt:` URIs. A `jar:` entry
    /// is read from its archive, a `jar:` class shown as its library source
    /// (see [`library_source`]) or else decompiled by the server. Cached.
    pub async fn virtual_document(&self, uri: &str) -> IdeResult<VirtualDocument> {
        let cached = self.virtual_docs.lock().get(uri).cloned();
        if let Some(d) = cached {
            let stamp = self.virtual_stamps.lock().get(uri).copied();
            let current = {
                let uri = uri.to_owned();
                tokio::task::spawn_blocking(move || virtual_doc::archive_modified(&uri)).await.ok().flatten()
            };
            if stamp.is_none() || stamp == current {
                return Ok(d);
            }
            self.virtual_docs.lock().remove(uri);
        }
        let scheme = virtual_doc::scheme(uri).to_owned();
        // jdtls keeps the class it decompiled from this path before.
        let recompiled = virtual_doc::class_file(uri).is_some() && self.virtual_stamps.lock().contains_key(uri);
        let jar_class = scheme == "jar" && library_source::parse(uri).is_some_and(|e| e.entry.ends_with(".class"));
        if scheme == "jar" {
            let found = {
                let uri = uri.to_owned();
                tokio::task::spawn_blocking(move || read_jar_source(&uri, None)).await.ok().flatten()
            };
            if let Some((entry, loaded)) = found {
                return Ok(self.store_jar_entry(uri, entry, loaded));
            }
        }
        let class_file = scheme == "jdt" || (scheme == "file" && uri.ends_with(".class"));
        let origin = self.origin_server(uri);
        let mut servers: Vec<Arc<Server>> = origin.iter().cloned().collect();
        servers.extend(self.servers.lock().iter().filter(|s| Some(s.id) != origin.as_ref().map(|o| o.id)).cloned());
        let targets = self.ready_targets(&servers, |_| true).await;
        let mut error = None;
        for t in &targets {
            let languages = t.server.languages();
            let mut description = None;
            let serves_scheme = t.caps().content_schemes().contains(&scheme);
            let result: IdeResult<Option<String>> = if serves_scheme && !class_file {
                self.call::<_, Option<Value>>(
                    t,
                    "workspace/textDocumentContent",
                    json!({ "uri": uri }),
                    None,
                    LONG_TIMEOUT,
                )
                .await
                .map(|v| v.and_then(|v| v.get("text").and_then(Value::as_str).map(str::to_owned)))
            } else if class_file && languages.iter().any(|l| l.as_str() == "java") {
                if recompiled && t.server.name == jdtls::SERVER {
                    self.clear_decompiled(t).await;
                }
                self.call::<_, Option<String>>(t, "java/classFileContents", json!({ "uri": uri }), None, LONG_TIMEOUT)
                    .await
            } else if scheme == "csharp" && t.server.name == "csharp-ls" {
                self.call::<_, Option<virtual_doc::CSharpMetadata>>(
                    t,
                    "csharp/metadata",
                    json!({ "textDocument": { "uri": uri } }),
                    None,
                    LONG_TIMEOUT,
                )
                .await
                .map(|metadata| {
                    metadata.map(|m| {
                        description = m.assembly_name.filter(|name| !name.is_empty());
                        m.source
                    })
                })
            } else if jar_class && t.caps().commands().iter().any(|c| c == "decompile") {
                // The official Kotlin LSP: `decompile` answers `{ code, language }`.
                self.call::<_, Option<Value>>(
                    t,
                    "workspace/executeCommand",
                    json!({ "command": "decompile", "arguments": [uri] }),
                    None,
                    LONG_TIMEOUT,
                )
                .await
                .map(|v| {
                    v.and_then(|v| match v {
                        Value::String(text) => Some(text),
                        v => ["code", "text", "content"]
                            .iter()
                            .find_map(|k| v.get(k).and_then(Value::as_str))
                            .map(str::to_owned),
                    })
                })
            } else {
                continue;
            };
            let text = match result {
                Ok(Some(text)) if !text.is_empty() => text,
                Ok(_) => continue,
                Err(e) => {
                    error.get_or_insert(e);
                    continue;
                }
            };
            // jdtls decodes attached sources itself: its attachment encoding is
            // the document's real charset, and editable ones can be re-decoded.
            let decoding = if scheme == "jdt" && t.server.name == jdtls::SERVER && !virtual_doc::is_decompiled(&text) {
                match self.jdt_source_attachment(uri).await {
                    Some(att) if att.path.is_some() => Decoding {
                        encoding: att.encoding.unwrap_or_else(|| "utf-8".into()),
                        has_bom: false,
                        can_reload: att.can_edit_encoding,
                    },
                    _ => Decoding::server_text(),
                }
            } else {
                Decoding::server_text()
            };
            return Ok(self.store_virtual(uri, text, None, description, &languages, Some(t.server.id), decoding));
        }
        if jar_class && error.is_none() {
            return Err(IdeError::not_found(format!(
                "no source or decompiler is available for {}: its sources jar is not in the local Maven or Gradle cache, and no language server decompiles it",
                virtual_doc::title(uri, false)
            )));
        }
        Err(error.unwrap_or_else(|| IdeError::not_found(format!("no language server provides the contents of {uri}"))))
    }

    /// Caches `text` as the virtual document `uri`, titled `title` (else after the URI).
    #[allow(clippy::too_many_arguments)]
    fn store_virtual(
        &self,
        uri: &str,
        text: String,
        title: Option<String>,
        description: Option<String>,
        languages: &[LanguageId],
        server: Option<ide_core::ServerId>,
        decoding: Decoding,
    ) -> VirtualDocument {
        let decompiled = if virtual_doc::scheme(uri) == "csharp" {
            virtual_doc::is_csharp_decompiled(uri)
        } else {
            virtual_doc::is_decompiled(&text)
        };
        let title = title.unwrap_or_else(|| virtual_doc::title(uri, decompiled));
        let mut detected = self.languages.detect(Path::new(&title), None);
        if let Some(stem) = title.strip_suffix(".class").filter(|_| virtual_doc::is_java_class_stub(&text)) {
            detected = self.languages.detect(Path::new(&format!("{stem}.java")), None);
        }
        let language_id = if detected == LanguageId::plain_text() {
            languages.first().cloned().unwrap_or(detected)
        } else {
            detected
        };
        let doc = VirtualDocument {
            uri: uri.to_owned(),
            text,
            language_id,
            title,
            description: description.or_else(|| virtual_doc::description(uri)),
            decompiled,
            encoding: decoding.encoding,
            has_bom: decoding.has_bom,
            can_reload_encoding: decoding.can_reload,
        };
        if let Some(server) = server {
            self.virtual_origins.lock().entry(uri.to_owned()).or_insert(server);
        }
        let stamp = virtual_doc::archive_modified(uri);
        let mut cache = self.virtual_docs.lock();
        let mut stamps = self.virtual_stamps.lock();
        if cache.len() >= VIRTUAL_CACHE_LIMIT {
            cache.clear();
            stamps.clear();
        }
        cache.insert(uri.to_owned(), doc.clone());
        match stamp {
            Some(stamp) => stamps.insert(uri.to_owned(), stamp),
            None => stamps.remove(uri),
        };
        doc
    }

    /// Caches a decoded `jar:` entry under the document's original URI, titled
    /// after the entry; the backend owns these bytes, so they can be re-decoded.
    fn store_jar_entry(&self, uri: &str, entry: String, loaded: ide_vfs::LoadedText) -> VirtualDocument {
        let title = entry.rsplit('/').next().unwrap_or(&entry).to_owned();
        self.store_virtual(
            uri,
            loaded.text,
            Some(title),
            None,
            &[],
            self.origin_server(uri).map(|s| s.id),
            Decoding { encoding: loaded.encoding, has_bom: loaded.has_bom, can_reload: true },
        )
    }

    /// The source attachment jdtls resolves for a `jdt:` class; `None` when the
    /// command is unavailable or the class's container cannot be queried.
    async fn jdt_source_attachment(&self, uri: &str) -> Option<SourceAttachment> {
        let result = self
            .jdtls_command(
                &self.project_root,
                "java.project.resolveSourceAttachment",
                vec![json!({ "classFileUri": uri })],
            )
            .await
            .ok()?;
        if result.get("errorMessage").and_then(Value::as_str).is_some_and(|s| !s.is_empty()) {
            return None;
        }
        let attrs = result.get("attributes")?;
        let non_empty = |key: &str| attrs.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
        Some(SourceAttachment {
            path: non_empty("sourceAttachmentPath"),
            encoding: non_empty("sourceAttachmentEncoding"),
            can_edit_encoding: attrs.get("canEditEncoding").and_then(Value::as_bool).unwrap_or(true),
        })
    }

    /// Updates a `jdt:` class's source attachment encoding. The command drops
    /// the attachment when the path is omitted, so the resolved path is always
    /// sent along with the encoding.
    async fn update_jdt_source_encoding(&self, uri: &str, path: &str, encoding: &str) -> IdeResult<()> {
        let result = self
            .jdtls_command(
                &self.project_root,
                "java.project.updateSourceAttachment",
                vec![json!({
                    "classFileUri": uri,
                    "attributes": { "sourceAttachmentPath": path, "sourceAttachmentEncoding": encoding },
                })],
            )
            .await?;
        if let Some(error) = result.get("errorMessage").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            return Err(IdeError::unavailable(error));
        }
        Ok(())
    }

    /// Waits until the resolved attachment reports `encoding`; `false` once
    /// `until` passes. Maven applies attachment updates in a background job,
    /// so the new encoding is not visible immediately after the update.
    async fn wait_for_jdt_source_encoding(&self, uri: &str, encoding: &str, until: tokio::time::Instant) -> bool {
        loop {
            match self.jdt_source_attachment(uri).await {
                Some(att) if att.encoding.as_deref() == Some(encoding) => return true,
                _ if tokio::time::Instant::now() < until => {
                    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                }
                _ => return false,
            }
        }
    }

    /// "Reload with Encoding" for a virtual document: re-reads its origin with
    /// `encoding` and replaces the cached content. `jar:` entries are re-read
    /// here; `jdt:` sources are decoded by jdtls, so its source attachment
    /// encoding is updated and the contents fetched again (keeping the server's
    /// text and positions in sync). Server-generated content cannot be re-decoded.
    pub async fn reload_virtual(&self, uri: &str, encoding: &str) -> IdeResult<VirtualDocument> {
        ide_vfs::encode("", encoding, false)?;
        match virtual_doc::scheme(uri) {
            "jar" => {
                let (owned_uri, owned_encoding) = (uri.to_owned(), encoding.to_owned());
                let found = tokio::task::spawn_blocking(move || read_jar_source(&owned_uri, Some(&owned_encoding)))
                    .await
                    .map_err(|e| IdeError::internal(e.to_string()))?;
                let Some((entry, loaded)) = found else {
                    return Err(IdeError::not_found(format!(
                        "no source is available for {}",
                        virtual_doc::title(uri, false)
                    )));
                };
                Ok(self.store_jar_entry(uri, entry, loaded))
            }
            "jdt" if self.origin_server(uri).is_none_or(|s| s.name == jdtls::SERVER) => {
                let Some(att) = self.jdt_source_attachment(uri).await else {
                    return Err(IdeError::unavailable("jdtls cannot resolve the source attachment of this class"));
                };
                let Some(path) = att.path else {
                    return Err(IdeError::invalid("this class has no attached sources to re-decode"));
                };
                if !att.can_edit_encoding {
                    return Err(IdeError::invalid("the source attachment encoding of this library cannot be changed"));
                }
                self.update_jdt_source_encoding(uri, &path, encoding).await?;
                // Maven containers apply the update in a background job (persist
                // attached sources, then refresh the classpath): wait until the
                // resolved attachment reports the new encoding, else the refetch
                // below would still decode with the old one.
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
                let first_try = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
                if !self.wait_for_jdt_source_encoding(uri, encoding, first_try).await {
                    // jdtls matches the existing encoding attribute by reference
                    // (`==`), so an entry restored from the saved container state
                    // gains a duplicate attribute and keeps the old value. That
                    // update still refreshes the container, after which a second
                    // update replaces the value correctly.
                    self.update_jdt_source_encoding(uri, &path, encoding).await?;
                    if !self.wait_for_jdt_source_encoding(uri, encoding, deadline).await {
                        return Err(IdeError::unavailable(
                            "jdtls did not apply the source attachment encoding; try reloading again",
                        ));
                    }
                }
                // JDT keeps the class file's decoded buffer cached, so
                // classFileContents would still return the old decoding: re-read
                // the attached source entry here, like `jar:` documents. The
                // server's open document is kept in sync by the regular
                // document change flow.
                let (owned_uri, owned_path, owned_encoding) = (uri.to_owned(), path.clone(), encoding.to_owned());
                let found = tokio::task::spawn_blocking(move || {
                    library_source::source_in_archive(&owned_uri, Path::new(&owned_path), None, Some(&owned_encoding))
                })
                .await
                .map_err(|e| IdeError::internal(e.to_string()))?;
                if let Some((_source_uri, loaded)) = found {
                    return Ok(self.store_virtual(
                        uri,
                        loaded.text,
                        None,
                        None,
                        &[],
                        self.origin_server(uri).map(|s| s.id),
                        Decoding { encoding: loaded.encoding, has_bom: loaded.has_bom, can_reload: true },
                    ));
                }
                // Attachments that are not readable archives (e.g. folders):
                // fall back to the server's contents.
                self.virtual_docs.lock().remove(uri);
                self.virtual_document(uri).await
            }
            _ => Err(IdeError::invalid(
                "this document's content is generated by a language server and cannot be re-decoded with another encoding",
            )),
        }
    }
}
