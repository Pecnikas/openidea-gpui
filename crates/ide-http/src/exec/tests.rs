
use super::*;
use crate::cookies::RequestCookies;
use crate::env::Environments;
use crate::exec::prepare::prepare;
use crate::exec::send::{MAX_REDIRECTS, check_sendable, execute, same_origin};
use crate::exec::timeout::{DEFAULT_READ_IDLE, READ_IDLE_OVERRIDE_MS, body_read_idle, header_read_idle, quiet_stream};
use ide_core::CancellationToken;
use std::time::{Duration, Instant};

fn parse(text: &str) -> crate::parse::HttpFile {
    crate::parse::parse(text).unwrap()
}
use std::collections::HashMap;

#[test]
fn preflight_validates_headers_with_an_upload() {
    let mut req = PreparedRequest {
        name: None,
        method: "POST".into(),
        url: "https://example.com".into(),
        headers: vec![],
        body: Some("upload".to_owned().into()),
    };
    check_sendable(&req).unwrap();
    req.headers.push(("Bad Header".into(), "x".into()));
    assert!(check_sendable(&req).is_err());
}

#[test]
fn prepares_with_env_and_includes() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("body.json"), "{\"id\": \"{{id}}\"}\n").unwrap();
    let f = parse("@id = 7\nPOST {{host}}/items\nAuthorization: Bearer {{token}}\n\n< ./body.json\n");
    let envs = Environments::from_json(r#"{"dev":{"host":"https://api.test","token":"abc"}}"#, "").unwrap();
    let p = prepare(f.request(0), &f.variables, &envs, Some("dev"), &HashMap::new(), Some(tmp.path())).unwrap();
    assert_eq!(p.url, "https://api.test/items");
    assert_eq!(p.headers, vec![("Authorization".into(), "Bearer abc".into())]);
    // Included files are inserted verbatim (no substitution inside them).
    assert_eq!(p.body, Some("{\"id\": \"{{id}}\"}\n".into()));
}

