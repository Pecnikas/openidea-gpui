//! Checks, completion and hover on small documents. `|` stands for the caret.

use ide_formats::schema::Schema;
use ide_formats::value::{Data, Node};
use ide_formats::{Context, File, Format, Item, Pick, Problem, Severity, Span, format};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

fn file(format: Format, text: &str) -> File<'_> {
    let name = match format {
        Format::Dockerfile => "Dockerfile",
        Format::Makefile => "Makefile",
        Format::Dotenv => ".env",
        Format::Ini => "setup.cfg",
        Format::Properties => "gradle.properties",
        Format::Proto => "a.proto",
        Format::Xml => "a.xml",
        _ => "app",
    };
    File { format, path: Path::new(name), text }
}

fn check(format: Format, text: &str, schema: Pick<'_>) -> Vec<Problem> {
    ide_formats::check(file(format, text), &Context { schema, ..Context::NONE })
}

fn complete(format: Format, text: &str, offset: usize, schema: Pick<'_>, indent: &str) -> Vec<Item> {
    ide_formats::complete(file(format, text), offset, &Context { schema, indent, ..Context::NONE })
}

fn hover(format: Format, text: &str, offset: usize, schema: Pick<'_>) -> Option<(Span, String)> {
    ide_formats::hover(file(format, text), offset, &Context { schema, ..Context::NONE })
}

fn problems(kind: Format, text: &str) -> Vec<(String, String)> {
    check(kind, text, &|_| None).into_iter().map(|p| (text[p.span].to_owned(), p.message)).collect()
}

fn messages(kind: Format, text: &str) -> Vec<String> {
    problems(kind, text).into_iter().map(|p| p.1).collect()
}

fn schema(value: Value) -> Arc<Schema> {
    let value = Arc::new(value);
    Schema::load("https://example.com/schema.json", &mut |url| {
        (url == "https://example.com/schema.json").then(|| value.clone())
    })
    .unwrap()
    .into()
}

fn app() -> Arc<Schema> {
    schema(json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "type": "object",
        "required": ["name"],
        "additionalProperties": false,
        "definitions": {
            "level": { "enum": ["debug", "info"], "description": "How much is logged", "enumDescriptions": ["Everything", "The usual"] }
        },
        "properties": {
            "name": { "type": "string", "description": "The name of the app" },
            "port": { "type": "integer", "default": 8080, "minimum": 1 },
            "secure": { "type": "boolean" },
            "log": { "type": "object", "properties": { "level": { "$ref": "#/definitions/level" }, "file": { "type": "string" } } },
            "tags": { "type": "array", "items": { "enum": ["a", "b"] } },
            "steps": { "type": "array", "items": { "oneOf": [
                { "type": "object", "required": ["kind"], "properties": { "kind": { "const": "run" }, "command": { "type": "string" } }, "additionalProperties": false },
                { "type": "object", "required": ["kind"], "properties": { "kind": { "const": "copy" }, "from": { "type": "string" }, "to": { "type": "string" } }, "additionalProperties": false }
            ] } }
        }
    }))
}

fn at(text: &str) -> (String, usize) {
    let offset = text.find('|').expect("caret");
    (text.replacen('|', "", 1), offset)
}

fn labels(kind: Format, text: &str) -> Vec<String> {
    let (text, offset) = at(text);
    complete(kind, &text, offset, &|_| Some(app()), "  ").into_iter().map(|i| i.label).collect()
}

/// Keys that are equally fitting come in the order of the schema, or by name when nothing else in the build makes
/// serde_json keep that order.
fn sorted(mut labels: Vec<String>) -> Vec<String> {
    labels.sort();
    labels
}

/// The document after `label` is accepted, tab stops left as they are.
fn accept(kind: Format, text: &str, label: &str) -> String {
    let (text, offset) = at(text);
    let item = complete(kind, &text, offset, &|_| Some(app()), "  ").into_iter().find(|i| i.label == label);
    let item = item.unwrap_or_else(|| panic!("no {label}"));
    format!("{}{}{}", &text[..item.replace.start], item.insert, &text[item.replace.end..])
}

#[test]
fn json_goes_on_after_a_mistake() {
    let found = problems(Format::Json, "{\n  \"a\": 1\n  \"b\": tru,\n  \"c\": [1, 2,],\n  'd': 01\n}\n");
    let words: Vec<_> = found.iter().map(|(at, m)| (at.as_str(), m.as_str())).collect();
    assert_eq!(words[0], ("1", "Expected comma."));
    assert!(words[1].1.starts_with("Unexpected `tru`"), "{words:?}");
    assert_eq!(words[2], (",", "Trailing comma."));
    assert_eq!(words[3], ("'d'", "Property names take double quotes in JSON."));
    assert_eq!(words[4], ("01", "Invalid number."));
    assert_eq!(words.len(), 5);
}

#[test]
fn json_says_what_is_missing() {
    assert_eq!(messages(Format::Json, "{\"a\": 1, \"a\": 2}"), ["Duplicate key \"a\"."]);
    assert_eq!(messages(Format::Json, "{\"a\": }"), ["Value expected."]);
    assert_eq!(messages(Format::Json, "{\"a\" 1}"), ["Colon expected."]);
    assert_eq!(messages(Format::Json, "{\"a\": [1, 2}"), ["Expected `]` before `}`."]);
    assert_eq!(messages(Format::Json, "{\"a\": {\"b\": 1}"), ["Unclosed `{`: `}` expected."]);
    assert_eq!(messages(Format::Json, "[1] 2"), ["End of file expected."]);
    assert_eq!(messages(Format::Json, "\"a\\x\""), ["Invalid escape `\\x`."]);
    assert_eq!(messages(Format::Json, "// c\n{}"), ["Comments are not permitted in JSON."]);
    assert_eq!(messages(Format::Jsonc, "// c\n{\"a\": [1,],}"), Vec::<String>::new());
    assert_eq!(messages(Format::Json, "  \n"), Vec::<String>::new());
    assert_eq!(messages(Format::Json, "{\"ключ\": \"\\ud83d\\ude00 é\", \"n\": -1.5e3}"), Vec::<String>::new());
}

