//! Expand Macro Recursively for Rust through rust-analyzer's `rust-analyzer/expandMacro` extension.

use crate::types::ExpandedMacro;
use crate::{DEFAULT_TIMEOUT, LspManager};
use ide_core::{CancellationToken, DocId, IdeResult, Pos};

const SERVER: &str = "rust-analyzer";
const METHOD: &str = "rust-analyzer/expandMacro";

impl LspManager {
    /// The recursive expansion of the macro call or derive at `pos`; `None` when there is none, or rust-analyzer
    /// does not serve the document.
    pub async fn expand_macro(
        &self,
        doc: DocId,
        pos: Pos,
        cancel: CancellationToken,
    ) -> IdeResult<Option<ExpandedMacro>> {
        let snap = self.snapshot(doc)?;
        let servers: Vec<_> = snap.servers.iter().filter(|s| s.name == SERVER).cloned().collect();
        let Some(t) = self.ready_targets(&servers, |_| true).await.into_iter().next() else { return Ok(None) };
        let params = snap.pos_params(&t, pos);
        let found: Option<ExpandedMacro> = self.call(&t, METHOD, params, Some(&cancel), DEFAULT_TIMEOUT).await?;
        Ok(found.filter(|m| !m.expansion.trim().is_empty()))
    }
}
