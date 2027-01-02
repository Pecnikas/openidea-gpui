//! GraphQL schemas behind an address, loaded when the user asks for it and kept with the project's caches.
//!
//! The headers of a configuration and the variables in it are secrets: they go to the address and nowhere else, not
//! even into a message about what went wrong.

use super::{Formats, range};
use ide_core::error::ErrorKind;
use ide_core::{DocId, IdeError, IdeResult, Pos, Range};
use ide_formats::graphql::{self, Remote};
use ide_text::Document;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, LOCATION};
use reqwest::{Method, StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// An introspection result is several times the schema it describes.
const MAX_ANSWER_BYTES: usize = 64 << 20;
/// Of the schema that is kept.
pub(super) const MAX_BYTES: usize = 16 << 20;
const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REDIRECTS: usize = 5;
/// How much of a server's own error is shown.
const MAX_ERROR_CHARS: usize = 200;
/// What stands for a secret in a message.
const HIDDEN: &str = "***";
/// A shorter secret (`1`, `dev`) is everywhere in a message, and gives nothing away.
const SHORTEST_SECRET: usize = 4;

/// Nothing newer servers alone know: an unknown field makes the whole query fail.
const INTROSPECTION: &str = "query IntrospectionQuery { __schema { \
    queryType { name } mutationType { name } subscriptionType { name } types { ...FullType } \
    directives { name description locations args { ...InputValue } } } } \
    fragment FullType on __Type { kind name description \
    fields(includeDeprecated: true) { name description args { ...InputValue } type { ...TypeRef } \
    isDeprecated deprecationReason } \
    inputFields { ...InputValue } interfaces { ...TypeRef } \
    enumValues(includeDeprecated: true) { name description isDeprecated deprecationReason } \
    possibleTypes { ...TypeRef } } \
    fragment InputValue on __InputValue { name description type { ...TypeRef } defaultValue } \
    fragment TypeRef on __Type { kind name ofType { kind name ofType { kind name ofType { kind name \
    ofType { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name \
    } } } } } } } } }";

/// An address in a GraphQL configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSchema {
    /// Where it is written.
    pub range: Range,
    /// Whether the project has a copy of the schema.
    pub loaded: bool,
}

/// What to ask, with every variable replaced. Without `Debug`: it is full of secrets.
struct Request {
    url: Url,
    headers: HeaderMap,
    /// Whether a message may say where the schema is: not when a variable does.
    named: bool,
    secrets: Vec<String>,
}

impl Formats {
    /// Where the copy of the schema behind `address` is kept. The address is as the configuration has it, before its
    /// variables: a check of the project's documents needs no environment to find it. Each has a folder of its own, as
    /// an open schema is checked together with the files around it.
    pub(super) fn schema_copy(&self, config: &Path, address: &str) -> PathBuf {
        let mut hash = blake3::Hasher::new();
        hash.update(config.as_os_str().as_encoded_bytes()).update(&[0]).update(address.as_bytes());
        self.loaded_schemas.join(&hash.finalize().to_hex()[..32]).join("schema.graphql")
    }

    fn remotes(&self, doc: DocId) -> IdeResult<(PathBuf, Document, Vec<Remote>)> {
        let (path, _) = self.documents.identity(doc)?;
        if !graphql::is_config(&path) {
            return Ok((path, Document::new(""), Vec::new()));
        }
        let text = self.documents.text_snapshot(doc)?.text;
        let remotes = graphql::remotes(&path, &text);
        Ok((path, Document::new(&text), remotes))
    }

    /// The value of a variable for the configuration `config`, as a program started in its folder has it.
    fn variable(&self, config: &Path, name: &str) -> Option<String> {
        let changes = ide_core::project_env::for_dir(config.parent().unwrap_or(&self.root));
        match changes.iter().find(|(changed, _)| changed == name) {
            Some((_, value)) => value.clone()?.into_string().ok(),
            None => std::env::var(name).ok(),
        }
    }

    pub fn remote_schemas(&self, doc: DocId) -> IdeResult<Vec<RemoteSchema>> {
        let (path, document, remotes) = self.remotes(doc)?;
        let web = |remote: &Remote| {
            let found = graphql::expand(&remote.address, &mut |name| self.variable(&path, name));
            // Asking for one without a value says which variable it is.
            found.map_or(true, |address| address.starts_with("http://") || address.starts_with("https://"))
        };
        let of = |remote: &Remote| RemoteSchema {
            range: range(&document, &remote.span),
            loaded: self.schema_copy(&path, &remote.address).is_file(),
        };
        Ok(remotes.iter().filter(|r| web(r)).map(of).collect())
    }

