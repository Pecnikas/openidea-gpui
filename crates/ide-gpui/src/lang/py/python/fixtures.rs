//! pytest fixtures: Go to Declaration on a fixture name (a test's or fixture's parameter, a `usefixtures` /
//! `getfixturevalue` string) opens the fixture pytest uses, completion offers the fixtures visible
//! there, and Find Usages / Rename on a fixture cover every place that gets it. The host resolves
//! them (conftest.py files, plugins, pytest's own fixtures); the language servers know none of it.

use ide_host::ops;
use std::path::Path;

/// Text before the caret that may be inside a parameter list or a `usefixtures` / `getfixturevalue` string.
static FIXTURE_SLOT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r#"\bdef\s+\w+\s*\([^)]*$|\b(?:usefixtures|getfixturevalue)\s*\([^)]*["']\w*$"#)
        .expect("a valid pattern")
});

/// Text before the caret that may be inside a string argument of a decorator (`@field_validator("`, or its alias).
static PYDANTIC_SLOT: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#"@\s*[\w.]+\s*\([^)]*["']\w*$"#).expect("a valid pattern"));

/// Whether a fixture name may go at the end of `before` (the text before the caret).
pub fn maybe_fixture_slot(before: &str) -> bool {
    let mut start = before.len().saturating_sub(2000);
    while !before.is_char_boundary(start) {
        start += 1;
    }
    FIXTURE_SLOT.is_match(&before[start..])
}

/// Whether a pydantic field name may go at the end of `before` (the text before the caret), or be under it.
pub fn maybe_pydantic_slot(before: &str) -> bool {
    let mut start = before.len().saturating_sub(2000);
    while !before.is_char_boundary(start) {
        start += 1;
    }
    PYDANTIC_SLOT.is_match(&before[start..])
}

/// A fixture's file as completion shows it: below `site-packages/` for installed ones, else project-relative.
pub fn fixture_where(path: &Path, root: Option<&Path>) -> String {
    let shown = path.to_string_lossy().replace('\\', "/");
    if let Some(at) = shown.rfind("/site-packages/") {
        return shown[at + "/site-packages/".len()..].to_owned();
    }
    root.and_then(|r| path.strip_prefix(r).ok()).unwrap_or(path).to_string_lossy().into_owned()
}

/// The fixtures visible at `pos` of the Python document `doc`, nearest first: each name and where it is defined.
pub async fn fixture_completions(
    host: &ide_host::Host,
    window: &str,
    doc: ide_core::DocId,
    pos: ide_core::Pos,
    pydantic: bool,
) -> Vec<(String, String)> {
    let root = host.project(window).ok().map(|p| p.root.clone());
    if !pydantic {
        let at = ops::nav::nav_pytest_fixtures(host, window, doc, pos).await.unwrap_or_default();
        let items = at.completions.unwrap_or_default().into_iter();
        return items.map(|i| (i.name, fixture_where(&i.path, root.as_deref()))).collect();
    }
    // The fields of a pydantic model, in the strings of its `field_validator`s.
    let at = ops::nav::nav_pydantic_fields(host, window, doc, pos).await.unwrap_or_default();
    let items = at.completions.unwrap_or_default().into_iter();
    items.map(|i| (i.name, format!("{} ({})", i.class, fixture_where(&i.path, root.as_deref())))).collect()
}

/// The fixture pytest uses for the name at `pos`: the name's range and the fixture's definition. In the string of a
/// pydantic `field_validator` (`pydantic`): the field's declaration, else the server's answer.
pub async fn fixture_definition(
    host: &ide_host::Host,
    window: &str,
    doc: ide_core::DocId,
    pos: ide_core::Pos,
    pydantic: bool,
) -> Option<(ide_core::Range, ide_core::Location)> {
    if pydantic {
        let reference = ops::nav::nav_pydantic_fields(host, window, doc, pos).await.ok()?.reference?;
        if let Some(found) = reference.definition {
            return Some((reference.range, found));
        }
        let served = ops::lsp::lsp_goto(host, window, doc, pos, ide_lsp::types::GotoKind::Definition).await;
        return Some((reference.range, served.ok()?.into_iter().next()?));
    }
    let reference = ops::nav::nav_pytest_fixtures(host, window, doc, pos).await.ok()?.reference?;
    Some((reference.range, reference.definition?))
}

