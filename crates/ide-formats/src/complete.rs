//! Completion and hover of the formats a schema describes.

use crate::schema::{About, Property};
use crate::value::{Data, Node, PlaceKind, Span, Step};
use crate::{Format, Pick, json, toml, yaml};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Property,
    Value,
    Keyword,
    Type,
    File,
    Variable,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub label: String,
    pub kind: ItemKind,
    pub detail: Option<String>,
    /// Markdown.
    pub documentation: Option<String>,
    /// The text that replaces `replace`, a snippet: `$1`, `${1:text}`.
    pub insert: String,
    pub replace: Span,
    pub deprecated: bool,
    pub required: bool,
}

/// `text` as it is in a snippet.
pub fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('$', "\\$").replace('}', "\\}")
}

fn quoted(text: &str) -> String {
    Value::String(text.to_owned()).to_string()
}

/// The word a value of these types starts from: `""`, `[]`, `{}`, a default.
fn seed(about: &About, render: &dyn Fn(&Value) -> String, empty: [&str; 3]) -> String {
    if let Some(default) = &about.default
        && !default.is_object()
        && !default.is_array()
    {
        let shown = render(default);
        // The quotes stay when the default is typed over.
        return match shown.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            Some(inner) => format!("\"${{1:{}}}\"", escape(inner)),
            None => format!("${{1:{}}}", escape(&shown)),
        };
    }
    if let [(only, _)] = about.values.as_slice() {
        return escape(&render(only));
    }
    let [string, array, object] = empty;
    let string_values = !about.values.is_empty() && about.values.iter().all(|(v, _)| v.is_string());
    match about.single_type() {
        Some("string") => string.into(),
        Some("array") => array.into(),
        Some("object") => object.into(),
        None if string_values => string.into(),
        _ => "$1".into(),
    }
}

fn property(p: &Property, insert: String, replace: &Span) -> Item {
    Item {
        label: p.name.clone(),
        kind: ItemKind::Property,
        detail: p.about.summary(),
        documentation: p.about.documentation.clone(),
        insert,
        replace: replace.clone(),
        deprecated: p.about.deprecated,
        required: p.required,
    }
}

/// The values to offer: accepted ones, both booleans, the default, examples.
fn values(about: &About) -> Vec<(Value, Option<String>)> {
    let mut out = about.values.clone();
    let mut add = |value: Value, note: Option<&str>| {
        if !out.iter().any(|(v, _)| *v == value) {
            out.push((value, note.map(str::to_owned)));
        }
    };
    if about.values.is_empty() {
        if let Some(default) = about.default.as_ref().filter(|d| !d.is_object() && !d.is_array()) {
            add(default.clone(), Some("Default value"));
        }
        if about.types.iter().any(|t| t == "boolean") {
            add(Value::Bool(true), None);
            add(Value::Bool(false), None);
        }
    }
    for example in about.examples.iter().filter(|e| !e.is_object() && !e.is_array()) {
        add(example.clone(), Some("Example"));
    }
    if about.types.len() > 1 && about.types.iter().any(|t| t == "null") {
        add(Value::Null, None);
    }
    out
}

fn value_items(about: &About, replace: &Span, render: &dyn Fn(&Value) -> String) -> Vec<Item> {
    let item = |(value, note): (Value, Option<String>)| {
        let shown = render(&value);
        let default = about.default.as_ref() == Some(&value);
        Item {
            label: value.as_str().map_or_else(|| shown.clone(), str::to_owned),
            kind: ItemKind::Value,
            detail: default.then(|| "default".to_owned()),
            documentation: note.or_else(|| about.documentation.clone()),
            insert: escape(&shown),
            replace: replace.clone(),
            deprecated: false,
            required: false,
        }
    };
    values(about).into_iter().map(item).collect()
}

pub(crate) fn complete(format: Format, text: &str, offset: usize, schema: Pick<'_>, indent: &str) -> Vec<Item> {
    if crate::too_deep(text).is_some() {
        return Vec::new();
    }
    match format {
        Format::Json | Format::Jsonc => in_json(text, offset, schema, &|_| Vec::new()),
        Format::Toml => in_toml(text, offset, schema),
        Format::Yaml => in_yaml(text, offset, schema, indent),
        _ => Vec::new(),
    }
}

