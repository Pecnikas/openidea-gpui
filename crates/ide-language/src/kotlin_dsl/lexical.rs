//! What the characters of a Kotlin text say on their own: for the parts of a file whose syntax tree is broken.

use super::scan::{self, Kind, Token};
use ide_core::{OutlineItem, SymbolKind};

use std::ops::Range;

/// A word or a piece of text known without its surroundings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KotlinLexeme {
    Keyword,
    String,
    Escape,
    Number,
    Constant,
    Comment,
    DocComment,
    /// The name behind `fun`.
    Function,
    /// The name behind `class`, `interface`, `object` and `typealias`.
    Type,
}

const KEYWORDS: &[&str] = &[
    "as",
    "break",
    "class",
    "continue",
    "do",
    "else",
    "for",
    "fun",
    "if",
    "in",
    "interface",
    "is",
    "object",
    "package",
    "return",
    "super",
    "this",
    "throw",
    "try",
    "typealias",
    "val",
    "var",
    "when",
    "while",
];
/// Keywords in front of another word, names elsewhere.
const MODIFIERS: &[&str] = &[
    "abstract",
    "actual",
    "annotation",
    "companion",
    "const",
    "crossinline",
    "data",
    "enum",
    "expect",
    "external",
    "final",
    "infix",
    "inline",
    "inner",
    "internal",
    "lateinit",
    "noinline",
    "open",
    "operator",
    "out",
    "override",
    "private",
    "protected",
    "public",
    "reified",
    "sealed",
    "suspend",
    "tailrec",
    "value",
    "vararg",
];

/// The lexemes of a text, in order and apart from each other.
pub fn kotlin_lexemes(text: &str) -> Vec<(Range<usize>, KotlinLexeme)> {
    let (tokens, comments) = scan::tokens_and_comments(text);
    let word = |at: usize| {
        let token: Option<&Token> = tokens.get(at).filter(|t| t.kind == Kind::Word);
        token.map_or("", |t| &text[t.range.clone()])
    };
    let is = |at: usize, symbol: &str| tokens.get(at).is_some_and(|t| &text[t.range.clone()] == symbol);
    let mut found = Vec::with_capacity(tokens.len() / 2);
    for (at, token) in tokens.iter().enumerate() {
        let range = token.range.clone();
        let kind = match token.kind {
            Kind::Quote => KotlinLexeme::String,
            Kind::Text => {
                string(text, range, &mut found);
                continue;
            }
            // A character is read as a number.
            Kind::Number if text[range.clone()].starts_with('\'') => KotlinLexeme::String,
            Kind::Number => KotlinLexeme::Number,
            Kind::Word => {
                let before = at.wrapping_sub(1);
                let member = is(before, ".") || is(before, "?.");
                match word(at) {
                    "true" | "false" | "null" => KotlinLexeme::Constant,
                    name if KEYWORDS.contains(&name) => KotlinLexeme::Keyword,
                    _ if member => continue,
                    "import" if token.first => KotlinLexeme::Keyword,
                    _ if word(before) == "fun" && !is(at + 1, ".") && !is(at + 1, "<") => KotlinLexeme::Function,
                    _ if matches!(word(before), "class" | "interface" | "object" | "typealias") => KotlinLexeme::Type,
                    "catch" | "finally" | "init" | "constructor" | "where" | "by" | "get" | "set"
                        if structural(word(at), at, &tokens, text) =>
                    {
                        KotlinLexeme::Keyword
                    }
                    // `data class`, `private val`, `suspend fun`, and `vararg items: T` too.
                    name if MODIFIERS.contains(&name) && !word(at + 1).is_empty() && !tokens[at + 1].first => {
                        KotlinLexeme::Keyword
                    }
                    _ => continue,
                }
            }
            _ => continue,
        };
        found.push((range, kind));
    }
    found.extend(comments.into_iter().map(|range| {
        let doc = text[range.clone()].starts_with("/**") && range.len() > 4;
        (range, if doc { KotlinLexeme::DocComment } else { KotlinLexeme::Comment })
    }));
    found.sort_unstable_by_key(|(range, _)| range.start);
    found
}

/// Whether a word that may be a name stands where it is a part of the syntax.
fn structural(word: &str, at: usize, tokens: &[Token], text: &str) -> bool {
    let next = tokens.get(at + 1);
    let opens = |bracket| next.is_some_and(|t| t.kind == Kind::Open(bracket));
    let closed = at > 0 && matches!(tokens[at - 1].kind, Kind::Close(_));
    match word {
        "finally" => closed && opens(b'{'),
        "catch" => closed && opens(b'('),
        "init" => tokens[at].first && opens(b'{'),
        "constructor" => opens(b'('),
        "where" => at > 0 && next.is_some_and(|t| t.kind == Kind::Word),
        "by" => at > 0 && next.is_some_and(|t| t.kind == Kind::Word && !t.first),
        // `get() = 1`, `set(value) {`
        _ => {
            let Some(close) = next.filter(|_| opens(b'(')).and_then(|t| t.pair) else { return false };
            let body = tokens.get(close + 1).is_some_and(|t| matches!(&text[t.range.clone()], "=" | ":" | "{"));
            let plain = (at..=close).all(|n| !matches!(tokens[n].kind, Kind::Quote | Kind::Number));
            tokens[at].first && body && plain && close - at <= 3
        }
    }
}

