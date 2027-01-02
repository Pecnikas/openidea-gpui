//! SQL in the strings of Python, JavaScript, TypeScript, Java, Kotlin, PHP, C# and Ruby that no `language=` comment names. A
//! string is SQL when it is given to something that runs SQL and begins like it, when what it is stored in says so
//! (`query = "select …"`), when a library takes a part of a statement there (SQLAlchemy's `text("…")`), or when it can
//! be nothing else (`SELECT … FROM` in capitals). Colours that are missing are better than wrong ones.

use super::gosql::{Hints, begins_sql};
use super::{Host, children, parted};
use std::collections::HashSet;
use std::ops::Range;
use tree_sitter::Node;

/// What a statement or a clause begins with: only such strings are looked at.
const STARTS: &[&str] = &[
    "select",
    "insert",
    "update",
    "delete",
    "with",
    "create",
    "alter",
    "drop",
    "truncate",
    "merge",
    "grant",
    "revoke",
    "explain",
    "vacuum",
    "analyze",
    "reindex",
    "lock",
    "where",
    "having",
    "returning",
    "join",
    "order",
    "group",
    "partition",
    "left",
    "right",
    "full",
    "inner",
    "cross",
    "union",
    "on",
    "from",
    "exists",
    "values",
    "case",
    "and",
    "or",
    "limit",
    "offset",
];

/// The names of variables, parameters and keys that hold a statement, in lower case without `_`.
const STATEMENT_NAMES: &[&str] = &["sql", "query", "stmt", "statement", "ddl", "commandtext", "countquery"];

/// The longest type argument of a tag that is read, in characters.
const MAX_TYPE: usize = 300;

/// How a string is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Use {
    /// Given to a library that takes a part of a statement: SQL however it begins.
    Part,
    /// Given to something that runs a statement.
    Runs,
    /// Stored under a name such as `query`.
    Named,
    /// Read by people: a log, an error.
    Message,
    Other,
}

/// What a file imports that tells its calls apart.
struct Libraries<'t> {
    /// Names from SQLAlchemy and SQLModel, as the file calls them.
    alchemy: HashSet<&'t str>,
    /// The modules themselves: `sa`.
    alchemy_modules: HashSet<&'t str>,
    psycopg: bool,
    query_builder: bool,
}

/// The text of each SQL string outside `named`, the strings that have a language already.
pub(super) fn find(host: Host, root: Node, text: &str, named: &[Range<usize>]) -> Vec<Vec<Range<usize>>> {
    let libraries = Libraries::of(host, root, text);
    let mut starts: Vec<usize> = quotes(host, text).collect();
    starts.extend(parts_of(host, &libraries, text));
    starts.sort_unstable();
    starts.dedup();
    let mut found = Vec::new();
    let mut end = 0;
    for quote in starts {
        if quote < end {
            continue;
        }
        let Some(literal) = literal_at(host, root, quote, text) else { continue };
        let (literals, top) = (host.joined(literal, 0, text), top_of(host, literal, text));
        if !is_sql(host, literal, &literals, top, text, &libraries) {
            continue;
        }
        end = literals.last().map_or(quote + 1, Node::end_byte);
        let pieces: Vec<_> = literals.iter().flat_map(|l| host.content(*l, text)).collect();
        if !pieces.is_empty() && !named.iter().any(|n| pieces.iter().any(|p| p.start < n.end && n.start < p.end)) {
            found.extend(parted(pieces, text));
        }
    }
    if host == Host::Ruby {
        found.extend(heredocs(root, text));
    }
    found
}

/// The quotes that open a text beginning like SQL.
fn quotes(host: Host, text: &str) -> impl Iterator<Item = usize> + '_ {
    let marks: &[char] = match host {
        Host::Script => &['"', '\'', '`'],
        Host::Java | Host::CSharp => &['"'],
        _ => &['"', '\''],
    };
    text.match_indices(marks).map(|(at, _)| at).filter(move |at| {
        let body = text[at + 1..].trim_start_matches(['"', '\'']).trim_start_matches("\\n");
        let body = after_comments(body);
        let word = body.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(body.len());
        (2..=9).contains(&word) && STARTS.iter().any(|s| s.eq_ignore_ascii_case(&body[..word]))
    })
}