#[test]
fn selected_environment_overrides_file_variables() {
    let f = parse("@host = localhost:8080\n@path = {{host}}/v1\nGET http://{{path}}/x?env={{name}}\n");
    let envs = Environments::from_json(r#"{"$shared":{"host":"shared","name":"none"},"dev":{"host":"dev.test"}}"#, "")
        .unwrap();
    let url = |env| prepare(f.request(0), &f.variables, &envs, env, &HashMap::new(), None).unwrap().url;
    assert_eq!(url(Some("dev")), "http://dev.test/v1/x?env=none");
    // No environment: the file's value wins over `$shared`.
    assert_eq!(url(None), "http://localhost:8080/v1/x?env=none");
}

#[test]
fn basic_authorization_is_encoded() {
    let envs =
        Environments::from_json(r#"{"dev":{"user":"bob","password":"se cret","encoded":"Ym9iOng="}}"#, "").unwrap();
    for (header, sent) in [
        ("Authorization: Basic bob secret", "Basic Ym9iOnNlY3JldA=="),
        ("authorization: basic  bob   secret", "Basic Ym9iOnNlY3JldA=="),
        ("Authorization: Basic {{user}} {{ password }}", "Basic Ym9iOnNlIGNyZXQ="),
        ("Authorization: Basic {{encoded}}", "Basic Ym9iOng="),
        ("Authorization: Basic Ym9iOng=", "Basic Ym9iOng="),
        ("Authorization: Bearer a b", "Bearer a b"),
        ("X-Other: Basic bob secret", "Basic bob secret"),
    ] {
        let f = parse(&format!("GET https://api.test/\n{header}\n"));
        let p = prepare(f.request(0), &f.variables, &envs, Some("dev"), &HashMap::new(), None).unwrap();
        assert_eq!(p.headers[0].1, sent, "{header}");
    }
    let f = parse("GET https://api.test/\nAuthorization: Basic {{user}} {{nope}}\n");
    let err = prepare(f.request(0), &f.variables, &envs, Some("dev"), &HashMap::new(), None).unwrap_err();
    assert!(err.message.contains("nope"), "{}", err.message);
}

#[test]
fn reports_unresolved_variables() {
    let f = parse("GET https://{{host}}/x\n");
    let err = prepare(f.request(0), &f.variables, &Environments::default(), None, &HashMap::new(), None).unwrap_err();
    assert!(err.message.contains("host"), "{}", err.message);
}

#[test]
fn multipart_bodies_join_lines_with_crlf() {
    let f = parse(
        "POST https://api.test/upload\nContent-Type: multipart/form-data; boundary=xyz\n\n--xyz\nfield\n--xyz--\n",
    );
    let p = prepare(f.request(0), &f.variables, &Environments::default(), None, &HashMap::new(), None).unwrap();
    assert_eq!(p.body, Some("--xyz\r\nfield\r\n--xyz--".into()));
}

#[test]
fn non_multipart_bodies_join_lines_with_lf() {
    let f = parse("POST https://api.test/x\nContent-Type: application/json\n\n{\n\"a\": 1\n}\n");
    let p = prepare(f.request(0), &f.variables, &Environments::default(), None, &HashMap::new(), None).unwrap();
    assert_eq!(p.body, Some("{\n\"a\": 1\n}".into()));
}

#[test]
fn form_bodies_drop_the_whitespace_around_separators() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("rest.txt"), "c = 3\n").unwrap();
    let envs = Environments::from_json(r#"{"dev":{"name":" Ada  Lovelace "}}"#, "").unwrap();
    for (body, sent) in [
        ("a = 1 &\nb = 2", "a=1&b=2"),
        ("  a=1\n  & b=2\n  &\tc=3", "a=1&b=2&c=3"),
        ("a = 1 & b = 2", "a=1&b=2"),
        // Inside a name or a value, spaces, line breaks and a further `=` are sent.
        ("q = a b & expr = x = y\nz", "q=a b&expr=x = y\nz"),
        // So are the values of variables and the content of included files.
        ("name = {{name}} &\nflag", "name= Ada  Lovelace &flag"),
        ("a = 1 & b = 2 &\n< ./rest.txt", "a=1&b=2&c = 3\n"),
    ] {
        let f = parse(&format!(
            "POST https://api.test/x\nContent-Type: Application/X-WWW-Form-Urlencoded; charset=UTF-8\n\n{body}\n"
        ));
        let p = prepare(f.request(0), &f.variables, &envs, Some("dev"), &HashMap::new(), Some(tmp.path())).unwrap();
        assert_eq!(p.body, Some(sent.into()), "{body:?}");
    }
}

#[test]
fn relative_urls_use_the_host_header() {
    let f = parse("GET /status\nHost: localhost:9000\n");
    let p = prepare(f.request(0), &f.variables, &Environments::default(), None, &HashMap::new(), None).unwrap();
    assert_eq!(p.url, "http://localhost:9000/status");
}

#[test]
fn urls_without_a_scheme_default_to_http() {
    let url = |text: &str| {
        let f = parse(text);
        prepare(f.request(0), &f.variables, &Environments::default(), None, &HashMap::new(), None).unwrap().url
    };
    assert_eq!(url("GET localhost:8080/health\n"), "http://localhost:8080/health");
    assert_eq!(
        url("GET localhost:8080/login?next=http://localhost:3000/\n"),
        "http://localhost:8080/login?next=http://localhost:3000/"
    );
    assert_eq!(url("GET https://api.test/cb?u=http://x\n"), "https://api.test/cb?u=http://x");
}

/// A loopback server answering each accepted connection with the next of
/// `responses`, returning every request as its head and body.
async fn scripted(responses: Vec<String>) -> (u16, tokio::task::JoinHandle<Vec<(String, String)>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        let mut seen = Vec::new();
        for response in responses {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let (head, body) = loop {
                let mut buffer = [0u8; 4096];
                let read = socket.read(&mut buffer).await.unwrap();
                assert!(read > 0, "request ended before its body");
                request.extend_from_slice(&buffer[..read]);
                let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                let head = String::from_utf8_lossy(&request[..end]).into_owned();
                let length: usize = head
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length").then(|| value.trim().parse().unwrap())
                    })
                    .unwrap_or(0);
                if request.len() >= end + 4 + length {
                    break (head, String::from_utf8_lossy(&request[end + 4..end + 4 + length]).into_owned());
                }
            };
            seen.push((head, body));
            socket.write_all(response.as_bytes()).await.unwrap();
        }
        seen
    });
    (port, handle)
}

