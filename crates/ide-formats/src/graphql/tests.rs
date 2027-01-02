use super::*;
use crate::Severity;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

fn load(files: &[(&str, &str)]) -> Project {
    let all: HashMap<PathBuf, String> =
        files.iter().map(|(name, text)| (Path::new("/p").join(name), (*text).to_owned())).collect();
    Project::new(Path::new("/p"), all.keys().cloned(), &|p| all.get(p).cloned(), &copy, &|| false)
}

/// The copy of every schema behind an address, in these tests.
fn copy(_: &Path, _: &str) -> PathBuf {
    PathBuf::from("/cache/schema.graphql")
}

fn problems(project: &Project, path: &str) -> Vec<String> {
    let path = Path::new("/p").join(path);
    let text = &project.file(&path).unwrap().text;
    let line = |at: usize| text[..at].matches('\n').count() + 1;
    let found = project.check(&path).into_iter();
    found.map(|p| format!("{} `{}`: {}", line(p.span.start), &text[p.span], p.message)).collect()
}

const CONFIG: &str = include_str!("../../tests/graphql/.graphqlrc.yml");
const LIBRARY: &str = include_str!("../../tests/graphql/schema/library.graphql");
const LOANS: &str = include_str!("../../tests/graphql/schema/loans.graphql");
const SHARED: &str = include_str!("../../tests/graphql/shared.graphql");
const CASES: &str = include_str!("../../tests/graphql/cases.graphql");
const SERVER: &str = include_str!("../../tests/graphql/server.json");

fn library(document: &str) -> Project {
    load(&[
        (".graphqlrc.yml", CONFIG),
        ("schema/library.graphql", LIBRARY),
        ("schema/loans.graphql", LOANS),
        ("documents/shared.graphql", SHARED),
        ("documents/a.graphql", document),
    ])
}