fn after_comments(mut text: &str) -> &str {
    loop {
        text = text.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '(' | '\\'));
        let Some(comment) = text.strip_prefix("--") else { return text };
        text = comment.split_once('\n').map_or("", |(_, rest)| rest);
    }
}

/// The quotes right behind the names of functions that take a part of a statement, which need not begin like one.
fn parts_of(host: Host, libraries: &Libraries, text: &str) -> Vec<usize> {
    let mut names: Vec<&str> = part_methods(host, libraries).to_vec();
    match host {
        Host::Python => {
            names.extend(ALCHEMY_PARTS.iter().filter(|_| libraries.any_alchemy()));
            names.extend(libraries.alchemy.iter());
            names.extend(libraries.psycopg.then_some("SQL"));
        }
        Host::Script => names.extend(SCRIPT_TAGS),
        _ => {}
    }
    names.sort_unstable();
    names.dedup();
    let word = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$') || b >= 0x80;
    let mut found = Vec::new();
    for name in names {
        for (at, _) in text.match_indices(name) {
            if text[..at].bytes().next_back().is_some_and(word) {
                continue;
            }
            let mut rest = &text[at + name.len()..];
            // `sql<User[]>`…``
            if host == Host::Script && rest.starts_with('<') {
                let Some(close) = rest[..rest.len().min(rest.find('\n').unwrap_or(rest.len()))].rfind(">`") else {
                    continue;
                };
                rest = &rest[close + 1..];
            }
            let rest = rest.strip_prefix('(').map_or(rest, str::trim_start);
            let prefix = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_alphabetic() || c == '$').len();
            if prefix <= 2 && rest[prefix..].starts_with(['"', '\'', '`']) {
                found.push(text.len() - rest.len() + prefix);
            }
        }
    }
    found
}

/// The string whose opening quote is at `quote`.
fn literal_at<'t>(host: Host, root: Node<'t>, quote: usize, text: &str) -> Option<Node<'t>> {
    let node = root.descendant_for_byte_range(quote, quote + 1)?;
    let literal = std::iter::successors(Some(node), Node::parent).find(|n| host.literal(*n))?;
    let prefix = &text[literal.start_byte()..quote];
    let bytes = host == Host::Python && prefix.contains(['b', 'B']);
    (prefix.len() <= 3 && !bytes && prefix.chars().all(|c| c.is_ascii_alphabetic() || matches!(c, '$' | '@')))
        .then_some(literal)
}

/// Methods of a string that leave it the text it is.
const SAME_TEXT: &[&str] = &[
    "format",
    "formatted",
    "strip",
    "stripIndent",
    "lstrip",
    "rstrip",
    "trim",
    "replace",
    "replaceAll",
    "concat",
    "squish",
    "freeze",
    "Trim",
    "Replace",
    "chomp",
];

/// Functions whose result is the text they are given first.
const WRAPPERS: &[&str] = &["dedent", "cleandoc", "sprintf", "format", "Format", "outdent", "stripIndent"];

/// The expression whose value is the text that `literal` is a part of.
fn top_of<'t>(host: Host, literal: Node<'t>, text: &str) -> Node<'t> {
    let mut top = literal;
    while let Some(parent) = top.parent() {
        let wraps = host.join(parent, text)
            || matches!(parent.kind(), "as_expression" | "satisfies_expression" | "non_null_expression")
            || parent.kind() == "binary_operator"
                && parent.child_by_field_name("left") == Some(top)
                && parent.child_by_field_name("operator").is_some_and(|o| o.kind() == "%");
        if wraps {
            top = parent;
            continue;
        }
        let Some(call) = same_text(parent, top, text).or_else(|| wrapped(host, top, text)) else { break };
        top = call;
    }
    top
}

