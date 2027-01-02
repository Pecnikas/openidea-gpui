//! Context actions on what rustc and Clippy report: an `#[allow(…)]` for the lint on the statement, the item or the
//! file, its level in `Cargo.toml` or an option of `clippy.toml`, and the page that explains a Clippy lint or a
//! compiler error.

use crate::code::lsp::{offset_of, pos_at};
use ide_core::{Diagnostic, FileEdit, Range, TextEdit, WorkspaceEdit};
use ide_language::Syntax;
use ide_lsp::types::CodeAction;
use ide_sdk::cargo_lints;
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

/// An action that does not ask a server.
fn action(title: String, d: &Diagnostic) -> CodeAction {
    CodeAction {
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
    }
}

fn on_lines(d: &Diagnostic, range: Range) -> bool {
    d.range.start.line <= range.end.line && d.range.end.line >= range.start.line
}

/// The one change that makes `new` of `old`.
fn change(old: &str, new: &str) -> TextEdit {
    let start = old.char_indices().zip(new.chars()).find(|((_, a), b)| a != b).map(|((at, _), _)| at);
    let start = start.unwrap_or(old.len().min(new.len()));
    let (rest, added) = (&old[start..], &new[start..]);
    let same: usize =
        rest.chars().rev().zip(added.chars().rev()).take_while(|(a, b)| a == b).map(|(c, _)| c.len_utf8()).sum();
    let rope = gpui_kit::component::input::Rope::from_str(old);
    TextEdit {
        range: Range::new(pos_at(&rope, start), pos_at(&rope, old.len() - same)),
        new_text: added[..added.len() - same].to_owned(),
    }
}

