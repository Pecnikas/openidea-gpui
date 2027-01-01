//! The colours of files with one rule or value per line: `.env`, `CODEOWNERS`, ignore files and pip's requirements.
//! Each is read once from start to end. What the lines mean is checked in `ide-formats`.

use super::Paint;

const BOM: &str = "\u{feff}";

/// The pieces of a text in order; neighbours of one colour become one.
#[derive(Default)]
struct Paints(Vec<Paint>);

impl Paints {
    fn put(&mut self, start: usize, len: usize, name: &'static str) {
        match self.0.last_mut() {
            _ if len == 0 => {}
            Some((last, n)) if last.end == start && *n == name => last.end += len,
            _ => self.0.push((start..start + len, name)),
        }
    }
}

/// The lines of `text` without their ends, and where each starts.
fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut at = if text.starts_with(BOM) { BOM.len() } else { 0 };
    text[at..].split_inclusive('\n').map(move |raw| {
        let start = at;
        at += raw.len();
        (start, raw.trim_end_matches(['\n', '\r']))
    })
}

fn blanks(s: &str) -> usize {
    s.len() - s.trim_start().len()
}

fn first_len(s: &str) -> usize {
    s.chars().next().map_or(0, char::len_utf8)
}

/// The length of the variable name `s` starts with.
fn variable(s: &str) -> usize {
    if s.starts_with(|c: char| c.is_ascii_digit()) {
        return 0;
    }
    s.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count()
}

/// `.env`: a quoted value may span lines.
pub fn env(text: &str) -> Vec<Paint> {
    let mut out = Paints::default();
    let mut at = if text.starts_with(BOM) { BOM.len() } else { 0 };
    while at < text.len() {
        let end = env_line(text, at, &mut out);
        at = text[end..].find('\n').map_or(text.len(), |i| end + i + 1);
    }
    out.0
}

/// The end of the line `at` is in, without its line break.
fn line_end(text: &str, at: usize) -> usize {
    let rest = &text[at..];
    at + rest[..rest.find('\n').unwrap_or(rest.len())].trim_end_matches('\r').len()
}

/// Paints the line at `at` and returns where it ends: below, when a quoted value does.
fn env_line(text: &str, at: usize, out: &mut Paints) -> usize {
    let end = line_end(text, at);
    let mut at = at + blanks(&text[at..end]);
    if text[at..end].starts_with('#') {
        out.put(at, end - at, "comment");
        return end;
    }
    let sign = text[at..end].find('=').map(|i| at + i);
    let mut exported = false;
    if let Some(rest) = text[at..end].strip_prefix("export")
        && rest.starts_with([' ', '\t'])
        && sign.is_none_or(|s| !text[at + 6..s].trim().is_empty())
    {
        out.put(at, 6, "keyword");
        at += 6 + blanks(rest);
        exported = true;
    }
    let Some(sign) = sign else {
        if exported {
            out.put(at, text[at..end].trim_end().len(), "property");
        }
        return end;
    };
    out.put(at, text[at..sign].trim_end().len(), "property");
    out.put(sign, 1, "operator");
    let value = sign + 1 + blanks(&text[sign + 1..end]);
    match text[value..end].chars().next() {
        Some(quote @ ('"' | '\'' | '`')) => {
            let Some(close) = closing(&text[value + 1..], quote).map(|i| value + i + 2) else {
                // Nothing closes it: only this line is taken for the value.
                env_value(text, value, end, quote, out);
                return end;
            };
            env_value(text, value, close, quote, out);
            let end = line_end(text, close);
            plain_value(text, close, end, out);
            end
        }
        _ => {
            plain_value(text, value, end, out);
            end
        }
    }
}

/// The `quote` that ends a value; as the check of `.env` files finds it.
fn closing(text: &str, quote: char) -> Option<usize> {
    let mut escaped = false;
    text.char_indices().find_map(|(i, c)| {
        let hit = c == quote && !escaped;
        escaped = c == '\\' && !escaped;
        hit.then_some(i)
    })
}

