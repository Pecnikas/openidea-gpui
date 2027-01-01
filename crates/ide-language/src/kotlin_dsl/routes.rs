//! The routes a Kotlin file writes down, as its structure shows them, and the parameters their handlers read.

use super::scan::{Kind, Token};
use super::{Reader, scan};
use ide_core::{OutlineItem, SymbolKind};
use std::borrow::Cow;
use std::ops::Range;

/// A call that declares a route or stands around some, with the places of its tokens.
#[derive(Clone, Copy, Debug)]
pub(super) struct Declared<'t> {
    pub at: usize,
    pub name: &'t str,
    pub arguments: Option<usize>,
    pub block: Option<usize>,
}

/// The packages of Ktor's server and of the kotlinx-rpc on it that declare routes.
fn routing(package: &str) -> bool {
    package.starts_with("io.ktor.server.") || package.starts_with("kotlinx.rpc.") && package.contains(".server")
}

/// Whether the first argument of a call is a path.
pub(super) fn has_path(package: &str, name: &str) -> bool {
    let route = matches!(
        name,
        "route"
            | "get"
            | "post"
            | "put"
            | "patch"
            | "delete"
            | "head"
            | "options"
            | "webSocket"
            | "webSocketRaw"
            | "sse"
            | "rpc"
            | "grpc"
            | "swaggerUI"
            | "openAPI"
            | "singlePageApplication"
    );
    routing(package) && !package.ends_with(".sessions") && (route || name.starts_with("static"))
}

pub(super) fn declares(package: &str, name: &str) -> bool {
    has_path(package, name)
        || routing(package) && matches!(name, "routing" | "authenticate" | "rateLimit" | "method" | "handle")
}

/// The path of a route as the file has it.
enum Written {
    /// That of the routes around.
    None,
    Literal(Range<usize>),
    /// A constant, a template or a regular expression.
    Other(Range<usize>),
}

struct Route<'t> {
    declared: Declared<'t>,
    path: Written,
    /// The call with its block.
    whole: Range<usize>,
    /// The closest one around it.
    around: Option<usize>,
}

struct Routes<'t> {
    text: &'t str,
    tokens: &'t [Token],
    /// In order, each after those around it.
    routes: Vec<Route<'t>>,
}

impl<'t> Routes<'t> {
    fn of(text: &'t str, tokens: &'t [Token]) -> Self {
        let mut reader = Reader::new(text, tokens, Default::default());
        reader.read();
        let mut declared = std::mem::take(&mut reader.declared);
        declared.sort_by_key(|d| d.at);
        let mut routes: Vec<Route> = Vec::new();
        let mut open: Vec<usize> = Vec::new();
        for d in declared {
            let start = tokens[d.at].range.start;
            let last = d.block.or(d.arguments).and_then(|open| tokens[open].pair);
            // Of one that is being typed only the name is known.
            let end = last.map_or(tokens[d.at].range.end, |close| tokens[close].range.end);
            while open.last().is_some_and(|i| routes[*i].whole.end <= start) {
                open.pop();
            }
            let path = written(text, tokens, &d);
            routes.push(Route { declared: d, path, whole: start..end, around: open.last().copied() });
            open.push(routes.len() - 1);
        }
        Routes { text, tokens, routes }
    }

    /// The type a type-safe route is declared with.
    fn resource(&self, route: &Route) -> &'t str {
        let after = |at: usize| self.tokens.get(at).map_or("", |t| &self.text[t.range.clone()]);
        let open = route.declared.at + 1;
        let end = route.declared.arguments.or(route.declared.block).unwrap_or(open);
        if after(open) != "<" || end < open + 3 {
            return "";
        }
        &self.text[self.tokens[open + 1].range.start..self.tokens[end - 2].range.end]
    }

    /// The HTTP method or what stands for it.
    fn method(&self, route: &Route<'t>) -> Option<Cow<'t, str>> {
        Some(match route.declared.name {
            "get" | "post" | "put" | "patch" | "delete" | "head" | "options" => {
                route.declared.name.to_uppercase().into()
            }
            "webSocket" | "webSocketRaw" => "WS".into(),
            "sse" => "SSE".into(),
            "rpc" => "RPC".into(),
            "grpc" => "gRPC".into(),
            "handle" => "ANY".into(),
            "method" => match &route.path {
                Written::Literal(of) | Written::Other(of) => {
                    let name = self.text[of.clone()].rsplit('.').next().unwrap_or_default();
                    name.trim_matches(|c: char| !c.is_alphanumeric()).to_uppercase().into()
                }
                Written::None => return None,
            },
            "route" => "route".into(),
            "swaggerUI" | "openAPI" => route.declared.name.into(),
            name if name.starts_with("static") || name == "singlePageApplication" => name.into(),
            _ => return None,
        })
    }
}

