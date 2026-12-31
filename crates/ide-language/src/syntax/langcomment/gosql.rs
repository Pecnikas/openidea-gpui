//! SQL in Go strings that no `language=` comment names, told by how the text begins and where it is used: a statement
//! (`SELECT … FROM`), a clause of one (`LEFT JOIN …`), an argument of a database call, of go-jet's `Raw…` or of
//! squirrel's builders, and the package's constants joined into such a string. A message that only begins like SQL
//! ("update failed") is left alone: colours that are missing are better than wrong ones.

use super::{Host, children};
use std::collections::HashSet;
use std::ops::Range;
use tree_sitter::Node;

const HOST: Host = Host::Go;

/// Strings joined with `+`, and what is joined with them.
struct Fragment<'t> {
    literals: Vec<Node<'t>>,
    names: Vec<&'t str>,
    /// Something other than a literal is a part of it.
    joined: bool,
    top: Node<'t>,
}

/// The text of each SQL string outside `named`, the strings that have a language already.
pub(super) fn find(root: Node, text: &str, named: &[Range<usize>]) -> Vec<Vec<Range<usize>>> {
    let libraries = Libraries { jet: text.contains("go-jet/jet"), squirrel: text.contains("Masterminds/squirrel") };
    let mut fragments = fragments(root, text);
    fragments
        .retain(|f| !f.literals.iter().any(|l| named.iter().any(|n| n.start < l.end_byte() && l.start_byte() < n.end)));
    let mut sql: Vec<bool> = fragments.iter().map(|f| f.is_sql(text, &libraries)).collect();

    // A constant that is joined into SQL is a part of it: the columns of a SELECT.
    let mut parts: HashSet<&str> = HashSet::new();
    let mut from: Vec<usize> = (0..fragments.len()).filter(|i| sql[*i]).collect();
    while !from.is_empty() {
        parts.extend(from.iter().flat_map(|i| &fragments[*i].names));
        from = (0..fragments.len())
            .filter(|i| !sql[*i] && declared(fragments[*i].top, text).is_some_and(|name| parts.contains(name)))
            .filter(|i| is_expression(&text[fragments[*i].top.byte_range()]))
            .collect();
        from.iter().for_each(|i| sql[*i] = true);
    }

    let found = fragments.iter().zip(sql).filter(|(_, sql)| *sql);
    found.flat_map(|(f, _)| f.content(text)).collect()
}

/// The libraries the file imports whose functions take SQL.
struct Libraries {
    jet: bool,
    squirrel: bool,
}

fn fragments<'t>(root: Node<'t>, text: &'t str) -> Vec<Fragment<'t>> {
    let mut found = Vec::new();
    let mut open = vec![root];
    while let Some(node) = open.pop() {
        match node.kind() {
            "import_declaration" | "comment" => continue,
            // The tag of a struct's field.
            "field_declaration" => {
                open.extend(node.child_by_field_name("type"));
                continue;
            }
            _ => {}
        }
        if !HOST.literal(node) && !HOST.join(node, text) {
            open.extend(children(node).filter(Node::is_named));
            continue;
        }
        let mut fragment = Fragment { literals: Vec::new(), names: Vec::new(), joined: false, top: node };
        let mut parts = vec![node];
        while let Some(part) = parts.pop() {
            if HOST.literal(part) {
                fragment.literals.push(part);
            } else if HOST.join(part, text) {
                parts.extend(children(part).filter(|c| c.is_named() && !c.is_extra()));
            } else {
                fragment.joined = true;
                if part.kind() == "identifier" {
                    fragment.names.push(&text[part.byte_range()]);
                }
                open.push(part);
            }
        }
        if !fragment.literals.is_empty() {
            fragment.literals.reverse();
            found.push(fragment);
        }
    }
    found.sort_by_key(|f| f.literals[0].start_byte());
    found
}

/// The name of the package's constant or variable whose value `value` is.
fn declared<'t>(value: Node<'t>, text: &'t str) -> Option<&'t str> {
    let list = value.parent().filter(|p| p.kind() == "expression_list")?;
    let spec = list.parent().filter(|p| matches!(p.kind(), "const_spec" | "var_spec"))?;
    let at = children(list).filter(Node::is_named).position(|c| c.id() == value.id())?;
    let name = children(spec).filter(|c| c.kind() == "identifier").nth(at)?;
    let outer = std::iter::successors(spec.parent(), Node::parent).find(|p| p.kind().ends_with("_declaration"))?;
    outer.parent().is_some_and(|p| p.kind() == "source_file").then(|| &text[name.byte_range()])
}

/// The call `value` is an argument of: its function's name and whether `value` is its first string or name for one.
fn call<'t>(value: Node<'t>, text: &'t str) -> Option<(&'t str, bool)> {
    let arguments = value.parent().filter(|p| p.kind() == "argument_list")?;
    let function = arguments.parent()?.child_by_field_name("function")?;
    let name = match function.kind() {
        "selector_expression" => function.child_by_field_name("field")?,
        "identifier" => function,
        _ => return None,
    };
    let first = children(arguments).find(|c| HOST.literal(*c) || HOST.join(*c, text));
    Some((&text[name.byte_range()], first.is_some_and(|f| f.id() == value.id())))
}

