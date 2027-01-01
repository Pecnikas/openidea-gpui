//! HOCON, nginx and systemd units: the analyses of `ide_language::conf` as [`Support`]. They read the files next to the
//! document, which together are one configuration.

use crate::names::Names;
use crate::{Context, File, Item, ItemKind, Problem, Severity, Span, Support, Target};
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
        if path == self.file.path { Some(self.file.text.into()) } else { (self.context.read)(path).map(Into::into) }
    }

    fn list(&self, dir: &Path) -> Vec<String> {
        (self.context.list)(dir).into_iter().map(|n| n.trim_end_matches('/').to_owned()).collect()
    }
}

impl Files<'_> {
    fn layers(&self) -> Layers {
        Layers::load(self.file.path, self, self.context.cancelled)
    }

    fn site(&self) -> Site {
        Site::load(self.file.path, self, self.context.cancelled)
    }

    fn unit(&self) -> Option<Unit> {
        Unit::load(self.file.path, self)
    }

    fn targets(&self, places: Vec<Location>) -> Vec<Target> {
        let target = |place: Location| {
            let own = place.path == self.file.path;
            let file = if own { None } else { Some((place.path.clone(), self.read(&place.path)?.to_string())) };
            Some(Target { file, span: place.span.into() })
        };
        places.into_iter().filter_map(target).collect()
    }

    /// Where the name at `offset` is set; on one of these places the others and what uses it.
    fn declared(&self, offset: usize, set: Vec<Location>, mentions: impl FnOnce() -> Vec<Location>) -> Vec<Target> {
        let here = |l: &Location| l.path == self.file.path && !l.span.is_empty() && l.span.touches(offset);
        if !set.iter().any(here) {
            return self.targets(set);
        }
        self.targets(mentions().into_iter().filter(|l| !here(l)).collect())
    }
}

fn problems(found: Vec<conf::Problem>) -> Vec<Problem> {
    let problem = |p: conf::Problem| Problem {
        severity: match p.severity {
            conf::Severity::Error => Severity::Error,
            conf::Severity::Warning => Severity::Warning,
            conf::Severity::Hint => Severity::Hint,
        },
        ..Problem::error(p.span.into(), p.message, p.code)
    };
    found.into_iter().map(problem).collect()
}

fn items(found: Vec<Suggestion>) -> Vec<Item> {
    let item = |of: Suggestion| Item {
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
        replace: of.replace.into(),
        deprecated: false,
        required: false,
    };
    found.into_iter().map(item).collect()
}

fn hovered(found: Option<(conf::Span, String)>) -> Option<(Span, String)> {
    found.map(|(span, text)| (span.into(), text))
}

pub(crate) struct Hocon;

impl Support for Hocon {
    fn name(&self) -> &'static str {
        "HOCON"
    }

    fn check(&self, file: File<'_>, context: &Context<'_>) -> Vec<Problem> {
        problems(Files { file, context }.layers().problems(file.path))
    }

    fn complete(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Item> {
        let files = Files { file, context };
        items(files.layers().suggestions(file.path, offset, &files))
    }

    fn triggers(&self) -> &'static [&'static str] {
        &[".", "{", "\""]
    }

    fn hover(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Option<(Span, String)> {
        hovered(Files { file, context }.layers().hover(file.path, offset))
    }

    fn definition(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Target> {
        let files = Files { file, context };
        let layers = files.layers();
        files.declared(offset, layers.targets(file.path, offset), || layers.references_at(file.path, offset))
    }

    fn references(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Target> {
        let files = Files { file, context };
        files.targets(files.layers().references_at(file.path, offset))
    }

    fn names(&self, file: File<'_>) -> Vec<Names> {
        let layers = Files { file, context: &Context::NONE }.layers();
        names(layers.names(file.path))
    }

    fn reads_others(&self) -> bool {
        true
    }
}

pub(crate) struct Nginx;

impl Support for Nginx {
    fn name(&self) -> &'static str {
        "nginx"
    }

    fn check(&self, file: File<'_>, context: &Context<'_>) -> Vec<Problem> {
        problems(Files { file, context }.site().problems(file.path))
    }

    fn complete(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Item> {
        let files = Files { file, context };
        items(files.site().suggestions(file.path, offset, &files))
    }

    fn triggers(&self) -> &'static [&'static str] {
        &["$", "/"]
    }

    fn hover(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Option<(Span, String)> {
        hovered(Files { file, context }.site().hover(file.path, offset))
    }

    fn definition(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Target> {
        let files = Files { file, context };
        let site = files.site();
        files.declared(offset, site.targets(file.path, offset), || site.references_at(file.path, offset))
    }

    fn references(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Target> {
        let files = Files { file, context };
        files.targets(files.site().references_at(file.path, offset))
    }

    fn names(&self, file: File<'_>) -> Vec<Names> {
        let site = Files { file, context: &Context::NONE }.site();
        names(site.names(file.path))
    }

    /// Dockerfiles and Compose files say where a file goes.
    fn changed(&self, path: &Path) -> bool {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        ["ockerfile", "ontainerfile", "compose"].iter().any(|n| name.contains(n))
    }

    fn reads_others(&self) -> bool {
        true
    }
}

pub(crate) struct Systemd;

impl Support for Systemd {
    fn name(&self) -> &'static str {
        "systemd"
    }

    fn check(&self, file: File<'_>, context: &Context<'_>) -> Vec<Problem> {
        problems(Files { file, context }.unit().map(|u| u.problems()).unwrap_or_default())
    }

    fn complete(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Item> {
        let files = Files { file, context };
        items(files.unit().map(|u| u.suggestions(offset, &files)).unwrap_or_default())
    }

    fn triggers(&self) -> &'static [&'static str] {
        &["[", "="]
    }

    fn hover(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Option<(Span, String)> {
        let files = Files { file, context };
        hovered(files.unit()?.hover(offset, &files))
    }

    fn definition(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Target> {
        let files = Files { file, context };
        files.targets(files.unit().map(|u| u.targets(offset, &files)).unwrap_or_default())
    }
}

fn names(found: Vec<conf::NameUse>) -> Vec<Names> {
    let spans = |spans: Vec<conf::Span>| spans.into_iter().map(Span::from).collect();
    found
        .into_iter()
        .map(|n| Names { name: n.name, kind: "name", declared: spans(n.set), used: spans(n.used) })
        .collect()
}