/// Whether `offset` is in a comment.
fn in_json_comment(text: &str, offset: usize) -> bool {
    let (mut at, bytes) = (0, text.as_bytes());
    while at < offset {
        match bytes[at] {
            b'"' => {
                at += 1;
                while at < bytes.len() && !matches!(bytes[at], b'"' | b'\n') {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                at += 1;
            }
            b'/' if matches!(bytes.get(at + 1), Some(b'/' | b'*')) => {
                let line = bytes[at + 1] == b'/';
                let end = text[at..].find(if line { "\n" } else { "*/" }).map_or(text.len(), |i| at + i);
                if offset <= end {
                    return true;
                }
                at = end + if line { 1 } else { 2 };
            }
            _ => at += 1,
        }
    }
    false
}

/// The keys other documents have at a path: each with its type and what its value starts from.
pub(crate) type KeysElsewhere<'a> = &'a dyn Fn(&[Step]) -> Vec<(String, &'static str, &'static str)>;

pub(crate) fn in_json(text: &str, offset: usize, schema: Pick<'_>, elsewhere: KeysElsewhere<'_>) -> Vec<Item> {
    if in_json_comment(text, offset) {
        return Vec::new();
    }
    let Some(root) = json::parse(text, true).0 else { return Vec::new() };
    let Some(place) = root.locate(offset) else { return Vec::new() };
    let schema = schema(&root);
    let empty = ["\"$1\"", "[$1]", "{$1}"];
    let render = |v: &Value| v.to_string();
    let keys = |path: &[Step], replace: Span, valued: bool| -> Vec<Item> {
        // A property that follows needs a comma before it.
        let after = text[replace.end..].trim_start();
        let comma = if after.starts_with('"') { "," } else { "" };
        let item = |p: &Property| {
            let mut insert = escape(&quoted(&p.name));
            if !valued {
                insert = format!("{insert}: {}{comma}", seed(&p.about, &render, empty));
            }
            property(p, insert, &replace)
        };
        // Without the name being typed: it would hide the property of that name.
        let mut root = root.clone();
        remove_key(&mut root, path, &replace);
        let mut items: Vec<Item> = schema.iter().flat_map(|s| s.properties(&root, path)).map(|p| item(&p)).collect();
        let there = root.at(path).map(Node::entries).unwrap_or_default();
        for (key, kind, seed) in elsewhere(path) {
            if items.iter().any(|i| i.label == key) || there.iter().any(|e| e.key == key) {
                continue;
            }
            let quoted = crate::jsonl::quoted_key(&key);
            let insert = if valued { quoted } else { format!("{quoted}: {seed}{comma}") };
            items.push(crate::jsonl::key_item(&key, kind, insert, &replace));
        }
        items
    };
    let about = |root: &Node, path: &[Step]| schema.as_ref().map(|s| s.about(root, path)).unwrap_or_default();
    match place.kind {
        PlaceKind::Key(entry) => {
            let valued = text[entry.key_span.end..].trim_start().starts_with(':');
            keys(&place.path, entry.key_span.clone(), valued)
        }
        PlaceKind::Value(node) => match &node.data {
            Data::Object(_) => {
                // Between two entries: a value may be missing right before the caret.
                let before = text[..offset].trim_end();
                if !before.ends_with(['{', ','])
                    || offset == node.span.start
                    || offset == node.span.end && text[..offset].ends_with('}')
                {
                    return Vec::new();
                }
                keys(&place.path, offset..offset, false)
            }
            Data::Array(_) => {
                let before = text[..offset].trim_end();
                if !before.ends_with(['[', ',']) || offset == node.span.start {
                    return Vec::new();
                }
                let index = before[node.span.start..].len();
                let Data::Array(items) = &node.data else { return Vec::new() };
                let at = items.iter().filter(|n| n.span.end <= node.span.start + index).count();
                let path: Vec<Step> = place.path.iter().cloned().chain([Step::Index(at)]).collect();
                value_items(&about(&root, &path), &(offset..offset), &render)
            }
            data => {
                let replace = if matches!(data, Data::Missing) {
                    let end = text[..offset].len();
                    let start = text[..offset]
                        .rfind(|c: char| !c.is_alphanumeric())
                        .map_or(0, |i| i + text[i..].chars().next().map_or(1, char::len_utf8));
                    start..end + text[end..].find(|c: char| !c.is_alphanumeric()).unwrap_or(text.len() - end)
                } else {
                    node.span.clone()
                };
                let mut root = root.clone();
                clear(&mut root, &place.path);
                value_items(&about(&root, &place.path), &replace, &render)
            }
        },
    }
}

fn node_mut<'n>(root: &'n mut Node, path: &[Step]) -> Option<&'n mut Node> {
    path.iter().try_fold(root, |node, step| match (step, &mut node.data) {
        (Step::Key(key), Data::Object(entries)) => entries.iter_mut().find(|e| e.key == *key).map(|e| &mut e.value),
        (Step::Index(i), Data::Array(items)) => items.get_mut(*i),
        _ => None,
    })
}

