//! Go to Declaration, usages, highlighting and Rename of the names a configuration file declares itself.

use super::{Formats, SEARCH_WAIT, Snapshot, range};
use ide_core::{DocId, FileEdit, Location, Pos, Range, TextEdit, WorkspaceEdit};
use ide_formats::Format;
use ide_formats::names::{self, Names};
use ide_lsp::types::{Highlight, HighlightKind, References};
use ide_text::Document;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

struct Found {
    path: PathBuf,
    format: Format,
    names: Names,
    here: Range,
    declared: Vec<Range>,
    places: Vec<Range>,
}

impl Formats {
    async fn name_at(self: &Arc<Self>, doc: DocId, pos: Pos) -> Option<Found> {
        self.ask(doc, move |of, _| {
            let document = Document::new(&of.text);
            let (names, here) = names::at(ide_formats::names(of.file()), document.pos_to_byte(pos))?;
            let ranges = |spans: &[ide_formats::Span]| spans.iter().map(|s| range(&document, s)).collect::<Vec<_>>();
            Some(Found {
                path: of.path.clone(),
                format: of.format,
                here: range(&document, &here),
                declared: ranges(&names.declared),
                places: ranges(&names.places()),
                names,
            })
        })
        .await?
    }

    /// Where the name at `pos` is declared; on the declaration itself, its usages.
    pub async fn definition(self: &Arc<Self>, doc: DocId, pos: Pos) -> Option<Vec<Location>> {
        self.format_of(doc)?;
        let targets = self
            .ask(doc, move |of, context| {
                let offset = Document::new(&of.text).pos_to_byte(pos);
                locations(of, ide_formats::definition(of.file(), offset, context))
            })
            .await?;
        let found = self.name_at(doc, pos).await;
        if !targets.is_empty() {
            // On a declaration the usages are asked for, unless it leads to others: a key of another layer.
            let leads_here = |f: &Found| targets.iter().any(|t| *t.path == *f.path && t.range == f.here);
            let own = found.filter(|f| f.declared.contains(&f.here) && leads_here(f));
            let used = own.map(|found| usages(&found)).filter(|u| !u.is_empty());
            return Some(used.unwrap_or(targets));
        }
        let found = found?;
        if found.declared.contains(&found.here) {
            return Some(usages(&found)).filter(|u| !u.is_empty());
        }
        // The nearest one above: a stage or a variable may be declared again.
        let above = found.declared.iter().rfind(|d| d.start <= found.here.start).or(found.declared.first())?;
        Some(vec![Location::file(found.path.clone(), *above)])
    }

    /// Whether the names of the document are found here and not by a server.
    pub(crate) fn finds_names(&self, doc: DocId) -> bool {
        self.format_of(doc).is_some()
    }

    /// Where the name at `pos` is declared, which on the declaration is that place, unlike [`Self::definition`].
    pub(crate) async fn declaration(self: &Arc<Self>, doc: DocId, pos: Pos) -> Option<Location> {
        if let Some(found) = self.name_at(doc, pos).await.filter(|f| f.declared.contains(&f.here)) {
            return Some(Location::file(found.path, found.here));
        }
        self.definition(doc, pos).await?.into_iter().next()
    }

    pub async fn references(self: &Arc<Self>, doc: DocId, pos: Pos, declaration: bool) -> Option<References> {
        self.format_of(doc)?;
        let locations = self
            .ask_within(SEARCH_WAIT, doc, move |of, context| {
                let offset = Document::new(&of.text).pos_to_byte(pos);
                locations(of, ide_formats::references(of.file(), offset, context))
            })
            .await
            .unwrap_or_default();
        if !locations.is_empty() {
            return Some(References { classified: Vec::new(), locations, incomplete: None, libraries_skipped: false });
        }
        // Other files use the types of a proto too: the word search finds those.
        let found = self.name_at(doc, pos).await.filter(|f| f.format != Format::Proto)?;
        let places = found.places.iter().filter(|p| declaration || !found.declared.contains(p));
        let locations = places.map(|p| Location::file(found.path.clone(), *p)).collect();
        Some(References { classified: Vec::new(), locations, incomplete: None, libraries_skipped: false })
    }

    pub async fn highlights(self: &Arc<Self>, doc: DocId, pos: Pos) -> Option<Vec<Highlight>> {
        let found = self.name_at(doc, pos).await?;
        let kind = |p: &Range| if found.declared.contains(p) { HighlightKind::Write } else { HighlightKind::Read };
        Some(found.places.iter().map(|p| Highlight { range: *p, kind: kind(p) }).collect())
    }

    /// The range of a name of which Rename can change all: one that is known in this file only, or one whose format
    /// finds it in the others.
    pub async fn renamable(self: &Arc<Self>, doc: DocId, pos: Pos) -> Option<Range> {
        let own = self.ask(doc, move |of, context| {
            let document = Document::new(&of.text);
            let span = of.format.support()?.renamable(of.file(), document.pos_to_byte(pos), context)?;
            Some(range(&document, &span))
        });
        if let Some(Some(own)) = own.await {
            return Some(own);
        }
        Some(self.name_at(doc, pos).await.filter(|f| f.format.renames())?.here)
    }

    pub async fn renamed(self: &Arc<Self>, doc: DocId, pos: Pos, name: &str) -> Option<WorkspaceEdit> {
        let new = name.to_owned();
        let changes = self.ask_within(SEARCH_WAIT, doc, move |of, context| {
            let offset = Document::new(&of.text).pos_to_byte(pos);
            let changes = of.format.support().map(|s| s.renamed(of.file(), offset, &new, context));
            edits(of, changes.unwrap_or_default())
        });
        if let Some(files) = changes.await.filter(|files| !files.is_empty()) {
            return Some(WorkspaceEdit { files, ..WorkspaceEdit::default() });
        }
        let found = self.name_at(doc, pos).await.filter(|f| f.format.renames() && f.names.name != name)?;
        let edits = found.places.iter().map(|p| TextEdit { range: *p, new_text: name.to_owned() }).collect();
        let edit = FileEdit::Edit { path: found.path.into(), edits, version: None };
        Some(WorkspaceEdit { files: vec![edit], ..WorkspaceEdit::default() })
    }
}

fn locations(of: &Snapshot, targets: Vec<ide_formats::Target>) -> Vec<Location> {
    let location = |target: ide_formats::Target| {
        let (path, text) = target.file.unwrap_or_else(|| (of.path.clone(), of.text.clone()));
        Location::file(path, range(&Document::new(&text), &target.span))
    };
    targets.into_iter().map(location).collect()
}

/// The changes as edits, those of a file together.
fn edits(of: &Snapshot, changes: Vec<ide_formats::Change>) -> Vec<FileEdit> {
    let mut files: BTreeMap<PathBuf, Vec<TextEdit>> = BTreeMap::new();
    for change in changes {
        let (path, text) = match &change.target.file {
            Some((path, text)) => (path.clone(), text.as_str()),
            None => (of.path.clone(), of.text.as_str()),
        };
        let range = range(&Document::new(text), &change.target.span);
        files.entry(path).or_default().push(TextEdit { range, new_text: change.text });
    }
    let file = |(path, edits): (PathBuf, Vec<TextEdit>)| FileEdit::Edit { path: path.into(), edits, version: None };
    files.into_iter().map(file).collect()
}

fn usages(found: &Found) -> Vec<Location> {
    let used = found.places.iter().filter(|p| !found.declared.contains(p));
    used.map(|p| Location::file(found.path.clone(), *p)).collect()
}