#[test]
fn deep_and_random_text_neither_overflows_nor_hangs() {
    let deep = "[".repeat(100_000);
    assert!(!messages(Format::Json, &deep).is_empty());
    let _ = messages(Format::Yaml, &deep);
    let _ = messages(Format::Toml, &format!("a = {deep}"));
    let pieces = [
        "{",
        "}",
        "[",
        "]",
        "\"",
        "'",
        ":",
        ",",
        "\n",
        "  ",
        "- ",
        "a",
        "é",
        "#",
        "=",
        ".",
        "\\",
        "&a ",
        "*a",
        "<<",
        "\t",
        "//",
        "/*",
        "|",
        "FROM ",
        "COPY --from=",
        "<<E",
        "$(",
        "ifeq",
        "endif",
        "define",
        "\\\n",
        "\r\n",
        "message ",
        "enum E {",
        "<a>",
        "</a>",
        "<a b=",
        "<!--",
        "-->",
        "&",
        ";",
        "<!DOCTYPE a [",
        "<?",
        " = 1;",
        "import ",
    ];
    // A few texts on every run; `mise run fuzz` looks for more.
    let mut seed = 7u64;
    for _ in 0..300 {
        let mut text = String::new();
        for _ in 0..24 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            text.push_str(pieces[(seed >> 33) as usize % pieces.len()]);
        }
        for kind in [
            Format::Json,
            Format::Jsonc,
            Format::Yaml,
            Format::Toml,
            Format::Dockerfile,
            Format::Dockerignore,
            Format::Ignore,
            Format::CodeOwners,
            Format::Makefile,
            Format::Dotenv,
            Format::Ini,
            Format::Properties,
            Format::Proto,
            Format::Xml,
        ] {
            for p in check(kind, &text, &|_| None) {
                assert!(text.get(p.span.clone()).is_some(), "{kind:?} {text:?} {p:?}");
            }
            let schema = app();
            for (offset, _) in text.char_indices().step_by(5) {
                for i in complete(kind, &text, offset, &|_| Some(schema.clone()), "  ") {
                    assert!(text.get(i.replace.clone()).is_some(), "{kind:?} {text:?} {i:?}");
                }
                let _ = hover(kind, &text, offset, &|_| Some(schema.clone()));
            }
            let _ = format(kind, &text, "  ", None);
            let _ = ide_formats::outline(kind, &text);
            for names in ide_formats::names(file(kind, &text)) {
                assert!(names.places().into_iter().all(|s| text.get(s).is_some()), "{kind:?} {text:?} {names:?}");
            }
        }
    }
}

#[test]
fn xml_completes_after_any_character() {
    let text = "<a>\n<b x=\"1\"/>\n<b “";
    let _ = complete(Format::Xml, text, text.len(), &|_| None, "  ");
}

#[test]
fn protobuf_nested_too_deep_is_not_read() {
    let nested = |n: usize| format!("syntax = \"proto3\";\n{}{}", "message A {\n".repeat(n), "}\n".repeat(n));
    assert_eq!(messages(Format::Proto, &nested(20)), Vec::<String>::new());
    let deep = nested(20_000);
    assert_eq!(messages(Format::Proto, &deep), ["The document is nested too deeply to be checked."]);
    assert!(hover(Format::Proto, &deep, 30, &|_| None).is_none());
}

#[test]
fn an_rpc_is_checked_while_it_is_written() {
    let text = "syntax = \"proto3\";\nmessage M {}\nservice S {\n  rpc Get(M) returns (M);\n}\n";
    let at = text.find("rpc").unwrap();
    for end in (at..text.len()).filter(|end| text.is_char_boundary(*end)) {
        assert!(!messages(Format::Proto, &text[..end]).is_empty() || text[end..].trim().is_empty(), "{end}");
    }
}

#[test]
fn only_the_blanks_of_java_end_a_properties_key() {
    for blank in ['\u{85}', '\u{a0}', '\u{3000}'] {
        assert_eq!(messages(Format::Properties, &format!("a{blank}b=1\na{blank}c=2\n")), Vec::<String>::new());
    }
    assert_eq!(problems(Format::Properties, "a 1\na\t2\n").len(), 1);
}

#[test]
fn toml_reports_every_mistake() {
    let text = "[a]\nx = 1\nx = 2\ny = \n[a]\nz = tru\n";
    let found = problems(Format::Toml, text);
    assert!(found.iter().any(|(at, m)| at == "x" && m.starts_with("Duplicate key")), "{found:?}");
    assert!(found.iter().any(|(at, _)| at == "="), "{found:?}");
    assert!(found.iter().any(|(at, m)| at.contains('a') && m.starts_with("Duplicate key")), "{found:?}");
    assert!(found.iter().any(|(at, _)| at == "tru"), "{found:?}");
}

#[test]
fn yaml_finds_what_the_grammar_does_not() {
    assert_eq!(messages(Format::Yaml, "a: 1\nb: 2\na: 3\n"), ["Duplicate key \"a\"."]);
    assert_eq!(messages(Format::Yaml, "a: *nope\n"), ["Unknown anchor: no `&name` before this alias."]);
    assert_eq!(messages(Format::Yaml, "base: &b\n  x: 1\nc:\n  <<: *b\n  y: 2\n"), Vec::<String>::new());
    // Each document is checked, also after a broken one.
    let found = messages(Format::Yaml, "a: [1, 2\n---\nb: 1\nb: 2\n");
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[1], "Duplicate key \"b\".");
}

#[test]
fn a_bracket_may_stand_under_its_key() {
    let text = "a:\n  b: [\n    'x # y', # é\n    {d: 2}\n  ]\n  c: 1\n  c: 2\n";
    let found = check(Format::Yaml, text, &|_| None);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!((found[0].span.start, found[0].message.as_str()), (text.rfind('c').unwrap(), "Duplicate key \"c\"."));
}

#[test]
fn yaml_anchors_have_names() {
    let text = "a: &base\n  é: 1\nb: *base\nc: [*base, &x 1]\n---\nd: &base 2\n";
    let names = ide_formats::names(file(Format::Yaml, text));
    let shown: Vec<_> = names.iter().map(|n| (n.name.as_str(), n.places().len())).collect();
    assert_eq!(shown, [("base", 3), ("x", 1), ("base", 1)]);
}

