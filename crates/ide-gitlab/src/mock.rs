//! A stand-in GitLab for tests: a local HTTP server answering from routes, with the answers
//! recorded from gitlab.com (`tests/fixtures`, user names anonymised) registered by
//! [`MockServer::with_fixtures`], and every request kept for assertions.

use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The project the recorded fixtures belong to.
pub const FIXTURE_PROJECT: &str = "gitlab-org/gitlab-runner";
pub const FIXTURE_PROJECT_ID: &str = "gitlab-org%2Fgitlab-runner";
pub const FIXTURE_MR: u64 = 8136;
pub const FIXTURE_PIPELINE: u64 = 3163635291;

#[derive(Clone, Debug)]
pub struct Recorded {
    pub method: String,
    /// Path and query as sent.
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Recorded {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap_or(serde_json::Value::Null)
    }
}

#[derive(Clone)]
struct Route {
    method: String,
    /// Matched against the path, or the path and query when it holds a `?`.
    target: String,
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
    /// Answers in place of `status` and `body`.
    answer: Option<Answer>,
}

type Answer = Arc<dyn Fn(&Recorded) -> (u16, String) + Send + Sync>;

#[derive(Default)]
struct State {
    routes: Vec<Route>,
    requests: Vec<Recorded>,
}

pub struct MockServer {
    pub url: String,
    state: Arc<Mutex<State>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl MockServer {
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind mock GitLab");
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(stream, shared.clone()));
            }
        });
        Self { url, state, task }
    }

    /// A server answering the recorded gitlab.com fixtures of [`FIXTURE_PROJECT`].
    pub async fn with_fixtures() -> Self {
        let s = Self::start().await;
        let p = format!("/api/v4/projects/{FIXTURE_PROJECT_ID}");
        let mr = format!("{p}/merge_requests/{FIXTURE_MR}");
        let pl = format!("{p}/pipelines/{FIXTURE_PIPELINE}");
        s.on("GET", "/api/v4/user", 200, fixture::USER);
        s.on("GET", "/api/v4/personal_access_tokens/self", 200, fixture::TOKEN);
        s.on("GET", &p, 200, fixture::PROJECT);
        s.on("GET", "/api/v4/projects", 200, &format!("[{}]", fixture::PROJECT));
        s.on("GET", &format!("{p}/merge_requests"), 200, fixture::MERGE_REQUESTS);
        s.on("GET", &mr, 200, fixture::MERGE_REQUEST);
        s.on("GET", &format!("{mr}/diffs"), 200, fixture::MR_DIFFS);
        s.on("GET", &format!("{mr}/commits"), 200, fixture::MR_COMMITS);
        s.on("GET", &format!("{mr}/discussions"), 200, fixture::DISCUSSIONS);
        s.on("GET", &format!("{mr}/approvals"), 200, fixture::APPROVALS);
        s.on("GET", &format!("{p}/pipelines"), 200, fixture::PIPELINES);
        s.on("GET", &pl, 200, fixture::PIPELINE);
        s.on("GET", &format!("{pl}/jobs"), 200, fixture::PIPELINE_JOBS);
        s.on("POST", "/api/graphql", 200, fixture::COMMIT_PIPELINES);
        s.on("GET", &format!("{p}/jobs/18712775489/trace"), 200, fixture::JOB_TRACE);
        s
    }

    /// Answers `method target` with `status` and `body` (later routes win).
    pub fn on(&self, method: &str, target: &str, status: u16, body: &str) -> &Self {
        self.on_with_headers(method, target, status, &[], body)
    }

    pub fn on_with_headers(
        &self,
        method: &str,
        target: &str,
        status: u16,
        headers: &[(&str, &str)],
        body: &str,
    ) -> &Self {
        self.state.lock().unwrap().routes.push(Route {
            method: method.to_owned(),
            target: target.to_owned(),
            status,
            headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            body: body.to_owned(),
            answer: None,
        });
        self
    }

    /// Answers `method target` with what `answer` makes of each request, in turn.
    pub fn on_each(
        &self,
        method: &str,
        target: &str,
        answer: impl Fn(&Recorded) -> (u16, String) + Send + Sync + 'static,
    ) -> &Self {
        self.on(method, target, 200, "");
        if let Some(route) = self.state.lock().unwrap().routes.last_mut() {
            route.answer = Some(Arc::new(answer));
        }
        self
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.state.lock().unwrap().requests.clone()
    }

    /// The requests with `method` whose target starts with `prefix`.
    pub fn requests_to(&self, method: &str, prefix: &str) -> Vec<Recorded> {
        self.requests().into_iter().filter(|r| r.method == method && r.target.starts_with(prefix)).collect()
    }
}

