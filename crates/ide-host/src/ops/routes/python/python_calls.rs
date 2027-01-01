//! A call of a test client or an HTTP client in Python (`client.get("/items/1")`) and the route of the project it asks,
//! and what a FastAPI function takes from a request.

use crate::ops::routes::Endpoint;
use crate::ops::routes::matching::{Called, fit, hole};
use crate::ops::routes::source::{Lang, Source, is_word};
use std::ops::Range;

const VERBS: &[&str] = &["get", "post", "put", "delete", "patch", "head", "options"];
/// The hosts a development server or a test client answers on.
const OWN_HOSTS: &[&str] = &["localhost", "127.0.0.1", "0.0.0.0", "[::1]", "test", "testserver"];

#[derive(Debug, PartialEq)]
pub(in crate::ops::routes) struct Call {
    method: String,
    called: Called,
    /// The path in the source, between its quotes.
    pub bytes: Range<usize>,
}

/// The call whose path the offset `at` is in: the first argument, or `url=`, of a method named by a verb.
pub(in crate::ops::routes) fn call_at(text: &str, at: usize) -> Option<Call> {
    let line = text[..at].rfind('\n').map_or(0, |n| n + 1);
    let end = text[at..].find('\n').map_or(text.len(), |n| at + n);
    if !text[line..end].contains('/') {
        return None;
    }
    let src = Source::new(text, Lang::Python);
    call_of(&src, src.literal_around(at)?)
}

