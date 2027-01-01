//! Formatting a document, a range, a text, or while typing.

use crate::*;

impl LspManager {
    /// Checks initialized capabilities, including dynamic registrations, before choosing a formatter.
    pub async fn can_format(&self, doc: DocId) -> IdeResult<bool> {
        let snap = self.snapshot(doc)?;
        Ok(!self.doc_ready_targets(&snap, &snap.servers, |c| c.has("documentFormattingProvider")).await.is_empty())
    }

    /// Servers for a snapshot of `path` at `snapshot`, which the request is about.
    pub(crate) async fn snapshot_targets(
        &self,
        path: &Path,
        snapshot: &Path,
        language: &LanguageId,
        feature: &str,
        supports: impl Fn(&ServerCaps) -> bool,
    ) -> IdeResult<Vec<Target>> {
        let supports = |caps: &ServerCaps| caps.open_close && supports(caps);
        let servers = self.servers_for(language, path);
        for server in &servers {
            self.ensure_started(server);
        }
        // With the capabilities registered for the snapshot: selectors match the document the
        // server is sent, not the file it is a snapshot of.
        let doc = Some((language, snapshot));
        let mut targets = self.targets_for(&servers, doc, supports).await;
        if targets.is_empty() {
            // A primary server can become unavailable while it initializes.
            let candidates = self.servers_for(language, path);
            if candidates.iter().any(|server| !servers.iter().any(|old| old.id == server.id)) {
                for server in &candidates {
                    self.ensure_started(server);
                }
                targets = self.targets_for(&candidates, doc, supports).await;
            }
        }
        if targets.is_empty() {
            return Err(unsupported(&servers, feature));
        }
        Ok(targets)
    }

    async fn text_format_targets(&self, path: &Path, snapshot: &Path, language: &LanguageId) -> IdeResult<Vec<Target>> {
        self.snapshot_targets(path, snapshot, language, "snapshot formatting", |c| c.has("documentFormattingProvider"))
            .await
    }

    pub async fn can_format_text(&self, path: &Path, language: &LanguageId) -> bool {
        let Ok(snapshot) = scope::snapshot_path(path, "format") else { return false };
        self.text_format_targets(path, &snapshot, language).await.is_ok()
    }

    /// Use a transient URI so requests in the editor still see the working buffer.
    pub async fn format_text(
        &self,
        path: &Path,
        language: &LanguageId,
        text: &str,
        options: FormatOptions,
    ) -> IdeResult<Vec<TextEdit>> {
        let path_to_snapshot = scope::snapshot_path(path, "format")?;
        let targets = self.text_format_targets(path, &path_to_snapshot, language).await?;
        let target = &targets[0];
        let mut opened = scope::TransientFiles::empty(self, target);
        opened.hold(&path_to_snapshot, language, text);
        let params = json!({
            "textDocument": { "uri": opened.files[0].1 },
            "options": { "tabSize": options.tab_size, "insertSpaces": options.insert_spaces },
        });
        let edits: Option<Vec<lsp::TextEdit>> =
            self.call(target, "textDocument/formatting", params, None, DEFAULT_TIMEOUT).await?;
        let text = Arc::new(DocText::new(text));
        let converter = Conv::new(target.enc(), |_| Some(text.clone()));
        let edits = converter.text_edits(&path_to_snapshot, edits.unwrap_or_default());
        Ok(jdtls::keep_first_column_comments(&target.server.effective_config(), text.as_str(), edits))
    }

    pub async fn format(&self, doc: DocId, range: Option<Range>, options: FormatOptions) -> IdeResult<Vec<TextEdit>> {
        let (method, cap, feature) = match range {
            None => ("textDocument/formatting", "documentFormattingProvider", "formatting"),
            Some(_) => ("textDocument/rangeFormatting", "documentRangeFormattingProvider", "range formatting"),
        };
        let (snap, targets) = self.doc_targets(doc, feature, |c| c.has(cap)).await?;
        let t = &targets[0];
        let mut params = json!({
            "textDocument": snap.ident(),
            "options": { "tabSize": options.tab_size, "insertSpaces": options.insert_spaces },
        });
        if let Some(r) = range {
            params["range"] = json!(snap.range(t, r));
        }
        let edits: Option<Vec<lsp::TextEdit>> = self.call(t, method, params, None, DEFAULT_TIMEOUT).await?;
        let edits = self.conv(t.enc()).text_edits(&snap.path, edits.unwrap_or_default());
        Ok(jdtls::keep_first_column_comments(&t.server.effective_config(), snap.text.as_str(), edits))
    }

    /// What the server formats when `ch` is typed at `pos` (the character is already in the text); `None` when
    /// the server does not list `ch` as a trigger, in which case nothing is sent.
    pub async fn format_on_type(
        &self,
        doc: DocId,
        pos: Pos,
        ch: char,
        options: FormatOptions,
        cancel: CancellationToken,
    ) -> IdeResult<Option<Vec<TextEdit>>> {
        let (snap, targets) =
            self.doc_targets(doc, "formatting while typing", |c| c.has("documentOnTypeFormattingProvider")).await?;
        let t = &targets[0];
        if !t.caps().on_type_triggers().iter().any(|trigger| trigger.chars().eq([ch])) {
            return Ok(None);
        }
        let params = json!({
            "textDocument": snap.ident(),
            "position": snap.position(t, pos),
            "ch": ch.to_string(),
            "options": { "tabSize": options.tab_size, "insertSpaces": options.insert_spaces },
        });
        let edits: Option<Vec<lsp::TextEdit>> =
            self.call(t, "textDocument/onTypeFormatting", params, Some(&cancel), DEFAULT_TIMEOUT).await?;
        Ok(Some(self.conv(t.enc()).text_edits(&snap.path, edits.unwrap_or_default())))
    }
}
