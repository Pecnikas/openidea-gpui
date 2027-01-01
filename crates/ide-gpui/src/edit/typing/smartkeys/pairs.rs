//! Pairs the editor's own rules leave out: `{}` at the end of a format string, and LaTeX's math delimiters `$…$`,
//! `\(…\)` and `\[…\]`.

use super::parsed;
use crate::edit::actions::{Out, Sel};
use ide_core::editor_settings::SmartKeysSettings;
use regex::Regex;
use std::sync::LazyLock;

#[derive(Debug, PartialEq)]
pub enum Typed {
    /// Goes around the caret as a pair, which Backspace and the closer typed by hand know.
    Pair(&'static str, &'static str),
    Edit(Out),
}

pub fn applies(language: &str) -> bool {
    matches!(language, "latex" | "rust" | "python" | "csharp")
}

/// What `ch` typed over `sels` does; `None` leaves it to the usual typing.
pub fn typed(language: &str, text: &str, sels: &[Sel], ch: char, keys: &SmartKeysSettings) -> Option<Typed> {
    if language == "latex" {
        return latex(text, sels, ch, keys);
    }
    let [one] = sels else { return None };
    (ch == '{' && keys.pair_brackets && one.range().is_empty() && takes_placeholder(language, text, one.head))
        .then_some(Typed::Pair("{", "}"))
}

/// Whether `at` is in a string with `{placeholders}`, before its end or blanks: a string in a Rust macro, an f-string, a
/// C# `$"…"`.
fn takes_placeholder(language: &str, text: &str, at: usize) -> bool {
    if !text[at..].starts_with(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '}')) {
        return false;
    }
    if language == "csharp" {
        return in_interpolated(&text[text[..at].rfind('\n').map_or(0, |i| i + 1)..at]);
    }
    let found = parsed(language, text, |root| {
        let node = root.descendant_for_byte_range(at, at + 1)?;
        let mut around = std::iter::successors(Some(node), |n| n.parent());
        let string = around.find(|n| matches!(n.kind(), "string" | "string_literal" | "raw_string_literal"))?;
        // After its opening quote, so not before the string.
        let quote = string.start_byte() + text[string.byte_range()].find(['"', '\''])?;
        let head = &text[string.start_byte()..quote];
        let takes = match language {
            "rust" => around.any(|n| n.kind() == "macro_invocation"),
            _ => head.contains(['f', 'F']),
        };
        Some(takes && at > quote)
    });
    found.unwrap_or(false)
}

