//! Sending, redirects, and reading the response.

use super::{
    HttpResponse, HttpStreamEvent, MAX_BODY, MAX_RAW_HISTORY_BODY, PreparedRequest, RedirectHop, RequestTags,
    ResponseSink, StreamedResponse,
};
use crate::body::RequestBody;
use crate::charset;
use crate::client::describe;
use crate::cookies::RequestCookies;
use crate::exec::prepare::{SENSITIVE_HEADERS, classify_content_type, looks_textual};
use crate::exec::save::{RawHistoryWriter, RedirectWriter, has_attachment_disposition};
use crate::exec::timeout::{body_read_idle, header_read_idle, no_data_message};
use ide_core::{CancellationToken, IdeError, IdeResult, IpcPath};
use std::time::{Duration, Instant};

/// Coalescing window for rapid body chunks so fast streams do not flood IPC while sparse SSE
/// chunks still flush immediately.
const STREAM_FLUSH_INTERVAL: Duration = Duration::from_millis(25);

/// Flush immediately once buffered streamed text reaches this size.
const STREAM_FLUSH_BYTES: usize = 16 * 1024;

/// Redirects followed per request; beyond this the redirect response itself is
/// returned (IntelliJ's HTTP Client follows the same number).
pub const MAX_REDIRECTS: usize = 50;

/// Responses whose `Location` is followed: 301, 302, 303, 307 and 308, the set
/// IntelliJ's HTTP Client redirects on.
const REDIRECT_STATUSES: [u16; 5] = [301, 302, 303, 307, 308];

/// Whether `url` has the same origin (scheme, host, and port) as `original`.
pub(super) fn same_origin(original: &reqwest::Url, url: &reqwest::Url) -> bool {
    url.scheme() == original.scheme()
        && url.host_str() == original.host_str()
        && url.port_or_known_default() == original.port_or_known_default()
}

/// `headers` as sent to `url`: the sensitive ones dropped unless `keep_sensitive`, and the jar's
/// cookies for `url` added to the `Cookie` header.
fn headers_to(
    headers: &[(String, String)],
    cookies: &RequestCookies,
    url: &reqwest::Url,
    keep_sensitive: bool,
) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = headers
        .iter()
        .filter(|(k, _)| keep_sensitive || !SENSITIVE_HEADERS.iter().any(|s| k.eq_ignore_ascii_case(s)))
        .cloned()
        .collect();
    let written: Vec<&str> =
        headers.iter().filter(|(k, _)| k.eq_ignore_ascii_case("cookie")).map(|(_, v)| v.as_str()).collect();
    if let Some(cookie) = cookies.header(url, (!written.is_empty()).then(|| written.join("; ")).as_deref()) {
        headers.retain(|(k, _)| !k.eq_ignore_ascii_case("cookie"));
        headers.push(("Cookie".to_owned(), cookie));
    }
    headers
}

/// `req`'s headers as its first hop sends them, for the history.
pub(crate) fn sent_headers(req: &PreparedRequest, cookies: &RequestCookies) -> Vec<(String, String)> {
    match req.url.parse() {
        Ok(url) => headers_to(&req.headers, cookies, &url, true),
        Err(_) => req.headers.clone(),
    }
}

/// The request for one hop: `req`'s headers and body against `url`, the
/// sensitive headers dropped when the redirect crosses to another origin
/// (different scheme, host, or port).
fn request_to(
    client: &reqwest::Client,
    method: &reqwest::Method,
    req: &PreparedRequest,
    body: Option<&RequestBody>,
    cookies: &RequestCookies,
    original: &reqwest::Url,
    url: &reqwest::Url,
) -> IdeResult<reqwest::Request> {
    let mut builder = client.request(method.clone(), url.clone());
    for (k, v) in headers_to(&req.headers, cookies, url, same_origin(original, url)) {
        builder = builder.header(k, v);
    }
    if let Some(body) = body {
        builder = builder.body(body.to_bytes());
    }
    builder.build().map_err(|e| IdeError::invalid(format!("invalid request: {e}")))
}