/// The usages of the symbol at `pos` of a Python document: every place that gets the pytest
/// fixture named there (its definition first when `include_declaration`), else the language
/// server's references.
pub async fn references(
    host: &ide_host::Host,
    window: &str,
    id: ide_core::RequestId,
    doc: ide_core::DocId,
    pos: ide_core::Pos,
    include_declaration: bool,
    partial: impl Fn(ide_lsp::types::References) + Send + Sync + 'static,
) -> ide_core::IdeResult<ide_lsp::types::References> {
    match ops::nav::nav_pytest_fixture_usages(host, window, doc, pos, id).await {
        Ok(Some(found)) => {
            let declaration = include_declaration.then_some(found.definition);
            let locations = declaration.into_iter().chain(found.usages).collect();
            return Ok(ide_lsp::types::References { locations, ..Default::default() });
        }
        Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => return Err(e),
        _ => {}
    }
    crate::code::hints::references_so_far(host, window, id, doc, pos, include_declaration, partial).await
}

const KEYWORDS: [&str; 35] = [
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del",
    "elif", "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "nonlocal",
    "not", "or", "pass", "raise", "return", "try", "while", "with", "yield",
];

/// A name a fixture may be renamed to: an identifier, not a keyword.
pub fn valid_fixture_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !KEYWORDS.contains(&name)
}

/// `own` with the text edits of `other` added, one file edit per path: the fixture rename and the
/// language server's rename of the same function both rename the definition, once.
pub fn merge_edits(mut own: ide_core::WorkspaceEdit, other: ide_core::WorkspaceEdit) -> ide_core::WorkspaceEdit {
    use ide_core::FileEdit;
    for file in other.files {
        let FileEdit::Edit { path, edits, version } = file else { continue };
        let mine = own.files.iter_mut().find_map(|f| match f {
            FileEdit::Edit { path: p, edits, .. } if *p == path => Some(edits),
            _ => None,
        });
        match mine {
            Some(mine) => {
                for e in edits {
                    if !mine.iter().any(|m| m.range == e.range) {
                        mine.push(e);
                    }
                }
            }
            None => own.files.push(FileEdit::Edit { path, edits, version }),
        }
    }
    own.preconditions.extend(other.preconditions);
    own
}

/// What renaming at a place that names a pytest fixture comes to.
pub enum FixtureRename {
    /// The edit to apply, and a note when the function's Python references were left alone.
    Edit(ide_core::WorkspaceEdit, Option<String>),
    /// Why the fixture is not renamed.
    Refused(String),
}

/// The fixture named at `pos` (its definition, a place asking for it, or a read of such a
/// parameter), and whether it may be renamed: `Err` with the reason when not.
pub async fn fixture_rename_target(
    host: &ide_host::Host,
    window: &str,
    doc: ide_core::DocId,
    pos: ide_core::Pos,
) -> Option<Result<ide_core::Range, String>> {
    let target = ops::nav::nav_pytest_fixture_target(host, window, doc, pos).await.ok()??;
    Some(if target.in_project { Ok(target.range) } else { Err("The fixture is defined outside the project".into()) })
}

