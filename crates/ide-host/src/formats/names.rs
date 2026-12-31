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

/// [`ide_formats::conf::Links`] with positions.
struct Linked {
    path: PathBuf,
    pos: Pos,
    targets: Vec<Location>,
    mentions: Vec<Location>,
}

impl Linked {
    fn is_in_file(&self, place: &Location) -> bool {
        &*place.path == self.path.as_path()
    }

    fn is_here(&self, place: &Location) -> bool {
        self.is_in_file(place) && place.range.start <= self.pos && self.pos <= place.range.end
    }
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

    /// The places a name of a configuration of several files is set in and mentioned at, and where the caret is.
    async fn links(self: &Arc<Self>, doc: DocId, pos: Pos) -> Option<Linked> {
        self.format_of(doc).filter(|f| f.has_neighbours())?;
        self.ask(doc, move |of, context| {
            let offset = Document::new(&of.text).pos_to_byte(pos);
            let links = ide_formats::conf::links(of.file(), offset, context)?;
            let locate = |places: Vec<ide_language::conf::Location>| -> Vec<Location> {
                let locate = |place: ide_language::conf::Location| {
                    let text =
                        if place.path == of.path { of.text.as_str().into() } else { (context.read)(&place.path)? };
                    let range = range(&Document::new(&text), &place.span.into());
                    Some(Location::file(place.path, range))
                };
                places.into_iter().filter_map(locate).collect()
            };
            Some(Linked {
                path: of.path.clone(),
                pos,
                targets: locate(links.targets),
                mentions: locate(links.mentions),
            })
        })
        .await?
    }

    /// Where the name at `pos` is declared; on the declaration itself, its usages.
    pub async fn definition(self: &Arc<Self>, doc: DocId, pos: Pos) -> Option<Vec<Location>> {
        if let Some(linked) = self.links(doc, pos).await {
            // On one of the places that set it: the others, and what uses it.
            let found = match linked.targets.iter().any(|t| linked.is_here(t)) {
                true => linked.mentions.iter().filter(|m| !linked.is_here(m)).cloned().collect(),
                false => linked.targets,
            };
            return Some(found).filter(|f: &Vec<Location>| !f.is_empty());
        }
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
        let found = self.name_at(doc, pos).await?;
        if found.declared.contains(&found.here) {
            return Some(usages(&found)).filter(|u| !u.is_empty());
        }
        // The nearest one above: a stage or a variable may be declared again.
        let above = found.declared.iter().rfind(|d| d.start <= found.here.start).or(found.declared.first())?;
        Some(vec![Location::file(found.path.clone(), *above)])
    }

    pub async fn references(self: &Arc<Self>, doc: DocId, pos: Pos, declaration: bool) -> Option<References> {
        if let Some(linked) = self.links(doc, pos).await {
            let kept = |m: &Location| declaration || !linked.targets.contains(m);
            let locations = linked.mentions.iter().filter(|m| kept(m)).cloned().collect();
            return Some(References { classified: Vec::new(), locations, incomplete: None, libraries_skipped: false });
        }
        // Other files use the types of a proto too: the word search finds those.
        let found = self.name_at(doc, pos).await.filter(|f| f.format != Format::Proto)?;
        let places = found.places.iter().filter(|p| declaration || !found.declared.contains(p));
        let locations = places.map(|p| Location::file(found.path.clone(), *p)).collect();
        Some(References { classified: Vec::new(), locations, incomplete: None, libraries_skipped: false })
    }

    pub async fn highlights(self: &Arc<Self>, doc: DocId, pos: Pos) -> Option<Vec<Highlight>> {
        if let Some(linked) = self.links(doc, pos).await {
            let kind =
                |m: &Location| if linked.targets.contains(m) { HighlightKind::Write } else { HighlightKind::Read };
            let here = linked.mentions.iter().filter(|m| linked.is_in_file(m));
            return Some(here.map(|m| Highlight { range: m.range, kind: kind(m) }).collect());
        }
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
