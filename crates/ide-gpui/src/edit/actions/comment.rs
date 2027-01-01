//! Line and block comments.

use super::*;

/// The comment tokens of a language: line token and block pair.
pub fn comment_tokens(language: &str) -> (Option<&'static str>, Option<(&'static str, &'static str)>) {
    const C: Option<(&str, &str)> = Some(("/*", "*/"));
    match language {
        "rust" | "java" | "kotlin" | "javascript" | "typescript" | "tsx" | "jsx" | "typescriptreact"
        | "javascriptreact" | "go" | "c" | "cpp" | "csharp" | "swift" | "scala" | "dart" | "php" | "groovy" | "zig"
        | "proto" | "jsonc" | "json5" | "cfscript" => (Some("//"), C),
        "python" | "ruby" | "shellscript" | "bash" | "sh" | "yaml" | "toml" | "makefile" | "dockerfile" | "perl"
        | "r" | "elixir" | "properties" | "gitignore" | "nix" => (Some("#"), None),
        "sql" | "lua" | "haskell" => (Some("--"), if language == "sql" { C } else { None }),
        "css" | "scss" | "less" => (None, C),
        "html" | "xml" | "markdown" | "vue" | "svelte" => (None, Some(("<!--", "-->"))),
        "gotmpl" | "gohtml" | "helm-template" => (None, Some(("{{/*", "*/}}"))),
        // `//` in the markup of a page is text that prints.
        "cfml" => (None, Some(("<!---", "--->"))),
        "ini" => (Some(";"), None),
        "vim" => (Some("\""), None),
        _ => (None, None),
    }
}

fn leading_ws(s: &str) -> usize {
    s.len() - s.trim_start_matches([' ', '\t']).len()
}

fn starts_comment(s: &str, token: &str) -> bool {
    s.starts_with(token) && (token != ".." || s.len() == 2 || s[2..].starts_with([' ', '\t']))
}

/// cmd-/: comments the lines of the selections, or uncomments when each one is commented. Like the web
/// default (comment at first column, no space) the token goes in front of the line; a caret then moves a line down.
pub fn toggle_line_comment(t: &str, sels: &[Sel], token: &str) -> Option<Out> {
    let blocks = spans(t, sels);
    let line_list = |b: &Range<usize>| -> Vec<Range<usize>> {
        let mut v = Vec::new();
        let mut a = b.start;
        for l in t[b.clone()].split('\n') {
            v.push(a..a + l.len());
            a += l.len() + 1;
        }
        v
    };
    let mut all = true;
    let mut any_commented = false;
    for b in &blocks {
        let ls = line_list(b);
        let single = ls.len() == 1;
        for l in &ls {
            let text = &t[l.clone()];
            let commented = starts_comment(&text[leading_ws(text)..], token);
            let empty = text.trim().is_empty();
            any_commented |= commented && !empty;
            if !commented && (single || !empty) {
                all = false;
            }
        }
        if all && ls.len() > 1 && !any_commented {
            all = false;
        }
    }
    let space = token.ends_with(|c: char| c.is_alphanumeric());
    let mut edits = Vec::new();
    for b in &blocks {
        for l in line_list(b) {
            let text = &t[l.clone()];
            let ws = leading_ws(text);
            if all {
                if !starts_comment(&text[ws..], token) || text.trim().is_empty() {
                    continue;
                }
                let mut end = l.start + ws + token.len();
                if space && t[end..].starts_with(' ') {
                    end += 1;
                }
                if t[end..l.end].trim().is_empty() {
                    edits.push((l.clone(), String::new()));
                } else {
                    edits.push((l.start + ws..end, String::new()));
                }
            } else {
                let more = if space && ws < text.len() { " " } else { "" };
                edits.push((l.start..l.start, format!("{token}{more}")));
            }
        }
    }
    if edits.is_empty() {
        return None;
    }
    let map = |p: usize| {
        let mut p2 = p as isize;
        for (r, x) in &edits {
            if r.end <= p {
                p2 += x.len() as isize - r.len() as isize;
            } else if r.start < p {
                p2 += r.start as isize - p as isize + x.len() as isize;
            } else if r.start == p && r.is_empty() {
                p2 += x.len() as isize;
            }
        }
        p2 as usize
    };
    let carets_only = sels.iter().all(Sel::empty) && blocks.len() == sels.len();
    let new_text = splice(t, &edits);
    let out = sels
        .iter()
        .map(|s| {
            let (a, h) = (map(s.anchor), map(s.head));
            if carets_only && s.empty() {
                let ls = line_start(&new_text, h);
                let col = h - ls;
                let end = line_end(&new_text, h);
                if end >= new_text.len() {
                    return Sel::caret(h);
                }
                let below = end + 1;
                Sel::caret(below + col.min(line_end(&new_text, below) - below))
            } else {
                Sel { anchor: a, head: h }
            }
        })
        .collect();
    Some(Out { edits, sels: out })
}

