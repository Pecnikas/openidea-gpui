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

/// The uses of parameters, each marked in `text`: `T` a type's, `C` a constant's.
fn generics(text: &str) -> Vec<String> {
    let read = |p: crate::ParsedTree<'_>| rust_generics(p.tree.root_node(), text);
    let found = SYNTAX.with_parsed(&LanguageId::new("rust"), text, &|| false, read).unwrap();
    let letter = |kind| if kind == Generic::Type { "T" } else { "C" };
    let line = |at: usize| text[..at].matches('\n').count() + 1;
    found.into_iter().map(|(r, kind)| format!("{}{} {}", letter(kind), &text[r.clone()], line(r.start))).collect()
}

#[test]
fn parameters_of_an_item_are_known_where_it_uses_them() {
    let text = "struct A<T: Into<U>, U, const N: usize> { a: [T; N], b: B<U, N> }\n\
                impl<T, const N: usize> A<T, u8, N>\n\
                where T: Iterator<Item = u8> {\n\
                fn f<V>(t: T, v: V) -> T::Item { T::make::<V>(N); vec![T::new(); N] }\n\
                type T2 = T;\n}\n\
                fn g(t: T, v: V) -> [u8; N] { N }\n";
    let expected = "TU 1|TT 1|CN 1|TU 1|CN 1|TT 2|CN 2|TT 3|TT 4|TV 4|TT 4|TT 4|TV 4|CN 4|TT 4|CN 4|TT 5";
    assert_eq!(generics(text).join("|"), expected);
}

#[test]
fn a_name_that_only_looks_like_a_parameter_is_left_alone() {
    for text in [
        // An item of a function does not see its parameters.
        "fn f<T>() { struct S { a: T } fn g(t: T) {} }",
        "fn f<T>() { mod m { type A = super::T; } }",
        // Names of other things: a path's last name, an associated type, a value, a field.
        "fn f<T>(a: other::T, b: impl Make<T = u8>) { let x = T; a.T; m!(a::T, b.T) }",
        "trait M<A> { type T; } struct T; fn f(t: T) {}",
        "macro_rules! m { ($T:ty) => { fn f<T>(t: T) {} } }",
        "#[derive(T)] struct S<T>(u8);",
    ] {
        assert_eq!(generics(text), [""; 0], "{text}");
    }
    // Its own parameter is not the one around it.
    assert_eq!(generics("impl<T> S<T> { fn f<const T: u8>() { T } }"), ["TT 1", "CT 1"]);
}

#[test]
fn the_modules_around_a_place_of_a_rust_file() {
    let text =
        "fn a() {}\nmod b;\nmod c {\n    /// Doc.\n    #[cfg( test )]\n    mod d { fn e() {} }\n    fn f() {}\n}\n";
    let at = |what: &str| {
        let (names, tests) = SYNTAX.rust_modules_at(text, text.find(what).unwrap());
        (names.join("::"), tests)
    };
    assert_eq!(at("a()"), (String::new(), false));
    assert_eq!(at("b;"), (String::new(), false));
    assert_eq!(at("f()"), ("c".to_owned(), false));
    assert_eq!(at("e()"), ("c::d".to_owned(), true));
}
