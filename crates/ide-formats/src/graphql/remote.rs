//! The addresses a configuration takes its schema from. What is at one is loaded when the user asks for it; here it is
//! only found, with the headers to send and the variables in both.

use super::config::{is_address, is_script, script};
use crate::value::{Data, Node, Span};
use apollo_compiler::ast::{self, Definition};
use std::path::Path;

/// A schema behind an address. Without `Debug`: headers are secrets.
pub struct Remote {
    /// As it is written, `${NAME}` included: what the loaded copy is known by.
    pub address: String,
    pub span: Span,
    /// As they are written.
    pub headers: Vec<(String, String)>,
    /// The address or its headers are made by a script, which is not run.
    pub computed: bool,
}

/// The addresses in the configuration `text`, in the order they are written.
pub fn remotes(path: &Path, text: &str) -> Vec<Remote> {
    if is_script(path) {
        return in_script(text);
    }
    let whole = match path.extension().and_then(|e| e.to_str()) {
        Some("json") if path.file_name().is_some_and(|n| n == "package.json") => {
            let Some(package) = crate::json::parse(text, true).0 else { return Vec::new() };
            let Some(own) = package.get("graphql") else { return Vec::new() };
            own.clone()
        }
        Some("toml") => match crate::toml::parse(text).0 {
            Some(node) => node,
            None => return Vec::new(),
        },
        _ => match crate::yaml::parse(text).0.into_iter().next() {
            Some(node) => node,
            None => return Vec::new(),
        },
    };
    let mut out = Vec::new();
    match whole.get("projects").filter(|p| matches!(p.data, Data::Object(_))) {
        // A project can be written as its schema alone.
        Some(projects) => {
            projects.entries().iter().for_each(|e| collect(e.value.get("schema").unwrap_or(&e.value), &mut out))
        }
        None => whole.get("schema").into_iter().for_each(|schema| collect(schema, &mut out)),
    }
    out.sort_by_key(|r| r.span.start);
    out
}

fn collect(schema: &Node, out: &mut Vec<Remote>) {
    let mut add = |address: &str, span: &Span, headers| {
        if is_address(address) {
            out.push(Remote { address: address.to_owned(), span: span.clone(), headers, computed: false });
        }
    };
    match &schema.data {
        Data::String(address) => add(address, &schema.span, Vec::new()),
        Data::Array(items) => items.iter().for_each(|item| collect(item, out)),
        Data::Object(entries) => {
            for entry in entries {
                let headers = entry.value.get("headers").map(Node::entries).unwrap_or_default();
                let headers = headers.iter().filter_map(|h| {
                    let value = match h.value.to_json() {
                        serde_json::Value::String(value) => value,
                        serde_json::Value::Null => return None,
                        value => value.to_string(),
                    };
                    Some((h.key.clone(), value))
                });
                add(&entry.key, &entry.key_span, headers.collect());
            }
        }
        _ => {}
    }
}

fn in_script(text: &str) -> Vec<Remote> {
    let Some(value) = script(text) else { return Vec::new() };
    let pointers = value.get("schema").and_then(serde_json::Value::as_array).into_iter().flatten();
    let remote = |pointer: &serde_json::Value| {
        let (address, options) = match pointer {
            serde_json::Value::String(address) => (address, false),
            other => (other.as_object()?.keys().next()?, true),
        };
        let quoted = |at: &usize| {
            let before = text[..*at].chars().next_back();
            matches!(before, Some('"' | '\'' | '`')) && text[at + address.len()..].chars().next() == before
        };
        let at = text.match_indices(address.as_str()).map(|(at, _)| at).find(quoted)?;
        // `${…}` is the script's own there.
        let computed = options || address.contains("${");
        let span = at..at + address.len();
        is_address(address).then(|| Remote { address: address.clone(), span, headers: Vec::new(), computed })
    };
    pointers.filter_map(remote).collect()
}

/// `text` with the values of its `${NAME}` and `${NAME:default}`, the way graphql-config reads them. `Err`: the name of
/// a variable that has neither a value nor a default.
pub fn expand(text: &str, variable: &mut dyn FnMut(&str) -> Option<String>) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("${") {
        let Some((inside, next)) = after.split_once('}') else { break };
        let (name, default) = inside.split_once(':').map_or((inside, None), |(name, default)| (name, Some(default)));
        out.push_str(before);
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            out.push_str("${");
            rest = after;
            continue;
        }
        let quotes = |c: char| c == '"' || c == '\'';
        match (variable(name).filter(|value| !value.is_empty()), default) {
            (Some(value), _) => out.push_str(&value),
            (None, Some(default)) => out.push_str(default.trim_matches(quotes)),
            (None, None) => return Err(name.to_owned()),
        }
        rest = next;
    }
    out.push_str(rest);
    Ok(out)
}

