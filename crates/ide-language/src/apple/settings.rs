//! The colours of Xcode's own text files: `.xcconfig`, `.strings` and `project.pbxproj`.

use super::plist::{self, Kind};
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

type Paint = (Range<usize>, &'static str);

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("a valid pattern")
}

/// Cuts `found`, which is in order, out of `from..to` and gives the rest the name `plain`.
fn around(from: usize, to: usize, found: impl Iterator<Item = Paint>, plain: &'static str, out: &mut Vec<Paint>) {
    let mut at = from;
    for (range, name) in found {
        out.push((at..range.start, plain));
        at = range.end;
        out.push((range, name));
    }
    out.push((at..to, plain));
}

/// Build settings: `#include`, `NAME[sdk=iphoneos*] = value $(OTHER)`.
pub fn xcconfig(text: &str) -> Vec<Paint> {
    static SETTING: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(\s*)([A-Za-z_]\w*)((?:\[[^\]=]*=[^\]]*\])*)\s*(=)"));
    static INCLUDE: LazyLock<Regex> = LazyLock::new(|| pattern(r#"^\s*(#include\??)\s*("[^"]*"?)?"#));
    static VALUE: LazyLock<Regex> =
        LazyLock::new(|| pattern(r"(\$\(inherited\)|\$\{inherited\})|(\$\([^()]*\)|\$\{[^{}]*\})|\b(YES|NO)\b"));
    let mut out = Vec::new();
    let mut start = 0;
    for whole in text.split_inclusive('\n') {
        let line = whole.trim_end_matches(['\r', '\n']);
        // `https:/$()/host` is how a value keeps its slashes, so every `//` starts a comment.
        let code = &line[..line.find("//").unwrap_or(line.len())];
        if let Some(found) = INCLUDE.captures(code) {
            out.extend(found.get(1).map(|m| (start + m.start()..start + m.end(), "preproc")));
            out.extend(found.get(2).map(|m| (start + m.start()..start + m.end(), "string")));
        } else if let Some(found) = SETTING.captures(code) {
            let range = |n: usize| found.get(n).map_or(0..0, |m| start + m.start()..start + m.end());
            out.push((range(2), "property"));
            out.push((range(3), "attribute"));
            out.push((range(4), "operator"));
            let value = range(4).end;
            let name = |m: &regex::Captures| match (m.get(1), m.get(2)) {
                (Some(_), _) => "keyword",
                (_, Some(_)) => "constant",
                _ => "boolean",
            };
            let found = VALUE.captures_iter(&text[value..start + code.len()]);
            let found = found.filter_map(|m| m.get(0).map(|all| (value + all.start()..value + all.end(), name(&m))));
            around(value, start + code.len(), found, "string", &mut out);
        }
        out.push((start + code.len()..start + line.len(), "comment"));
        start += whole.len();
    }
    out.retain(|(range, _)| !range.is_empty());
    out
}

/// The property lists Xcode writes for itself; `strings`: a table of translations, whose values are texts with escapes
/// and `%@`.
pub fn plist(text: &str, strings: bool) -> Vec<Paint> {
    static ESCAPE: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"\\(?:[Uu][0-9a-fA-F]{1,4}|.)|%(?:\d+\$)?(?:#@\w+@|[-+ 0#']*\d*(?:\.\d+)?(?:hh|ll|[hlqLzt])?[@dDiuUxXoOfFeEgGcCsSpaA%])",
        )
    });
    let tokens = plist::tokens(text);
    let mut out = Vec::with_capacity(tokens.len());
    let code: Vec<usize> = (0..tokens.len()).filter(|i| tokens[*i].1 != Kind::Comment).collect();
    let mut next = code.iter().copied().peekable();
    for (i, (range, kind)) in tokens.iter().enumerate() {
        let word = &text[range.clone()];
        if *kind == Kind::Comment {
            out.push((range.clone(), "comment"));
            continue;
        }
        next.next();
        let key = *kind != Kind::Mark && next.peek().is_some_and(|n| &text[tokens[*n].0.clone()] == "=");
        let id = word.len() == 24 && word.bytes().all(|b| b.is_ascii_hexdigit());
        let isa = i >= 2 && &text[tokens[i - 2].0.clone()] == "isa";
        match kind {
            Kind::Mark => out.push((range.clone(), if word == "=" { "operator" } else { "punctuation.delimiter" })),
            _ if id => out.push((range.clone(), "constant")),
            _ if key => out.push((range.clone(), "property")),
            Kind::Quoted if strings => {
                let found =
                    ESCAPE.find_iter(word).map(|m| (range.start + m.start()..range.start + m.end(), "string.escape"));
                around(range.start, range.end, found, "string", &mut out);
            }
            _ if isa => out.push((range.clone(), "type")),
            _ if matches!(word, "YES" | "NO") => out.push((range.clone(), "boolean")),
            Kind::Word if word.bytes().all(|b| b.is_ascii_digit() || b == b'.') => out.push((range.clone(), "number")),
            _ => out.push((range.clone(), "string")),
        }
    }
    out.retain(|(range, _)| !range.is_empty());
    out
}
