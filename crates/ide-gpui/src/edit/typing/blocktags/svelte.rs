//! The block tags of a Svelte component, found without a parser: its `{…}` can hold any JavaScript, and HTML can only
//! be read once they are known.

use super::{Kind, Pairs, Tag, indent_at, is_blank, lacks_end, line_start, pair};
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

/// After one of these, `/` starts a regular expression instead of dividing.
static BEFORE_REGEXP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:[(\[{,;=:?&|*%~^<>+!-]|\b(?:return|typeof|in|of|as|case|void))\s*$").expect("a valid pattern")
});
static REGEXP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/(?:[^\\/\[\n]|\\.|\[(?:[^\\\]\n]|\\.)*\])+/[a-z]*").expect("a valid pattern"));
/// After a space, only with its `}`: `{ /if/.test(a)}` is a regular expression.
static CLOSING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\{(?:/(?:if|each|await|key|snippet)\b|\s+/(?:if|each|await|key|snippet)\s*\})")
        .expect("a valid pattern")
});
static BLOCK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\{\s*([#:/])(if|each|await|key|snippet|else|then|catch)\b").expect("a valid pattern")
});
static TAG_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/?([a-zA-Z][^\s/>]*)").expect("a valid pattern"));

pub fn has_branch(block: &str, name: &str) -> bool {
    match name {
        "else" => matches!(block, "if" | "each"),
        "then" | "catch" => block == "await",
        _ => false,
    }
}

/// The end of the string, template, comment or regular expression at `i` of the code from `from`: `i` without one,
/// `None` when it is unclosed.
fn skip_literal(text: &str, i: usize, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    match bytes[i] {
        quote @ (b'"' | b'\'') => {
            let mut at = i + 1;
            while at < bytes.len() && bytes[at] != b'\n' {
                match bytes[at] {
                    b'\\' => at += 1,
                    c if c == quote => return Some(at + 1),
                    _ => {}
                }
                at += 1;
            }
            None
        }
        b'`' => {
            let mut at = i + 1;
            while at < bytes.len() {
                match bytes[at] {
                    b'\\' => at += 1,
                    b'`' => return Some(at + 1),
                    b'$' if bytes.get(at + 1) == Some(&b'{') => at = closing_brace(text, at + 2, None)?,
                    _ => {}
                }
                at += 1;
            }
            None
        }
        b'/' if bytes.get(i + 1) == Some(&b'/') => text[i..].find('\n').map(|n| i + n),
        b'/' if bytes.get(i + 1) == Some(&b'*') => text[i + 2..].find("*/").map(|n| i + n + 4),
        b'/' => {
            let start = (from..i).rev().find(|at| text.is_char_boundary(*at) && i - at >= 40).unwrap_or(from);
            let before = &text[start..i];
            let code = before.trim().is_empty() || BEFORE_REGEXP.is_match(before);
            Some(i + if code { REGEXP.find(&text[i..]).map_or(0, |m| m.len()) } else { 0 })
        }
        _ => Some(i),
    }
}

/// The `}` that closes the code from `from`. Outside literals a closing tag, a comment or a block marker can't be code,
/// so an expression being typed doesn't run into the markup after it. The other braces it leaves open then have no `}`
/// either: `unclosed` collects them.
fn closing_brace(text: &str, from: usize, unclosed: Option<&mut HashSet<usize>>) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut open = Vec::new();
    let mut i = from;
    while i < bytes.len() {
        let Some(end) = skip_literal(text, i, from) else { break };
        if end > i {
            i = end;
            continue;
        }
        match bytes[i] {
            b'}' if open.pop().is_none() => return Some(i),
            b'{' if matches!(bytes.get(i + 1), Some(b'#' | b':' | b'@')) || CLOSING.is_match(&text[i..]) => break,
            b'{' => open.push(i),
            b'<' if text[i + 1..].starts_with("!--") => break,
            b'<' if bytes.get(i + 1) == Some(&b'/') && bytes.get(i + 2).is_some_and(u8::is_ascii_alphabetic) => break,
            _ => {}
        }
        i += 1;
    }
    if let Some(unclosed) = unclosed {
        unclosed.extend(open);
    }
    None
}

struct Expression {
    from: usize,
    to: usize,
    closed: bool,
    /// In element text rather than in a tag.
    text: bool,
}

