//! Reading a settings script.

use crate::gradle::script::literal;
use ide_core::gradle::strip_comments;
use std::collections::BTreeMap;

/// Quoted string literals in `s`.
pub(super) fn literals(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(start) = rest.find(['"', '\'']) {
        let Some((value, used)) = literal(&rest[start..]) else { break };
        out.push(value);
        rest = &rest[start + used..];
    }
    out
}

/// Arguments of `include(...)` (Kotlin) or `include 'a', 'b'` (Groovy, continued
/// over lines that end with a comma).
fn include_args(after: &str) -> Vec<String> {
    if let Some(inner) = after.trim_start().strip_prefix('(') {
        return literals(&inner[..inner.find(')').unwrap_or(inner.len())]);
    }
    let mut out = Vec::new();
    for line in after.lines() {
        out.extend(literals(line));
        if !line.trim_end().ends_with(',') {
            break;
        }
    }
    out
}

/// What a settings script declares, read statically.
#[derive(Debug, Default, PartialEq)]
pub struct Settings {
    pub name: Option<String>,
    /// Included project paths (`:app`), in declaration order.
    pub includes: Vec<String>,
    /// Project directories that differ from the default `<path>` under the build
    /// dir, relative to it: `includeFlat` siblings and literal `projectDir = file(..)`.
    pub dirs: BTreeMap<String, String>,
}

/// The included projects, root project name and directory overrides of a settings script.
/// Interpolated (`"$m"`) names and directories cannot be read without Gradle and are skipped.
pub fn parse_settings(text: &str) -> Settings {
    let text = strip_comments(text);
    let mut s = Settings::default();
    for (i, _) in text.match_indices("rootProject.name") {
        let line = text[i + "rootProject.name".len()..].lines().next().unwrap_or_default();
        if let Some(n) = literals(line).into_iter().next() {
            s.name = Some(n);
        }
    }
    let mut from = 0;
    while let Some(i) = text[from..].find("include") {
        let at = from + i;
        from = at + "include".len();
        let flat = text[from..].starts_with("Flat");
        if flat {
            from += "Flat".len();
        }
        let before_ok = at == 0 || !text[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '.');
        let after = &text[from..];
        let after_ok = after.starts_with(|c: char| c == '(' || c.is_whitespace());
        if !before_ok || !after_ok {
            continue;
        }
        for p in include_args(after).into_iter().filter(|p| !p.contains('$')) {
            let path = if p.starts_with(':') { p } else { format!(":{p}") };
            if path.len() <= 1 {
                continue;
            }
            // `includeFlat 'a'` is the sibling directory `../a` of the root project.
            if flat {
                s.dirs.insert(path.clone(), format!("../{}", path.trim_start_matches(':')));
            }
            if !s.includes.contains(&path) {
                s.includes.push(path);
            }
        }
    }
    // `project(':a').projectDir = file('../a')`; a later assignment wins, as in Gradle.
    for line in text.lines() {
        let Some((left, right)) = line.split_once(".projectDir") else { continue };
        let Some(right) = right.trim_start().strip_prefix('=') else { continue };
        let Some(arg) = right.trim_start().strip_prefix("file") else { continue };
        let (Some(path), Some(dir)) = (
            left.rsplit_once("project").map(|(_, p)| literals(p)).and_then(|l| l.into_iter().next()),
            literals(arg).into_iter().next(),
        ) else {
            continue;
        };
        if !path.contains('$') && !dir.contains('$') {
            let path = if path.starts_with(':') { path } else { format!(":{path}") };
            s.dirs.insert(path, dir);
        }
    }
    s
}
