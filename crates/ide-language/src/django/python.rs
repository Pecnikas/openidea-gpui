//! Names of a Django project in its Python code: the constants after `settings.`, the options of a model's `Meta`.

use super::library::parse;
use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use tree_sitter::{Node, Tree};

/// The writable options of `class Meta` in a model and the type of each.
pub const META_OPTIONS: [(&str, &str); 23] = [
    ("abstract", "bool"),
    ("app_label", "str"),
    ("base_manager_name", "str"),
    ("constraints", "list[BaseConstraint]"),
    ("db_table", "str"),
    ("db_table_comment", "str"),
    ("db_tablespace", "str"),
    ("default_manager_name", "str"),
    ("default_permissions", "list[str]"),
    ("default_related_name", "str"),
    ("get_latest_by", "str | list[str]"),
    ("indexes", "list[models.Index]"),
    ("managed", "bool"),
    ("order_with_respect_to", "str"),
    ("ordering", "list[str]"),
    ("permissions", "list[tuple[str, str]]"),
    ("proxy", "bool"),
    ("required_db_features", "list[str]"),
    ("required_db_vendor", "str"),
    ("select_on_save", "bool"),
    ("unique_together", "list[tuple[str, ...]]"),
    ("verbose_name", "str"),
    ("verbose_name_plural", "str"),
];

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn word_at(text: &str, at: usize) -> Range<usize> {
    let from = text[..at].rfind(|c| !is_word(c)).map_or(0, |i| i + text[i..].chars().next().map_or(1, char::len_utf8));
    at.min(from)..at + text[at..].find(|c| !is_word(c)).unwrap_or(text.len() - at)
}

/// Full names by the local ones the imports of a file bind: `models` → `django.db.models`.
fn imports(tree: &Tree, text: &str) -> HashMap<String, String> {
    fn read(node: Node, text: &str, out: &mut HashMap<String, String>) {
        let of = |node: Node| text[node.byte_range()].split_whitespace().collect::<String>();
        let mut cursor = node.walk();
        if matches!(node.kind(), "import_statement" | "import_from_statement") {
            let module = node.child_by_field_name("module_name").map(of);
            for name in node.children_by_field_name("name", &mut cursor) {
                let real = of(name.child_by_field_name("name").unwrap_or(name));
                let alias = name.child_by_field_name("alias").map(of);
                match &module {
                    Some(module) => out.insert(alias.unwrap_or_else(|| real.clone()), format!("{module}.{real}")),
                    None => out.insert(alias.unwrap_or_else(|| real.clone()), real),
                };
            }
            return;
        }
        node.named_children(&mut cursor).for_each(|child| read(child, text, out));
    }
    let mut out = HashMap::new();
    read(tree.root_node(), text, &mut out);
    out
}

/// The full name of the dotted `name`, by what its longest imported start stands for.
fn full(name: &str, imports: &HashMap<String, String>) -> Option<String> {
    let ends = name.match_indices('.').map(|(i, _)| i).chain([name.len()]).collect::<Vec<_>>();
    let found = ends.into_iter().rev().find_map(|end| Some((end, imports.get(&name[..end])?)))?;
    Some(format!("{}{}", found.1, &name[found.0..]))
}

/// The node at `at` is in a string, a comment or, for `bracketed`, a bracket.
fn is_inside(tree: &Tree, at: usize, bracketed: bool) -> bool {
    let mut node = tree.root_node().descendant_for_byte_range(at.saturating_sub(1), at);
    while let Some(n) = node {
        let inside = n.start_byte() < at && at < n.end_byte();
        let quoted = matches!(n.kind(), "string" | "string_content") || n.kind() == "comment" && n.start_byte() < at;
        let bracket =
            matches!(n.kind(), "list" | "tuple" | "dictionary" | "set" | "argument_list" | "parenthesized_expression");
        if quoted && (inside || n.kind() == "comment") || bracketed && bracket && inside {
            return true;
        }
        node = n.parent();
    }
    false
}

/// The name at `at` when it follows Django's `settings.`.
pub fn setting_at(text: &str, at: usize) -> Option<Range<usize>> {
    let word = word_at(text, at);
    let before = text[..word.start].strip_suffix('.')?;
    let from = before
        .rfind(|c| !is_word(c) && c != '.')
        .map_or(0, |i| i + before[i..].chars().next().map_or(1, char::len_utf8));
    let object = &before[from..];
    if object.is_empty() || !text.contains("django") {
        return None;
    }
    let tree = parse(text)?;
    (full(object, &imports(&tree, text))? == "django.conf.settings" && !is_inside(&tree, at, false)).then_some(word)
}

/// The name of a Flask endpoint at `at`, in the first string of `url_for(…)`; the text up to `at` alone is enough.
pub fn endpoint_at(text: &str, at: usize) -> Option<Range<usize>> {
    let is_named = |c: char| is_word(c) || c == '.' || c == '-';
    let before = text[..at].trim_end_matches(is_named);
    let quote = before.chars().next_back().filter(|c| matches!(c, '"' | '\''))?;
    let to = at + text[at..].find(|c| !is_named(c)).unwrap_or(text.len() - at);
    let mut call = before[..before.len() - 1].trim_end();
    if let Some(named) = call.strip_suffix('=') {
        call = named.trim_end().strip_suffix("endpoint")?.trim_end();
    }
    let object = call.strip_suffix('(')?.strip_suffix("url_for")?;
    let own = match object.strip_suffix('.') {
        Some(object) => ["flask", "current_app"]
            .iter()
            .any(|name| object.strip_suffix(name).is_some_and(|rest| !rest.ends_with(|c| is_word(c) || c == '.'))),
        None => !object.ends_with(is_word) && !object.trim_end().ends_with("def"),
    };
    // A string that goes on is no name of an endpoint.
    let closed = text[to..].chars().next().is_none_or(|c| c == quote || c == '\n');
    (own && closed).then_some(before.len()..to)
}

