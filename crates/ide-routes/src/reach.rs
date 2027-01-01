//! What a client's request reaches: the project's routes and the stubs that its tests give WireMock.

use super::matching::{Called, fit, has_hole};
use super::{Endpoint, RouteSource, jvm, ktor};
use ide_core::Range;
use std::path::{Path, PathBuf};

/// A request that code makes.
#[derive(Clone, Debug)]
pub(super) struct Asked {
    /// None when it is only known at run time.
    pub method: Option<String>,
    pub called: Called,
    /// The host as it is written, without its port.
    pub host: Option<String>,
    /// The folder of the module whose own application a `testApplication` runs.
    pub module: Option<String>,
    /// It goes to a `testApplication`, so never over the network.
    pub test: bool,
    pub path: PathBuf,
    pub range: Range,
}

/// The URL of a stub.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum StubUrl {
    /// A path, or a template with `{name}`.
    Path(String),
    /// Matches the whole path.
    Regex(String),
}

/// `get(urlPathEqualTo("/orders"))` of WireMock.
#[derive(Clone, Debug)]
pub(super) struct Stub {
    /// None for `any(…)`.
    pub method: Option<String>,
    pub url: StubUrl,
    pub path: PathBuf,
    pub range: Range,
}

impl Stub {
    /// Whether it answers a request; `Some(true)` when an unknown part of its URL has to be right for that.
    fn answers(&self, asked: &Asked) -> Option<bool> {
        let method = match (&self.method, &asked.method) {
            (Some(own), Some(asked)) => own == asked,
            _ => true,
        };
        if asked.test || !method {
            return None;
        }
        match &self.url {
            StubUrl::Path(path) => fit(path, &asked.called).map(|f| f.guessed),
            StubUrl::Regex(pattern) => {
                let Called { segments, open, slash } = &asked.called;
                if *open || segments.iter().any(|s| has_hole(s)) {
                    return None;
                }
                let path = format!("/{}{}", segments.join("/"), if *slash { "/" } else { "" });
                let whole = regex_lite::Regex::new(&format!("^(?:{pattern})$")).ok()?;
                whole.is_match(&path).then_some(false)
            }
        }
    }
}

/// Keeps what fits without a guess when there is such.
fn surest<T>(found: Vec<(T, bool)>) -> Vec<T> {
    let sure = found.iter().any(|(_, guessed)| !guessed);
    found.into_iter().filter(|(_, guessed)| !(sure && *guessed)).map(|(t, _)| t).collect()
}

/// `api.example.com`: not a machine of the developer nor a service called by its name.
fn is_public(host: &str) -> bool {
    host.contains('.') && !matches!(host, "127.0.0.1" | "0.0.0.0" | "10.0.2.2")
}

/// The routes that answer a request.
fn routes<'e>(asked: &Asked, all: &'e [Endpoint]) -> Vec<&'e Endpoint> {
    if asked.host.as_deref().is_some_and(is_public) {
        return Vec::new();
    }
    let takes = |e: &&Endpoint| e.method == "ANY" || asked.method.as_ref().is_none_or(|m| *m == e.method);
    let found = all.iter().filter(takes).filter_map(|e| Some((e, fit(&e.url, &asked.called)?)));
    let mut found: Vec<_> = surest(found.map(|(e, fit)| ((e, fit.exact), fit.guessed)).collect());
    let in_module = |e: &Endpoint| asked.module.as_ref().is_none_or(|m| ktor::module_of(&e.path.0) == *m);
    if found.iter().any(|(e, _)| in_module(e)) {
        found.retain(|(e, _)| in_module(e));
    }
    if found.iter().any(|(_, exact)| *exact) {
        found.retain(|(_, exact)| *exact);
        // `/orders/recent` is answered by the route of that name before `/orders/{id}`.
        let open = |e: &Endpoint| e.url.split('/').filter(|s| s.contains(['{', '*'])).count();
        let fewest = found.iter().map(|(e, _)| open(e)).min();
        found.retain(|(e, _)| Some(open(e)) == fewest);
    }
    found.into_iter().map(|(e, _)| e).collect()
}

/// Where the URL at `offset` of the file `path` leads: from a request to its routes and stubs, from a stub to the
/// requests it answers.
pub(crate) fn targets(
    kotlin: &[RouteSource],
    java: &[RouteSource],
    all: &[Endpoint],
    path: &Path,
    offset: usize,
) -> Vec<(PathBuf, Range)> {
    let jvm = jvm::Jvm::new(java);
    let own = ktor::asked_at(kotlin, path, offset);
    if let Some(asked) = &own {
        let start = |e: &Endpoint| {
            let at = ide_core::Pos::new(e.line, e.col);
            (e.path.to_path_buf(), Range::new(at, at))
        };
        let mut out: Vec<_> = routes(asked, all).into_iter().map(start).collect();
        out.dedup();
        out.extend(stubs(asked, &jvm));
        return out;
    }
    if let Some(asked) = jvm.asked_at(path, offset) {
        return stubs(&asked, &jvm);
    }
    let Some(stub) = jvm.stub_at(path, offset) else { return Vec::new() };
    let mut asked = ktor::asked(kotlin);
    asked.extend(jvm.asked());
    let found = asked.into_iter().filter_map(|a| Some((stub.answers(&a)?, a)));
    let mut out: Vec<_> = surest(found.map(|(guessed, a)| ((a.path, a.range), guessed)).collect());
    out.dedup();
    out
}

fn stubs(asked: &Asked, jvm: &jvm::Jvm) -> Vec<(PathBuf, Range)> {
    let found = jvm.stubs().into_iter().filter_map(|s| Some((s.answers(asked)?, s)));
    surest(found.map(|(guessed, s)| ((s.path, s.range), guessed)).collect())
}

#[cfg(test)]
mod tests;
