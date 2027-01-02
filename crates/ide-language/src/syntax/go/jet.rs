//! What a go-jet query is read into: the names its columns get with `.AS("…")`, and the struct that a call such as
//! sqlx's `db.Get(ctx, &dest, query, args...)` fills by the `db` tags of its fields. Only what one function shows
//! without doubt is given, with the helpers of its file that list the columns.

use crate::syntax::{LanguageId, Syntax};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use tree_sitter::Node;

/// A query and the struct its rows are read into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JetResult {
    /// The import path of the struct's package; none for the file's own.
    pub package: Option<String>,
    pub name: String,
    /// The names of the columns and where they are written, without the quotes.
    pub aliases: Vec<(String, Range<usize>)>,
}

/// How many helpers are followed, one from the other.
const DEPTH: usize = 3;

/// Calls `found` for `node` and what is in it, in the order of the text; it tells whether to go into a node.
fn walk<'t>(node: Node<'t>, found: &mut impl FnMut(Node<'t>) -> bool) {
    let mut cursor = node.walk();
    // Not by recursion: a file may nest deeper than the stack is.
    let mut open = vec![node];
    while let Some(node) = open.pop() {
        if found(node) {
            let from = open.len();
            open.extend(node.named_children(&mut cursor));
            open[from..].reverse();
        }
    }
}

fn named(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).filter(|n| n.kind() != "comment").collect()
}

/// The names of a function's body with the only value each gets; none for a name with several.
type Values<'t> = HashMap<&'t str, Option<Node<'t>>>;

/// What is still to be read for the names of its columns.
#[derive(Clone, Copy)]
struct Part<'t> {
    node: Node<'t>,
    /// The body of the function it is in, where its names have their values.
    body: Node<'t>,
    /// How many helpers may still be followed.
    depth: usize,
    /// An element of a list of columns, else a statement or the list itself.
    column: bool,
}

struct File<'t> {
    text: &'t str,
    /// Functions and methods by name; two of one name are none.
    functions: HashMap<&'t str, Option<Node<'t>>>,
    /// Import paths by the name the file uses.
    imports: HashMap<&'t str, &'t str>,
    /// Of the bodies that were asked about, by the id of the node.
    values: RefCell<HashMap<usize, Values<'t>>>,
}

impl<'t> File<'t> {
    fn new(root: Node<'t>, text: &'t str) -> Self {
        let mut file = File { text, functions: HashMap::new(), imports: HashMap::new(), values: RefCell::default() };
        for node in named(root) {
            match node.kind() {
                "function_declaration" | "method_declaration" => {
                    if let Some(name) = node.child_by_field_name("name") {
                        file.functions.entry(&text[name.byte_range()]).and_modify(|f| *f = None).or_insert(Some(node));
                    }
                }
                "import_declaration" => walk(node, &mut |n| {
                    if n.kind() == "import_spec"
                        && let Some(path) = n.child_by_field_name("path")
                    {
                        let path = text[path.byte_range()].trim_matches(['"', '`']);
                        let own = n.child_by_field_name("name").map(|n| &text[n.byte_range()]);
                        file.imports.insert(own.unwrap_or_else(|| package_name(path)), path);
                    }
                    true
                }),
                _ => {}
            }
        }
        file
    }

