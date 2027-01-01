//! The problems of a file nobody has to show: what agents ask for.

use super::{Formats, MAX_BYTES, Snapshot, diagnostic, markdown};
use crate::inspections::{Profile, apply};
use ide_core::settings::InspectionLevel;
use ide_core::{CancellationToken, Diagnostic};
use ide_formats::Format;
use ide_formats::value::Node;
use ide_text::Document;
use parking_lot::Mutex;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The checks here that are inspections of their own: what reports them, their id and their level. Those of the other
/// checks go by `lsp:<what reports them>`, like a server's.
pub const INSPECTIONS: [(&str, &str, InspectionLevel); 4] = [
    (markdown::MISSING_FILE, "builtin:markdown-missing-file", InspectionLevel::Warning),
    (markdown::MISSING_HEADING, "builtin:markdown-missing-heading", InspectionLevel::Warning),
    (markdown::UNDEFINED_LABEL, "builtin:markdown-undefined-label", InspectionLevel::Warning),
    (markdown::MISSING_NOTE, "builtin:markdown-missing-note", InspectionLevel::Warning),
];

/// What the IDE's own check says of a file.
pub struct Check {
    /// As the inspection profile shows them, in the order of the text; none when it did not finish.
    pub problems: Vec<Diagnostic>,
    pub finished: bool,
    /// The schema that describes the file and could not be loaded: nothing was checked against it.
    pub missing_schema: Option<String>,
    /// The text the problems are in.
    pub text: String,
    format: Format,
}

impl Check {
    /// Whether `problem`, reported earlier, came from the same check.
    pub fn replaces(&self, problem: &Diagnostic) -> bool {
        problem.server.as_deref().is_some_and(|server| {
            let own = self.format.support().map_or(&[][..], |s| s.inspections());
            server == super::source(self.format) || own.contains(&server)
        })
    }
}

/// `items` as the Problems view shows them.
fn inspected(profile: &Profile, items: Vec<Diagnostic>) -> Vec<Diagnostic> {
    let mut seen = HashSet::new();
    let shown = items.into_iter().flat_map(|item| {
        let producer = item.server.clone().unwrap_or_default();
        let (id, level) = match INSPECTIONS.iter().find(|(p, ..)| *p == producer) {
            Some((_, id, level)) => ((*id).to_owned(), Some(*level)),
            None => (format!("lsp:{producer}"), None),
        };
        let on = profile.get(&id).and_then(|o| o.enabled).unwrap_or(true);
        apply(profile, &id, level, on.then_some(item))
    });
    shown.filter(|d| seen.insert((d.range, d.severity, d.message.clone()))).collect()
}

impl Formats {
    /// The file as an editor has it, else as opening it would show it.
    fn snapshot_of(&self, path: &Path) -> Option<Snapshot> {
        if let Some(doc) = self.documents.by_path(path) {
            return self.snapshot(doc);
        }
        if !std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MAX_BYTES as u64) {
            return None;
        }
        let loaded = self.documents.load_file(path).ok()?;
        if loaded.binary || loaded.too_large || loaded.large {
            return None;
        }
        let text = ide_text::normalize_line_endings(&loaded.text).into_owned();
        let format = self.serves(path, &self.documents.language_of(path, Some(&text)).language)?;
        Some(Snapshot { path: path.to_path_buf(), format, text, version: 0 })
    }

    /// Checks the file as it is now, for at most `limit`, and reports nothing to the windows. `None` when the IDE has no
    /// check of its own for it, also because settings turned the server that does the same back on.
    pub async fn check_file(
        self: &Arc<Self>,
        path: &Path,
        limit: Duration,
        cancel: &CancellationToken,
    ) -> Option<Check> {
        let (this, path) = (self.clone(), path.to_path_buf());
        let snapshot = tokio::task::spawn_blocking(move || this.snapshot_of(&path)).await.ok()??;
        let (format, text) = (snapshot.format, snapshot.text.clone());
        let stop = cancel.child_token();
        let _stop = stop.clone().drop_guard();
        let this = self.clone();
        let work = tokio::task::spawn_blocking(move || this.run_check(&snapshot, limit, &stop));
        let done = match tokio::time::timeout(limit, work).await {
            Ok(Ok(done)) => done,
            Ok(Err(e)) => {
                tracing::error!("checking a configuration file failed: {e}");
                None
            }
            Err(_) => None,
        };
        let finished = done.is_some();
        let (problems, missing_schema) = done.unwrap_or_default();
        let profile = self.settings.read_effective(|s| s.inspections.active().clone());
        Some(Check { problems: inspected(&profile, problems), finished, missing_schema, text, format })
    }

    /// `None` when it was stopped or the index was not ready in time.
    fn run_check(
        self: &Arc<Self>,
        of: &Snapshot,
        limit: Duration,
        cancel: &CancellationToken,
    ) -> Option<(Vec<Diagnostic>, Option<String>)> {
        let started = Instant::now();
        let schemas = self.borrow_schemas(of.format)?;
        let missing = Mutex::new(None);
        let pick = |node: &Node| {
            if cancel.is_cancelled() {
                return None;
            }
            let schema = self.pick(&schemas, of, node);
            if schema.is_none()
                && let Some(url) = schemas.find(&self.sources(of)).and_then(|source| source.for_document(node))
            {
                missing.lock().get_or_insert(url);
            }
            schema
        };
        let mut found = self.with_context(of, &pick, cancel, limit, |c| ide_formats::check(of.file(), c));
        if cancel.is_cancelled() || started.elapsed() >= limit {
            return None;
        }
        found.extend(ide_formats::advice(of.file()));
        found.sort_by_key(|p| (p.span.start, p.span.end));
        let document = Document::new(&of.text);
        Some((found.into_iter().map(|p| diagnostic(&document, of.format, p)).collect(), missing.into_inner()))
    }
}
