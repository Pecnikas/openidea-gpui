//! A request with its variables filled in and its files read.

use super::{PreparedRequest, Substitution};
use crate::body::RequestBody;
use crate::charset;
use crate::client::with_scheme;
use crate::env::{Environments, Resolver};
use crate::parse::{BodyPart, RawRequest};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ide_core::{IdeError, IdeResult};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Request headers not re-sent to a redirect on another host. IntelliJ's HTTP
/// Client strips the same set and restores it when the redirect stays on the
/// original host.
pub(super) const SENSITIVE_HEADERS: [&str; 5] =
    ["authorization", "cookie", "cookie2", "www-authenticate", "proxy-authorization"];

/// Substitutes variables and reads `< file` includes (relative to the request
/// file's folder). Fails on unresolved variables.
pub fn prepare(
    raw: &RawRequest,
    file_vars: &[(String, String)],
    envs: &Environments,
    env: Option<&str>,
    globals: &HashMap<String, String>,
    base_dir: Option<&Path>,
) -> IdeResult<PreparedRequest> {
    let request_vars = HashMap::new();
    let dynamic = Rc::new(RefCell::new(HashMap::new()));
    Ok(prepare_with(
        raw,
        &Substitution {
            budget: Default::default(),
            file_vars,
            envs,
            env,
            globals,
            base_dir,
            request_vars: &request_vars,
            dynamic: &dynamic,
            overrides: &[],
        },
    )?
    .0)
}

pub(crate) fn prepare_with(
    raw: &RawRequest,
    sub: &Substitution<'_>,
) -> IdeResult<(PreparedRequest, Option<(String, bool)>)> {
    let resolver = resolver_for(sub, raw);
    let mut missing = BTreeSet::new();
    let url = resolver.substitute(&raw.block.url, &mut missing);
    let mut headers = substituted_headers(raw, &resolver, &mut missing);
    resolver.budget.check()?;
    let body = fill_body(&raw.body, &headers, &resolver, sub.base_dir, &mut missing, false)?;
    let redirect = raw.response_redirect.as_ref().map(|r| (resolver.substitute(&r.path, &mut missing), r.overwrite));
    resolver.budget.check()?;
    if !missing.is_empty() {
        let names: Vec<_> = missing.into_iter().collect();
        let hint = if sub.env.is_none() { " (no environment selected)" } else { "" };
        return Err(IdeError::invalid(format!("unresolved variable(s): {}{hint}", names.join(", "))));
    }
    let url = finalize_url(&url, &headers)?;
    // A gRPC body is the message as JSON, not what goes on the wire.
    if !raw.body.is_empty() && raw.block.method != crate::grpc::METHOD {
        infer_json_content_type(raw, &mut headers, &body);
    }
    Ok((
        PreparedRequest {
            name: raw.block.name.clone(),
            method: raw.block.method.clone(),
            url,
            headers,
            body: (!raw.body.is_empty()).then_some(body),
        },
        redirect,
    ))
}

/// Infers `Content-Type: application/json` for a headerless inline JSON object or array body
/// that parses as valid JSON; invalid bodies and explicit headers are always sent as written.
fn infer_json_content_type(raw: &RawRequest, headers: &mut Vec<(String, String)>, body: &RequestBody) {
    if headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        || raw.block.method.eq_ignore_ascii_case("GRAPHQL")
        || raw.body.iter().any(|p| matches!(p, BodyPart::File(_)))
    {
        return;
    }
    let text = body.display();
    if matches!(text.trim_start().as_bytes().first(), Some(b'{' | b'['))
        && serde_json::from_str::<serde::de::IgnoredAny>(&text).is_ok()
    {
        headers.push(("Content-Type".to_owned(), "application/json".to_owned()));
    }
}

fn resolver_for<'a>(sub: &'a Substitution<'_>, raw: &RawRequest) -> Resolver<'a> {
    Resolver {
        file_vars: sub.file_vars,
        env: Rc::new(sub.envs.variables(sub.env)),
        globals: sub.globals,
        request_vars: sub.request_vars,
        env_first: sub.env.is_some(),
        dynamic: (!raw.pre_scripts.is_empty()).then(|| Rc::clone(sub.dynamic)),
        overrides: sub.overrides,
        budget: Rc::clone(&sub.budget),
    }
}