    fn of(&self, node: Node) -> &'t str {
        &self.text[node.byte_range()]
    }

    /// The function's name and arguments of a call.
    fn call(&self, node: Node<'t>) -> Option<(&'t str, Vec<Node<'t>>)> {
        if node.kind() != "call_expression" {
            return None;
        }
        let function = node.child_by_field_name("function")?;
        let name = match function.kind() {
            "selector_expression" => function.child_by_field_name("field")?,
            "identifier" => function,
            _ => return None,
        };
        Some((self.of(name), named(node.child_by_field_name("arguments")?)))
    }

    /// The only value `name` gets in `body`.
    fn value(&self, body: Node<'t>, name: &str) -> Option<Node<'t>> {
        let mut values = self.values.borrow_mut();
        values.entry(body.id()).or_insert_with(|| self.values_in(body)).get(name).copied().flatten()
    }

    fn values_in(&self, body: Node<'t>) -> Values<'t> {
        let mut values = Values::new();
        walk(body, &mut |n| {
            if matches!(n.kind(), "short_var_declaration" | "assignment_statement")
                && let Some((left, right)) = n.child_by_field_name("left").zip(n.child_by_field_name("right"))
            {
                let (left, right) = (named(left), named(right));
                for (at, name) in left.iter().enumerate() {
                    // `a, b := f()` gives the call to the first alone.
                    let value = right.get(at).copied();
                    values.entry(self.of(*name)).and_modify(|v| *v = None).or_insert(value);
                }
            }
            true
        });
        values
    }

    /// The type of the variable or parameter `name` of `function`, without `*` and `[]`.
    fn type_of(&self, function: Node<'t>, name: &str) -> Option<Node<'t>> {
        let mut found = Vec::new();
        walk(function, &mut |n| {
            if matches!(n.kind(), "var_spec" | "parameter_declaration") {
                let mut cursor = n.walk();
                if n.children_by_field_name("name", &mut cursor).any(|n| self.of(n) == name) {
                    found.extend(n.child_by_field_name("type"));
                }
            }
            true
        });
        if let (Some(value), true) =
            (function.child_by_field_name("body").and_then(|b| self.value(b, name)), found.is_empty())
        {
            let value = if value.kind() == "unary_expression" { value.child_by_field_name("operand")? } else { value };
            match self.call(value) {
                Some(("new" | "make", arguments)) => found.extend(arguments.first().copied()),
                Some(_) => {}
                None if value.kind() == "composite_literal" => found.extend(value.child_by_field_name("type")),
                None => {}
            }
        }
        let [mut ty] = found[..] else { return None };
        while matches!(ty.kind(), "pointer_type" | "slice_type" | "parenthesized_type") {
            ty = *named(ty).last()?;
        }
        // `new(T)` reads the type as an expression.
        matches!(ty.kind(), "type_identifier" | "qualified_type" | "identifier" | "selector_expression").then_some(ty)
    }

    /// The names given to the columns that `statement`, of the function with `body`, selects, in the order of the text.
    fn aliases(&self, statement: Node<'t>, body: Node<'t>) -> Vec<(String, Range<usize>)> {
        let mut found = Vec::new();
        // `stmt = stmt.WHERE(…)` leads back to itself: each part is read once, which also bounds the search.
        let mut seen = HashSet::new();
        let mut open = vec![Part { node: statement, body, depth: DEPTH, column: false }];
        while let Some(part) = open.pop() {
            if seen.insert((part.node.id(), part.depth, part.column)) {
                self.read(part, &mut open, &mut found);
            }
        }
        found.sort_by_key(|(_, range)| range.start);
        // A helper that is called from two depths.
        found.dedup();
        found
    }

    /// Adds the name of the column `part`, or what a statement, a list of columns or a helper's call is made of.
    fn read(&self, part: Part<'t>, open: &mut Vec<Part<'t>>, found: &mut Vec<(String, Range<usize>)>) {
        let Part { node, body, depth, column } = part;
        let list = |node| Part { node, column: false, ..part };
        if column {
            match self.call(node) {
                Some(("AS", arguments)) => {
                    let name = arguments.first().filter(|a| a.kind() == "interpreted_string_literal");
                    if let Some(name) = name
                        && let Some(text) = self.of(*name).strip_prefix('"').and_then(|t| t.strip_suffix('"'))
                    {
                        let from = name.start_byte() + 1;
                        found.push((text.to_owned(), from..from + text.len()));
                    }
                    return;
                }
                Some(_) => return,
                // A column by its field, `table.Book.ID`, is no list.
                None if node.kind() == "selector_expression" => return,
                None => {}
            }
        }
        match node.kind() {
            "identifier" => open.extend(self.value(body, self.of(node)).map(list)),
            // `columns[0]`, `columns[1:]...`
            "index_expression" | "slice_expression" | "variadic_argument" => {
                open.extend(named(node).first().copied().map(list));
            }
            "composite_literal" => {
                for element in node.child_by_field_name("body").map(named).unwrap_or_default() {
                    let element = if element.kind() == "literal_element" {
                        named(element).first().copied()
                    } else {
                        Some(element)
                    };
                    open.extend(element.map(|node| Part { node, column: true, ..part }));
                }
            }
            "call_expression" => {
                let Some((name, arguments)) = self.call(node) else { return };
                if matches!(name, "SELECT" | "SELECT_DISTINCT" | "RETURNING") {
                    open.extend(arguments.into_iter().map(|node| Part { node, column: true, ..part }));
                    return;
                }
                if let Some(Some(helper)) = self.functions.get(name).filter(|_| depth > 0) {
                    let Some(own) = helper.child_by_field_name("body") else { return };
                    let mut returned = Vec::new();
                    walk(own, &mut |n| {
                        if n.kind() == "return_statement" {
                            returned.push(n);
                        }
                        n.kind() != "func_literal"
                    });
                    if let [only] = returned[..]
                        && let Some(node) = named(only).first().and_then(|list| named(*list).first().copied())
                    {
                        open.push(Part { node, body: own, depth: depth - 1, column: false });
                    }
                    return;
                }
                // `SELECT(…).FROM(…).WHERE(…)`: the call before this one. A union is several queries.
                let before = node.child_by_field_name("function").and_then(|f| f.child_by_field_name("operand"));
                open.extend(before.filter(|_| !matches!(name, "AsTable" | "AS")).map(list));
            }
            _ => {}
        }
    }

    fn results(&self, function: Node<'t>, found: &mut Vec<JetResult>) {
        let Some(body) = function.child_by_field_name("body") else { return };
        let mut reads = Vec::new();
        walk(body, &mut |n| {
            if let Some(("Get" | "Select" | "GetContext" | "SelectContext", arguments)) = self.call(n)
                && let [_, dest, query, ..] = arguments[..]
                && query.kind() == "identifier"
            {
                reads.push((dest, query));
            }
            true
        });
        for (dest, query) in reads {
            let statement = self.value(body, self.of(query)).filter(|v| self.call(*v).is_some_and(|(n, _)| n == "Sql"));
            let statement = statement
                .and_then(|v| v.child_by_field_name("function"))
                .and_then(|f| f.child_by_field_name("operand"));
            let dest = if dest.kind() == "unary_expression" { dest.child_by_field_name("operand") } else { Some(dest) };
            let Some((statement, dest)) = statement.zip(dest.filter(|d| d.kind() == "identifier")) else { continue };
            let Some(ty) = self.type_of(function, self.of(dest)) else { continue };
            let aliases = self.aliases(statement, body);
            let (package, name) = match self.of(ty).split_once('.') {
                Some((package, name)) => match self.imports.get(package) {
                    Some(path) => (Some((*path).to_owned()), name),
                    None => continue,
                },
                None => (None, self.of(ty)),
            };
            if !aliases.is_empty() {
                found.push(JetResult { package, name: name.to_owned(), aliases });
            }
        }
    }
}

/// The name a package is used by when its import gives none: the last part of the path, before a major version.
fn package_name(path: &str) -> &str {
    let mut parts = path.rsplit('/');
    let last = parts.next().unwrap_or(path);
    let version = last.strip_prefix('v').is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()));
    if version { parts.next().unwrap_or(last) } else { last }
}