/// `"…".format(x)`, where `parent` is the member access on `value` or, in Java and Ruby, the call itself.
fn same_text<'t>(parent: Node<'t>, value: Node<'t>, text: &str) -> Option<Node<'t>> {
    let object = ["object", "receiver", "expression"].iter().find_map(|f| parent.child_by_field_name(f))?;
    let name = ["attribute", "property", "method", "name"].iter().find_map(|f| parent.child_by_field_name(f))?;
    if object != value || !SAME_TEXT.contains(&&text[name.byte_range()]) {
        return None;
    }
    if parent.child_by_field_name("arguments").is_some() || parent.kind() == "call" {
        return Some(parent);
    }
    parent.parent().filter(|call| call.child_by_field_name("function") == Some(parent))
}

/// `dedent("…")`
fn wrapped<'t>(host: Host, value: Node<'t>, text: &str) -> Option<Node<'t>> {
    let argument = argument_of(host, value)?;
    (argument.first && WRAPPERS.contains(&argument.callee(text)?)).then_some(argument.call)
}

struct Argument<'t> {
    call: Node<'t>,
    /// The name it is passed by.
    name: Option<Node<'t>>,
    first: bool,
}

impl Argument<'_> {
    /// The last name of what is called: `execute` of `self.db.execute<User>(…)`.
    fn callee<'s>(&self, text: &'s str) -> Option<&'s str> {
        let function = ["function", "constructor", "method", "name", "type"]
            .iter()
            .find_map(|field| self.call.child_by_field_name(field))
            .or_else(|| self.call.child(0))?;
        Some(last_name(function, text))
    }

    /// What the method is called on.
    fn receiver<'s>(&self, text: &'s str) -> &'s str {
        let call = self.call;
        let member = call.child_by_field_name("function").unwrap_or(call);
        let object = ["object", "receiver", "scope", "expression"].iter().find_map(|f| member.child_by_field_name(f));
        object.map_or("", |o| last_name(o, text))
    }
}

/// The name at the end of `node`: `execute` of `self.db().execute<User>`.
fn last_name<'s>(node: Node, text: &'s str) -> &'s str {
    const INNER: &[&str] = &["attribute", "property", "field", "name", "method", "function"];
    let mut own = node;
    if own.kind() == "navigation_expression" {
        own = children(own).filter(|c| c.kind() == "identifier").last().unwrap_or(own);
    }
    while let Some(inner) = INNER.iter().find_map(|f| own.child_by_field_name(f)) {
        own = inner;
    }
    let name = text[own.byte_range()].split('<').next().unwrap_or_default();
    name.rsplit(['.', ':', '\\']).next().unwrap_or(name).trim()
}

/// The call that `value` is an argument of.
fn argument_of<'t>(host: Host, value: Node<'t>) -> Option<Argument<'t>> {
    let mut own = value;
    let mut name = None;
    let parent = value.parent()?;
    match parent.kind() {
        "keyword_argument" => (own, name) = (parent, parent.child_by_field_name("name")),
        "argument" => (own, name) = (parent, parent.child_by_field_name("name")),
        // `query(sql = "…")`
        "value_argument" => {
            own = parent;
            name = children(parent).find(|c| c.kind() == "identifier" && c.end_byte() < value.start_byte());
        }
        "pair" if host == Host::Ruby => (own, name) = (parent, parent.child_by_field_name("key")),
        _ => {}
    }
    let arguments = own.parent().filter(|p| matches!(p.kind(), "argument_list" | "arguments" | "value_arguments"))?;
    let first = children(arguments).find(|c| c.is_named() && !c.is_extra())? == own;
    Some(Argument { call: arguments.parent()?, name, first })
}

/// Whether the name of a variable, parameter or key says that it holds a statement.
fn names_statement(name: &str) -> bool {
    let name = name.trim_start_matches(['$', '@', ':']).trim_matches(['"', '\'', '_']);
    let plain = name.replace('_', "").to_ascii_lowercase();
    STATEMENT_NAMES.iter().any(|n| {
        plain == *n
            // `USERS_QUERY`, `findUserSql`: a word of its own at the end.
            || plain.ends_with(n) && {
                let word = &name[name.len().saturating_sub(n.len())..];
                let before = name[..name.len().saturating_sub(n.len())].chars().next_back();
                before == Some('_') || word.starts_with(|c: char| c.is_ascii_uppercase()) && before.is_some_and(|c| c.is_ascii_lowercase())
            }
            || *n == "sql" && (name.starts_with("sql_") || name.starts_with("SQL_"))
    })
}

