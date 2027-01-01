//! A call of a test client or an HTTP client in Python (`client.get("/items/1")`) and the route of the project it asks,
//! and what a FastAPI function takes from a request.

use super::Endpoint;
use super::matching::{Called, fit, hole};
use super::source::{Lang, Source, is_word};
use std::ops::Range;

const VERBS: &[&str] = &["get", "post", "put", "delete", "patch", "head", "options"];
/// The hosts a development server or a test client answers on.
const OWN_HOSTS: &[&str] = &["localhost", "127.0.0.1", "0.0.0.0", "[::1]", "test", "testserver"];

#[derive(Debug, PartialEq)]
pub(super) struct Call {
    method: String,
    called: Called,
    /// The path in the source, between its quotes.
    pub bytes: Range<usize>,
}

/// The call whose path the offset `at` is in: the first argument, or `url=`, of a method named by a verb.
pub(super) fn call_at(text: &str, at: usize) -> Option<Call> {
    let line = text[..at].rfind('\n').map_or(0, |n| n + 1);
    let end = text[at..].find('\n').map_or(text.len(), |n| at + n);
    if !text[line..end].contains('/') {
        return None;
    }
    let src = Source::new(text, Lang::Python);
    let literal = src.literal_around(at)?;
    let b = src.bytes();
    let start = b[..literal.start].iter().rposition(|c| !is_word(*c)).map_or(0, |n| n + 1);
    let prefix = src.code[start..literal.start].to_ascii_lowercase();
    let mut before = src.code[..start].trim_end();
    if let Some(named) = before.strip_suffix('=') {
        before = named.trim_end().strip_suffix("url")?.trim_end();
    }
    let callee = before.strip_suffix('(')?.trim_end();
    let name = callee.rfind(|c: char| !is_word_char(c)).map_or(callee, |n| &callee[n + 1..]);
    let receiver = callee[..callee.len() - name.len()].strip_suffix('.')?;
    let object = receiver.rfind(|c: char| !(is_word_char(c) || c == '.')).map_or("", |n| &receiver[..=n]);
    // `@router.get("/x")` declares a route.
    if object.ends_with('@') {
        return None;
    }
    let method = match name {
        "websocket_connect" => super::python::WEBSOCKET.to_owned(),
        _ if VERBS.contains(&name) => name.to_uppercase(),
        _ => return None,
    };
    let quotes = if b[literal.clone()].starts_with(&[b[literal.start]; 3]) && literal.len() >= 6 { 3 } else { 1 };
    let bytes = literal.start + quotes..literal.end - quotes;
    let path = path_of(text.get(bytes.clone())?, prefix.contains('f'))?;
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
pub(super) fn answering(call: &Call, all: &[Endpoint]) -> Vec<Endpoint> {
    let fits = |e: &&Endpoint| e.path.0.extension().is_some_and(|x| x == "py");
    let method = |e: &Endpoint| match e.method.as_str() {
        "ANY" => call.method != super::python::WEBSOCKET,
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

/// What a FastAPI function reads from a request besides its path: the query parameters (`name`, or `name=default`) and
/// whether there is a JSON body. A parameter whose type says neither is left out.
pub(super) fn inputs(src: &Source, open: usize, url: &str, known: &dyn Fn(&str) -> bool) -> (Vec<String>, bool) {
    const SIMPLE: &[&str] =
        &["str", "int", "float", "bool", "date", "datetime", "time", "timedelta", "UUID", "Decimal", "Literal"];
    let (mut query, mut body) = (Vec::new(), false);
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
        if has("Body") {
            body = true;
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
            body |= of.is_some_and(|t| known(t) || matches!(*t, "dict" | "Dict"));
        }
    }
    (query, body)
}

fn encoded(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

/// `int = 5`: where the type and the default are.
fn split_default(src: &Source, range: Range<usize>) -> (Range<usize>, Option<Range<usize>>) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn endpoint(method: &str, url: &str) -> Endpoint {
        let src = Source::new("", Lang::Python);
        super::super::found(&src, Path::new("/p/main.py"), "FastAPI", method, url.to_owned(), "main", "f", 0)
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
    fn a_function_s_parameters_make_its_request() {
        let text = "def read(id: int, q: str, limit: int = 10, name: str = \"a b\", on: bool = True, no: str | None = None, page: Annotated[int, Query(ge=1)] = 1, item: Item, db: Session = Depends(get_db), agent: str = Header(), *, who: CurrentUser): ...";
        let src = Source::new(text, Lang::Python);
        let open = text.find('(').unwrap();
        let (query, body) = inputs(&src, open, "/items/{id}", &|t| t == "Item");
        assert_eq!(query, ["q", "limit=10", "name=a+b", "on=true", "page=1"]);
        assert!(body);
        assert_eq!(inputs(&src, open, "/", &|_| false).0[0], "id");
        assert!(!inputs(&src, open, "/", &|_| false).1);
    }
}
