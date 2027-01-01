//! Names in GitLab CI pipelines and GitHub workflows that stand for nothing, as `ide_formats::ci` finds them in the
//! repository around the file. A language server says nothing of them, so they are looked for next to one too.

use ide_core::{Diagnostic, Pos, Severity};
use ide_formats::ci::{Problem, github, gitlab};
use ide_formats::{DiskFiles, Entry, Files};
use ide_workspace::Documents;
use std::path::Path;
use std::sync::Arc;

/// Longer files are not checked while typing.
pub const MAX_TEXT: usize = 1 << 20;

/// Any YAML file can be a part of a GitLab pipeline.
pub fn applies(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "yml" || e == "yaml") && !path.to_str().is_some_and(ide_core::is_virtual_uri)
}

/// The files of a repository, those open in the editor with their unsaved text.
struct Repository {
    disk: DiskFiles,
    documents: Option<Arc<Documents>>,
}

impl Files for Repository {
    fn entry(&self, path: &str) -> Option<Entry> {
        self.disk.entry(path)
    }

    fn list(&self, folder: &str) -> Vec<(String, Entry)> {
        self.disk.list(folder)
    }

    fn read(&self, path: &str) -> Option<String> {
        let open = self.documents.as_ref().and_then(|d| d.text_of(&self.disk.root.join(path)));
        open.or_else(|| self.disk.read(path))
    }

    fn generated(&self, path: &str) -> bool {
        self.disk.generated(path)
    }
}

/// The problems of the text of `path`. `project`: the project folder, the repository's when Git does not say.
pub fn problems(path: &Path, project: Option<&Path>, documents: Option<Arc<Documents>>, text: &str) -> Vec<Problem> {
    if text.len() > MAX_TEXT {
        return Vec::new();
    }
    let kind = github::kind(path);
    let root = match kind {
        Some(github::Kind::Workflow) => path.ancestors().nth(3),
        _ => path.ancestors().skip(1).find(|d| d.join(".git").exists()).or(project),
    };
    let Some(root) = root.or(path.parent()) else { return Vec::new() };
    let files = Repository { disk: DiskFiles { root: root.to_path_buf() }, documents };
    if let Some(kind) = kind {
        return github::check(text, kind, &files);
    }
    let parts = path.strip_prefix(root).ok().map(|p| p.iter().map(|part| part.to_str()).collect());
    let Some(Some(parts)) = parts.map(|parts: Option<Vec<&str>>| parts) else { return Vec::new() };
    gitlab::check(text, &parts.join("/"), &files).unwrap_or_default()
}

/// `problem` of `text` with its message as `message`.
pub fn diagnostic(text: &str, problem: &Problem, message: String) -> Diagnostic {
    let pos = |at: usize| {
        let line = text[..at].rfind('\n').map_or(0, |i| i + 1);
        Pos { line: text[..line].matches('\n').count() as u32, col: text[line..at].encode_utf16().count() as u32 }
    };
    let github = [github::MISSING_USES, github::UNDEFINED_PROPERTY].contains(&problem.inspection);
    Diagnostic {
        range: ide_core::Range { start: pos(problem.span.start), end: pos(problem.span.end) },
        // An unknown property is an empty text to GitHub; the rest stops the pipeline.
        severity: if problem.inspection == github::UNDEFINED_PROPERTY { Severity::Warning } else { Severity::Error },
        message,
        source: Some(if github { "GitHub Actions" } else { "GitLab CI" }.into()),
        code: None,
        unnecessary: false,
        deprecated: false,
        server: Some(problem.inspection.into()),
    }
}
