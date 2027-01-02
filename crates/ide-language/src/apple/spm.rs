//! Swift packages: what a `Package.swift` asks for and the versions `Package.resolved` pins.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A package that a manifest or an Xcode project depends on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageRequest {
    /// What SwiftPM calls it: the last part of its address, in lower case.
    pub identity: String,
    /// The address, the folder of a local package, or the id of a registry's.
    pub location: String,
    pub local: bool,
    /// `5.0.0 – Next Major`, `exactly 1.2.3`, `branch main`, as Xcode words it.
    pub requirement: String,
    pub row: u32,
}

/// A pin of `Package.resolved`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin {
    pub identity: String,
    pub location: String,
    pub version: Option<String>,
    pub branch: Option<String>,
    pub revision: Option<String>,
}

impl Pin {
    /// The version, else the branch, else the start of the revision.
    pub fn label(&self) -> String {
        let short = |r: &String| r.chars().take(SHORT_REVISION).collect();
        self.version
            .clone()
            .or_else(|| self.branch.clone())
            .or_else(|| self.revision.as_ref().map(short))
            .unwrap_or_default()
    }
}

/// As many characters of a commit as Git shows.
pub const SHORT_REVISION: usize = 7;

/// SwiftPM's identity of a package at `location`.
pub fn identity_of(location: &str) -> String {
    let location = location.trim_end_matches('/');
    let name = location.rsplit(['/', ':']).next().unwrap_or(location);
    name.strip_suffix(".git").unwrap_or(name).to_lowercase()
}

/// The pins of `Package.resolved`, in its versions 1, 2 and 3.
pub fn parse_resolved(text: &str) -> Vec<Pin> {
    let Ok(file) = serde_json::from_str::<Value>(text) else { return Vec::new() };
    let pins = file["pins"].as_array().or_else(|| file["object"]["pins"].as_array());
    let text = |v: &Value| v.as_str().map(str::to_owned);
    let pin = |p: &Value| {
        let location = text(&p["location"]).or_else(|| text(&p["repositoryURL"])).unwrap_or_default();
        let state = &p["state"];
        Pin {
            identity: text(&p["identity"]).unwrap_or_else(|| identity_of(&location)),
            version: text(&state["version"]),
            branch: text(&state["branch"]),
            revision: text(&state["revision"]).filter(|r| !r.is_empty()),
            location,
        }
    };
    pins.into_iter().flatten().map(pin).filter(|p| !p.identity.is_empty()).collect()
}

/// `text` with comments blanked and the contents of strings kept, byte for byte as long as before.
fn without_comments(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = bytes.to_vec();
    let (mut at, mut string) = (0, false);
    while at < bytes.len() {
        let rest = &bytes[at..];
        let blank = if string {
            match rest[0] {
                b'\\' => at += 1,
                b'"' | b'\n' => string = false,
                _ => {}
            }
            0
        } else if rest.starts_with(b"//") {
            rest.iter().position(|b| *b == b'\n').unwrap_or(rest.len())
        } else if rest.starts_with(b"/*") {
            rest.windows(2).skip(2).position(|w| w == b"*/").map_or(rest.len(), |end| end + 4)
        } else {
            string = rest[0] == b'"';
            0
        };
        for b in &mut out[at.min(bytes.len())..(at + blank).min(bytes.len())] {
            if *b != b'\n' {
                *b = b' ';
            }
        }
        at += blank.max(1);
    }
    String::from_utf8(out).unwrap_or_default()
}

/// The end of the call whose `(` is right before `from`.
fn call_end(text: &str, from: usize) -> usize {
    let (mut depth, mut string, mut escaped) = (1, false, false);
    for (i, c) in text[from..].char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if string => escaped = true,
            '"' => string = !string,
            '(' if !string => depth += 1,
            ')' if !string => {
                depth -= 1;
                if depth == 0 {
                    return from + i;
                }
            }
            _ => {}
        }
    }
    text.len()
}

fn string_after<'t>(body: &'t str, label: &str) -> Option<&'t str> {
    let rest = body.split_once(label)?.1.trim_start().strip_prefix('"')?;
    rest.split('"').next()
}

/// The strings of `body` with what stands between each and the next one.
fn strings(body: &str) -> Vec<(&str, &str)> {
    let parts: Vec<&str> = body.split('"').collect();
    (1..parts.len()).step_by(2).map(|i| (parts[i], parts.get(i + 1).copied().unwrap_or_default().trim())).collect()
}

fn requirement(body: &str) -> String {
    for (label, words) in [("branch", "branch"), ("revision", "revision"), ("exact", "exactly")] {
        for spelled in [format!("{label}:"), format!(".{label}(")] {
            if let Some(value) = string_after(body, &spelled) {
                return format!("{words} {value}");
            }
        }
    }
    if body.contains("upToNextMinor") {
        return string_after(body, "from:").map(|v| format!("{v} \u{2013} Next Minor")).unwrap_or_default();
    }
    if let Some(version) = string_after(body, "from:") {
        return format!("{version} \u{2013} Next Major");
    }
    let strings = strings(body);
    let range = strings.windows(2).find(|w| matches!(w[0].1, "..<" | "..."));
    range.map(|w| format!("{} {} {}", w[0].0, w[0].1, w[1].0)).unwrap_or_default()
}

/// The `.package(…)` lines of a manifest. The manifest is a program: what it computes is not seen.
pub fn parse_manifest(text: &str) -> Vec<PackageRequest> {
    if text.len() > super::MAX_BYTES {
        return Vec::new();
    }
    let code = without_comments(text);
    let mut out = Vec::new();
    for (at, call) in code.match_indices(".package(") {
        let from = at + call.len();
        let body = &code[from..call_end(&code, from)];
        let (location, local) =
            match (string_after(body, "url:"), string_after(body, "path:"), string_after(body, "id:")) {
                (Some(url), ..) => (url, false),
                (_, Some(path), _) => (path, true),
                (_, _, Some(id)) => (id, false),
                // `.package(name:…)` of a plugin or target dependency.
                _ => continue,
            };
        let after = body.split_once(location).map_or("", |(_, rest)| rest.trim_start_matches('"'));
        out.push(PackageRequest {
            identity: identity_of(location),
            location: location.to_owned(),
            local,
            requirement: if local { String::new() } else { requirement(after) },
            row: code[..at].matches('\n').count() as u32,
        });
    }
    out
}

/// The name a manifest gives its package.
pub fn manifest_name(text: &str) -> Option<String> {
    let code = without_comments(text);
    let body = code.split_once("Package(")?.1;
    string_after(body, "name:").map(str::to_owned)
}

/// A line of `swift package update --dry-run`: `~ swift-nio 2.1.0 -> swift-nio 2.2.0`.
pub fn parse_dry_run(output: &str) -> Vec<super::pods::Outdated> {
    let line = |line: &str| {
        let (left, right) = line.trim().strip_prefix("~ ")?.split_once(" -> ")?;
        let (name, current) = left.trim().split_once(' ')?;
        let to = right.trim().split_once(' ').map_or(right.trim(), |(_, version)| version);
        Some(super::pods::Outdated {
            name: name.to_lowercase(),
            current: current.to_owned(),
            allowed: to.to_owned(),
            latest: to.to_owned(),
        })
    };
    output.lines().filter_map(line).collect()
}
