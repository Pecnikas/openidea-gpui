//! JSON Lines files: logs and datasets of any size. Their text is never copied, and after an edit only the lines it
//! touched are read again.

use super::schemas::{Lookup, Schemas};
use super::{Formats, MissingSchema, Snapshot, diagnostic};
use ide_core::{CancellationToken, Diagnostic, DocId, Pos};
use ide_formats::jsonl::{self, Records};
use ide_formats::schema::Schema;
use ide_formats::value::{Data, Node};
use ide_formats::{Format, Problem};
use ide_text::{AppliedChange, Document};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The problems of the lines at a version of the document.
#[derive(Default)]
pub(super) struct Known {
    records: Records,
    /// `None` before the first check.
    version: Option<u32>,
    schema: Option<Arc<Schema>>,
}

impl Known {
    /// Called for every edit, with the document locked: only notes which lines it touched.
    pub fn edited(&mut self, version: u32, changes: &[AppliedChange]) {
        if self.version.is_none() {
            return;
        }
        for change in changes {
            let (first, last) = (change.range.start.line as usize, change.range.end.line as usize);
            self.records.edited(first, last, first + change.text.matches('\n').count());
        }
        self.version = Some(version);
    }
}

/// Without a value: a schema of whole records is told by the file, not by what is in it.
fn nothing() -> Node {
    Node::new(0..0, Data::Missing)
}

/// The address of the schema of the records, and the schema when it could be loaded.
fn schema_of_records(schemas: &Schemas, lookup: &Lookup) -> Option<(String, Option<Arc<Schema>>)> {
    let source = schemas.find(lookup)?;
    let url = source.for_document(&nothing())?;
    let schema = schemas.schema(&url, lookup, &nothing());
    if let (Some(schema), Some(name)) = (&schema, source.name) {
        schema.name.get_or_init(|| name);
    }
    Some((url, schema))
}

/// Where the schema comes from that the records are checked with: a record can have what it keeps in a file that was
/// not needed so far.
fn widening<'a>(
    current: &'a Mutex<Option<Arc<Schema>>>,
    wider: &'a (dyn Fn(&Node) -> Option<Arc<Schema>> + 'a),
) -> impl Fn(&Node) -> Option<Arc<Schema>> + 'a {
    move |node| {
        let mut current = current.lock();
        if current.as_ref().is_some_and(|s| s.lacks(node)) {
            *current = wider(node).or(current.take());
        }
        current.clone()
    }
}

/// What is wrong in the records, and the notice where the check stopped.
fn found(records: &Records, document: &Document, described: bool) -> Vec<Diagnostic> {
    let notice = records.stop_notice(described);
    let found = records.problems().map(|(line, p)| (line, p.clone())).chain(notice);
    let item = |(line, mut problem): (usize, Problem)| {
        let start = document.pos_to_byte(Pos::new(line as u32, 0));
        problem.span = start + problem.span.start..start + problem.span.end;
        diagnostic(document, Format::JsonLines, problem)
    };
    found.map(item).collect()
}

/// What a check of a file nobody has to show found.
pub(super) struct Checked {
    pub problems: Vec<Diagnostic>,
    pub missing: Option<MissingSchema>,
    /// The lines with a problem, by their number.
    pub lines: HashMap<u32, String>,
}

