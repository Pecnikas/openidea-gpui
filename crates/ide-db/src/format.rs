//! Reformat Code for SQL: clauses on their own lines, the items of a list below each other, joins indented under FROM,
//! AND and OR aligned to the right, subqueries after their parenthesis or as a block. Every statement is replaced on its
//! own, so the text between statements stays, and so do the lines of the client commands `GO`, `/` and `DELIMITER`.

pub(crate) mod lexer;

use crate::{DataSource, DbDriver};
use ide_core::editor_settings::LanguageCodeStyle;
use lexer::{Item, Kind, is_keyword, is_reserved, lex};
use std::collections::HashSet;
use std::ops::Range;

/// The SQL a text is read as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Db(DbDriver),
    /// DuckDB speaks its own SQL over JDBC.
    Duckdb,
}

impl Dialect {
    pub fn of(source: &DataSource) -> Self {
        let duckdb = source.vendor == "duckdb" || source.url.trim().to_ascii_lowercase().starts_with("jdbc:duckdb:");
        match source.driver {
            DbDriver::Jdbc if duckdb => Dialect::Duckdb,
            driver => Dialect::Db(driver),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Case {
    Upper,
    Lower,
    #[default]
    Keep,
}

impl Case {
    fn apply(self, text: &str) -> String {
        match self {
            Case::Upper => text.to_uppercase(),
            Case::Lower => text.to_lowercase(),
            Case::Keep => text.to_owned(),
        }
    }
}

/// Code Style › SQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub keywords: Case,
    pub identifiers: Case,
    /// The longest line of a list that wraps.
    pub margin: usize,
    pub indent: usize,
    pub keep_line_breaks: bool,
    pub wrap_columns: bool,
    pub wrap_values: bool,
    pub align_columns: bool,
    /// Subqueries as an indented block instead of after their parenthesis; the same for CTEs.
    pub indent_subqueries: bool,
    pub indent_ctes: bool,
    /// The closing parenthesis of a query on its own line, under the line that opened it.
    pub closing_under_parent: bool,
    /// Joins under FROM itself instead of indented.
    pub joins_at_from: bool,
    /// SELECT columns side by side up to the margin instead of one per line.
    pub wrap_select: bool,
    pub keep_union_blank_lines: bool,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            keywords: Case::Keep,
            identifiers: Case::Keep,
            margin: 120,
            indent: 4,
            keep_line_breaks: false,
            wrap_columns: false,
            wrap_values: false,
            align_columns: true,
            indent_subqueries: false,
            indent_ctes: false,
            closing_under_parent: false,
            joins_at_from: false,
            wrap_select: false,
            keep_union_blank_lines: false,
        }
    }
}

impl Style {
    /// The style the code style scheme sets, keywords in capitals when it doesn't say; `margin` is the editor's.
    pub fn of(own: &LanguageCodeStyle, margin: u32) -> Self {
        let case = |v: &Option<String>, default| match v.as_deref() {
            Some("upper") => Case::Upper,
            Some("lower") => Case::Lower,
            Some("keep") => Case::Keep,
            _ => default,
        };
        let is = |v: &Option<String>, value: &str| v.as_deref() == Some(value);
        let margin = own.hard_wrap_at.into_iter().chain([margin]).find(|n| (1..=999).contains(n)).unwrap_or(120);
        let indent = own.indent.or(own.tab_size).filter(|n| (1..=16).contains(n)).unwrap_or(4);
        Self {
            keywords: case(&own.keyword_case, Case::Upper),
            identifiers: case(&own.identifier_case, Case::Keep),
            margin: margin as usize,
            indent: indent as usize,
            keep_line_breaks: own.keep_existing_line_breaks == Some(true),
            wrap_columns: own.wrap_columns == Some(true),
            wrap_values: own.wrap_values == Some(true),
            align_columns: own.align_columns != Some(false),
            indent_subqueries: is(&own.subquery_indentation, "indent"),
            indent_ctes: is(&own.cte_indentation, "indent"),
            closing_under_parent: is(&own.closing_parenthesis, "parent"),
            joins_at_from: is(&own.join_indentation, "from"),
            wrap_select: is(&own.select_columns_wrapping, "ifLong"),
            keep_union_blank_lines: is(&own.blank_lines_around_union, "preserve"),
        }
    }
}

/// One statement replaced; offsets are UTF-16.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub from: u32,
    pub to: u32,
    pub insert: String,
}

