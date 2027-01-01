//! Context actions on what rustc and Clippy report: an `#[allow(…)]` for the lint on the statement, the item or the
//! file, and the page that explains a Clippy lint or a compiler error.

use crate::lsp::{offset_of, pos_at};
use ide_core::{Diagnostic, FileEdit, Range, TextEdit, WorkspaceEdit};
use ide_language::Syntax;
use ide_lsp::types::CodeAction;
use std::path::Path;

/// Key of [`CodeAction::data`] for an action that only opens a page.
const PAGE: &str = "openideaRustPage";

/// The lint of a diagnostic, as an attribute names it: `clippy::len_zero`, `dead_code`.
fn lint(d: &Diagnostic) -> Option<String> {
    let code = d.code.as_deref()?;
    let name = code.strip_prefix("clippy::").unwrap_or(code);
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
        return None;
    }
    match d.source.as_deref()? {
        "clippy" => Some(format!("clippy::{name}")),
        "rustc" => Some(code.to_owned()),
        // Its other checks are no lints of the compiler.
        "rust-analyzer" if matches!(name, "unused_variables" | "unused_mut" | "dead_code" | "non_snake_case") => {
            Some(code.to_owned())
        }
        _ => None,
    }
}

/// Where the lint or error is explained.
fn page(d: &Diagnostic) -> Option<(String, String)> {
    if let Some(name) = lint(d).as_deref().and_then(|l| l.strip_prefix("clippy::")) {
        return Some((
            format!("clippy::{name}"),
            format!("https://rust-lang.github.io/rust-clippy/master/index.html#{name}"),
        ));
    }
    let code = d.code.as_deref().filter(|_| matches!(d.source.as_deref(), Some("rustc" | "rust-analyzer")))?;
    let number = code.strip_prefix('E').is_some_and(|n| n.len() == 4 && n.bytes().all(|b| b.is_ascii_digit()));
    number.then(|| (code.to_owned(), format!("https://doc.rust-lang.org/error_codes/{code}.html")))
}

/// The actions for the `items` of the file at `path` that touch the lines of `range`.
pub fn actions(
    syntax: &Syntax,
    path: &Path,
    text: &str,
    items: &[Diagnostic],
    range: Range,
    version: Option<i32>,
) -> Vec<CodeAction> {
    let mut seen = std::collections::BTreeSet::new();
    let (mut silenced, mut pages) = (Vec::new(), Vec::new());
    let rope = gpui_kit::component::input::Rope::from_str(text);
    let action = |title: String, d: &Diagnostic| CodeAction {
        title,
        diagnostics: vec![d.clone()],
        original_diagnostics: None,
        kind: Some("quickfix".into()),
        is_preferred: false,
        disabled_reason: None,
        edit: None,
        command: None,
        data: None,
        server: ide_core::ServerId(0),
    };
    for d in items.iter().filter(|d| d.range.start.line <= range.end.line && d.range.end.line >= range.start.line) {
        if let Some((name, url)) = page(d).filter(|(name, _)| seen.insert(format!("page {name}"))) {
            let mut a = action(format!("Open documentation of '{name}'"), d);
            a.data = Some(serde_json::json!({ PAGE: url }));
            pages.push(a);
        }
        let Some(lint) = lint(d).filter(|l| seen.insert(l.clone())) else { continue };
        for site in syntax.rust_allow_sites(text, offset_of(&rope, d.range.start)) {
            let place = match (&site.name, site.kind) {
                (Some(name), kind) => format!("{kind} '{name}'"),
                (None, "file") => "the whole file".to_owned(),
                (None, kind) => format!("this {kind}"),
            };
            let attribute = format!("#{}[allow({lint})]", if site.inner { "!" } else { "" });
            let at = pos_at(&rope, site.offset);
            let edit = TextEdit {
                range: Range::new(at, at),
                new_text: format!("{}{attribute}{}", site.around.0, site.around.1),
            };
            let mut a = action(format!("Suppress '{lint}' for {place}"), d);
            a.edit = Some(WorkspaceEdit {
                files: vec![FileEdit::Edit { path: path.to_path_buf().into(), edits: vec![edit], version }],
                preconditions: Vec::new(),
            });
            silenced.push(a);
        }
    }
    silenced.extend(pages);
    silenced
}

/// The page an action of [`actions`] opens.
pub fn opens(action: &CodeAction) -> Option<&str> {
    action.data.as_ref()?.get(PAGE)?.as_str()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_core::{Pos, Severity};

    fn diagnostic(source: &str, code: &str, line: u32) -> Diagnostic {
        Diagnostic {
            range: Range::new(Pos::new(line, 4), Pos::new(line, 9)),
            severity: Severity::Warning,
            message: String::new(),
            source: Some(source.into()),
            code: Some(code.into()),
            unnecessary: false,
            deprecated: false,
            server: None,
        }
    }

    #[test]
    fn a_lint_can_be_suppressed_and_looked_up() {
        let text = "fn f() {\n    let a = 1;\n    g();\n}\n";
        let found = |items: &[Diagnostic], line: u32| {
            let at = Range::new(Pos::new(line, 0), Pos::new(line, 0));
            actions(&Syntax::new(), Path::new("/p/a.rs"), text, items, at, Some(2))
        };
        // The compiler's hint on the same place has the same lint.
        let items = [diagnostic("clippy", "let_unit", 1), diagnostic("clippy", "let_unit", 1)];
        let got = found(&items, 1);
        let titles: Vec<_> = got.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Suppress 'clippy::let_unit' for this statement",
                "Suppress 'clippy::let_unit' for function 'f'",
                "Suppress 'clippy::let_unit' for the whole file",
                "Open documentation of 'clippy::let_unit'",
            ]
        );
        let FileEdit::Edit { edits, version, .. } = &got[0].edit.as_ref().unwrap().files[0] else { panic!() };
        assert_eq!((edits[0].range.start, *version), (Pos::new(1, 4), Some(2)));
        assert_eq!(edits[0].new_text, "#[allow(clippy::let_unit)]\n    ");
        assert_eq!(opens(&got[3]), Some("https://rust-lang.github.io/rust-clippy/master/index.html#let_unit"));
        assert!(got[..3].iter().all(|a| opens(a).is_none()));
        assert!(found(&items, 2).is_empty(), "another line");

        let error = found(&[diagnostic("rustc", "E0308", 1)], 1);
        assert_eq!(error.len(), 1, "an error is no lint");
        assert_eq!(opens(&error[0]), Some("https://doc.rust-lang.org/error_codes/E0308.html"));
        assert_eq!(
            found(&[diagnostic("rustc", "dead_code", 1)], 1)[0].title,
            "Suppress 'dead_code' for this statement"
        );
        for (source, code) in
            [("rust-analyzer", "unresolved-import"), ("rust-analyzer", "inactive-code"), ("spelling", "typo")]
        {
            assert!(found(&[diagnostic(source, code, 1)], 1).is_empty(), "{code}");
        }
    }
}