fn response(status_line: &str, headers: &str, body: &str) -> String {
    format!("HTTP/1.1 {status_line}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

#[tokio::test]
async fn sends_exact_environment_numbers_to_a_local_server() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let (headers, body) = loop {
            let mut buffer = [0u8; 4096];
            let read = socket.read(&mut buffer).await.unwrap();
            assert!(read > 0, "request ended before its body");
            request.extend_from_slice(&buffer[..read]);
            let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
            let headers = String::from_utf8_lossy(&request[..end]);
            let length: usize = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length").then(|| value.trim().parse().unwrap())
                })
                .unwrap();
            if request.len() >= end + 4 + length {
                break (
                    String::from_utf8(request[..end].to_vec()).unwrap(),
                    String::from_utf8(request[end + 4..end + 4 + length].to_vec()).unwrap(),
                );
            }
        };
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        (headers, body)
    });
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join(crate::env::PUBLIC_FILE),
        r#"{"dev":{"id":123456789012345678901234567890,"amount":1.0000000000000000002,"tiny":1e-400}}"#,
    )
    .unwrap();
    let file = tmp.path().join("precision.http");
    let text = format!(
        "POST http://{addr}/echo?id={{{{id}}}}\nContent-Type: application/json\nX-Exact-Amount: {{{{amount}}}}\n\n{{\"id\":{{{{id}}}},\"amount\":{{{{amount}}}},\"tiny\":{{{{tiny}}}}}}\n"
    );
    let input = crate::RunInput::new(&text, 0, Some(&file), Some(tmp.path()), Some("dev"));
    let exchange = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        crate::run(input, &HashMap::new(), &CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap()
    .0;
    let expected = r#"{"id":123456789012345678901234567890,"amount":1.0000000000000000002,"tiny":1e-400}"#;
    let (headers, body) = server.await.unwrap();
    assert_eq!(headers.lines().next().unwrap(), "POST /echo?id=123456789012345678901234567890 HTTP/1.1");
    assert!(headers.lines().any(|line| line.eq_ignore_ascii_case("x-exact-amount: 1.0000000000000000002")));
    assert_eq!(body, expected);
    assert_eq!(exchange.request.body, Some(expected.into()));
    assert_eq!(exchange.response.unwrap().body.as_deref(), Some(expected));
}

#[tokio::test]
async fn executes_against_a_local_server() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 4096];
        let n = s.read(&mut buf).await.unwrap();
        let req = String::from_utf8_lossy(&buf[..n]).to_string();
        assert!(req.starts_with("POST /echo HTTP/1.1"), "{req}");
        let body = "{\"ok\":true}";
        let resp = format!(
            "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-A: b\r\n\r\n{body}",
            body.len()
        );
        s.write_all(resp.as_bytes()).await.unwrap();
    });
    let req = PreparedRequest {
        name: None,
        method: "POST".into(),
        url: format!("http://{addr}/echo"),
        headers: vec![("Content-Type".into(), "application/json".into())],
        body: Some("{}".into()),
    };
    let r = execute(&req, &mut RequestCookies::default(), true, &RequestTags::default(), &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(r.status, 201);
    assert_eq!(r.status_text, "Created");
    assert_eq!(r.body.as_deref(), Some("{\"ok\":true}"));
    assert!(r.headers.iter().any(|(k, v)| k == "x-a" && v == "b"));
    assert!(r.redirects.is_empty());
    assert!(r.total_ms >= r.ttfb_ms);
}

#[tokio::test]
async fn cancels() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    // Accepts but never answers.
    tokio::spawn(async move {
        let _conn = listener.accept().await;
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    });
    let req = PreparedRequest {
        name: None,
        method: "GET".into(),
        url: format!("http://{addr}/"),
        headers: vec![],
        body: None,
    };
    let cancel = CancellationToken::new();
    let c = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        c.cancel();
    });
    let err = execute(&req, &mut RequestCookies::default(), true, &RequestTags::default(), &cancel).await.unwrap_err();
    assert_eq!(err.kind, ide_core::error::ErrorKind::Cancelled);
}