/// Whether a line of C# that ends in `line` stops inside an interpolated string (`$"…`, `$@"…`); the grammar has none for
/// an empty one.
fn in_interpolated(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => return false,
            quote @ (b'"' | b'\'') => {
                let head = &line[..i];
                let marks = &head[head.trim_end_matches(['$', '@']).len()..];
                i += 1;
                while i < bytes.len() && bytes[i] != quote {
                    i += if bytes[i] == b'\\' && !marks.contains('@') { 2 } else { 1 };
                }
                if i >= bytes.len() {
                    return quote == b'"' && marks.contains('$');
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// Whether the character at `at` is escaped: an odd number of backslashes is before it.
fn escaped(text: &str, at: usize) -> bool {
    (at - text[..at].trim_end_matches('\\').len()) % 2 == 1
}

/// Whether LaTeX takes the text at `at` as it is written: a comment, a verbatim environment, `\verb` or an address.
fn is_raw(text: &str, at: usize) -> bool {
    static VERBATIM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\\(begin|end)\{((?:verbatim|Verbatim|BVerbatim|lstlisting|minted|comment|filecontents)\*?)\}")
            .expect("a valid pattern")
    });
    static ADDRESS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\\(?:url|path|href|nolinkurl)\s*\{[^{}]*$").expect("a valid pattern"));
    let before = &text[..at];
    let line = &before[before.rfind('\n').map_or(0, |i| i + 1)..];
    if line.match_indices('%').any(|(i, _)| !escaped(line, i)) || ADDRESS.is_match(line) {
        return true;
    }
    // `\verb|…|` ends with the character it starts with.
    if let Some(i) = line.rfind("\\verb") {
        let rest = line[i + 5..].trim_start_matches('*');
        let mut chars = rest.chars();
        if let Some(mark) = chars.next().filter(|c| !c.is_alphanumeric() && !c.is_whitespace() && *c != '{')
            && !chars.as_str().contains(mark)
        {
            return true;
        }
    }
    let mut open: Option<String> = None;
    for tag in VERBATIM.captures_iter(before) {
        match (&tag[1], &open) {
            ("begin", None) => open = Some(tag[2].to_owned()),
            ("end", Some(name)) if *name == tag[2] => open = None,
            _ => {}
        }
    }
    open.is_some()
}

fn latex(text: &str, sels: &[Sel], ch: char, keys: &SmartKeysSettings) -> Option<Typed> {
    if ch == '$' {
        if !keys.pair_quotes || sels.iter().any(|s| escaped(text, s.range().start) || is_raw(text, s.range().start)) {
            return None;
        }
        if sels.iter().all(|s| !s.range().is_empty()) {
            return keys.surround_selection.then(|| Typed::Edit(surround(sels)));
        }
        let [one] = sels else { return None };
        let at = one.range().is_empty().then_some(one.head)?;
        let next = text[at..].chars().next();
        if next == Some('$') {
            return Some(Typed::Edit(Out { edits: Vec::new(), sels: vec![Sel::caret(at + 1)] }));
        }
        // Before text it opens math that is there already; after an unclosed `$` it closes it.
        let line = &text[text[..at].rfind('\n').map_or(0, |i| i + 1)..at];
        let open = line.match_indices('$').filter(|(i, _)| !escaped(line, *i)).count() % 2 == 1;
        let pairs = next.is_none_or(|c| c.is_whitespace() || matches!(c, ')' | ']' | '}')) && !open;
        return pairs.then_some(Typed::Pair("$", "$"));
    }
    let [one] = sels else { return None };
    let at = one.range().is_empty().then_some(one.head)?;
    if !keys.pair_brackets || !escaped(text, at) {
        return None;
    }
    let closer = match ch {
        '(' | ')' => "\\)",
        '[' | ']' => "\\]",
        _ => return None,
    };
    if matches!(ch, '(' | '[') {
        return (!is_raw(text, at - 1)).then_some(Typed::Pair(if ch == '(' { "(" } else { "[" }, closer));
    }
    // The backslash typed just now goes; the caret lands after the closer that is there.
    text[at..]
        .starts_with(closer)
        .then(|| Typed::Edit(Out { edits: vec![(at - 1..at, String::new())], sels: vec![Sel::caret(at + 1)] }))
}

/// The empty pair of math delimiters around the caret, which Backspace deletes whole.
pub fn empty_pair(text: &str, caret: usize, keys: &SmartKeysSettings) -> Option<std::ops::Range<usize>> {
    let around = |open: &str, close: &str| {
        (text[..caret].ends_with(open) && text[caret..].starts_with(close) && !escaped(text, caret - open.len()))
            .then(|| caret - open.len()..caret + close.len())
    };
    let dollars = keys.pair_quotes.then(|| around("$", "$")).flatten();
    let brackets = || keys.pair_brackets.then(|| around("\\(", "\\)").or_else(|| around("\\[", "\\]"))).flatten();
    dollars.or_else(brackets)
}

/// `$` around every selection, which stays.
fn surround(sels: &[Sel]) -> Out {
    let mut order: Vec<usize> = (0..sels.len()).collect();
    order.sort_by_key(|i| sels[*i].range().start);
    let mut out = Out { edits: Vec::new(), sels: sels.to_vec() };
    for (n, i) in order.into_iter().enumerate() {
        let range = sels[i].range();
        out.edits.push((range.start..range.start, "$".into()));
        out.edits.push((range.end..range.end, "$".into()));
        out.sels[i].anchor += 2 * n + 1;
        out.sels[i].head += 2 * n + 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// Types `keys` at the `|` of `marked`; the characters left to the editor go in as they are.
    fn after(language: &str, marked: &str, keys: &str) -> String {
        let mut caret = marked.find('|').unwrap();
        let mut text = marked.replacen('|', "", 1);
        for key in keys.chars() {
            match typed(language, &text, &[Sel::caret(caret)], key, &SmartKeysSettings::default()) {
                Some(Typed::Pair(open, close)) => {
                    text.insert_str(caret, &format!("{open}{close}"));
                    caret += open.len();
                }
                Some(Typed::Edit(out)) => {
                    text = crate::edit::actions::splice(&text, &out.edits);
                    caret = out.sels[0].head;
                }
                None => {
                    text.insert(caret, key);
                    caret += key.len_utf8();
                }
            }
        }
        format!("{}|{}", &text[..caret], &text[caret..])
    }

    #[test]
    fn a_brace_pairs_at_the_end_of_a_format_string() {
        for (language, marked, want) in [
            ("rust", "fn main() { println!(\"|\"); }", "fn main() { println!(\"{|}\"); }"),
            ("rust", "fn main() { write!(f, \"a = |\", a); }", "fn main() { write!(f, \"a = {|}\", a); }"),
            ("rust", "fn main() { println!(r#\"|\"#); }", "fn main() { println!(r#\"{|}\"#); }"),
            ("python", "print(f\"a |\")", "print(f\"a {|}\")"),
            ("python", "print(f'|')", "print(f'{|}')"),
            ("csharp", "class A { string s = $\"|\"; }", "class A { string s = $\"{|}\"; }"),
        ] {
            assert_eq!(after(language, marked, "{"), want);
        }
        assert_eq!(after("rust", "fn main() { println!(\"|\"); }", "{{"), "fn main() { println!(\"{{|}}\"); }");
        for (language, marked) in [
            ("rust", "fn main() { let a = \"|\"; }"),
            ("rust", "fn main() { println!(|\"a\"); }"),
            ("python", "print(\"|\")"),
            ("csharp", "class A { string s = \"|\"; }"),
        ] {
            assert_eq!(after(language, marked, "{"), marked.replace('|', "{|"));
        }
    }

    #[test]
    fn latex_math_delimiters_pair() {
        for (marked, keys, want) in [
            ("a |", "$x$", "a $x$|"),
            ("a |b", "$", "a $|b"),
            ("a $x| b", "$", "a $x$| b"),
            ("(|)", "$", "($|$)"),
            ("a |", "\\(x\\)", "a \\(x\\)|"),
            ("|", "\\[x\\]", "\\[x\\]|"),
            ("cost \\|", "$", "cost \\$|"),
            ("a \\\\|", "(", "a \\\\(|"),
            ("% a |", "$", "% a $|"),
            ("50\\% a |", "$", "50\\% a $|$"),
            ("\\begin{verbatim}\n|\n\\end{verbatim}", "$", "\\begin{verbatim}\n$|\n\\end{verbatim}"),
            ("\\begin{verbatim}\n\\end{verbatim}\n|", "$", "\\begin{verbatim}\n\\end{verbatim}\n$|$"),
            ("\\verb|", "+$", "\\verb+$|"),
            ("\\url{http://a|", "$", "\\url{http://a$|"),
        ] {
            assert_eq!(after("latex", marked, keys), want, "{keys:?} in {marked:?}");
        }
        assert_eq!(after("markdown", "a |", "$"), "a $|");
    }

    #[test]
    fn backspace_finds_the_empty_pair() {
        let keys = SmartKeysSettings::default();
        let pair = |marked: &str| empty_pair(&marked.replacen('|', "", 1), marked.find('|').unwrap(), &keys);
        assert_eq!(pair("a $|$"), Some(2..4));
        assert_eq!(pair("\\(|\\)"), Some(0..4));
        assert_eq!(pair("\\[|\\]"), Some(0..4));
        assert_eq!(pair("a $x|$"), None);
        assert_eq!(pair("\\$|$"), None);
    }

    #[test]
    fn a_dollar_goes_around_the_selections() {
        let sels = [Sel { anchor: 0, head: 1 }, Sel { anchor: 3, head: 2 }];
        let mut keys = SmartKeysSettings::default();
        let Some(Typed::Edit(out)) = typed("latex", "a b", &sels, '$', &keys) else { panic!("an edit") };
        assert_eq!(crate::edit::actions::splice("a b", &out.edits), "$a$ $b$");
        assert_eq!((out.sels[0], out.sels[1]), (Sel { anchor: 1, head: 2 }, Sel { anchor: 6, head: 5 }));
        keys.surround_selection = false;
        assert_eq!(typed("latex", "a b", &sels, '$', &keys), None);
    }
}