struct Class {
    line: usize,
    indent: usize,
    name: String,
    bases: Vec<String>,
}

/// The class whose header line `line` is.
fn class_on(lines: &[&str], line: usize) -> Option<Class> {
    let own = lines[line];
    let rest = own.trim_start().strip_prefix("class ")?.trim_start();
    let name = &rest[..rest.find(|c| !is_word(c)).unwrap_or(rest.len())];
    let mut header = rest[name.len()..].to_owned();
    // The bases may go on over the next lines.
    for next in lines.iter().skip(line + 1).take(20) {
        if header.matches('(').count() <= header.matches(')').count() {
            break;
        }
        header += next;
    }
    let bases = header.find('(').zip(header.rfind(')')).filter(|(a, b)| a < b).map(|(a, b)| &header[a + 1..b]);
    let bases = bases.unwrap_or_default().split(',').map(|b| b.split_whitespace().collect::<String>());
    Some(Class {
        line,
        indent: own.len() - own.trim_start().len(),
        name: name.to_owned(),
        bases: bases.filter(|b| !b.is_empty() && !b.contains('=')).collect(),
    })
}

const NOT_MODELS: [&str; 18] = [
    "object",
    "str",
    "int",
    "float",
    "bool",
    "bytes",
    "list",
    "tuple",
    "dict",
    "set",
    "frozenset",
    "type",
    "Enum",
    "IntEnum",
    "StrEnum",
    "NamedTuple",
    "Protocol",
    "ABC",
];

/// Whether `class` is a model: by its bases, those of this file followed, and by where the others come from.
fn is_model(class: &Class, all: &[Class], imports: &HashMap<String, String>, in_models: bool, depth: usize) -> bool {
    class.bases.iter().any(|base| {
        if let Some(own) = all.iter().find(|c| c.indent == 0 && c.name == *base && c.line != class.line) {
            return depth < 16 && is_model(own, all, imports, in_models, depth + 1);
        }
        let last = base.rsplit('.').next().unwrap_or(base);
        match full(base, imports) {
            Some(name) if name.starts_with("django.") => {
                let user =
                    name.starts_with("django.contrib.auth.") && matches!(last, "AbstractUser" | "AbstractBaseUser");
                user || name == "django.db.models.Model" || name == "django.db.models.base.Model"
            }
            // A model of the project, imported from its `models`.
            Some(name) => !NOT_MODELS.contains(&last) && name.split('.').rev().skip(1).any(|part| part == "models"),
            None => in_models && !base.contains('.') && !NOT_MODELS.contains(&last),
        }
    })
}

/// The options that may be added at `at` in the `Meta` of a model, and where the typed name starts.
pub fn meta_options(text: &str, path: &Path, at: usize) -> Option<(usize, Vec<(&'static str, &'static str)>)> {
    let start = text[..at].rfind('\n').map_or(0, |n| n + 1);
    let typed = text[start..at].trim_start();
    let end = text[at..].find('\n').map_or(text.len(), |n| at + n);
    if !typed.chars().all(is_word)
        || typed.starts_with(|c: char| c.is_ascii_digit())
        || !text[at..end].trim().is_empty()
    {
        return None;
    }
    let indent = at - start - typed.len();
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let line = text[..start].matches('\n').count();
    let indent_of = |line: &str| line.len() - line.trim_start().len();
    let above = |before: usize, indent: usize| {
        (0..before).rev().find(|&i| {
            let code = lines[i].trim();
            !code.is_empty() && !code.starts_with(['#', ')', ']', '}']) && indent_of(lines[i]) < indent
        })
    };
    let meta = class_on(&lines, above(line, indent)?).filter(|c| c.name == "Meta" && c.indent > 0)?;
    let model = class_on(&lines, above(meta.line, meta.indent)?)?;
    let tree = parse(text)?;
    if is_inside(&tree, at, true) {
        return None;
    }
    let all: Vec<Class> = (0..lines.len()).filter_map(|i| class_on(&lines, i)).collect();
    let in_models = path.file_name().is_some_and(|n| n == "models.py")
        || path.extension().is_some_and(|e| e == "py") && path.iter().rev().skip(1).any(|part| part == "models");
    if !is_model(&model, &all, &imports(&tree, text), in_models, 0) {
        return None;
    }
    let body = lines.iter().enumerate().skip(meta.line + 1);
    let body = body.take_while(|(_, l)| l.trim().is_empty() || indent_of(l) > meta.indent);
    let set: Vec<&str> = body
        .filter(|(i, l)| *i != line && indent_of(l) == indent)
        .filter_map(|(_, l)| l.split_once('=').map(|(name, _)| name.split(':').next().unwrap_or_default().trim()))
        .collect();
    Some((at - typed.len(), META_OPTIONS.into_iter().filter(|(name, _)| !set.contains(name)).collect()))
}