/// What graphql-lsp reports is reported here too, on the same line and as seriously, and nothing is where it reports
/// nothing, but for the documents marked with a `+`.
#[test]
fn everything_the_server_finds_is_found() {
    let server: BTreeMap<String, Vec<serde_json::Value>> = serde_json::from_str(SERVER).unwrap();
    let mut wrong = Vec::new();
    let mut count = 0;
    for part in CASES.split("\n### ").skip(1) {
        let (name, text) = part.split_once('\n').unwrap();
        // Git on Windows checks the documents out with CRLF, and the text is checked as it is.
        let name = name.trim_end_matches('\r');
        let mark = if name.ends_with(" +") {
            "+"
        } else if name.ends_with(" -") {
            "-"
        } else {
            ""
        };
        let name = name.trim_end_matches([' ', '+', '-']);
        let theirs = &server[name];
        count += theirs.len();
        let ours: Vec<(usize, u64, String)> = library(text)
            .check(Path::new("/p/documents/a.graphql"))
            .into_iter()
            .map(|p| {
                let line = text[..p.span.start].matches('\n').count();
                (line, if p.severity == Severity::Error { 1 } else { 2 }, p.message)
            })
            .collect();
        for problem in theirs.iter().filter(|_| mark != "-") {
            let message = problem["message"].as_str().unwrap();
            // The server repeats a problem at every place it is about: both operations of one name.
            let places = theirs.iter().filter(|p| p["message"] == problem["message"]);
            let lines: Vec<u64> = places.map(|p| p["line"].as_u64().unwrap()).collect();
            // A document that ends too early: the end can be on the last line or below it.
            let syntax = message.starts_with("Syntax Error");
            let severity = problem["severity"].as_u64().unwrap();
            if !ours.iter().any(|(l, s, _)| *s == severity && (lines.contains(&(*l as u64)) || syntax)) {
                wrong.push(format!("{name}: missing {lines:?} {message}; ours: {ours:?}"));
            }
        }
        let mut messages: Vec<&serde_json::Value> = theirs.iter().map(|p| &p["message"]).collect();
        messages.sort_by_key(|m| m.as_str());
        messages.dedup();
        if mark.is_empty() && ours.len() > messages.len() {
            wrong.push(format!("{name}: more than the server says; ours: {ours:?}, theirs: {messages:?}"));
        }
        if theirs.is_empty() && !ours.is_empty() != (mark == "+") {
            wrong.push(format!("{name}: the server says nothing; ours: {ours:?}"));
        }
    }
    assert!(count > 50, "{count}");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn one_schema_comes_from_several_files() {
    let project = library("{ books { loans { due } } loans { book { id } } }");
    for path in ["documents/a.graphql", "schema/library.graphql", "schema/loans.graphql"] {
        assert_eq!(problems(&project, path), [""; 0], "{path}");
    }
}

#[test]
fn the_schema_itself_is_checked() {
    let schema = |text: &str| problems(&load(&[("schema.graphql", text)]), "schema.graphql");
    assert_eq!(
        schema("type Query {\n  a: Bok\n}\ntype Book {\n  id: ID!\n}\n"),
        ["2 `Bok`: Unknown type \"Bok\". Did you mean \"Book\"?"]
    );
    let found = schema("type Query { a: A }\ninterface N { id: ID! }\ntype A implements N { x: Int }\n");
    assert!(found.len() == 1 && found[0].starts_with("3 "), "{found:?}");
    let found = schema("type Query { a: Int }\ntype A { x: Int }\ntype A { y: Int }\n");
    assert!(found.len() == 1 && found[0].starts_with("3 `A`"), "{found:?}");
    let found = schema("type Query { a(b: Out): Int }\ntype Out { x: Int }\n");
    assert!(found.len() == 1 && found[0].starts_with("1 "), "{found:?}");
    let found = schema("type Query { a: Int }\nextend type Gone { b: Int }\n");
    assert!(found.len() == 1 && found[0].starts_with("2 `Gone`"), "{found:?}");
    assert_eq!(schema("type Query { a: Int @cost(weight: 1) }\n"), [""; 0]);
}

#[test]
fn a_type_in_two_files_has_the_fields_of_both() {
    let files = [
        (".graphqlrc", "schema: '*.graphqls'\n"),
        ("a.graphqls", "type Query { a: User }\ntype User { id: ID! }\n"),
        ("b.graphqls", "type Query { b: User }\ntype User { id: ID! name: String }\nextend type Mutation { c: Int }\n"),
        ("q.graphql", "query Q { a { id name } b { id } }\nmutation M { c }\n"),
    ];
    let project = load(&files);
    assert_eq!(problems(&project, "q.graphql"), [""; 0]);
    assert_eq!(problems(&project, "b.graphqls"), ["2 `User`: Type \"User\" is also defined in a.graphqls."]);
}

#[test]
fn without_a_configuration_the_schema_is_in_the_folder_that_fits() {
    let files = [
        ("shop/schema.graphql", "type Query { cart: Cart }\ntype Cart { id: ID! }\n"),
        ("shop/q.graphql", "{ cart { id } }\n"),
        ("shop/bad.graphql", "{ card { id } }\n"),
        ("blog/schema.graphql", "type Query { post: Post }\ntype Post { id: ID! }\ntype Cart { of: Post }\n"),
        ("blog/q.graphql", "{ post { id } }\n"),
        ("q.graphql", "{ anything }\n"),
    ];
    let project = load(&files);
    for path in ["shop/q.graphql", "blog/q.graphql", "shop/schema.graphql", "q.graphql"] {
        assert_eq!(problems(&project, path), [""; 0], "{path}");
    }
    assert_eq!(
        problems(&project, "shop/bad.graphql"),
        ["1 `card`: Cannot query field \"card\" on type \"Query\". Did you mean \"cart\"?"]
    );
}

#[test]
fn an_unknown_schema_leaves_what_a_document_says_by_itself() {
    let files = [
        (".graphqlrc", "schema: https://example.com/graphql\n"),
        ("q.graphql", "query A($x: Int) { a(b: $y) { ...F } }\n"),
    ];
    let found = problems(&load(&files), "q.graphql");
    assert_eq!(found.len(), 3, "{found:?}");
    let alone = load(&[("q.graphql", "{ a { b } }\n"), ("broken.graphql", "type A {\n")]);
    assert_eq!(problems(&alone, "q.graphql"), [""; 0]);
}

#[test]
fn an_introspection_result_is_a_schema() {
    let json = r#"{"data": {"__schema": {"queryType": {"name": "Root"}, "types": [
        {"kind": "OBJECT", "name": "Root", "fields": [{"name": "user", "description": "One \"\"\" user",
          "args": [{"name": "id", "type": {"kind": "NON_NULL", "ofType": {"kind": "SCALAR", "name": "ID"}}}],
          "type": {"kind": "LIST", "ofType": {"kind": "OBJECT", "name": "User"}}, "isDeprecated": true, "deprecationReason": "old"}]},
        {"kind": "OBJECT", "name": "User", "fields": [{"name": "role", "args": [], "type": {"kind": "ENUM", "name": "Role"}}]},
        {"kind": "ENUM", "name": "Role", "enumValues": [{"name": "ADMIN"}]}], "directives": []}}}"#;
    let files = [
        ("package.json", r#"{"graphql": {"schema": "schema.json"}}"#),
        ("schema.json", json),
        ("q.graphql", "{ user(id: 1) { role } }\n"),
        ("bad.graphql", "{ user { name } }\n"),
    ];
    let project = load(&files);
    assert_eq!(problems(&project, "q.graphql"), ["1 `user`: The field Root.user is deprecated. old"]);
    assert_eq!(problems(&project, "bad.graphql").len(), 3);
    assert!(project.definitions(Path::new("/p/q.graphql"), 3).is_none());
}

