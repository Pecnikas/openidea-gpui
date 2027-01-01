//! Add Fixture Types: a test's parameters get the types of the fixtures pytest passes, which no language server knows, so
//! that it completes and checks their use. A type is written only where its name can be imported.

use crate::Project;
use crate::ops::pytest_fixtures::{import_search, layers_of};
use ide_core::{LanguageId, Pos};
use ide_language::{PytestFixtureUseKind, PytestModule, Syntax, python_imports, resolve_fixture};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct FixtureTypes {
    pub function: String,
    /// Insertions into the asked text by their byte offset, in order.
    pub edits: Vec<(u32, String)>,
    /// Where the caret is after them.
    pub caret: u32,
}

const BUILTINS: &[&str] = &[
    "None",
    "bool",
    "bytearray",
    "bytes",
    "complex",
    "dict",
    "float",
    "frozenset",
    "int",
    "list",
    "object",
    "set",
    "str",
    "tuple",
    "type",
];

/// The byte offset of a position, whose column counts UTF-16 units.
fn offset(text: &str, pos: Pos) -> usize {
    let start = text.split_inclusive('\n').take(pos.line as usize).map(str::len).sum::<usize>();
    let mut left = pos.col;
    let line = text[start..].chars().take_while(|c| *c != '\n').take_while(|c| {
        let more = left > 0;
        left = left.saturating_sub(c.len_utf16() as u32);
        more
    });
    start + line.map(char::len_utf8).sum::<usize>()
}

pub(crate) fn fixture_types(
    project: &Project,
    syntax: &Syntax,
    path: &Path,
    text: &str,
    at: usize,
) -> Option<FixtureTypes> {
    // Cheap: this is asked wherever Alt+Enter is pressed.
    let line = text.get(..at)?.rfind('\n').map_or(0, |n| n + 1);
    let near = &text[text[..line].char_indices().rev().nth(2000).map_or(0, |(i, _)| i)..];
    if !near.contains("def ") || !(near.contains("test") || near.contains("fixture")) {
        return None;
    }
    let own = Arc::new(syntax.pytest_module(&LanguageId::new("python"), text));
    // The parameters whose function's header the caret is in.
    let (open, close) = own.slots.iter().find_map(|s| {
        let (open, close) = (offset(text, s.range.start), offset(text, s.range.end));
        let header = text[..open].rfind('\n').map_or(0, |n| n + 1);
        (text[open..].starts_with('(') && header <= at && at <= close).then_some((open, close))
    })?;
    let function = text[..open].rsplit(|c: char| !(c.is_alphanumeric() || c == '_')).find(|w| !w.is_empty())?;
    let layers = layers_of(project, syntax, path, own.clone());
    let modules: Vec<&PytestModule> = layers.iter().map(|(_, m)| m.as_ref()).collect();
    let search = import_search(project);
    let bound = python_imports(text);
    let mut edits: Vec<(usize, String)> = Vec::new();
    let mut names: Vec<(String, String)> = Vec::new();
    for u in own.uses.iter().filter(|u| u.kind == PytestFixtureUseKind::Parameter) {
        let end = offset(text, u.range.end);
        if end <= open || end > close || text[end..].trim_start().starts_with(':') {
            continue;
        }
        let same = u.in_fixture.as_deref() == Some(&u.name);
        let found = resolve_fixture(&modules, &u.name, u.class.as_deref(), same);
        let typed = match found {
            None if u.name == "request" => {
                Some(("FixtureRequest".to_owned(), vec![imported("pytest", "FixtureRequest")]))
            }
            None => None,
            Some((l, f)) => modules[l].fixtures[f].gives.as_deref().and_then(|t| {
                // The fixture's own names mean the same in its file.
                if layers[l].0 == path { Some((t.to_owned(), Vec::new())) } else { written(t, &layers[l].0, &search) }
            }),
        };
        let Some((mut kind, needed)) = typed else { continue };
        // A name the file has for something else.
        let other = |(name, module): &(String, String)| {
            bound.iter().any(|(own, what)| own == name && *what != format!("{module}.{name}"))
        };
        if needed.iter().any(other) {
            continue;
        }
        let pytest = bound.iter().any(|(own, what)| own == "pytest" && what == "pytest");
        for (name, module) in needed {
            if module == "pytest" && pytest {
                kind = replace_word(&kind, &name, &format!("pytest.{name}"));
            } else if !names.contains(&(name.clone(), module.clone())) {
                names.push((name, module));
            }
        }
        edits.push((end, format!(": {kind}")));
    }
    if edits.is_empty() {
        return None;
    }
    let first = edits[0].0;
    let imports = syntax.python_imports_for(text, first, &names);
    for (edit, (name, module)) in imports.into_iter().zip(&names) {
        match edit {
            Some((at, text)) => match edits.iter_mut().find(|(other, _)| *other == at) {
                Some((_, earlier)) => earlier.push_str(&text),
                None => edits.push((at, text)),
            },
            // Bound already: by this very import, or by a class or a variable of the name.
            None if bound.iter().any(|(own, what)| own == name && *what == format!("{module}.{name}")) => {}
            None => return None,
        }
    }
    edits.sort_by_key(|(at, _)| *at);
    let before: usize = edits.iter().filter(|(e, _)| *e <= at).map(|(_, t)| t.len()).sum();
    Some(FixtureTypes {
        function: function.to_owned(),
        edits: edits.into_iter().map(|(at, text)| (at as u32, text)).collect(),
        caret: (at + before) as u32,
    })
}