#[tokio::test]
async fn post_keeps_method_and_body_on_301_302_307_308() {
    for status_line in ["301 Moved Permanently", "302 Found", "307 Temporary Redirect", "308 Permanent Redirect"] {
        let status: u16 = status_line[..3].parse().unwrap();
        let (port, server) =
            scripted(vec![response(status_line, "Location: /landing\r\n", ""), response("200 OK", "", "ok")]).await;
        let req = PreparedRequest {
            name: None,
            method: "POST".into(),
            url: format!("http://127.0.0.1:{port}/submit"),
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: Some("{\"a\":1}".into()),
        };
        let r = execute(&req, &mut RequestCookies::default(), true, &RequestTags::default(), &CancellationToken::new())
            .await
            .unwrap();
        let seen = server.await.unwrap();
        let (head, body) = &seen[1];
        assert_eq!(head.lines().next().unwrap(), "POST /landing HTTP/1.1", "{status_line}");
        assert!(head.to_ascii_lowercase().contains("content-type: application/json"), "{head}");
        assert_eq!(body, "{\"a\":1}", "{status_line}");
        assert_eq!(r.status, 200, "{status_line}");
        assert_eq!(r.body.as_deref(), Some("ok"), "{status_line}");
        assert_eq!(
            r.redirects,
            vec![RedirectHop {
                status,
                status_text: status_line[4..].to_owned(),
                location: format!("http://127.0.0.1:{port}/landing"),
            }],
            "{status_line}"
        );
    }
}

#[tokio::test]
async fn see_other_303_resends_as_get_without_the_body() {
    let (port, server) =
        scripted(vec![response("303 See Other", "Location: /after\r\n", ""), response("200 OK", "", "done")]).await;
    let req = PreparedRequest {
        name: None,
        method: "POST".into(),
        url: format!("http://127.0.0.1:{port}/submit"),
        headers: vec![],
        body: Some("{\"a\":1}".into()),
    };
    let r = execute(&req, &mut RequestCookies::default(), true, &RequestTags::default(), &CancellationToken::new())
        .await
        .unwrap();
    let seen = server.await.unwrap();
    assert_eq!(seen[1].0.lines().next().unwrap(), "GET /after HTTP/1.1");
    assert_eq!(seen[1].1, "");
    assert_eq!(r.status, 200);
    assert_eq!(r.body.as_deref(), Some("done"));
    assert_eq!(r.redirects[0].status, 303);
}

#[tokio::test]
async fn same_host_redirect_keeps_authorization() {
    let (port, server) =
        scripted(vec![response("301 Moved Permanently", "Location: /landing\r\n", ""), response("200 OK", "", "ok")])
            .await;
    let req = PreparedRequest {
        name: None,
        method: "GET".into(),
        url: format!("http://127.0.0.1:{port}/start"),
        headers: vec![("Authorization".into(), "Bearer secret".into())],
        body: None,
    };
    execute(&req, &mut RequestCookies::default(), true, &RequestTags::default(), &CancellationToken::new())
        .await
        .unwrap();
    let seen = server.await.unwrap();
    assert!(seen[1].0.to_ascii_lowercase().contains("authorization: bearer secret"), "{}", seen[1].0);
}

#[tokio::test]
async fn cross_host_301_redirect_drops_authorization_and_converts_post_to_get() {
    let (port_b, server_b) = scripted(vec![response("200 OK", "", "moved")]).await;
    let (port_a, server_a) =
        scripted(vec![response("301 Moved Permanently", &format!("Location: http://127.0.0.1:{port_b}/x\r\n"), "")])
            .await;
    let req = PreparedRequest {
        name: None,
        method: "POST".into(),
        url: format!("http://localhost:{port_a}/start"),
        headers: vec![("Authorization".into(), "Bearer secret".into())],
        body: Some("{\"a\":1}".into()),
    };
    let r = execute(&req, &mut RequestCookies::default(), true, &RequestTags::default(), &CancellationToken::new())
        .await
        .unwrap();
    let seen_a = server_a.await.unwrap();
    let seen_b = server_b.await.unwrap();
    assert!(seen_a[0].0.to_ascii_lowercase().contains("authorization: bearer secret"), "{}", seen_a[0].0);
    assert_eq!(seen_b[0].0.lines().next().unwrap(), "GET /x HTTP/1.1");
    assert!(!seen_b[0].0.to_ascii_lowercase().contains("authorization"), "{}", seen_b[0].0);
    assert_eq!(seen_b[0].1, "");
    assert_eq!(r.status, 200);
    assert_eq!(r.body.as_deref(), Some("moved"));
    assert_eq!(r.redirects.len(), 1);
}

