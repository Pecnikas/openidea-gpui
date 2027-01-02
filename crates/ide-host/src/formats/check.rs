//! The problems of a file nobody has to show: what agents ask for.

use super::{Formats, MAX_BYTES, Snapshot, ci, diagnostic, markdown, needs};
use crate::inspections::{Profile, apply};
use ide_core::settings::InspectionLevel;
use ide_core::{CancellationToken, Diagnostic};
use ide_formats::Format;
use ide_formats::ci::{Problem, github, gitlab};
use ide_formats::value::Node;
use ide_language::Syntax;
use ide_text::Document;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

/// The checks here that are inspections of their own: what reports them, their id and their level. Those of the other
/// checks go by `lsp:<what reports them>`, like a server's.
pub const INSPECTIONS: [(&str, &str, InspectionLevel); 12] = [
    (markdown::MISSING_FILE, "builtin:markdown-missing-file", InspectionLevel::Warning),
    (markdown::MISSING_HEADING, "builtin:markdown-missing-heading", InspectionLevel::Warning),
    (markdown::UNDEFINED_LABEL, "builtin:markdown-undefined-label", InspectionLevel::Warning),
    (markdown::MISSING_NOTE, "builtin:markdown-missing-note", InspectionLevel::Warning),
    (github::MISSING_USES, "builtin:github-workflow-missing-uses", InspectionLevel::Error),
    (github::UNDEFINED_PROPERTY, "builtin:github-workflow-undefined-property", InspectionLevel::Warning),
    (needs::UNDEFINED, "builtin:github-workflow-undefined-needs", InspectionLevel::Error),
    (needs::CYCLIC, "builtin:github-workflow-cyclic-needs", InspectionLevel::Error),
    (gitlab::UNDEFINED_STAGE, "builtin:gitlab-ci-undefined-stage", InspectionLevel::Error),
    (gitlab::UNDEFINED_JOB, "builtin:gitlab-ci-undefined-job", InspectionLevel::Error),
    (gitlab::UNDEFINED_REFERENCE, "builtin:gitlab-ci-undefined-reference", InspectionLevel::Error),
    (gitlab::CYCLIC, "builtin:gitlab-ci-cyclic-jobs", InspectionLevel::Error),
];

/// Bytes that tell whether a file is binary.
const BEGINNING: u64 = 16 << 10;

/// Each file read for a check takes up to a few times [`ide_formats::jsonl::read_for`] while it is checked: one at a time.
static READING: Semaphore = Semaphore::const_new(1);

/// What the IDE's own checks say of a file.
pub struct Check {
    /// As the inspection profile shows them, in the order of the text; none when it did not finish.
    pub problems: Vec<Diagnostic>,
    pub finished: bool,
    /// The file is longer than what is checked.
    pub too_large: bool,
    /// The lines before the place where the check stopped, in a JSON Lines file with too much to report or to read.
    pub checked_lines: Option<u32>,
    /// Whether the format of the file is checked, and not only the names in a CI pipeline next to a server.
    pub whole: bool,
    /// The schema that describes the file and is of no use: nothing was checked against it.
    pub missing_schema: Option<MissingSchema>,
    /// The text the problems are in.
    pub text: CheckedText,
    format: Option<Format>,
}

/// A text that was checked, for the lines its problems are in.
pub enum CheckedText {
    Whole(String),
    /// Of JSON Lines only those with a problem, by their number: the file can be of any size.
    Lines(HashMap<u32, String>),
}

/// A schema that nothing can be checked against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingSchema {
    pub url: String,
    /// What is wrong in it; `None` when it could not be loaded.
    pub problem: Option<String>,
}

impl Check {
    /// Whether `problem`, reported earlier, came from the same checks.
    pub fn replaces(&self, problem: &Diagnostic) -> bool {
        let of_format = |server: &str| {
            self.format.is_some_and(|format| {
                let own = format.support().map_or(&[][..], |s| s.inspections());
                server == super::source(format) || own.contains(&server)
            })
        };
        let of_ci = |server: &str| {
            ide_formats::ci::INSPECTIONS.contains(&server) || [needs::UNDEFINED, needs::CYCLIC].contains(&server)
        };
        problem.server.as_deref().is_some_and(|server| of_format(server) || of_ci(server))
    }
}