/// Rename of the fixture at `pos` to `name`: its definition, every place that gets it and the
/// reads of those parameters, plus the language server's rename of the fixture's function when
/// it is named by it. `None` when `pos` names no fixture.
pub async fn rename_fixture(
    host: &ide_host::Host,
    window: &str,
    request: ide_core::RequestId,
    doc: ide_core::DocId,
    pos: ide_core::Pos,
    name: String,
) -> ide_core::IdeResult<Option<FixtureRename>> {
    let Ok(Some(target)) = ops::nav::nav_pytest_fixture_target(host, window, doc, pos).await else { return Ok(None) };
    if !target.in_project {
        return Ok(Some(FixtureRename::Refused("The fixture is defined outside the project".into())));
    }
    if !valid_fixture_name(&name) {
        return Ok(Some(FixtureRename::Refused(format!("'{name}' is not a valid fixture name"))));
    }
    let renamed = ops::nav::nav_pytest_fixture_rename(host, window, doc, pos, name.clone(), request).await?;
    if let Some(clash) = renamed.clash {
        let file = clash.path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        let line = clash.range.start.line + 1;
        return Ok(Some(FixtureRename::Refused(format!("'{name}' is already used in {file}:{line}"))));
    }
    if !target.function_name {
        return Ok(Some(FixtureRename::Edit(renamed.edit, None)));
    }
    // Python code may import or call the fixture's function: the server renames those.
    let at = target.definition;
    let server = async {
        let opened = ops::doc::doc_open(host, window, at.path.to_path_buf()).await?;
        let server =
            ops::lsp::lsp_rename(host, window, ide_core::RequestId::next(), opened.id, at.range.start, name).await;
        ops::doc::doc_close(host, window, opened.id).await.ok();
        server
    };
    Ok(Some(match server.await {
        Ok(server) => FixtureRename::Edit(merge_edits(renamed.edit, server.edit), None),
        Err(_) => FixtureRename::Edit(
            renamed.edit,
            Some(format!(
                "Python references to the function '{}' were not renamed: no language server answered",
                target.name
            )),
        ),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use std::path::PathBuf;
    use std::time::Duration;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelling_find_usages_cancels_its_fixture_scan() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap().join("proj");
        std::fs::create_dir_all(root.join("tests")).unwrap();
        let conftest = "import pytest\n\n\n@pytest.fixture\ndef tasks():\n    return []\n";
        std::fs::write(root.join("tests/conftest.py"), conftest).unwrap();
        std::fs::write(root.join("tests/test_a.py"), "def test_a(tasks):\n    assert tasks == []\n").unwrap();
        let host = std::sync::Arc::new(ide_host::Host::new(ide_host::HostConfig {
            config_dir: dir.path().join("config"),
            data_dir: dir.path().join("data"),
            local_data_dir: dir.path().join("data"),
            languages: std::sync::Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
            syntax: Default::default(),
            sink_for: Box::new(|_| std::sync::Arc::new(ide_core::NullSink)),
            owner: |w| w,
            runtime: tokio::runtime::Handle::current(),
            project_environment: false,
        }));
        host.trust.decide(&root, true, false).unwrap();
        ops::project::open(&host, "w", &root).await.unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !ops::nav::index_status(&host, "w").is_ok_and(|s| !s.indexing && s.files > 0) {
            assert!(std::time::Instant::now() < deadline, "indexing timed out");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let doc = ops::doc::doc_open(&host, "w", root.join("tests/conftest.py")).await.unwrap().id;
        let at = ide_core::Pos { line: 4, col: 4 };
        let found = references(&host, "w", ide_core::RequestId::next(), doc, at, true, |_| ()).await.unwrap();
        assert_eq!(found.locations.len(), 2, "the definition and test_a's parameter");
        let id = ide_core::RequestId::next();
        host.cancel_request(id);
        let cancelled = references(&host, "w", id, doc, at, true, |_| ()).await;
        assert!(cancelled.is_err_and(|e| e.kind == ide_core::error::ErrorKind::Cancelled), "the scan stops");
    }

    #[test]
    fn fixture_slots_names_and_places() {
        assert!(maybe_fixture_slot("@x\ndef test_a(tmp, "));
        assert!(maybe_fixture_slot("request.getfixturevalue(\"ta"));
        assert!(maybe_fixture_slot("@pytest.mark.usefixtures(\"a\", '"));
        assert!(!maybe_fixture_slot("def test_a(tmp):\n    x = ("));
        assert!(!maybe_fixture_slot("print(\"ta"));
        assert_eq!(
            fixture_where(Path::new("/p/.venv/lib/python3.13/site-packages/_pytest/tmpdir.py"), None),
            "_pytest/tmpdir.py"
        );
        assert_eq!(fixture_where(Path::new("/p/tests/conftest.py"), Some(Path::new("/p"))), "tests/conftest.py");
        assert!(valid_fixture_name("task_list") && valid_fixture_name("_x1"));
        assert!(
            !valid_fixture_name("1x")
                && !valid_fixture_name("lambda")
                && !valid_fixture_name("a-b")
                && !valid_fixture_name("")
        );
    }

    #[test]
    fn the_server_rename_adds_only_the_edits_the_fixture_rename_lacks() {
        use ide_core::{FileEdit, Pos, Range, TextEdit, WorkspaceEdit};
        let edit =
            |line: u32| TextEdit { range: Range::new(Pos::new(line, 4), Pos::new(line, 9)), new_text: "b".into() };
        let file = |path: &str, lines: &[u32]| FileEdit::Edit {
            path: PathBuf::from(path).into(),
            edits: lines.iter().map(|l| edit(*l)).collect(),
            version: None,
        };
        let own = WorkspaceEdit { files: vec![file("/p/conftest.py", &[6, 11])], preconditions: Vec::new() };
        let server = WorkspaceEdit {
            files: vec![file("/p/conftest.py", &[6]), file("/p/helpers.py", &[2])],
            preconditions: Vec::new(),
        };
        let merged = merge_edits(own, server);
        assert_eq!(merged.files, vec![file("/p/conftest.py", &[6, 11]), file("/p/helpers.py", &[2])]);
    }
}
