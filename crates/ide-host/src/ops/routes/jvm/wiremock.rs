//! WireMock's stubs in Java and Kotlin tests, and the requests of Spring's clients they answer.

use super::super::matching::{Called, HOLE};
use super::super::reach::{Asked, Stub, StubUrl};
use super::super::source::Source;
use super::{Caller, File, Jvm};
use ide_core::{Pos, Range};
use std::path::Path;

const URLS: &[&str] = &["urlEqualTo", "urlPathEqualTo", "urlPathMatching", "urlPathTemplate"];
const VERBS: &[&str] = &["get", "post", "put", "delete", "patch", "head", "options", "trace", "any"];

fn span(src: &Source, range: &std::ops::Range<usize>) -> Range {
    let at = |byte| {
        let (line, col) = src.position(byte);
        Pos::new(line, col)
    };
    Range::new(at(range.start), at(range.end))
}

/// `Some(None)` for `any(`: the method of the stub whose URL is at `at`; none when it is no stub, as in
/// `getRequestedFor(urlEqualTo("/x"))`.
fn method(src: &Source, at: usize) -> Option<Option<String>> {
    let before = src.code[..at].trim_end().trim_end_matches("WireMock.").trim_end();
    let name = |before: &str| {
        let start = before.rfind(|c: char| !(c.is_alphanumeric() || c == '_')).map_or(0, |i| i + 1);
        before[start..].to_owned()
    };
    if let Some(before) = before.strip_suffix('(') {
        let verb = name(before.trim_end());
        return VERBS.contains(&verb.as_str()).then(|| (verb != "any").then(|| verb.to_uppercase()));
    }
    // `request("GET", urlEqualTo("/x"))`
    let first = before.strip_suffix(',')?;
    let open = first.rfind('(').filter(|open| name(first[..*open].trim_end()) == "request")?;
    let args = src.arguments(open);
    let verb = src.string(args.first()?.1.clone(), b'+', &|_| None)?;
    Some(Some(verb.to_uppercase()))
}

/// The regular expression of a string as it is written: only an escaped one doubles its backslashes.
fn pattern(written: &str, text: &str) -> String {
    if written.starts_with("\"\"\"") { text.to_owned() } else { text.replace("\\\\", "\\").replace("\\$", "$") }
}

fn called(path: &str) -> Called {
    let whole = path.replace('{', &HOLE.0.to_string()).replace('}', &HOLE.1.to_string());
    let segments: Vec<String> = whole.split('/').filter(|s| !s.is_empty()).map(str::to_owned).collect();
    Called { slash: !segments.is_empty() && path.ends_with('/'), segments, open: false }
}

impl Jvm<'_> {
    fn stubs_of(&self, f: usize) -> Vec<(std::ops::Range<usize>, Stub)> {
        let File { path, src, .. } = &self.files[f];
        if !src.text.contains("wiremock") {
            return Vec::new();
        }
        let kotlin = path.extension().is_some_and(|e| e != "java");
        let mut out = Vec::new();
        for name in URLS {
            for at in src.words(name) {
                let open = src.skip_space(at + name.len());
                if src.bytes().get(open) != Some(&b'(') {
                    continue;
                }
                let Some(method) = method(src, at) else { continue };
                let Some((_, arg)) = src.arguments(open).into_iter().next() else { continue };
                let written = &src.text[arg.clone()];
                // A template's parts are only known at run time; `$` also ends a regular expression.
                let template = |(i, _): (usize, &str)| {
                    let next = written[i + 1..].chars().next().unwrap_or(' ');
                    !written[..i].ends_with('\\') && (next.is_alphabetic() || matches!(next, '_' | '{'))
                };
                if kotlin && written.match_indices('$').any(template) {
                    continue;
                }
                let Some(text) = self.strings(f, arg.clone()).into_iter().next() else { continue };
                let url = match *name {
                    "urlPathMatching" => StubUrl::Regex(pattern(written, &text)),
                    "urlPathTemplate" => StubUrl::Path(text),
                    _ => {
                        let path = text.split(['?', '#']).next().unwrap_or_default();
                        // The text is taken literally.
                        if !path.starts_with('/') || path.contains(['{', '*']) {
                            continue;
                        }
                        StubUrl::Path(path.to_owned())
                    }
                };
                let range = span(src, &arg);
                out.push((arg, Stub { method, url, path: path.to_path_buf(), range }));
            }
        }
        out.sort_by_key(|(at, _)| at.start);
        out
    }

    pub fn stubs(&self) -> Vec<Stub> {
        (0..self.files.len()).flat_map(|f| self.stubs_of(f)).map(|(_, stub)| stub).collect()
    }

    fn string_at(&self, path: &Path, offset: usize) -> Option<(usize, std::ops::Range<usize>)> {
        let file = self.files.iter().position(|f| f.path == path)?;
        Some((file, self.files[file].src.literal_around(offset)?))
    }

    /// The stub whose URL is the string at `offset`.
    pub fn stub_at(&self, path: &Path, offset: usize) -> Option<Stub> {
        let (file, literal) = self.string_at(path, offset)?;
        let mut own = self.stubs_of(file).into_iter();
        own.find(|(at, _)| at.start <= literal.start && literal.end <= at.end).map(|(_, stub)| stub)
    }

    /// The requests of Feign, `RestTemplate`, `WebClient` and `RestClient`.
    pub fn asked(&self) -> Vec<Asked> {
        self.requests().into_iter().map(|(_, r)| asked_by(r)).collect()
    }

    /// The request whose URL is the string at `offset`.
    pub fn asked_at(&self, path: &Path, offset: usize) -> Option<Asked> {
        let (_, literal) = self.string_at(path, offset)?;
        let mut all = self.requests().into_iter();
        let (_, found) = all.find(|(written, r)| {
            r.path == path && written.iter().any(|w| w.start <= literal.start && literal.end <= w.end)
        })?;
        Some(asked_by(found))
    }
}

fn asked_by(request: Caller) -> Asked {
    let at = Pos::new(request.line, request.col);
    Asked {
        method: Some(request.method),
        called: called(&request.url),
        host: request.service,
        module: None,
        test: false,
        path: request.path,
        range: Range::new(at, at),
    }
}
