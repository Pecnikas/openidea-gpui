//! A prompt as the CLI takes it, with its attachments.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(super) fn build_prompt_payload(session_id: &str, blocks: &[Value]) -> (String, Vec<Value>, Vec<PathBuf>) {
    let mut text_parts = Vec::new();
    let mut attachments = Vec::new();
    let mut temp_files = Vec::new();

    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(t) = block.get("text").and_then(Value::as_str).filter(|t| !t.is_empty()) {
                    text_parts.push(t.to_owned());
                }
            }
            Some("resource") => {
                if let (Some(blob), Some(mime)) = (
                    block.pointer("/resource/blob").and_then(Value::as_str).filter(|b| !b.is_empty()),
                    block.pointer("/resource/mimeType").and_then(Value::as_str).filter(|m| !m.is_empty()),
                ) {
                    let display_name = block
                        .pointer("/resource/uri")
                        .and_then(Value::as_str)
                        .and_then(file_path_from_uri)
                        .and_then(|p| Path::new(&p).file_name().and_then(|n| n.to_str()).map(str::to_owned))
                        .unwrap_or_else(|| "attachment".to_owned());
                    attachments.push(json!({
                        "type": "blob",
                        "data": blob,
                        "mimeType": mime,
                        "displayName": display_name,
                    }));
                } else if let Some(uri) = block.pointer("/resource/uri").and_then(Value::as_str)
                    && let Some(path) = file_path_from_uri(uri)
                {
                    let kind = if Path::new(&path).is_dir() { "directory" } else { "file" };
                    attachments.push(json!({ "type": kind, "path": path }));
                } else if let Some(t) =
                    block.pointer("/resource/text").and_then(Value::as_str).filter(|t| !t.is_empty())
                {
                    text_parts.push(t.to_owned());
                }
            }
            Some("resource_link") => {
                if let Some(uri) = block.get("uri").and_then(Value::as_str)
                    && let Some(path) = file_path_from_uri(uri)
                {
                    let kind = if Path::new(&path).is_dir() { "directory" } else { "file" };
                    attachments.push(json!({ "type": kind, "path": path }));
                }
            }
            Some("image") => {
                if let (Some(mime), Some(data)) =
                    (block.get("mimeType").and_then(Value::as_str), block.get("data").and_then(Value::as_str))
                    && let Some(saved) = write_temp_image(session_id, mime, data)
                {
                    let path_str = saved.to_string_lossy().into_owned();
                    let name = saved.file_name().and_then(|n| n.to_str()).unwrap_or("image").to_owned();
                    // Copilot takes one text prompt and a separate attachments array.
                    if let Some(number) = block.pointer("/_meta/openideaImageNumber").and_then(Value::as_u64) {
                        text_parts.push(format!("[Image #{number}: {name}]"));
                    }
                    attachments.push(json!({ "type": "file", "path": path_str, "displayName": name }));
                    temp_files.push(saved);
                }
            }
            _ => {}
        }
    }
    (text_parts.join("\n\n"), attachments, temp_files)
}

pub(super) fn file_path_from_uri(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let decoded = percent_decode(rest);
    if cfg!(windows)
        && let Some(stripped) = decoded.strip_prefix('/')
        && stripped.as_bytes().get(1) == Some(&b':')
    {
        return Some(stripped.to_owned());
    }
    Some(decoded)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn write_temp_image(session_id: &str, mime: &str, base64_data: &str) -> Option<PathBuf> {
    let ext = match mime {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "png",
    };
    let bytes = crate::acp::normalize_base64(base64_data);
    if bytes.is_empty() {
        return None;
    }
    let dir = ide_core::private_temp::dir("copilot").ok()?;
    let safe_sid: String = session_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    let file = dir.join(format!("{safe_sid}-{}.{ext}", uuid::Uuid::new_v4().simple()));
    std::fs::write(&file, &bytes).ok()?;
    Some(file)
}

pub(super) fn cleanup_files(files: &[PathBuf]) {
    for f in files {
        let _ = std::fs::remove_file(f);
    }
}