/// The text of a string with its escapes apart.
fn string(text: &str, range: Range<usize>, found: &mut Vec<(Range<usize>, KotlinLexeme)>) {
    let raw = text[..range.start].ends_with("\"\"\"");
    let mut from = range.start;
    while !raw && let Some(at) = text[from..range.end].find('\\').map(|n| from + n) {
        let Some(escaped) = text[at + 1..range.end].chars().next() else { break };
        let len = if escaped == 'u' { 6 } else { 1 + escaped.len_utf8() };
        let end = text.floor_char_boundary((at + len).min(range.end));
        if from < at {
            found.push((from..at, KotlinLexeme::String));
        }
        found.push((at..end, KotlinLexeme::Escape));
        from = end;
    }
    if from < range.end {
        found.push((from..range.end, KotlinLexeme::String));
    }
}

/// The declarations at the top level of a text and in its classes, without those around them: for the structure of a file
/// whose syntax tree is broken.
pub(crate) fn kotlin_declarations(text: &str) -> Vec<OutlineItem> {
    let tokens = scan::tokens(text);
    let lines = ide_text::Document::new(text);
    let word = |at: usize| {
        let token: Option<&Token> = tokens.get(at).filter(|t| t.kind == Kind::Word);
        token.map_or("", |t| &text[t.range.clone()])
    };
    let is = |at: usize, symbol: &str| tokens.get(at).is_some_and(|t| &text[t.range.clone()] == symbol);
    // The place behind `<…>`.
    let generics = |at: usize| {
        let mut depth = 0;
        let within = (at..tokens.len().min(at + 80)).find(|n| {
            depth += i32::from(is(*n, "<")) - i32::from(is(*n, ">"));
            depth == 0
        });
        if is(at, "<") { within.map_or(at, |end| end + 1) } else { at }
    };
    let mut out = Vec::new();
    let mut at = 0;
    while at < tokens.len() {
        let token = &tokens[at];
        let kind = match word(at) {
            "class" if word(at.wrapping_sub(1)) == "enum" => SymbolKind::Enum,
            "class" | "object" => SymbolKind::Class,
            "interface" => SymbolKind::Interface,
            "fun" if word(at + 1) != "interface" => SymbolKind::Function,
            "val" | "var" => SymbolKind::Property,
            _ => {
                // What is in parentheses or in a block declares nothing that is shown.
                at = match token.kind {
                    Kind::Open(_) => token.pair.unwrap_or(at) + 1,
                    _ => at + 1,
                };
                continue;
            }
        };
        let typed = matches!(kind, SymbolKind::Class | SymbolKind::Enum | SymbolKind::Interface);
        let mut name = if typed { at + 1 } else { generics(at + 1) };
        // `fun List<Int>.name`
        while !typed && !word(name).is_empty() {
            let behind = generics(name + 1);
            if !is(behind, ".") && !is(behind, "?.") {
                break;
            }
            name = behind + 1;
        }
        let companion = word(at.wrapping_sub(1)) == "companion" && (word(name).is_empty() || tokens[name].first);
        if word(name).is_empty() && !companion || is(at.wrapping_sub(1), "::") {
            at += 1;
            continue;
        }
        if companion {
            name = at - 1;
        }
        // To the brace that closes it, or to the end of its line.
        let mut end = name.max(at) + 1;
        let mut body = None;
        while let Some(next) = tokens.get(end).filter(|t| !t.first || t.kind != Kind::Word) {
            match next.kind {
                Kind::Close(_) => break,
                Kind::Open(b'{') => {
                    body = Some(end);
                    end = next.pair.unwrap_or(end) + 1;
                    break;
                }
                Kind::Open(_) => end = next.pair.unwrap_or(end) + 1,
                _ => end += 1,
            }
        }
        let mut start = at;
        while start > 0 && !tokens[start].first {
            start -= 1;
        }
        let span = |range: Range<usize>| ide_core::Range {
            start: lines.byte_to_pos(range.start),
            end: lines.byte_to_pos(range.end),
        };
        out.push(OutlineItem {
            name: word(name).trim_matches('`').to_owned(),
            detail: None,
            kind,
            range: span(tokens[start].range.start..tokens[end - 1].range.end),
            selection_range: span(tokens[name].range.clone()),
            children: Vec::new(),
            visibility: None,
            implements: None,
            self_type: None,
        });
        // The members of a class are next, the body of a function is passed over.
        at = match body {
            Some(open) if typed => open + 1,
            _ => end,
        };
    }
    out
}
