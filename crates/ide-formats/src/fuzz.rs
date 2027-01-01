//! What the fuzz targets in `fuzz/` run, one function for each; the test replays their saved inputs.

use crate::{Context, File, Format, Span};
use std::path::Path;

/// How many places of a text are asked for completion, hover and the like.
const PLACES: usize = 4;
/// A longer text is asked at its start and its end only: the answers read all of it each time.
const LONG: usize = 1024;

/// Asks all the editor asks about a file: each place in an answer lies in the text, between characters.
fn ask(format: Format, name: &str, text: &str) {
    let file = File { format, path: Path::new(name), text };
    let context = &Context::NONE;
    let inside = |span: &Span, what: &str| assert!(text.get(span.clone()).is_some(), "{what} at {span:?}");
    for problem in crate::check(file, context).into_iter().chain(crate::advice(file)) {
        inside(&problem.span, "a problem");
    }
    for fix in crate::fixes(file, context) {
        inside(&fix.span, "a fix");
    }
    for names in crate::names(file) {
        names.places().into_iter().for_each(|span| inside(&span, "a name"));
    }
    crate::outline(format, text);
    crate::format(format, text, "  ", None);
    let places = if text.len() > LONG { 1 } else { PLACES };
    let step = (text.len() / places).max(1);
    for (offset, _) in text.char_indices().step_by(step).chain([(text.len(), ' ')]) {
        for item in crate::complete(file, offset, context) {
            inside(&item.replace, "a completion");
        }
        if let Some((span, _)) = crate::hover(file, offset, context) {
            inside(&span, "a hover");
        }
        crate::definition(file, offset, context);
        crate::references(file, offset, context, true);
        if let Some(span) = crate::renamable(file, offset, context) {
            inside(&span, "a name to change");
        }
    }
}

/// The first byte picks one of the files that are read differently.
fn pick<'a>(data: &[u8], files: &[(&str, &'a str)], text: &mut String) -> Option<(Format, &'a str)> {
    let (first, rest) = data.split_first()?;
    let (language, name) = files[usize::from(*first) % files.len()];
    text.push_str(&String::from_utf8_lossy(rest));
    Some((Format::of(language, Path::new(name))?, name))
}

fn run(data: &[u8], files: &[(&str, &str)]) {
    let mut text = String::new();
    if let Some((format, name)) = pick(data, files, &mut text) {
        ask(format, name, &text);
    }
}

pub fn yaml(data: &[u8]) {
    run(data, &[("yaml", "a.yaml"), ("yaml", "compose.yaml"), ("yaml", ".github/workflows/a.yml")]);
}

pub fn toml(data: &[u8]) {
    run(data, &[("toml", "a.toml"), ("toml", "Cargo.toml"), ("toml", "pyproject.toml")]);
}

pub fn json(data: &[u8]) {
    run(data, &[("json", "a.json"), ("jsonc", "a.jsonc"), ("jsonl", "a.jsonl"), ("json", "package.json")]);
}

pub fn xml(data: &[u8]) {
    run(data, &[("xml", "a.xml"), ("xml", "pom.xml")]);
}

pub fn proto(data: &[u8]) {
    run(data, &[("proto", "a.proto"), ("graphql", "a.graphql")]);
}

pub fn dockerfile(data: &[u8]) {
    run(data, &[("dockerfile", "Dockerfile"), ("makefile", "Makefile")]);
}

pub fn config(data: &[u8]) {
    run(data, &[("hocon", "a.conf"), ("nginx", "nginx.conf"), ("systemd", "a.service"), ("just", "justfile")]);
}

pub fn plain_config(data: &[u8]) {
    const FILES: &[(&str, &str)] = &[
        ("dotenv", ".env"),
        ("ini", "setup.cfg"),
        ("properties", "gradle.properties"),
        ("ignore", ".gitignore"),
        ("ignore", ".dockerignore"),
        ("codeowners", "CODEOWNERS"),
        ("plaintext", "requirements.txt"),
        ("go.sum", "go.sum"),
        ("markdown", "README.md"),
    ];
    run(data, FILES);
}

#[cfg(test)]
#[path = "../../../fuzz/replay.rs"]
mod replay;

#[test]
fn saved_inputs_are_read() {
    replay::replay(&[
        ("yaml", yaml),
        ("toml", toml),
        ("json", json),
        ("xml", xml),
        ("proto", proto),
        ("dockerfile", dockerfile),
        ("config", config),
        ("plain_config", plain_config),
    ]);
}

#[test]
fn deep_nesting_is_read_or_refused() {
    replay::nested(&[
        ("yaml", yaml, 3),
        ("toml", toml, 3),
        ("json", json, 4),
        ("xml", xml, 2),
        ("proto", proto, 2),
        ("dockerfile", dockerfile, 2),
        ("config", config, 4),
        ("plain_config", plain_config, 9),
    ]);
}