fn used(host: Host, top: Node, text: &str, libraries: &Libraries) -> Use {
    if let Some(tag) = tag_of(top, text) {
        return if SCRIPT_TAGS.contains(&tag) { Use::Part } else { Use::Other };
    }
    if let Some(argument) = argument_of(host, top) {
        let named = argument.name.is_some_and(|n| names_statement(&text[n.byte_range()]));
        let Some(callee) = argument.callee(text) else { return if named { Use::Named } else { Use::Other } };
        if is_message(callee) {
            return Use::Message;
        }
        // Kotlin writes an annotation as the call of a constructor.
        if argument.call.kind() == "constructor_invocation" {
            return if SQL_ANNOTATIONS.contains(&callee) { Use::Runs } else { Use::Other };
        }
        if argument.first && takes_part(host, callee, argument.receiver(text), libraries) {
            return Use::Part;
        }
        if runs(host, callee) {
            return Use::Runs;
        }
        return if named { Use::Named } else { Use::Other };
    }
    let Some(parent) = top.parent() else { return Use::Other };
    let holder = match parent.kind() {
        // An annotation or attribute: JDBI's `@SqlQuery("…")`, Room's `@Query("…")`.
        "annotation_argument_list" | "element_value_pair" => {
            let annotation = std::iter::successors(Some(parent), Node::parent).find(|n| n.kind() == "annotation");
            let name = annotation.and_then(|a| a.child_by_field_name("name"));
            let known = name.is_some_and(|n| SQL_ANNOTATIONS.contains(&last_name(n, text)));
            return if known { Use::Runs } else { Use::Other };
        }
        "equals_value_clause" => parent.parent(),
        "property_declaration" if host == Host::Kotlin => {
            let declared = children(parent).find(|c| c.kind() == "variable_declaration");
            let says = declared.and_then(|d| d.named_child(0)).is_some_and(|n| names_statement(&text[n.byte_range()]));
            return if says { Use::Named } else { Use::Other };
        }
        _ => Some(parent),
    };
    let holder = holder.and_then(|h| ["name", "left", "key", "property"].iter().find_map(|f| h.child_by_field_name(f)));
    match holder.filter(|n| n.end_byte() <= top.start_byte()) {
        Some(name) if names_statement(last_name(name, text)) => Use::Named,
        _ => Use::Other,
    }
}

/// The tag of a tagged template, read from the text: the grammar takes the `<` of ``sql<User>`…` `` for a comparison.
fn tag_of<'s>(top: Node, text: &'s str) -> Option<&'s str> {
    let mut before = text[..top.start_byte()].trim_end_matches(' ');
    if top.kind() != "template_string" || before.len() < top.start_byte() {
        return None;
    }
    if before.ends_with('>') {
        let mut depth = 0;
        let open = before.char_indices().rev().take(MAX_TYPE).take_while(|(_, c)| *c != ';').find(|(_, c)| {
            depth += i32::from(*c == '>') - i32::from(*c == '<');
            depth == 0
        })?;
        before = &before[..open.0];
    }
    let name = before.len() - before.trim_end_matches(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$')).len();
    (name > 0).then(|| &before[before.len() - name..])
}