impl Formats {
    /// Checks the records of `document`, or of the file at `path` as far as they are checked. `None`: it was stopped, or
    /// there is no such text.
    pub(super) fn check_records(
        self: &Arc<Self>,
        path: &Path,
        document: Option<Document>,
        cancel: &CancellationToken,
    ) -> Option<Checked> {
        let schemas = self.borrow_schemas(Format::JsonLines)?;
        let of = Snapshot { path: path.to_path_buf(), format: Format::JsonLines, text: String::new(), version: 0 };
        let lookup = self.sources(&of);
        let (mut missing, mut schema, mut address) = (None, None, String::new());
        match schema_of_records(&schemas, &lookup) {
            Some((url, Some(found))) if found.problem.is_none() => (schema, address) = (Some(found), url),
            Some((url, found)) => {
                missing = Some(MissingSchema { url, problem: found.and_then(|s| s.problem.clone()) });
            }
            None => {}
        }
        if cancel.is_cancelled() {
            return None;
        }
        let described = schema.is_some();
        let (document, more) = match document {
            Some(document) => (document, false),
            None => {
                let (text, more) = self.documents.load_first_lines(path, jsonl::read_for(described) as u64).ok()??;
                (Document::new(&ide_text::normalize_line_endings(&text)), more)
            }
        };
        let current = Mutex::new(schema);
        let wider = |node: &Node| schemas.schema(&address, &lookup, node);
        let pick = widening(&current, &wider);
        let mut records = Records::default();
        let (pick, cancelled) = (described.then_some(&pick as ide_formats::Pick<'_>), || cancel.is_cancelled());
        let checked = match more {
            true => records.check_beginning(&document, document.rope().len_bytes(), pick, &cancelled),
            false => records.check(&document, pick, &cancelled),
        };
        if !checked {
            return None;
        }
        let problems = found(&records, &document, described);
        let mut lines = HashMap::new();
        for line in problems.iter().map(|p| p.range.start.line) {
            lines.entry(line).or_insert_with(|| document.line(line).unwrap_or_default());
        }
        Some(Checked { problems, missing, lines })
    }

    /// The path of a JSON Lines file that is checked here, whatever its size.
    pub(super) fn path_of_lines(&self, doc: DocId) -> Option<PathBuf> {
        if self.format_of(doc)? != Format::JsonLines {
            return None;
        }
        let (path, _) = self.documents.identity(doc).ok()?;
        (!path.to_str().is_some_and(ide_core::is_virtual_uri)).then_some(path)
    }

    pub(super) fn check_lines(&self, doc: DocId, path: PathBuf, cancel: &CancellationToken) {
        let Ok(document) = self.documents.document(doc) else { return };
        let Some(schemas) = self.schemas() else { return };
        let of = Snapshot { path, format: Format::JsonLines, text: String::new(), version: document.version() };
        let lookup = self.sources(&of);
        // Mistakes do not wait for a download.
        if !schemas.settled(&lookup) && !self.read_lines(doc, &of, &document, None, cancel) {
            return;
        }
        let Some((url, Some(schema))) = schema_of_records(&schemas, &lookup) else {
            self.read_lines(doc, &of, &document, None, cancel);
            return;
        };
        // A record can have what the schema keeps in a file that was not needed so far.
        let wider = |node: &Node| schemas.schema(&url, &lookup, node);
        self.read_lines(doc, &of, &document, Some((schema, &wider)), cancel);
    }

    /// Reads the lines that need it and reports what is wrong. `false` when the document has moved on.
    fn read_lines(
        &self,
        doc: DocId,
        of: &Snapshot,
        document: &Document,
        schema: Option<(Arc<Schema>, ide_formats::Pick<'_>)>,
        cancel: &CancellationToken,
    ) -> bool {
        let mut records = {
            let mut service = self.service.lock();
            let Some(open) = service.as_mut().and_then(|s| s.documents.get_mut(&doc)) else { return false };
            let known = &mut open.lines;
            let same = match (&known.schema, &schema) {
                (Some(a), Some((b, _))) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            };
            match known.version {
                // An edit came after this check began, and has asked for another one.
                Some(version) if (version.wrapping_sub(document.version()) as i32) > 0 => return false,
                Some(version) if version == document.version() && same => known.records.clone(),
                _ => {
                    // From here on the edits are noted.
                    *known = Known { version: Some(document.version()), ..Known::default() };
                    known.schema = schema.as_ref().map(|(s, _)| s.clone());
                    Records::default()
                }
            }
        };
        let described = schema.is_some();
        let current = Mutex::new(schema.as_ref().map(|(s, _)| s.clone()));
        let wider = |node: &Node| schema.as_ref().and_then(|(_, wider)| wider(node));
        let pick = widening(&current, &wider);
        if !records.check(document, described.then_some(&pick), &|| cancel.is_cancelled()) {
            return false;
        }
        let items = found(&records, document, described);
        let mut service = self.service.lock();
        let Some(open) = service.as_mut().and_then(|s| s.documents.get_mut(&doc)) else { return false };
        if cancel.is_cancelled() || open.lines.version != Some(of.version) {
            return false;
        }
        open.lines.records = records;
        open.lines.schema = current.lock().take();
        open.uses = open.lines.schema.iter().map(|s| s.url().to_owned()).collect();
        if open.path != of.path {
            self.emit(&open.path, open.format, Vec::new());
            open.path = of.path.clone();
        }
        self.emit(&of.path, of.format, items);
        true
    }
}