enum Source {
    Text(String),
    /// JSON Lines, as an editor has them or to be read from the file as far as they are checked.
    Records(Option<Document>),
    TooLong,
}

/// A file to check.
struct Target {
    path: PathBuf,
    source: Source,
    /// `None` when the format is not checked here, but the names in a CI pipeline are.
    format: Option<Format>,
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
    fn target(&self, path: &Path) -> Option<Target> {
        if path.to_str().is_some_and(ide_core::is_virtual_uri) {
            return None;
        }
        let records = |source| Some(Target { path: path.to_path_buf(), source, format: Some(Format::JsonLines) });
        let (text, language) = match self.documents.by_path(path) {
            Some(doc) if self.format_of(doc) == Some(Format::JsonLines) => {
                return records(Source::Records(Some(self.documents.document(doc).ok()?)));
            }
            Some(doc) => {
                let of = self.documents.text_snapshot(doc).ok()?;
                let fits = !of.large && of.text.len() <= MAX_BYTES;
                (fits.then_some(of.text), of.language)
            }
            None => {
                let size = std::fs::metadata(path).ok().filter(|m| m.is_file())?.len();
                let named = self.documents.language_of(path, None).language;
                if self.serves(path, &named) == Some(Format::JsonLines) {
                    return match self.documents.load_first_lines(path, BEGINNING) {
                        Ok(Some(_)) => records(Source::Records(None)),
                        Ok(None) => None,
                        Err(_) => records(Source::TooLong),
                    };
                }
                let fits = size <= MAX_BYTES as u64;
                match fits.then(|| self.documents.load_file(path)) {
                    Some(Ok(loaded)) if loaded.binary => return None,
                    Some(Ok(loaded)) => {
                        let text = ide_text::normalize_line_endings(&loaded.text).into_owned();
                        let language = self.documents.language_of(path, Some(&text)).language;
                        ((!loaded.large).then_some(text), language)
                    }
                    _ => (None, named),
                }
            }
        };
        let format = self.serves(path, &language);
        let pipeline = language.as_str() == "yaml" && ci::applies(path) && text.is_some();
        let source = match text {
            Some(text) if format == Some(Format::JsonLines) => Source::Records(Some(Document::new(&text))),
            Some(text) => Source::Text(text),
            None => Source::TooLong,
        };
        (format.is_some() || pipeline).then(|| Target { path: path.to_path_buf(), source, format })
    }

    /// Checks the file as it is now, for at most `limit`, and reports nothing to the windows. `None` when the IDE has no
    /// check of its own for it, also because settings turned the server that does the same back on.
    pub async fn check_file(
        self: &Arc<Self>,
        path: &Path,
        syntax: Arc<Syntax>,
        limit: Duration,
        cancel: &CancellationToken,
    ) -> Option<Check> {
        let (this, path) = (self.clone(), path.to_path_buf());
        let Target { path, source, format } = tokio::task::spawn_blocking(move || this.target(&path)).await.ok()??;
        let whole = format.is_some();
        let text = match source {
            Source::Text(text) => text,
            Source::Records(document) => return Some(self.check_lines_of(path, document, limit, cancel).await),
            Source::TooLong => {
                return Some(Check {
                    problems: Vec::new(),
                    finished: false,
                    too_large: true,
                    checked_lines: None,
                    whole,
                    missing_schema: None,
                    text: CheckedText::Whole(String::new()),
                    format,
                });
            }
        };
        let of = text.clone();
        let stop = cancel.child_token();
        let _stop = stop.clone().drop_guard();
        let this = self.clone();
        let work = tokio::task::spawn_blocking(move || {
            let mut found = this.check_pipeline(&path, &of, &syntax);
            let mut missing = None;
            if let Some(format) = format {
                let snapshot = Snapshot { path, format, text: of, version: 0 };
                let (own, schema) = this.run_check(&snapshot, limit, &stop)?;
                found.extend(own);
                missing = schema;
            }
            found.sort_by_key(|d| (d.range.start, d.range.end));
            Some((found, missing))
        });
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
        let problems = self.inspected(problems);
        let text = CheckedText::Whole(text);
        Some(Check { problems, finished, too_large: false, checked_lines: None, whole, missing_schema, text, format })
    }