/// The body `request.body.tryGetSubstituted()` returns: what will be sent, with
/// non-UTF-8 file bytes shown as U+FFFD. Unknown `{{name}}` stay as written.
pub(crate) fn preview_substituted_body(
    body: &[BodyPart],
    headers: &[(String, String)],
    resolver: &Resolver<'_>,
    base_dir: Option<&Path>,
) -> Result<String, String> {
    if body.is_empty() {
        return Ok(String::new());
    }
    let mut missing = BTreeSet::new();
    let headers = preview_dependency(headers, "content-type", resolver);
    let filled = fill_body(body, &headers, resolver, base_dir, &mut missing, true).map_err(|e| e.message)?;
    Ok(filled.display())
}

/// Header value as it will be sent, including `Authorization: Basic` encoding.
pub(crate) fn preview_header(name: &str, value: &str, resolver: &Resolver<'_>) -> String {
    let mut missing = BTreeSet::new();
    preview_header_missing(name, value, resolver, &mut missing)
}

/// URL as it will be sent. A relative URL without a `Host` header stays substituted.
pub(crate) fn preview_url(raw_url: &str, raw_headers: &[(String, String)], resolver: &Resolver<'_>) -> String {
    let mut missing = BTreeSet::new();
    let url = resolver.substitute(raw_url, &mut missing);
    if !url.starts_with('/') {
        return with_scheme(&url);
    }
    let headers = preview_dependency(raw_headers, "host", resolver);
    finalize_url(&url, &headers).unwrap_or(url)
}

fn preview_dependency(headers: &[(String, String)], name: &str, resolver: &Resolver<'_>) -> Vec<(String, String)> {
    headers
        .iter()
        .take_while(|_| resolver.budget.active())
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(key, value)| (key.clone(), preview_header(key, value, resolver)))
        .into_iter()
        .collect()
}

fn preview_header_missing(name: &str, value: &str, resolver: &Resolver<'_>, missing: &mut BTreeSet<String>) -> String {
    let mut substitute = |text: &str| resolver.substitute(text, missing);
    if name.eq_ignore_ascii_case("authorization")
        && let Some(basic) = basic_credentials(value, &mut substitute, &resolver.budget)
    {
        return basic;
    }
    substitute(value)
}

fn substituted_headers(
    raw: &RawRequest,
    resolver: &Resolver<'_>,
    missing: &mut BTreeSet<String>,
) -> Vec<(String, String)> {
    raw.headers
        .iter()
        .take_while(|(k, _)| resolver.budget.charge(k.len() + size_of::<(String, String)>()))
        .map(|(k, v)| (k.clone(), preview_header_missing(k, v, resolver, missing)))
        .collect()
}

fn finalize_url(url: &str, headers: &[(String, String)]) -> IdeResult<String> {
    if url.starts_with('/') {
        match headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("host")) {
            Some((_, host)) => Ok(format!("http://{host}{url}")),
            None => Err(IdeError::invalid(format!("relative URL {url} needs a Host header"))),
        }
    } else {
        Ok(with_scheme(url))
    }
}

fn media_type(headers: &[(String, String)]) -> String {
    let content_type = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| v.to_ascii_lowercase())
        .unwrap_or_default();
    content_type.split(';').next().unwrap_or_default().trim().to_owned()
}

fn fill_body(
    raw: &[BodyPart],
    headers: &[(String, String)],
    resolver: &Resolver<'_>,
    base_dir: Option<&Path>,
    missing: &mut BTreeSet<String>,
    lossy_files: bool,
) -> IdeResult<RequestBody> {
    let media = media_type(headers);
    let form;
    let (parts, eol): (&[BodyPart], &str) = if media == "application/x-www-form-urlencoded" {
        form = form_parts(raw, &resolver.budget)?;
        (&form, "")
    } else if media.starts_with("multipart/") {
        // Multipart bodies delimit parts with CRLF per RFC 2046 §5.1; joining
        // with bare LF leaves servers (e.g. Tomcat) unable to find the boundary.
        (raw, "\r\n")
    } else {
        (raw, "\n")
    };
    let mut body = RequestBody::default();
    for (i, part) in parts.iter().enumerate() {
        resolver.budget.check()?;
        if i > 0 {
            resolver.budget.charge(eol.len());
            body.push_text(eol);
        }
        match part {
            BodyPart::Text(t) => {
                let text = resolver.substitute(t, missing);
                resolver.budget.check()?;
                body.push_text(&text);
            }
            BodyPart::File(p) => {
                let written = resolver.substitute(p, missing);
                let path = match base_dir {
                    Some(d) if Path::new(&written).is_relative() => d.join(&written),
                    _ => PathBuf::from(&written),
                };
                let bytes = resolver.budget.read(&path)?;
                if lossy_files {
                    let text = String::from_utf8_lossy(&bytes);
                    resolver.budget.charge(text.len() - bytes.len());
                    resolver.budget.check()?;
                    body.push_text(&text);
                } else {
                    body.push_file(&written, bytes);
                }
            }
        }
    }
    Ok(body)
}

