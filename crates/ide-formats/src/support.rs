//! How a format that lives in its own module joins: implement [`Support`] and add a line to [`SUPPORTED`].

use crate::names::Names;
use crate::{Context, File, Fix, Item, Problem, Span};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The language id of a file and what serves it. The first one whose [`Support::applies`] agrees wins, before the
/// formats built into [`crate::Format`]: `ini` can be served by nginx for some paths and as INI for the others.
///
/// A line per format, nothing else: branches that each add one do not collide. Keep them in alphabetical order.
pub static SUPPORTED: &[(&str, &dyn Support)] = &[
    ("go.sum", &crate::manifests::links::GoSum),
    ("graphql", &crate::graphql::Graphql),
    ("hocon", &crate::conf::Hocon),
    ("just", &crate::just::Just),
    ("markdown", &crate::markdown::Markdown),
    ("nginx", &crate::conf::Nginx),
    ("plaintext", &crate::requirements::Requirements),
    ("systemd", &crate::conf::Systemd),
];

/// What the IDE asks a format. Everything but [`Support::name`] and [`Support::check`] has an empty default.
///
/// Calls come from background threads, only for files an editor has shown, and may be cancelled or dropped: ask
/// [`Context::cancelled`] in long loops. A panic ends the one call. Spans are bytes of the text.
pub trait Support: Sync {
    /// Shown with its problems: `nginx`.
    fn name(&self) -> &'static str;

    /// Whether this file of the language is meant.
    fn applies(&self, _path: &Path) -> bool {
        true
    }

    fn check(&self, file: File<'_>, context: &Context<'_>) -> Vec<Problem>;

    /// The codes of problems that are inspections of their own, each reported under its code: they can be turned off
    /// one by one. The others are reported under the format's name.
    fn inspections(&self) -> &'static [&'static str] {
        &[]
    }

    /// The fixes of the problems [`Support::check`] finds.
    fn fixes(&self, _file: File<'_>, _context: &Context<'_>) -> Vec<Fix> {
        Vec::new()
    }

    fn complete(&self, _file: File<'_>, _offset: usize, _context: &Context<'_>) -> Vec<Item> {
        Vec::new()
    }

    /// The characters that open the list of completions while typing.
    fn triggers(&self) -> &'static [&'static str] {
        &[]
    }

    /// Markdown about what is at `offset`, and the text it is about.
    fn hover(&self, _file: File<'_>, _offset: usize, _context: &Context<'_>) -> Option<(Span, String)> {
        None
    }

    /// Where the name at `offset` is declared, here or in other files.
    fn definition(&self, _file: File<'_>, _offset: usize, _context: &Context<'_>) -> Vec<Target> {
        Vec::new()
    }

    /// The usages of the name at `offset` in this and other files. Empty: [`Support::names`] answers.
    fn references(&self, _file: File<'_>, _offset: usize, _context: &Context<'_>) -> Vec<Target> {
        Vec::new()
    }

    /// The names the file declares and uses itself: highlighting, usages and Go to Declaration without more code.
    fn names(&self, _file: File<'_>) -> Vec<Names> {
        Vec::new()
    }

    /// Whether [`Support::names`] mean nothing outside the file, so that Rename can change all of a name.
    fn renames(&self) -> bool {
        false
    }

    /// The name at `offset` that Rename changes with [`Support::renamed`], also in other files.
    fn renamable(&self, _file: File<'_>, _offset: usize, _context: &Context<'_>) -> Option<Span> {
        None
    }

    /// What changes when the name at `offset` becomes `name`; nothing when it can't.
    fn renamed(&self, _file: File<'_>, _offset: usize, _name: &str, _context: &Context<'_>) -> Vec<Change> {
        Vec::new()
    }

    /// The text laid out with `indent` per level; `None` while it has syntax errors.
    fn format(&self, _file: File<'_>, _indent: &str) -> Option<String> {
        None
    }

    fn can_format(&self) -> bool {
        false
    }

    /// Whether its answers depend on other files: it is checked again when another shown file changes.
    fn reads_others(&self) -> bool {
        false
    }

    /// A file of the project was changed, made or deleted, in an editor or on disk. Whether that can matter to the
    /// shown files of the format, which are checked again then. Called for every file: only looks at the path, and
    /// never waits for a check.
    fn changed(&self, _path: &Path) -> bool {
        false
    }

    /// The last file of the format was closed a while ago: drop what is kept between calls (a GraphQL schema).
    fn release(&self) {}
}

/// A place in a file. `file`: its path and text, `None` for the file asked about. The text is the one that
/// [`Context::read`] or [`crate::Files::read`] gave, with `\n` line ends like the text of an editor. The targets in one
/// file share it: there can be thousands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub file: Option<(PathBuf, Arc<str>)>,
    pub span: Span,
}

/// `text` in the place of what is at `target`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub target: Target,
    pub text: String,
}

/// The support registered for a file.
pub(crate) fn of(language: &str, path: &Path) -> Option<&'static dyn Support> {
    SUPPORTED.iter().find(|(l, s)| *l == language && s.applies(path)).map(|(_, s)| *s)
}

pub(crate) fn named(name: &str) -> Option<&'static dyn Support> {
    SUPPORTED.iter().map(|(_, s)| *s).find(|s| s.name() == name)
}
