//! The dependency and build files of iOS projects: CocoaPods, fastlane and Swift packages.

use super::scan::{At, Kind};
use super::{Paints, Role, versions};
use ide_language::apple::{Paint, spm};
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

pub(super) fn ruby(found: Vec<(Range<usize>, Paint)>, text: &str, out: &mut Paints) {
    for (span, paint) in found {
        let role = match paint {
            Paint::Requirement => {
                versions::range(&text[span.clone()], span.start, out);
                continue;
            }
            Paint::Keyword => Role::Keyword,
            Paint::Lane => Role::Program,
            Paint::Action => Role::Marked,
            Paint::Option => Role::Argument,
            Paint::Package => Role::Package,
            Paint::Source => Role::Source,
            Paint::Variable => Role::Variable,
            Paint::Field => Role::Field,
        };
        out.push((span, role));
    }
}

/// The URLs and versions of the `.package(…)` lines; the rest of the manifest is Swift.
pub(super) fn package_swift(text: &str, out: &mut Paints) {
    static VERSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?:\bfrom:|\bexact:|\.exact\()\s*"([^"\n]*)"|"([^"\n]*)"\s*\.\.[<.]\s*"([^"\n]*)"?"#)
            .expect("a valid pattern")
    });
    let starts: Vec<usize> =
        text.split_inclusive('\n').scan(0, |at, line| Some(std::mem::replace(at, *at + line.len()))).collect();
    for asked in spm::parse_manifest(text) {
        let Some(line) = starts.get(asked.row as usize).copied() else { continue };
        let Some(at) = text[line..].find(&format!("\"{}\"", asked.location)).map(|i| line + i + 1) else { continue };
        // Two packages on one line: the second is after the first.
        if out.last().is_some_and(|(span, _)| span.end > at) {
            continue;
        }
        let after = at + asked.location.len();
        let name = at + asked.location.trim_end_matches('/').rfind(['/', ':']).map_or(0, |i| i + 1);
        let end = if asked.location.ends_with(".git") { after - ".git".len() } else { after };
        out.push((at..name, Role::Group));
        out.push((name..end.max(name), Role::Package));
        out.push((end.max(name)..after, Role::Group));
        let rest = &text[after..];
        let rest = &rest[..rest.find(".package(").unwrap_or(rest.len())];
        let rest = &rest[..rest.find(']').unwrap_or(rest.len())];
        for found in VERSION.captures_iter(rest) {
            for version in found.iter().skip(1).flatten() {
                versions::range(version.as_str(), after + version.start(), out);
            }
        }
    }
}

pub(super) fn resolved(text: &str, at: &At<'_>, out: &mut Paints) {
    if at.kind != Kind::String {
        return;
    }
    let is = |key: &str| at.is(&["pins", "[]", key]) || at.is(&["object", "pins", "[]", key]);
    let state = |key: &str| at.is(&["pins", "[]", "state", key]) || at.is(&["object", "pins", "[]", "state", key]);
    if is("identity") || is("package") {
        out.push((at.span.clone(), Role::Package));
    } else if is("location") || is("repositoryURL") {
        out.push((at.span.clone(), Role::Source));
    } else if state("version") {
        versions::range(&text[at.span.clone()], at.span.start, out);
    } else if state("branch") {
        out.push((at.span.clone(), Role::Release));
    } else if state("revision") || at.is(&["originHash"]) {
        out.push((at.span.clone(), Role::Muted));
    }
}