    /// Loads the schema from the address at `at` and has the documents that use it checked again.
    pub async fn load_schema(self: &Arc<Self>, doc: DocId, at: Pos) -> IdeResult<()> {
        if !self.trusted.load(Ordering::Acquire) {
            return Err(IdeError::unavailable(crate::project::RESTRICTED_MODE));
        }
        if self.settings.read_effective(|s| s.general.block_background_requests) {
            return Err(IdeError::unavailable("network requests are blocked in Settings › General"));
        }
        let (path, document, remotes) = self.remotes(doc)?;
        let here = |r: &&Remote| {
            let range = range(&document, &r.span);
            range.start <= at && at <= range.end
        };
        let remote = remotes.iter().find(here).ok_or_else(|| IdeError::invalid("there is no address of a schema"))?;
        let request = self.request(&path, remote)?;
        let loaded = tokio::time::timeout(TIMEOUT, load(&request)).await;
        let loaded = loaded.unwrap_or_else(|_| {
            Err(IdeError::new(ErrorKind::TimedOut, format!("{} did not answer in time", request.server())))
        });
        let schema = loaded.map_err(|e| IdeError::new(e.kind, request.without_secrets(&e.message)))?;
        let copy = self.schema_copy(&path, &remote.address);
        let this = self.clone();
        crate::ops::blocking(move || {
            keep(&copy, &schema).map_err(|e| {
                IdeError::new(ErrorKind::Io, format!("the schema could not be written to {}: {e}", copy.display()))
            })?;
            // A tab may show the schema that was there before.
            this.documents.sync_after_disk_change();
            this.file_changed(&path);
            Ok(())
        })
        .await
    }

    fn request(&self, config: &Path, remote: &Remote) -> IdeResult<Request> {
        if remote.computed {
            return Err(IdeError::invalid(
                "its address or headers are made by a script, which is not run. Write them in .graphqlrc.yml",
            ));
        }
        let mut secrets = Vec::new();
        let mut expand = |text: &str| {
            let mut value = |name: &str| {
                let value = self.variable(config, name);
                secrets.extend(value.clone());
                value
            };
            graphql::expand(text, &mut value)
                .map_err(|name| IdeError::invalid(format!("the environment variable {name} is not set")))
        };
        let address = expand(&remote.address)?;
        let mut headers = HeaderMap::new();
        let mut values = Vec::new();
        for (name, value) in &remote.headers {
            let value = expand(value)?;
            let invalid = || IdeError::invalid(format!("the header {name} can't be sent: it isn't valid"));
            let header = HeaderName::from_bytes(name.as_bytes()).map_err(|_| invalid())?;
            let mut sent = HeaderValue::from_str(value.trim()).map_err(|_| invalid())?;
            sent.set_sensitive(true);
            headers.insert(header, sent);
            // `Bearer abc`: a server may quote the token alone.
            values.extend(value.split_whitespace().last().map(str::to_owned));
            values.push(value);
        }
        secrets.extend(values);
        let url = Url::parse(&address).ok().filter(|u| matches!(u.scheme(), "http" | "https") && u.has_host());
        let url = url.ok_or_else(|| IdeError::invalid("its address is not an http:// or https:// one"))?;
        secrets.extend(url.password().map(str::to_owned));
        secrets.extend(url.query_pairs().map(|(_, value)| value.into_owned()));
        let server = remote.address.split(['?', '#']).next().unwrap_or_default();
        let named = !server.contains("${");
        if !named {
            secrets.extend(url.host_str().map(str::to_owned));
        }
        // The longest first: another one can be a part of it.
        secrets.retain(|s| s.len() >= SHORTEST_SECRET);
        secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        Ok(Request { url, headers, named, secrets })
    }
}

impl Request {
    fn server(&self) -> String {
        let host = self.url.host_str().filter(|_| self.named);
        match (host, self.url.port()) {
            (Some(host), Some(port)) => format!("{host}:{port}"),
            (Some(host), None) => host.to_owned(),
            (None, _) => "the server".to_owned(),
        }
    }

    fn without_secrets(&self, message: &str) -> String {
        self.secrets.iter().fold(message.to_owned(), |message, secret| message.replace(secret, HIDDEN))
    }

    fn failed(&self, error: reqwest::Error) -> IdeError {
        // The address can have a token in it.
        let why = ide_http::client::describe(&error.without_url());
        IdeError::new(ErrorKind::Io, format!("{} can't be reached: {why}", self.server()))
    }
}

/// Written whole or not at all, and read-only: the next load would undo what is typed into it.
fn keep(copy: &Path, schema: &str) -> std::io::Result<()> {
    #[cfg(windows)]
    if copy.exists() {
        // A read-only file is not replaced there.
        std::fs::remove_file(copy)?;
    }
    super::schemas::write(copy, schema.as_bytes())?;
    let mut permissions = std::fs::metadata(copy)?.permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(copy, permissions)
}

