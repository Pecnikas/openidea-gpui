//! TOML: strict parsing with every problem and the place of every value, formatting, and what the caret is on.

use crate::Problem;
use crate::value::{Data, Entry, Node, Span, Step};
use ::toml::Spanned;
use ::toml::de::{DeTable, DeValue};
use serde_json::Number;
use toml_parser::Source;
use toml_parser::decoder::Encoding;
use toml_parser::lexer::TokenKind;

pub fn parse(text: &str) -> (Option<Node>, Vec<Problem>) {
    let (table, errors) = DeTable::parse_recoverable(text);
    let mut problems: Vec<Problem> = errors
        .iter()
        .take(crate::json::MAX_PROBLEMS)
        .map(|e| {
            let mut span = e.span().unwrap_or(0..0);
            if span.is_empty() {
                // Something is missing here: mark the character before it, or a blank document shows nothing.
                let line = text[..span.start].rfind('\n').map_or(0, |i| i + 1);
                let before = text[line..span.start].trim_end();
                span = match before.chars().next_back() {
                    Some(c) => line + before.len() - c.len_utf8()..line + before.len(),
                    None => {
                        span.start..text[span.start..].chars().next().map_or(span.start, |c| span.start + c.len_utf8())
                    }
                };
            }
            let mut message = e.message().to_owned();
            if let Some(first) = message.get(..1) {
                message = first.to_uppercase() + &message[1..];
            }
            let code = if message.starts_with("Duplicate key") { "duplicate-key" } else { "syntax" };
            Problem::error(span, message, code)
        })
        .collect();
    problems.dedup_by(|a, b| a.span == b.span && a.message == b.message);
    (Some(Node::new(0..text.len(), Data::Object(entries(table.get_ref())))), problems)
}

fn entries(table: &DeTable<'_>) -> Vec<Entry> {
    let entry = |(key, value): (&Spanned<_>, &Spanned<DeValue<'_>>)| {
        let key: &Spanned<::toml::de::DeString<'_>> = key;
        Entry { key: key.get_ref().to_string(), key_span: key.span(), value: node(value) }
    };
    let mut entries: Vec<Entry> = table.iter().map(entry).collect();
    entries.sort_by_key(|e| e.key_span.start);
    entries
}

fn node(value: &Spanned<DeValue<'_>>) -> Node {
    let data = match value.get_ref() {
        DeValue::String(s) => Data::String(s.to_string()),
        DeValue::Integer(i) => match i64::from_str_radix(i.as_str(), i.radix()) {
            Ok(n) => Data::Number(n.into()),
            Err(_) => Data::Number(0.into()),
        },
        DeValue::Float(f) => match f.as_str().parse::<f64>().ok().and_then(Number::from_f64) {
            Some(n) => Data::Number(n),
            None => Data::Missing,
        },
        DeValue::Boolean(b) => Data::Bool(*b),
        // JSON has no dates: a schema describes them as strings.
        DeValue::Datetime(d) => Data::String(d.to_string()),
        DeValue::Array(items) => Data::Array(items.iter().map(node).collect()),
        DeValue::Table(table) => Data::Object(entries(table)),
    };
    Node::new(value.span(), data)
}

