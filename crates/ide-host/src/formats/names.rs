//! Go to Declaration, usages, highlighting and Rename of the names a configuration file declares itself.

use super::{Formats, range};
use ide_core::{DocId, FileEdit, Location, Pos, Range, TextEdit, WorkspaceEdit};
use ide_formats::Format;
use ide_formats::names::{self, Names};
use ide_lsp::types::{Highlight, HighlightKind, References};
use ide_text::Document;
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
        if self.format_of(doc) == Some(Format::Proto) {
            let target = self
                .ask(doc, move |of, context| {
                    let offset = Document::new(&of.text).pos_to_byte(pos);
                    let target = ide_formats::proto::definition(&of.text, offset, context)?;
                    let (path, text) = target.file.unwrap_or_else(|| (of.path.clone(), of.text.clone()));
                    Some(Location::file(path, range(&Document::new(&text), &target.span)))
                })
                .await??;
            // On a declaration the usages are asked for.
            let own = self.name_at(doc, pos).await.filter(|f| f.declared.contains(&f.here));
            return Some(match own {
                Some(found) => usages(&found),
                None => vec![target],
            });
        }
        if self.format_of(doc).is_some_and(Format::is_linked) {
            let this = self.clone();
            let found = self
                .ask(doc, move |of, _| {
                    let offset = Document::new(&of.text).pos_to_byte(pos);
                    let targets = this.linked.definitions(of.file(), offset).into_iter();
                    targets.map(|t| Location::file(t.path, range(&Document::new(&t.text), &t.span))).collect::<Vec<_>>()
                })
                .await?;
            return Some(found).filter(|f| !f.is_empty());
        }
        let found = self.name_at(doc, pos).await?;
        if found.declared.contains(&found.here) {
            return Some(usages(&found)).filter(|u| !u.is_empty());
        }
        // The nearest one above: a stage or a variable may be declared again.
        let above = found.declared.iter().rfind(|d| d.start <= found.here.start).or(found.declared.first())?;
        Some(vec![Location::file(found.path.clone(), *above)])
    }

    pub async fn references(self: &Arc<Self>, doc: DocId, pos: Pos, declaration: bool) -> Option<References> {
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

    /// The range of a name that is known in this file only, so that Rename can change all of it.
    pub async fn renamable(self: &Arc<Self>, doc: DocId, pos: Pos) -> Option<Range> {
        Some(self.name_at(doc, pos).await.filter(|f| own(f.format))?.here)
    }

    pub async fn renamed(self: &Arc<Self>, doc: DocId, pos: Pos, name: &str) -> Option<WorkspaceEdit> {
        let found = self.name_at(doc, pos).await.filter(|f| own(f.format) && f.names.name != name)?;
        let edits = found.places.iter().map(|p| TextEdit { range: *p, new_text: name.to_owned() }).collect();
        let edit = FileEdit::Edit { path: found.path.into(), edits, version: None };
        Some(WorkspaceEdit { files: vec![edit], ..WorkspaceEdit::default() })
    }
}

/// Whether the names of the format mean nothing outside the file. Programs read the variables of a `.env`.
fn own(format: Format) -> bool {
    matches!(format, Format::Dockerfile | Format::Yaml | Format::Xml)
}

fn usages(found: &Found) -> Vec<Location> {
    let used = found.places.iter().filter(|p| !found.declared.contains(p));
    used.map(|p| Location::file(found.path.clone(), *p)).collect()
}
