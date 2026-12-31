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

use std::path::Path;

/// `justfile` and `.justfile` in any case, and `*.just`.
pub fn is_justfile(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let just = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("just"));
    just || name.eq_ignore_ascii_case("justfile") || name.eq_ignore_ascii_case(".justfile")
}

/// The text of a file, an open document's included; `None` when there is no such file.
pub type Read<'a> = dyn Fn(&Path) -> Option<String> + 'a;
