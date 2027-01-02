//! go.mod, go.work and go.sum.

use super::{Paints, Role};
use regex::Regex;
use std::sync::LazyLock;

/// The lines of a text and where each starts, without their ends.
fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut start = 0;
    text.split_inclusive('\n').map(move |line| {
        let at = start;
        start += line.len();
        (at, line.trim_end_matches(['\r', '\n']))
    })
}

/// A version of a module. The time and the commit in `v0.0.0-20230817173708-d852ddb80c63` and the `+incompatible` after
/// a version say nothing to a reader.
fn version(word: &str, at: usize, out: &mut Paints) {
    static TAIL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[-.]\d{14}-[0-9a-f]{12}(?:\+incompatible)?$|\+incompatible$").expect("a valid pattern")
    });
    let tail = TAIL.find(word).map_or(word.len(), |m| m.start());
    out.push((at..at + tail, Role::Version));
    out.push((at + tail..at + word.len(), Role::Muted));
}

/// A module path: its host, and the owner where the host has many, are apart from the name.
fn path(word: &str, at: usize, out: &mut Paints) {
    const WITH_OWNERS: &[&str] =
        &["github.com", "gitlab.com", "bitbucket.org", "codeberg.org", "golang.org", "gitee.com"];
    let bare = word.trim_start_matches(['"', '`']);
    let lead = word.len() - bare.len();
    let host = bare.split('/').next().unwrap_or_default();
    let parts = if WITH_OWNERS.contains(&host) { 2 } else { 1 };
    let group =
        bare.match_indices('/').nth(parts - 1).filter(|_| host.contains('.')).map_or(0, |(end, _)| lead + end + 1);
    out.push((at..at + group, Role::Group));
    out.push((at + group..at + word.len(), Role::Package));
}

/// The place of `module` in the text of a go.mod.
pub(super) fn place(text: &str, module: &str) -> Option<crate::value::Span> {
    lines(text).find_map(|(start, line)| {
        let code = line.split("//").next().unwrap_or_default();
        let word = code.split_whitespace().find(|word| word.trim_matches(['"', '`']) == module)?;
        let at = start + (word.as_ptr() as usize - line.as_ptr() as usize);
        Some(at..at + word.len())
    })
}

/// Directives (`tool` since Go 1.24, `ignore` since Go 1.25), module paths and versions.
pub(super) fn module(text: &str, out: &mut Paints) {
    const KEYWORDS: &[&str] =
        &["module", "go", "toolchain", "godebug", "require", "replace", "exclude", "retract", "tool", "ignore", "use"];
    // v1.2.3, 1.22, v0.0.0-2023…, v4.4.0+incompatible, and Go releases: 1.26rc1, go1.26.0.
    static VERSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^(?:v?[0-9]+(?:\.[0-9]+)*(?:[+-][a-zA-Z0-9_.-]+)*|(?:go)?[0-9]+\.[0-9]+(?:\.[0-9]+)?(?:[a-z]+[0-9]+)?(?:-[\w.-]+)?)$",
        )
        .expect("a valid pattern")
    });
    static STRING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"^(?:"(?:[^"\\]|\\.)*"|`[^`]*`)"#).expect("a valid pattern"));
    let (mut block, mut word_of): (bool, &str) = (false, "");
    for (start, line) in lines(text) {
        if !block {
            word_of = "";
        }
        // After a module path: a version, not another directive.
        let mut path = false;
        let mut at = 0;
        while let Some(c) = line[at..].chars().next() {
            let rest = &line[at..];
            let here = start + at;
            let len = match c {
                _ if c.is_whitespace() => c.len_utf8(),
                '/' if rest.starts_with("//") => {
                    out.push((here..here + rest.len(), Role::Comment));
                    rest.len()
                }
                '=' if rest.starts_with("=>") => {
                    path = false;
                    out.push((here..here + 2, Role::Range));
                    2
                }
                '(' | ')' | '[' | ']' | ',' => {
                    if matches!(c, '(' | ')') {
                        block = c == '(';
                    }
                    out.push((here..here + 1, Role::Separator));
                    1
                }
                _ => {
                    let quoted = STRING.find(rest).map(|m| m.len());
                    let bare = || rest.find(|c: char| c.is_whitespace() || "()[],".contains(c)).unwrap_or(rest.len());
                    let len = quoted.unwrap_or_else(|| bare().min(rest.find("//").unwrap_or(rest.len())));
                    let word = &rest[..len];
                    let bare_word = word.trim_matches(['"', '`']);
                    let local = bare_word == "." || bare_word == ".." || bare_word.starts_with(['/', '\\']);
                    let role = if quoted.is_none() && !path && word_of.is_empty() && KEYWORDS.contains(&word) {
                        word_of = word;
                        Some(Role::Keyword)
                    } else if quoted.is_none() && VERSION.is_match(word) {
                        path = false;
                        version(word, here, out);
                        None
                    } else if word_of.is_empty() {
                        None
                    } else {
                        path = true;
                        let folder = local || bare_word.starts_with("./") || bare_word.starts_with("../");
                        match word_of {
                            "godebug" | "toolchain" => Some(Role::Text),
                            _ if folder || matches!(word_of, "use" | "ignore") => Some(Role::Source),
                            _ => {
                                self::path(word, here, out);
                                None
                            }
                        }
                    };
                    out.extend(role.map(|role| (here..here + len, role)));
                    len
                }
            };
            at += len;
        }
    }
}

/// A module has two lines for each version: the name stands out on its first one only.
pub(super) fn sums(text: &str, out: &mut Paints) {
    let mut last = "";
    for (start, line) in lines(text) {
        let mut at = 0;
        for (n, word) in line.split(' ').enumerate() {
            let here = start + at;
            at += word.len() + 1;
            match n {
                0 => {
                    if word == last {
                        out.push((here..here + word.len(), Role::Muted));
                    } else {
                        path(word, here, out);
                    }
                    last = word;
                }
                1 => {
                    let own = word.strip_suffix("/go.mod").unwrap_or(word);
                    version(own, here, out);
                    out.push((here + own.len()..here + word.len(), Role::Muted));
                }
                _ => out.push((here..here + word.len(), Role::Muted)),
            }
        }
    }
}
