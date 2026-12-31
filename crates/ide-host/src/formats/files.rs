//! The project as a Dockerfile, an ignore file or `CODEOWNERS` sees it: other files, those open in the editor with
//! their unsaved text, and the index of all of them.

use super::{Formats, range};
use ide_core::{FileEdit, Location, Range, TextEdit, WorkspaceEdit};
use ide_formats::{DiskFiles, Entry, Files, Format};
use ide_lsp::types::CodeAction;
use ide_text::Document;
use ide_workspace::Documents;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// A project with more has its rules checked by nobody.
const MAX_FILES: usize = 1_000_000;

pub(super) struct ProjectFiles {
    disk: DiskFiles,
    documents: Arc<Documents>,
}

impl ProjectFiles {
    /// The project's files for `path`, and `path` among them. A file from elsewhere has only its own folder.
    pub fn new(formats: &Formats, path: &Path) -> Option<(Self, String)> {
        let root = if path.starts_with(&formats.root) { formats.root.clone() } else { path.parent()?.to_path_buf() };
        let name = relative(&root, path)?;
        Some((Self { disk: DiskFiles { root }, documents: formats.documents.clone() }, name))
    }

    pub fn path(&self, path: &str) -> PathBuf {
        if path == "." { self.disk.root.clone() } else { self.disk.root.join(path) }
    }
}

impl Files for ProjectFiles {
    fn entry(&self, path: &str) -> Option<Entry> {
        self.disk.entry(path)
    }

    fn list(&self, folder: &str) -> Vec<(String, Entry)> {
        self.disk.list(folder)
    }

    fn read(&self, path: &str) -> Option<String> {
        self.documents.text_of(&self.path(path)).or_else(|| self.disk.read(path))
    }

    fn generated(&self, path: &str) -> bool {
        self.disk.generated(path)
    }
}

/// `path` from `root`, with `/`.
fn relative(root: &Path, path: &Path) -> Option<String> {
    let parts = path.strip_prefix(root).ok()?.components().map(|c| c.as_os_str().to_str());
    Some(parts.collect::<Option<Vec<_>>>()?.join("/"))
}

/// The build contexts the Compose files above a Dockerfile give it.
pub(super) fn contexts(files: &ProjectFiles, path: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut folder = path;
    while folder != "." {
        folder = ide_docker::dockerfile::parent(folder);
        let names = files.list(folder).into_iter().filter(|(n, _)| ide_formats::compose::is_compose_name(n));
        for (name, _) in names {
            let compose = ide_docker::dockerfile::join(folder, &name);
            let text = files.read(&compose).unwrap_or_default();
            found.extend(ide_formats::compose::contexts(&text, &compose, path));
        }
    }
    found.sort();
    found.dedup();
    found
}

/// Whether the problems of the format depend on which files there are.
fn looks_around(format: Format, path: &Path) -> bool {
    let compose = || path.file_name().and_then(|n| n.to_str()).is_some_and(ide_formats::compose::is_compose_name);
    matches!(format, Format::Dockerfile | Format::Dockerignore | Format::CodeOwners)
        || (format == Format::Yaml && compose())
}

impl Formats {
    /// The files the index knows; `None` when it has not read the project within `wait`.
    pub(super) fn indexed(&self, wait: Duration) -> Option<Vec<String>> {
        if !self.index.wait_idle(wait) {
            return None;
        }
        let files = self.index.files_below(std::slice::from_ref(&self.root), MAX_FILES)?;
        let mut files: Vec<String> = files.iter().filter_map(|f| relative(&self.root, f)).collect();
        files.sort_unstable();
        Some(files)
    }

    /// Files came, went or were saved: what a shown file says about them may no longer be so.
    pub(crate) fn files_changed(self: &Arc<Self>, moved: bool, changed: &[PathBuf]) {
        let ignores = |p: &PathBuf| p.extension().is_some_and(|e| e == "dockerignore" || e == "gitignore");
        let used = |p: &PathBuf| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            name.contains("ockerfile") || name.contains("ontainerfile") || name.contains("compose") || name == ".env"
        };
        let hidden = |p: &PathBuf| p.file_name().is_some_and(|n| n == ".dockerignore" || n == ".gitignore");
        if moved || changed.iter().any(|p| ignores(p) || hidden(p) || used(p)) {
            self.look_again();
        }
    }

    /// Checks the shown files whose problems depend on others.
    pub(super) fn look_again(self: &Arc<Self>) {
        let mut guard = self.service.lock();
        let Some(service) = guard.as_mut() else { return };
        let of = service.documents.iter().filter(|(_, open)| looks_around(open.format, &open.path));
        for doc in of.map(|(doc, _)| *doc).collect::<Vec<_>>() {
            self.schedule(doc, service, super::DEBOUNCE);
        }
    }

    /// Where the path, stage, variable or rule at `pos` leads.
    pub(super) async fn targets(self: &Arc<Self>, doc: ide_core::DocId, pos: ide_core::Pos) -> Option<Vec<Location>> {
        let this = self.clone();
        self.ask(doc, move |of, context| {
            let own = Document::new(&of.text);
            let targets = ide_formats::definition(of.file(), own.pos_to_byte(pos), context);
            let project = context.project?;
            let (files, _) = ProjectFiles::new(&this, &of.path)?;
            let locations = targets.into_iter().map(|target| match target.path {
                None => Location::file(of.path.clone(), range(&own, &target.span)),
                Some(path) if target.span.is_empty() => Location::file(files.path(&path), Range::default()),
                Some(path) => {
                    let text = project.files.read(&path).unwrap_or_default();
                    Location::file(files.path(&path), range(&Document::new(&text), &target.span))
                }
            });
            Some(locations.collect())
        })
        .await?
    }

    /// The fixes of the problems in `at`.
    pub async fn fixes(self: &Arc<Self>, doc: ide_core::DocId, at: Range) -> Vec<CodeAction> {
        let found = self.ask(doc, move |of, context| {
            let document = Document::new(&of.text);
            let fixes = ide_formats::fixes(of.file(), context).into_iter();
            let near = fixes
                .map(|f| (range(&document, &f.problem), f))
                .filter(|(p, _)| p.start <= at.end && at.start <= p.end);
            let action = |(_, fix): (Range, ide_formats::Fix)| {
                let edit = TextEdit { range: range(&document, &fix.span), new_text: fix.text };
                let edit = FileEdit::Edit { path: of.path.clone().into(), edits: vec![edit], version: None };
                CodeAction {
                    title: fix.title,
                    diagnostics: Vec::new(),
                    original_diagnostics: None,
                    kind: Some("quickfix".into()),
                    is_preferred: false,
                    disabled_reason: None,
                    edit: Some(WorkspaceEdit { files: vec![edit], ..WorkspaceEdit::default() }),
                    command: None,
                    data: None,
                    server: crate::ops::lsp::PLUGIN_SERVER,
                }
            };
            near.map(action).collect()
        });
        found.await.unwrap_or_default()
    }
}