impl Syntax {
    /// The go-jet queries of a Go file whose result is read into a struct.
    pub fn go_jet_results(&self, text: &str) -> Vec<JetResult> {
        if !text.contains("go-jet/jet") || !text.contains(".AS(") {
            return Vec::new();
        }
        let read = |p: crate::syntax::ParsedTree<'_>| {
            let file = File::new(p.tree.root_node(), p.text);
            let mut found = Vec::new();
            for node in named(p.tree.root_node()) {
                file.results(node, &mut found);
            }
            found
        };
        self.with_parsed(&LanguageId::new("go"), text, &|| false, read).unwrap_or_default()
    }

    /// The columns that the fields of the struct `name` in a Go file take: their `db` tags, else their names in small
    /// letters. None when the file has no such struct, and when not all of its columns can be told.
    pub fn go_db_columns(&self, text: &str, name: &str) -> Option<Vec<String>> {
        let read = |p: crate::syntax::ParsedTree<'_>| {
            let mut fields = None;
            walk(p.tree.root_node(), &mut |n| {
                if n.kind() == "type_spec"
                    && n.child_by_field_name("name").is_some_and(|own| &text[own.byte_range()] == name)
                {
                    let body = n.child_by_field_name("type").filter(|t| t.kind() == "struct_type");
                    fields = body.and_then(|t| named(t).first().copied()).map(named);
                }
                fields.is_none()
            });
            let (mut columns, mut tagged) = (Vec::new(), false);
            for field in fields? {
                // Of an embedded struct the fields are elsewhere.
                let own = field.child_by_field_name("name")?;
                let tag = field.child_by_field_name("tag").map(|t| &text[t.byte_range()]);
                match tag.and_then(|t| t.split_once("db:\"")).and_then(|(_, rest)| rest.split_once('"')) {
                    Some((column, _)) => {
                        tagged = true;
                        columns.push(column.split(',').next().unwrap_or_default().to_owned());
                    }
                    None => columns.push(text[own.byte_range()].to_lowercase()),
                }
            }
            tagged.then_some(columns)
        };
        self.with_parsed(&LanguageId::new("go"), text, &|| false, read).ok()?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn results(functions: &str) -> Vec<(Option<String>, String, Vec<String>)> {
        let text = format!(
            "package store\n\nimport (\n\t. \"github.com/go-jet/jet/v2/postgres\"\n\n\t\"example.com/a/books\"\n\
             \t\"example.com/a/gen/table\"\n)\n\n{functions}\n"
        );
        let found = Syntax::new().go_jet_results(&text);
        let names = |r: JetResult| {
            r.aliases.iter().for_each(|(name, range)| assert_eq!(&text[range.clone()], name));
            (r.package, r.name, r.aliases.into_iter().map(|(name, _)| name).collect())
        };
        found.into_iter().map(names).collect()
    }

    fn one(package: Option<&str>, name: &str, aliases: &[&str]) -> Vec<(Option<String>, String, Vec<String>)> {
        vec![(package.map(str::to_owned), name.to_owned(), aliases.iter().map(|a| (*a).to_owned()).collect())]
    }

    #[test]
    fn a_query_is_tied_to_the_struct_it_is_read_into() {
        let query = "stmt := SELECT(table.Book.ID.AS(\"id\"), COUNT(STAR).AS(\"n\"), table.Book.Title).FROM(table.Book)\n\
                     \tquery, args := stmt.Sql()\n";
        for (dest, package, name) in [
            ("var out Row\n\treturn s.db.Get(ctx, &out, query, args...)", None, "Row"),
            (
                "var out []*books.Row\n\treturn s.db.Select(ctx, &out, query, args...)",
                Some("example.com/a/books"),
                "Row",
            ),
            ("out := new(books.Row)\n\treturn s.db.Get(ctx, out, query, args...)", Some("example.com/a/books"), "Row"),
            ("out := &Row{}\n\treturn s.db.GetContext(ctx, out, query, args...)", None, "Row"),
            ("return s.db.Get(ctx, given, query, args...)", None, "Given"),
        ] {
            let text = format!("func (s *S) F(ctx context.Context, given *Given) error {{\n\t{query}\t{dest}\n}}");
            assert_eq!(results(&text), one(package, name, &["id", "n"]), "{dest}");
        }
    }

    #[test]
    fn helpers_of_the_file_list_the_columns() {
        let text = "func columns() []Projection {\n\treturn []Projection{\n\t\ttable.Book.ID.AS(\"id\"),\n\
                    \t\ttable.Book.Title.AS(\"title\"),\n\t}\n}\n\n\
                    func (s *S) all() SelectStatement {\n\tlist := columns()\n\
                    \treturn table.Book.SELECT(list[0], list[1:]...)\n}\n\n\
                    func (s *S) F(ctx context.Context) error {\n\tvar out []Row\n\
                    \tstmt := s.all().WHERE(table.Book.ID.EQ(Int(1)))\n\tquery, args := stmt.Sql()\n\
                    \treturn s.db.Select(ctx, &out, query, args...)\n}";
        assert_eq!(results(text), one(None, "Row", &["id", "title"]));
    }

    #[test]
    fn what_is_not_a_column_or_not_certain_is_left_out() {
        let run = "query, args := stmt.Sql()\n\tvar out Row\n\treturn s.db.Get(ctx, &out, query, args...)";
        for body in [
            // The name of a subquery.
            format!(
                "sub := SELECT(table.Book.ID).AsTable(\"sub\")\n\tstmt := SELECT(sub.AllColumns()).FROM(sub)\n\t{run}"
            ),
            "stmt := SELECT(SELECT(x.AS(\"inner\")).AsTable(\"s\").AllColumns()).FROM(b)\n\t".to_owned() + run,
            // Another statement may take its place.
            format!("stmt := SELECT(x.AS(\"a\"))\n\tif y {{\n\t\tstmt = SELECT(x.AS(\"b\"))\n\t}}\n\t{run}"),
            format!("stmt := elsewhere.Statement()\n\t{run}"),
            "stmt := SELECT(x.AS(\"a\"))\n\tquery, args := stmt.Sql()\n\treturn s.db.Get(ctx, out(), query, args...)"
                .to_owned(),
        ] {
            assert_eq!(results(&format!("func (s *S) F(ctx context.Context) error {{\n\t{body}\n}}")), [], "{body}");
        }
    }

    #[test]
    fn a_name_that_leads_back_to_itself_ends_the_search() {
        let run = "var dst Row\n\tquery, args := stmt.Sql()\n\tdb.GetContext(ctx, &dst, query, args...)";
        for (body, aliases) in [
            ("stmt = stmt.WHERE(cond)", &[][..]),
            ("stmt = stmt.WHERE(cond)\n\tother := SELECT(x.AS(\"other\"))", &[]),
            ("stmt = other.WHERE(a)\n\tother = stmt.WHERE(b)", &[]),
            ("stmt := SELECT(x.AS(\"id\"), list)\n\tlist := Projection{list, more}\n\tmore := list[1:]", &["id"]),
            ("stmt := again().WHERE(cond)", &["again"]),
        ] {
            let again = "func again() Statement {\n\treturn SELECT(x.AS(\"again\"), again())\n}";
            let text = format!("{again}\n\nfunc f(ctx Context, db DB, stmt Statement) {{\n\t{body}\n\t{run}\n}}");
            let expected = if aliases.is_empty() { Vec::new() } else { one(None, "Row", aliases) };
            assert_eq!(results(&text), expected, "{body}");
        }
    }

    #[test]
    fn names_that_share_their_parts_are_read_once() {
        let mut body = "stmt := SELECT(c0)\n".to_owned();
        for i in 0..5_000 {
            let next = i + 1;
            body.push_str(&format!("\tc{i} := Projection{{c{next}, c{next}}}\n"));
        }
        body.push_str("\tc5000 := Projection{x.AS(\"id\")}\n\tvar dst Row\n\tquery, args := stmt.Sql()\n");
        let text = format!("func f() {{\n\t{body}\tdb.Get(ctx, &dst, query, args...)\n}}");
        assert_eq!(results(&text), one(None, "Row", &["id"]));
    }

    #[test]
    fn a_struct_gives_the_columns_of_its_fields() {
        let columns = |text: &str| Syntax::new().go_db_columns(&format!("package a\n\n{text}\n"), "Row");
        let some = |all: &[&str]| Some(all.iter().map(|c| (*c).to_owned()).collect::<Vec<_>>());
        assert_eq!(
            columns(
                "type Row struct {\n\tID int `json:\"x\" db:\"id\"`\n\tFullName string\n\tN int `db:\"n,omitempty\"`\n}"
            ),
            some(&["id", "fullname", "n"])
        );
        assert_eq!(columns("type Row struct {\n\tBase\n\tID int `db:\"id\"`\n}"), None);
        assert_eq!(columns("type Row struct {\n\tID int\n}"), None);
        assert_eq!(columns("type Other struct {\n\tID int `db:\"id\"`\n}"), None);
        assert_eq!(columns("type Row = other.Row"), None);
    }
}