fn is_sql(host: Host, literal: Node, literals: &[Node], top: Node, text: &str, libraries: &Libraries) -> bool {
    // A docstring, or a directive such as `"use strict"`.
    if top.parent().is_some_and(|p| p.kind() == "expression_statement") {
        return false;
    }
    let used = used(host, top, text, libraries);
    let source = &text[literal.byte_range()];
    let quote = source.find(['"', '\'', '`']).unwrap_or(0);
    let body = source[quote..].trim_start_matches(['"', '\'', '`']).trim_end_matches(['"', '\'', '`']);
    let raw = source[quote..].starts_with("\"\"\"") || source[quote..].starts_with("'''") || source.contains('`');
    let open = literals.len() > 1
        || top.kind().starts_with("binary")
        || children(literal).any(|c| matches!(c.kind(), "interpolation" | "template_substitution"));
    let own = body.replace("\\n", "\n").replace("\\t", "\t");
    let hints = |database| Hints { joined: open, raw, database };
    match used {
        Use::Part => !own.trim().is_empty(),
        Use::Message => false,
        Use::Runs => begins_sql(&own, hints(true)),
        Use::Named => begins_sql(&own, hints(true)) && (open || !is_phrase(&own)),
        Use::Other => begins_sql(&own, hints(false)),
    }
}

/// `select a product`: a statement in small letters reads from something.
fn is_phrase(text: &str) -> bool {
    let text = after_comments(text);
    text.starts_with("select") && !text.split(|c: char| !c.is_ascii_alphabetic()).any(|w| w == "from")
}

/// Functions whose string is read by people.
fn is_message(name: &str) -> bool {
    const BEGIN: &[&str] =
        &["log", "info", "warn", "debug", "trace", "print", "critical", "fatal", "echo", "puts", "raise"];
    let lower = name.to_ascii_lowercase();
    BEGIN.iter().any(|b| lower.starts_with(b)) || lower.ends_with("error") || lower.ends_with("exception")
}

/// What runs a statement: cursors, connections, templates and the raw queries of ORMs.
fn runs(host: Host, name: &str) -> bool {
    let list: &[&str] = match host {
        Host::Python => &[
            "execute",
            "executemany",
            "executescript",
            "execute_sql",
            "exec_driver_sql",
            "exec",
            "fetch",
            "fetchrow",
            "fetchval",
            "fetch_all",
            "fetch_one",
            "fetch_val",
            "iterate",
            "cursor",
            "copy_expert",
            "mogrify",
            "prepare",
            "raw",
            "RawSQL",
            "read_sql",
            "read_sql_query",
            "read_database",
            "read_database_uri",
            "sql",
            "query",
            "scalar",
            "scalars",
            "TextClause",
        ],
        Host::Script => &[
            "query",
            "execute",
            "exec",
            "raw",
            "unsafe",
            "prepare",
            "prepareSync",
            "run",
            "all",
            "get",
            "each",
            "$queryRawUnsafe",
            "$executeRawUnsafe",
            "queryRaw",
            "executeSql",
            "runAsync",
            "getAllAsync",
            "getFirstAsync",
            "execAsync",
            "queryObject",
            "queryArray",
            "one",
            "oneOrNone",
            "many",
            "manyOrNone",
            "any",
            "none",
            "result",
            "literal",
            "QueryFile",
            "Query",
            "QueryStream",
            "Cursor",
            "sql",
        ],
        Host::Java | Host::Kotlin => &[
            "prepareStatement",
            "prepareCall",
            "nativeSQL",
            "executeQuery",
            "executeUpdate",
            "executeLargeUpdate",
            "execute",
            "addBatch",
            "query",
            "queryForObject",
            "queryForList",
            "queryForMap",
            "queryForRowSet",
            "queryForStream",
            "update",
            "batchUpdate",
            "sql",
            "createNativeQuery",
            "createQuery",
            "createSQLQuery",
            "createNativeMutationQuery",
            "createMutationQuery",
            "createSelectionQuery",
            "createStatement",
            "createUpdate",
            "createBatch",
            "createCall",
            "prepareBatch",
            "preparedQuery",
            "rawQuery",
            "execSQL",
            "compileStatement",
            "SimpleSQLiteQuery",
            "exec",
        ],
        Host::Php => &[
            "query",
            "prepare",
            "exec",
            "execute",
            "executeQuery",
            "executeStatement",
            "executeUpdate",
            "select",
            "selectOne",
            "scalar",
            "cursor",
            "insert",
            "update",
            "delete",
            "statement",
            "unprepared",
            "raw",
            "fetchAll",
            "fetchAllAssociative",
            "fetchAssociative",
            "fetchAssoc",
            "fetchOne",
            "fetchColumn",
            "fetchFirstColumn",
            "iterateAssociative",
            "createNativeQuery",
            "createQuery",
            "createCommand",
            "get_results",
            "get_row",
            "get_var",
            "get_col",
            "mysqli_query",
            "mysqli_prepare",
            "pg_query",
            "pg_query_params",
            "pg_prepare",
            "sqlsrv_query",
            "setSql",
            "addSql",
            "findBySql",
        ],
        Host::CSharp => &[
            "SqlCommand",
            "NpgsqlCommand",
            "MySqlCommand",
            "SqliteCommand",
            "SQLiteCommand",
            "OracleCommand",
            "DbCommand",
            "CommandDefinition",
            "SqlDataAdapter",
            "NpgsqlDataAdapter",
            "FromSql",
            "FromSqlRaw",
            "FromSqlInterpolated",
            "SqlQuery",
            "SqlQueryRaw",
            "ExecuteSql",
            "ExecuteSqlAsync",
            "ExecuteSqlRaw",
            "ExecuteSqlRawAsync",
            "ExecuteSqlInterpolated",
            "ExecuteSqlInterpolatedAsync",
            "ExecuteSqlCommand",
            "Query",
            "QueryAsync",
            "QueryFirst",
            "QueryFirstAsync",
            "QueryFirstOrDefault",
            "QueryFirstOrDefaultAsync",
            "QuerySingle",
            "QuerySingleAsync",
            "QuerySingleOrDefault",
            "QuerySingleOrDefaultAsync",
            "QueryMultiple",
            "QueryMultipleAsync",
            "QueryUnbufferedAsync",
            "Execute",
            "ExecuteAsync",
            "ExecuteScalar",
            "ExecuteScalarAsync",
            "ExecuteReader",
            "ExecuteReaderAsync",
            "Sql",
            "CreateCommand",
        ],
        Host::Ruby => &[
            "execute",
            "exec_query",
            "exec",
            "exec_params",
            "exec_prepared",
            "prepare",
            "query",
            "find_by_sql",
            "count_by_sql",
            "select_all",
            "select_one",
            "select_value",
            "select_values",
            "select_rows",
            "sql",
            "insert",
            "update",
            "delete",
            "from",
            "joins",
            "fetch",
            "run",
            "async_exec",
            "exec_update",
            "exec_delete",
        ],
        _ => &[],
    };
    list.contains(&name)
}