/// The call whose path is the string at `literal`.
fn call_of(src: &Source, literal: Range<usize>) -> Option<Call> {
    let b = src.bytes();
    let start = b[..literal.start].iter().rposition(|c| !is_word(*c)).map_or(0, |n| n + 1);
    let prefix = src.code[start..literal.start].to_ascii_lowercase();
    let mut before = src.code[..start].trim_end();
    if let Some(named) = before.strip_suffix('=') {
        before = named.trim_end().strip_suffix("url")?.trim_end();
    }
    let callee = before.strip_suffix('(')?.trim_end();
    let name = &callee[callee.trim_end_matches(is_word_char).len()..];
    let receiver = callee[..callee.len() - name.len()].strip_suffix('.')?;
    let object = receiver.trim_end_matches(|c: char| is_word_char(c) || c == '.');
    // `@router.get("/x")` declares a route.
    if object.ends_with('@') {
        return None;
    }
    let method = match name {
        "websocket_connect" => crate::ops::routes::python::WEBSOCKET.to_owned(),
        _ if VERBS.contains(&name) => name.to_uppercase(),
        _ => return None,
    };
    let quotes = if b[literal.clone()].starts_with(&[b[literal.start]; 3]) && literal.len() >= 6 { 3 } else { 1 };
    let bytes = literal.start + quotes..literal.end - quotes;
    let path = path_of(src.text.get(bytes.clone())?, prefix.contains('f'))?;
    let segments: Vec<String> = path.split('/').filter(|s| !s.is_empty()).map(str::to_owned).collect();
    let called = Called { slash: !segments.is_empty() && path.ends_with('/'), segments, open: false };
    Some(Call { method, called, bytes })
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The path of a URL of the project's own server, without its query; the values of an f-string are holes.
fn path_of(url: &str, formatted: bool) -> Option<String> {
    let mut out = String::new();
    let mut rest = url;
    while let Some(at) = rest.find('{').filter(|_| formatted) {
        out.push_str(&rest[..at]);
        let end = at + rest[at..].find('}')?;
        out.push_str(&hole(&rest[at + 1..end]));
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    let path = match out.split_once("://") {
        Some((_, rest)) => {
            let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
            let name = host.rsplit_once(':').filter(|(_, port)| port.parse::<u16>().is_ok()).map_or(host, |(n, _)| n);
            OWN_HOSTS.contains(&name).then(|| format!("/{path}"))?
        }
        None => out,
    };
    let path = path.split(['?', '#']).next().unwrap_or_default();
    path.starts_with('/').then(|| path.to_owned())
}

/// The endpoints that answer the call, the one that names the most of its path first; none that has to be guessed while
/// another one fits.
pub(in crate::ops::routes) fn answering(call: &Call, all: &[Endpoint]) -> Vec<Endpoint> {
    let fits = |e: &&Endpoint| e.path.0.extension().is_some_and(|x| x == "py");
    let method = |e: &Endpoint| match e.method.as_str() {
        "ANY" => call.method != crate::ops::routes::python::WEBSOCKET,
        // Starlette answers `HEAD` where it answers `GET`, and so does Flask.
        "GET" => matches!(call.method.as_str(), "GET" | "HEAD"),
        own => own == call.method,
    };
    let found = all.iter().filter(fits).filter(|e| method(e));
    let mut found: Vec<(bool, usize, &Endpoint)> =
        found.filter_map(|e| fit(&e.url, &call.called).map(|f| (f.guessed, e.url.matches('{').count(), e))).collect();
    found.sort_by_key(|(guessed, parameters, _)| (*guessed, *parameters));
    let Some(best) = found.first().map(|(guessed, parameters, _)| (*guessed, *parameters)) else { return Vec::new() };
    found.into_iter().filter(|(g, p, _)| (*g, *p) == best).map(|(_, _, e)| e.clone()).collect()
}

/// A parameter that is read from the body.
#[derive(Debug)]
pub(in crate::ops::routes) struct Input {
    pub name: String,
    /// Its type, and that with its default.
    pub kind: Range<usize>,
    pub whole: Range<usize>,
}

#[derive(Debug, Default)]
pub(in crate::ops::routes) struct Inputs {
    /// `name`, or `name=default`.
    pub query: Vec<String>,
    pub body: Vec<Input>,
}

/// What a FastAPI function reads from a request besides its path: the query parameters and the JSON body. A parameter
/// whose type says neither is left out.
pub(in crate::ops::routes) fn inputs(src: &Source, open: usize, url: &str, known: &dyn Fn(&str) -> bool) -> Inputs {
    const SIMPLE: &[&str] =
        &["str", "int", "float", "bool", "date", "datetime", "time", "timedelta", "UUID", "Decimal", "Literal"];
    let (mut query, mut body) = (Vec::new(), Vec::new());
    for (name, range) in src.arguments(open) {
        let Some(name) = name else { continue };
        if url.contains(&format!("{{{name}}}")) {
            continue;
        }
        let has = |word: &str| src.words(word).any(|at| range.contains(&at));
        if ["Depends", "Security", "Header", "Cookie", "Form", "File", "UploadFile"].into_iter().any(has) {
            continue;
        }
        let (kind, default) = split_default(src, range.clone());
        let input = Input { name: name.to_owned(), kind: kind.clone(), whole: range.clone() };
        if has("Body") {
            body.push(input);
            continue;
        }
        let kind = src.code[kind].trim();
        let named = kind.split(|c: char| !is_word_char(c)).filter(|w| !w.is_empty());
        let types: Vec<&str> = named.filter(|w| !matches!(*w, "Annotated" | "Optional" | "Union" | "None")).collect();
        let simple = types.first().is_some_and(|t| SIMPLE.contains(t));
        let list = types.first().is_some_and(|t| matches!(*t, "list" | "List" | "set" | "Set"));
        if has("Query") || simple {
            let text = default.map(|r| (src.text[r.clone()].trim(), src.code[r].trim()));
            match text {
                // `Query(...)` or `Query()`: what it says is not read.
                None => query.push(name.to_owned()),
                Some((_, "None")) => {}
                Some((text, code)) if code.starts_with(['"', '\'']) => {
                    query.push(format!("{name}={}", encoded(text.trim_matches(['"', '\'']))))
                }
                Some((text, _)) if text.parse::<f64>().is_ok() => query.push(format!("{name}={text}")),
                Some((text @ ("True" | "False"), _)) => query.push(format!("{name}={}", text.to_lowercase())),
                Some((text, _)) if text.starts_with("Query(...") || text == "Query()" => query.push(name.to_owned()),
                Some(_) => {}
            }
        } else {
            let of = types.get(usize::from(list));
            if of.is_some_and(|t| known(t) || matches!(*t, "dict" | "Dict")) {
                body.push(input);
            }
        }
    }
    Inputs { query, body }
}

fn encoded(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

/// `int = 5`: where the type and the default are.
pub(in crate::ops::routes) fn split_default(src: &Source, range: Range<usize>) -> (Range<usize>, Option<Range<usize>>) {
    let b = src.bytes();
    let mut depth = 0i32;
    for i in range.clone() {
        match b[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'=' if depth == 0 => return (range.start..i, Some(src.trim(i + 1..range.end))),
            _ => {}
        }
    }
    (range, None)
}

/// A call of an endpoint, and the function it is in.
pub(in crate::ops::routes) struct Caller {
    pub name: String,
    pub method: String,
    pub url: String,
    pub line: u32,
    pub col: u32,
    /// A part known only at run time has to be right for it.
    pub guessed: bool,
}

/// The calls in `text` that `endpoint`, one of `all`, answers.
pub(in crate::ops::routes) fn callers(text: &str, endpoint: &Endpoint, all: &[Endpoint]) -> Vec<Caller> {
    let src = Source::new(text, Lang::Python);
    let mut out = Vec::new();
    for literal in src.literal_ranges() {
        let Some(call) = call_of(&src, literal) else { continue };
        let same = |e: &Endpoint| e.path == endpoint.path && e.line == endpoint.line && e.url == endpoint.url;
        if !answering(&call, all).iter().any(same) {
            continue;
        }
        let guessed = fit(&endpoint.url, &call.called).is_some_and(|f| f.guessed);
        let (line, col) = src.position(call.bytes.start);
        let url = text[call.bytes.clone()].to_owned();
        out.push(Caller {
            name: function_around(&src, call.bytes.start),
            method: call.method,
            url,
            line,
            col,
            guessed,
        });
    }
    out
}

/// `TestItems.test_one`: the function and the classes an offset is in.
fn function_around(src: &Source, at: usize) -> String {
    let code = &src.code[..at];
    let indent = |line: &str| line.len() - line.trim_start().len();
    let mut lines = code.rsplit('\n');
    let mut least = lines.next().map_or(0, indent);
    let mut names: Vec<&str> = Vec::new();
    for line in lines.filter(|l| !l.trim().is_empty()) {
        if least == 0 {
            break;
        }
        // A line of brackets may stand further left than the statement it is in.
        let (own, text) = (indent(line), line.trim_start());
        if own >= least || text.starts_with([')', ']', '}']) {
            continue;
        }
        let text = text.strip_prefix("async ").map_or(text, str::trim_start);
        let Some(name) = text.strip_prefix("def ").or_else(|| text.strip_prefix("class ")) else { continue };
        names.push(name.trim_start().split(|c: char| !is_word_char(c)).next().unwrap_or_default());
        least = own;
    }
    names.reverse();
    names.join(".")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn endpoint(method: &str, url: &str) -> Endpoint {
        let src = Source::new("", Lang::Python);
        crate::ops::routes::found(&src, Path::new("/p/main.py"), "FastAPI", method, url.to_owned(), "main", "f", 0)
    }

    /// What the call on the line asks, `|` being the caret.
    fn asked(line: &str) -> Vec<String> {
        let all = [
            endpoint("GET", "/"),
            endpoint("GET", "/items"),
            endpoint("POST", "/items"),
            endpoint("GET", "/items/{id}"),
            endpoint("GET", "/items/recent"),
            endpoint("WS", "/ws/{room}"),
            endpoint("ANY", "/any"),
        ];
        let text = format!("# обмен\n{}\n", line.replace('|', ""));
        let at = "# обмен\n".len() + line.find('|').unwrap();
        let Some(call) = call_at(&text, at) else { return vec!["no call".into()] };
        answering(&call, &all).iter().map(|e| format!("{} {}", e.method, e.url)).collect()
    }

    #[test]
    fn a_client_starts_after_any_character() {
        assert_eq!(asked("“client.get(\"/it|ems\")"), ["GET /items"]);
        assert_eq!(asked("“get(\"/it|ems\")"), ["no call"]);
    }

    #[test]
    fn a_client_s_call_leads_to_its_route() {
        for (line, route) in [
            ("client.get(\"/it|ems\")", "GET /items"),
            ("    r = await ac.post(url=\"/items|\", json={})", "POST /items"),
            ("TestClient(app).get('/items/recent|?x=1')", "GET /items/recent"),
            ("self.client.get(\"/items/|5\")", "GET /items/{id}"),
            ("client.get(f\"/items/{item.id}|\")", "GET /items/{id}"),
            ("requests.get(\"http://localhost:8000/|items\")", "GET /items"),
            ("client.head(\"/items|\")", "GET /items"),
            ("with client.websocket_connect(\"/ws/|a\") as ws:", "WS /ws/{room}"),
            ("client.delete(\"/any|\")", "ANY /any"),
            ("client.get(\"/|\")", "GET /"),
        ] {
            assert_eq!(asked(line), [route], "{line}");
        }
    }

    #[test]
    fn other_strings_are_no_calls_of_a_route() {
        for line in [
            "@router.get(\"/it|ems\")",
            "get(\"/it|ems\")",
            "client.get(x, \"/it|ems\")",
            "cache.fetch(\"/it|ems\")",
            "requests.get(\"https://example.com/it|ems\")",
            "client.get(\"it|ems\")",
        ] {
            assert_eq!(asked(line), ["no call"], "{line}");
        }
        assert!(asked("client.get(\"/other|\")").is_empty());
    }

    #[test]
    fn the_clients_of_a_route_are_its_calls_with_their_functions() {
        let all = [endpoint("GET", "/items/{id}"), Endpoint { line: 9, ..endpoint("GET", "/items/recent") }];
        let text = "client.get('/items/1')\r\n\r\nclass TestИмя:\r\n    async def test_one(self, client):\r\n        if client:\r\n            r = await client.get(\r\n                f'/items/{n}',\r\n            )\r\n        client.get('/items/recent')\r\n        client.post('/items/2')\r\n\r\ndef test_two(client):\r\n    assert client.get('/items/2?x=1')\r\n";
        let found = callers(text, &all[0], &all);
        let shown: Vec<_> = found.iter().map(|c| (c.name.as_str(), c.url.as_str(), c.line, c.col)).collect();
        assert_eq!(
            shown,
            [("", "/items/1", 0, 12), ("TestИмя.test_one", "/items/{n}", 6, 18), ("test_two", "/items/2?x=1", 12, 23)]
        );
    }

    #[test]
    fn a_function_s_parameters_make_its_request() {
        let text = "def read(id: int, q: str, limit: int = 10, name: str = \"a b\", on: bool = True, no: str | None = None, page: Annotated[int, Query(ge=1)] = 1, item: Item, db: Session = Depends(get_db), agent: str = Header(), *, who: CurrentUser): ...";
        let src = Source::new(text, Lang::Python);
        let open = text.find('(').unwrap();
        let Inputs { query, body } = inputs(&src, open, "/items/{id}", &|t| t == "Item");
        assert_eq!(query, ["q", "limit=10", "name=a+b", "on=true", "page=1"]);
        assert_eq!(body.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(), ["item"]);
        assert_eq!(inputs(&src, open, "/", &|_| false).query[0], "id");
        assert!(inputs(&src, open, "/", &|_| false).body.is_empty());
    }
}