/// `Basic user password` encoded for the wire, as IntelliJ's HTTP Client does. Split before
/// substitution: the value of a variable may contain spaces.
fn basic_credentials(
    value: &str,
    mut substitute: impl FnMut(&str) -> String,
    budget: &crate::script::budget::Budget,
) -> Option<String> {
    let mut words = vec![String::new()];
    let mut rest = value;
    let mut unmatched = false;
    while let Some(c) = rest.chars().next() {
        if words.len() > 3 || !budget.active() {
            return None;
        }
        let variable = if !unmatched && rest.starts_with("{{") {
            let end = rest.find("}}");
            unmatched = end.is_none();
            end.map(|end| end + 2)
        } else {
            None
        };
        let (text, after) = rest.split_at(variable.unwrap_or(c.len_utf8()));
        rest = after;
        match words.last_mut() {
            Some(word) if !c.is_whitespace() => word.push_str(text),
            Some(word) if word.is_empty() => {}
            _ => words.push(String::new()),
        }
    }
    let [scheme, user, password] = words.as_slice() else { return None };
    if !substitute(scheme).eq_ignore_ascii_case("basic") {
        return None;
    }
    let user = substitute(user);
    let password = substitute(password);
    let len = user.len() + 1 + password.len();
    if !budget.charge(6 + len.div_ceil(3) * 4) {
        return Some(String::new());
    }
    Some(format!("Basic {}", STANDARD.encode(format!("{user}:{password}"))))
}

/// A form's body lines, to be joined with nothing between them. Forms are laid out one parameter
/// per line with spaces around `=` and `&` (`key1 = value1 &`, then `key2 = value2`, as IntelliJ
/// IDEA's "Put form-urlencoded parameters on separate lines" writes them), so each run of text
/// lines drops the whitespace around every `&` and the first `=` of a parameter. Whitespace inside
/// names and values, variable values and included files are sent as they are.
fn form_parts(parts: &[BodyPart], budget: &crate::script::budget::Budget) -> IdeResult<Vec<BodyPart>> {
    let mut runs: Vec<BodyPart> = Vec::new();
    for part in parts {
        budget.check()?;
        match (runs.last_mut(), part) {
            (Some(BodyPart::Text(run)), BodyPart::Text(line)) => {
                run.push('\n');
                run.push_str(line);
            }
            _ => runs.push(part.clone()),
        }
    }
    for run in &mut runs {
        if let BodyPart::Text(text) = run {
            let mut trimmed = String::new();
            for (i, parameter) in text.split('&').enumerate() {
                budget.check()?;
                if i != 0 {
                    trimmed.push('&');
                }
                if let Some((name, value)) = parameter.split_once('=') {
                    trimmed.push_str(name.trim_ascii());
                    trimmed.push('=');
                    trimmed.push_str(value.trim_ascii());
                } else {
                    trimmed.push_str(parameter.trim_ascii());
                }
            }
            *text = trimmed;
        }
    }
    Ok(runs)
}

/// Header-only content-type classification: `Some(true)` for text, `Some(false)` for known
/// binary, `None` when the first body bytes decide.
pub(super) fn classify_content_type(content_type: Option<&str>) -> Option<bool> {
    let ct = content_type?.to_ascii_lowercase();
    if ct.starts_with("text/")
        || ["json", "xml", "html", "javascript", "x-www-form-urlencoded", "yaml", "csv", "graphql"]
            .iter()
            .any(|k| ct.contains(k))
    {
        return Some(true);
    }
    if ct.starts_with("image/")
        || ct.starts_with("audio/")
        || ct.starts_with("video/")
        || ct.starts_with("font/")
        || ct.contains("octet-stream")
        || [
            "application/pdf",
            "application/zip",
            "application/gzip",
            "application/x-gzip",
            "application/x-tar",
            "application/x-7z-compressed",
            "application/x-rar-compressed",
            "application/wasm",
            "application/msword",
            "application/vnd.",
        ]
        .iter()
        .any(|k| ct.starts_with(k))
    {
        return Some(false);
    }
    None
}

pub(super) fn looks_textual(content_type: Option<&str>, bytes: &[u8]) -> bool {
    if let Some(textual) = classify_content_type(content_type) {
        return textual;
    }
    // Valid text in the declared encoding (UTF-8 when none) up to a possibly cut last character.
    let encoding = content_type.and_then(charset::from_content_type).unwrap_or(encoding_rs::UTF_8);
    charset::starts_as_text(encoding, &bytes[..bytes.len().min(4096)])
}
