//! YAML from the syntax tree: Go to Definition from `*alias` to its `&anchor`,
//! highlights and usages of an anchor binding, which yaml-language-server does not
//! answer (its definition lands on the anchored value, not the name); and the key
//! path at a position for Copy Reference.

use super::blocking;
use crate::Host;
use ide_core::{DocId, IdeResult, Location, Pos};
use ide_language::YamlAnchor;
use ide_lsp::types::{Highlight, HighlightKind, References};
use std::path::PathBuf;

/// The anchor binding under `pos` when `doc` is a YAML document.
async fn anchor_at(host: &Host, window: &str, doc: DocId, pos: Pos) -> Option<(PathBuf, YamlAnchor)> {
    let project = host.project(window).ok()?;
    blocking(move || {
        let snap = project.documents.text_snapshot(doc)?;
        if snap.large || snap.language.as_str() != "yaml" {
            return Ok(None);
        }
        let anchor = project
            .syntax
            .with_parsed(doc, &snap.language, snap.version, &snap.text, &|| false, |t| t.yaml_anchor_at(pos))
            .ok()
            .flatten();
        let Some(anchor) = anchor else { return Ok(None) };
        Ok(Some((project.documents.identity(doc)?.0, anchor)))
    })
    .await
    .ok()
    .flatten()
}

pub(crate) async fn definition(host: &Host, window: &str, doc: DocId, pos: Pos) -> Option<Vec<Location>> {
    let (path, anchor) = anchor_at(host, window, doc, pos).await?;
    Some(vec![Location::file(path, anchor.definition)])
}

pub(crate) async fn highlights(host: &Host, window: &str, doc: DocId, pos: Pos) -> Option<Vec<Highlight>> {
    let (_, anchor) = anchor_at(host, window, doc, pos).await?;
    let definition = Highlight { range: anchor.definition, kind: HighlightKind::Write };
    let aliases = anchor.aliases.iter().map(|&range| Highlight { range, kind: HighlightKind::Read });
    Some(std::iter::once(definition).chain(aliases).collect())
}

pub(crate) async fn references(
    host: &Host,
    window: &str,
    doc: DocId,
    pos: Pos,
    include_declaration: bool,
) -> Option<References> {
    let (path, anchor) = anchor_at(host, window, doc, pos).await?;
    let ranges = anchor.ranges().skip(usize::from(!include_declaration));
    Some(References { locations: ranges.map(|r| Location::file(path.clone(), r)).collect(), ..Default::default() })
}

/// The key path at `pos` in YAML document `doc` (`jobs.build.steps[0].uses`); none in
/// other languages and outside any key. Parses at most once per document version.
pub fn key_path(host: &Host, window: &str, doc: DocId, pos: Pos) -> IdeResult<Option<String>> {
    let project = host.project(window)?;
    let snap = project.documents.text_snapshot(doc)?;
    if snap.large || snap.language.as_str() != "yaml" {
        return Ok(None);
    }
    Ok(project
        .syntax
        .with_parsed(doc, &snap.language, snap.version, &snap.text, &|| false, |t| t.yaml_key_path(pos))
        .ok()
        .flatten())
}