/// The edits that lay out every statement of `text`, or those that touch `range`; statements already laid out have none.
pub fn format(text: &str, dialect: Dialect, range: Option<Range<u32>>, style: &Style) -> Vec<Edit> {
    let chars: Vec<char> = text.chars().collect();
    let mut offsets = Vec::with_capacity(chars.len() + 1);
    let mut at = 0u32;
    for c in &chars {
        offsets.push(at);
        at += c.len_utf16() as u32;
    }
    offsets.push(at);
    let mut out = Vec::new();
    for statement in statements(&chars, dialect) {
        // Comments before a statement stay where they are.
        let Some(first) = statement.iter().position(|i| i.kind != Kind::Comment) else { continue };
        let items = &statement[first..];
        let (from, to) = (items[0].from, items[items.len() - 1].to);
        if range.as_ref().is_some_and(|r| offsets[to] < r.start || offsets[from] > r.end) {
            continue;
        }
        let lead = &chars[line_start(&chars, from)..from];
        let base: String =
            if lead.iter().all(|c| matches!(c, ' ' | '\t')) { lead.iter().collect() } else { String::new() };
        let insert = Layout::new(items, &chars, &base, dialect, style).run();
        if insert.chars().ne(chars[from..to].iter().copied()) {
            out.push(Edit { from: offsets[from], to: offsets[to], insert });
        }
    }
    out
}

fn line_start(text: &[char], at: usize) -> usize {
    text[..at].iter().rposition(|c| *c == '\n').map_or(0, |p| p + 1)
}

fn line_end(text: &[char], at: usize) -> usize {
    text[at..].iter().position(|c| *c == '\n').map_or(text.len(), |p| at + p)
}

fn is_blank(text: &[char]) -> bool {
    text.iter().all(|c| c.is_whitespace())
}

/// The statements of `text` as the clients of its database cut them.
fn statements(text: &[char], dialect: Dialect) -> Vec<Vec<Item>> {
    let mut items = lex(text, dialect);
    let mut out = Vec::new();
    let mut statement: Vec<Item> = Vec::new();
    let (mut depth, mut delimiter, mut i) = (0usize, vec![';'], 0);
    while i < items.len() {
        if let Some(next) = after_separator(text, &items, i, dialect) {
            out.push(std::mem::take(&mut statement));
            depth = 0;
            i = next;
            continue;
        }
        let at_start = dialect == Dialect::Db(DbDriver::Mysql) && statement.iter().all(|s| s.kind == Kind::Comment);
        if let Some((set, next)) = at_start.then(|| delimiter_command(text, &items, i)).flatten() {
            statement.clear();
            delimiter = set;
            i = next;
            continue;
        }
        if delimiter != [';'] && items[i].kind != Kind::Comment {
            // One statement up to the delimiter, the `;` of a routine body included; the delimiter stays as written.
            let end = next_delimiter(text, &items, i, &delimiter);
            while i < items.len() && items[i].to <= end {
                statement.push(items[i].clone());
                i += 1;
            }
            // `end$$`: the delimiter ends a word.
            if i < items.len() && items[i].from < end {
                statement.push(Item::new(items[i].kind, text, items[i].from, end, dialect));
            }
            out.push(std::mem::take(&mut statement));
            let resume = end + delimiter.len();
            while i < items.len() && items[i].to <= resume {
                i += 1;
            }
            if i < items.len() && items[i].from < resume {
                items[i] = Item::new(items[i].kind, text, resume, items[i].to, dialect);
            }
            continue;
        }
        let item = items[i].clone();
        i += 1;
        if item.is("(") {
            depth += 1;
        } else if item.is(")") {
            depth = depth.saturating_sub(1);
        }
        let ends = item.is(";") && depth == 0;
        statement.push(item);
        if ends {
            out.push(std::mem::take(&mut statement));
        }
    }
    out.push(statement);
    out
}

/// After a client's separator line at item `i`, the next item: SQL Server's `GO [count]` alone on its line but for
/// comments, and SQL*Plus's `/` alone on its line.
fn after_separator(text: &[char], items: &[Item], i: usize, dialect: Dialect) -> Option<usize> {
    let it = &items[i];
    let go = dialect == Dialect::Db(DbDriver::SqlServer) && it.kind == Kind::Word && it.upper == "GO";
    let slash = dialect == Dialect::Db(DbDriver::Oracle) && it.is("/");
    if !go && !slash || !is_blank(&text[line_start(text, it.from)..it.from]) {
        return None;
    }
    let end = line_end(text, it.to);
    if slash {
        return is_blank(&text[it.to..end]).then_some(i + 1);
    }
    let mut next = i + 1;
    let count = |t: &Item| t.kind == Kind::Number && t.from < end && t.text.bytes().all(|b| b.is_ascii_digit());
    if items.get(next).is_some_and(count) {
        next += 1;
    }
    let rest = items[next..].iter().take_while(|t| t.from < end);
    rest.into_iter().all(|t| t.kind == Kind::Comment).then_some(next)
}