/// Fails as [`execute`] would when `req` cannot be put on the wire at all.
pub(crate) fn check_sendable(req: &PreparedRequest) -> IdeResult<()> {
    let client = crate::client::shared_without_redirects()?;
    let method = reqwest::Method::from_bytes(req.method.as_bytes())
        .map_err(|_| IdeError::invalid(format!("invalid method {}", req.method)))?;
    let url = req.url.parse::<reqwest::Url>().map_err(|e| IdeError::invalid(format!("invalid request: {e}")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(IdeError::invalid(format!("invalid request: unsupported URL scheme {}", url.scheme())));
    }
    request_to(&client, &method, req, None, &RequestCookies::default(), &url, &url).map(drop)
}

/// What `step` of the exchange returns; fails when it takes longer than `timeout`, cancelled when
/// `cancel` fires.
async fn receive<T>(
    step: impl Future<Output = reqwest::Result<T>>,
    timeout: Duration,
    tags: &RequestTags,
    cancel: &CancellationToken,
) -> IdeResult<T> {
    let failed = |message| IdeError::new(ide_core::error::ErrorKind::Io, message);
    tokio::select! {
        r = step => r.map_err(|e| failed(describe(&e))),
        () = sleep_timeout(timeout) => Err(failed(no_data_message(timeout, tags))),
        () = cancel.cancelled() => Err(IdeError::cancelled()),
    }
}

async fn sleep_timeout(timeout: Duration) {
    if timeout == Duration::MAX {
        std::future::pending::<()>().await;
    } else {
        tokio::time::sleep(timeout).await;
    }
}

/// Computes the next chunk read deadline, ignoring `Duration::MAX` (no timeout).
fn next_deadline(timeout: Option<Duration>) -> Option<tokio::time::Instant> {
    timeout.filter(|&d| d != Duration::MAX).and_then(|d| tokio::time::Instant::now().checked_add(d))
}

async fn sleep_until_opt(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

enum StreamBodyKind {
    Text(charset::StreamDecoder),
    Binary,
    Pending,
}

/// Sends `req`, following redirects the way IntelliJ's HTTP Client does:
/// 301, 302, 303, 307 and 308 up to [`MAX_REDIRECTS`] times, `303` continuing
/// as `GET` without the body, the other statuses keeping the method and body —
/// so a `POST` redirected to `https` on the same host is re-sent as a `POST`.
/// Sensitive headers (Authorization, cookies, proxy credentials) are not
/// re-sent across hosts. The followed hops are reported in the response.
/// Every hop sends the `cookies` that match it and adds the ones it receives.
/// The server's certificate goes unchecked without `verify_certificate`.
/// `tags` turn the redirects off and limit the waiting. Cancelled when `cancel` fires.
pub async fn execute(
    req: &PreparedRequest,
    cookies: &mut RequestCookies,
    verify_certificate: bool,
    tags: &RequestTags,
    cancel: &CancellationToken,
) -> IdeResult<HttpResponse> {
    let outcome =
        execute_with_sink(req, cookies, verify_certificate, tags, cancel, ResponseSink::default(), None).await?;
    Ok(outcome.response)
}

/// Like [`execute`], also writing the body where `sink` says. With `stream` (the request as sent
/// and the receiver) it emits [`HttpStreamEvent::Head`] once response headers arrive and
/// [`HttpStreamEvent::Chunk`] as body bytes arrive, and cancelling or a mid-body error after the
/// headers preserves the partial response received so far instead of discarding it. Without a
/// `>>` / `>>!` redirect, the body is not read past [`MAX_RAW_HISTORY_BODY`].
pub(crate) async fn execute_with_sink(
    req: &PreparedRequest,
    cookies: &mut RequestCookies,
    verify_certificate: bool,
    tags: &RequestTags,
    cancel: &CancellationToken,
    sink: ResponseSink<'_>,
    stream: Option<(&PreparedRequest, &(dyn Fn(HttpStreamEvent) + Send + Sync))>,
) -> IdeResult<StreamedResponse> {
    let on_event = stream.map(|(_, emit)| emit);
    let client = if let Some(timeout) = tags.connection_timeout {
        crate::client::with_connect_timeout(timeout, verify_certificate)?
    } else if verify_certificate {
        crate::client::shared_without_redirects()?
    } else {
        crate::client::shared_unverified()?
    };
    let method = reqwest::Method::from_bytes(req.method.as_bytes())
        .map_err(|_| IdeError::invalid(format!("invalid method {}", req.method)))?;
    let original = req.url.parse::<reqwest::Url>().map_err(|e| IdeError::invalid(format!("invalid request: {e}")))?;
    let mut url = original.clone();
    let mut method = method;
    let mut body = req.body.as_ref();
    let mut redirects = Vec::new();
    let started = Instant::now();
    let mut response;
    loop {
        let request = request_to(&client, &method, req, body, cookies, &original, &url)?;
        let uploaded = request.body().and_then(|body| body.as_bytes()).map_or(0, <[u8]>::len);
        response = receive(client.execute(request), header_read_idle(tags, uploaded), tags, cancel).await?;
        cookies.receive(&url, response.headers());
        let status = response.status();
        if tags.no_redirect || redirects.len() >= MAX_REDIRECTS || !REDIRECT_STATUSES.contains(&status.as_u16()) {
            break;
        }
        let next = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|location| url.join(location).ok())
            .filter(|next| matches!(next.scheme(), "http" | "https"));
        let Some(next) = next else { break };
        redirects.push(RedirectHop {
            status: status.as_u16(),
            status_text: status.canonical_reason().unwrap_or("").to_owned(),
            location: next.to_string(),
        });
        let downgrade = url.scheme() == "https" && next.scheme() == "http";
        let cross_origin_post = !same_origin(&original, &next)
            && method == reqwest::Method::POST
            && matches!(status, reqwest::StatusCode::MOVED_PERMANENTLY | reqwest::StatusCode::FOUND);
        if status == reqwest::StatusCode::SEE_OTHER || downgrade || cross_origin_post {
            method = reqwest::Method::GET;
            body = None;
        }
        url = next;
    }
    let ttfb = started.elapsed();
    let status = response.status();
    let status_text = status.canonical_reason().unwrap_or("").to_owned();
    let version = format!("{:?}", response.version());
    let headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_owned(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
        .collect();
    let content_type =
        response.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).map(str::to_owned);
    // `None` when the length is unknown or the body is decoded (gzip and the like), so the
    // header's compressed length is not used as the decompressed size.
    let declared_size = response.content_length();
    let ct_class = classify_content_type(content_type.as_deref());
    let known_binary = ct_class == Some(false);
    let attachment = has_attachment_disposition(&headers);

    let mut redirect_writer = match sink.redirect {
        Some(target) => Some(RedirectWriter::open(target).await?),
        None => None,
    };
    let mut raw_writer = if redirect_writer.is_none()
        && (known_binary || attachment)
        && let Some((dir, id)) = sink.history_raw
    {
        match RawHistoryWriter::open(dir.to_path_buf(), id.to_owned()).await {
            Ok(w) => Some(w),
            Err(e) => {
                tracing::warn!("http raw history: {}", e.message);
                None
            }
        }
    } else {
        None
    };
    let mut raw_disabled = false;

    let streaming = on_event.is_some();
    if let Some((sent_request, emit)) = stream {
        emit(HttpStreamEvent::Head {
            request: Box::new(sent_request.clone()),
            status: status.as_u16(),
            status_text: status_text.clone(),
            version: version.clone(),
            headers: headers.clone(),
            content_type: content_type.clone(),
            redirects: redirects.clone(),
            ttfb_ms: ttfb.as_secs_f64() * 1000.0,
            binary: ct_class == Some(false),
        });
    }

    let mut body_kind = match ct_class {
        Some(true) => StreamBodyKind::Text(charset::StreamDecoder::new(content_type.as_deref())),
        Some(false) => StreamBodyKind::Binary,
        None => StreamBodyKind::Pending,
    };
    let mut bytes = Vec::new();
    let mut size = 0usize;
    let mut pending_text = String::new();
    let mut pending_dirty = false;
    let mut last_emit: Option<Instant> = None;
    let mut stopped = false;
    let mut capped = false;
    let mut stream_error: Option<String> = None;
    let body_idle = body_read_idle(tags, status, response.headers(), content_type.as_deref());
    let mut chunk_deadline = next_deadline(body_idle);

    // Known binary bodies are never kept for the viewer, so nothing of them is cut.
    let kept = |size: usize, len: usize| if known_binary { size } else { len };

    let emit_chunk = |emit: &(dyn Fn(HttpStreamEvent) + Send + Sync),
                      pending_text: &mut String,
                      pending_dirty: &mut bool,
                      last_emit: &mut Option<Instant>,
                      size: usize,
                      kept: usize| {
        let text = (!pending_text.is_empty()).then(|| std::mem::take(pending_text));
        *pending_dirty = false;
        *last_emit = Some(Instant::now());
        emit(HttpStreamEvent::Chunk {
            text,
            size: size as f64,
            truncated: size > kept,
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        });
    };

    loop {
        let flush_at = if streaming && pending_dirty {
            Some(tokio::time::Instant::from_std(last_emit.unwrap_or(started) + STREAM_FLUSH_INTERVAL))
        } else {
            None
        };
        let chunk_res = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                // Headers have arrived: keep what was received, streaming or not.
                stopped = true;
                break;
            }
            r = response.chunk() => r,
            () = sleep_until_opt(flush_at), if flush_at.is_some() => {
                if let Some(emit) = on_event {
                    emit_chunk(emit, &mut pending_text, &mut pending_dirty, &mut last_emit, size, kept(size, bytes.len()));
                }
                continue;
            }
            () = sleep_until_opt(chunk_deadline), if chunk_deadline.is_some() => {
                let message = no_data_message(body_idle.unwrap_or_default(), tags);
                if !streaming {
                    return Err(IdeError::new(ide_core::error::ErrorKind::Io, message));
                }
                stream_error = Some(message);
                break;
            }
        };
        let chunk = match chunk_res {
            Err(e) => {
                let message = describe(&e);
                if !streaming {
                    return Err(IdeError::new(ide_core::error::ErrorKind::Io, message));
                }
                stream_error = Some(message);
                break;
            }
            Ok(None) => break,
            Ok(Some(chunk)) => chunk,
        };
        chunk_deadline = next_deadline(body_idle);
        if chunk.is_empty() {
            continue;
        }
        size += chunk.len();
        if let Some(writer) = redirect_writer.as_mut() {
            writer.write_chunk(&chunk).await?;
        } else if !raw_disabled && sink.history_raw.is_some() {
            if size > MAX_RAW_HISTORY_BODY {
                raw_writer = None;
                raw_disabled = true;
            } else {
                if let Some(writer) = raw_writer.as_mut() {
                    if let Err(e) = writer.write_chunk(&chunk).await {
                        tracing::warn!("http raw history: {}", e.message);
                        raw_writer = None;
                        raw_disabled = true;
                    }
                } else {
                    let crossed_cap = size > MAX_BODY;
                    let sniffed_binary = ct_class.is_none() && bytes.is_empty() && !chunk.is_empty() && {
                        let encoding =
                            content_type.as_deref().and_then(charset::from_content_type).unwrap_or(encoding_rs::UTF_8);
                        !charset::starts_as_text(encoding, &chunk[..chunk.len().min(4096)])
                    };
                    if (crossed_cap || sniffed_binary)
                        && let Some((dir, id)) = sink.history_raw
                    {
                        match RawHistoryWriter::open(dir.to_path_buf(), id.to_owned()).await {
                            Ok(mut writer) => {
                                let write_res = async {
                                    if !bytes.is_empty() {
                                        writer.write_chunk(&bytes).await?;
                                    }
                                    writer.write_chunk(&chunk).await
                                }
                                .await;
                                match write_res {
                                    Ok(()) => raw_writer = Some(writer),
                                    Err(e) => {
                                        tracing::warn!("http raw history: {}", e.message);
                                        raw_disabled = true;
                                    }
                                }
                            }
                            Err(e) => {
                                tracing::warn!("http raw history: {}", e.message);
                                raw_disabled = true;
                            }
                        }
                    }
                }
            }
        }
        let take = if !known_binary && bytes.len() < MAX_BODY {
            let take = chunk.len().min(MAX_BODY - bytes.len());
            bytes.extend_from_slice(&chunk[..take]);
            take
        } else {
            0
        };
        if let Some(emit) = on_event {
            if take > 0 {
                let slice = &chunk[..take];
                if matches!(body_kind, StreamBodyKind::Pending) {
                    let encoding =
                        content_type.as_deref().and_then(charset::from_content_type).unwrap_or(encoding_rs::UTF_8);
                    body_kind = if charset::starts_as_text(encoding, &slice[..slice.len().min(4096)]) {
                        StreamBodyKind::Text(charset::StreamDecoder::new(content_type.as_deref()))
                    } else {
                        StreamBodyKind::Binary
                    };
                }
                if let StreamBodyKind::Text(decoder) = &mut body_kind {
                    pending_text.push_str(&decoder.push(slice));
                }
            }
            pending_dirty = true;
            let due = last_emit.is_none_or(|at| at.elapsed() >= STREAM_FLUSH_INTERVAL)
                || pending_text.len() >= STREAM_FLUSH_BYTES;
            if due {
                emit_chunk(emit, &mut pending_text, &mut pending_dirty, &mut last_emit, size, kept(size, bytes.len()));
            }
        }
        // Past the history cap nothing is kept unless `>>` / `>>!` is writing the file.
        if redirect_writer.is_none() && size > MAX_RAW_HISTORY_BODY {
            capped = true;
            break;
        }
    }

    if let Some(emit) = on_event {
        if let StreamBodyKind::Text(decoder) = &mut body_kind {
            let tail = decoder.finish();
            if !tail.is_empty() {
                pending_text.push_str(&tail);
                pending_dirty = true;
            }
        }
        if pending_dirty {
            emit_chunk(emit, &mut pending_text, &mut pending_dirty, &mut last_emit, size, kept(size, bytes.len()));
        }
    }

    // Only a response received in full is kept on disk; the writers delete their files when dropped.
    let complete = !stopped && stream_error.is_none();
    if !complete {
        redirect_writer = None;
        raw_writer = None;
        raw_disabled = true;
    }
    let saved_to = match redirect_writer {
        Some(writer) => Some(IpcPath::from(writer.finish().await?)),
        None => None,
    };
    let is_textual = !known_binary && looks_textual(content_type.as_deref(), &bytes);
    // Catch an unknown-Content-Type binary body whose non-text bytes appeared after the first chunk.
    if saved_to.is_none()
        && raw_writer.is_none()
        && !raw_disabled
        && !is_textual
        && size <= MAX_RAW_HISTORY_BODY
        && let Some((dir, id)) = sink.history_raw
    {
        match RawHistoryWriter::open(dir.to_path_buf(), id.to_owned()).await {
            Ok(mut writer) => {
                if writer.write_chunk(&bytes).await.is_ok() {
                    raw_writer = Some(writer);
                }
            }
            Err(e) => tracing::warn!("http raw history: {}", e.message),
        }
    }
    let raw_body_saved = match raw_writer {
        Some(writer) => match writer.finish().await {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("http raw history: {}", e.message);
                false
            }
        },
        None => false,
    };

    let total = started.elapsed();
    let body = is_textual.then(|| charset::decode(content_type.as_deref(), &bytes));
    let (reported_size, size_at_least) = if capped {
        match declared_size {
            Some(len) => (len as f64, false),
            None => (size as f64, true),
        }
    } else {
        (size as f64, false)
    };
    Ok(StreamedResponse {
        response: HttpResponse {
            status: status.as_u16(),
            status_text,
            version,
            headers,
            content_type,
            redirects,
            body,
            size: reported_size,
            size_at_least,
            truncated: is_textual && size > bytes.len(),
            saved_to,
            raw_body_saved,
            stopped,
            ttfb_ms: ttfb.as_secs_f64() * 1000.0,
            total_ms: total.as_secs_f64() * 1000.0,
            grpc: None,
        },
        error: stream_error,
    })
}
