//! Requirements as the package managers write them inside strings, and where TOML manifests have them.

use super::scan::{At, Kind};
use super::{Paints, Role};
use crate::value::Span;

/// Whether a value says where a package is rather than which version of it: `git+https://…`, `../core`, `owner/name`.
fn is_source(text: &str) -> bool {
    let folder = text.starts_with(['.', '/', '~']) && !text.starts_with("~>") && text[1..].starts_with(['.', '/']);
    text.contains("://") || folder || text.starts_with("git@") || text.contains('/') && !text.contains([' ', '|'])
}

/// A range of versions: `^1.2`, `>=1,<2`, `1.x || 2`, `[1.0, 2.0)`, `1.0 - 2.0`.
pub(super) fn range(text: &str, base: usize, out: &mut Paints) {
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let len = |is: fn(char) -> bool| text[at..].find(|c| !is(c)).unwrap_or(text.len() - at);
        let (len, role) = match c {
            '^' | '~' | '<' | '>' | '=' | '!' | '|' => {
                (len(|c| matches!(c, '^' | '~' | '<' | '>' | '=' | '!' | '|')), Role::Range)
            }
            ',' | '(' | ')' | '[' | ']' => (1, Role::Separator),
            '-' if text[..at].ends_with(' ') => (1, Role::Range),
            c if c.is_whitespace() => {
                at += c.len_utf8();
                continue;
            }
            c if c.is_alphanumeric() || c == '*' => {
                (len(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '+' | '_' | '*' | '!')), Role::Version)
            }
            c => (c.len_utf8(), Role::Text),
        };
        out.push((base + at..base + at + len, role));
        at += len;
    }
}

/// What a dependency of npm, pnpm, Yarn or Bun is set to: a range, a tag, or another source.
pub(super) fn npm(text: &str, base: usize, out: &mut Paints) {
    const PROTOCOLS: &[&str] = &["workspace:", "catalog:", "npm:", "file:", "link:", "portal:", "patch:"];
    let Some(protocol) = PROTOCOLS.iter().find(|p| text.starts_with(**p)) else {
        return if is_source(text) {
            out.push((base..base + text.len(), Role::Source))
        } else {
            range(text, base, out)
        };
    };
    let (rest, at) = (&text[protocol.len()..], base + protocol.len());
    out.push((base..at, Role::Keyword));
    match *protocol {
        "npm:" => package(rest, at, out),
        "workspace:" if !is_source(rest) => range(rest, at, out),
        "catalog:" => out.push((at..at + rest.len(), Role::Text)),
        _ => out.push((at..at + rest.len(), Role::Source)),
    }
}

/// The length of the scope of an npm package: `@babel/` of `@babel/core`.
pub(super) fn scope(name: &str) -> usize {
    if name.starts_with('@') { name.find('/').map_or(0, |at| at + 1) } else { 0 }
}

/// The identifier of a Gradle plugin: `shadow` under `com.gradleup.`. Gradle's own ones have a name only.
pub(super) fn plugin(text: &str, base: usize, out: &mut Paints) {
    let group = text.rfind('.').map_or(0, |at| at + 1);
    out.push((base..base + group, Role::Group));
    out.push((base + group..base + text.len(), Role::Package));
}

/// `name@version`, also of a scope: `pnpm@9.1.0`, `@babel/core@^7`.
pub(super) fn package(text: &str, base: usize, out: &mut Paints) {
    let name = text.get(1..).and_then(|rest| rest.find('@')).map_or(text.len(), |at| at + 1);
    let scope = scope(text);
    out.push((base..base + scope, Role::Group));
    out.push((base + scope..base + name, Role::Package));
    if name < text.len() {
        out.push((base + name..base + name + 1, Role::Separator));
        range(&text[name + 1..], base + name + 1, out);
    }
}

/// `group:name:version`, with a classifier and an extension after it, or `group:name`. Whether it is one.
pub(super) fn coordinates(text: &str, base: usize, out: &mut Paints) -> bool {
    let named = |part: &&str| !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || "._-${}".contains(c));
    let parts: Vec<&str> = text.split(':').collect();
    if !(2..=4).contains(&parts.len()) || !parts[..2].iter().all(named) {
        return false;
    }
    let mut at = base;
    for (n, part) in parts.iter().enumerate() {
        if n > 0 {
            out.push((at..at + 1, Role::Joint));
            at += 1;
        }
        let end = at + part.len();
        // A template is coloured by the language of the script.
        let plain = part.find('$').map_or(end, |template| at + template);
        match n {
            0 => out.push((at..plain, Role::Group)),
            1 => out.push((at..plain, Role::Package)),
            2 => {
                let version = part.find('@').map_or(plain, |ext| plain.min(at + ext));
                range(&text[at - base..version - base], at, out);
                out.push((version..plain, Role::Text));
            }
            _ => out.push((at..plain, Role::Text)),
        }
        at = end;
    }
    true
}

fn word(text: &str) -> usize {
    text.find(|c: char| !c.is_alphanumeric() && !matches!(c, '.' | '-' | '_')).unwrap_or(text.len())
}