    fn inspected(&self, items: Vec<Diagnostic>) -> Vec<Diagnostic> {
        inspected(&self.settings.read_effective(|s| s.inspections.active().clone()), items)
    }

    /// Whether the file is JSON Lines that no editor has and no server is told of: [`Self::check_file`] reads the
    /// beginning of it, where opening it would read all.
    pub(crate) fn reads_only_beginning(&self, path: &Path) -> bool {
        let long = |m: std::fs::Metadata| m.is_file() && m.len() > self.documents.max_code_insight_bytes();
        self.documents.by_path(path).is_none()
            && std::fs::metadata(path).is_ok_and(long)
            && self.serves(path, &self.documents.language_of(path, None).language) == Some(Format::JsonLines)
    }

    async fn check_lines_of(
        self: &Arc<Self>,
        path: PathBuf,
        document: Option<Document>,
        limit: Duration,
        cancel: &CancellationToken,
    ) -> Check {
        let stop = cancel.child_token();
        let _stop = stop.clone().drop_guard();
        let this = self.clone();
        let work = async move {
            let reading = match document {
                Some(_) => None,
                None => Some(READING.acquire().await.ok()?),
            };
            let work = move || {
                // Until the text is gone, also when nobody waits for the answer any more.
                let _reading = reading;
                this.check_records(&path, document, &stop)
            };
            tokio::task::spawn_blocking(work).await.unwrap_or_else(|e| {
                tracing::error!("checking a JSON Lines file failed: {e}");
                None
            })
        };
        let done = tokio::time::timeout(limit, work).await.ok().flatten();
        let finished = done.is_some();
        let (problems, missing_schema, lines) = done.map(|d| (d.problems, d.missing, d.lines)).unwrap_or_default();
        let stopped = problems.iter().find(|d| d.code.as_deref() == Some("not-checked"));
        Check {
            checked_lines: stopped.map(|d| d.range.start.line),
            problems: self.inspected(problems),
            finished,
            too_large: false,
            whole: true,
            missing_schema,
            text: CheckedText::Lines(lines),
            format: Some(Format::JsonLines),
        }
    }

    /// The names of a CI pipeline that stand for nothing; the window looks for them with the same functions.
    fn check_pipeline(&self, path: &Path, text: &str, syntax: &Syntax) -> Vec<Diagnostic> {
        if !ci::applies(path) {
            return Vec::new();
        }
        let project = path.starts_with(&self.root).then_some(self.root.as_path());
        let found = ci::problems(path, project, Some(self.documents.clone()), text);
        let word = |message: &str, name: &str, value: &str| message.replace(&format!("{{{name}}}"), value);
        let message =
            |p: &Problem| p.values.iter().fold(p.message.to_owned(), |m, (name, value)| word(&m, name, value));
        let mut out: Vec<_> = found.iter().map(|p| ci::diagnostic(text, p, message(p))).collect();
        if github::kind(path) == Some(github::Kind::Workflow) {
            let found = needs::problems(syntax, text, &word);
            out.extend(found.undefined.into_iter().chain(found.cyclic));
        }
        out
    }

    /// `None` when it was stopped or the index was not ready in time.
    fn run_check(
        self: &Arc<Self>,
        of: &Snapshot,
        limit: Duration,
        cancel: &CancellationToken,
    ) -> Option<(Vec<Diagnostic>, Option<MissingSchema>)> {
        let started = Instant::now();
        let schemas = self.borrow_schemas(of.format)?;
        let missing = Mutex::new(None);
        let pick = |node: &Node| {
            if cancel.is_cancelled() {
                return None;
            }
            let schema = self.pick(&schemas, of, node);
            let problem = schema.as_ref().map(|s| s.problem.clone());
            if !matches!(problem, Some(None))
                && let Some(url) = schemas.find(&self.sources(of)).and_then(|source| source.for_document(node))
            {
                missing.lock().get_or_insert(MissingSchema { url, problem: problem.flatten() });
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