/// Opens a comment again after a `*/` in it. The second slash tells it from a comment of the user's.
const REOPEN: &str = "/*/";

/// Languages whose `/* */` ends at the first `*/`. In Rust, Kotlin, Swift, Scala and Dart comments nest.
fn has_flat_comments(language: &str) -> bool {
    !matches!(language, "rust" | "kotlin" | "swift" | "scala" | "dart")
}

fn is_slash_pair(open: &str) -> bool {
    matches!(open, "/*" | "{/*")
}

fn is_markup_pair(open: &str) -> bool {
    open == "<!--"
}

/// The length of the reopening at the start of `text`, also after the space gofmt adds between two comments.
fn reopened(text: &str) -> Option<usize> {
    let rest = text.trim_start_matches([' ', '\t']);
    rest.starts_with(REOPEN).then(|| text.len() - rest.len() + REOPEN.len())
}

/// `body` as it goes into a comment of `open` so that all of it is commented out. A `*/` inside, of a comment or in a
/// string, would end the comment, so a new one opens right after it. Markup comments can't do that in XML: their
/// tokens are escaped, as in IDEA.
fn nest_comments(body: &str, open: &str, flat: bool) -> String {
    static TOKEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("<!--|-->|&(?:amp;)*(?:lt;!&ndash;|ndash;&gt;)").expect("a valid pattern"));
    if is_markup_pair(open) {
        let escape = |m: &regex::Captures| match &m[0] {
            "<!--" => "&lt;!&ndash;".to_owned(),
            "-->" => "&ndash;&gt;".to_owned(),
            token => format!("&amp;{}", &token[1..]),
        };
        return TOKEN.replace_all(body, escape).into_owned();
    }
    if is_slash_pair(open) && flat { body.replace("*/", &format!("*/{REOPEN}")) } else { body.to_owned() }
}

/// Takes `nest_comments` back; `None` when `body`, the text between two tokens, is not one comment.
fn unnest_comments(body: &str, open: &str, flat: bool) -> Option<String> {
    static TOKEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("&(?:amp;)*(?:lt;!&ndash;|ndash;&gt;)").expect("a valid pattern"));
    if is_markup_pair(open) {
        let unescape = |m: &regex::Captures| match &m[0] {
            "&lt;!&ndash;" => "<!--".to_owned(),
            "&ndash;&gt;" => "-->".to_owned(),
            token => format!("&{}", &token[5..]),
        };
        return (!body.contains("-->")).then(|| TOKEN.replace_all(body, unescape).into_owned());
    }
    if !is_slash_pair(open) {
        return Some(body.to_owned());
    }
    let (mut out, mut rest) = (String::new(), body);
    if flat {
        while let Some(close) = rest.find("*/") {
            out.push_str(&rest[..close + 2]);
            rest = &rest[close + 2..];
            rest = &rest[reopened(rest)?..];
        }
        return Some(out + rest);
    }
    let mut depth = 0;
    while let Some(at) = rest.find("*/").into_iter().chain(rest.find("/*")).min() {
        depth += if rest[at..].starts_with("/*") { 1 } else { -1 };
        if depth < 0 {
            return None;
        }
        rest = &rest[at + 2..];
    }
    Some(body.to_owned())
}

/// cmd-alt-/: wraps the selection in the block comment pair, or unwraps it when it is wrapped.
pub fn toggle_block_comment(t: &str, sels: &[Sel], open: &str, close: &str, flat: bool) -> Option<Out> {
    toggle_block_comments(t, sels.iter().map(|&s| (s, (open, close))).collect(), flat)
}

