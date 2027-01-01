//! Swift source without the text of its comments and literals, for the scan that finds tests.

use fancy_regex::Regex;
use std::sync::LazyLock;

/// An open string literal, or the code of an interpolation in one.
enum Frame {
    Text { pounds: String, multi: bool },
    Code { parens: u32 },
}

static TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r##"//|/\*|#+/|/|#*"|`[^`\n]+`|[()\n]"##).expect("a valid pattern"));
/// What a `/…/` literal follows; after anything else (`n!/2` too) the slash is an operator.
static BEFORE_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[(,=:\[{&|;]|(?:^|[\s(,=:\[{&|])[!?]+|\b(?:return|in|case|try|await|if|while|guard|else|throw|where))\s*$").expect("a valid pattern")
});
static REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A/(?![\s/*])(?:\\.|[^\\\n/])*/").expect("a valid pattern"));
/// A `#/…/#` literal: on one line, or over several when nothing follows the opening mark.
static POUND_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A(#+)/(?:(?:\\.|[^\\\n])*?|[ \t\r]*\n(?:\\(?s:.)|[^\\])*?)/\1").expect("a valid pattern")
});
static TRAILING_COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/\*.*\*/\s*$").expect("a valid pattern"));
static ESCAPED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\.|\[[^\]]*\]").expect("a valid pattern"));

/// The end of the regex literal that starts at `at`.
fn regex_end(src: &str, at: usize) -> Option<usize> {
    let rest = &src[at..];
    if rest.starts_with('#') {
        return POUND_REGEX.find(rest).ok().flatten().map(|m| at + m.end());
    }
    let text = REGEX.find(rest).ok().flatten()?.as_str();
    let line = src[..at].rfind('\n').map_or(0, |i| i + 1);
    let before = TRAILING_COMMENT.replace(&src[line..at], "");
    if text[..text.len() - 1].ends_with(char::is_whitespace) || !BEFORE_REGEX.is_match(&before).unwrap_or(false) {
        return None;
    }
    // `apply(/, 8)` passes the operator: a literal closes only the parentheses it opens.
    let mut depth = 0;
    for c in ESCAPED.replace_all(text, "").chars() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return None,
            ')' => depth -= 1,
            _ => {}
        }
    }
    Some(at + text.len())
}

/// The end of the block comment opened at `at`; Swift nests them. `None` when it isn't closed.
fn comment_end(src: &str, at: usize) -> Option<usize> {
    let (mut i, mut depth) = (at, 0);
    while let Some(found) = src[i..].find(['/', '*']) {
        i += found;
        match &src.as_bytes()[i..(i + 2).min(src.len())] {
            b"/*" => depth += 1,
            b"*/" => depth -= 1,
            _ => {
                i += 1;
                continue;
            }
        }
        i += 2;
        if depth == 0 {
            return Some(i);
        }
    }
    None
}

/// Whether the literal whose opening quote is at `quote`, after `pounds`, is a multi-line one.
fn is_multi_line(src: &str, quote: usize, pounds: &str) -> bool {
    if !src[quote..].starts_with("\"\"\"") {
        return false;
    }
    // `#"""#` holds one quote: a literal that closes on its line is not a multi-line one.
    let close = (!pounds.is_empty()).then(|| src[quote + 2..].find(&format!("\"{pounds}")).map(|i| quote + 2 + i));
    let eol = src[quote..].find('\n').map(|i| quote + i);
    match close.flatten() {
        Some(close) => eol.is_some_and(|eol| close > eol),
        None => true,
    }
}

struct Blanked<'a> {
    src: &'a str,
    out: String,
    /// Everything before it is in `out`.
    done: usize,
}

impl Blanked<'_> {
    fn blank(&mut self, from: usize, to: usize) {
        self.out.push_str(&self.src[self.done..from]);
        for (i, line) in self.src[from..to].split('\n').enumerate() {
            self.out.push_str(if i == 0 { "" } else { "\n" });
            self.out.extend(std::iter::repeat_n(' ', line.len()));
        }
        self.done = to;
    }
}