/// JDBI, Spring Data, Room, Micronaut and Quarkus.
const SQL_ANNOTATIONS: &[&str] = &[
    "SqlQuery",
    "SqlUpdate",
    "SqlBatch",
    "SqlCall",
    "SqlScript",
    "Query",
    "DatabaseView",
    "Formula",
    "SQLRestriction",
    "SQLSelect",
    "SQLInsert",
    "SQLUpdate",
    "SQLDelete",
    "NamedQuery",
    "NamedNativeQuery",
    "Subselect",
    "Where",
];

/// Functions of SQLAlchemy whose first string is a part of a statement.
const ALCHEMY_PARTS: &[&str] = &["text", "literal_column", "DDL", "CheckConstraint", "Computed"];

/// Tags of templates that are SQL: Prisma, Drizzle, Kysely, postgres.js, slonik, Vercel's and Bun's `sql`.
const SCRIPT_TAGS: &[&str] = &["sql", "SQL", "$queryRaw", "$executeRaw", "$queryRawTyped"];

/// Methods of query builders that take a part of a statement.
fn part_methods(host: Host, libraries: &Libraries) -> &'static [&'static str] {
    match host {
        Host::Script if libraries.query_builder => &[
            "where",
            "andWhere",
            "orWhere",
            "having",
            "andHaving",
            "orHaving",
            "whereRaw",
            "orWhereRaw",
            "andWhereRaw",
            "selectRaw",
            "orderByRaw",
            "groupByRaw",
            "havingRaw",
            "joinRaw",
            "fromRaw",
        ],
        Host::Script => &[
            "whereRaw",
            "orWhereRaw",
            "andWhereRaw",
            "selectRaw",
            "orderByRaw",
            "groupByRaw",
            "havingRaw",
            "joinRaw",
            "fromRaw",
        ],
        Host::Php => {
            &["whereRaw", "orWhereRaw", "selectRaw", "orderByRaw", "groupByRaw", "havingRaw", "orHavingRaw", "fromRaw"]
        }
        _ => &[],
    }
}