/// MySQL's `DELIMITER x`, first on its line: the delimiter it sets and the first item after the line.
fn delimiter_command(text: &[char], items: &[Item], i: usize) -> Option<(Vec<char>, usize)> {
    let it = &items[i];
    let start = line_start(text, it.from);
    let first = items[..i].iter().rev().take_while(|t| t.to > start).all(|t| t.kind == Kind::Comment);
    if it.kind != Kind::Word || it.upper != "DELIMITER" || !first {
        return None;
    }
    let end = line_end(text, it.to);
    let rest: String = text[it.to..end].iter().collect();
    let arg = rest.trim();
    let quote = arg.chars().next().filter(|c| matches!(c, '\'' | '"' | '`'));
    let delimiter = match quote {
        Some(q) => arg[1..].split(q).next(),
        None => arg.split([' ', '\t']).next(),
    };
    let delimiter: Vec<char> = delimiter.unwrap_or_default().chars().collect();
    if !rest.starts_with([' ', '\t']) || delimiter.is_empty() {
        return None;
    }
    Some((delimiter, i + 1 + items[i + 1..].iter().take_while(|t| t.from < end).count()))
}

/// Where the next `delimiter` from item `i` on starts outside strings, quoted names and comments.
fn next_delimiter(text: &[char], items: &[Item], i: usize, delimiter: &[char]) -> usize {
    let mut at = items[i].from;
    while at + delimiter.len() <= text.len() {
        if !text[at..].starts_with(delimiter) {
            at += 1;
            continue;
        }
        let opaque = |t: &&Item| matches!(t.kind, Kind::String | Kind::Quoted | Kind::Comment);
        let over = items[i..].iter().skip_while(|t| t.to <= at).take_while(|t| t.from < at + delimiter.len());
        match { over }.find(opaque) {
            Some(item) => at = item.to,
            None => return at,
        }
    }
    text.len()
}

fn starts_clause(word: &str, dialect: Dialect) -> bool {
    matches!(
        word,
        "SELECT"
            | "FROM"
            | "WHERE"
            | "GROUP"
            | "HAVING"
            | "ORDER"
            | "LIMIT"
            | "OFFSET"
            | "WINDOW"
            | "RETURNING"
            | "VALUES"
            | "SET"
            | "UNION"
            | "INTERSECT"
            | "EXCEPT"
    ) || word == "QUALIFY" && matches!(dialect, Dialect::Duckdb | Dialect::Db(DbDriver::Snowflake))
}

fn starts_join(word: &str) -> bool {
    matches!(word, "JOIN" | "LEFT" | "RIGHT" | "FULL" | "INNER" | "CROSS" | "NATURAL" | "STRAIGHT_JOIN")
}

fn modifies_join(word: &str) -> bool {
    matches!(word, "LEFT" | "RIGHT" | "FULL" | "INNER" | "CROSS" | "NATURAL" | "OUTER")
}

/// Whether AND and OR of the clause start a line.
fn is_filter(clause: &str) -> bool {
    matches!(clause, "WHERE" | "HAVING" | "QUALIFY")
}

