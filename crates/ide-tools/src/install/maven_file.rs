//! One file of a Maven repository, checked against the checksum published beside it.

use super::sources::{parse_checksum, sha256_file};
use crate::Http;
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::path::Path;

/// What [`Http::get_text_or_empty_on_404`] answers for a missing file.
const MISSING: &str = "[]";

/// Downloads `url` to `dest`, which exists only once its bytes match the published SHA-256. Older releases have a
/// SHA-1 only; a file without either is refused. The checksum comes from the same host: it tells a damaged or
/// exchanged file, not a repository that lies.
pub fn fetch_maven_file(http: &Http, url: &str, dest: &Path, cancel: &CancellationToken) -> IdeResult<()> {
    let published = |kind: &str| http.get_text_or_empty_on_404(&format!("{url}.{kind}"), cancel);
    let unreadable = |kind: &str| IdeError::unavailable(format!("its published {kind} cannot be read"));
    let sha256 = published("sha256")?;
    let (kind, expected) = if sha256.trim() == MISSING {
        // `<hex>`, in some repositories followed by the name.
        let sha1 = published("sha1")?;
        if sha1.trim() == MISSING {
            return Err(IdeError::not_found("the repository has no such file, or no checksum for it"));
        }
        let sha1 = sha1.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
        if sha1.len() != 40 || !sha1.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(unreadable("checksum"));
        }
        ("SHA-1", sha1)
    } else {
        let name = url.rsplit('/').next().unwrap_or_default();
        ("SHA-256", parse_checksum(&sha256, name).ok_or_else(|| unreadable("SHA-256"))?)
    };
    let mut partial = dest.as_os_str().to_owned();
    partial.push(".part");
    let partial = Path::new(&partial);
    http.download(url, partial, None, cancel, &|_| {})?;
    let actual = if kind == "SHA-1" { sha1_file(partial)? } else { sha256_file(partial)? };
    if actual != expected {
        std::fs::remove_file(partial)?;
        return Err(IdeError::unavailable(format!("its {kind} is {actual}, not the published {expected}")));
    }
    Ok(std::fs::rename(partial, dest)?)
}

fn sha1_file(path: &Path) -> IdeResult<String> {
    use sha1::Digest;
    let mut hasher = sha1::Sha1::new();
    std::io::copy(&mut std::fs::File::open(path)?, &mut hasher)?;
    Ok(hex::encode(hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};

    const SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const SHA1: &str = "a9993e364706816aba3e25717850c26c9cd0d89d";

    /// The URL of `/lib.jar` on a server that has only `files`.
    fn serve(files: Vec<(&'static str, String)>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/lib.jar", listener.local_addr().unwrap());
        // Ends with the test process.
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
                let request = lines.next().unwrap_or_default();
                lines.take_while(|l| !l.is_empty()).for_each(drop);
                let found = files.iter().find(|(path, _)| request.split(' ').nth(1) == Some(path));
                let (status, body) = found.map_or(("404 Not Found", ""), |(_, body)| ("200 OK", body));
                let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(format!("{head}{body}").as_bytes());
            }
        });
        url
    }

    #[test]
    fn a_file_is_kept_only_when_it_matches_its_published_checksum() {
        if which::which("curl").is_err() {
            return ide_core::needs::skipped("curl", "curl is not installed");
        }
        let http = Http::new(&ide_core::tool_path::search_path()).unwrap().any_protocol();
        let (sha256, sha1, wrong) = ("/lib.jar.sha256", "/lib.jar.sha1", "0");
        for (jar, checksums, kept) in [
            ("abc", vec![(sha256, SHA256.to_owned())], true),
            ("abc", vec![(sha256, format!("{SHA256}  lib.jar\n"))], true),
            ("abc", vec![(sha1, SHA1.to_owned())], true),
            ("abd", vec![(sha256, SHA256.to_owned())], false),
            ("abd", vec![(sha1, SHA1.to_owned())], false),
            // The weaker one does not help when the other is there.
            ("abc", vec![(sha256, wrong.repeat(64)), (sha1, SHA1.to_owned())], false),
            ("abc", vec![(sha256, "<html>".to_owned()), (sha1, SHA1.to_owned())], false),
            ("abc", vec![], false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let dest = dir.path().join("lib.jar");
            let files = checksums.iter().cloned().chain([("/lib.jar", jar.to_owned())]).collect();
            let result = fetch_maven_file(&http, &serve(files), &dest, &CancellationToken::new());
            assert_eq!((result.is_ok(), dest.exists()), (kept, kept), "{jar} {checksums:?}: {result:?}");
            assert!(!dir.path().join("lib.jar.part").exists(), "{jar} {checksums:?}");
        }
    }

    /// A version of the project that the repository never had.
    #[test]
    fn a_file_that_is_not_there_is_reported_as_that() {
        if which::which("curl").is_err() {
            return ide_core::needs::skipped("curl", "curl is not installed");
        }
        let http = Http::new(&ide_core::tool_path::search_path()).unwrap().any_protocol();
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("lib.jar");
        let error = fetch_maven_file(&http, &serve(Vec::new()), &dest, &CancellationToken::new()).unwrap_err();
        assert_eq!(error.kind, ide_core::error::ErrorKind::NotFound, "{error:?}");
    }
}