fn remove_key(root: &mut Node, path: &[Step], span: &Span) {
    if let Some(Node { data: Data::Object(entries), .. }) = node_mut(root, path) {
        entries.retain(|e| e.key_span != *span);
    }
}

/// The value being typed says nothing about which alternative of the schema is meant.
fn clear(root: &mut Node, path: &[Step]) {
    if let Some(node) = node_mut(root, path) {
        node.data = Data::Missing;
    }
}

fn toml_key(name: &str) -> String {
    let bare = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
    if bare { name.to_owned() } else { quoted(name) }
}

fn toml_value(value: &Value) -> String {
    match value {
        Value::Array(items) => format!("[{}]", items.iter().map(toml_value).collect::<Vec<_>>().join(", ")),
        Value::Object(map) => {
            let pairs: Vec<String> = map.iter().map(|(k, v)| format!("{} = {}", toml_key(k), toml_value(v))).collect();
            format!("{{ {} }}", pairs.join(", "))
        }
        value => value.to_string(),
    }
}

fn in_toml(text: &str, offset: usize, schema: Pick<'_>) -> Vec<Item> {
    let Some(caret) = toml::caret(text, offset) else { return Vec::new() };
    let Some(mut root) = toml::parse(text).0 else { return Vec::new() };
    let Some(schema) = schema(&root) else { return Vec::new() };
    let replace = caret.replace.clone();
    match caret.kind {
        toml::CaretKind::Value { .. } => {
            clear(&mut root, &caret.path);
            let about = schema.about(&root, &caret.path);
            // TOML has no null.
            let mut items = value_items(&about, &replace, &toml_value);
            items.retain(|i| i.label != "null");
            items
        }
        toml::CaretKind::Header { array } => {
            let wanted = if array { "array" } else { "object" };
            let table = |p: &&Property| p.about.types.is_empty() || p.about.types.iter().any(|t| t == wanted);
            let closed = text[replace.end..].starts_with(']');
            let tail = match (closed, array) {
                (true, _) => "",
                (false, true) => "]]",
                (false, false) => "]",
            };
            remove_key(&mut root, &caret.path, &replace);
            let found = schema.properties(&root, &caret.path);
            found.iter().filter(table).map(|p| property(p, escape(&toml_key(&p.name)) + tail, &replace)).collect()
        }
        toml::CaretKind::Key { valued } => {
            remove_key(&mut root, &caret.path, &replace);
            let item = |p: &Property| {
                let mut insert = escape(&toml_key(&p.name));
                if !valued {
                    insert = format!("{insert} = {}", seed(&p.about, &toml_value, ["\"$1\"", "[$1]", "{ $1 }"]));
                }
                property(p, insert, &replace)
            };
            schema.properties(&root, &caret.path).iter().map(item).collect()
        }
    }
}

/// `text` as a YAML scalar, with quotes where it would be read as something else.
fn yaml_scalar(text: &str) -> String {
    let (documents, problems) = yaml::parse(text);
    let same = matches!(documents.as_slice(), [Node { data: Data::String(s), .. }] if s == text);
    if same && problems.is_empty() && !text.contains(": ") && !text.contains('\n') {
        text.to_owned()
    } else {
        quoted(text)
    }
}