#[tokio::test]
async fn cross_port_redirect_on_same_host_drops_authorization() {
    let (port_b, server_b) = scripted(vec![response("200 OK", "", "ok")]).await;
    let (port_a, server_a) =
        scripted(vec![response("302 Found", &format!("Location: http://127.0.0.1:{port_b}/target\r\n"), "")]).await;
    let req = PreparedRequest {
        name: None,
        method: "GET".into(),
        url: format!("http://127.0.0.1:{port_a}/start"),
        headers: vec![("Authorization".into(), "Bearer secret".into())],
        body: None,
    };
    let r = execute(&req, &mut RequestCookies::default(), true, &RequestTags::default(), &CancellationToken::new())
        .await
        .unwrap();
    let seen_a = server_a.await.unwrap();
    let seen_b = server_b.await.unwrap();
    assert!(seen_a[0].0.to_ascii_lowercase().contains("authorization: bearer secret"), "{}", seen_a[0].0);
    assert!(!seen_b[0].0.to_ascii_lowercase().contains("authorization"), "{}", seen_b[0].0);
    assert_eq!(r.status, 200);
}

#[test]
fn same_origin_requires_matching_scheme_host_and_port() {
    let https = reqwest::Url::parse("https://api.example.com/a").unwrap();
    assert!(same_origin(&https, &reqwest::Url::parse("https://api.example.com:443/b").unwrap()));
    assert!(!same_origin(&https, &reqwest::Url::parse("http://api.example.com/b").unwrap()));
    assert!(!same_origin(&https, &reqwest::Url::parse("https://api.example.com:8443/b").unwrap()));
    assert!(!same_origin(&https, &reqwest::Url::parse("https://other.example.com/b").unwrap()));
}

#[tokio::test]
async fn redirects_beyond_the_limit_return_the_last_redirect_response() {
    let responses = vec![response("301 Moved Permanently", "Location: /loop\r\n", ""); MAX_REDIRECTS + 1];
    let (port, server) = scripted(responses).await;
    let req = PreparedRequest {
        name: None,
        method: "GET".into(),
        url: format!("http://127.0.0.1:{port}/start"),
        headers: vec![],
        body: None,
    };
    let r = execute(&req, &mut RequestCookies::default(), true, &RequestTags::default(), &CancellationToken::new())
        .await
        .unwrap();
    let seen = server.await.unwrap();
    assert_eq!(r.status, 301);
    assert_eq!(r.status_text, "Moved Permanently");
    assert_eq!(r.redirects.len(), MAX_REDIRECTS);
    assert_eq!(seen.len(), MAX_REDIRECTS + 1);
}

#[tokio::test]
async fn redirect_chain_is_recorded_across_hops() {
    let (port, server) = scripted(vec![
        response("302 Found", "Location: /b\r\n", ""),
        response("302 Found", "Location: /c\r\n", ""),
        response("200 OK", "", "end"),
    ])
    .await;
    let req = PreparedRequest {
        name: None,
        method: "GET".into(),
        url: format!("http://127.0.0.1:{port}/a"),
        headers: vec![],
        body: None,
    };
    let r = execute(&req, &mut RequestCookies::default(), true, &RequestTags::default(), &CancellationToken::new())
        .await
        .unwrap();
    let seen = server.await.unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(r.body.as_deref(), Some("end"));
    assert_eq!(r.redirects.len(), 2);
    assert_eq!(r.redirects[0].status, 302);
    assert_eq!(r.redirects[0].location, format!("http://127.0.0.1:{port}/b"));
    assert_eq!(r.redirects[1].status, 302);
    assert_eq!(r.redirects[1].location, format!("http://127.0.0.1:{port}/c"));
    assert_eq!(seen[2].0.lines().next().unwrap(), "GET /c HTTP/1.1");
}

