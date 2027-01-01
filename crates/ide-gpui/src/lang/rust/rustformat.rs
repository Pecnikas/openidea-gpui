//! Variables captured by Rust format strings: `println!("{name:>width$}")`.

use regex::Regex;
use std::sync::LazyLock;

const MACROS: [&str; 28] = [
    "format",
    "format_args",
    "print",
    "println",
    "eprint",
    "eprintln",
    "write",
    "writeln",
    "panic",
    "todo",
    "unimplemented",
    "unreachable",
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "log",
    "trace",
    "debug",
    "info",
    "warn",
    "error",
    "event",
    "anyhow",
    "bail",
    "ensure",
];

const NAME: &str = r"[\p{L}_][\p{L}\p{M}\p{N}_]*";

fn placeholder() -> String {
    format!(
        r"\{{\{{|\{{\s*({NAME}|\d*)\s*(?::(?:.?[<^>])?[+-]?#?0?(?:({NAME})\$|\d+\$?)?(?:\.(?:({NAME})\$|\d+\$?|\*))?[\w?]*\s*)?\}}"
    )
}

static IN_RAW_STRING: LazyLock<Regex> = LazyLock::new(|| Regex::new(&placeholder()).expect("a valid pattern"));
/// `\u{e9}` is a character, not a placeholder.
static IN_STRING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?s)\\(?:u\{{[^}}]*\}}|.)|(?-s:{})", placeholder())).expect("a valid pattern")
});

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Word,
    Str { raw: bool },
    Punct(char),
}

/// A token of the code outside comments, with its bytes in the text.
#[derive(Clone, Copy, Debug)]
struct Token {
    kind: Kind,
    from: usize,
    to: usize,
}

fn tokens(text: &str) -> Vec<Token> {
    let mut out: Vec<Token> = Vec::new();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        let (kind, len) = if rest.starts_with("//") {
            (None, rest.find('\n').unwrap_or(rest.len()))
        } else if rest.starts_with("/*") {
            (None, comment(rest))
        } else if c == '"' {
            (Some(Kind::Str { raw: false }), quoted(rest))
        } else if let Some(len) = raw_string(rest) {
            (Some(Kind::Str { raw: true }), len)
        } else if c == '\'' {
            // A lifetime has no closing quote.
            (None, character(rest).unwrap_or(1))
        } else if c.is_alphanumeric() || c == '_' {
            let word = rest.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(rest.len());
            // `b"…"` and `c"…"` are no format strings.
            match rest[word..].starts_with('"') && matches!(&rest[..word], "b" | "c") {
                true => (Some(Kind::Word), word + quoted(&rest[word..])),
                false => (Some(Kind::Word), word),
            }
        } else if c.is_whitespace() {
            (None, c.len_utf8())
        } else {
            (Some(Kind::Punct(c)), c.len_utf8())
        };
        out.extend(kind.map(|kind| Token { kind, from: at, to: at + len }));
        at += len;
    }
    out
}

/// The length of the block comment `rest` starts with; they nest.
fn comment(rest: &str) -> usize {
    let (bytes, mut depth, mut i) = (rest.as_bytes(), 0, 0);
    while i + 1 < bytes.len() {
        match &bytes[i..i + 2] {
            b"/*" => (depth, i) = (depth + 1, i + 2),
            b"*/" => (depth, i) = (depth - 1, i + 2),
            _ => i += 1,
        }
        if depth == 0 {
            return i;
        }
    }
    rest.len()
}

/// The length of the string `rest` starts with; an unclosed one goes to the end.
fn quoted(rest: &str) -> usize {
    let mut escaped = false;
    for (i, c) in rest.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return i + 1,
            _ => {}
        }
    }
    rest.len()
}

fn raw_string(rest: &str) -> Option<usize> {
    let after = rest.strip_prefix('r')?;
    let hashes = after.len() - after.trim_start_matches('#').len();
    let body = after[hashes..].strip_prefix('"')?;
    let end = format!("\"{}", "#".repeat(hashes));
    Some(body.find(&end).map_or(rest.len(), |i| 2 + hashes + i + end.len()))
}

fn character(rest: &str) -> Option<usize> {
    let mut chars = rest.char_indices().skip(1);
    let (_, first) = chars.next()?;
    if first == '\\' {
        chars.next();
        return chars.take_while(|(_, c)| *c != '\n').find(|(_, c)| *c == '\'').map(|(i, _)| i + 1);
    }
    chars.next().filter(|(_, c)| *c == '\'').map(|(i, _)| i + 1)
}