fn yaml_value(value: &Value) -> String {
    match value {
        Value::String(s) => yaml_scalar(s),
        // Flow style: JSON is YAML.
        value => value.to_string(),
    }
}

fn in_yaml(text: &str, offset: usize, schema: Pick<'_>, indent: &str) -> Vec<Item> {
    let mut items = Vec::new();
    for caret in yaml::carets(text, offset) {
        let Some(schema) = schema(&caret.document) else { continue };
        let replace = caret.replace.clone();
        if !caret.key {
            let mut document = caret.document.clone();
            clear(&mut document, &caret.path);
            items.extend(value_items(&schema.about(&document, &caret.path), &replace, &yaml_value));
            continue;
        }
        let mut document = caret.document.clone();
        if let Some(Node { data: Data::Object(entries), .. }) = node_mut(&mut document, &caret.path) {
            entries.retain(|e| !e.key.contains('\u{e000}'));
        }
        // Later lines of a snippet get the indentation of the first from the editor.
        let nested = format!("\n{indent}$1");
        let list = format!("\n{indent}- $1");
        for p in schema.properties(&document, &caret.path) {
            let mut insert = escape(&yaml_scalar(&p.name));
            if !caret.valued {
                let value = seed(&p.about, &yaml_value, ["$1", &list, &nested]);
                insert =
                    if value.starts_with('\n') { format!("{insert}:{value}") } else { format!("{insert}: {value}") };
            }
            items.push(property(&p, insert, &replace));
        }
    }
    let mut seen = std::collections::HashSet::new();
    items.retain(|i| seen.insert(i.label.clone()));
    items
}

/// What the schema says about the key or value at `offset`, as Markdown, and the text it is about.
pub(crate) fn hover(format: Format, text: &str, offset: usize, schema: Pick<'_>) -> Option<(Span, String)> {
    let (documents, _) = crate::documents(format, text);
    let document = documents.iter().find(|d| d.span.start <= offset && offset <= d.span.end)?;
    hover_in(document, text, offset, schema)
}

/// [`hover`] in a JSON document that is parsed already.
pub(crate) fn hover_json(document: &Node, offset: usize, schema: Pick<'_>) -> Option<(Span, String)> {
    hover_in(document, "", offset, schema)
}

fn hover_in(document: &Node, text: &str, offset: usize, schema: Pick<'_>) -> Option<(Span, String)> {
    let place = document.locate(offset)?;
    let schema = schema(document)?;
    let (span, path, value) = match place.kind {
        PlaceKind::Key(entry) => {
            if text.get(entry.key_span.clone()) == Some("<<") {
                return None;
            }
            let path: Vec<Step> = place.path.iter().cloned().chain([Step::Key(entry.key.clone())]).collect();
            (entry.key_span.clone(), path, None)
        }
        PlaceKind::Value(node) if node.is_scalar() => (node.span.clone(), place.path, Some(node.to_json())),
        PlaceKind::Value(_) => return None,
    };
    let about = schema.about(document, &path);
    let mut parts = Vec::new();
    let title = about.title.filter(|t| about.documentation.as_ref() != Some(t));
    parts.extend(title.map(|t| format!("**{t}**")));
    parts.extend(about.documentation);
    if let Some(value) = value {
        parts.extend(
            about
                .values
                .iter()
                .find(|(v, _)| *v == value)
                .and_then(|(v, note)| Some(format!("`{v}`: {}", note.as_ref()?))),
        );
    } else {
        let mut facts = Vec::new();
        if !about.types.is_empty() {
            facts.push(format!("Type: `{}`", about.types.join(" | ")));
        }
        if let Some(default) = about.default.filter(|d| d.to_string().len() < 80) {
            facts.push(format!("Default: `{default}`"));
        }
        if about.deprecated {
            facts.push("Deprecated".into());
        }
        if !facts.is_empty() {
            parts.push(facts.join("  \n"));
        }
    }
    if parts.is_empty() {
        return None;
    }
    let url = schema.url();
    let name = schema.title().unwrap_or_else(|| url.trim_end_matches('/').rsplit('/').next().unwrap_or(url));
    parts.push(format!("Source: [{name}]({url})"));
    Some((span, parts.join("\n\n")))
}