/// The schema in what an address answered with, as a document of the schema language: that itself, or an introspection
/// result. `None` for anything else.
pub fn document(text: &str) -> Option<String> {
    let text = text.trim_start_matches('\u{feff}');
    let document = match text.trim_start().starts_with('{') {
        true => super::introspection::to_document(text)?,
        false => text.to_owned(),
    };
    let parsed = ast::Document::parse(document.as_str(), "schema.graphql").ok()?;
    // The `schema` of an introspection result without types is no schema.
    let defines = |d: &Definition| {
        !matches!(
            d,
            Definition::OperationDefinition(_) | Definition::FragmentDefinition(_) | Definition::SchemaDefinition(_)
        )
    };
    parsed.definitions.iter().any(defines).then_some(document)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The address, the text at its place, its headers and whether it is computed.
    type Found = (String, String, Vec<(String, String)>, bool);

    fn found(name: &str, text: &str) -> Vec<Found> {
        let remotes = remotes(&Path::new("/p").join(name), text).into_iter();
        remotes.map(|r| (r.address, text[r.span].to_owned(), r.headers, r.computed)).collect()
    }

    fn headers(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(n, v)| ((*n).to_owned(), (*v).to_owned())).collect()
    }

    #[test]
    fn every_format_gives_the_address_its_place_and_its_headers() {
        let sent = [("Authorization", "Bearer ${TOKEN}"), ("X-Version", "2")];
        let forms = [
            (
                ".graphqlrc",
                "# https://x.y/api\nschema:\n  - local.graphql\n  - https://x.y/api:\n      headers:\n        \
                 Authorization: Bearer ${TOKEN}\n        X-Version: 2\n",
            ),
            (
                "graphql.config.json",
                r#"{"schema": [{"https://x.y/api": {"headers": {"Authorization": "Bearer ${TOKEN}", "X-Version": "2"}}}]}"#,
            ),
            (
                "package.json",
                r#"{"homepage": "https://x.y/api", "graphql": {"schema": {"https://x.y/api": {"headers":
                    {"Authorization": "Bearer ${TOKEN}", "X-Version": "2"}}}}}"#,
            ),
            (
                "graphql.config.toml",
                "[schema.\"https://x.y/api\".headers]\nAuthorization = 'Bearer ${TOKEN}'\nX-Version = 2\n",
            ),
        ];
        for (name, text) in forms {
            let found = found(name, text);
            assert_eq!(found.len(), 1, "{name}");
            let (address, at, sends, computed) = &found[0];
            assert_eq!(address, "https://x.y/api", "{name}");
            assert_eq!(at.trim_matches('"'), "https://x.y/api", "{name}");
            assert_eq!((sends, *computed), (&headers(&sent), false), "{name}");
        }
        assert!(found("package.json", r#"{"schema": "https://x.y"}"#).is_empty());
        assert!(found(".graphqlrc", "schema: [a.graphql, src/schema.ts, 'github:a/b#main:s.graphql']\n").is_empty());
    }

    #[test]
    fn every_project_has_its_own_address() {
        let text = "projects:\n  a: http://a.test\n  b:\n    schema: ${API:http://b.test}\n  c: c.graphql\n";
        let addresses: Vec<String> = found(".graphqlrc.yml", text).into_iter().map(|f| f.0).collect();
        assert_eq!(addresses, ["http://a.test", "${API:http://b.test}"]);
    }

    #[test]
    fn a_script_gives_a_literal_address_and_says_when_it_computes_more() {
        let of = |schema: &str| {
            let text = format!("// http://x.test\nexport default {{\n  schema: {schema},\n}}\n");
            found("graphql.config.ts", &text).into_iter().map(|f| (f.1, f.3)).collect::<Vec<_>>()
        };
        assert_eq!(of("'http://x.test'"), [("http://x.test".to_owned(), false)]);
        assert_eq!(of("['a.graphql', \"http://x.test\"]"), [("http://x.test".to_owned(), false)]);
        let options = of("[{ 'http://x.test': { headers: { Authorization: 'secret' } } }]");
        assert_eq!(options, [("http://x.test".to_owned(), true)]);
        assert_eq!(of("`http://x.test/${id}`"), [("http://x.test/${id}".to_owned(), true)]);
    }

    #[test]
    fn variables_have_values_defaults_or_are_missed() {
        let expand = |text: &str| {
            let mut value = |name: &str| match name {
                "HOST" => Some("x.test".to_owned()),
                "EMPTY" => Some(String::new()),
                _ => None,
            };
            expand(text, &mut value)
        };
        assert_eq!(expand("https://${HOST}/${PATH_:api}?a=1").as_deref(), Ok("https://x.test/api?a=1"));
        assert_eq!(expand("${URL:\"http://localhost:4000\"}").as_deref(), Ok("http://localhost:4000"));
        assert_eq!(expand("${EMPTY:a}").as_deref(), Ok("a"));
        assert_eq!(expand("Bearer ${TOKEN}"), Err("TOKEN".to_owned()));
        assert_eq!(expand("$HOST ${} ${a.b} ${HOST").as_deref(), Ok("$HOST ${} ${a.b} ${HOST"));
    }

    #[test]
    fn an_answer_is_a_schema_or_nothing() {
        let introspected = r#"{"data": {"__schema": {"queryType": {"name": "Query"}, "types": [
            {"kind": "OBJECT", "name": "Query", "fields": [{"name": "id", "type": {"kind": "SCALAR", "name": "ID"}}]}]}}}"#;
        assert!(document(introspected).unwrap().contains("type Query"));
        assert!(document("\u{feff}type Query { id: ID }").unwrap().starts_with("type"));
        for other in ["", "<html></html>", "{}", "[]", "{ films { id } }", r#"{"data": {"__schema": {}}}"#] {
            assert!(document(other).is_none(), "{other}");
        }
    }
}