async fn serve(mut stream: tokio::net::TcpStream, state: Arc<Mutex<State>>) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        let Ok(n) = stream.read(&mut chunk).await else { return };
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split_whitespace();
    let method = first.next().unwrap_or_default().to_owned();
    let target = first.next().unwrap_or_default().to_owned();
    let headers: Vec<(String, String)> =
        lines.filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))).collect();
    let length = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(0);
    while buf.len() < head_end + length {
        let Ok(n) = stream.read(&mut chunk).await else { return };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = String::from_utf8_lossy(&buf[head_end..(head_end + length).min(buf.len())]).into_owned();
    let path = target.split('?').next().unwrap_or_default().to_owned();
    let route = {
        let mut st = state.lock().unwrap();
        let request = Recorded { method: method.clone(), target: target.clone(), headers, body };
        st.requests.push(request.clone());
        let route = st
            .routes
            .iter()
            .rev()
            .find(|r| r.method == method && if r.target.contains('?') { r.target == target } else { r.target == path })
            .cloned();
        route.map(|r| (r, request))
    };
    let (status, extra, body) = match route {
        Some((Route { answer: Some(answer), headers, .. }, request)) => {
            let (status, body) = answer(&request);
            (status, headers, body)
        }
        Some((r, _)) => (r.status, r.headers, r.body),
        None => (404, Vec::new(), r#"{"message":"404 Not Found"}"#.to_owned()),
    };
    let content_type = if body.trim_start().starts_with(['{', '[']) { "application/json" } else { "text/plain" };
    let mut response = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in extra {
        response.push_str(&format!("{k}: {v}\r\n"));
    }
    response.push_str("\r\n");
    response.push_str(&body);
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// The recorded answers.
pub mod fixture {
    pub const PROJECT: &str = include_str!("../tests/fixtures/project.json");
    pub const MERGE_REQUESTS: &str = include_str!("../tests/fixtures/merge_requests.json");
    pub const MERGE_REQUEST: &str = include_str!("../tests/fixtures/merge_request.json");
    pub const MR_DIFFS: &str = include_str!("../tests/fixtures/mr_diffs.json");
    pub const MR_COMMITS: &str = include_str!("../tests/fixtures/mr_commits.json");
    pub const PIPELINES: &str = include_str!("../tests/fixtures/pipelines.json");
    pub const PIPELINE: &str = include_str!("../tests/fixtures/pipeline.json");
    pub const PIPELINE_JOBS: &str = include_str!("../tests/fixtures/pipeline_jobs.json");
    pub const COMMIT_PIPELINES: &str = include_str!("../tests/fixtures/commit_pipelines.json");
    /// Written after GitLab's documented answers (they need a signed-in user).
    pub const USER: &str = include_str!("../tests/fixtures/user.json");
    pub const TOKEN: &str = include_str!("../tests/fixtures/token_self.json");
    pub const DISCUSSIONS: &str = include_str!("../tests/fixtures/discussions.json");
    pub const APPROVALS: &str = include_str!("../tests/fixtures/approvals.json");
    pub const JOB_TRACE: &str = include_str!("../tests/fixtures/job_trace.txt");
}