#[tokio::test]
async fn sends_query_parameters_written_on_separate_lines() {
    let (port, server) = scripted(vec![response("200 OK", "", "ok")]).await;
    let text = format!(
        "GET http://127.0.0.1:{port}/api/get/html?\n    firstname=John&\n    lastname=Doe&\n    town=Freetown\nAccept: */*\n"
    );
    let input = crate::RunInput::new(&text, 0, None, None, None);
    let exchange = crate::run(input, &HashMap::new(), &CancellationToken::new()).await.unwrap().0;
    let (head, _) = &server.await.unwrap()[0];
    assert_eq!(head.lines().next().unwrap(), "GET /api/get/html?firstname=John&lastname=Doe&town=Freetown HTTP/1.1");
    assert!(head.to_ascii_lowercase().contains("\r\naccept: */*"), "{head}");
    assert_eq!(exchange.response.unwrap().status, 200);
}

struct IdleOverride {
    _lock: parking_lot::MutexGuard<'static, ()>,
}

impl IdleOverride {
    fn hold() -> Self {
        static LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
        Self { _lock: LOCK.lock() }
    }

    fn millis(ms: u64) -> Self {
        let held = Self::hold();
        READ_IDLE_OVERRIDE_MS.store(ms, std::sync::atomic::Ordering::SeqCst);
        held
    }
}

impl Drop for IdleOverride {
    fn drop(&mut self) {
        READ_IDLE_OVERRIDE_MS.store(0, std::sync::atomic::Ordering::SeqCst);
    }
}

fn headers_of(pairs: &[(&str, &str)]) -> reqwest::header::HeaderMap {
    let mut headers = reqwest::header::HeaderMap::new();
    for (name, value) in pairs {
        headers.append(
            reqwest::header::HeaderName::from_bytes(name.as_bytes()).unwrap(),
            reqwest::header::HeaderValue::from_str(value).unwrap(),
        );
    }
    headers
}

#[test]
fn default_idle_is_sixty_seconds_and_quiet_streams_are_recognised() {
    let _idle = IdleOverride::hold();
    assert_eq!(DEFAULT_READ_IDLE, Duration::from_secs(60));
    assert_eq!(header_read_idle(&RequestTags::default(), 1000), Duration::from_secs(60));
    assert_eq!(header_read_idle(&RequestTags::default(), 16 * 1024 * 1024), Duration::from_secs(60 + 1024));
    let limited = RequestTags { timeout: Some(Duration::from_secs(5)), ..RequestTags::default() };
    assert_eq!(header_read_idle(&limited, 16 * 1024 * 1024), Duration::from_secs(5));
    let sse = headers_of(&[("content-type", "text/event-stream; charset=utf-8")]);
    assert!(quiet_stream(reqwest::StatusCode::OK, &sse, Some("text/event-stream; charset=utf-8")));
    assert_eq!(
        body_read_idle(
            &RequestTags::default(),
            reqwest::StatusCode::OK,
            &sse,
            Some("text/event-stream; charset=utf-8")
        ),
        None
    );
    let tagged = RequestTags { timeout: Some(Duration::from_millis(200)), ..RequestTags::default() };
    assert_eq!(
        body_read_idle(&tagged, reqwest::StatusCode::OK, &sse, Some("text/event-stream")),
        Some(Duration::from_millis(200))
    );
    let grpc = headers_of(&[("content-type", "application/grpc")]);
    assert!(quiet_stream(reqwest::StatusCode::OK, &grpc, Some("application/grpc+proto")));
    let ws = headers_of(&[("upgrade", "websocket")]);
    assert!(quiet_stream(reqwest::StatusCode::SWITCHING_PROTOCOLS, &ws, None));
    let json = headers_of(&[("content-type", "application/json")]);
    assert!(!quiet_stream(reqwest::StatusCode::OK, &json, Some("application/json")));
    assert_eq!(
        body_read_idle(&RequestTags::default(), reqwest::StatusCode::OK, &json, Some("application/json")),
        Some(Duration::from_secs(60))
    );
}