/// The actions that set the level of a lint in the manifest of the file's package or its workspace, and those that
/// change `clippy.toml` for it. `read` gives the text of a file, an unsaved one too.
pub fn levels(
    path: &Path,
    text: &str,
    items: &[Diagnostic],
    range: Range,
    read: &dyn Fn(&Path) -> Option<String>,
) -> Vec<CodeAction> {
    let Some(manifest) = cargo_lints::lint_manifest(path, read) else { return Vec::new() };
    let Some(old) = read(&manifest.path) else { return Vec::new() };
    let rope = gpui_kit::component::input::Rope::from_str(text);
    let edit = |files: Vec<FileEdit>| Some(WorkspaceEdit { files, preconditions: Vec::new() });
    let of = |path: &Path, old: &str, new: &str| FileEdit::Edit {
        path: path.to_path_buf().into(),
        edits: vec![change(old, new)],
        version: None,
    };
    let owner = match &manifest.package {
        Some(name) => format!("package '{name}'"),
        None => "the workspace".to_owned(),
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut found = Vec::new();
    for d in items.iter().filter(|d| on_lines(d, range)) {
        let Some(lint) = lint(d).filter(|l| seen.insert(l.clone())) else { continue };
        let now = cargo_lints::lint_level(&old, manifest.workspace, &lint);
        for level in ["allow", "warn", "deny"] {
            // Without a level of its own, a lint that is reported warns.
            if level == now.as_deref().unwrap_or("warn") {
                continue;
            }
            let Some(new) = cargo_lints::with_lint_level(&old, manifest.workspace, &lint, level) else { continue };
            let mut a = action(format!("Set '{lint}' to '{level}' in Cargo.toml for {owner}"), d);
            a.edit = edit(vec![of(&manifest.path, &old, &new)]);
            found.push(a);
        }
        let Some((option, value)) = cargo_lints::clippy_option(&lint, &d.message) else { continue };
        let before = &text[..offset_of(&rope, d.range.start)];
        if option.ends_with("-in-tests") && !["#[cfg(test)]", "#[test]", "::test]"].iter().any(|t| before.contains(t)) {
            continue;
        }
        // The package's folder; that of the workspace's manifest would miss a configuration of the package.
        let dir = path.ancestors().skip(1).find(|dir| read(&dir.join("Cargo.toml")).is_some());
        let Some(dir) = dir else { continue };
        let (files, file) = match cargo_lints::clippy_config(dir, read) {
            Some((file, old)) => match cargo_lints::with_clippy_option(&old, option, &value) {
                Some(new) => (vec![of(&file, &old, &new)], file),
                None => continue,
            },
            None => {
                let file = cargo_lints::new_clippy_config(dir, read);
                let Some(new) = cargo_lints::with_clippy_option("", option, &value) else { continue };
                let create = FileEdit::Create { path: file.clone().into(), overwrite: false };
                (vec![create, of(&file, "", &new)], file)
            }
        };
        let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut a = action(format!("Set '{option}' to {value} in {name}"), d);
        a.edit = edit(files);
        found.push(a);
    }
    found
}

/// [`levels`] for a menu of `window`, each refused once a file it changes holds something else than it was made for.
pub async fn guarded_levels(
    host: &ide_host::Host,
    window: &str,
    path: &Path,
    text: &str,
    items: &[Diagnostic],
    range: Range,
) -> Vec<CodeAction> {
    let now = || levels(path, text, items, range, &|path| crate::backend::text_of(host, window, path).ok());
    let edits = now().into_iter().filter_map(|a| a.edit);
    let guarded = edits.map(|edit| ide_host::ops::lsp::prepare_workspace_edit(host, window, edit));
    let guarded: Vec<WorkspaceEdit> = futures::future::join_all(guarded).await.into_iter().flatten().collect();
    if guarded.is_empty() {
        return Vec::new();
    }
    // A file may have changed between its text and its guard. The same edit made of what is there behind the guard fits.
    let mut found = now();
    found.retain_mut(|a| {
        let edit = guarded.iter().find(|g| a.edit.as_ref().is_some_and(|edit| edit.files == g.files));
        a.edit = edit.cloned();
        a.edit.is_some()
    });
    found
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
    for d in items.iter().filter(|d| on_lines(d, range)) {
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
    fn the_level_of_a_lint_is_set_in_the_manifest_or_clippys_configuration() {
        let manifest = "[package]\nname = \"app\" # mine\n\n[lints.clippy]\ntodo = \"deny\"\n";
        let config = std::cell::RefCell::new(None::<String>);
        // As paths: joined on Windows, their text has another separator.
        let read = |path: &Path| match path {
            path if path == Path::new("/p/Cargo.toml") => Some(manifest.to_owned()),
            path if path == Path::new("/p/clippy.toml") => config.borrow().clone(),
            _ => None,
        };
        let text = "fn f() {\n    let a = 1;\n}\n#[test]\nfn g() {\n    h();\n}\n";
        let found = |d: Diagnostic, line: u32| {
            let at = Range::new(Pos::new(line, 0), Pos::new(line, 0));
            levels(Path::new("/p/src/a.rs"), text, &[d], at, &read)
        };
        let titles = |found: &[CodeAction]| found.iter().map(|a| a.title.clone()).collect::<Vec<_>>();
        let got = found(diagnostic("clippy", "len_zero", 1), 1);
        assert_eq!(
            titles(&got),
            [
                "Set 'clippy::len_zero' to 'allow' in Cargo.toml for package 'app'",
                "Set 'clippy::len_zero' to 'deny' in Cargo.toml for package 'app'",
            ]
        );
        let FileEdit::Edit { path, edits, .. } = &got[0].edit.as_ref().unwrap().files[0] else { panic!() };
        assert_eq!(path.0, Path::new("/p/Cargo.toml"));
        assert_eq!((edits[0].range.start, edits[0].new_text.as_str()), (Pos::new(5, 0), "len_zero = \"allow\"\n"));
        // A level that is there is changed in place.
        let got = found(diagnostic("clippy", "todo", 1), 1);
        assert!(got[1].title.starts_with("Set 'clippy::todo' to 'warn'"), "{}", got[1].title);
        let FileEdit::Edit { edits, .. } = &got[1].edit.as_ref().unwrap().files[0] else { panic!() };
        assert_eq!(edits[0].range, Range::new(Pos::new(4, 8), Pos::new(4, 12)));

        let many = Diagnostic {
            message: "this function has too many arguments (9/7)".into(),
            ..diagnostic("clippy", "too_many_arguments", 1)
        };
        let got = found(many.clone(), 1);
        assert_eq!(got[2].title, "Set 'too-many-arguments-threshold' to 9 in clippy.toml");
        assert!(matches!(&got[2].edit.as_ref().unwrap().files[..], [FileEdit::Create { .. }, FileEdit::Edit { .. }]));
        *config.borrow_mut() = Some("too-many-arguments-threshold = 8\n".into());
        let got = found(many, 1);
        let FileEdit::Edit { edits, .. } = &got[2].edit.as_ref().unwrap().files[0] else { panic!() };
        assert_eq!((edits[0].range.start, edits[0].new_text.as_str()), (Pos::new(0, 31), "9"));
        // Tests are left out of a lint only where the test is.
        assert_eq!(found(diagnostic("clippy", "unwrap_used", 1), 1).len(), 2);
        let got = found(diagnostic("clippy", "unwrap_used", 5), 5);
        assert_eq!(got[2].title, "Set 'allow-unwrap-in-tests' to true in clippy.toml");
        assert!(found(diagnostic("rustc", "E0308", 1), 1).is_empty(), "an error has no level");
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