/// What is written without quotes, and the comment after it.
fn plain_value(text: &str, start: usize, end: usize, out: &mut Paints) {
    let value = &text[start..end];
    let before = |i: usize| text[..start + i].ends_with([' ', '\t']);
    let comment = value.match_indices('#').map(|(i, _)| i).find(|i| before(*i));
    let kept = value[..comment.unwrap_or(value.len())].trim_end();
    match kept.to_ascii_lowercase().as_str() {
        "true" | "false" | "yes" | "no" | "on" | "off" => out.put(start, kept.len(), "constant"),
        v if v.bytes().all(|b| b.is_ascii_digit()) => out.put(start, kept.len(), "number"),
        _ => {
            let lead = blanks(kept);
            env_value(text, start + lead, start + kept.len(), ' ', out);
        }
    }
    if let Some(comment) = comment {
        out.put(start + comment, value.len() - comment, "comment");
    }
}

/// A value with the variables in it; those in `'…'` and `` `…` `` stay text.
fn env_value(text: &str, start: usize, end: usize, quote: char, out: &mut Paints) {
    if matches!(quote, '\'' | '`') {
        out.put(start, end - start, "string");
        return;
    }
    let mut open = 0usize;
    let mut i = start;
    while i < end {
        let rest = &text[i..end];
        let next = rest.as_bytes().get(1).copied().unwrap_or_default();
        let (len, name) = match rest.as_bytes()[0] {
            b'\\' if next == b'$' || quote == '"' && b"nrt\"\\".contains(&next) => (2, "string.escape"),
            b'$' if next == b'$' => (2, "string"),
            b'$' if next == b'{' && variable(&rest[2..]) > 0 => {
                open += 1;
                let len = 2 + variable(&rest[2..]);
                out.put(i, len, "variable");
                i += len;
                // `${NAME:-default}`, `${NAME:?message}`
                let rest = &text[i..end];
                let colon = usize::from(rest.starts_with(':'));
                let sign = usize::from(rest[colon..].starts_with(['-', '+', '?', '=']));
                (if sign > 0 { colon + sign } else { 0 }, "operator")
            }
            b'$' if variable(&rest[1..]) > 0 => (1 + variable(&rest[1..]), "variable"),
            b'}' if open > 0 => {
                open -= 1;
                (1, "variable")
            }
            _ => (first_len(rest), "string"),
        };
        out.put(i, len, name);
        i += len;
    }
}

/// The heading of a GitLab section: `[Name]`, `^[Name]` for an optional one, `[Name][2]` with its approvals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Heading<'a> {
    pub optional: bool,
    pub name: &'a str,
    pub approvals: Option<&'a str>,
    /// Where the default owners follow.
    pub end: usize,
}

/// The heading `line` starts with. `[ab]*.rb @a` is a pattern.
pub fn heading(line: &str) -> Option<Heading<'_>> {
    let optional = line.starts_with('^');
    let inner = line[usize::from(optional)..].strip_prefix('[')?;
    let (name, rest) = inner.split_once(']')?;
    let digits = |s: &&str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let approvals = rest.strip_prefix('[').and_then(|r| r.split_once(']')).map(|(n, _)| n).filter(digits);
    let rest = &rest[approvals.map_or(0, |n| n.len() + 2)..];
    let whole = !name.trim().is_empty() && (rest.is_empty() || rest.starts_with(char::is_whitespace));
    whole.then_some(Heading { optional, name, approvals, end: line.len() - rest.len() })
}

/// The end of the pattern at the start of `s`: the first blank that is not escaped.
pub fn pattern_end(s: &str) -> usize {
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if !escaped && c.is_whitespace() {
            return i;
        }
        escaped = c == '\\' && !escaped;
    }
    s.len()
}

