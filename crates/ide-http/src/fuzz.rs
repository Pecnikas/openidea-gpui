//! What the fuzz targets in `fuzz/` run, one function for each; the test replays their saved inputs.

use crate::curl::from_curl;
use crate::env::Environments;
use crate::parse;

pub fn http_file(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let _ = parse::parse(&text);
    let _ = parse::requests(&text);
}

pub fn curl(data: &[u8]) {
    if let Some(request) = from_curl(&String::from_utf8_lossy(data)) {
        let _ = parse::parse(&request);
    }
}

pub fn http_env(data: &[u8]) {
    if let Ok(environments) = Environments::from_json(&String::from_utf8_lossy(data), "") {
        for name in environments.names() {
            environments.variables(Some(&name));
        }
    }
}

/// A content type, a line break, then the body: cut anywhere, it reads the same.
pub fn charset(data: &[u8]) {
    let at = data.iter().position(|b| *b == b'\n').unwrap_or(data.len());
    let content_type = String::from_utf8_lossy(&data[..at]);
    let body = data.get(at + 1..).unwrap_or_default();
    crate::charset::decode(Some(&content_type), body);
    let read = |size: usize| {
        let mut decoder = crate::charset::StreamDecoder::new(Some(&content_type));
        let mut text: String = body.chunks(size).map(|chunk| decoder.push(chunk)).collect();
        text.push_str(&decoder.finish());
        text
    };
    assert_eq!(read(1), read(body.len().max(1)));
}

#[cfg(test)]
#[path = "../../../fuzz/replay.rs"]
mod replay;

#[test]
fn saved_inputs_are_read() {
    replay::replay(&[("http_file", http_file), ("curl", curl), ("http_env", http_env), ("charset", charset)]);
}

#[test]
fn deep_nesting_is_read_or_refused() {
    replay::nested(&[("http_file", http_file, 0), ("curl", curl, 0), ("http_env", http_env, 0)]);
}