/// Serves `head` (and optional first body bytes), then stays silent.
async fn serve_then_stall(head: &'static str, first: &'static [u8]) -> std::net::SocketAddr {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let _ = socket.write_all(head.as_bytes()).await;
            if !first.is_empty() {
                let _ = socket.write_all(first).await;
            }
            std::future::pending::<()>().await;
        }
    });
    addr
}

async fn serve_parts(parts: Vec<(Duration, Vec<u8>)>) -> std::net::SocketAddr {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = socket.read(&mut buf).await;
            for (delay, part) in &parts {
                tokio::time::sleep(*delay).await;
                if socket.write_all(part).await.is_err() {
                    break;
                }
            }
        }
    });
    addr
}

fn get(addr: std::net::SocketAddr) -> PreparedRequest {
    PreparedRequest { name: None, method: "GET".into(), url: format!("http://{addr}/"), headers: vec![], body: None }
}

#[tokio::test]
async fn default_idle_timeout_fails_a_silent_response() {
    let _idle = IdleOverride::millis(200);
    let addr = serve_then_stall("HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n", b"ab").await;
    let started = Instant::now();
    let err =
        execute(&get(addr), &mut RequestCookies::default(), true, &RequestTags::default(), &CancellationToken::new())
            .await
            .unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    assert_eq!(err.message, "no data from the server for 200ms");
}

#[tokio::test]
async fn default_idle_timeout_fails_when_headers_never_arrive() {
    let _idle = IdleOverride::millis(200);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _conn = listener.accept().await;
        std::future::pending::<()>().await;
    });
    let err =
        execute(&get(addr), &mut RequestCookies::default(), true, &RequestTags::default(), &CancellationToken::new())
            .await
            .unwrap_err();
    assert_eq!(err.message, "no data from the server for 200ms");
}

#[tokio::test]
async fn default_idle_timeout_resets_when_data_keeps_arriving() {
    let _idle = IdleOverride::millis(250);
    let pause = Duration::from_millis(80);
    let addr = serve_parts(vec![
        (pause, b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\n".to_vec()),
        (pause, b"ab".to_vec()),
        (pause, b"cd".to_vec()),
        (pause, b"ef".to_vec()),
    ])
    .await;
    let response =
        execute(&get(addr), &mut RequestCookies::default(), true, &RequestTags::default(), &CancellationToken::new())
            .await
            .unwrap();
    assert_eq!(response.body.as_deref(), Some("abcdef"));
}

#[tokio::test]
async fn event_stream_ignores_the_default_idle_timeout() {
    let _idle = IdleOverride::millis(150);
    let addr = serve_parts(vec![
        (
            Duration::ZERO,
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec(),
        ),
        (Duration::from_millis(400), b"d\r\ndata: later\n\n\r\n0\r\n\r\n".to_vec()),
    ])
    .await;
    let response =
        execute(&get(addr), &mut RequestCookies::default(), true, &RequestTags::default(), &CancellationToken::new())
            .await
            .unwrap();
    assert_eq!(response.body.as_deref(), Some("data: later\n\n"));
}

#[tokio::test]
async fn timeout_tag_still_limits_an_event_stream() {
    let addr = serve_then_stall(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
        b"",
    )
    .await;
    let tags = RequestTags { timeout: Some(Duration::from_millis(200)), ..RequestTags::default() };
    let err =
        execute(&get(addr), &mut RequestCookies::default(), true, &tags, &CancellationToken::new()).await.unwrap_err();
    assert_eq!(err.message, "no data from the server for 200ms (@timeout)");
}

#[tokio::test]
async fn websocket_upgrade_ignores_the_default_idle_timeout() {
    let _idle = IdleOverride::millis(150);
    let addr = serve_parts(vec![
        (
            Duration::ZERO,
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n".to_vec(),
        ),
        (Duration::from_millis(400), b"later".to_vec()),
    ])
    .await;
    let result =
        execute(&get(addr), &mut RequestCookies::default(), true, &RequestTags::default(), &CancellationToken::new())
            .await;
    // reqwest may refuse a 101; the idle wait must still not be what ends it.
    if let Err(err) = result {
        assert!(!err.message.contains("no data from the server"), "{}", err.message);
    }
}