/// What is required of the environment: `python_version < "3.12" and extra == 'test'`.
fn marker(text: &str, base: usize, out: &mut Paints) {
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        let (len, role) = match c {
            '"' | '\'' => (rest[1..].find(c).map_or(rest.len(), |end| end + 2), Role::Text),
            '<' | '>' | '=' | '!' | '~' => {
                (rest.find(|c| !matches!(c, '<' | '>' | '=' | '!' | '~')).unwrap_or(rest.len()), Role::Range)
            }
            '(' | ')' => (1, Role::Separator),
            c if c.is_alphabetic() => {
                let len = word(rest);
                let joins = matches!(&rest[..len], "and" | "or" | "in" | "not");
                (len, if joins { Role::Distribution } else { Role::Marker })
            }
            c => {
                at += c.len_utf8();
                continue;
            }
        };
        out.push((base + at..base + at + len, role));
        at += len;
    }
}

/// A requirement by PEP 508: `uvicorn[standard]>=0.30,<1; python_version < "3.12"`.
pub(super) fn requirement(text: &str, base: usize, out: &mut Paints) {
    let mut at = text.len() - text.trim_start().len();
    let name = word(&text[at..]);
    out.push((base + at..base + at + name, Role::Distribution));
    at += name;
    let space = |at: usize| at + text[at..].len() - text[at..].trim_start().len();
    at = space(at);
    if text[at..].starts_with('[') {
        let end = text[at..].find(']').map_or(text.len(), |end| at + end);
        out.push((base + at..base + at + 1, Role::Separator));
        for (n, extra) in text[at + 1..end].split(',').enumerate() {
            let from = extra.as_ptr() as usize - text.as_ptr() as usize;
            if n > 0 {
                out.push((base + from - 1..base + from, Role::Separator));
            }
            let (from, extra) = (from + extra.len() - extra.trim_start().len(), extra.trim());
            out.push((base + from..base + from + extra.len(), Role::Extra));
        }
        let close = (end + 1).min(text.len());
        out.push((base + end..base + close, Role::Separator));
        at = space(close);
    }
    if text[at..].starts_with('@') {
        out.push((base + at..base + at + 1, Role::Range));
        at = space(at + 1);
        // A `;` belongs to the URL unless there is a space before it.
        let end = text[at..].find(" ;").map_or(text.len(), |end| at + end);
        out.push((base + at..base + end, Role::Source));
        at = space(end);
    } else {
        let end = text[at..].find(';').map_or(text.len(), |end| at + end);
        let from = out.len();
        range(&text[at..end], base + at, out);
        for (_, role) in out[from..].iter_mut().filter(|(_, role)| *role == Role::Version) {
            *role = Role::Release;
        }
        at = end;
    }
    if text[at..].starts_with(';') {
        out.push((base + at..base + at + 1, Role::Separator));
        marker(&text[at + 1..], base + at + 1, out);
    }
}

/// Where a value of Cargo's `[dependencies]` is, without the table: `["serde"]`, `["serde", "version"]`.
fn of_dependency(path: &[String]) -> Option<&[String]> {
    const TABLES: &[&str] = &["dependencies", "dev-dependencies", "build-dependencies"];
    let table = |n: usize| path.get(n).is_some_and(|key| TABLES.contains(&key.as_str()));
    let from = match path.first()?.as_str() {
        "workspace" | "patch" | "replace" if path[0] == "patch" || table(1) => 2,
        "target" if table(2) => 3,
        _ if table(0) => 1,
        _ => return None,
    };
    path.get(from..)
}

pub(super) fn cargo(text: &str, at: &At<'_>, out: &mut Paints) {
    let (value, start) = (&text[at.span.clone()], at.span.start);
    if let Some(rest) = of_dependency(at.path) {
        if at.kind != Kind::String {
            return;
        }
        match rest {
            [_] => range(value, start, out),
            [_, key] if key == "version" => range(value, start, out),
            [_, key] if key == "package" => out.push((at.span.clone(), Role::Package)),
            [_, key] if matches!(key.as_str(), "path" | "git") => out.push((at.span.clone(), Role::Source)),
            _ => {}
        }
        return;
    }
    if at.kind != Kind::String {
        return;
    }
    let version = [&["package", "version"][..], &["package", "rust-version"]];
    if version.iter().any(|way| at.is(way) || at.path.first().is_some_and(|k| k == "workspace") && ends(at, way)) {
        range(value, start, out);
    } else if at.is(&["workspace", "members", "[]"])
        || at.is(&["workspace", "exclude", "[]"])
        || at.is(&["workspace", "default-members", "[]"])
    {
        out.push((at.span.clone(), Role::Source));
    } else if at.is(&["features", "*", "[]"]) {
        // `dep:name`, `name/feature`, `name?/feature`, or a feature of this package.
        if let Some(name) = value.strip_prefix("dep:") {
            out.push((start..start + 4, Role::Keyword));
            out.push((start + 4..start + 4 + name.len(), Role::Package));
        } else if let Some(slash) = value.find('/') {
            let name = value[..slash].trim_end_matches('?').len();
            out.push((start..start + name, Role::Package));
            out.push((start + name..start + slash + 1, Role::Separator));
        }
    }
}