#[test]
fn a_few_lines_of_aliases_do_not_fill_the_memory() {
    let mut text = "a0: &a0 [x, x, x, x, x, x, x, x, x]\n".to_owned();
    for i in 1..12 {
        text.push_str(&format!("a{i}: &a{i} [{}]\n", vec![format!("*a{}", i - 1); 9].join(", ")));
    }
    assert_eq!(messages(Format::Yaml, &text), ["Unused anchor."]);
}

/// The bytes of the strings and keys of a document.
fn yaml_bytes(node: &Node) -> usize {
    match &node.data {
        Data::String(text) => text.len(),
        Data::Array(items) => items.iter().map(yaml_bytes).sum(),
        Data::Object(entries) => entries.iter().map(|e| e.key.len() + yaml_bytes(&e.value)).sum(),
        _ => 0,
    }
}

#[test]
fn a_long_value_with_many_aliases_does_not_fill_the_memory() {
    const MOST: usize = 5 << 20;
    let long = "x".repeat(16 << 10);
    let aliases = vec!["*a"; 1024].join(", ");
    let documents = |text: &str| ide_formats::yaml::parse(text).0;
    for anchored in [long.clone(), format!("{{? {long} : 1}}"), format!("[[{long}]]")] {
        let text = format!("- &a {anchored}\n- [{aliases}]\n");
        let found = documents(&text);
        let Data::Array(items) = &found[0].data else { panic!("{:?}", found[0].data) };
        let Data::Array(copies) = &items[1].data else { panic!("{:?}", items[1].data) };
        assert_eq!(copies.len(), 1024);
        // The first ones are whole.
        assert_eq!(yaml_bytes(&copies[0]), yaml_bytes(&items[0]));
        assert!(yaml_bytes(&found[0]) < MOST, "{}", yaml_bytes(&found[0]));
        // The documents of a file share the limit, also those after a mistake.
        for text in [format!("---\n{text}").repeat(4), format!("---\n{text}---\na: ]\n").repeat(4)] {
            assert!(documents(&text).iter().map(yaml_bytes).sum::<usize>() < MOST);
        }
    }
    // Each of these is in all before it, and would be kept with its own copy of the value.
    let open: String = (0..100).map(|i| format!("&a{i} [")).collect();
    let text = format!("- {open}&a {}{}\n- *a\n- *a0\n", long.repeat(8), "]".repeat(100));
    let Data::Array(items) = documents(&text).remove(0).data else { panic!() };
    assert!(matches!(items[1].data, Data::String(_)));
    assert!(matches!(items[2].data, Data::Missing));
}

#[test]
fn a_schema_reports_in_the_words_the_quick_fix_reads() {
    let found = |kind, text: &str| -> Vec<(String, String)> {
        check(kind, text, &|_| Some(app())).into_iter().map(|p| (text[p.span].to_owned(), p.message)).collect()
    };
    let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
    assert_eq!(found(Format::Json, "{}"), [pair("{", "Missing property \"name\".")]);
    assert_eq!(
        found(Format::Json, "{\"name\": 1, \"nmae\": 2, \"port\": 0}"),
        [
            pair("1", "Incorrect type. Expected \"string\"."),
            pair("\"nmae\"", "Property nmae is not allowed."),
            pair("0", "Value is below the minimum of 1.")
        ]
    );
    assert_eq!(
        found(Format::Yaml, "name: x\nlog:\n  level: loud\nsteps:\n  - kind: copy\n    form: y\n"),
        [
            pair("loud", "Value is not accepted. Valid values: \"debug\", \"info\"."),
            pair("form", "Property form is not allowed.")
        ]
    );
    assert_eq!(
        found(Format::Toml, "name = \"x\"\nport = \"y\"\n"),
        [pair("\"y\"", "Incorrect type. Expected \"integer\".")]
    );
    let severity = |kind, text| check(kind, text, &|_| Some(app()))[0].severity;
    assert_eq!(severity(Format::Json, "{}"), Severity::Warning);
    assert_eq!(severity(Format::Yaml, "port: 1\n"), Severity::Error);
    assert_eq!(found(Format::Yaml, "# only a comment\n"), []);
}

#[test]
fn json_completes_names_and_values() {
    let all = labels(Format::Json, "{|}");
    assert_eq!(all[0], "name", "the required one first");
    assert_eq!(sorted(all), ["log", "name", "port", "secure", "steps", "tags"]);
    assert!(labels(Format::Json, "{\"name\": \"x\", \"po|\": 1}").contains(&"port".to_owned()));
    assert!(!labels(Format::Json, "{\"name\": \"x\", |}").contains(&"name".to_owned()));
    assert_eq!(labels(Format::Json, "{\"log\": {\"level\": |}}"), ["debug", "info"]);
    assert_eq!(labels(Format::Json, "{\"log\": {\"level\": \"d|\"}}"), ["debug", "info"]);
    assert_eq!(labels(Format::Json, "{\"secure\": |}"), ["true", "false"]);
    assert_eq!(labels(Format::Json, "{\"tags\": [\"a\", |]}"), ["a", "b"]);
    assert_eq!(labels(Format::Json, "{\"steps\": [{\"kind\": \"copy\", |}]}"), ["from", "to"]);
    assert_eq!(labels(Format::Json, "{\"steps\": [{\"kind\": |}]}"), ["run", "copy"]);
    assert_eq!(labels(Format::Json, "{\"name\": \"x\" |}"), Vec::<String>::new());
    assert_eq!(labels(Format::Jsonc, "{ // na|\n}"), Vec::<String>::new());
    assert_eq!(accept(Format::Json, "{ | \"port\": 1}", "name"), "{ \"name\": \"$1\", \"port\": 1}");
    assert_eq!(accept(Format::Json, "{\"na|\"}", "name"), "{\"name\": \"$1\"}");
    assert_eq!(accept(Format::Json, "{\"log\": {\"level\": de|}}", "debug"), "{\"log\": {\"level\": \"debug\"}}");
}

