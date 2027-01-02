//! GitHub's API for an account signed in to in the IDE, without the `gh` CLI.

use ide_core::error::ErrorKind;
use ide_core::project_env::TokenSource;
use ide_core::{IdeError, IdeResult};
use reqwest::header::{HeaderMap, LINK};
use serde_json::Value;
use std::future::Future;
use std::sync::OnceLock;
use std::time::Duration;

/// API calls normally answer within seconds; a job log can take longer.
const TIMEOUT: Duration = Duration::from_secs(60);
const API_VERSION: &str = "2022-11-28";
/// The pages one call follows: a list this long is a loop or nothing anyone reads.
const MAX_PAGES: usize = 200;

/// Runs a request on a runtime of this crate: callers are blocking threads, some outside any runtime, and the
/// connections kept open must outlive each of them.
pub(crate) fn block_on<T>(future: impl Future<Output = T>) -> IdeResult<T> {
    static RUNTIME: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();
    let runtime = RUNTIME.get_or_init(|| {
        let mut builder = tokio::runtime::Builder::new_multi_thread();
        builder.worker_threads(1).thread_name("github").enable_all().build().ok()
    });
    let runtime = runtime.as_ref().ok_or_else(|| IdeError::internal("could not start the GitHub client"))?;
    Ok(runtime.block_on(future))
}

/// Where a server answers: github.com has a host for the API, other servers a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    /// `https://github.com`, without a slash at the end.
    pub web: String,
    rest: String,
    graphql: String,
}

impl Server {
    pub fn new(web: &str) -> IdeResult<Self> {
        let web = web.trim().trim_end_matches('/');
        let web = if web.contains("://") { web.to_owned() } else { format!("https://{web}") };
        let url =
            reqwest::Url::parse(&web).map_err(|e| IdeError::invalid(format!("not a server address: {web} ({e})")))?;
        let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
        if host.is_empty() || url.path() != "/" || url.query().is_some() || !url.username().is_empty() {
            return Err(IdeError::invalid(format!("not a server address: {web}")));
        }
        if !ide_http::oauth::secure(&url) {
            return Err(IdeError::invalid("Use the https:// address of the server"));
        }
        let web = url.as_str().trim_end_matches('/').to_ascii_lowercase();
        let (rest, graphql) = if host == crate::GITHUB_COM || host.ends_with(".ghe.com") {
            (format!("https://api.{host}"), format!("https://api.{host}/graphql"))
        } else {
            (format!("{web}/api/v3"), format!("{web}/api/graphql"))
        };
        Ok(Self { web, rest, graphql })
    }

    /// `github.com`, `ghe.example.com:8443`.
    pub fn host(&self) -> &str {
        self.web.split_once("://").map_or(self.web.as_str(), |(_, host)| host)
    }

    pub(crate) fn rest(&self) -> &str {
        &self.rest
    }
}

pub(crate) struct Api {
    server: Server,
    token: TokenSource,
}

struct Answer {
    status: u16,
    headers: HeaderMap,
    text: String,
}

impl Api {
    pub(crate) fn new(server: &str, token: TokenSource) -> IdeResult<Self> {
        Ok(Self { server: Server::new(server)?, token })
    }

    /// The body of the answer; with `paginate` the array of all pages, as `gh api --paginate --slurp` gives it.
    pub(crate) fn call(&self, method: &str, endpoint: &str, body: Option<&str>, paginate: bool) -> IdeResult<String> {
        let endpoint = endpoint.trim_start_matches('/');
        let url = match endpoint {
            "graphql" => self.server.graphql.clone(),
            path => format!("{}/{path}", self.server.rest),
        };
        let first = self.send(method, &url, body)?;
        if !paginate {
            return Ok(first.text);
        }
        let mut pages = vec![page(&first.text)?];
        let mut next = next_page(&first.headers);
        while let Some(url) = next.filter(|u| u.starts_with(&format!("{}/", self.server.rest))) {
            if pages.len() >= MAX_PAGES {
                tracing::warn!("GitHub: only the first {MAX_PAGES} pages of {endpoint} were read");
                break;
            }
            let answer = self.send(method, &url, None)?;
            pages.push(page(&answer.text)?);
            next = next_page(&answer.headers);
        }
        Ok(Value::Array(pages).to_string())
    }

    /// Sends the request; once more with another token when this one was refused.
    fn send(&self, method: &str, url: &str, body: Option<&str>) -> IdeResult<Answer> {
        let token = (self.token)(None)?;
        let mut answer = self.request(method, url, body, &token)?;
        if answer.status == 401 {
            let renewed = (self.token)(Some(&token))?;
            if renewed != token {
                answer = self.request(method, url, body, &renewed)?;
            }
        }
        if (200..300).contains(&answer.status) { Ok(answer) } else { Err(refusal(&answer, self.server.host())) }
    }