/// `CODEOWNERS` of GitHub and GitLab.
pub fn owners(text: &str) -> Vec<Paint> {
    let mut out = Paints::default();
    for (start, line) in lines(text) {
        let start = start + blanks(line);
        let line = line.trim_start();
        if line.starts_with('#') {
            out.put(start, line.len(), "comment");
            continue;
        }
        let end = match heading(line) {
            Some(h) => {
                let name = start + usize::from(h.optional) + 1;
                out.put(start, usize::from(h.optional), "operator");
                out.put(name - 1, 1, "punctuation.bracket");
                out.put(name, h.name.len(), "keyword");
                let close = name + h.name.len();
                out.put(close, 1, "punctuation.bracket");
                if let Some(approvals) = h.approvals {
                    out.put(close + 1, 1, "punctuation.bracket");
                    out.put(close + 2, approvals.len(), "number");
                    out.put(close + 2 + approvals.len(), 1, "punctuation.bracket");
                }
                h.end
            }
            None => {
                let end = pattern_end(line);
                pattern(&line[..end], start, &mut out);
                end
            }
        };
        let mut at = end;
        while at < line.len() {
            let rest = &line[at..];
            let word = rest.trim_start().split(char::is_whitespace).next().unwrap_or_default();
            at += blanks(rest);
            if word.starts_with('#') {
                out.put(start + at, line.len() - at, "comment");
                break;
            }
            match word {
                _ if word.starts_with("@@") => out.put(start + at, word.len(), "constant"),
                _ if word.contains('@') => out.put(start + at, word.len(), "property"),
                _ => {}
            }
            at += word.len();
        }
    }
    out.0
}

/// `.gitignore`, `.dockerignore` and their like.
pub fn ignore(text: &str) -> Vec<Paint> {
    let mut out = Paints::default();
    for (start, line) in lines(text) {
        if line.starts_with('#') {
            out.put(start, line.len(), "comment");
        } else {
            pattern(line.trim_end(), start, &mut out);
        }
    }
    out.0
}

/// A path with wildcards.
fn pattern(s: &str, start: usize, out: &mut Paints) {
    let mut i = usize::from(s.starts_with('!'));
    out.put(start, i, "keyword");
    while i < s.len() {
        let rest = &s[i..];
        let (len, name) = match rest.as_bytes()[0] {
            b'\\' if rest.len() > 1 => (1 + first_len(&rest[1..]), "string.escape"),
            b'*' | b'?' => (1, "string.regex"),
            b'[' => {
                // A `]` right after the bracket belongs to the set.
                let from = 1 + usize::from(rest[1..].starts_with(['!', '^']));
                let from = from + first_len(&rest[from..]);
                match rest[from..].find(']') {
                    Some(close) => (from + close + 1, "string.regex"),
                    None => {
                        out.put(start + i, rest.len(), "string");
                        return;
                    }
                }
            }
            _ => (first_len(rest), "string"),
        };
        out.put(start + i, len, name);
        i += len;
    }
}

/// Where a line of a requirements file is, which a `\` at the end of a line carries over.
#[derive(Clone, Copy, PartialEq)]
enum Pip {
    Start,
    /// After the name of a package.
    Versions,
    /// The extras in its brackets.
    Extras,
    /// After `;`.
    Marker,
    /// What an option takes, a path or a URL.
    Value,
    Comment,
}

/// pip's requirements and constraints, in the colours PyCharm gives them.
pub fn requirements(text: &str) -> Vec<Paint> {
    let mut out = Paints::default();
    let mut state = Pip::Start;
    for (start, line) in lines(text) {
        let joined = line.ends_with('\\') && !line.trim_start().starts_with('#');
        let body = &line[..line.len() - usize::from(joined)];
        state = requirement(body, start, state, &mut out);
        if !joined {
            state = Pip::Start;
        } else {
            out.put(start + body.len(), 1, if state == Pip::Comment { "comment" } else { "operator" });
        }
    }
    out.0
}