fn imported(module: &str, name: &str) -> (String, String) {
    (name.to_owned(), module.to_owned())
}

/// `kind` with each name of it as an import binds it (`django.test.Client` is `Client`), and those imports; `None` when
/// one of them can't be imported.
fn written(kind: &str, file: &Path, search: &[PathBuf]) -> Option<(String, Vec<(String, String)>)> {
    let text = std::fs::read_to_string(file).ok()?;
    let known = python_imports(&text);
    let (mut out, mut names) = (String::new(), Vec::new());
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.');
    let mut rest = kind;
    while !rest.is_empty() {
        let end = rest.find(|c| !word(c)).unwrap_or(rest.len());
        if end == 0 {
            let c = rest.chars().next()?;
            // Strings and numbers (`Literal["a"]`) are not followed.
            if !matches!(c, '[' | ']' | ',' | ' ' | '|') {
                return None;
            }
            out.push(c);
            rest = &rest[c.len_utf8()..];
            continue;
        }
        let (name, after) = rest.split_at(end);
        rest = after;
        if BUILTINS.contains(&name) || name == "..." {
            out.push_str(name);
            continue;
        }
        let (module, own) = place(name, &text, &known, file, search)?;
        out.push_str(&own);
        names.push((own, module));
    }
    Some((out, names))
}

/// The module to import a name of `file` from, and its name there.
fn place(
    name: &str,
    text: &str,
    known: &[(String, String)],
    file: &Path,
    search: &[PathBuf],
) -> Option<(String, String)> {
    let (head, tail) = name.split_once('.').map_or((name, None), |(head, tail)| (head, Some(tail)));
    let whole = match known.iter().rev().find(|(own, _)| own == head) {
        Some((_, what)) => tail.map_or_else(|| what.clone(), |tail| format!("{what}.{tail}")),
        None if tail.is_none() && text.lines().any(|l| is_class(l, name)) => {
            format!("{}.{name}", module_of(file, search)?)
        }
        None => return None,
    };
    let (module, own) = whole.rsplit_once('.')?;
    let top = module.split('.').next().unwrap_or_default();
    // A relative import, and what a conftest defines: no test can import either.
    if top.is_empty() || module.rsplit('.').next() == Some("conftest") {
        return None;
    }
    let public = if top == "_pytest" { "pytest" } else { top };
    if public == module {
        return Some((module.to_owned(), own.to_owned()));
    }
    // The name a package hands on is the one to use: `pytest_mock.MockerFixture`.
    let init = search.iter().map(|dir| dir.join(public).join("__init__.py")).find(|p| p.is_file());
    let handed = init
        .and_then(|p| std::fs::read_to_string(p).ok())
        .is_some_and(|text| python_imports(&text).iter().any(|(name, _)| name == own));
    match (handed, top == "_pytest") {
        (true, _) => Some((public.to_owned(), own.to_owned())),
        (false, true) => None,
        (false, false) => Some((module.to_owned(), own.to_owned())),
    }
}

fn is_class(line: &str, name: &str) -> bool {
    let rest = line.strip_prefix("class ").and_then(|rest| rest.trim_start().strip_prefix(name));
    rest.is_some_and(|rest| rest.trim_start().starts_with(['(', ':', '[']))
}

/// The dotted module of a file below one of the folders imports are found in.
fn module_of(file: &Path, search: &[PathBuf]) -> Option<String> {
    let below = search.iter().filter_map(|dir| file.strip_prefix(dir).ok());
    let below = below.min_by_key(|rel| rel.components().count())?.with_extension("");
    let parts: Option<Vec<&str>> = below.iter().map(|p| p.to_str()).collect();
    let mut parts = parts?;
    if parts.last() == Some(&"__init__") {
        parts.pop();
    }
    (!parts.is_empty()).then(|| parts.join("."))
}