fn ends(at: &At<'_>, way: &[&str]) -> bool {
    at.path.len() == way.len() + 1 && at.path[1..].iter().zip(way).all(|(key, want)| key == want)
}

pub(super) fn pyproject(text: &str, at: &At<'_>, out: &mut Paints) {
    const REQUIREMENTS: &[&[&str]] = &[
        &["project", "dependencies", "[]"],
        &["project", "optional-dependencies", "*", "[]"],
        &["dependency-groups", "*", "[]"],
        &["build-system", "requires", "[]"],
        &["tool", "uv", "dev-dependencies", "[]"],
        &["tool", "uv", "constraint-dependencies", "[]"],
        &["tool", "uv", "override-dependencies", "[]"],
        &["tool", "pdm", "dev-dependencies", "*", "[]"],
        &["tool", "hatch", "envs", "*", "dependencies", "[]"],
        &["tool", "hatch", "envs", "*", "extra-dependencies", "[]"],
    ];
    const ENTRY_POINTS: &[&[&str]] = &[
        &["project", "scripts", "*"],
        &["project", "gui-scripts", "*"],
        &["project", "entry-points", "*", "*"],
        &["tool", "poetry", "scripts", "*"],
    ];
    const POETRY: &[&[&str]] = &[
        &["tool", "poetry", "dependencies"],
        &["tool", "poetry", "dev-dependencies"],
        &["tool", "poetry", "group", "*", "dependencies"],
    ];
    let (value, start) = (&text[at.span.clone()], at.span.start);
    let is = |ways: &[&[&str]]| ways.iter().any(|way| at.is(way));
    let mut rest = None;
    for way in POETRY.iter().filter(|way| at.within(way)) {
        rest = at.path.get(way.len()..);
    }
    if at.kind != Kind::String {
        return;
    }
    match rest {
        Some([_]) => return range(value, start, out),
        Some([_, key]) if key == "version" => return range(value, start, out),
        Some([_, key]) if matches!(key.as_str(), "path" | "git" | "url") => {
            return out.push((at.span.clone(), Role::Source));
        }
        _ => {}
    }
    if is(REQUIREMENTS) {
        requirement(value, start, out);
    } else if is(ENTRY_POINTS) {
        if let Some(colon) = value.find(':') {
            out.push((start + colon..start + colon + 1, Role::Separator));
            let name = value[colon + 1..].find([' ', '[']).map_or(value.len(), |end| colon + 1 + end);
            out.push((start + colon + 1..start + name, Role::Program));
        }
    } else if is(&[
        &["project", "version"],
        &["project", "requires-python"],
        &["tool", "poetry", "version"],
        &["tool", "uv", "required-version"],
        &["tool", "ruff", "required-version"],
        &["tool", "pytest", "ini_options", "minversion"],
        &["tool", "black", "required-version"],
        &["tool", "mypy", "python_version"],
    ]) {
        range(value, start, out);
    } else if at.within(&["tool", "uv", "sources", "*"]) && at.path.last().is_some_and(|k| k != "marker") {
        if at.path.last().is_some_and(|k| matches!(k.as_str(), "git" | "url" | "path")) {
            out.push((at.span.clone(), Role::Source));
        }
    } else if is(&[
        &["tool", "uv", "workspace", "members", "[]"],
        &["tool", "uv", "workspace", "exclude", "[]"],
        &["tool", "pytest", "ini_options", "testpaths", "[]"],
    ]) {
        out.push((at.span.clone(), Role::Source));
    }
}

/// Gradle's version catalog.
pub(super) fn catalog(text: &str, at: &At<'_>, out: &mut Paints) {
    if at.kind != Kind::String {
        return;
    }
    let (value, start) = (&text[at.span.clone()], at.span.start);
    let span = || -> Span { at.span.clone() };
    let [table, _, rest @ ..] = at.path else { return };
    let keys: Vec<&str> = rest.iter().map(String::as_str).collect();
    match (table.as_str(), &keys[..]) {
        ("versions", []) | ("versions", ["strictly" | "require" | "prefer" | "[]"]) => range(value, start, out),
        ("libraries" | "plugins", ["version"] | ["version", "strictly" | "require" | "prefer"]) => {
            range(value, start, out);
        }
        ("libraries", [] | ["module"]) => _ = coordinates(value, start, out),
        ("libraries", ["group"]) => out.push((span(), Role::Group)),
        ("libraries", ["name"]) => out.push((span(), Role::Package)),
        ("plugins", ["id"]) => plugin(value, start, out),
        ("plugins", []) => {
            let id = value.find(':').unwrap_or(value.len());
            plugin(&value[..id], start, out);
            if id < value.len() {
                out.push((start + id..start + id + 1, Role::Joint));
                range(&value[id + 1..], start + id + 1, out);
            }
        }
        _ => {}
    }
}
