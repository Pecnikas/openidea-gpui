//! Go to Declaration, usages, highlighting and Rename of the names a configuration file declares itself.

use super::files::read_with;
use super::{Formats, Snapshot, range};
use crate::ops::blocking;
use ide_core::error::ErrorKind;
use ide_core::{DocId, FileEdit, IdeError, IdeResult, Location, Pos, Range, TextEdit, WorkspaceEdit};
use ide_formats::names;
use ide_formats::{Context, Format};
use ide_lsp::types::{Highlight, HighlightKind, References};
use ide_text::Document;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Found {
    path: PathBuf,
    format: Format,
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
        let wait = *self.search_wait.lock();
        let locations = self
            .ask_within(wait, doc, move |of, context| {
                let offset = Document::new(&of.text).pos_to_byte(pos);
                locations(of, ide_formats::references(of.file(), offset, context, declaration))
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
            let span = ide_formats::renamable(of.file(), document.pos_to_byte(pos), context)?;
            Some(range(&document, &span))
        });
        if let Some(Some(own)) = own.await {
            return Some(own);
        }
        Some(self.name_at(doc, pos).await.filter(|f| f.format.renames())?.here)
    }

    /// What changes when the name at `pos` of the document at `version` becomes `name`, to be applied only while every
    /// file it changes is as it was read. `None`: there is no name here that Rename can change.
    pub async fn renamed(
        self: &Arc<Self>,
        doc: DocId,
        pos: Pos,
        version: u32,
        name: &str,
    ) -> IdeResult<Option<WorkspaceEdit>> {
        let (new, wait) = (name.to_owned(), *self.search_wait.lock());
        let found = self.try_ask(wait, doc, move |of, context| {
            if of.version != version {
                return Err(moved_on());
            }
            changes(of, pos, &new, context)
        });
        let Some(Some(Changes { mut edit, texts })) = found.await?.transpose()? else { return Ok(None) };
        let this = self.clone();
        let prepared = blocking(move || {
            // The preconditions are of what the files hold now. It counts only when that is what was read: looked at
            // after they are taken, a change before them shows here and one after them when the edit is applied.
            this.documents.prepare_workspace_edit(&mut edit)?;
            let read = |path: &Path| read_with(&this.documents, path, || std::fs::read_to_string(path).ok());
            let same = texts.iter().all(|(path, text)| read(path).as_deref() == Some(&**text));
            if !same || this.documents.version(doc)? != version {
                return Err(moved_on());
            }
            Ok(edit)
        });
        prepared.await.map(Some)
    }
}

fn moved_on() -> IdeError {
    IdeError::new(ErrorKind::OutOfSync, "document changed while computing rename; request it again")
}

/// The edits of a rename with the texts of the other files they are for.
#[derive(Default)]
struct Changes {
    edit: WorkspaceEdit,
    texts: BTreeMap<PathBuf, Arc<str>>,
}

/// `None` when nothing at `pos` can be renamed.
fn changes(of: &Snapshot, pos: Pos, name: &str, context: &Context<'_>) -> IdeResult<Option<Changes>> {
    let document = Document::new(&of.text);
    let offset = document.pos_to_byte(pos);
    // Names of other files too. One that refuses `name` is not a name of this file alone.
    if let Some(here) = ide_formats::renamable(of.file(), offset, context) {
        if of.text.get(here) == Some(name) {
            return Ok(Some(Changes::default()));
        }
        let found = ide_formats::renamed(of.file(), offset, name, context);
        if found.is_empty() {
            return Err(IdeError::invalid(format!("\"{name}\" can't be a name here")));
        }
        return Ok(Some(edits(of, found)));
    }
    let Some((names, _)) = names::at(ide_formats::names(of.file()), offset).filter(|_| of.format.renames()) else {
        return Ok(None);
    };
    let edit = |span: &ide_formats::Span| TextEdit { range: range(&document, span), new_text: name.to_owned() };
    if names.name == name {
        return Ok(Some(Changes::default()));
    }
    let edits = names.places().iter().map(edit).collect();
    let file = FileEdit::Edit { path: of.path.clone().into(), edits, version: None };
    Ok(Some(Changes { edit: WorkspaceEdit { files: vec![file], ..WorkspaceEdit::default() }, texts: BTreeMap::new() }))
}

fn locations(of: &Snapshot, targets: Vec<ide_formats::Target>) -> Vec<Location> {
    // Those in one file come one after the other.
    let mut last: Option<(Option<Arc<str>>, Document)> = None;
    let location = |target: ide_formats::Target| {
        let (path, text) = target.file.map_or((of.path.clone(), None), |(path, text)| (path, Some(text)));
        let same = |known: &Option<Arc<str>>| match (known, &text) {
            (Some(known), Some(text)) => Arc::ptr_eq(known, text),
            (known, text) => known.is_none() && text.is_none(),
        };
        if !last.as_ref().is_some_and(|(known, _)| same(known)) {
            last = None;
        }
        let (_, document) = last.get_or_insert_with(|| {
            let document = Document::new(text.as_deref().unwrap_or(&of.text));
            (text, document)
        });
        Location::file(path, range(document, &target.span))
    };
    targets.into_iter().map(location).collect()
}

/// The text of a file, `None` for the one asked about, and what changes in it.
type Changed = (Option<Arc<str>>, Vec<(ide_formats::Span, String)>);

/// The changes as edits, those of a file together.
fn edits(of: &Snapshot, changes: Vec<ide_formats::Change>) -> Changes {
    let mut files: BTreeMap<PathBuf, Changed> = BTreeMap::new();
    for ide_formats::Change { target, text: new } in changes {
        let (path, text) = target.file.map_or((of.path.clone(), None), |(path, text)| (path, Some(text)));
        files.entry(path).or_insert((text, Vec::new())).1.push((target.span, new));
    }
    let mut out = Changes::default();
    for (path, (text, changes)) in files {
        let document = Document::new(text.as_deref().unwrap_or(&of.text));
        let edit = |(span, new_text)| TextEdit { range: range(&document, &span), new_text };
        let edits = changes.into_iter().map(edit).collect();
        out.edit.files.push(FileEdit::Edit { path: path.clone().into(), edits, version: None });
        if let Some(text) = text {
            out.texts.insert(path, text);
        }
    }
    out
}

fn usages(found: &Found) -> Vec<Location> {
    let used = found.places.iter().filter(|p| !found.declared.contains(p));
    used.map(|p| Location::file(found.path.clone(), *p)).collect()
}