fn written(text: &str, tokens: &[Token], declared: &Declared) -> Written {
    let Some(open) = declared.arguments else { return Written::None };
    let Some(close) = tokens[open].pair.filter(|close| *close > open + 1) else { return Written::None };
    // The first argument, up to its comma.
    let mut end = open + 1;
    while end < close && &text[tokens[end].range.clone()] != "," {
        end = tokens[end].pair.filter(|pair| *pair > end).unwrap_or(end) + 1;
    }
    let mut argument = &tokens[open + 1..end.min(close)];
    // `path = "/a"`; another one by its name says nothing of the path.
    if let [name, is, rest @ ..] = argument
        && name.kind == Kind::Word
        && &text[is.range.clone()] == "="
    {
        if !matches!(&text[name.range.clone()], "path" | "remotePath") {
            return Written::None;
        }
        argument = rest;
    }
    match argument {
        [] => Written::None,
        [a, b] if a.kind == Kind::Quote && b.kind == Kind::Quote => Written::Literal(b.range.start..b.range.start),
        [a, piece, b] if (a.kind, piece.kind, b.kind) == (Kind::Quote, Kind::Text, Kind::Quote) => {
            Written::Literal(piece.range.clone())
        }
        [first, .., last] => Written::Other(first.range.start..last.range.end),
        [one] => Written::Other(one.range.clone()),
    }
}

/// The tokens of a file that may declare routes.
fn tokens_of(text: &str) -> Vec<Token> {
    if text.contains("io.ktor") { scan::tokens(text) } else { Vec::new() }
}

/// The routes of a file as entries of its structure: `GET /orders/{id}`, in order, each with the text it covers.
pub fn ktor_outline(text: &str) -> Vec<OutlineItem> {
    let tokens = tokens_of(text);
    let found = Routes::of(text, &tokens);
    let lines = ide_text::Document::new(text);
    let range = |r: &Range<usize>| ide_core::Range::new(lines.byte_to_pos(r.start), lines.byte_to_pos(r.end));
    let item = |route: &Route| {
        let method = found.method(route)?;
        let path = match &route.path {
            _ if route.declared.name == "method" => "",
            // `get<Articles> { }`: the type has the path.
            Written::None => found.resource(route),
            Written::Literal(path) | Written::Other(path) => text[path.clone()].trim(),
        };
        // A path over several lines is put together by code.
        let path = path.lines().next().unwrap_or_default();
        let slash = if matches!(route.path, Written::Literal(_)) && !path.starts_with('/') && !path.is_empty() {
            "/"
        } else {
            ""
        };
        Some(OutlineItem {
            name: format!("{method} {slash}{path}").trim_end().to_owned(),
            detail: None,
            kind: SymbolKind::Event,
            range: range(&route.whole),
            selection_range: range(&found.tokens[route.declared.at].range),
            children: Vec::new(),
            visibility: None,
            implements: None,
            self_type: None,
        })
    };
    found.routes.iter().filter_map(item).collect()
}

/// A parameter that the handler of a route reads and its path does not have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownParameter {
    /// The name in its string.
    pub range: Range<usize>,
    pub name: String,
    /// The parameter of the path that is meant.
    pub meant: Option<String>,
}

/// The names between the braces of a path.
fn parameters(path: &str) -> impl Iterator<Item = &str> {
    path.split('{').skip(1).filter_map(|rest| {
        let name = rest.split_once('}')?.0;
        Some(name.trim_end_matches("...").trim_end_matches('?')).filter(|name| !name.is_empty())
    })
}