#[test]
fn toml_completes_keys_tables_and_values() {
    let all = labels(Format::Toml, "|");
    assert_eq!(all[0], "name", "the required one first");
    assert_eq!(sorted(all), ["log", "name", "port", "secure", "steps", "tags"]);
    assert_eq!(accept(Format::Toml, "po|", "port"), "port = ${1:8080}");
    assert_eq!(accept(Format::Toml, "po| = 1", "port"), "port = 1");
    assert_eq!(labels(Format::Toml, "[|"), ["log"]);
    assert_eq!(sorted(labels(Format::Toml, "[[|")), ["steps", "tags"]);
    assert_eq!(accept(Format::Toml, "[l|]", "log"), "[log]");
    assert_eq!(labels(Format::Toml, "[log]\nfile = \"x\"\n|"), ["level"]);
    assert_eq!(sorted(labels(Format::Toml, "log.|")), ["file", "level"]);
    assert_eq!(labels(Format::Toml, "[log]\nlevel = |"), ["debug", "info"]);
    assert_eq!(labels(Format::Toml, "[log]\nlevel = \"d|\""), ["debug", "info"]);
    assert_eq!(sorted(labels(Format::Toml, "log = { | }")), ["file", "level"]);
    assert_eq!(labels(Format::Toml, "log = { level = | }"), ["debug", "info"]);
    assert_eq!(labels(Format::Toml, "tags = [\"a\", |]"), ["a", "b"]);
    assert_eq!(labels(Format::Toml, "[[steps]]\nkind = \"run\"\n\n[[steps]]\nkind = \"copy\"\n|"), ["from", "to"]);
    for nothing in ["name = \"x\" |", "# na|", "[log] |", "[log]|\n", "name = \"x\"|"] {
        assert_eq!(labels(Format::Toml, nothing), Vec::<String>::new(), "{nothing}");
    }
}

#[test]
fn yaml_completes_keys_and_values() {
    let all = labels(Format::Yaml, "|");
    assert_eq!(all[0], "name", "the required one first");
    assert_eq!(sorted(all), ["log", "name", "port", "secure", "steps", "tags"]);
    assert_eq!(sorted(labels(Format::Yaml, "name: x\npo|\n")), ["log", "port", "secure", "steps", "tags"]);
    assert_eq!(accept(Format::Yaml, "name: x\npo|", "port"), "name: x\nport: ${1:8080}");
    assert_eq!(accept(Format::Yaml, "lo|\nname: x\n", "log"), "log:\n  $1\nname: x\n");
    assert_eq!(accept(Format::Yaml, "ta|", "tags"), "tags:\n  - $1");
    assert_eq!(sorted(labels(Format::Yaml, "log:\n  |")), ["file", "level"]);
    assert_eq!(labels(Format::Yaml, "log:\n  file: x\n  |\nname: y\n"), ["level"]);
    assert_eq!(labels(Format::Yaml, "log:\n  level: |"), ["debug", "info"]);
    assert_eq!(labels(Format::Yaml, "log:\n  level: de|\nname: x\n"), ["debug", "info"]);
    assert_eq!(accept(Format::Yaml, "log:\n  level: de| # why\n", "debug"), "log:\n  level: debug # why\n");
    assert_eq!(labels(Format::Yaml, "tags:\n  - |"), ["a", "b"]);
    assert_eq!(labels(Format::Yaml, "tags: [a, |]"), ["a", "b"]);
    assert_eq!(labels(Format::Yaml, "steps:\n  - kind: run\n  - kind: copy\n    |"), ["from", "to"]);
    assert_eq!(labels(Format::Yaml, "steps:\n  - |"), ["kind", "command", "from", "to"]);
    assert_eq!(sorted(labels(Format::Yaml, "log: {|}")), ["file", "level"]);
    assert_eq!(labels(Format::Yaml, "# na|"), Vec::<String>::new());
    // Broken further down: what is above the caret is enough.
    assert_eq!(sorted(labels(Format::Yaml, "log:\n  |\nx: [1\ny: 2\n")), ["file", "level"]);
}

#[test]
fn hover_tells_what_the_schema_says() {
    let text = |kind, marked: &str| {
        let (text, offset) = at(marked);
        hover(kind, &text, offset, &|_| Some(app())).map(|(span, about)| (text[span].to_owned(), about))
    };
    let (at_name, about) = text(Format::Json, "{\"na|me\": \"x\"}").unwrap();
    assert_eq!(
        (at_name.as_str(), about.as_str()),
        ("\"name\"", "The name of the app\n\nType: `string`\n\nSource: [schema.json](https://example.com/schema.json)")
    );
    assert!(text(Format::Toml, "po|rt = 1").unwrap().1.contains("Default: `8080`"));
    assert!(text(Format::Yaml, "log:\n  level: de|bug\n").unwrap().1.contains("`\"debug\"`: Everything"));
    assert_eq!(text(Format::Yaml, "un|known: 1\n"), None);
}

#[test]
fn references_reach_other_schemas_and_a_missing_one_accepts_everything() {
    let files = [
        (
            "https://example.com/main.json",
            json!({ "properties": {
            "a": { "$ref": "part.json#/definitions/a" },
            "b": { "$ref": "gone.json#/definitions/b" },
            "c": { "$ref": "#named" },
            "d": { "$ref": "https://example.com/embedded" }
        }, "definitions": {
            "c": { "$anchor": "named", "type": "boolean" },
            "e": { "$id": "https://example.com/embedded", "enum": ["one", "two"] }
        }, "$schema": "https://json-schema.org/draft/2020-12/schema" }),
        ),
        ("https://example.com/part.json", json!({ "definitions": { "a": { "enum": ["x", "y"] } } })),
    ];
    let mut asked = Vec::new();
    let schema = Schema::load("https://example.com/main.json", &mut |url| {
        asked.push(url.to_owned());
        files.iter().find(|(u, _)| *u == url).map(|(_, v)| Arc::new(v.clone()))
    })
    .map(Arc::new)
    .unwrap();
    assert_eq!(schema.problem, None);
    asked.sort();
    assert_eq!(
        asked,
        ["https://example.com/gone.json", "https://example.com/main.json", "https://example.com/part.json"]
    );
    let text = "a: z\nb: 1\nc: 1\nd: three\n";
    let at: Vec<_> =
        check(Format::Yaml, text, &|_| Some(schema.clone())).into_iter().map(|p| text[p.span].to_owned()).collect();
    assert_eq!(at, ["z", "1", "three"]);
    let labels = |marked: &str| {
        let (text, offset) = self::at(marked);
        complete(Format::Yaml, &text, offset, &|_| Some(schema.clone()), "  ")
            .into_iter()
            .map(|i| i.label)
            .collect::<Vec<_>>()
    };
    assert_eq!(labels("a: |"), ["x", "y"]);
    assert_eq!(labels("c: |"), ["true", "false"]);
    assert_eq!(labels("d: |"), ["one", "two"]);
}

