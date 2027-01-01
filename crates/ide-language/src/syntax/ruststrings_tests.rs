use super::*;
use std::sync::LazyLock;

static SYNTAX: LazyLock<Syntax> = LazyLock::new(Syntax::new);

/// The tokens in the strings of a Rust file: `E` an escape, `V` a name, `N` a number.
fn tokens(text: &str) -> Vec<String> {
    let read = |p: crate::ParsedTree<'_>| string_tokens(p.grammar, p.tree.root_node(), text);
    let found = SYNTAX.with_parsed(&LanguageId::new("rust"), text, &|| false, read).unwrap();
    assert!(found.windows(2).all(|w| w[0].0.end <= w[1].0.start), "in order and apart: {found:?}");
    let letter = |kind| match kind {
        SyntaxHighlightKind::Escape => "E",
        SyntaxHighlightKind::Variable => "V",
        SyntaxHighlightKind::Number => "N",
        SyntaxHighlightKind::Attribute => "A",
        _ => "?",
    };
    found.into_iter().map(|(r, kind)| format!("{}{}", letter(kind), &text[r])).collect()
}

fn in_function(code: &str) -> String {
    format!("fn f() {{ {code}; }}")
}

fn examples(text: &str) -> Vec<String> {
    let read = |p: crate::ParsedTree<'_>| rust_doc_code(p.tree.root_node(), text);
    let found = SYNTAX.with_parsed(&LanguageId::new("rust"), text, &|| false, read).unwrap();
    found.iter().map(|lines| lines.iter().map(|r| &text[r.clone()]).collect()).collect()
}

#[test]
fn placeholders_and_escapes_of_formats_stand_out() {
    for (code, expected) in [
        ("println!(\"{}\\n\", a)", &["E{}", "E\\n"][..]),
        ("format!(\"{x} {y:?} {0}\", a)", &["E{", "Vx", "E}", "E{", "Vy", "E:?}", "E{", "N0", "E}"]),
        ("print!(\"{:>width$.2$} {{}}\", a)", &["E{:>", "Vwidth", "E$.", "N2", "E$}", "E{{", "E}}"]),
        ("panic!(r#\"{a} \\n\"#)", &["E{", "Va", "E}"]),
        ("write!(out[\"{}\"], \"{}\", a)", &["E{}"]),
        ("assert_eq!(\"{}\", b, \"{}\", c)", &["E{}"]),
        ("assert!(a(\"{}\"), \"{b}\")", &["E{", "Vb", "E}"]),
        ("tracing::info!(user = \"{}\", \"{a}\")", &["E{", "Va", "E}"]),
        ("dbg!(format!(\"{}\", a))", &["E{}"]),
        ("let a = ['\\n', b'\\x1F', 'a']", &["E\\n", "E\\x1F"]),
        ("println!(\"\\u{1F600} {}\", a)", &["E\\u{1F600}", "E{}"]),
    ] {
        assert_eq!(tokens(&in_function(code)), expected, "{code}");
    }
}

#[test]
fn braces_of_other_strings_are_text() {
    for code in [
        "say(\"{a}\")",
        "json!(\"{a}\")",
        "println!(\"a { b\")",
        "println!(\"{}\")".replace("{}", "é").as_str(),
        "assert!(a == \"{b}\")",
    ] {
        assert_eq!(tokens(&in_function(code)), [""; 0], "{code}");
    }
}

#[test]
fn the_parameters_of_a_route_stand_out() {
    for (code, expected) in [
        ("Router::new().route(\"/a/{id}/{*rest}\", get(h))", &["A{id}", "A{*rest}"][..]),
        ("r.nest(\"/:org\", api).route(\"/b/*rest\", any(h))", &["A:org", "A*rest"]),
        ("r.route(\"/é/{id}.json\", get(h))", &["A{id}"]),
        ("r.route(\"/{{a}}/{}\", get(h))", &[]),
        ("r.find(\"/a/{id}\")", &[]),
        ("r.route(\"a:b {c}\")", &[]),
    ] {
        assert_eq!(tokens(&in_function(code)), expected, "{code}");
    }
}

#[test]
fn an_attribute_is_of_one_colour() {
    let joined = |text: &str| tokens(text).iter().map(|t| t.strip_prefix('A').unwrap()).collect::<Vec<_>>().join("");
    for (text, expected) in [
        ("#[derive(Debug, sqlx::FromRow)]\nstruct A;", "#[derive(,sqlx::)]"),
        ("#![allow(clippy::all)]", "#![allow(clippy::all)]"),
        ("#[serde(default, rename_all = \"a\")]\nstruct A;", "#[serde(default,rename_all=)]"),
        ("#[tokio::main(worker_threads = 2)]\nfn a() {}", "#[tokio::main(worker_threads=)]"),
        ("#[cfg_attr(test, derive(Clone))]\nstruct A;", "#[cfg_attr(test,derive())]"),
        ("#[must_use = \"a\"]\nfn a() {}", "#[must_use=]"),
    ] {
        assert_eq!(joined(text), expected, "{text}");
    }
    assert!(tokens("#[get(\"/a/{id}\")]\nfn a() {}").contains(&"A{id}".to_owned()));
}

#[test]
fn the_sql_of_a_format_keeps_its_tokens_beside_the_placeholders() {
    let found = tokens(&in_function("sqlx::query(&format!(\"SELECT a FROM {table}\"))"));
    assert!(["?SELECT", "?FROM", "E{", "Vtable", "E}"].iter().all(|t| found.iter().any(|f| f == t)), "{found:?}");
}

#[test]
fn documentation_examples_are_rust_code() {
    let text = "//! ```\n//! use a::b;\n//! ```\n\n/// Adds.\n///\n/// ```no_run,edition2021\n/// # fn main() {\n/// let a = 1;\n///\n/// #[test]\n/// # }\n/// ```\n/// Text.\n/// ```text\n/// let b\n/// ```\nfn a() {}\n";
    assert_eq!(examples(text), ["use a::b;\n", " fn main() {\nlet a = 1;\n#[test]\n }\n"]);
    // A fence that is never closed ends with its comment; a string is no comment.
    assert_eq!(examples("/// ```\n/// a\nfn b() {}\n/// c\nfn d() {}\n"), ["a\n"]);
    assert_eq!(examples("const A: &str = \"\n/// ```\n/// a\n\";\n"), [""; 0]);
}