/// Where the items of a clause continue: the width of `select `, `from `, `set `, `values `.
fn item_column(clause: &str) -> Option<usize> {
    match clause {
        "SELECT" | "VALUES" => Some(7),
        "FROM" => Some(5),
        "SET" => Some(4),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Block {
    Query,
    /// The body of CREATE TABLE.
    Create,
    Plain,
    /// The columns or a row of an INSERT.
    List,
    /// A parenthesized group of a filter.
    Condition,
}

struct Frame {
    block: Block,
    /// How deep in brackets a list that wraps is.
    wrap: Option<usize>,
    /// The column of the line that opened an indented query or a group.
    parent_indent: Option<usize>,
    /// The column the block's clauses start at.
    indent: usize,
    clause: String,
    /// The tokens written in it so far.
    count: usize,
    /// A BETWEEN waits for its AND.
    between: bool,
}

impl Frame {
    fn new(block: Block, indent: usize) -> Self {
        Self { block, wrap: None, parent_indent: None, indent, clause: String::new(), count: 0, between: false }
    }
}

/// Whether `word` joins two conditions; BETWEEN takes the AND after it.
fn is_connective(word: &str, between: &mut bool) -> bool {
    if word == "BETWEEN" {
        *between = true;
    }
    if word == "AND" && std::mem::take(between) {
        return false;
    }
    matches!(word, "AND" | "OR")
}

/// The parentheses that open a group of conditions, found before the first line is laid out.
fn condition_groups(items: &[Item], source: &[char]) -> HashSet<usize> {
    struct Open {
        start: usize,
        predicate: bool,
        between: bool,
    }
    let mut groups = HashSet::new();
    let mut stack: Vec<Open> = Vec::new();
    let mut previous: Option<&Item> = None;
    for (i, item) in items.iter().enumerate().filter(|(_, item)| item.kind != Kind::Comment) {
        if item.is("(") {
            let nested = stack.last().is_some_and(|o| o.predicate);
            let predicate = previous.is_some_and(|p| {
                is_filter(&p.upper) || matches!(&*p.upper, "AND" | "OR" | "NOT") || p.is("(") && nested
            });
            stack.push(Open { start: i, predicate, between: false });
        } else if item.is(")") {
            if let Some(closed) = stack.pop() {
                let gap = &source[items[closed.start].to..items[closed.start + 1].from];
                if closed.predicate && gap.contains(&'\n') {
                    groups.insert(closed.start);
                }
                if let Some(parent) = stack.last().filter(|p| p.predicate && groups.contains(&closed.start)) {
                    groups.insert(parent.start);
                }
            }
        } else if item.kind == Kind::Word {
            if let Some(open) = stack.last_mut().filter(|o| o.predicate)
                && is_connective(&item.upper, &mut open.between)
            {
                groups.insert(open.start);
            }
            if previous.is_some_and(|p| p.is("("))
                && matches!(&*item.upper, "SELECT" | "WITH")
                && let [.., parent, _] = &stack[..]
                && parent.predicate
            {
                groups.insert(parent.start);
            }
        }
        previous = Some(item);
    }
    groups
}

/// Where the current line breaks if it grows past the margin.
struct Split {
    at: usize,
    indent: usize,
    depth: usize,
}

struct Layout<'a> {
    items: &'a [Item],
    source: &'a [char],
    base: &'a str,
    dialect: Dialect,
    style: &'a Style,
    lines: Vec<String>,
    line: Vec<char>,
    split: Option<Split>,
    frames: Vec<Frame>,
}

impl<'a> Layout<'a> {
    fn new(items: &'a [Item], source: &'a [char], base: &'a str, dialect: Dialect, style: &'a Style) -> Self {
        let frames = vec![Frame::new(Block::Query, 0)];
        Self { items, source, base, dialect, style, lines: Vec::new(), line: Vec::new(), split: None, frames }
    }

    fn newline(&mut self, column: usize) {
        self.split = None;
        let line: String = std::mem::replace(&mut self.line, vec![' '; column]).into_iter().collect();
        self.lines.push(line.trim_end().to_owned());
    }

    fn at_line_start(&self) -> bool {
        is_blank(&self.line)
    }

    /// The column the text of the current line starts at.
    fn line_indent(&self) -> usize {
        self.line.iter().take_while(|c| c.is_whitespace()).count()
    }

    fn frame(&self) -> &Frame {
        self.frames.last().expect("the statement's own frame")
    }

    fn parent_indent(&self) -> usize {
        self.frames[self.frames.len().saturating_sub(2)].indent
    }

    fn is(&self, driver: DbDriver) -> bool {
        self.dialect == Dialect::Db(driver)
    }

    fn breaks_between(&self, a: &Item, b: &Item) -> usize {
        self.source[a.to..b.from].iter().filter(|c| **c == '\n').count()
    }

    fn run(mut self) -> String {
        let (style, items) = (self.style, self.items);
        let grouped = style.indent_subqueries || style.keep_line_breaks;
        let groups = if grouped { condition_groups(items, self.source) } else { HashSet::new() };
        let margin = style.margin.saturating_sub(self.base.chars().count());
        let words = items.iter().filter(|t| t.kind == Kind::Word).take(3).map(|t| &*t.upper).collect::<Vec<_>>();
        let create = words.first() == Some(&"CREATE") && words.contains(&"TABLE");
        let postgres = self.is(DbDriver::Postgres);
        let mut unary = false;
        // The last token was a `;` inside the statement: the next one of a routine's body starts a line.
        let mut ended = false;

        for (i, it) in items.iter().enumerate() {
            let prev = i.checked_sub(1).map(|p| &items[p]);
            let before_prev = i.checked_sub(2).map(|p| &items[p]);
            let next = items.get(i + 1);
            let after = |p: &str| prev.is_some_and(|t| t.is(p));
            let before = |p: &str| next.is_some_and(|t| t.is(p));
            let prev_word = prev.map_or("", |t| &*t.upper);

            // The empty brackets of a PostgreSQL array type belong to it.
            let types = prev.is_some_and(|t| matches!(t.kind, Kind::Word | Kind::Quoted));
            let array_suffix = postgres
                && (it.is("[") && before("]") && (types || after("]") || after(")")) || after("[") && it.is("]"));
            let glued = array_suffix || is_glued(prev, it, before_prev, self.dialect);
            // `#order` names a temporary table, not a clause.
            let in_name = glued && after("#");
            let word = if it.kind == Kind::Word && !in_name { &*it.upper } else { "" };
            let clause = starts_clause(word, self.dialect) && !(word == "FROM" && prev_word == "DISTINCT");

            // Line breaks before the token.
            let after_comment = prev.is_some_and(Item::is_line_comment);
            let kept_break = style.keep_line_breaks && prev.is_some_and(|p| self.breaks_between(p, it) > 0);
            let nested = self.frames.len() > 1;
            let parent = self.parent_indent();
            let connective = is_connective(word, &mut self.frames.last_mut().expect("a frame").between);
            let frame = self.frame();
            let (block, indent) = (frame.block, frame.indent);
            let query = block == Block::Query;
            let filter = is_filter(&frame.clause);
            let joins = frame.clause == "FROM" && starts_join(word) && !modifies_join(prev_word);
            let list_column = item_column(&frame.clause).map(|c| indent + c);
            let closes = it.is(")");
            let target =
                if block == Block::Condition && closes && (style.indent_subqueries || after_comment || kept_break) {
                    Some(if style.closing_under_parent { frame.parent_indent.unwrap_or(indent) } else { indent })
                } else if query && nested && closes && style.closing_under_parent {
                    Some(frame.parent_indent.unwrap_or(parent))
                } else if connective && style.indent_subqueries && (block == Block::Condition || filter) {
                    Some(if block == Block::Condition { indent } else { indent + style.indent })
                } else if after_comment {
                    Some(list_column.filter(|_| query && !clause && !joins).unwrap_or(indent))
                } else if ended && it.kind != Kind::Comment {
                    Some(indent)
                } else if closes && block == Block::Create {
                    Some(parent)
                } else if query && !word.is_empty() && frame.count > 0 {
                    if clause {
                        Some(indent).filter(|_| !self.at_line_start())
                    } else if word == "ON" && frame.clause == "VALUES" {
                        Some(indent)
                    } else if joins {
                        Some(if style.joins_at_from { indent } else { indent + 9 })
                    } else if connective && filter {
                        Some(indent + if word == "AND" { 2 } else { 3 })
                    } else if matches!(word, "INSERT" | "UPDATE" | "DELETE") && after(")") {
                        // The statement after `with x as (…)`.
                        Some(indent)
                    } else {
                        None
                    }
                } else {
                    None
                };
            let in_select = frame.clause == "SELECT";
            let in_union = frame.clause == "UNION";
            if let Some(column) = target {
                self.newline(column);
            }
            if !array_suffix && kept_break && !self.at_line_start() {
                let column = if in_select && style.wrap_select && after(",") {
                    indent + 7
                } else if block == Block::List && closes {
                    parent
                } else if style.indent_subqueries && filter && matches!(prev_word, "AND" | "OR") {
                    indent + style.indent
                } else {
                    indent
                };
                self.newline(column);
            }
            if style.keep_union_blank_lines
                && query
                && (word == "UNION" || in_union)
                && let Some(prev) = prev
            {
                let breaks = self.breaks_between(prev, it);
                if breaks > 1 && !self.at_line_start() {
                    self.newline(indent);
                }
                self.lines.extend((1..breaks).map(|_| String::new()));
            }

            // The token itself; a comma after a line comment moves before it (`a, -- why`).
            if after_comment && it.is(",") {
                if let (Some(last), Some(comment)) = (self.lines.last_mut(), prev)
                    && let Some(at) = last.rfind(&comment.text)
                {
                    *last = format!("{}, {}", last[..at].trim_end(), &last[at..]);
                }
            } else {
                let touches = prev.is_some_and(|p| p.to == it.from);
                let any = postgres && prev_word == "ANY" && it.is("(") && touches;
                let path = (postgres || self.is(DbDriver::Snowflake)) && is_tight_path(prev, it);
                let spaced = !glued && !any && !path && space_before(prev, it, before_prev, unary);
                if !self.at_line_start() && spaced {
                    self.line.push(' ');
                }
                let text = if in_name { it.text.clone() } else { cased(it, prev, next, self.dialect, style) };
                self.line.extend(text.chars());
            }
            unary = !glued && (it.is("-") || it.is("+")) && prev.is_none_or(is_operator_like);

            // The rendered text is measured, so case, spaces and nested expressions all count. A line breaks only
            // after the opening parenthesis or a comma of the list, never inside a value.
            let closing_list = block == Block::List && closes;
            let trailer = closing_list && before(";") || (closing_list || it.is_line_comment()) && before(",");
            if self.line.len() + usize::from(trailer) > margin
                && let Some(split) = self.split.take()
            {
                let rest: Vec<char> = self.line[split.at..].iter().copied().skip_while(|c| c.is_whitespace()).collect();
                // A subquery opened in the part that moves goes with it.
                let shift = self.line.len() as isize - rest.len() as isize - split.indent as isize;
                let owner = &mut self.frames[split.depth - 1];
                if owner.block == Block::List {
                    owner.indent = split.indent;
                }
                for frame in &mut self.frames[split.depth..] {
                    if frame.block == Block::Query && frame.parent_indent.is_none() {
                        frame.indent = frame.indent.saturating_add_signed(-shift);
                    }
                }
                self.line.truncate(split.at);
                self.newline(split.indent);
                self.line.extend(rest);
            }
            if closing_list || closes && self.split.as_ref().is_some_and(|s| s.depth == self.frames.len()) {
                self.split = None;
            }

            // Bookkeeping, and breaks after the token.
            let top = self.frames.len() == 1;
            let frame = self.frames.last_mut().expect("a frame");
            if let Some(brackets) = &mut frame.wrap {
                if it.is("[") || it.is("{") {
                    *brackets += 1;
                } else if it.is("]") || it.is("}") {
                    *brackets = brackets.saturating_sub(1);
                }
            }
            frame.count += 1;
            if it.kind != Kind::Comment {
                ended = it.is(";") && top;
            }
            if ended {
                frame.clause.clear();
                frame.between = false;
            }
            if query && !word.is_empty() {
                if clause || word == "WITH" && frame.clause.is_empty() {
                    word.clone_into(&mut frame.clause);
                    frame.wrap = (word == "SELECT" && style.wrap_select).then_some(0);
                } else if (style.wrap_columns || style.keep_line_breaks)
                    && matches!(word, "INSERT" | "REPLACE")
                    && (frame.clause.is_empty() || after(")"))
                {
                    "INSERT".clone_into(&mut frame.clause);
                } else if word == "ON" && frame.clause == "VALUES" {
                    "CONFLICT".clone_into(&mut frame.clause);
                }
            }
            if it.is("(") {
                self.open(i, create, &groups, margin);
            } else if closes && self.frames.len() > 1 {
                self.frames.pop();
            } else if it.is(",") {
                let comment_next = next.is_some_and(Item::is_line_comment);
                let frame = self.frame();
                let (indent, column) = (frame.indent, item_column(&frame.clause));
                let cte = frame.clause == "WITH" && style.indent_ctes;
                if self.at_line_start() || query && comment_next {
                    // A trailing comment stays with its item; a comma moved before one already started a line.
                } else if let Some(brackets) = frame.wrap {
                    if brackets == 0 && !comment_next {
                        let indent = if query { indent + 7 } else { indent };
                        self.split = Some(Split { at: self.line.len(), indent, depth: self.frames.len() });
                    }
                } else if block == Block::Create || cte {
                    self.newline(indent);
                } else if let Some(column) = column.filter(|_| query) {
                    self.newline(indent + column);
                }
            }
        }
        self.newline(0);
        let line = |(i, l): (usize, &String)| match i {
            0 => l.trim_start().to_owned(),
            _ if l.is_empty() => String::new(),
            _ => format!("{}{l}", self.base),
        };
        self.lines.iter().enumerate().map(line).collect::<Vec<_>>().join("\n")
    }

    /// The frame of the parenthesis at item `i`, just written.
    fn open(&mut self, i: usize, create: bool, groups: &HashSet<usize>, margin: usize) {
        let (style, items) = (self.style, self.items);
        let next = items.get(i + 1);
        let head = items[i + 1..].iter().find(|t| t.kind != Kind::Comment).filter(|t| t.kind == Kind::Word);
        let head = head.map_or("", |t| &*t.upper);
        let frame = self.frame();
        let (block, indent, clause) = (frame.block, frame.indent, frame.clause.clone());
        let cte = clause == "WITH";
        let query = match head {
            "SELECT" | "WITH" => true,
            "FROM" if self.dialect == Dialect::Duckdb => true,
            "INSERT" | "UPDATE" | "DELETE" | "MERGE" if cte => style.indent_ctes,
            "VALUES" if cte && style.indent_ctes => true,
            "VALUES" => style.indent_subqueries && clause != "VALUES" && clause != "INSERT",
            _ => false,
        };
        let list = block == Block::Query
            && (clause == "INSERT" || clause == "VALUES" && (style.wrap_values || style.keep_line_breaks));
        if create && self.frames.len() == 1 && is_create_body(items, i) {
            self.line.pop();
            let end = self.line.iter().rposition(|c| !c.is_whitespace()).map_or(0, |p| p + 1);
            self.line.truncate(end);
            if !self.at_line_start() {
                self.newline(indent);
            }
            self.line.push('(');
            self.frames.push(Frame::new(Block::Create, indent + 4));
            self.newline(indent + 4);
        } else if query {
            let parent_indent =
                if cte { style.indent_ctes } else { style.indent_subqueries }.then(|| self.line_indent());
            let indent = parent_indent.map_or(self.line.len(), |p| p + style.indent);
            self.frames.push(Frame { parent_indent, ..Frame::new(Block::Query, indent) });
            if parent_indent.is_some() {
                self.newline(indent);
            }
        } else if list {
            let columns = clause == "INSERT";
            let wrap = if columns { style.wrap_columns } else { style.wrap_values };
            let continuation = indent + 4;
            let room = margin.saturating_sub(self.line.len());
            let breaks = wrap && columns && style.align_columns && !columns_fit(&items[i + 1..], room);
            let on_new_line =
                wrap && style.keep_line_breaks && next.is_some_and(|n| self.breaks_between(&items[i], n) > 0);
            let moved = breaks || on_new_line || !style.align_columns;
            let indent = if moved { continuation } else { self.line.len() };
            self.frames.push(Frame { wrap: wrap.then_some(0), ..Frame::new(Block::List, indent) });
            if breaks {
                self.newline(indent);
            } else if wrap && next.is_some_and(|n| !n.is(")")) {
                self.split = Some(Split { at: self.line.len(), indent: continuation, depth: self.frames.len() });
            }
            if columns {
                let owner = self.frames.len() - 2;
                self.frames[owner].clause.clear();
            }
        } else if groups.contains(&i) && (is_filter(&clause) || block == Block::Condition) {
            let parent = self.line_indent();
            let indent = parent + style.indent;
            self.frames.push(Frame { parent_indent: Some(parent), ..Frame::new(Block::Condition, indent) });
            if style.indent_subqueries {
                self.newline(indent);
            }
        } else {
            self.frames.push(Frame::new(Block::Plain, indent));
        }
    }
}

/// The text of `it` in the style's case. A keyword that is part of a qualified name (`t.key`) is a name; parameters,
/// Snowflake paths and the names of ClickHouse, which are case-sensitive, stay as written.
fn cased(it: &Item, prev: Option<&Item>, next: Option<&Item>, dialect: Dialect, style: &Style) -> String {
    let after = |p: &str| prev.is_some_and(|t| t.is(p));
    if it.kind != Kind::Word || after(":") || after("@") || after("$") {
        return it.text.clone();
    }
    let qualified = after(".") || after("::") || next.is_some_and(|t| t.is("."));
    if !qualified && is_keyword(&it.text, dialect) {
        return style.keywords.apply(&it.text);
    }
    match (dialect, style.identifiers) {
        (Dialect::Db(DbDriver::Clickhouse), _) => it.text.clone(),
        (Dialect::Duckdb, Case::Upper) => it.text.to_ascii_uppercase(),
        (Dialect::Duckdb, Case::Lower) => it.text.to_ascii_lowercase(),
        (_, case) => case.apply(&it.text),
    }
}

/// Whether every column name fits after the parenthesis: a long table name can leave too little room for one.
fn columns_fit(items: &[Item], width: usize) -> bool {
    let list = items.iter().take_while(|t| !t.is("(") && !t.is(")"));
    { list }.all(|t| !matches!(t.kind, Kind::Word | Kind::Quoted) || t.text.chars().count() < width)
}

fn is_operator_like(t: &Item) -> bool {
    match t.kind {
        Kind::Punct => t.text != ")",
        Kind::Word => is_reserved(&t.text, Dialect::Db(DbDriver::Sqlite)),
        _ => false,
    }
}

/// Snowflake's `col:key` and `col['key']`, PostgreSQL's `int[]` and `arr[1:2]`: written without spaces, they stay so.
fn is_tight_path(prev: Option<&Item>, it: &Item) -> bool {
    let Some(prev) = prev.filter(|p| p.to == it.from) else { return false };
    // `name!member` is a service role or a model's method.
    [":", "[", "!"].iter().any(|p| it.is(p) || prev.is(p)) || it.is("]")
}

/// Whether `it` goes on with the token `prev` began. Operators such as `<=>`, numbers such as `1e-6`, `N'…'` strings,
/// `#temp` names and `@@variables` are read in pieces, and a space inside one changes the SQL.
fn is_glued(prev: Option<&Item>, it: &Item, before_prev: Option<&Item>, dialect: Dialect) -> bool {
    let Some(prev) = prev.filter(|p| p.to == it.from) else { return false };
    let all = |t: &Item, set: &str| t.text.chars().all(|c| set.contains(c));
    let exponent = |t: &Item| {
        let digits = t.text.strip_suffix(['e', 'E']).unwrap_or_default();
        t.kind == Kind::Number && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    };
    if it.kind == Kind::String {
        let prefix = matches!(&*prev.text, "b" | "B" | "n" | "N" | "x" | "X")
            || prev.text.len() > 1
                && prev.text.starts_with('_')
                && prev.text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        return prev.kind == Kind::Word && prefix;
    }
    let sign = |t: &Item| t.is("-") || t.is("+");
    if sign(it) {
        if exponent(prev) {
            return true;
        }
    } else if it.kind == Kind::Number && sign(prev) {
        return before_prev.is_some_and(|t| exponent(t) && t.to == prev.from);
    }
    if it.kind == Kind::Param {
        return prev.is("@");
    }
    // SQL Server's `#temp`, Oracle's `serial#`.
    let hash = matches!(dialect, Dialect::Db(DbDriver::SqlServer | DbDriver::Oracle));
    if hash && (prev.is("#") || it.is("#")) {
        return [prev, it].iter().all(|t| matches!(t.kind, Kind::Word | Kind::Number) || t.is("#"));
    }
    match it.kind {
        _ if prev.kind != Kind::Punct => false,
        // SQLite's `?1` and `$name`.
        Kind::Number => prev.is("?"),
        Kind::Word => prev.is("$"),
        Kind::Punct if matches!(dialect, Dialect::Duckdb | Dialect::Db(DbDriver::Postgres)) => {
            const OPERATOR: &str = "-+*/<>=~!@#%^&|";
            if sign(it) {
                // PostgreSQL's operators end in `+` or `-` only with one of these characters in them.
                let mut operator = prev.text.chars().take_while(|c| OPERATOR.contains(*c));
                return operator.any(|c| "~!@#%^&|".contains(c));
            }
            all(prev, OPERATOR) && all(it, "-*/<>=~!@#%^&|") || prev.is("@") && it.is("?")
        }
        Kind::Punct => all(prev, "-+*/<>=~!%^&|") && all(it, "*<>=&|"),
        _ => false,
    }
}

fn space_before(prev: Option<&Item>, it: &Item, before_prev: Option<&Item>, unary: bool) -> bool {
    let Some(prev) = prev.filter(|_| !unary) else { return false };
    if it.kind == Kind::Comment || prev.kind == Kind::Comment {
        return true;
    }
    if [",", ";", ")", ".", "::"].iter().any(|p| it.is(p)) || ["(", ".", "::"].iter().any(|p| prev.is(p)) {
        return false;
    }
    if !it.is("(") {
        return true;
    }
    // `into users (`: a list of columns, unlike the arguments of a call.
    let target =
        || before_prev.is_some_and(|t| t.kind == Kind::Word && matches!(&*t.upper, "INTO" | "TABLE" | "EXISTS"));
    match prev.kind {
        Kind::Word if prev.upper == "CAST" => false,
        Kind::Word if !is_reserved(&prev.text, Dialect::Db(DbDriver::Sqlite)) => target(),
        Kind::Quoted => target(),
        _ => true,
    }
}

/// The first parenthesis of `CREATE TABLE name (`, not that of `AS (select …)`.
fn is_create_body(items: &[Item], i: usize) -> bool {
    let first = !items[..i].iter().any(|t| t.is("("));
    first && i > 0 && matches!(items[i - 1].kind, Kind::Word | Kind::Quoted) && items[i - 1].upper != "AS"
}

#[cfg(test)]
mod tests;