fn takes_part(host: Host, callee: &str, receiver: &str, libraries: &Libraries) -> bool {
    if part_methods(host, libraries).contains(&callee) {
        return true;
    }
    match host {
        Host::Python if receiver.is_empty() => {
            libraries.alchemy.contains(callee) || libraries.psycopg && callee == "SQL"
        }
        Host::Python => {
            ALCHEMY_PARTS.contains(&callee) && libraries.alchemy_modules.contains(receiver)
                || libraries.psycopg && callee == "SQL" && receiver == "sql"
        }
        _ => false,
    }
}

impl<'t> Libraries<'t> {
    fn of(host: Host, root: Node, text: &'t str) -> Self {
        let mut own = Self {
            alchemy: HashSet::new(),
            alchemy_modules: HashSet::new(),
            psycopg: host == Host::Python && text.contains("psycopg"),
            query_builder: host == Host::Script && text.contains("createQueryBuilder"),
        };
        if host == Host::Python && (text.contains("sqlalchemy") || text.contains("sqlmodel")) {
            own.python_imports(root, text);
        }
        own
    }

    fn any_alchemy(&self) -> bool {
        !self.alchemy_modules.is_empty()
    }

    fn python_imports(&mut self, root: Node, text: &'t str) {
        let ours = |module: &str| ["sqlalchemy", "sqlmodel"].iter().any(|m| module.split('.').next() == Some(m));
        let alias = |node: Node| -> (&'t str, &'t str) {
            let name = node.child_by_field_name("name").unwrap_or(node);
            let called = node.child_by_field_name("alias").unwrap_or(name);
            (&text[name.byte_range()], &text[called.byte_range()])
        };
        for statement in children(root) {
            let mut cursor = statement.walk();
            match statement.kind() {
                "import_statement" => {
                    let names = statement.children_by_field_name("name", &mut cursor).map(alias);
                    self.alchemy_modules.extend(names.filter(|(name, _)| ours(name)).map(|(_, called)| called));
                }
                "import_from_statement" => {
                    let module = statement.child_by_field_name("module_name").map_or("", |m| &text[m.byte_range()]);
                    let names = statement.children_by_field_name("name", &mut cursor).map(alias);
                    if ours(module) {
                        self.alchemy.extend(names.filter(|(n, _)| ALCHEMY_PARTS.contains(n)).map(|(_, called)| called));
                    } else if module.starts_with("flask_sqlalchemy") {
                        self.alchemy_modules.insert("db");
                    }
                }
                _ => {}
            }
        }
    }
}

/// `<<~SQL`
fn heredocs(root: Node, text: &str) -> Vec<Vec<Range<usize>>> {
    let mut found = Vec::new();
    for (at, _) in text.match_indices("<<") {
        let tag = text[at + 2..].trim_start_matches(['~', '-']).trim_start_matches(['"', '\'']);
        let tag = &tag[..tag.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(tag.len())];
        if !(tag == "SQL" || tag.ends_with("_SQL") || matches!(tag, "PSQL" | "POSTGRESQL" | "MYSQL" | "SQLITE")) {
            continue;
        }
        let Some(line) = text[at..].find('\n').map(|i| at + i) else { continue };
        let node = root.descendant_for_byte_range(line, (line + 2).min(text.len()));
        let body = std::iter::successors(node, Node::parent).find(|n| n.kind() == "heredoc_body");
        let Some(body) = body else { continue };
        let pieces: Vec<_> = children(body).filter(|c| c.kind() == "heredoc_content").map(|c| c.byte_range()).collect();
        if !pieces.is_empty() {
            found.push(pieces);
        }
    }
    found
}

#[cfg(test)]
#[path = "codesql_tests.rs"]
mod tests;
