//! justfiles: problems, Go to Declaration, completion and hover, without running `just`. The rules are those of
//! just 1.60, whose names are in [`builtins`].

mod builtins;
mod check;
mod lexer;
mod names;
mod parser;
mod scope;
#[cfg(test)]
mod tests;

pub use check::check;
pub use names::{Definition, complete, definitions, hover, owner, recipes};

use crate::support::{Support, Target};
use crate::{Context, File, Item, Problem, Span};
use std::path::Path;

/// justfiles, each read with what it imports and its modules.
pub struct Just;

impl Support for Just {
    fn name(&self) -> &'static str {
        "just"
    }

    fn check(&self, file: File<'_>, context: &Context<'_>) -> Vec<Problem> {
        check(file.path, file.text, context.root, &disk(context))
    }

    fn complete(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Item> {
        complete(file.path, file.text, offset, context.root, &disk(context))
    }

    fn triggers(&self) -> &'static [&'static str] {
        &["{", "[", ":", "("]
    }

    fn hover(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Option<(Span, String)> {
        hover(file.path, file.text, offset, context.root, &disk(context))
    }

    fn definition(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Target> {
        let found = definitions(file.path, file.text, offset, context.root, &disk(context));
        let target = |d: Definition| Target { file: Some((d.path, d.text.into())), span: d.span };
        found.map(|(_, all)| all.into_iter().map(target).collect()).unwrap_or_default()
    }

    fn reads_others(&self) -> bool {
        true
    }

    fn changed(&self, path: &Path) -> bool {
        is_justfile(path)
    }
}

/// `justfile` and `.justfile` in any case, and `*.just`.
pub fn is_justfile(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let just = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("just"));
    just || name.eq_ignore_ascii_case("justfile") || name.eq_ignore_ascii_case(".justfile")
}

/// The files that a justfile names.
pub struct Disk<'a> {
    /// The text of a file, an open document's included; `None` when there is no such file.
    pub read: &'a dyn Fn(&Path) -> Option<String>,
    /// The names in a folder, those of folders with a `/` at the end.
    pub list: &'a dyn Fn(&Path) -> Vec<String>,
}

fn disk<'a>(context: &Context<'a>) -> Disk<'a> {
    Disk { read: context.read, list: context.list }
}
