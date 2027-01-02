//! Accessibility identifiers between a UI test and the app: Go to Declaration from `app.buttons["login"]` to
//! `.accessibilityIdentifier("login")` and back, and the completion of the identifiers the app declares.

use ide_core::Location;
use ide_host::Host;
use ide_host::ops::ios_tools::{IdentifierPlace, ios_identifiers};
use ide_language::apple::uitest;
use std::ops::Range;
use std::path::Path;

/// An identifier under the caret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Here {
    pub name: String,
    /// Bytes.
    pub span: Range<usize>,
    /// It is given to a view here, so its usages are what it leads to.
    pub declared: bool,
}

fn is_source(path: &Path) -> bool {
    path.extension().is_some_and(|e| ["swift", "m", "mm"].iter().any(|own| e == *own))
}

pub fn at(path: &Path, text: &gpui_kit::component::input::Rope, offset: usize) -> Option<Here> {
    use gpui_kit::component::input::RopeExt as _;
    if !is_source(path) {
        return None;
    }
    // Most clicks are on a line without any string.
    let row = text.offset_to_point(offset).row;
    let line = text.slice(text.line_start_offset(row)..text.line_end_offset(row)).to_string();
    if !line.contains('"') {
        return None;
    }
    let (found, declared) = uitest::at(&text.to_string(), offset)?;
    Some(Here { name: found.name, span: found.span.into(), declared })
}

/// Where the other side has the identifier.
pub async fn definition(host: &Host, window: &str, here: &Here) -> Vec<Location> {
    let all = ios_identifiers(host, window, !here.declared).await.unwrap_or_default();
    let place = |p: IdentifierPlace| Location { path: p.path, range: p.range, uri: None };
    all.into_iter().filter(|p| p.name == here.name).map(place).collect()
}

/// The start of the identifier that is being typed in a UI test, as bytes before the caret.
pub fn typed(path: &Path, before: &str) -> Option<usize> {
    is_source(path).then(|| uitest::typed(before).map(str::len)).flatten()
}

/// The identifiers of the app, each once.
pub async fn names(host: &Host, window: &str) -> Vec<String> {
    let all = ios_identifiers(host, window, true).await.unwrap_or_default();
    let mut names: Vec<String> = all.into_iter().map(|p| p.name).collect();
    names.sort();
    names.dedup();
    names
}
