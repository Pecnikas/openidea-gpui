//! Formats whose files make up a whole: a justfile with its imports, GraphQL documents with their schema, requirements
//! with the files they include. An answer about one file needs the others, as they are in the editor or on disk.

use ide_formats::graphql::{self, Project};
use ide_formats::{Format, Item, Problem, Span, just, requirements};
use ide_index::ProjectIndex;
use ide_workspace::Documents;
use parking_lot::Mutex;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Bigger files next to an open one are not read.
const MAX_BYTES: u64 = 4 << 20;
/// More GraphQL documents than this are not looked for.
const MAX_FILES: usize = 20_000;

/// Whether a change of `path` can change what is known of a file of the format.
pub fn concerns(format: Format, path: &Path) -> bool {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    match format {
        Format::Graphql => graphql::concerns(path) || extension == "json",
        Format::Just => just::is_justfile(path),
        Format::Requirements => matches!(extension, "txt" | "in"),
        _ => false,
    }
}

/// A place in another file: where it is, its text and the name there.
pub struct Target {
    pub path: PathBuf,
    pub text: String,
    pub span: Span,
}

/// What the files of a project say together. The GraphQL documents are read when the first of them is shown.
pub struct Linked {
    root: PathBuf,
    documents: Arc<Documents>,
    index: Arc<ProjectIndex>,
    graphql: Mutex<Option<Project>>,
    /// Whether `graphql` is there or being read.
    held: AtomicBool,
    /// GraphQL files that changed since they were read.
    stale: Mutex<HashSet<PathBuf>>,
}

impl Linked {
    pub fn new(root: PathBuf, documents: Arc<Documents>, index: Arc<ProjectIndex>) -> Self {
        Self {
            root,
            documents,
            index,
            graphql: Mutex::new(None),
            held: AtomicBool::new(false),
            stale: Mutex::default(),
        }
    }

    fn read(&self, path: &Path) -> Option<String> {
        self.documents.text_of(path).or_else(|| {
            let known = std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MAX_BYTES);
            known.then(|| self.documents.load_file(path).ok()).flatten().map(|loaded| loaded.text)
        })
    }

    /// Notes that `path` has another content; never waits for a check that is running.
    pub fn changed(&self, path: &Path) {
        if self.has_graphql() && concerns(Format::Graphql, path) {
            self.stale.lock().insert(path.to_owned());
        }
    }

    /// Whether the documents of the project are held.
    pub fn has_graphql(&self) -> bool {
        self.held.load(Ordering::Acquire)
    }

    /// Lets the GraphQL documents go: none is shown any more.
    pub fn release_graphql(&self) -> bool {
        let mut project = self.graphql.lock();
        self.held.store(false, Ordering::Release);
        self.stale.lock().clear();
        project.take().is_some()
    }

    /// The project's GraphQL files, up to date and with `text` for `path`. `None` when `stop` ended the reading.
    fn graphql<T>(
        &self,
        path: &Path,
        text: &str,
        stop: &dyn Fn() -> bool,
        ask: impl FnOnce(&Project) -> T,
    ) -> Option<T> {
        let mut project = self.graphql.lock();
        let read = |p: &Path| if p == path { Some(text.to_owned()) } else { self.read(p) };
        if project.is_none() {
            self.held.store(true, Ordering::Release);
            let files = self.graphql_files(stop);
            let made = Project::new(&self.root, files.into_iter().chain([path.to_owned()]), &read, stop);
            if stop() {
                self.held.store(false, Ordering::Release);
                return None;
            }
            *project = Some(made);
        }
        let project = project.as_mut()?;
        for changed in std::mem::take(&mut *self.stale.lock()) {
            project.set(&changed, &read);
        }
        project.set(path, &read);
        Some(ask(project))
    }

    fn graphql_files(&self, stop: &dyn Fn() -> bool) -> Vec<PathBuf> {
        if !self.index.status().indexing {
            return self.index.files_where(graphql::concerns, MAX_FILES);
        }
        // The first scan of the project isn't over.
        let mut out = Vec::new();
        let skip = |e: &ignore::DirEntry| e.file_name() != "node_modules" && e.file_name() != ".git";
        for entry in ignore::WalkBuilder::new(&self.root).hidden(false).filter_entry(skip).build().flatten() {
            if stop() || out.len() >= MAX_FILES {
                break;
            }
            if entry.file_type().is_some_and(|t| t.is_file()) && graphql::concerns(entry.path()) {
                out.push(entry.into_path());
            }
        }
        out
    }

    pub fn check(&self, file: ide_formats::File<'_>, stop: &dyn Fn() -> bool) -> Vec<Problem> {
        let read = |p: &Path| self.read(p);
        match file.format {
            Format::Just => just::check(file.path, file.text, Some(&self.root), &read),
            Format::Requirements => requirements::check(file.path, file.text, &read),
            Format::Graphql => {
                self.graphql(file.path, file.text, stop, |project| project.check(file.path)).unwrap_or_default()
            }
            _ => Vec::new(),
        }
    }

    pub fn complete(&self, file: ide_formats::File<'_>, offset: usize) -> Vec<Item> {
        let read = |p: &Path| self.read(p);
        match file.format {
            Format::Just => just::complete(file.path, file.text, offset, Some(&self.root), &read),
            Format::Requirements => requirements::complete(file.text, offset),
            Format::Graphql => {
                let ask = |project: &Project| project.complete(file.path, file.text, offset);
                self.graphql(file.path, file.text, &|| false, ask).unwrap_or_default()
            }
            _ => Vec::new(),
        }
    }

    pub fn hover(&self, file: ide_formats::File<'_>, offset: usize) -> Option<(Span, String)> {
        let read = |p: &Path| self.read(p);
        match file.format {
            Format::Just => just::hover(file.path, file.text, offset, Some(&self.root), &read),
            Format::Requirements => requirements::hover(file.text, offset),
            Format::Graphql => {
                self.graphql(file.path, file.text, &|| false, |project| project.hover(file.path, offset)).flatten()
            }
            _ => None,
        }
    }

    /// What the name at `offset` leads to.
    pub fn definitions(&self, file: ide_formats::File<'_>, offset: usize) -> Vec<Target> {
        let read = |p: &Path| self.read(p);
        match file.format {
            Format::Just => {
                let found = just::definitions(file.path, file.text, offset, Some(&self.root), &read);
                let target = |d: just::Definition| Target { path: d.path, text: d.text, span: d.span };
                found.map(|(_, all)| all.into_iter().map(target).collect()).unwrap_or_default()
            }
            Format::Requirements => {
                let found = requirements::definition(file.path, file.text, offset, &read);
                found.map(|(_, path)| Target { path, text: String::new(), span: 0..0 }).into_iter().collect()
            }
            Format::Graphql => {
                let ask = |project: &Project| {
                    let places = project.definitions(file.path, offset).map(|(_, places)| places).unwrap_or_default();
                    let target = |p: graphql::Place| {
                        let text = project.file(&p.path)?.text.clone();
                        Some(Target { path: p.path.to_path_buf(), text, span: p.span })
                    };
                    places.into_iter().filter_map(target).collect()
                };
                self.graphql(file.path, file.text, &|| false, ask).unwrap_or_default()
            }
            _ => Vec::new(),
        }
    }
}
