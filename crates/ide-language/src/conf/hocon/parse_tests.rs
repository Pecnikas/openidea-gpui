use super::*;

fn problems(text: &str) -> Vec<String> {
    let parsed = parse(text);
    parsed.problems.iter().map(|p| format!("{}: {}", p.span.of(text).replace('\n', "⏎"), p.message)).collect()
}

/// `path = value` of every field, objects opened, and `include name`.
fn flat(text: &str) -> Vec<String> {
    fn walk(object: &Object, prefix: &str, text: &str, out: &mut Vec<String>) {
        for member in &object.members {
            match member {
                Member::Include(i) => out.push(format!("{prefix}include {}", i.target)),
                Member::Field(f) => {
                    let names: Vec<&str> = f.key.iter().map(|s| s.name.as_str()).collect();
                    let key = format!("{prefix}{}", names.join("/"));
                    let Some(value) = &f.value else {
                        out.push(format!("{key} ?"));
                        continue;
                    };
                    let mut plain = Vec::new();
                    for part in &value.parts {
                        match part {
                            Part::Object(o) => walk(o, &format!("{key}/"), text, out),
                            Part::Array(a) => plain.push(format!("[{}]", a.items.len())),
                            Part::Text(t) => plain.push(t.value.clone()),
                            Part::Substitution(s) => plain.push(s.span.of(text).to_owned()),
                        }
                    }
                    if !plain.is_empty() {
                        out.push(format!("{key} {} {}", if f.append { "+=" } else { "=" }, plain.join("|")));
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    match parse(text).root {
        Root::Object(object) => walk(&object, "", text, &mut out),
        Root::Array(array) => out.push(format!("[{}]", array.items.len())),
    }
    out
}

#[test]
fn what_the_specification_allows_has_no_problems() {
    for text in [
        "",
        " \n\n",
        "# only a comment",
        "{}",
        "[]",
        "{} // after",
        "\u{feff}a = 1",
        "a : 1, b = 2,",
        "a = 1\nb = 2\r\nc = 3",
        "{ a = 1\n , \n b = 2 , \n }",
        "a { b { c = 1 } }",
        "a\n{ b = 1 }",
        "a\n = \n 1",
        "a # note\n = // note\n 1 # note",
        "a b c = 1",
        "true = 1, 3 = 2, 3.14 = 3, 10x = 4, /api/v1 = 5",
        "a.\"b.c\".d = 1",
        "a.\"\".b = 1",
        "\"\"\"k\"\"\" = 1",
        "a = 10s, b = 512K, c = 1.0.0, d = -.5, e = 1e+3, f = 10.0.0.1, g = -",
        "a = (1), b = /usr/bin, c = a/b//comment",
        "a = one two  three",
        "a = null bar 42 \"q\" true",
        "a = \"x\\n\\u00e9\\\\\"",
        "a = \"\"\"one\n\"two\" \\ three\"\"\"\"\"",
        "a = [1, 2\n3\n\n, 4,\n]",
        "a = [[1, 2] [3], {x = 1} {y = 2}]",
        "a = ${b} [1], b = [0] ${?c} [2]",
        "a = ${b} { c = 1 }",
        "a += 1\na += { b = 1 }",
        "a = 1\na = ${?PORT}",
        "a = ${?LIST[]}, b = ${ x.y }, c = ${\"x.y\" z}, d = ${true}",
        "a = \"x\"${b}\"y\"",
        "include \"a.conf\"",
        "include\n\"a.conf\"\ninclude\"b\"",
        "include required(\"a\"), include file(\"b\"), include classpath( \"c\" )",
        "include required(file(\"a\"))\ninclude required( url(\"http://x/y\") )\ninclude required(classpath(\"a\") )",
        "a { include \"b\" }",
        "a include = 1, \"include\" = 2, include.x = 3, b = include, c = [include]",
    ] {
        assert_eq!(problems(text), [""; 0], "{text}");
    }
}

#[test]
fn problems_name_their_reason_and_place() {
    for (text, expected) in [
        ("a = 1\nb {\n  c = 2\n", "{: `{` is never closed: a `}` is missing"),
        ("a = [1, 2\n", "[: `[` is never closed: a `]` is missing"),
        ("a = 1 }", "}: `}` closes nothing: there is no open `{`"),
        ("a = 1 ]", "]: `]` closes nothing here"),
        ("{} x", "x: Nothing may follow the closing bracket of the whole file"),
        ("a = \"x\nb = 1", "\"x: The string has no closing quote"),
        ("a = \"\"\"x\nb = 1", "\"\"\": The string has no closing `\"\"\"`"),
        ("a = ${b\nc = 1", "${b: The substitution has no closing `}`"),
        ("a = ${}", "${}: The substitution names no key"),
        ("a = ${?}", "${?}: The substitution names no key"),
        ("a = ${ ?b}", "?: `${?` must be written together, without a space"),
        ("a = ${b..c}", ".: The path has an empty part: a path has no `.` at its ends and no two in a row"),
        ("a = $b", "$: `$` must be inside quotes, or start a substitution: `${path}`"),
        ("a = b*", "*: `*` must be inside quotes"),
        ("a = \"\\d\"", "\\d: Unknown escape `\\d`; write `\\\\` for a backslash"),
        ("a = \"\\u12\"", "\\u: `\\u` takes four hex digits"),
        ("a = 1,, b = 2", ",: Two commas in a row"),
        (", a = 1", ",: The object starts with a comma"),
        ("a = [,1]", ",: The list starts with a comma"),
        ("a = [1,,2]", ",: Two commas in a row"),
        ("a = 1 b = 2", "b: A comma or a new line is missing before `b`"),
        ("{ a = {} b = 2 }", "b: A comma or a new line is missing before `b`"),
        ("include \"x\" a = 1", "a: A comma or a new line is missing before `a`"),
        ("a =\nb = 2", "a =: `a` has no value"),
        ("a = , b = 1", "a =: `a` has no value"),
        ("{ a = }", "a =: `a` has no value"),
        ("a\nb = 1", "a: `a` has no value"),
        ("a == 1", "=: `=` after a separator; HOCON sets a value with one `=`"),
        ("= 1", "=: A key is missing before `=`"),
        ("${a} = 1", "${a}: A substitution cannot be a key"),
        ("a.${b} = 1", "${b}: A key cannot hold a substitution"),
        ("a..b = 1", ".: The key has an empty part: a path has no `.` at its ends and no two in a row"),
        (".a = 1", ".: The key has an empty part: a path has no `.` at its ends and no two in a row"),
        ("a. = 1", ".: The key has an empty part: a path has no `.` at its ends and no two in a row"),
        ("a = [1] x", "x: A string cannot be joined with a list"),
        ("a = x { b = 1 }", "{: An object cannot be joined with a string"),
        ("a = [b = 1]", "=: A list holds values, not keys; put the fields inside `{ }`"),
        ("url = http://localhost:80", ":: `:` must be inside quotes in a value"),
        ("a = b=c", "=: `=` must be inside quotes in a value"),
        (
            "include x",
            "include x: `include` takes a quoted name: `include \"file.conf\"`, `include required(file(\"…\"))`; a key named include must be quoted",
        ),
        ("include required(\"x\"\na = 1", "include required(\"x\": The include has no closing `)`"),
    ] {
        assert_eq!(problems(text), [expected], "{text}");
    }
    assert!(!problems("include = 1").is_empty());
    assert!(!problems("include file(x)").is_empty());
    assert!(!problems("include fiel(\"x\")").is_empty());
}

#[test]
fn an_unclosed_brace_is_found_by_the_indentation() {
    let text = "app {\n  db {\n    url = x\n  http {\n    port = 1\n  }\n}\nlog = 1\n";
    let parsed = parse(text);
    assert_eq!(parsed.problems.len(), 1);
    assert_eq!(parsed.problems[0].span.start, text.find("db {").unwrap() + 3);
}

#[test]
fn reading_goes_on_after_a_problem() {
    assert_eq!(flat("a =\nb = 2\nc = 3"), ["a ?", "b = 2", "c = 3"]);
    assert_eq!(flat("a = 1 b = 2\nc = 3"), ["a = 1", "b = 2", "c = 3"]);
    assert_eq!(flat("a { b = \"x\n c = 1 }\nd = 2"), ["a/b = x", "a/c = 1", "d = 2"]);
    assert_eq!(flat("a { ! = 1, b = 2 }\nc = ${d\ne = 1"), ["a/! = 1", "a/b = 2", "c = ${d", "e = 1"]);
    assert_eq!(flat("a = [1, { b = 2 ]\nc = 3").len(), 1);
}

#[test]
fn paths_split_at_dots_outside_quotes() {
    assert_eq!(flat("a.b.\"c.d\"e = 1"), ["a/b/c.de = 1"]);
    assert_eq!(flat("a b . c = 1"), ["a b / c = 1"]);
    assert_eq!(flat("10.0foo = 1"), ["10/0foo = 1"]);
    let text = "a = ${?x.\"y.z\"}, b = ${?HOSTS[]}";
    let Root::Object(root) = parse(text).root else { panic!("an object") };
    let subs: Vec<_> = root
        .members
        .iter()
        .filter_map(|m| match m {
            Member::Field(f) => match &f.value.as_ref()?.parts[0] {
                Part::Substitution(s) => Some((
                    s.path.iter().map(|s| (s.name.as_str(), s.span.of(text))).collect::<Vec<_>>(),
                    s.optional,
                    s.list,
                )),
                _ => None,
            },
            Member::Include(_) => None,
        })
        .collect();
    assert_eq!(subs, [(vec![("x", "x"), ("y.z", "\"y.z\"")], true, false), (vec![("HOSTS", "HOSTS")], true, true)]);
    assert_eq!(parse_path("a.\"b.c\".d"), Some(vec!["a".into(), "b.c".into(), "d".into()]));
    assert_eq!(parse_path("a..d"), None);
    assert_eq!(render_path(&["a", "b.c", "d-e"]), "a.\"b.c\".d-e");
}

#[test]
fn strings_lose_their_quotes_and_escapes() {
    assert_eq!(flat(r#"a = "x\"\u0041\n""#), ["a = x\"A\n"]);
    assert_eq!(flat(r#"a = "\ud83d\ude00""#), ["a = 😀"]);
    assert_eq!(flat("a = \"\"\"x\\n\"\"\"\""), ["a = x\\n\""]);
    assert_eq!(flat("a = \"\""), ["a = "]);
}

#[test]
fn includes_keep_their_kind() {
    let text = "include required(classpath(\"a.conf\"))";
    let Root::Object(root) = parse(text).root else { panic!("an object") };
    let [Member::Include(include)] = root.members.as_slice() else { panic!("one include") };
    assert_eq!((include.kind, include.required), (IncludeKind::Classpath, true));
    assert_eq!((include.target.as_str(), include.target_span.of(text)), ("a.conf", "a.conf"));
    assert_eq!(include.span.of(text), text);
}

/// Any prefix of a file is read without a panic, and the ranges stay inside of it.
#[test]
fn every_prefix_and_deep_nesting_are_read() {
    let text = "\u{feff}a { b = [\"é\\u00e9\", ${?x.\"й\"}, \"\"\"q\"\"\"\"] }\ninclude required(file(\"ж\")) # c\nk += 1e+5x\n\\é";
    for end in (0..=text.len()).filter(|i| text.is_char_boundary(*i)) {
        for start in [0, end / 2].into_iter().filter(|i| text.is_char_boundary(*i)) {
            let part = &text[start..end];
            for p in parse(part).problems {
                assert!(part.get(p.span.start..p.span.end).is_some(), "{part}: {p:?}");
            }
            let mut at = 0;
            for (range, _) in paints(part) {
                assert!(range.start >= at && range.end > range.start && part.get(range.clone()).is_some(), "{part}");
                at = range.end;
            }
            outline(part);
            folding(part);
        }
    }
    for open in ["a{", "[", "a=["] {
        let deep = open.repeat(100_000);
        assert!(!parse(&deep).problems.is_empty());
        outline(&deep);
    }
}

#[test]
fn colours_tell_keys_from_values() {
    let text = "# c\na.b = 10s, d = ${?x}\ninclude file(\"f\")\ne = [true, \"x\\n\"]";
    let paints = paints(text);
    let painted: Vec<_> = paints.iter().map(|(r, n)| (&text[r.clone()], *n)).collect();
    assert_eq!(
        painted,
        [
            ("# c", "comment"),
            ("a.b", "property"),
            ("=", "operator"),
            ("10", "number"),
            ("s", "string"),
            (",", "punctuation.delimiter"),
            ("d", "property"),
            ("=", "operator"),
            ("${?", "punctuation.special"),
            ("x", "variable"),
            ("}", "punctuation.special"),
            ("include", "keyword"),
            ("file(", "keyword"),
            ("\"f\"", "string"),
            (")", "keyword"),
            ("e", "property"),
            ("=", "operator"),
            ("[", "punctuation.bracket"),
            ("true", "constant"),
            (",", "punctuation.delimiter"),
            ("\"x", "string"),
            ("\\n", "string.escape"),
            ("\"", "string"),
            ("]", "punctuation.bracket"),
        ]
    );
}

#[test]
fn structure_nests_objects_and_hides_secrets() {
    let text =
        "app.db {\n  url = \"x\"\n  password = \"hunter2\"\n  pools = [{ size = 1 }, 3]\n}\ninclude \"b.conf\"\n";
    let items = outline(text);
    assert_eq!(items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["app.db", "b.conf"]);
    let db: Vec<_> = items[0].children.iter().map(|i| (i.name.as_str(), i.detail.as_deref())).collect();
    assert_eq!(db, [("url", Some("\"x\"")), ("password", None), ("pools", None)]);
    assert_eq!(items[0].children[2].children[0].name, "[0]");
    assert_eq!((items[0].range.start.line, items[0].range.end.line), (0, 4));
}

#[test]
fn blocks_strings_and_comments_fold() {
    let text = "# a\n# b\nx {\n  y = [\n    1\n  ]\n  z = \"\"\"\n  \"\"\"\n}\nq { r = 1 }\n";
    let folds: Vec<_> = folding(text).iter().map(|f| (f.start_line, f.end_line)).collect();
    assert_eq!(folds, [(0, 1), (2, 8), (3, 5), (6, 7)]);
}