impl Fragment<'_> {
    fn is_sql(&self, text: &str, libraries: &Libraries) -> bool {
        let first = &text[self.literals[0].byte_range()];
        let raw = first.starts_with('`');
        let own: String;
        let begin = if raw {
            &first[1..]
        } else {
            own = first[1..].replace("\\n", "\n").replace("\\t", "\t");
            &own
        };
        let begin = begin.trim_end_matches(['`', '"']);
        let call = call(self.top, text);
        if let Some((name, first)) = call {
            if is_message(name) {
                return false;
            }
            if first && libraries.jet && name.starts_with("Raw") {
                return true;
            }
            if first && libraries.squirrel && takes_clause(name) && begin.trim().contains(char::is_whitespace) {
                return true;
            }
        }
        let database = call.is_some_and(|(name, _)| takes_statement(name));
        begins_sql(begin, Hints { joined: self.joined || self.literals.len() > 1, raw, database })
    }

    /// The text without quotes and escapes, and without the verbs of a format. In several parts where a line break
    /// written as `\n` is all that keeps two words apart.
    fn content(&self, text: &str) -> Vec<Vec<Range<usize>>> {
        let format = call(self.top, text).is_some_and(|(name, first)| first && name.ends_with('f'));
        let mut parts: Vec<Vec<Range<usize>>> = vec![Vec::new()];
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        for literal in &self.literals {
            for piece in HOST.content(*literal, text) {
                let pieces = if format { without_verbs(text, piece) } else { vec![piece] };
                for piece in pieces {
                    let last = parts.last_mut().expect("starts with one");
                    let glued = last.last().is_some_and(|before| {
                        text[before.end..piece.start].starts_with('\\')
                            && word(text[..before.end].chars().next_back())
                            && word(text[piece.start..].chars().next())
                    });
                    if glued {
                        parts.push(vec![piece]);
                    } else {
                        last.push(piece);
                    }
                }
            }
        }
        parts.retain(|p| !p.is_empty());
        parts
    }
}

/// `range` without `%s`, `%[1]d` and the like; `%%` stays.
fn without_verbs(text: &str, range: Range<usize>) -> Vec<Range<usize>> {
    let bytes = &text.as_bytes()[..range.end];
    let (mut out, mut from, mut at) = (Vec::new(), range.start, range.start);
    while at < range.end {
        if bytes[at] != b'%' {
            at += 1;
            continue;
        }
        let flags = bytes[at + 1..].iter().take_while(|b| b"+-#0123456789.[]*".contains(b)).count();
        let verb = at + 1 + flags;
        if bytes.get(verb).is_some_and(u8::is_ascii_alphabetic) {
            if at > from {
                out.push(from..at);
            }
            from = verb + 1;
            at = from;
        } else {
            at = (verb + 1).min(range.end);
        }
    }
    if from < range.end {
        out.push(from..range.end);
    }
    out
}

/// Functions of `database/sql`, pgx and sqlx whose string is a statement, however it is written.
fn takes_statement(name: &str) -> bool {
    let name = name.strip_suffix("Context").unwrap_or(name);
    matches!(
        name,
        "Query"
            | "QueryRow"
            | "Queryx"
            | "QueryRowx"
            | "Exec"
            | "MustExec"
            | "NamedExec"
            | "NamedQuery"
            | "Prepare"
            | "Preparex"
            | "PrepareNamed"
            | "Queue"
    )
}

/// Squirrel's builders of a part of a statement.
fn takes_clause(name: &str) -> bool {
    matches!(
        name,
        "Where"
            | "Having"
            | "Suffix"
            | "Prefix"
            | "Expr"
            | "JoinClause"
            | "Join"
            | "LeftJoin"
            | "RightJoin"
            | "InnerJoin"
            | "CrossJoin"
            | "Column"
            | "OrderBy"
            | "GroupBy"
            | "OrderByClause"
    )
}

/// Functions whose string is read by people: errors, logs and the names of tests.
fn is_message(name: &str) -> bool {
    const BEGIN: &[&str] =
        &["Error", "Wrap", "Fatal", "Panic", "Log", "Info", "Warn", "Debug", "Trace", "Skip", "WithMessage"];
    matches!(name, "New" | "Run" | "panic") || BEGIN.iter().any(|b| name.starts_with(b))
}

#[derive(Clone, Copy)]
struct Hints {
    /// More text or a value is joined to it.
    joined: bool,
    raw: bool,
    /// It is given to a function that takes a statement.
    database: bool,
}

/// `text` after spaces, comments and opening parentheses.
fn after_comments(mut text: &str) -> &str {
    loop {
        text = text.trim_start_matches(|c: char| c.is_whitespace() || c == '(');
        text = if text.starts_with("--") {
            text.split_once('\n').map_or("", |(_, rest)| rest)
        } else if let Some(comment) = text.strip_prefix("/*") {
            comment.split_once("*/").map_or("", |(_, rest)| rest)
        } else {
            return text;
        };
    }
}