fn replace_word(text: &str, word: &str, with: &str) -> String {
    let pattern = regex_lite::Regex::new(&format!(r"\b{}\b", regex_lite::escape(word))).expect("a valid name");
    pattern.replace_all(text, with).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::pytest_fixtures::tests::{test_host, write_file};

    fn apply(text: &str, types: &FixtureTypes) -> String {
        let mut out = text.to_owned();
        for (at, insert) in types.edits.iter().rev() {
            out.insert_str(*at as usize, insert);
        }
        out
    }

    #[test]
    fn a_name_is_imported_from_where_it_is_public() {
        let tmp = tempfile::tempdir().unwrap();
        let site = tmp.path().join("site-packages");
        write_file(
            &site.join("pytest/__init__.py"),
            "from _pytest.monkeypatch import MonkeyPatch\nfrom _pytest.capture import CaptureFixture\n",
        );
        write_file(&site.join("_pytest/monkeypatch.py"), "class MonkeyPatch:\n    pass\nclass Hidden: ...\n");
        write_file(&site.join("pytest_mock/__init__.py"), "from pytest_mock.plugin import MockerFixture\n");
        write_file(&site.join("pytest_mock/plugin.py"), "class MockerFixture(Base): ...\n");
        write_file(
            &site.join("pytest_django/fixtures.py"),
            "from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    import django\nfrom .own import Own\n",
        );
        let search = [site.clone()];
        let of = |kind: &str, file: &str| {
            written(kind, &site.join(file), &search).map(|(t, names)| {
                format!("{t} <- {}", names.iter().map(|(n, m)| format!("{m}:{n}")).collect::<Vec<_>>().join(" "))
            })
        };
        let said = |t: &str| Some(t.to_owned());
        assert_eq!(of("MonkeyPatch", "_pytest/monkeypatch.py"), said("MonkeyPatch <- pytest:MonkeyPatch"));
        assert_eq!(of("Hidden", "_pytest/monkeypatch.py"), None);
        assert_eq!(of("MockerFixture", "pytest_mock/plugin.py"), said("MockerFixture <- pytest_mock:MockerFixture"));
        assert_eq!(
            of("dict[str, django.test.Client | None]", "pytest_django/fixtures.py"),
            said("dict[str, Client | None] <- django.test:Client")
        );
        assert_eq!(of("Own", "pytest_django/fixtures.py"), None);
        assert_eq!(of("Literal['a']", "pytest_django/fixtures.py"), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_test_gets_the_types_of_its_fixtures_and_their_imports() {
        let temp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(temp.path()).unwrap();
        let (host, project) = test_host(&base);
        let root = project.root.clone();
        write_file(
            &root.join("conftest.py"),
            "from fastapi.testclient import TestClient\r\nimport pytest\r\n\r\nclass Own: ...\r\n\r\n@pytest.fixture\r\ndef client():\r\n    with TestClient(app) as c:\r\n        yield c\r\n\r\n@pytest.fixture\r\ndef own():\r\n    return Own()\r\n\r\n@pytest.fixture\r\ndef число():\r\n    return 7\r\n",
        );
        let syntax = host.syntax();
        let path = root.join("test_api.py");
        let text =
            "import pytest\n\n\ndef test_имя(client, own, число, typed: int, request, missing):\n    client.get('/')\n";
        let at = text.find("имя").unwrap();
        let types = fixture_types(&project, &syntax, &path, text, at).expect("types");
        assert_eq!(types.function, "test_имя");
        let typed = apply(text, &types);
        assert!(
            typed.contains(
                "def test_имя(client: TestClient, own, число: int, typed: int, request: pytest.FixtureRequest, missing):"
            ),
            "{typed}"
        );
        assert!(typed.contains("from fastapi.testclient import TestClient\n"), "{typed}");
        assert!(typed[types.caret as usize..].starts_with("имя("), "the caret stays on its word");
        assert_eq!(fixture_types(&project, &syntax, &path, &typed, typed.find("имя").unwrap()), None);
        assert_eq!(fixture_types(&project, &syntax, &path, text, text.find("client.get").unwrap()), None);
        // The name stands for something else here.
        let taken = "from mine import TestClient\n\ndef test_a(client): ...\n";
        assert_eq!(fixture_types(&project, &syntax, &path, taken, taken.find("test_a").unwrap()), None);
        crate::ops::project::close_project(&host, "main");
    }
}
