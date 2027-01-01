//! Preparing (substitution, body includes) and executing requests.

mod prepare;
mod save;
mod send;
#[cfg(test)]
mod tests;
mod timeout;

use crate::body::RequestBody;
use crate::env::Environments;
use crate::parse::RawRequest;
use ide_core::{IdeError, IdeResult, IpcPath};
pub use prepare::prepare;
pub(crate) use prepare::{prepare_with, preview_header, preview_substituted_body, preview_url};
pub(crate) use save::save_body;
pub use send::{MAX_REDIRECTS, execute};
pub(crate) use send::{check_sendable, execute_with_sink, sent_headers};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

/// Bodies above this are cut in the viewer. The rest is still read so history can keep it and
/// `>>` / `>>!` can write it, until [`MAX_RAW_HISTORY_BODY`] when there is no redirect.
pub const MAX_BODY: usize = 16 * 1024 * 1024;

/// Maximum size of an ad-hoc raw response body kept alongside history (`<id>.bin`) when no
/// explicit `>>` / `>>!` redirect was written. Explicit redirects write straight to disk without
/// this cap. Without a redirect, reading stops once the body passes this size: nothing further
/// is kept.
pub const MAX_RAW_HISTORY_BODY: usize = 256 * 1024 * 1024;

/// A request ready to send: variables substituted, includes read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PreparedRequest {
    pub name: Option<String>,
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    #[specta(type = Option<String>)]
    pub body: Option<RequestBody>,
}

/// What the `# @…` tags above a request change in how it is sent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestTags {
    /// `# @no-redirect`: a redirect is the response.
    pub no_redirect: bool,
    /// `# @timeout`: the longest wait for the response to start, and then for more of its body.
    pub timeout: Option<Duration>,
    /// `# @connection-timeout`, instead of the client's 30 seconds.
    pub connection_timeout: Option<Duration>,
}

impl RequestTags {
    pub(crate) fn of(raw: &RawRequest) -> IdeResult<Self> {
        let duration = |tag: &str, value: &Option<String>| match value {
            None => Ok(None),
            Some(value) => tag_duration(value).map(Some).ok_or_else(|| {
                IdeError::invalid(format!("`{tag} {value}`: expected a number of seconds, or a number with ms, s or m"))
            }),
        };
        Ok(Self {
            no_redirect: raw.no_redirect,
            timeout: duration("@timeout", &raw.timeout)?,
            connection_timeout: duration("@connection-timeout", &raw.connection_timeout)?,
        })
    }
}

/// `600` (seconds), `100 ms`, `30s`, `2 m`, with a `# note` or `// note` after it. `0` is no limit.
fn tag_duration(value: &str) -> Option<Duration> {
    let value = value.split('#').next()?.split("//").next()?.trim_end();
    let (number, unit) = value.split_at(value.find(|c: char| !c.is_ascii_digit()).unwrap_or(value.len()));
    let number: u64 = number.parse().ok()?;
    let duration = match unit.trim_start() {
        "ms" => Duration::from_millis(number),
        "" | "s" => Duration::from_secs(number),
        "m" => Duration::from_secs(number.saturating_mul(60)),
        _ => return None,
    };
    Some(if duration.is_zero() { Duration::MAX } else { duration })
}

/// Resolved `>>` / `>>!` response redirect target and overwrite policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedRedirect {
    pub path: PathBuf,
    pub overwrite: bool,
}

/// Optional persistence destinations for raw response bytes during execution.
#[derive(Default)]
pub(crate) struct ResponseSink<'a> {
    /// Explicit `>>` / `>>!` redirect target (written directly to disk without `MAX_BODY` cap).
    pub redirect: Option<&'a PreparedRedirect>,
    /// History directory and entry id for spooling binary / truncated bodies (`<id>.bin`).
    pub history_raw: Option<(&'a Path, &'a str)>,
}

/// One followed redirect: the response and the `Location` it pointed to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RedirectHop {
    pub status: u16,
    pub status_text: String,
    pub location: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HttpResponse {
    pub status: u16,
    pub status_text: String,
    pub version: String,
    pub headers: Vec<(String, String)>,
    pub content_type: Option<String>,
    /// Followed redirects, first hop first; empty when not redirected.
    #[serde(default)]
    pub redirects: Vec<RedirectHop>,
    /// Body as text, in the encoding the response declares (UTF-8 when it declares none); `None`
    /// for binary bodies.
    pub body: Option<String>,
    /// Size in bytes as received (after decompression). When [`Self::size_at_least`] is set, this
    /// is only how many bytes were read before stopping at [`MAX_RAW_HISTORY_BODY`].
    pub size: f64,
    /// True when reading stopped at the history size cap and the response had no usable
    /// `Content-Length`, so the full size is unknown.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub size_at_least: bool,
    pub truncated: bool,
    /// File written by a `>>` / `>>!` response redirect directive, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_to: Option<IpcPath>,
    /// True when full raw response bytes are stored alongside this history entry (`<id>.bin`) so
    /// the viewer can save binary or truncated responses without re-sending the request.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub raw_body_saved: bool,
    /// True when the user stopped the request after headers arrived; `body` holds what had been
    /// received before stopping.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopped: bool,
    /// Request start → response headers.
    pub ttfb_ms: f64,
    /// Request start → body fully read.
    pub total_ms: f64,
    /// How a gRPC call ended; `None` for HTTP requests.
    #[serde(default)]
    pub grpc: Option<crate::grpc::GrpcStatus>,
}

/// Live progress of a single HTTP request, emitted as response headers and body chunks arrive.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum HttpStreamEvent {
    /// Response headers arrived (after any followed redirects).
    #[serde(rename_all = "camelCase")]
    Head {
        request: Box<PreparedRequest>,
        status: u16,
        status_text: String,
        version: String,
        headers: Vec<(String, String)>,
        content_type: Option<String>,
        redirects: Vec<RedirectHop>,
        ttfb_ms: f64,
        /// True when the response `Content-Type` identifies a binary payload.
        binary: bool,
    },
    /// One or more body bytes arrived.
    #[serde(rename_all = "camelCase")]
    Chunk {
        /// Incrementally decoded text received since the last chunk event; `None` when the
        /// response is binary or once `MAX_BODY` has been reached.
        text: Option<String>,
        /// Total decompressed bytes received so far.
        size: f64,
        /// True once received bytes exceed `MAX_BODY`.
        truncated: bool,
        /// Milliseconds elapsed since the request started.
        elapsed_ms: f64,
    },
}

/// Outcome of a streamed HTTP execution after headers have arrived.
pub struct StreamedResponse {
    pub response: HttpResponse,
    /// Mid-body transport or timeout error after headers arrived, if the stream terminated early.
    pub error: Option<String>,
}

/// Variable layers for one request run, including the dynamic-variable cache shared
/// with a pre-request script's `tryGetSubstituted`.
pub(crate) struct Substitution<'a> {
    pub budget: Rc<crate::script::budget::Budget>,
    pub file_vars: &'a [(String, String)],
    pub envs: &'a Environments,
    pub env: Option<&'a str>,
    pub globals: &'a HashMap<String, String>,
    pub base_dir: Option<&'a Path>,
    pub request_vars: &'a HashMap<String, String>,
    pub dynamic: &'a Rc<RefCell<HashMap<String, String>>>,
    pub overrides: &'a [(String, String)],
}

/// Deletes an incomplete output or temp file when a download errors out or is cancelled.
struct TempCleanup {
    path: Option<PathBuf>,
}

impl TempCleanup {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempCleanup {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}