fn requirement(line: &str, start: usize, mut state: Pip, out: &mut Paints) -> Pip {
    let mut i = 0;
    // Between two words: only there a comment or an option begins.
    let mut apart = true;
    // Right after the name of an option.
    let mut option = false;
    let mut word_end = 0;
    while i < line.len() {
        let rest = &line[i..];
        if state == Pip::Comment || apart && rest.starts_with('#') {
            out.put(start + i, rest.len(), "comment");
            return Pip::Comment;
        }
        if i >= word_end {
            word_end = i + rest.find(char::is_whitespace).unwrap_or(rest.len());
        }
        let word = &line[i..word_end];
        if word.is_empty() {
            i += first_len(rest);
            apart = true;
            continue;
        }
        let run = |of: &[char]| word.find(|c: char| !of.contains(&c)).unwrap_or(word.len());
        let quoted = rest.starts_with(['"', '\'']);
        let (len, name) = match state {
            _ if apart && word.starts_with('-') && word.len() > 1 => {
                state = Pip::Value;
                // `--name=value`, `-rvalue`
                let long = word.starts_with("--");
                (if long { word.find('=').unwrap_or(word.len()) } else { 1 + first_len(&word[1..]) }, "keyword")
            }
            Pip::Value if option && word.starts_with('=') => (1, "operator"),
            Pip::Value => match word.find("${") {
                Some(0) => (word.find('}').map_or(word.len(), |e| e + 1), "variable"),
                found => (found.unwrap_or(word.len()), "string"),
            },
            Pip::Start if is_location(rest, word) => {
                state = Pip::Value;
                continue;
            }
            Pip::Start => {
                state = Pip::Versions;
                let name = word.find(|c: char| !(c.is_alphanumeric() || "-_.".contains(c))).unwrap_or(word.len());
                (name, "keyword")
            }
            Pip::Versions | Pip::Extras if word.starts_with([',', ';']) => {
                state = if word.starts_with(';') { Pip::Marker } else { state };
                (1, "punctuation.delimiter")
            }
            Pip::Versions if word.starts_with('@') => {
                state = Pip::Value;
                (1, "operator")
            }
            Pip::Versions if word.starts_with('[') => {
                state = Pip::Extras;
                (1, "punctuation.bracket")
            }
            Pip::Extras if word.starts_with(']') => {
                state = Pip::Versions;
                (1, "punctuation.bracket")
            }
            Pip::Extras => (word.find([',', ']', ';']).unwrap_or(word.len()), "variable"),
            Pip::Marker if quoted => {
                let quote = rest.chars().next().unwrap_or_default();
                (rest[1..].find(quote).map_or(rest.len(), |e| e + 2), "string")
            }
            _ if word.starts_with(['(', ')']) => (1, "punctuation.bracket"),
            _ if run(&SIGNS) > 0 => (run(&SIGNS), "operator"),
            Pip::Marker => {
                let len = word.find(|c| SIGNS.contains(&c) || "()\"'".contains(c)).unwrap_or(word.len());
                let keyword = matches!(&word[..len], "and" | "or" | "in" | "not");
                (len, if keyword { "keyword" } else { "variable" })
            }
            _ => {
                let end = |c: char| SIGNS.contains(&c) || ",;()".contains(c);
                (word.find(end).unwrap_or(word.len()).max(first_len(word)), "string")
            }
        };
        out.put(start + i, len, name);
        i += len;
        option = name == "keyword" && state == Pip::Value;
        apart = false;
    }
    state
}

const SIGNS: [char; 6] = ['=', '<', '>', '~', '!', '^'];

/// Whether a line starts with a path or a URL instead of a package.
fn is_location(rest: &str, word: &str) -> bool {
    let named = word.contains('@') || rest[word.len()..].trim_start().starts_with('@');
    word.starts_with(['.', '/', '~', '\\', '$']) || !named && word.contains(['/', '\\'])
}
