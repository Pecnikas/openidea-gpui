//! Highlighting, outline and folding of languages a plugin adds, and its index of documents.

use super::*;

/// Most results one syntax call may return (more are dropped).
const MAX_SYNTAX_ITEMS: usize = 200_000;

impl Runtime {
    /// The component exports `syntax-provider`.
    pub fn has_syntax(&self) -> bool {
        self.exports.syntax.is_some()
    }

    pub fn syntax_highlights(
        &mut self,
        language: &str,
        text: &str,
        timeout: Duration,
    ) -> Result<Vec<SyntaxToken>, CallError> {
        let tokens = self.syntax_call(timeout, |s, store| s.call_highlights(store, language, text))?;
        Ok(tokens
            .into_iter()
            .take(MAX_SYNTAX_ITEMS)
            .map(|t| SyntaxToken { start: t.start, end: t.end, kind: clip(t.kind, 32) })
            .collect())
    }

    pub fn syntax_outline(
        &mut self,
        language: &str,
        text: &str,
        timeout: Duration,
    ) -> Result<Vec<SyntaxSymbol>, CallError> {
        let symbols = self.syntax_call(timeout, |s, store| s.call_outline(store, language, text))?;
        Ok(symbols
            .into_iter()
            .take(MAX_SYNTAX_ITEMS)
            .map(|s| SyntaxSymbol {
                name: clip(s.name, MAX_TITLE),
                detail: s.detail.map(|d| clip(d, MAX_TITLE)),
                kind: clip(s.kind, 32),
                start: s.start,
                end: s.end,
                name_start: s.name_start,
                name_end: s.name_end,
                parent: s.parent,
            })
            .collect())
    }

    pub fn syntax_folding(
        &mut self,
        language: &str,
        text: &str,
        timeout: Duration,
    ) -> Result<Vec<SyntaxFold>, CallError> {
        let folds = self.syntax_call(timeout, |s, store| s.call_folding(store, language, text))?;
        Ok(folds
            .into_iter()
            .take(MAX_SYNTAX_ITEMS)
            .map(|f| SyntaxFold { start_line: f.start_line, end_line: f.end_line, kind: clip(f.kind, 32) })
            .collect())
    }

    fn syntax_call<R>(
        &mut self,
        timeout: Duration,
        f: impl FnOnce(&wit_syntax::Guest, &mut Store<StoreData>) -> wasmtime::Result<R>,
    ) -> Result<R, CallError> {
        if self.exports.syntax.is_none() {
            return Err(CallError::missing_export("syntax-provider"));
        }
        self.call(Invocation::default(), timeout, |exports, store| f(exported(&exports.syntax)?, store))
    }

    pub fn index_document(
        &mut self,
        path: &str,
        text: &str,
        symbols: &[crate::indexing::IndexSymbol],
        invocation: Invocation,
    ) -> Result<crate::indexing::Edges, CallError> {
        if self.exports.indexer.is_none() {
            return Err(CallError::missing_export("document-indexer"));
        }
        let doc = wit_index::Document {
            path: path.into(),
            text: text.into(),
            symbols: symbols
                .iter()
                .map(|s| wit_index::Symbol {
                    name: s.name.clone(),
                    kind: s.kind.clone(),
                    container: s.container.clone(),
                    range: range_to_wit(s.range),
                })
                .collect(),
        };
        let edges =
            self.call(invocation, self.limits.timeout, |e, store| exported(&e.indexer)?.call_index(store, &doc))?;
        fn anchor(a: wit_index::Anchor) -> crate::indexing::Anchor {
            crate::indexing::Anchor { key: a.key, range: range_from_wit(a.range) }
        }
        Ok(crate::indexing::Edges {
            definitions: edges.definitions.into_iter().map(anchor).collect(),
            references: edges.references.into_iter().map(anchor).collect(),
            aliases: edges
                .aliases
                .into_iter()
                .map(|a| crate::indexing::Alias { prefix: a.prefix, target: a.target })
                .collect(),
            markers: edges.markers.into_iter().map(anchor).collect(),
        })
    }
}