#[test]
fn formats_json_and_toml() {
    let json = |text: &str| format(Format::Jsonc, text, "  ", None).unwrap();
    assert_eq!(
        json("{\"a\":1,\"b\":[1,2],\"c\":{},\"d\":[ ]}\n"),
        "{\n  \"a\": 1,\n  \"b\": [\n    1,\n    2\n  ],\n  \"c\": {},\n  \"d\": []\n}\n"
    );
    let commented = "{\n  // about a\n  \"a\": 1, // one\n  /* b */\n  \"b\": 2\n}\n";
    assert_eq!(json(commented), commented);
    assert_eq!(json(&json(commented)), commented);
    assert_eq!(format(Format::Json, "{\"a\": }", "  ", None), None);
    let toml = format(Format::Toml, "a=1\n[b]\nc =  [1,2]\n", "  ", None).unwrap();
    assert_eq!(toml, "a = 1\n[b]\nc = [1, 2]\n");
    let aligned = format(Format::Toml, "a=1\nlong=2\n", "  ", Some("[formatting]\nalign_entries = true\n")).unwrap();
    assert_eq!(aligned, "a    = 1\nlong = 2\n");
}

#[test]
fn dockerfiles() {
    let found = |text: &str| {
        let all = check(Format::Dockerfile, text, &|_| None).into_iter();
        all.filter(|p| p.severity != Severity::Hint).map(|p| p.message).collect::<Vec<_>>()
    };
    let sound = "# syntax=docker/dockerfile:1\nARG VERSION=1\nFROM --platform=linux/amd64 rust:$VERSION AS build\nRUN apt-get update \\\n  # a comment\n  && true\nRUN <<EOF\nnot an instruction\nEOF\nCOPY . .\nFROM scratch\nARG PORT\nCOPY --from=build --chown=1:1 [\"/a b\", \"/\"]\nENV A=1 B=\"x y\" C\\ D=2\nENV OLD form with blanks\nEXPOSE 80 443/udp 8000-8010 $PORT\nHEALTHCHECK --interval=5s CMD curl x\nONBUILD RUN x\nCMD [\"a\", \"b c\"]\n";
    assert_eq!(found(sound), Vec::<String>::new());
    let broken = "RUN x\nFROM\nFROM a b\nFORM x\nCOPY a\nCOPY --form=x a b\nCOPY --from a b\nEXPOSE http\nCMD ['a']\nCMD x\nENV A\nHEALTHCHECK x\nONBUILD FROM x\nMAINTAINER me\nCOPY a b c\n";
    let mut lines: Vec<usize> = check(Format::Dockerfile, broken, &|_| None)
        .iter()
        .map(|p| broken[..p.span.start].matches('\n').count())
        .collect();
    lines.dedup();
    assert_eq!(lines, [0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 12, 13, 14]);

    let labels = |marked: &str| {
        let (text, offset) = at(marked);
        complete(Format::Dockerfile, &text, offset, &|_| None, "").into_iter().map(|i| i.label).collect::<Vec<_>>()
    };
    assert_eq!(labels("FROM a\nCO|").len(), 17);
    assert!(labels("from a\nco|").contains(&"copy".to_owned()));
    assert_eq!(labels("FROM a AS build\nFROM b\nCOPY --from=|"), ["build"]);
    assert_eq!(labels("ARG ONE\nFROM a:${|")[..1], ["ONE"]);
    assert!(labels("FROM a\nCOPY --|").contains(&"--chown".to_owned()));
    assert_eq!(labels("FROM a\nRUN ls |"), Vec::<String>::new());

    let text = "ARG V=1\nFROM a:$V AS build\nFROM build\nCOPY --from=build x ${V}y\n";
    let names = ide_formats::names(file(Format::Dockerfile, text));
    let places = |name: &str| names.iter().find(|n| n.name == name).unwrap().places().len();
    // The stage has no `ARG V` of its own: the one in `COPY` is another variable.
    assert_eq!((places("build"), places("V")), (3, 2));
    assert!(
        hover(Format::Dockerfile, text, text.find("COPY").unwrap(), &|_| None).unwrap().1.contains("build context")
    );
}

#[test]
fn makefiles() {
    let found = |text: &str| messages(Format::Makefile, text);
    let sound = "include x.mk\n-include $(wildcard *.d)\nA := 1\nB ?= $(shell echo \"a:b\" | cut -d: -f1)\nC = a \\\n  b\nexport A\nifeq ($(A),1)\nD = 1\nelse ifdef B\nD = 2\nelse\nD = 3\nendif\ndefine TEXT\nanything goes (\nendef\n.PHONY: all\nall: a.o | dir ; echo\n\t@echo $(A) ${B} $$(date) \\\n\t  more\n%.o: %.c\n\t$(CC) $<\n\n$(eval $(call x))\nfoo::\n\tif true; then \\\n\t  x; fi\nall: X = 1\n";
    assert_eq!(found(sound), Vec::<String>::new());
    assert_eq!(found("all:\n    echo\n"), ["Missing separator: commands are indented with a tab, not spaces."]);
    assert_eq!(found("hello world\n"), ["Missing separator: expected `target:` or `name = value`."]);
    assert_eq!(found("A = $(shell x\n"), ["Unterminated variable reference or function call."]);
    assert_eq!(found("ifeq ($(A),1)\nB = 1\n"), ["Condition without `endif`."]);
    assert_eq!(found("endif\nelse\nendef\n").len(), 3);
    assert_eq!(found("ifeq (a)\nendif\n"), ["Invalid condition: expected `ifeq (a,b)`."]);
    assert_eq!(found("define X\nabc\n"), ["`define` without `endef`."]);
    assert_eq!(found("\techo\n"), ["This command belongs to no target."]);
}

