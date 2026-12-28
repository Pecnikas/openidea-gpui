//! The name a saved response is offered under.

use reqwest::Url;

/// The leaf of `raw`, without a folder or a character some file system refuses.
fn sanitized(raw: &str) -> Option<String> {
    let leaf = raw.trim().rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String =
        leaf.chars().map(|c| if c.is_control() || "<>:\"|?*".contains(c) { '_' } else { c }).collect();
    let clean = clean.trim();
    (!clean.is_empty() && clean != "." && clean != "..").then(|| clean.to_owned())
}

/// `%E6%8A%A5` as text; `None` when the bytes are no UTF-8.
fn percent_decoded(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let digit = |at: usize| bytes.get(at).and_then(|b| (*b as char).to_digit(16));
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        match (bytes[at], digit(at + 1), digit(at + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                at += 3;
            }
            (byte, ..) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// The parameters of a header value after its first part, quotes removed.
fn parameters(value: &str) -> Vec<(String, String)> {
    let mut parts = vec![String::new()];
    let (mut quoted, mut escaped) = (false, false);
    for c in value.chars() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => {
                escaped = true;
                continue;
            }
            '"' => {
                quoted = !quoted;
                continue;
            }
            ';' if !quoted => {
                parts.push(String::new());
                continue;
            }
            _ => {}
        }
        parts.last_mut().expect("never empty").push(c);
    }
    let pair = |p: &String| p.split_once('=').map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_owned()));
    parts.iter().skip(1).filter_map(pair).collect()
}

/// The file name of a `Content-Disposition` header: `filename*=` (RFC 5987), else `filename=`.
pub fn of_disposition(headers: &[(String, String)]) -> Option<String> {
    let (_, header) = headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("content-disposition"))?;
    let parameters = parameters(header);
    let value = |name: &str| parameters.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());
    let extended = value("filename*").and_then(|v| {
        let encoded = v.splitn(3, '\'').nth(2).unwrap_or(v);
        sanitized(&percent_decoded(encoded).unwrap_or_else(|| encoded.to_owned()))
    });
    extended.or_else(|| sanitized(value("filename")?))
}

fn extension(content_type: Option<&str>) -> &'static str {
    let essence = content_type.unwrap_or_default().split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    match essence.as_str() {
        "application/pdf" => "pdf",
        "application/zip" => "zip",
        "application/gzip" | "application/x-gzip" => "gz",
        "application/x-tar" => "tar",
        "application/x-7z-compressed" => "7z",
        "application/x-rar-compressed" => "rar",
        "application/wasm" => "wasm",
        "application/msword" => "doc",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => "docx",
        "application/vnd.ms-excel" => "xls",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "xlsx",
        "application/vnd.ms-powerpoint" => "ppt",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => "pptx",
        "text/html" => "html",
        "text/csv" => "csv",
        "text/css" => "css",
        "text/javascript" | "application/javascript" => "js",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "image/x-icon" => "ico",
        "audio/mpeg" => "mp3",
        "audio/wav" => "wav",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        e if e.ends_with("/json") || e.ends_with("+json") => "json",
        e if e.ends_with("/xml") || e.ends_with("+xml") => "xml",
        e if e.starts_with("text/") => "txt",
        _ => "bin",
    }
}

/// The file name to offer for a response: that of `Content-Disposition`, else a last part of the URL's path that
/// has an extension, else `response` with the extension of its type.
pub fn suggested(url: &str, headers: &[(String, String)], content_type: Option<&str>) -> String {
    let of_url = || {
        let url: Url = url.parse().ok()?;
        let last = url.path_segments()?.rfind(|s| !s.is_empty())?;
        let name = sanitized(&percent_decoded(last).unwrap_or_else(|| last.to_owned()))?;
        let (stem, extension) = name.rsplit_once('.')?;
        let short = (1..=10).contains(&extension.len()) && extension.bytes().all(|b| b.is_ascii_alphanumeric());
        (short && !stem.is_empty()).then_some(name)
    };
    of_disposition(headers).or_else(of_url).unwrap_or_else(|| format!("response.{}", extension(content_type)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disposition(value: &str) -> Option<String> {
        of_disposition(&[("Content-Disposition".into(), value.into())])
    }

    #[test]
    fn the_name_of_the_header_is_a_leaf_of_a_path() {
        assert_eq!(disposition("attachment; filename*=UTF-8''%E6%8A%A5%E5%91%8A.pdf").as_deref(), Some("报告.pdf"));
        assert_eq!(disposition(r#"attachment; filename="../../evil.zip""#).as_deref(), Some("evil.zip"));
        assert_eq!(disposition(r#"attachment; filename="a;b \"c\".txt""#).as_deref(), Some("a;b _c_.txt"));
        assert_eq!(disposition(r#"attachment; filename="..""#), None);
        assert_eq!(disposition("inline"), None);
    }

    #[test]
    fn without_the_header_the_url_and_the_type_name_the_file() {
        let name = |url, content_type| suggested(url, &[], Some(content_type));
        let binary = "application/octet-stream";
        assert_eq!(name("https://e.test/files/archive.tar.gz?token=1", binary), "archive.tar.gz");
        assert_eq!(name("https://e.test/export", "application/pdf"), "response.pdf");
        assert_eq!(name("https://e.test/export", "application/problem+json; charset=utf-8"), "response.json");
        assert_eq!(name("https://e.test/", binary), "response.bin");
    }
}