/// The expressions of a component; none in scripts, styles and comments.
fn expressions(text: &str) -> Vec<Expression> {
    let bytes = text.as_bytes();
    let mut out: Vec<Expression> = Vec::new();
    let mut unclosed = HashSet::new();
    // Adds the expression at `i`, and returns where it ends.
    let mut add = |i: usize, in_text: bool| {
        let marker = CLOSING.find(&text[i..]).map_or(1, |m| m.as_str().trim_end_matches('}').len());
        let end = if unclosed.contains(&i) { None } else { closing_brace(text, i + marker, Some(&mut unclosed)) };
        let to = match end {
            Some(end) => end + 1,
            None if in_text => i + 1 + text[i + 1..].find(['<', '{', '}', '\n']).unwrap_or(text.len() - i - 1),
            None => return i + 1,
        };
        out.push(Expression { from: i, to, closed: end.is_some(), text: in_text });
        to
    };
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            i = add(i, true);
            continue;
        }
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if text[i + 1..].starts_with("!--") {
            let Some(end) = text[i + 4..].find("-->") else { break };
            i += end + 7;
            continue;
        }
        let Some(name) = TAG_NAME.captures(&text[i + 1..]) else {
            i += 1;
            continue;
        };
        let raw = matches!(&name[1], "script" | "style") && !name[0].starts_with('/');
        i += 1 + name[0].len();
        let mut quote = None;
        while i < bytes.len() {
            match bytes[i] {
                b'{' => {
                    i = add(i, false);
                    continue;
                }
                c if quote == Some(c) => quote = None,
                c @ (b'"' | b'\'') if quote.is_none() => quote = Some(c),
                b'>' | b'<' if quote.is_none() => break,
                _ => {}
            }
            i += 1;
        }
        if bytes.get(i) == Some(&b'>') {
            if raw && bytes[i - 1] != b'/' {
                let Some(close) = text[i..].find(&format!("</{}", &name[1])) else { break };
                i += close;
            } else {
                i += 1;
            }
        }
    }
    out
}

/// Where the finished `{…}` of a component are.
pub fn ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    expressions(text).iter().filter(|e| e.closed).map(|e| e.from..e.to).collect()
}

/// The finished block tags of the component `text`.
pub fn tags(text: &str) -> Vec<Tag> {
    let tag = |e: &Expression| {
        let found = BLOCK.captures(&text[e.from..e.to])?;
        let kind = match &found[1] {
            "#" => Kind::Open,
            ":" => Kind::Branch,
            // `{ /if/.test(a)}` is a regular expression.
            _ => CLOSING.is_match(&text[e.from..]).then_some(Kind::Close)?,
        };
        Some(Tag { from: e.from, to: e.to, kind, name: found[2].to_owned() })
    };
    expressions(text).iter().filter(|e| e.closed && e.text).filter_map(tag).collect()
}

/// Completes the closing tag whose `{/` ends at `head`, that of the innermost block there if it has none: the
/// indentation it gets on a line of its own, the brace it lacks and the name.
pub fn complete(text: &str, head: usize) -> Option<(Option<String>, &'static str, String)> {
    let from = head - 2;
    let next = text[head..].chars().next();
    // The name is there already.
    if next.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '$')) {
        return None;
    }
    let to = head + usize::from(next == Some('}'));
    // With a word for the tag being typed, which can be read as code up to a `}` further on.
    let before = format!("{}{}{}", &text[..from], "x".repeat(to - from), &text[to..]);
    let all = tags(&before);
    let at = all.iter().position(|t| t.from >= to).unwrap_or(all.len());
    let Pairs { open, .. } = pair("svelte", &all[..at]);
    let index = *open.last()?;
    let block = all[index].clone();
    // What the block has before the caret, such as its `{:else}`, doesn't close it.
    let rest: Vec<Tag> = all[..=index].iter().chain(&all[at..]).cloned().collect();
    if !lacks_end("svelte", &before, &rest, index) {
        return None;
    }
    // It is no tag in an expression, a script, a comment or an attribute.
    if expressions(&before).iter().any(|e| e.from < from && from < e.to) {
        return None;
    }
    let brace = if to > head { "" } else { "}" };
    let whole = format!("{}{}{brace}{}", &text[..head], block.name, &text[head..]);
    if !tags(&whole).iter().any(|t| t.from == from) {
        return None;
    }
    let own_line = is_blank(text, line_start(text, from), from);
    Some((own_line.then(|| indent_at(text, block.from).to_owned()), brace, block.name))
}