#[test]
fn lines_of_names_and_values() {
    let sound = "# c\nexport A=1\nB='x y' # why\nC=\"a\nb\"\nD=\nE=${A}\n";
    assert_eq!(messages(Format::Dotenv, sound), Vec::<String>::new());
    let found = messages(Format::Dotenv, "A=1\nhello\nA=2\nB C=1\nD=\"x\n");
    assert_eq!(
        found,
        ["Expected `NAME=value`.", "Duplicate key \"A\".", "A name has letters, digits and `_`.", "Unclosed quote."]
    );
    let env = |marked: &str| {
        let (text, offset) = at(marked);
        let siblings = || vec!["TOKEN=x\nA=\n".to_owned()];
        ide_formats::complete(file(Format::Dotenv, &text), offset, &Context { siblings: &siblings, ..Context::NONE })
            .into_iter()
            .map(|i| i.label)
            .collect::<Vec<_>>()
    };
    assert_eq!(env("A=1\nB=${|"), ["A"]);
    assert_eq!(env("A=1\nT|"), ["TOKEN"]);

    assert_eq!(messages(Format::Properties, "a=1\nb: 2\nc 3\nd = x\\\n  a=1\ne=\\u00e9\n"), Vec::<String>::new());
    assert_eq!(
        messages(Format::Properties, "a=1\na=2\nb=\\u12\n"),
        ["Duplicate key \"a\".", "`\\u` takes four hexadecimal digits."]
    );
    let known = |marked: &str| {
        let (text, offset) = at(marked);
        complete(Format::Properties, &text, offset, &|_| None, "").into_iter().map(|i| i.label).collect::<Vec<_>>()
    };
    assert!(known("org.gradle.|").contains(&"org.gradle.caching".to_owned()));
    assert_eq!(known("org.gradle.priority=|"), ["low", "normal"]);

    assert_eq!(messages(Format::Ini, "[a]\nx = 1\n  more\ny: 2\n[b]\nx = 1\n"), Vec::<String>::new());
    let found = messages(Format::Ini, "x = 1\n[a\n[b]\ny = 1\ny = 2\nword\n[b]\n");
    assert_eq!(found.len(), 5, "{found:?}");
    let conf = File { format: Format::Ini, path: Path::new("app.conf"), text: "server {\n  listen 80;\n" };
    assert_eq!(ide_formats::check(conf, &Context::NONE), []);
    let git = File { format: Format::Ini, path: Path::new(".gitconfig"), text: "[push]\n\t" };
    let labels: Vec<_> = ide_formats::complete(git, 8, &Context::NONE).into_iter().map(|i| i.label).collect();
    assert_eq!(labels, ["autoSetupRemote", "default", "followTags"]);
}

const COMMON: &str = "syntax = \"proto3\";\npackage shop.common;\n// An amount of money.\nmessage Money {\n  int64 units = 1;\n  enum Currency {\n    EUR = 0;\n  }\n}\n";

fn proto(text: &str) -> Vec<(String, String)> {
    let import = |name: &str| (name == "common.proto").then(|| ("/w/common.proto".into(), COMMON.to_owned()));
    let context = Context { import: &import, ..Context::NONE };
    ide_formats::check(file(Format::Proto, text), &context)
        .into_iter()
        .map(|p| (text[p.span].to_owned(), p.message))
        .collect()
}

#[test]
fn protocol_buffers() {
    let sound = "syntax = \"proto3\";\npackage shop.v1;\nimport \"common.proto\";\nimport \"google/protobuf/timestamp.proto\";\noption java_package = \"a.b\";\nmessage Order {\n  reserved 4, 6 to 8;\n  string id = 1 [json_name = \"ID\"];\n  repeated common.Money prices = 2;\n  google.protobuf.Timestamp at = 3;\n  map<string, Item> items = 5;\n  oneof how { string card = 9; Item gift = 10; }\n  message Item { shop.common.Money.Currency currency = 1; }\n}\nenum State { option allow_alias = true; NONE = 0; ZERO = 0; }\nservice Orders { rpc Get(Order) returns (stream Order.Item) { option deprecated = true; } }\n";
    assert_eq!(proto(sound), []);
    let one = |body: &str| {
        let text = format!(
            "syntax = \"proto3\";\nimport \"common.proto\";\nmessage M {{\n  shop.common.Money m = 100;\n{body}\n}}\n"
        );
        proto(&text)
    };
    let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
    assert_eq!(
        one("string a = 1; string b = 1; string c = 1;"),
        [pair("1", "Field number 1 is already used by `a`."), pair("1", "Field number 1 is already used by `b`.")]
    );
    assert_eq!(
        one("Nope a = 1; Money b = 2;"),
        [pair("Nope", "Unknown type `Nope`."), pair("Money", "Unknown type `Money`.")]
    );
    assert_eq!(one("string a = 0; string a = 19001;").len(), 3);
    assert_eq!(one("string a 1;").len(), 1, "{:?}", one("string a 1;"));
    assert_eq!(one("reserved 5; string a = 5;").len(), 1);
    assert_eq!(
        proto("syntax = \"proto3\";\nimport \"gone.proto\";\nmessage M { gone.X x = 1; }\n"),
        [pair("\"gone.proto\"", "Import not found: gone.proto.")]
    );
    assert_eq!(
        proto("syntax = \"proto3\";\nimport \"common.proto\";\n"),
        [pair("\"common.proto\"", "Unused import: common.proto.")]
    );
    assert_eq!(proto("syntax = \"proto3\";\nmessage M {\n").len(), 1);

    let import = |name: &str| (name == "common.proto").then(|| ("/w/common.proto".into(), COMMON.to_owned()));
    let imports = || vec!["common.proto".to_owned()];
    let context = Context { import: &import, imports: &imports, ..Context::NONE };
    let labels = |marked: &str| {
        let (text, offset) = at(marked);
        ide_formats::complete(file(Format::Proto, &text), offset, &context)
            .into_iter()
            .map(|i| i.label)
            .collect::<Vec<_>>()
    };
    let head = "syntax = \"proto3\";\npackage shop.v1;\nimport \"common.proto\";\n";
    let found = labels(&format!("{head}message A {{ message B {{}}\n  |\n}}\n"));
    assert_eq!(found[..4], ["A", "B", "common.Money", "common.Money.Currency"]);
    assert!(found.contains(&"string".to_owned()) && found.contains(&"repeated".to_owned()));
    assert_eq!(labels(&format!("{head}message A {{\n  string a = 1;\n  string b = |\n}}\n")), ["2"]);
    assert_eq!(
        labels(&format!("{head}message A {{}}\nservice S {{ rpc G(|) }}\n")),
        ["A", "common.Money", "common.Money.Currency", "stream"]
    );
    assert!(labels("import \"|").contains(&"common.proto".to_owned()));
    assert!(labels("mes|").contains(&"message".to_owned()));

    let (text, offset) = at(&format!("{head}message A {{ common.Mo|ney m = 1; A next = 2; }}\n"));
    let target = ide_formats::definition(file(Format::Proto, &text), offset, &context).remove(0);
    assert_eq!((&target.file.unwrap().1[target.span.clone()], target.span.start > 0), ("Money", true));
    let about = ide_formats::hover(file(Format::Proto, &text), offset, &context).unwrap().1;
    assert!(about.contains("An amount of money.") && about.contains("int64 units = 1;"), "{about}");
    let names = ide_formats::names(file(Format::Proto, &text));
    assert_eq!(names.iter().find(|n| n.name == "shop.v1.A").unwrap().places().len(), 2);
}