#[test]
fn a_change_is_seen_by_the_other_files() {
    let mut project = library("{ books { pages } }");
    assert_eq!(problems(&project, "documents/a.graphql").len(), 1);
    let more = LIBRARY.replace("\r\n", "\n").replace("  year: Int\n", "  year: Int\n  pages: Int\n");
    project.set(Path::new("/p/schema/library.graphql"), &|_| Some(more.clone()), &copy);
    assert_eq!(problems(&project, "documents/a.graphql"), [""; 0]);
    project.set(Path::new("/p/schema/library.graphql"), &|_| None, &copy);
    assert!(!problems(&project, "documents/a.graphql").is_empty());
}

/// The text without its cursor `¦`, and where that was.
fn marked(text: &str) -> (String, usize) {
    (text.replacen('¦', "", 1), text.find('¦').expect("a cursor"))
}

fn follow(document: &str) -> Vec<String> {
    let (text, at) = marked(document);
    let project = library(&text);
    let found = project.definitions(Path::new("/p/documents/a.graphql"), at).map(|f| f.1).unwrap_or_default();
    let place = |p: Place| {
        let text = &project.file(&p.path).unwrap().text;
        let line = text[..p.span.start].matches('\n').count() + 1;
        format!("{}:{line}:{}", p.path.file_name().unwrap().display(), &text[p.span])
    };
    found.into_iter().map(place).collect()
}

#[test]
fn names_lead_to_the_schema() {
    assert_eq!(follow("{ bo¦oks { id } }"), ["library.graphql:7:books"]);
    assert_eq!(follow("{ books { loans { d¦ue } } }"), ["loans.graphql:6:due"]);
    assert_eq!(follow("{ books(fil¦ter: {}) { id } }"), ["library.graphql:7:filter"]);
    assert_eq!(follow("{ books(filter: { years: { fr¦om: 1 } }) { id } }"), ["library.graphql:55:from"]);
    assert_eq!(follow("{ books(filter: { genre: NO¦VEL }) { id } }"), ["library.graphql:37:NOVEL"]);
    assert_eq!(follow("fragment A on Bo¦ok { id }"), ["library.graphql:17:Book", "loans.graphql:29:Book"]);
    assert_eq!(follow("query A($f: Book¦Filter) { books(filter: $f) { id } }"), ["library.graphql:48:BookFilter"]);
    assert_eq!(follow("{ books { ...Book¦Line } }"), ["shared.graphql:1:BookLine"]);
    assert_eq!(follow("query A($id: ID!) { book(id: $i¦d) { id } }"), ["a.graphql:1:id"]);
    assert_eq!(follow("{ books { id @cach¦ed(seconds: 1) } }"), ["library.graphql:59:cached"]);
    assert_eq!(follow("{ wri¦ters: books { id } }"), [""; 0]);
    // Also while the rest is unfinished.
    assert_eq!(follow("{ books { tit¦le "), ["library.graphql:19:title"]);
}

fn offered(document: &str) -> Vec<String> {
    let (text, at) = marked(document);
    let found = library(&text).complete(Path::new("/p/documents/a.graphql"), &text, at);
    found.into_iter().map(|i| i.label).collect()
}

#[test]
fn completion_follows_the_types() {
    assert_eq!(offered("{ ¦ }"), ["book", "books", "search", "node", "oldest", "loans", "__typename"]);
    assert_eq!(offered("{ books { loans { b¦ } } }"), ["id", "book", "due", "__typename"]);
    assert_eq!(offered("mutation { ¦"), ["lend", "giveBack", "__typename"]);
    assert_eq!(offered("{ writers: ¦")[0], "book");
    assert_eq!(offered("{ books(¦) { id } }"), ["filter", "first", "after"]);
    assert_eq!(offered("{ books(first: 1, ¦) { id } }"), ["filter", "after"]);
    assert_eq!(offered("{ books(filter: { ¦ }) { id } }"), ["genre", "years", "titles"]);
    assert_eq!(offered("{ books(filter: { years: { from: 1 ¦ } }) { id } }"), ["to"]);
    assert_eq!(offered("{ books(filter: { genre: ¦ }) { id } }"), ["NOVEL", "POETRY", "ESSAY", "PULP", "null"]);
    let query = "query A($n: Int, $g: Genre) { books(filter: { genre: ¦ }) { id } }";
    assert_eq!(offered(query)[..3], ["$g", "$n", "NOVEL"]);
    assert_eq!(offered("query A($n: Int, $g: Genre) { books(first: $¦) { id } }"), ["n", "g"]);
    assert_eq!(
        offered("query A($f: ¦) { books { id } }"),
        [
            "BookFilter",
            "Boolean",
            "CoverSize",
            "Date",
            "Float",
            "Genre",
            "ID",
            "Int",
            "LendInput",
            "String",
            "YearRange"
        ]
    );
    assert_eq!(offered("{ search(text: \"\") { ...¦ } }"), ["on", "BookLine"]);
    assert_eq!(offered("{ books { authors { ...¦ } } }"), ["on"]);
    assert_eq!(offered("{ search(text: \"\") { ... on ¦ } }"), ["Author", "Book", "Node", "SearchResult"]);
    assert_eq!(offered("{ books { id @¦ } }"), ["cached", "include", "skip"]);
    assert_eq!(offered("type Shelf implements ¦"), ["Node"]);
    assert_eq!(offered("type Shelf { book: ¦ }").len(), 16);
    assert_eq!(offered("extend type ¦"), ["Author", "Book", "Loan", "Mutation", "Query", "Subscription"]);
    assert_eq!(offered("¦")[..3], ["query", "mutation", "subscription"]);
    assert_eq!(offered("{ books { id } } # ¦"), [""; 0]);
    assert_eq!(offered("{ search(text: \"¦\") { __typename } }"), [""; 0]);
}

