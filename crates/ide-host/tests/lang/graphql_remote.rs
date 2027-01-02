//! GraphQL schemas behind an address: what is sent for one, what is kept, and what is said when there is none.

use crate::common;

use ide_core::error::ErrorKind;
use ide_core::{DocId, IdeError, IdeEvent, Pos, RequestId};
use ide_host::{Host, ops};
use ide_lsp::types::GotoKind;
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

const INTROSPECTED: &str = r#"{"data": {"__schema": {"queryType": {"name": "Query"}, "types": [
    {"kind": "OBJECT", "name": "Query", "fields": [{"name": "film", "description": "One film.", "args": [],
        "type": {"kind": "OBJECT", "name": "Film", "ofType": null}}]},
    {"kind": "OBJECT", "name": "Film", "fields": [{"name": "id", "args": [],
        "type": {"kind": "NON_NULL", "name": null, "ofType": {"kind": "SCALAR", "name": "ID"}}}]}]}}}"#;

/// A server that gives one answer to everything, and what it was asked.
struct Server {
    port: u16,
    body: Arc<Mutex<Vec<u8>>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Server {
    async fn new(status: &str, headers: &str, body: impl Into<Vec<u8>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let body = Arc::new(Mutex::new(body.into()));
        let head = format!("HTTP/1.1 {status}\r\n{headers}Connection: close\r\n");
        let (seen, answer) = (asked.clone(), body.clone());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = Vec::new();
                let mut chunk = [0; 4096];
                // A body, when there is one, is the query, which ends the request.
                loop {
                    let n = stream.read(&mut chunk).await.unwrap_or(0);
                    request.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&request);
                    let whole = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                        let length = head.to_ascii_lowercase();
                        let length =
                            length.split("content-length: ").nth(1).and_then(|l| l.lines().next()?.parse().ok());
                        body.len() >= length.unwrap_or(0)
                    });
                    if n == 0 || whole {
                        break;
                    }
                }
                seen.lock().push(String::from_utf8_lossy(&request).into_owned());
                let body = answer.lock().clone();
                let head = format!("{head}Content-Length: {}\r\n\r\n", body.len());
                stream.write_all(head.as_bytes()).await.ok();
                stream.write_all(&body).await.ok();
            }
        });
        Self { port, body, asked }
    }

    async fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self::new("200 OK", "Content-Type: application/json\r\n", body).await
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().clone()
    }
}

type Problems = Arc<Mutex<Vec<(PathBuf, Vec<String>)>>>;

struct Fixture {
    host: Arc<Host>,
    base: PathBuf,
    root: PathBuf,
    config: DocId,
    problems: Problems,
    _dir: tempfile::TempDir,
}

impl Fixture {
    async fn new(config: &str) -> Self {
        Self::opened("main", config, true).await
    }

    async fn opened(window: &str, config: &str, trusted: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(dir.path()).unwrap();
        let root = base.join("app");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".graphqlrc"), config).unwrap();
        std::fs::write(root.join("q.graphql"), "{ film { id nope } }\n").unwrap();
        let problems = Problems::default();
        let mut settings = common::host_config(&base);
        let seen = problems.clone();
        settings.sink_for = Box::new(move |_| {
            let seen = seen.clone();
            Arc::new(move |event: IdeEvent| {
                if let IdeEvent::Diagnostics { path, source, items } = event
                    && source == "openidea-graphql"
                {
                    seen.lock().push((path.to_path_buf(), items.into_iter().map(|d| d.message).collect()));
                }
            })
        });
        let host = Arc::new(Host::new(settings));
        if trusted {
            host.trust.decide(&root, true, false).unwrap();
        }
        host.open_project(window, &root).unwrap();
        let config = ops::doc::doc_open(&host, window, root.join(".graphqlrc")).await.unwrap().id;
        Self { host, base, root, config, problems, _dir: dir }
    }

    async fn remotes(&self) -> Vec<(Pos, bool)> {
        let found = ops::graphql::graphql_remote_schemas(&self.host, "main", self.config).await.unwrap();
        found.into_iter().map(|r| (r.range.start, r.loaded)).collect()
    }

    /// Loads the only schema of the configuration.
    async fn load(&self) -> Result<(), IdeError> {
        let at = self.remotes().await[0].0;
        ops::graphql::graphql_load_schema(&self.host, "main", self.config, at).await
    }

    async fn refused(&self) -> IdeError {
        let error = self.load().await.unwrap_err();
        assert!(!self.remotes().await[0].1, "a copy was kept");
        error
    }

    async fn show(&self, name: &str) -> DocId {
        let doc = ops::doc::doc_open(&self.host, "main", self.root.join(name)).await.unwrap().id;
        ops::doc::doc_shown(&self.host, "main", doc).await.unwrap();
        doc
    }

    async fn reported(&self, name: &str, wanted: &str) {
        let path = self.root.join(name);
        let last = || self.problems.lock().iter().rev().find(|(p, _)| *p == path).map(|(_, all)| all.join("\n"));
        for _ in 0..200 {
            if last().is_some_and(|l| if wanted.is_empty() { l.is_empty() } else { l.contains(wanted) }) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{name}: {:?}, wanted {wanted:?}", last());
    }
}