/// Blanks comments, string and regex literals and the text of quoted names in Swift source, keeping the
/// place of everything else. A comment or a one-line literal that isn't closed stays as written.
pub fn blank(src: &str) -> String {
    let mut code = Blanked { src, out: String::with_capacity(src.len()), done: 0 };
    let mut stack: Vec<Frame> = Vec::new();
    // Where the outermost open literal begins.
    let mut start = 0;
    let mut i = 0;
    while let Some(c) = src[i..].chars().next() {
        if let Some(Frame::Text { pounds, multi }) = stack.last() {
            let rest = &src[i..];
            let quotes = if *multi { "\"\"\"" } else { "\"" };
            if rest.strip_prefix(quotes).is_some_and(|r| r.starts_with(pounds.as_str())) {
                i += quotes.len() + pounds.len();
                stack.pop();
                if stack.is_empty() {
                    code.blank(start, i);
                }
                continue;
            }
            if c == '\\' && rest[1..].starts_with(pounds.as_str()) {
                i += 1 + pounds.len();
                let escaped = src[i..].chars().next();
                if escaped == Some('(') {
                    stack.push(Frame::Code { parens: 0 });
                }
                // An escaped line break still ends a one-line literal.
                i += escaped.filter(|e| *e != '\n').map_or(0, char::len_utf8);
                continue;
            }
            if c != '\n' {
                i += c.len_utf8();
                continue;
            }
        }
        let Some(token) = TOKEN.find_from_pos(src, i).ok().flatten() else { break };
        let (at, text) = (token.start(), token.as_str());
        i = token.end();
        match text {
            "\n" => {
                // Neither a one-line literal nor an interpolation in it can hold a line break.
                let open = stack.iter().position(|f| matches!(f, Frame::Text { multi: false, .. }));
                stack.truncate(open.unwrap_or(stack.len()));
            }
            "(" => {
                if let Some(Frame::Code { parens }) = stack.last_mut() {
                    *parens += 1;
                }
            }
            ")" => match stack.last_mut() {
                Some(Frame::Code { parens: 0 }) => {
                    stack.pop();
                }
                Some(Frame::Code { parens }) => *parens -= 1,
                _ => {}
            },
            _ if text.ends_with('"') => {
                let pounds = &text[..text.len() - 1];
                let multi = is_multi_line(src, i - 1, pounds);
                i += if multi { 2 } else { 0 };
                if stack.is_empty() {
                    start = at;
                }
                stack.push(Frame::Text { pounds: pounds.to_owned(), multi });
            }
            // The quotes stay, so what follows the name is not taken for it.
            _ if text.starts_with('`') => {
                if stack.is_empty() {
                    code.blank(at + 1, i - 1);
                }
            }
            _ => {
                let end = match text {
                    "//" => Some(src[i..].find('\n').map_or(src.len(), |eol| i + eol)),
                    "/*" => comment_end(src, at),
                    _ => regex_end(src, at),
                };
                let Some(end) = end else { continue };
                i = end;
                if stack.is_empty() {
                    code.blank(at, i);
                }
            }
        }
    }
    // A multi-line literal still open runs to the end of the file.
    if matches!(stack.first(), Some(Frame::Text { multi: true, .. })) {
        code.blank(start, src.len());
    }
    code.out.push_str(&src[code.done..]);
    code.out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    /// The blanked source with each run of spaces shown as one `_`.
    fn code(src: &str) -> String {
        let out = blank(src);
        assert_eq!(out.len(), src.len(), "{src}");
        let mut shown = String::new();
        for c in out.chars() {
            match c {
                ' ' if shown.ends_with('_') => {}
                ' ' => shown.push('_'),
                c => shown.push(c),
            }
        }
        shown
    }

    #[test]
    fn literals_and_comments_are_blanked() {
        for (src, want) in [
            (r#"f("{ \" {") }"#, "f(_)_}"),
            ("f(\"\"\"\n{ \"a\": {\n\"\"\") }", "f(_\n_\n_)_}"),
            ("f(\"\"\"\n\\\"\"\" {\n\"\"\") }", "f(_\n_\n_)_}"),
            (r##"f(#"a"{"#) }"##, "f(_)_}"),
            (r##"f(#"""#) }"##, "f(_)_}"),
            ("f(#\"\"\"\n\"\"\" {\n\"\"\"#) }", "f(_\n_\n_)_}"),
            (r##"f(#"\"#) }"##, "f(_)_}"),
            (r#"f("\(m.map { "\($0(1)){" })") }"#, "f(_)_}"),
            (r##"f(#"\#(g("{"#)) \("#) }"##, "f(_)_}"),
            ("f(\"\"\"\n\\(g(\n\"{\"\n)) {\n\"\"\") }", "f(_\n_\n_\n_\n_)_}"),
            ("a // { \" /*\nb", "a_\nb"),
            ("a /* { /* \" */ { */ }", "a_}"),
            (r#"f("/*", "//") }"#, "f(_,_)_}"),
            (r##"f(#/[/*]"{/#) }"##, "f(_)_}"),
            ("func `a { /* b`() }", "func_`_`()_}"),
            (r"let r = /^\/*{/ }", "let_r_=_}"),
            (r#"f(/"""/) } // {"#, "f(_)_}_"),
            (r"if /^\/*{/ { }", "if_{_}"),
            ("f(!/{/, a ? /{/ : b)", "f(!_,_a_?_:_b)"),
            (r"f(/* { */ /\/*{/) }", "f(_)_}"),
            (r#"f(/(a)[)]\)"{/) }"#, "f(_)_}"),
            (r"f(#/a\/#[/*]{/#) }", "f(_)_}"),
            ("f(#/\n{ \"\n/#) }", "f(_\n_\n_)_}"),
            ("x = a / b { c / d }", "x_=_a_/_b_{_c_/_d_}"),
            ("f(1, /) { g(2, /) }", "f(1,_/)_{_g(2,_/)_}"),
            ("f(\"\"\"\r\n{\r\n\"\"\") }", "f(_\n_\n_)_}"),
            ("f(\"é{\") } // ü", "f(_)_}_"),
            // An open multi-line string runs to the end of the file.
            ("a \"\"\"\n{", "a_\n_"),
        ] {
            assert_eq!(code(src), want, "{src}");
        }
    }

    #[test]
    fn what_is_still_being_typed_stays_as_written() {
        for src in [
            "a /* b {\n}",
            "f(#/ab {\n}\nf(1)",
            "guard n!/2 > 0 else { return c(x/y) }",
            "apply(/, 8) { print($0/2) }",
            "f(\"abc {\n}",
            "f(\"\\(abc {\n}",
        ] {
            assert_eq!(blank(src), src);
        }
    }
}