const XSD: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="app" type="App"/>
  <xs:complexType name="App">
    <xs:sequence>
      <xs:element name="title" type="xs:string"><xs:annotation><xs:documentation>Shown to people</xs:documentation></xs:annotation></xs:element>
      <xs:element name="item" maxOccurs="unbounded">
        <xs:complexType><xs:complexContent><xs:extension base="Base">
          <xs:sequence><xs:element name="level" type="Level"/></xs:sequence>
          <xs:attribute name="level" type="Level"/>
        </xs:extension></xs:complexContent></xs:complexType>
      </xs:element>
    </xs:sequence>
  </xs:complexType>
  <xs:complexType name="Base"><xs:attribute name="id" use="required"/><xs:attribute name="on" type="xs:boolean"/></xs:complexType>
  <xs:simpleType name="Level"><xs:restriction base="xs:string"><xs:enumeration value="low"/><xs:enumeration value="high"/></xs:restriction></xs:simpleType>
</xs:schema>"#;

#[test]
fn xml_documents() {
    let found = |text: &str| messages(Format::Xml, text);
    let sound = "<?xml version=\"1.0\"?>\n<!-- c -->\n<!DOCTYPE a [<!ENTITY x \"y\"> <!ELEMENT a ANY>]>\n<a xmlns:n='u' n:b=\"1 > 0\">&x;&#233;&amp;<n:c/><![CDATA[<&]]></a>\n";
    assert_eq!(found(sound), Vec::<String>::new());
    assert_eq!(found("<a><b></a>"), ["Element `b` is never closed: `</b>` expected."]);
    assert_eq!(found("<a></b></a>"), ["`</a>` expected here."]);
    assert_eq!(found("<a b='1' b='2'/>"), ["Duplicate attribute `b`."]);
    assert_eq!(found("<a b=1 c/>"), ["An attribute value needs quotes.", "Attribute `c` needs a value."]);
    assert_eq!(found("<a>x & y &nbsp; 1 < 2</a>").len(), 3);
    assert_eq!(found("<a/><b/>"), ["A document has only one root element."]);
    assert_eq!(found("<n:a/>"), ["Undeclared namespace prefix `n`."]);
    assert_eq!(
        found("<a>\n  <b c=\"1>\n  </b>\n  <d e=\"2\"/>\n</a>").len(),
        1,
        "{:?}",
        found("<a>\n  <b c=\"1>\n  </b>\n  <d e=\"2\"/>\n</a>")
    );
    assert_eq!(found("<a><!-- x </a>").len(), 2);

    let import = |name: &str| {
        match name {
        "app.xsd" => Some(("/w/app.xsd".into(), XSD.to_owned())),
        "app.dtd" => Some(("/w/app.dtd".into(), "<!ENTITY % more \"b|c\"><!-- The root --><!ELEMENT a (%more;)*><!ELEMENT b EMPTY><!ELEMENT c (#PCDATA)><!ATTLIST b id ID #REQUIRED kind (x|y) \"x\">".to_owned())),
        _ => None,
    }
    };
    let context = Context { import: &import, ..Context::NONE };
    let labels = |marked: &str| {
        let (text, offset) = at(marked);
        ide_formats::complete(file(Format::Xml, &text), offset, &context)
            .into_iter()
            .map(|i| i.label)
            .collect::<Vec<_>>()
    };
    let head =
        "<app xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"app.xsd\">";
    assert_eq!(labels(&format!("{head}<|</app>")), ["title", "item", "/app"]);
    assert_eq!(labels(&format!("{head}<it|</app>")), ["title", "item"]);
    assert_eq!(labels(&format!("{head}<item |></item></app>")), ["id", "on", "level"]);
    assert_eq!(labels(&format!("{head}<item id=\"1\" on=\"|\"/></app>")), ["true", "false"]);
    assert_eq!(labels(&format!("{head}<item><level>|</level></item></app>")), ["low", "high"]);
    assert_eq!(labels(&format!("{head}<item></|")), ["item"]);
    assert_eq!(labels("<!DOCTYPE a SYSTEM \"app.dtd\"><a><|</a>"), ["b", "c", "/a"]);
    assert_eq!(labels("<!DOCTYPE a SYSTEM \"app.dtd\"><a><b kind=\"|\"/></a>"), ["x", "y"]);
    // Without a schema: what other elements of the name have.
    assert_eq!(labels("<a><i><x/><y/></i><i><|</i></a>"), ["x", "y", "/i"]);
    let (text, offset) = at(&format!("{head}<ti|tle>x</title></app>"));
    assert!(ide_formats::hover(file(Format::Xml, &text), offset, &context).unwrap().1.contains("Shown to people"));
    let names = ide_formats::names(file(Format::Xml, "<a><b/><b>x</b></a>"));
    assert_eq!(names.iter().map(|n| n.places().len()).collect::<Vec<_>>(), [1, 2, 2]);

    let laid = |text: &str| format(Format::Xml, text, "  ", None).unwrap();
    let tidy =
        "<?xml version=\"1.0\"?>\n<a>\n  <!-- c -->\n  <b c=\"1\"/>\n\n  <d>text <i>in</i> it</d>\n  <e></e>\n</a>\n";
    assert_eq!(
        laid("<?xml version=\"1.0\"?><a><!-- c --><b   c=\"1\" />\n\n\n<d>text <i>in</i> it</d><e></e></a>\n"),
        tidy
    );
    assert_eq!(laid(tidy), tidy);
}