/// Whether one name is the other with a slip of the finger: short ones differ in one place, longer ones in two.
fn mistyped(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.to_lowercase().chars().collect(), b.to_lowercase().chars().collect());
    let short = a.len().min(b.len());
    if short < 3 || a.len().abs_diff(b.len()) > 2 {
        return false;
    }
    let (mut before, mut last) = (Vec::new(), (0..=b.len()).collect::<Vec<_>>());
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let same = usize::from(a[i - 1] != b[j - 1]);
            let mut least = (last[j - 1] + same).min(last[j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                let swapped: &Vec<usize> = &before;
                least = least.min(swapped[j - 2] + 1);
            }
            row.push(least);
        }
        before = std::mem::replace(&mut last, row);
    }
    last[b.len()] <= if short < 6 { 1 } else { 2 }
}

/// The parameters that handlers read by a name their path does not have.
///
/// `call.parameters` has those of the query too, so a name there counts only when it is a parameter of the path
/// mistyped, and the handler does not read that one. `call.pathParameters` has those of the path alone: any other name
/// counts once the whole path is written in the file.
pub fn unknown_path_parameters(text: &str) -> Vec<UnknownParameter> {
    let tokens = tokens_of(text);
    let found = Routes::of(text, &tokens);
    let tokens = found.tokens;
    let word = |at: usize| tokens.get(at).map_or("", |t| &text[t.range.clone()]);
    let mut out = Vec::new();
    for (i, route) in found.routes.iter().enumerate() {
        let handles = !matches!(route.declared.name, "route" | "routing" | "authenticate" | "method" | "rateLimit");
        let Some((open, close)) = route.declared.block.and_then(|open| Some((open, tokens[open].pair?))) else {
            continue;
        };
        if !handles {
            continue;
        }
        let chain: Vec<&Route> = std::iter::successors(Some(route), |r| r.around.map(|i| &found.routes[i])).collect();
        let mut known: Vec<&str> = Vec::new();
        // Whether nothing of the path is elsewhere: in a constant, or around the function.
        let mut whole = chain.last().is_some_and(|r| r.declared.name == "routing");
        for r in chain.iter().filter(|r| !matches!(r.declared.name, "method" | "authenticate" | "rateLimit")) {
            match &r.path {
                Written::Literal(path) => known.extend(parameters(&text[path.clone()])),
                // What is written of it: `"$base/{id}"`.
                Written::Other(path) => {
                    known.extend(parameters(&text[path.clone()]));
                    whole = false;
                }
                Written::None => {}
            }
        }
        let inner: Vec<&Range<usize>> = found.routes.iter().filter(|r| r.around == Some(i)).map(|r| &r.whole).collect();
        let mut read: Vec<(Range<usize>, bool)> = Vec::new();
        for at in open + 1..close {
            let path_only = word(at) == "pathParameters";
            let here = (path_only || word(at) == "parameters")
                && tokens[at].kind == Kind::Word
                && matches!(word(at - 1), "." | "?.")
                && word(at - 2) == "call"
                && !inner.iter().any(|r| r.contains(&tokens[at].range.start));
            if !here {
                continue;
            }
            let quote = match word(at + 1) {
                "[" => at + 2,
                "." if matches!(word(at + 2), "getOrFail" | "get") => match word(at + 3) {
                    "<" => match (at + 4..at + 10).find(|n| word(*n) == ">") {
                        Some(n) => n + 2,
                        None => continue,
                    },
                    _ => at + 4,
                },
                _ => continue,
            };
            let literal = [Kind::Quote, Kind::Text, Kind::Quote];
            if (0..3).all(|n| tokens.get(quote + n).is_some_and(|t| t.kind == literal[n])) {
                read.push((tokens[quote + 1].range.clone(), path_only));
            }
        }
        for (range, path_only) in &read {
            let name = &text[range.clone()];
            if known.contains(&name) {
                continue;
            }
            let unread = |p: &&&str| read.iter().all(|(r, _)| text[r.clone()] != ***p);
            let meant = known.iter().filter(unread).find(|p| mistyped(name, p)).map(|p| (*p).to_owned());
            if meant.is_some() || *path_only && whole {
                out.push(UnknownParameter { range: range.clone(), name: name.to_owned(), meant });
            }
        }
    }
    out
}