/// What is completed at the caret.
#[derive(Clone, Debug, PartialEq)]
pub struct Caret {
    /// The table a key belongs to, or the path of the value.
    pub path: Vec<Step>,
    pub kind: CaretKind,
    /// The text the completion replaces.
    pub replace: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaretKind {
    /// `[here]`: only tables make sense. `[[here]]` when `array`.
    Header { array: bool },
    /// A key, followed by its `=` already when `valued`.
    Key { valued: bool },
    /// A value; `quoted` inside quotes.
    Value { quoted: bool },
}

struct Open {
    array: bool,
    path: Vec<Step>,
    /// The key path of the entry being read in an inline table, or the index in an array.
    index: usize,
}

fn key_text(source: Source<'_>, token: toml_parser::lexer::Token) -> String {
    let raw = source.get(token).map(|r| r.as_str().to_owned()).unwrap_or_default();
    match token.kind().encoding() {
        Some(Encoding::BasicString | Encoding::LiteralString) => raw.trim_matches(['"', '\'']).to_owned(),
        _ => raw,
    }
}

/// Reads the tokens up to the caret, which works in a document that does not parse.
pub fn caret(text: &str, offset: usize) -> Option<Caret> {
    let source = Source::new(text);
    // Number of `[[name]]` headers so far, for the index of the last one.
    let mut arrays: Vec<(Vec<String>, usize)> = Vec::new();
    let mut table: Vec<Step> = Vec::new();
    let mut open: Vec<Open> = Vec::new();
    // The dotted key read so far; `after` its `=`.
    let (mut keys, mut after): (Vec<String>, bool) = (Vec::new(), false);
    // In a header: `[` or `[[`.
    let mut header: Option<bool> = None;
    let mut line_start = true;
    let mut last: Option<toml_parser::lexer::Token> = None;
    let mut dotted = true;

    let resolve = |arrays: &[(Vec<String>, usize)], keys: &[String]| -> Vec<Step> {
        let mut path = Vec::new();
        for (i, key) in keys.iter().enumerate() {
            path.push(Step::Key(key.clone()));
            if let Some((_, count)) = arrays.iter().find(|(name, _)| name[..] == keys[..=i]) {
                path.push(Step::Index(count - 1));
            }
        }
        path
    };

    let tokens: Vec<_> = source.lex().take_while(|t| t.kind() != TokenKind::Eof).collect();
    let mut word: Option<toml_parser::lexer::Token> = None;
    for (i, token) in tokens.iter().copied().enumerate() {
        let span = token.span();
        if span.start() >= offset {
            break;
        }
        let kind = token.kind();
        let ends_here = span.end() >= offset;
        let wordy = matches!(
            kind,
            TokenKind::Atom
                | TokenKind::BasicString
                | TokenKind::LiteralString
                | TokenKind::MlBasicString
                | TokenKind::MlLiteralString
        );
        if kind == TokenKind::Comment && ends_here {
            return None;
        }
        if ends_here && wordy {
            // A string closed right before the caret is complete.
            let raw = &text[span.start()..span.end()];
            let closed = raw.len() > 1 && raw.ends_with(['"', '\'']) && raw.starts_with(['"', '\'']);
            if closed && span.end() == offset {
                return None;
            }
            word = Some(token);
            break;
        }
        match kind {
            TokenKind::Whitespace | TokenKind::Comment => {}
            TokenKind::Newline => {
                // Values end with their line outside brackets.
                if open.is_empty() {
                    (keys, after, header, line_start, dotted) = (Vec::new(), false, None, true, true);
                }
            }
            TokenKind::LeftSquareBracket if line_start && open.is_empty() && !after => {
                let double = tokens.get(i + 1).is_some_and(|t| t.kind() == TokenKind::LeftSquareBracket);
                header = Some(double);
                line_start = false;
                (keys, dotted) = (Vec::new(), true);
            }
            TokenKind::LeftSquareBracket if header.is_some() => {}
            TokenKind::RightSquareBracket if header.is_some() => {
                if let Some(array) = header
                    && !keys.is_empty()
                {
                    if array {
                        match arrays.iter_mut().find(|(name, _)| *name == keys) {
                            Some((_, count)) => *count += 1,
                            None => arrays.push((keys.clone(), 1)),
                        }
                        // Arrays nested in an element start anew with it.
                        arrays.retain(|(name, _)| name.len() <= keys.len() || !name.starts_with(&keys));
                    }
                    table = resolve(&arrays, &keys);
                    keys = Vec::new();
                }
                if ends_here {
                    return None;
                }
            }
            TokenKind::Dot => dotted = true,
            TokenKind::Equals => after = true,
            TokenKind::LeftSquareBracket | TokenKind::LeftCurlyBracket => {
                let mut path = match open.last() {
                    Some(o) => o.path.clone(),
                    None => table.clone(),
                };
                if let Some(o) = open.last().filter(|o| o.array) {
                    path.push(Step::Index(o.index));
                }
                path.extend(keys.drain(..).map(Step::Key));
                open.push(Open { array: kind == TokenKind::LeftSquareBracket, path, index: 0 });
                (after, dotted) = (false, true);
            }
            TokenKind::RightSquareBracket | TokenKind::RightCurlyBracket => {
                open.pop();
                (keys, after) = (Vec::new(), true);
                if ends_here {
                    return None;
                }
            }
            TokenKind::Comma => {
                if let Some(o) = open.last_mut() {
                    o.index += 1;
                }
                (keys, after, dotted) = (Vec::new(), false, true);
            }
            _ if wordy => {
                let value = after || open.last().is_some_and(|o| o.array);
                if !value {
                    if !dotted {
                        // Two words in a row: the line is broken, the last one counts.
                        keys.clear();
                    }
                    keys.push(key_text(source, token));
                    dotted = false;
                }
                line_start = false;
            }
            _ => {}
        }
        last = Some(token);
    }
    let _ = last;
    let replace = match word {
        Some(t) => t.span().start()..t.span().end(),
        None => offset..offset,
    };
    let base = open.last().map_or(&table, |o| &o.path);
    if let Some(array) = header {
        // After the closing bracket nothing follows but a comment.
        if !dotted && word.is_none() {
            return None;
        }
        return Some(Caret { path: resolve(&arrays, &keys), kind: CaretKind::Header { array }, replace });
    }
    let quoted = word.is_some_and(|t| t.kind() != TokenKind::Atom);
    if open.last().is_some_and(|o| o.array) {
        let o = open.last()?;
        let path = o.path.iter().cloned().chain([Step::Index(o.index)]).collect();
        return Some(Caret { path, kind: CaretKind::Value { quoted }, replace });
    }
    if after {
        // `key = value |`: the value is there already.
        if keys.is_empty() {
            return None;
        }
        let between = &text[..offset];
        let line = between.rfind('\n').map_or(0, |i| i + 1);
        if word.is_none() && !between[line..].trim_end().ends_with('=') {
            return None;
        }
        let path = base.iter().cloned().chain(keys.into_iter().map(Step::Key)).collect();
        return Some(Caret { path, kind: CaretKind::Value { quoted }, replace });
    }
    if !dotted && word.is_none() {
        return None;
    }
    // A key only starts a line or follows a dot, a brace or a comma.
    if !dotted && word.is_some() {
        return None;
    }
    let path = base.iter().cloned().chain(keys.into_iter().map(Step::Key)).collect();
    let valued = text[replace.end..].trim_start_matches([' ', '\t']).starts_with(['=', '.']);
    Some(Caret { path, kind: CaretKind::Key { valued }, replace })
}

/// Formatted the way taplo does by default; `config` is the text of the project's `taplo.toml`.
/// `None` while the document has syntax errors.
pub fn format(text: &str, indent: &str, config: Option<&str>) -> Option<String> {
    if crate::too_deep(text).is_some() {
        return None;
    }
    use taplo::formatter::{Options, OptionsIncomplete, format_syntax};
    let parsed = taplo::parser::parse(text);
    if !parsed.errors.is_empty() {
        return None;
    }
    let mut options = Options { indent_string: indent.to_owned(), crlf: false, ..Options::default() };
    if let Some(formatting) =
        config.and_then(|c| c.parse::<::toml::Table>().ok()).and_then(|t| t.get("formatting").cloned())
        && let Ok(own) = formatting.try_into::<OptionsIncomplete>()
    {
        options.update(own);
    }
    Some(format_syntax(parsed.into_syntax(), options))
}