/// Every file below `dir` but the project's own that has `text` in it.
fn holding(dir: &Path, text: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if std::fs::read(&path).is_ok_and(|b| b.windows(text.len()).any(|w| w == text.as_bytes())) {
                found.push(path);
            }
        }
    }
    found
}

#[tokio::test(flavor = "multi_thread")]
async fn a_loaded_schema_serves_the_documents_like_a_file() {
    let server = Server::ok(INTROSPECTED).await;
    let f = Fixture::new(&format!("schema: {}\n", server.url("/graphql"))).await;
    let query = f.show("q.graphql").await;
    f.reported("q.graphql", "").await;
    assert_eq!(f.remotes().await, [(Pos::new(0, 8), false)]);
    assert!(server.asked().is_empty(), "nothing is loaded by itself");

    f.load().await.unwrap();
    let asked = server.asked();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].starts_with("POST /graphql ") && asked[0].contains("IntrospectionQuery"), "{}", asked[0]);
    assert_eq!(f.remotes().await, [(Pos::new(0, 8), true)]);
    f.reported("q.graphql", "nope").await;

    let hover = ops::lsp::lsp_hover(&f.host, "main", RequestId::next(), query, Pos::new(0, 3)).await.unwrap();
    assert!(hover.unwrap().contents.value.contains("One film."));
    let early = ops::Channel::new(|_| {});
    let list = ops::lsp::lsp_completion(&f.host, "main", RequestId::next(), query, Pos::new(0, 9), None, early).await;
    assert!(list.unwrap().items.iter().any(|i| i.label == "id"));

    // The type opens, and can't be changed: the next load would undo it.
    let places = ops::lsp::lsp_goto(&f.host, "main", query, Pos::new(0, 3), GotoKind::Definition).await.unwrap();
    let schema = places[0].path.to_path_buf();
    assert!(!schema.starts_with(&f.root), "{}", schema.display());
    let opened = ops::doc::doc_open(&f.host, "main", schema.clone()).await.unwrap();
    assert!(opened.read_only && opened.text.contains("type Film"));

    // Loading again takes the place of what there was, in the open tab too.
    *server.body.lock() = INTROSPECTED.replace("\"id\"", "\"nope\"").into_bytes();
    f.load().await.unwrap();
    let text = f.host.project("main").unwrap().documents.text_snapshot(opened.id).unwrap().text;
    assert!(text.contains("nope: ID!"), "{text}");
    f.reported("q.graphql", "\"id\"").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn headers_and_variables_go_to_the_address_and_nowhere_else() {
    let server = Server::ok(INTROSPECTED).await;
    let config = "schema:\n  - ${API_URL}/graphql?key=${API_KEY}:\n      headers:\n        Authorization: Bearer ${API_TOKEN}\n        \
                  X-Client: ${CLIENT:\"openidea\"}\n";
    let f = Fixture::new(config).await;
    let error = f.refused().await;
    assert!(error.message.contains("API_URL is not set"), "{error}");

    let set = |name: &str, value: &str| (name.into(), Some(value.into()));
    let values = [("API_URL", server.url("")), ("API_KEY", "key-51e0".into()), ("API_TOKEN", "token-9c2f".into())];
    ide_core::project_env::set(&f.root, values.iter().map(|(n, v)| set(n, v)).collect());
    f.load().await.unwrap();
    let asked = server.asked().remove(0);
    assert!(asked.starts_with("POST /graphql?key=key-51e0 "), "{asked}");
    let asked = asked.to_ascii_lowercase();
    assert!(asked.contains("authorization: bearer token-9c2f\r\n"), "{asked}");
    assert!(asked.contains("x-client: openidea\r\n"), "{asked}");
    for secret in ["key-51e0", "token-9c2f"] {
        assert_eq!(holding(&f.base, secret), [] as [PathBuf; 0], "{secret} was written");
    }

    // A server that repeats them in its error.
    let body = r#"{"errors": [{"message": "bad token token-9c2f for key-51e0"}]}"#;
    let angry = Server::new("400 Bad Request", "", body).await;
    let values = [("API_URL", angry.url("")), ("API_KEY", "key-51e0".into()), ("API_TOKEN", "token-9c2f".into())];
    ide_core::project_env::set(&f.root, values.iter().map(|(n, v)| set(n, v)).collect());
    let error = f.load().await.unwrap_err();
    assert_eq!(error.message, "the server answered with an error: bad token *** for ***");

    // Nobody listens there any more.
    let gone = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
    let values = [("API_URL", format!("http://{gone}")), ("API_KEY", "key-51e0".into()), ("API_TOKEN", "t0ken".into())];
    ide_core::project_env::set(&f.root, values.iter().map(|(n, v)| set(n, v)).collect());
    let error = f.load().await.unwrap_err();
    assert!(error.message.starts_with("the server can't be reached: "), "{error}");
    assert!(!error.message.contains("key-51e0") && !error.message.contains("127.0.0.1"), "{error}");
    assert!(f.remotes().await[0].1, "a load that fails leaves the copy there was");
    ide_core::project_env::remove(&f.root);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_redirect_to_another_server_gets_no_headers() {
    let target = Server::ok(INTROSPECTED).await;
    let config = |url: String| format!("schema:\n  - {url}:\n      headers:\n        X-Api-Key: secret-7d\n");
    let elsewhere = Server::new("307 Temporary Redirect", &format!("Location: {}\r\n", target.url("/b")), "").await;
    Fixture::new(&config(elsewhere.url("/a"))).await.load().await.unwrap();
    assert!(elsewhere.asked()[0].to_ascii_lowercase().contains("x-api-key: secret-7d"));
    let asked = target.asked().remove(0);
    assert!(asked.starts_with("POST /b ") && asked.contains("IntrospectionQuery"), "{asked}");
    assert!(!asked.contains("secret-7d") && !asked.to_ascii_lowercase().contains("x-api-key"), "{asked}");

    // What is refused there says why.
    let closed = Server::new("401 Unauthorized", "", "").await;
    let elsewhere = Server::new("302 Found", &format!("Location: {}\r\n", closed.url("/b")), "").await;
    let error = Fixture::new(&config(elsewhere.url("/a"))).await.refused().await;
    assert!(error.message.contains("headers are not sent along"), "{error}");

    let around = Server::new("302 Found", "Location: /a\r\n", "").await;
    let error = Fixture::new(&config(around.url("/a"))).await.refused().await;
    assert!(error.message.contains("redirects too many times"), "{error}");
    assert!(around.asked().iter().all(|a| a.to_ascii_lowercase().contains("x-api-key: secret-7d")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_is_downloaded_as_it_is() {
    let document = "type Query {\n  film: Film\n}\ntype Film {\n  id: ID\n}\n";
    for (path, body) in [("/schema.graphql", document), ("/schema.json?raw=1", INTROSPECTED)] {
        let server = Server::ok(body).await;
        let f = Fixture::new(&format!("schema: \"{}\"\n", server.url(path))).await;
        f.load().await.unwrap();
        assert!(server.asked()[0].starts_with(&format!("GET {path} ")), "{:?}", server.asked());
        f.show("q.graphql").await;
        f.reported("q.graphql", "nope").await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_went_wrong_is_said_in_words() {
    let off = r#"{"errors": [{"message": "GraphQL introspection is not allowed", "extensions": {"code": "X"}}]}"#;
    let cases: [(&str, &str, &str, ErrorKind); 7] = [
        ("401 Unauthorized", "", "refuses access (401). Check the headers", ErrorKind::PermissionDenied),
        ("403 Forbidden", "{}", "refuses access (403)", ErrorKind::PermissionDenied),
        ("400 Bad Request", off, "introspection is turned off", ErrorKind::Unavailable),
        ("200 OK", off, "introspection is turned off", ErrorKind::Unavailable),
        ("200 OK", "<!doctype html><title>Home</title>", "is no GraphQL schema", ErrorKind::InvalidInput),
        ("200 OK", r#"{"hello": "world"}"#, "is no GraphQL schema", ErrorKind::InvalidInput),
        ("502 Bad Gateway", "<html>", "answered with status 502", ErrorKind::Io),
    ];
    for (status, body, wanted, kind) in cases {
        let server = Server::new(status, "", body).await;
        let error = Fixture::new(&format!("schema: {}\n", server.url("/graphql"))).await.refused().await;
        assert!(error.message.contains(wanted) && error.kind == kind, "{status} {body}: {error:?}");
        assert!(error.message.contains(&format!("127.0.0.1:{}", server.port)), "{error}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_without_end_is_given_up() {
    let server = Server::ok(vec![b' '; (64 << 20) + 1]).await;
    let error = Fixture::new(&format!("schema: {}\n", server.url("/graphql"))).await.refused().await;
    assert!(error.message.contains("too big"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_sent_without_trust_or_while_requests_are_blocked() {
    let server = Server::ok(INTROSPECTED).await;
    let config = format!("schema: {}\n", server.url("/graphql"));
    let f = Fixture::opened("main", &config, false).await;
    assert!(ops::graphql::graphql_remote_schemas(&f.host, "main", f.config).await.is_err());
    let at = Pos::new(0, 8);
    let error = ops::graphql::graphql_load_schema(&f.host, "main", f.config, at).await.unwrap_err();
    assert!(error.message.contains("Restricted Mode"), "{error}");

    let f = Fixture::new(&config).await;
    let blocked = |on: bool| {
        let project = f.host.project("main").unwrap();
        let scope = ide_workspace::SettingsScope::Global;
        project.settings.set(scope, "general.blockBackgroundRequests", on.into()).unwrap();
    };
    blocked(true);
    let error = f.refused().await;
    assert!(error.message.contains("requests are blocked"), "{error}");
    assert!(server.asked().is_empty());
    blocked(false);
    f.load().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_is_not_run_for_an_address() {
    let server = Server::ok(INTROSPECTED).await;
    let f = Fixture::new("schema: src/schema.ts\n").await;
    assert!(f.remotes().await.is_empty());
    let text = format!(
        "export default {{\n  schema: [{{ '{}': {{ headers: {{ a: process.env.A }} }} }}],\n}};\n",
        server.url("/graphql")
    );
    std::fs::write(f.root.join("graphql.config.ts"), text).unwrap();
    let doc = ops::doc::doc_open(&f.host, "main", f.root.join("graphql.config.ts")).await.unwrap().id;
    let found = ops::graphql::graphql_remote_schemas(&f.host, "main", doc).await.unwrap();
    let error = ops::graphql::graphql_load_schema(&f.host, "main", doc, found[0].range.start).await.unwrap_err();
    assert!(error.message.contains("made by a script, which is not run"), "{error}");
    assert!(server.asked().is_empty());
}