#[test]
fn completion_writes_what_a_field_needs() {
    let (text, at) = marked("{ ¦ }");
    let items = library(&text).complete(Path::new("/p/documents/a.graphql"), &text, at);
    let insert = |label: &str| items.iter().find(|i| i.label == label).map(|i| i.insert.as_str()).unwrap();
    assert_eq!(insert("book"), "book(id: $1) {\n  $0\n}");
    assert_eq!(insert("books"), "books {\n  $0\n}");
    assert_eq!(insert("__typename"), "__typename");
    assert!(items.iter().find(|i| i.label == "oldest").unwrap().deprecated);
}

#[test]
fn hover_shows_the_definition_and_its_description() {
    let about = |document: &str| {
        let (text, at) = marked(document);
        library(&text).hover(Path::new("/p/documents/a.graphql"), at).map(|h| h.1).unwrap_or_default()
    };
    assert_eq!(about("{ bo¦ok(id: 1) { id } }"), "```graphql\nQuery.book(id: ID!): Book\n```\n\nFinds one book.");
    assert!(about("{ old¦est { id } }").ends_with("**Deprecated:** Use `books` sorted by year."));
    assert_eq!(about("{ books(fi¦rst: 1) { id } }"), "```graphql\nfirst: Int = 20\n```");
    assert!(about("fragment A on Lo¦an { id }").starts_with("```graphql\ntype Loan implements Node {\n  id: ID!"));
    assert_eq!(about("{ search(text: \"\") { ... on Book { id } } } # Bo¦ok"), "");
}

/// Whatever a document is cut down to, every question about it has an answer.
#[test]
fn unfinished_documents_are_read() {
    let whole = CASES.split("\n### ").nth(1).unwrap().split_once('\n').unwrap().1;
    let mut project = library(whole);
    let path = Path::new("/p/documents/a.graphql");
    for at in (0..=whole.len()).filter(|i| i % 3 == 0) {
        let cut = &whole[..at];
        project.set(path, &|_| Some(cut.to_owned()), &copy);
        project.check(path);
        project.complete(path, cut, at);
        project.hover(path, at);
        project.definitions(path, at);
    }
}

#[test]
fn a_schema_behind_an_address_counts_once_it_is_loaded() {
    let config = "schema:\n  - https://x.test/graphql\n  - more.graphql\n";
    let (more, query) = ("extend type Query { more: Int }\n", "{ film more nope }\n");
    let mut project = load(&[(".graphqlrc", config), ("more.graphql", more), ("q.graphql", query)]);
    assert!(problems(&project, "q.graphql").is_empty());

    let change = |project: &mut Project, text: Option<&str>| {
        let config = config.to_owned();
        let read = |p: &Path| {
            if p == Path::new("/cache/schema.graphql") { text.map(str::to_owned) } else { Some(config.clone()) }
        };
        project.set(Path::new("/p/.graphqlrc"), &read, &copy);
    };
    change(&mut project, Some("type Query { film: String }\n"));
    assert_eq!(problems(&project, "q.graphql").len(), 1);
    assert!(problems(&project, "q.graphql")[0].contains("`nope`"));
    let places = project.definitions(Path::new("/p/q.graphql"), 2).unwrap().1;
    assert_eq!(places[0].path.as_path(), Path::new("/cache/schema.graphql"));

    // Loaded again, with more in it.
    change(&mut project, Some("type Query { film: String nope: ID }\n"));
    assert!(problems(&project, "q.graphql").is_empty());
    change(&mut project, None);
    assert!(problems(&project, "q.graphql").is_empty());
}
