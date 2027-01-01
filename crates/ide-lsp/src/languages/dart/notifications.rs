//! The notifications of the Dart server and the arguments its outline edits.

use crate::*;

impl LspManager {
    /// The document's widget tree, when its running Dart server published one.
    pub fn flutter_outline(&self, doc: DocId) -> Option<Vec<OutlineItem>> {
        let docs = self.docs.lock();
        let d = docs.get(&doc)?;
        let outline = d.flutter_outline.as_ref()?;
        d.servers
            .iter()
            .any(|a| a.server.id == outline.server && a.server.is_live(outline.generation))
            .then(|| outline.items.clone())
    }

    /// The arguments of the call at `pos` the Flutter Property Editor shows; `None` outside a
    /// call, or when no Dart server serves the document.
    pub async fn editable_arguments(&self, doc: DocId, pos: Pos) -> IdeResult<Option<EditableArguments>> {
        let (snap, targets) = self.doc_targets(doc, "the property editor", |_| true).await?;
        let Some(t) = targets.iter().find(|t| t.server.name == DART_SERVER) else { return Ok(None) };
        self.call(t, "dart/textDocument/editableArguments", snap.pos_params(t, pos), None, DEFAULT_TIMEOUT).await
    }

    /// Sets the argument `name` of the call at `pos` to `value` (`None` passes null). The server
    /// sends the edit back as `workspace/applyEdit`, which the apply-edit hook applies.
    pub async fn edit_argument(
        &self,
        doc: DocId,
        pos: Pos,
        name: String,
        value: Option<ArgumentValue>,
    ) -> IdeResult<()> {
        let (snap, targets) = self.doc_targets(doc, "the property editor", |_| true).await?;
        let t = targets
            .iter()
            .find(|t| t.server.name == DART_SERVER)
            .ok_or_else(|| IdeError::unavailable("no Dart language server serves this document"))?;
        let mut params = snap.pos_params(t, pos);
        params["edit"] = json!({ "name": name, "newValue": value });
        let _: Value = self.call(t, "dart/textDocument/editArgument", params, None, DEFAULT_TIMEOUT).await?;
        Ok(())
    }

    /// Records a published outline; whether what the open documents of `path` show changed.
    /// A closed generation leaves the stored outline alone.
    pub(crate) fn set_flutter_outline(
        &self,
        path: &Path,
        server: &Server,
        generation: u64,
        items: Option<Vec<OutlineItem>>,
    ) -> bool {
        // Lock order is `docs`, then `server.state`.
        let mut docs = self.docs.lock();
        server
            .with_live_generation(generation, |_| {
                let mut changed = false;
                for d in docs.values_mut().filter(|d| d.path == path) {
                    changed |= d.flutter_outline.is_some() || items.is_some();
                    d.flutter_outline =
                        items.clone().map(|items| FlutterOutline { server: server.id, generation, items });
                }
                changed
            })
            .unwrap_or(false)
    }

    /// Records published closing labels; whether what the open documents of `path` show changed.
    /// A closed generation leaves the stored labels alone.
    pub(crate) fn set_closing_labels(
        &self,
        path: &Path,
        server: &Server,
        generation: u64,
        enc: Encoding,
        labels: Vec<closing_labels::Label>,
    ) -> bool {
        // Lock order is `docs`, then `server.state`. Hints need each document's text,
        // so they are computed while `docs` is held and before `server.state`.
        let mut docs = self.docs.lock();
        let prepared: Vec<(DocId, Vec<InlayHint>, bool)> = docs
            .iter()
            .filter(|(_, d)| d.path == path && d.notebook.is_none())
            .map(|(id, d)| {
                // Not `self.conv`: it would lock `docs` again for a UTF-8 server's text.
                let text = d.text.clone();
                let conv = Conv::new(enc, move |_: &Path| Some(text.clone()));
                let hints = closing_labels::hints(&conv, path, &d.text, labels.clone());
                let changed = !hints.is_empty() || d.closing_labels.as_ref().is_some_and(|c| !c.hints.is_empty());
                (*id, hints, changed)
            })
            .collect();
        server
            .with_live_generation(generation, |_| {
                let mut changed = false;
                for (id, hints, doc_changed) in prepared {
                    let Some(d) = docs.get_mut(&id) else { continue };
                    changed |= doc_changed;
                    d.closing_labels = Some(ClosingLabels { server: server.id, generation, hints });
                }
                changed
            })
            .unwrap_or(false)
    }

    pub(crate) fn closing_label_hints(&self, doc: DocId, range: Range) -> Vec<InlayHint> {
        let docs = self.docs.lock();
        let Some(d) = docs.get(&doc) else { return Vec::new() };
        let Some(c) = d.closing_labels.as_ref() else { return Vec::new() };
        if !d.servers.iter().any(|a| a.server.id == c.server && a.server.is_live(c.generation)) {
            return Vec::new();
        }
        c.hints.iter().filter(|h| range.start <= h.position && h.position <= range.end).cloned().collect()
    }
}