/// Whether the address is that of a document and not of a service.
fn is_file(url: &Url) -> bool {
    let name = url.path().rsplit('/').next().unwrap_or_default().to_ascii_lowercase();
    [".graphql", ".graphqls", ".gql", ".json"].iter().any(|extension| name.ends_with(extension))
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme() && a.host_str() == b.host_str() && a.port_or_known_default() == b.port_or_known_default()
}

/// The schema at the address as a document of the schema language.
async fn load(request: &Request) -> IdeResult<String> {
    // Redirects are followed here: the client would send `X-Api-Key` along to another server.
    let client = ide_http::client::shared_without_redirects()?;
    let mut url = request.url.clone();
    let mut method = if is_file(&url) { Method::GET } else { Method::POST };
    let mut headers = Some(&request.headers);
    for _ in 0..=MAX_REDIRECTS {
        let mut ask = client.request(method.clone(), url.clone());
        let mut sent = HeaderMap::new();
        sent.insert(ACCEPT, HeaderValue::from_static("application/graphql-response+json, application/json, */*;q=0.5"));
        if method == Method::POST {
            sent.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            let body = serde_json::json!({ "query": INTROSPECTION, "operationName": "IntrospectionQuery" });
            ask = ask.body(body.to_string());
        }
        sent.extend(headers.into_iter().flatten().map(|(name, value)| (name.clone(), value.clone())));
        let mut answer = ask.headers(sent).send().await.map_err(|e| request.failed(e))?;
        let status = answer.status();
        let location = answer.headers().get(LOCATION).filter(|_| status.is_redirection());
        if let Some(location) = location {
            let next = location.to_str().ok().and_then(|to| url.join(to).ok());
            let next = next.filter(|u| matches!(u.scheme(), "http" | "https"));
            let Some(mut next) = next else {
                return Err(IdeError::new(ErrorKind::Io, format!("{} redirects to no address", request.server())));
            };
            if !same_origin(&url, &next) {
                headers = None;
            } else if next.username().is_empty() && next.password().is_none() {
                // Of the same server, which was given them already.
                let _ = next.set_username(url.username());
                let _ = next.set_password(url.password());
            }
            if status == StatusCode::SEE_OTHER {
                method = Method::GET;
            }
            url = next;
            continue;
        }
        let mut body = Vec::new();
        while let Some(chunk) = answer.chunk().await.map_err(|e| request.failed(e))? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_ANSWER_BYTES {
                return Err(too_big(request));
            }
        }
        let withheld = headers.is_none() && !request.headers.is_empty();
        let schema = read(request, status, withheld, &String::from_utf8_lossy(&body))?;
        return if schema.len() > MAX_BYTES { Err(too_big(request)) } else { Ok(schema) };
    }
    Err(IdeError::new(ErrorKind::Io, format!("{} redirects too many times", request.server())))
}

fn too_big(request: &Request) -> IdeError {
    IdeError::invalid(format!("the answer of {} is too big for a schema", request.server()))
}

/// The schema in an answer, or why there is none.
fn read(request: &Request, status: StatusCode, withheld: bool, body: &str) -> IdeResult<String> {
    let server = request.server();
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        let hint = match withheld {
            true => {
                "It was reached by a redirect from another server, and headers are not sent along. Write its own address"
            }
            false => "Check the headers of the schema in the configuration",
        };
        let message = format!("{server} refuses access ({}). {hint}", status.as_u16());
        return Err(IdeError::new(ErrorKind::PermissionDenied, message));
    }
    if status.is_success()
        && let Some(schema) = graphql::document(body)
    {
        return Ok(schema);
    }
    // Servers that answer with an error do it with any status.
    let answer = serde_json::from_str::<Value>(body).ok();
    let errors = answer.as_ref().and_then(|a| a.get("errors")?.as_array()).filter(|errors| !errors.is_empty());
    if let Some(errors) = errors {
        let text = |e: &Value| e.get("message").and_then(Value::as_str).unwrap_or_default().to_owned();
        let off = |e: &Value| {
            let code = e.pointer("/extensions/code").and_then(Value::as_str).unwrap_or_default();
            code.to_ascii_lowercase().contains("introspection") || {
                let message = text(e).to_ascii_lowercase();
                message.contains("introspection") || message.contains("__schema")
            }
        };
        if errors.iter().any(off) {
            return Err(IdeError::unavailable(format!(
                "introspection is turned off on {server}. Save its schema to a file and name that in the configuration"
            )));
        }
        // Before it is cut: half a secret would not be found.
        let message = request.without_secrets(&errors.first().map(text).unwrap_or_default());
        let message: String = message.chars().take(MAX_ERROR_CHARS).collect();
        return Err(IdeError::new(ErrorKind::Io, format!("{server} answered with an error: {message}")));
    }
    if !status.is_success() {
        return Err(IdeError::new(ErrorKind::Io, format!("{server} answered with status {}", status.as_u16())));
    }
    Err(IdeError::invalid(format!("the answer of {server} is no GraphQL schema")))
}