/// The format string of the macro call whose arguments start at `open`, and the names the call defines itself.
fn format_string<'a>(text: &'a str, tokens: &[Token], open: usize, mut operands: i32) -> Option<(Token, Vec<&'a str>)> {
    let punct = |i: usize| tokens.get(i).and_then(|t| if let Kind::Punct(c) = t.kind { Some(c) } else { None });
    let (mut depth, mut generics) = (0, 0);
    let mut found = None;
    let mut named = Vec::new();
    for i in open + 1..tokens.len() {
        match tokens[i].kind {
            Kind::Punct('(' | '[' | '{') => depth += 1,
            Kind::Punct(')' | ']' | '}') if depth == 0 => break,
            Kind::Punct(')' | ']' | '}') => depth -= 1,
            _ if depth > 0 => {}
            // The comma of `collect::<HashMap<_, _>>()` separates no operands.
            Kind::Punct('<') if generics > 0 || punct(i - 1) == Some(':') => generics += 1,
            Kind::Punct('>') if generics > 0 && !matches!(punct(i - 1), Some('-' | '=')) => generics -= 1,
            Kind::Punct(',') if generics == 0 => {
                operands -= 1;
                if found.is_some()
                    && let Some(name) = tokens.get(i + 1).filter(|t| t.kind == Kind::Word)
                    && punct(i + 2) == Some('=')
                    && punct(i + 3) != Some('=')
                {
                    named.push(&text[name.from..name.to]);
                }
            }
            Kind::Str { .. }
                if found.is_none()
                    && operands <= 0
                    && (i == open + 1 || matches!(punct(i - 1), Some(',' | ';')))
                    && matches!(punct(i + 1), None | Some(',' | ';' | ')' | ']' | '}')) =>
            {
                found = Some(tokens[i]);
            }
            _ => {}
        }
    }
    Some((found?, named))
}

/// The variables Rust format strings of `text` capture: their line (0-based) and name.
pub fn captured(text: &str) -> Vec<(usize, String)> {
    let tokens = tokens(text);
    let mut found: Vec<(usize, &str)> = Vec::new();
    for i in 0..tokens.len().saturating_sub(2) {
        let name = &text[tokens[i].from..tokens[i].to];
        if tokens[i].kind != Kind::Word
            || tokens[i + 1].kind != Kind::Punct('!')
            || !matches!(tokens[i + 2].kind, Kind::Punct('(' | '[' | '{'))
            || !MACROS.contains(&name)
        {
            continue;
        }
        // The operands of `assert_eq!` come first, and they can be strings too.
        let operands = if name.ends_with("_eq") || name.ends_with("_ne") { 2 } else { 0 };
        let Some((literal, named)) = format_string(text, &tokens, i + 2, operands) else { continue };
        let pattern = if literal.kind == (Kind::Str { raw: true }) { &IN_RAW_STRING } else { &IN_STRING };
        for hole in pattern.captures_iter(&text[literal.from..literal.to]) {
            let names = hole.iter().skip(1).flatten();
            found.extend(
                names
                    .filter(|m| !m.is_empty() && !m.as_str().starts_with(|c: char| c.is_ascii_digit()))
                    .filter(|m| !named.contains(&m.as_str()))
                    .map(|m| (literal.from + m.start(), m.as_str())),
            );
        }
    }
    found.sort_unstable_by_key(|(at, _)| *at);
    let (mut line, mut from) = (0, 0);
    found
        .into_iter()
        .map(|(at, name)| {
            line += text[from..at].matches('\n').count();
            from = at;
            (line, name.to_owned())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::captured;
    use core::prelude::v1::test;

    #[track_caller]
    fn check(code: &str, expected: &[&str]) {
        let names: Vec<String> = captured(code).into_iter().map(|(_, name)| name).collect();
        assert_eq!(names, expected, "{code}");
    }

    #[test]
    fn placeholders_name_variables_and_their_width_and_precision() {
        check(r#"println!("c {name} {e:?} {{c}}");"#, &["name", "e"]);
        check(r#"println!("{:>name$.e$} {0:c$}", x);"#, &["name", "e", "c"]);
        check(r##"println!("{ name } {e:}<+#08.3} {{{größe:#?}}}");"##, &["name", "e", "größe"]);
        check(r#"println!("{c.name} {} {0} \{c}", 1);"#, &[]);
        check(r#"println!("\u{c} \\u{e}");"#, &["e"]);
        check(r##"println!(r#"\u{c} "{e}""#);"##, &["c", "e"]);
    }

    #[test]
    fn only_the_format_string_of_a_macro_captures() {
        check(r#"println!("{}", "{name}");"#, &[]);
        check(r#"x!("{name}"); let s = "{e}"; y(&["{c}"]); // println!("{c}")"#, &[]);
        check(r#"std::write!(w, "{name}")?; log::info!(target: "{c}", "{e}");"#, &["name", "e"]);
        check(r#"assert!(x == "{c}", "{name}"); assert_eq!("{c}", x, "{e}");"#, &["name", "e"]);
        check(r#"let v = vec![format!("{name}"), g(format!["{e}"])];"#, &["name", "e"]);
        check(r#"println!(/* c */ "{name}" /* c */, "{e}");"#, &["name"]);
        check(r#"info!(k = 1; "{name}", "{c}"); info!(log, "{e}"; "k" => 1);"#, &["name", "e"]);
        check(r#"assert_eq!(m.x::<M<_, _>>(), "{c}", "{e}"); assert_eq!(1 < 2, "{c}", "{name}");"#, &["e", "name"]);
        check(r#"fn f<'a>(q: char) { q == '"'; println!("{name}"); }"#, &["name"]);
    }

    #[test]
    fn names_the_call_defines_are_no_variables_and_lines_are_counted() {
        check(r#"println!("{c} {name}", c = e);"#, &["name"]);
        let code = "fn f() {\nprintln!(\n  \"{e}\n {name}\",\n// note\ne = 5,\nc = 6);\n}";
        assert_eq!(captured(code), [(3, "name".to_owned())]);
        for typed in ["println!(\"{", "println!(r#\"{a", "println!", "'", "/*", "println!(\"a\\"] {
            captured(typed);
        }
    }
}