    fn request(&self, method: &str, url: &str, body: Option<&str>, token: &str) -> IdeResult<Answer> {
        let method = reqwest::Method::from_bytes(method.to_ascii_uppercase().as_bytes())
            .map_err(|_| IdeError::invalid(format!("unsupported HTTP method {method}")))?;
        tracing::debug!(%method, url, "github");
        block_on(async {
            // A redirect to another host (a job's log) is followed without the token: reqwest drops it.
            let mut req = ide_http::client::shared()?
                .request(method, url)
                .timeout(TIMEOUT)
                .header("Accept", "application/vnd.github+json")
                .header("X-GitHub-Api-Version", API_VERSION)
                .bearer_auth(token);
            if let Some(body) = body {
                req = req.header("Content-Type", "application/json").body(body.to_owned());
            }
            let io = |e: reqwest::Error| {
                let why = ide_http::client::describe(&e);
                IdeError::new(ErrorKind::Io, format!("{}: {why}", self.server.host()))
            };
            let resp = req.send().await.map_err(io)?;
            let (status, headers) = (resp.status().as_u16(), resp.headers().clone());
            Ok(Answer { status, headers, text: resp.text().await.map_err(io)? })
        })?
    }
}

fn page(text: &str) -> IdeResult<Value> {
    serde_json::from_str(text).map_err(|e| IdeError::new(ErrorKind::Protocol, format!("unexpected GitHub answer: {e}")))
}

/// The `next` address of a `Link` header: `<https://…?page=2>; rel="next", <…>; rel="last"`.
fn next_page(headers: &HeaderMap) -> Option<String> {
    headers.get(LINK)?.to_str().ok()?.split(',').find_map(|link| {
        let (url, rel) = link.split_once(';')?;
        rel.contains("rel=\"next\"").then(|| url.trim().trim_matches(['<', '>']).to_owned())
    })
}

/// An error answer in the words `gh` uses for it, which callers look for (`… (HTTP 404)`).
fn refusal(answer: &Answer, host: &str) -> IdeError {
    let json: Value = serde_json::from_str(&answer.text).unwrap_or(Value::Null);
    let mut message = json["message"].as_str().unwrap_or("the request failed").to_owned();
    for error in json["errors"].as_array().into_iter().flatten() {
        if let Some(why) = error["message"].as_str().or_else(|| error.as_str()) {
            message.push_str(&format!("; {why}"));
        }
    }
    let sso = answer.headers.get("x-github-sso").and_then(|v| v.to_str().ok());
    if let Some(url) = sso.and_then(|v| v.split_once("url=")).map(|(_, url)| url) {
        message.push_str(&format!("\nThe organization wants you to confirm this sign-in: {url}"));
    }
    let message = format!("{message} (HTTP {})", answer.status);
    match answer.status {
        401 => IdeError::new(ErrorKind::PermissionDenied, format!("Sign in to {host} again. {message}")),
        404 => IdeError::not_found(message),
        403 | 429 => IdeError::new(ErrorKind::PermissionDenied, message),
        400..500 => IdeError::invalid(message),
        _ => IdeError::new(ErrorKind::Io, message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_have_their_api_where_github_documents_it() {
        let com = Server::new("GitHub.com/").unwrap();
        assert_eq!(
            (com.web.as_str(), com.rest(), com.host()),
            ("https://github.com", "https://api.github.com", "github.com")
        );
        assert_eq!(com.graphql, "https://api.github.com/graphql");
        assert_eq!(Server::new("https://corp.ghe.com").unwrap().rest(), "https://api.corp.ghe.com");
        let own = Server::new("https://ghe.example.com:8443").unwrap();
        assert_eq!((own.rest(), own.host()), ("https://ghe.example.com:8443/api/v3", "ghe.example.com:8443"));
        for bad in ["", "http://ghe.example.com", "https://ghe.example.com/path", "https://me@ghe.example.com"] {
            assert!(Server::new(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_next_page_comes_from_the_link_header() {
        let mut headers = HeaderMap::new();
        assert_eq!(next_page(&headers), None);
        let link = "<https://api.github.com/x?page=1>; rel=\"prev\", <https://api.github.com/x?page=3>; rel=\"next\"";
        headers.insert(LINK, link.parse().unwrap());
        assert_eq!(next_page(&headers).as_deref(), Some("https://api.github.com/x?page=3"));
    }
}