/// The text of every element without others in it.
fn xml_values(text: &str) -> Vec<String> {
    let parsed = roxmltree::Document::parse(text).unwrap();
    let leaves = parsed.descendants().filter(|n| n.is_element() && !n.children().any(|c| c.is_element()));
    leaves.map(|n| n.children().filter_map(|c| c.text()).collect()).collect()
}

#[test]
fn laying_out_xml_keeps_its_values() {
    let laid = |text: &str| format(Format::Xml, text, "  ", None).unwrap();
    for value in ["\u{a0}", " ", "\t", "\n", "\u{2003}\n", "&#32;", " a ", "", "<![CDATA[ ]]>"] {
        let text = format!("<root><sep>{value}</sep> <b><c>{value}</c></b>\n</root>");
        let done = laid(&text);
        assert_eq!(xml_values(&done), xml_values(&text), "{value:?}");
        assert_eq!(done, format!("<root>\n  <sep>{value}</sep>\n  <b>\n    <c>{value}</c>\n  </b>\n</root>"));
        assert_eq!(laid(&done), done);
    }
    // Beside other elements such a character is text too.
    for text in ["<a>\u{a0}<b/></a>", "<a><b/>\u{a0}</a>"] {
        assert_eq!(laid(text), text);
    }
    assert_eq!(laid("<a> <!-- c --> </a>"), "<a>\n  <!-- c -->\n</a>");
    let outside = check(Format::Xml, "<a/>\n\u{a0}\n", &|_| None);
    assert_eq!(outside.iter().map(|p| (p.code, p.span.clone())).collect::<Vec<_>>(), [("text", 5..7)]);
}

#[test]
fn the_structure_of_a_file_is_its_keys_and_items() {
    fn shown(items: &[ide_formats::Outline]) -> String {
        let one = |o: &ide_formats::Outline| {
            let detail = o.detail.as_deref().map(|d| format!("={d}")).unwrap_or_default();
            let children = if o.children.is_empty() { String::new() } else { format!("({})", shown(&o.children)) };
            format!("{}{detail}{children}", o.name)
        };
        items.iter().map(one).collect::<Vec<_>>().join(" ")
    }
    let of = |kind, text| shown(&ide_formats::outline(kind, text));
    assert_eq!(of(Format::Yaml, "a: 1\nb:\n  - name: x\n  - 'y'\n---\nc: true\n"), "a=1 b(0(name=x) 1=y) c=true");
    assert_eq!(of(Format::Json, "{\"a\": {\"b\": [null]}, \"c\": \"d\"}"), "a(b(0=null)) c=d");
    assert_eq!(of(Format::Toml, "a = 1\n[b.c]\nd = \"e\"\n"), "a=1 b(c(d=e))");
}

#[test]
fn a_reference_below_a_key_loads_once_the_key_is_there() {
    let main = json!({ "$id": "https://example.com/named.json", "properties": { "tool": { "type": "object", "properties": {
        "lint": { "$ref": "lint.json" }, "test": { "$ref": "https://example.com/test.json" }
    } } } });
    let asked = std::cell::RefCell::new(Vec::new());
    let fetch = |url: &str| {
        asked.borrow_mut().push(url.rsplit('/').next().unwrap().to_owned());
        let value = if url.ends_with("main.json") {
            main.clone()
        } else {
            json!({ "properties": { "line": { "type": "integer" } } })
        };
        Some(Arc::new(value))
    };
    let load = |text: &str| {
        let node = ide_formats::yaml::parse(text).0.remove(0);
        let schema = Arc::new(Schema::load_for("https://example.com/main.json", &node, &[], &mut { fetch }).unwrap());
        assert!(!schema.lacks(&node));
        let found = check(Format::Yaml, text, &|_| Some(schema.clone())).len();
        (schema, found)
    };
    let (schema, found) = load("tool: {lint: {line: x}}\n");
    assert_eq!((found, asked.take()), (1, vec!["main.json".to_owned(), "lint.json".to_owned()]));
    let other = ide_formats::yaml::parse("tool: {test: {line: x}}\n").0.remove(0);
    assert!(schema.lacks(&other));
    // What was loaded before stays.
    let both = Schema::load_for("https://example.com/main.json", &other, &schema.loaded(), &mut { fetch }).unwrap();
    assert_eq!(both.loaded(), ["https://example.com/lint.json", "https://example.com/test.json"]);
}

#[test]
fn a_word_where_a_number_or_an_expression_belongs_has_the_wrong_type() {
    let schema = schema(json!({ "properties": { "minutes": { "oneOf": [
        { "type": "number" }, { "type": "string", "pattern": "^\\$\\{\\{(.|[\r\n])*\\}\\}$" }
    ] } } }));
    let found = check(Format::Yaml, "minutes: soon\n", &|_| Some(schema.clone()));
    assert_eq!(found[0].message, "Incorrect type. Expected \"number\".");
}