fn begins_sql(text: &str, hints: Hints) -> bool {
    let text = after_comments(text);
    // A part from the middle of a statement: `recent AS (SELECT …)`.
    if text.contains("(SELECT ") || text.contains("(WHERE ") {
        return true;
    }
    let word_end = text.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(text.len());
    let (first, rest) = text.split_at(word_end);
    if first.is_empty() || !rest.starts_with(|c: char| c.is_whitespace() || c == '(') {
        return false;
    }
    let upper = first.bytes().all(|b| b.is_ascii_uppercase());
    // Prose is written in small letters, so are its "from" and "set": capitals ask for capitals.
    let same = |word: &str, keyword: &str| if upper { word == keyword } else { word.eq_ignore_ascii_case(keyword) };
    let words = || rest.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').filter(|w| !w.is_empty());
    let has = |keyword: &str| words().any(|w| same(w, keyword));
    let next = |keywords: &[&str]| words().next().is_some_and(|w| keywords.iter().any(|k| same(w, k)));
    let more = hints.joined || !rest.trim().is_empty();
    if !upper && !hints.raw && !hints.database && rest.contains(": ") {
        return false;
    }
    // What a sentence has no use for.
    let code = rest.contains(['*', '=', '(', ';', '?', '$'])
        || rest.contains("::")
        || hints.raw && text.contains('\n')
        || hints.database;

    let statement = match first.to_ascii_uppercase().as_str() {
        "SELECT" => {
            let value = rest.contains(['*', '(', '$', '\'', ',', '=']) || words().next().is_some_and(is_number);
            has("FROM") || upper && has("AS") || upper && (value || hints.joined) || hints.database && more
        }
        "INSERT" | "MERGE" => next(&["INTO"]),
        "UPDATE" => has("SET") || upper && hints.joined,
        "DELETE" => next(&["FROM"]),
        "WITH" => has("AS") && rest.contains('(') || upper && hints.joined,
        "TRUNCATE" | "LOCK" => next(&["TABLE"]) || hints.database && more,
        "GRANT" | "REVOKE" => has("ON"),
        "EXPLAIN" if has("SELECT") => true,
        "EXPLAIN" | "VACUUM" | "ANALYZE" | "REINDEX" => hints.database && more,
        "CREATE" | "ALTER" | "DROP" => {
            const BEFORE: &[&str] = &[
                "OR",
                "REPLACE",
                "UNIQUE",
                "TEMP",
                "TEMPORARY",
                "UNLOGGED",
                "MATERIALIZED",
                "GLOBAL",
                "LOCAL",
                "FOREIGN",
            ];
            const OBJECTS: &[&str] = &[
                "TABLE",
                "INDEX",
                "VIEW",
                "TYPE",
                "SCHEMA",
                "SEQUENCE",
                "FUNCTION",
                "PROCEDURE",
                "TRIGGER",
                "EXTENSION",
                "DATABASE",
                "ROLE",
                "USER",
                "POLICY",
                "DOMAIN",
                "PUBLICATION",
                "SUBSCRIPTION",
            ];
            let object = words().find(|w| !BEFORE.iter().any(|b| same(w, b)));
            object.is_some_and(|w| OBJECTS.iter().any(|o| same(w, o)))
        }
        _ => false,
    };
    if statement {
        return upper || code;
    }
    // A clause stands alone only in capitals.
    upper
        && more
        && match first {
            "WHERE" | "HAVING" | "RETURNING" | "JOIN" => true,
            "ORDER" | "GROUP" | "PARTITION" => next(&["BY"]),
            "LEFT" | "RIGHT" | "FULL" => next(&["JOIN", "OUTER"]),
            "INNER" | "CROSS" => next(&["JOIN"]),
            "UNION" => next(&["ALL", "SELECT"]),
            "ON" => next(&["CONFLICT"]),
            "FROM" => ["WHERE", "JOIN", "SELECT", "ON"].iter().any(|k| has(k)),
            "EXISTS" | "VALUES" => rest.trim_start().starts_with('('),
            "CASE" => has("WHEN"),
            "AND" | "OR" => rest.contains(['=', '$', '<', '>']) || ["IN", "IS", "LIKE", "ILIKE"].iter().any(|k| has(k)),
            "LIMIT" | "OFFSET" => words().next().is_none_or(is_number) && (hints.joined || rest.contains(['$', '?'])),
            _ => false,
        }
}

/// Whether a constant joined into SQL is more than a name or a value in it.
fn is_expression(text: &str) -> bool {
    let keyword = |w: &str| w.len() > 1 && w.bytes().all(|b| b.is_ascii_uppercase());
    let text = text.trim_matches(['`', '"']);
    text.contains([',', '(', '=', '<', '>', '*']) || text.contains(' ') && text.split(' ').any(keyword)
}

fn is_number(word: &str) -> bool {
    word.bytes().all(|b| b.is_ascii_digit())
}
