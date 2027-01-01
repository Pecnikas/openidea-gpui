//! How long a quiet connection may stay quiet.

use super::RequestTags;
use std::time::Duration;

/// Without `# @timeout`, wait this long for the next bytes from the server.
pub(super) const DEFAULT_READ_IDLE: Duration = Duration::from_secs(60);

#[cfg(test)]
pub(super) static READ_IDLE_OVERRIDE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn default_read_idle() -> Duration {
    #[cfg(test)]
    {
        let ms = READ_IDLE_OVERRIDE_MS.load(std::sync::atomic::Ordering::SeqCst);
        if ms > 0 {
            return Duration::from_millis(ms);
        }
    }
    DEFAULT_READ_IDLE
}

/// The slowest upload (bytes per second) the default wait for response headers leaves time for.
const SLOWEST_UPLOAD: u64 = 16 * 1024;

/// Wait until response headers arrive. It also covers sending the `uploaded` bytes of the body,
/// which without `# @timeout` add the time they take over a slow connection.
pub(super) fn header_read_idle(tags: &RequestTags, uploaded: usize) -> Duration {
    tags.timeout.unwrap_or_else(|| default_read_idle() + Duration::from_secs(uploaded as u64 / SLOWEST_UPLOAD))
}

pub(super) fn no_data_message(timeout: Duration, tags: &RequestTags) -> String {
    if tags.timeout.is_some() {
        format!("no data from the server for {timeout:?} (@timeout)")
    } else {
        format!("no data from the server for {timeout:?}")
    }
}

fn content_media_type(content_type: &str) -> &str {
    content_type.split(';').next().unwrap_or(content_type).trim()
}

/// Event streams, WebSocket upgrades and gRPC can stay quiet; the default idle
/// timeout does not apply to their bodies. `# @timeout` still does.
pub(super) fn quiet_stream(
    status: reqwest::StatusCode,
    headers: &reqwest::header::HeaderMap,
    content_type: Option<&str>,
) -> bool {
    if status.as_u16() == 101 {
        return true;
    }
    if headers.get_all(reqwest::header::UPGRADE).iter().any(|value| {
        value.to_str().ok().is_some_and(|v| v.split(',').any(|part| part.trim().eq_ignore_ascii_case("websocket")))
    }) {
        return true;
    }
    let Some(content_type) = content_type else { return false };
    let media = content_media_type(content_type);
    media.eq_ignore_ascii_case("text/event-stream") || media.to_ascii_lowercase().starts_with("application/grpc")
}

/// Idle wait between body chunks. `None` when a quiet stream has no `# @timeout`.
pub(super) fn body_read_idle(
    tags: &RequestTags,
    status: reqwest::StatusCode,
    headers: &reqwest::header::HeaderMap,
    content_type: Option<&str>,
) -> Option<Duration> {
    if tags.timeout.is_none() && quiet_stream(status, headers, content_type) {
        None
    } else {
        Some(tags.timeout.unwrap_or_else(default_read_idle))
    }
}
