//! SQL in Rust strings that no `language=` comment names: what sqlx, tokio-postgres, rusqlite and Diesel's `sql_query`
//! are given, and strings that can be nothing else (`SELECT … FROM` in capitals). A message that only begins like SQL
//! is left alone.

use super::Host;
use std::ops::Range;
use tree_sitter::Node;

const HOST: Host = Host::Rust;

const FUNCTIONS: &[&str] =
    &["query", "query_as", "query_scalar", "query_with", "query_as_with", "query_scalar_with", "raw_sql", "sql_query"];
const MACROS: &[&str] =
    &["query", "query_as", "query_scalar", "query_unchecked", "query_as_unchecked", "query_scalar_unchecked"];
const METHODS: &[&str] = &[
    "execute",
    "execute_raw",
    "execute_batch",
    "execute_typed",
    "batch_execute",
    "simple_query",
    "query",
    "query_one",
    "query_opt",
    "query_raw",
    "query_row",
    "query_map",
    "query_typed",
    "prepare",
    "prepare_cached",
    "prepare_typed",
    "copy_in",
    "copy_out",
];
/// What a statement begins with.
const STARTS: &[&str] = &[
    "select", "insert", "update", "delete", "with", "create", "alter", "drop", "truncate", "merge", "replace",
    "values", "explain", "copy", "grant", "revoke", "refresh", "lock", "begin", "commit", "rollback", "set", "pragma",
    "comment", "analyze", "vacuum", "call", "listen", "notify", "--", "/*",
];

/// The text of each SQL string outside `named`, the strings that have a language already.
pub(super) fn find(root: Node, text: &str, named: &[Range<usize>]) -> Vec<Vec<Range<usize>>> {
    let mut out = Vec::new();
    let mut end = 0;
    // A string is looked at only when it begins like SQL: the text is searched on every edit.
    for (quote, _) in text.match_indices('"') {
        let body = text[quote + 1..].trim_start_matches(['\\', '\n', '\r', ' ', '\t']);
        if quote < end || !STARTS.iter().any(|s| starts_with(body, s)) {
            continue;
        }
        let Some(literal) = literal_at(root, quote, text) else { continue };
        if !(is_argument(literal, text) || is_statement(body)) {
            continue;
        }
        let literals = joined(literal, text);
        end = literals.last().map_or(quote, |l| l.end_byte());
        let parts: Vec<_> = literals.into_iter().flat_map(|l| content(l, text)).collect();
        if !parts.is_empty() && !named.iter().any(|n| parts.iter().any(|p| p.start < n.end && n.start < p.end)) {
            out.push(parts);
        }
    }
    out
}

fn starts_with(text: &str, word: &str) -> bool {
    text.get(..word.len()).is_some_and(|t| t.eq_ignore_ascii_case(word))
        && !text[word.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
}

/// The string whose opening quote is at `quote`.
fn literal_at<'t>(root: Node<'t>, quote: usize, text: &str) -> Option<Node<'t>> {
    let node = root.descendant_for_byte_range(quote, quote + 1)?;
    let literal = std::iter::successors(Some(node), Node::parent).find(|n| HOST.literal(*n))?;
    // `r#"`: the prefix comes before the quote, and `b"…"` is no text.
    let prefix = &text[literal.start_byte()..quote];
    prefix.chars().all(|c| matches!(c, 'r' | '#')).then_some(literal)
}

/// `"SELECT a " + "FROM b"`, as sqlx's macros take it.
fn joined<'t>(literal: Node<'t>, text: &str) -> Vec<Node<'t>> {
    let mut out = vec![literal];
    let mut last = literal;
    while let Some(plus) = last.next_sibling().filter(|n| &text[n.byte_range()] == "+")
        && let Some(next) = plus.next_sibling().filter(|n| HOST.literal(*n))
    {
        out.push(next);
        last = next;
    }
    out
}

/// The macro a string is a direct argument of.
fn macro_of<'t>(literal: Node, text: &'t str) -> Option<&'t str> {
    let call = literal.parent().filter(|p| p.kind() == "token_tree")?.parent()?;
    let name = call.child_by_field_name("macro").filter(|_| call.kind() == "macro_invocation")?;
    text[name.byte_range()].rsplit("::").next()
}

/// The text of a string without its quotes and escapes, and without the `{…}` of a format.
fn content(literal: Node, text: &str) -> Vec<Range<usize>> {
    let parts = HOST.content(literal, text);
    let formats = ["format", "write", "writeln", "concatcp", "formatcp", "format_args"];
    if !macro_of(literal, text).is_some_and(|name| formats.contains(&name)) {
        return parts;
    }
    let mut values = Vec::new();
    for part in &parts {
        let mut at = part.start;
        while let Some(open) = text[at..part.end].find('{').map(|i| at + i) {
            // `{{` is a brace of the text.
            if text[open + 1..part.end].starts_with('{') {
                at = open + 2;
                continue;
            }
            let Some(close) = text[open..part.end].find('}').map(|i| open + i + 1) else { break };
            values.push(open..close);
            at = close;
        }
    }
    super::minus(parts, &values)
}

/// Whether the string is given to something that runs SQL.
fn is_argument(literal: Node, text: &str) -> bool {
    if let Some(name) = macro_of(literal, text) {
        return MACROS.contains(&name);
    }
    let last = |node: Node| text[node.byte_range()].rsplit("::").next().unwrap_or_default();
    let mut value = literal;
    while let Some(parent) = value.parent().filter(|p| p.kind() == "reference_expression") {
        value = parent;
    }
    let call = value.parent().filter(|p| p.kind() == "arguments").and_then(|p| p.parent());
    let Some(callee) = call.and_then(|c| c.child_by_field_name("function")) else { return false };
    // `query_as::<_, User>("…")`
    let callee = callee.child_by_field_name("function").unwrap_or(callee);
    match callee.kind() {
        "field_expression" => callee.child_by_field_name("field").is_some_and(|f| METHODS.contains(&last(f))),
        "scoped_identifier" if last(callee) == "new" => text[callee.byte_range()].contains("QueryBuilder"),
        _ => FUNCTIONS.contains(&last(callee)),
    }
}

/// Whether the text can only be a statement: its keywords are in capitals, unlike those of a sentence.
fn is_statement(text: &str) -> bool {
    const MADE: &str = "TABLE INDEX UNIQUE VIEW MATERIALIZED TYPE FUNCTION SCHEMA SEQUENCE TRIGGER EXTENSION OR TEMP \
                        TEMPORARY DATABASE ROLE VIRTUAL";
    let mut words = text.split_whitespace();
    let (Some(first), second) = (words.next(), words.next().unwrap_or_default()) else { return false };
    let mut has = |word: &str| second == word || words.any(|w| w == word);
    match first {
        "SELECT" => has("FROM"),
        "INSERT" => matches!(second, "INTO" | "OR" | "IGNORE"),
        "MERGE" => second == "INTO",
        "UPDATE" => has("SET"),
        "DELETE" => second == "FROM",
        "WITH" => has("AS") || text.contains(" AS("),
        "CREATE" | "ALTER" | "DROP" => MADE.split_whitespace().any(|made| made == second),
        "TRUNCATE" => second == "TABLE",
        _ => false,
    }
}
