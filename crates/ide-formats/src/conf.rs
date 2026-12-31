//! HOCON, nginx and systemd: the analyses of `ide_language::conf` as this crate's answers. They read the files next to
//! the document, which together are one configuration.

use crate::{Context, File, Format, Item, ItemKind, Problem, Severity, Span};
use ide_language::conf::hocon::Layers;
use ide_language::conf::nginx::Site;
use ide_language::conf::systemd::Unit;
use ide_language::conf::{self, ConfFiles, Location, Suggestion, SuggestionKind};
use std::path::Path;
use std::sync::Arc;

/// The document itself from its text, others through the context.
struct Files<'a> {
    file: File<'a>,
    context: &'a Context<'a>,
}

impl ConfFiles for Files<'_> {
    fn read(&self, path: &Path) -> Option<Arc<str>> {
        if path == self.file.path { Some(self.file.text.into()) } else { (self.context.read)(path) }
    }

    fn list(&self, dir: &Path) -> Vec<String> {
        (self.context.list)(dir)
    }
}

enum Analysis {
    Hocon(Layers),
    Nginx(Site),
    Systemd(Unit),
}

fn analysis(files: &Files<'_>) -> Option<Analysis> {
    let path = files.file.path;
    Some(match files.file.format {
        Format::Hocon => Analysis::Hocon(Layers::load(path, files, files.context.cancelled)),
        Format::Nginx => Analysis::Nginx(Site::load(path, files, files.context.cancelled)),
        _ => Analysis::Systemd(Unit::load(path, files)?),
    })
}

fn span(span: conf::Span) -> Span {
    span.into()
}

pub(crate) fn check(file: File<'_>, context: &Context<'_>) -> Vec<Problem> {
    let problems = match analysis(&Files { file, context }) {
        Some(Analysis::Hocon(layers)) => layers.problems(file.path),
        Some(Analysis::Nginx(site)) => site.problems(file.path),
        Some(Analysis::Systemd(unit)) => unit.problems(),
        None => Vec::new(),
    };
    let severity = |s| match s {
        conf::Severity::Error => Severity::Error,
        conf::Severity::Warning => Severity::Warning,
        conf::Severity::Hint => Severity::Hint,
    };
    let problem = |p: conf::Problem| Problem {
        span: span(p.span),
        severity: severity(p.severity),
        message: p.message,
        code: p.code,
        deprecated: false,
    };
    problems.into_iter().map(problem).collect()
}

pub(crate) fn complete(file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Item> {
    let files = Files { file, context };
    let found = match analysis(&files) {
        Some(Analysis::Hocon(layers)) => layers.suggestions(file.path, offset, &files),
        Some(Analysis::Nginx(site)) => site.suggestions(file.path, offset, &files),
        Some(Analysis::Systemd(unit)) => unit.suggestions(offset, &files),
        None => Vec::new(),
    };
    found.into_iter().map(item).collect()
}

fn item(of: Suggestion) -> Item {
    Item {
        label: of.label,
        kind: match of.kind {
            SuggestionKind::Key => ItemKind::Property,
            SuggestionKind::Section => ItemKind::Keyword,
            SuggestionKind::Value => ItemKind::Value,
            SuggestionKind::Variable => ItemKind::Variable,
            SuggestionKind::File => ItemKind::File,
        },
        detail: of.detail,
        documentation: of.documentation,
        insert: crate::complete::escape(&of.insert),
        replace: span(of.replace),
        deprecated: false,
        required: false,
    }
}

pub(crate) fn hover(file: File<'_>, offset: usize, context: &Context<'_>) -> Option<(Span, String)> {
    let files = Files { file, context };
    let (at, text) = match analysis(&files)? {
        Analysis::Hocon(layers) => layers.hover(file.path, offset),
        Analysis::Nginx(site) => site.hover(file.path, offset),
        Analysis::Systemd(unit) => unit.hover(offset, &files),
    }?;
    Some((span(at), text))
}

/// Where the name at a place is set, and every mention of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Links {
    pub targets: Vec<Location>,
    pub mentions: Vec<Location>,
}

/// What the name, include or unit at `offset` leads to. `None` for other formats.
pub fn links(file: File<'_>, offset: usize, context: &Context<'_>) -> Option<Links> {
    if !file.format.has_neighbours() {
        return None;
    }
    let files = Files { file, context };
    Some(match analysis(&files)? {
        Analysis::Hocon(layers) => {
            Links { targets: layers.targets(file.path, offset), mentions: layers.references_at(file.path, offset) }
        }
        Analysis::Nginx(site) => {
            Links { targets: site.targets(file.path, offset), mentions: site.references_at(file.path, offset) }
        }
        Analysis::Systemd(unit) => Links { targets: unit.targets(offset, &files), mentions: Vec::new() },
    })
}