/// [`toggle_block_comment`] where each selection has a pair of its own.
fn toggle_block_comments(t: &str, mut sels: Vec<(Sel, (&str, &str))>, flat: bool) -> Option<Out> {
    sels.sort_by_key(|(s, _)| (s.range().start, s.range().end));
    let mut edits = Vec::new();
    let mut out = Vec::new();
    let mut added = 0isize;
    for (s, (open, close)) in sels {
        let r = if s.empty() {
            line_start(t, s.head) + leading_ws(&t[line_start(t, s.head)..line_end(t, s.head)])..line_end(t, s.head)
        } else {
            s.range()
        };
        // The tokens may stand just outside the selection, as they do after the comment was made.
        let r = match block_comment_around(t, &r, open, close) {
            Some(around) if !s.empty() => around,
            _ => r,
        };
        let inner = &t[r.clone()];
        let (o, c) = (format!("{open} "), format!(" {close}"));
        if inner.trim().is_empty() && s.empty() {
            edits.push((r.start..r.start, format!("{open}  {close}")));
            out.push(Sel::caret((r.start as isize + added) as usize + open.len() + 1));
            added += (open.len() + close.len() + 2) as isize;
        } else if inner.starts_with(open) && inner.ends_with(close) && inner.len() >= open.len() + close.len() {
            let commented = &inner[open.len()..inner.len() - close.len()];
            let body = commented.strip_prefix(' ').unwrap_or(commented);
            let body = body.strip_suffix(' ').unwrap_or(body);
            let start = (r.start as isize + added) as usize;
            // Two comments side by side: without their outer tokens the code between them would be commented out.
            let Some(body) = unnest_comments(body, open, flat) else {
                out.push(Sel { anchor: start, head: start + inner.len() });
                continue;
            };
            // The end token goes, and with it the need to open the comment around this one again.
            let more = if is_slash_pair(open) && flat { reopened(&t[r.end..]).unwrap_or(0) } else { 0 };
            out.push(Sel { anchor: start, head: start + body.len() });
            added += body.len() as isize - (r.len() + more) as isize;
            edits.push((r.start..r.end + more, body));
        } else {
            let start = (r.start as isize + added) as usize + o.len();
            let body = nest_comments(inner, open, flat);
            out.push(Sel { anchor: start, head: start + body.len() });
            added += (o.len() + body.len() + c.len()) as isize - r.len() as isize;
            edits.push((r, format!("{o}{body}{c}")));
        }
    }
    (!edits.is_empty()).then_some(Out { edits, sels: out })
}

/// `r` with the comment tokens that stand right outside it, blanks aside.
fn block_comment_around(t: &str, r: &Range<usize>, open: &str, close: &str) -> Option<Range<usize>> {
    let start = t[..r.start].trim_end().strip_suffix(open)?.len();
    let rest = t[r.end..].trim_start().strip_prefix(close)?;
    Some(start..t.len() - rest.len())
}

/// The language whose comments the file at `path` takes: a `.json` file those of JSON with Comments, which many tools
/// read there; JSON Lines has none.
pub(super) fn comment_language<'a>(language: &'a str, path: &std::path::Path) -> &'a str {
    let json = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json"));
    if language == "json" && json { "jsonc" } else { language }
}

pub(super) fn comment(text: &str, sels: &[Sel], language: &str, block: bool) -> Option<Out> {
    if crate::lang::web::jsxtags::is_jsx(language) {
        const CHILD: (&str, &str) = ("{/*", "*/}");
        // cmd-/ takes the whole lines, and goes by where the first one starts.
        let ranges: Vec<Sel> = sels
            .iter()
            .map(|s| {
                if s.empty() || block {
                    return *s;
                }
                let lines = lines_of(text, &s.range());
                Sel { anchor: lines.start + leading_ws(&text[lines.clone()]), head: lines.end }
            })
            .collect();
        let starts: Vec<usize> = ranges
            .iter()
            .map(|s| {
                let at = if s.empty() { line_start(text, s.head) } else { s.range().start };
                let at = at + leading_ws(&text[at..line_end(text, at)]);
                match block_comment_around(text, &s.range(), CHILD.0, CHILD.1) {
                    Some(around) if !s.empty() => around.start,
                    _ => at,
                }
            })
            .collect();
        let children = jsx_children(text, &starts, language);
        if children.contains(&true) || block {
            let pairs =
                ranges.into_iter().zip(children).map(|(s, child)| (s, if child { CHILD } else { ("/*", "*/") }));
            return toggle_block_comments(text, pairs.collect(), true);
        }
    }
    let language = if in_cfml_script(text, sels, language) { "cfscript" } else { language };
    match comment_tokens(language) {
        (Some(line), _) if !block => toggle_line_comment(text, sels, line),
        (_, Some((open, close))) => toggle_block_comment(text, sels, open, close, has_flat_comments(language)),
        (Some(line), None) => toggle_line_comment(text, sels, line),
        _ => None,
    }
}
