//! Template tag libraries: those Django brings, and the tags and filters a project's `templatetags` modules register.
//! Python is only read, so names made at run time are not known.

use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Tree};

/// Django's built-in tags.
pub const TAGS: [&str; 28] = [
    "autoescape",
    "block",
    "comment",
    "csp_nonce_attr",
    "csrf_token",
    "cycle",
    "debug",
    "extends",
    "filter",
    "firstof",
    "for",
    "if",
    "ifchanged",
    "include",
    "load",
    "lorem",
    "now",
    "partial",
    "partialdef",
    "querystring",
    "regroup",
    "resetcycle",
    "spaceless",
    "templatetag",
    "url",
    "verbatim",
    "widthratio",
    "with",
];

/// Django's built-in filters.
pub const FILTERS: [&str; 58] = [
    "add",
    "addslashes",
    "capfirst",
    "center",
    "cut",
    "date",
    "default",
    "default_if_none",
    "dictsort",
    "dictsortreversed",
    "divisibleby",
    "escape",
    "escapejs",
    "escapeseq",
    "filesizeformat",
    "first",
    "floatformat",
    "force_escape",
    "get_digit",
    "iriencode",
    "join",
    "json_script",
    "last",
    "length",
    "length_is",
    "linebreaks",
    "linebreaksbr",
    "linenumbers",
    "ljust",
    "lower",
    "make_list",
    "phone2numeric",
    "pluralize",
    "pprint",
    "random",
    "rjust",
    "safe",
    "safeseq",
    "slice",
    "slugify",
    "stringformat",
    "striptags",
    "time",
    "timesince",
    "timeuntil",
    "title",
    "truncatechars",
    "truncatechars_html",
    "truncatewords",
    "truncatewords_html",
    "unordered_list",
    "upper",
    "urlencode",
    "urlize",
    "urlizetrunc",
    "wordcount",
    "wordwrap",
    "yesno",
];

/// Name, tags and filters of the libraries that come with Django.
const BUNDLED: [(&str, &[&str], &[&str]); 6] = [
    ("cache", &["cache"], &[]),
    ("humanize", &[], &["apnumber", "intcomma", "intword", "naturalday", "naturaltime", "ordinal"]),
    (
        "i18n",
        &[
            "blocktrans",
            "blocktranslate",
            "get_available_languages",
            "get_current_language",
            "get_current_language_bidi",
            "get_language_info",
            "get_language_info_list",
            "language",
            "trans",
            "translate",
        ],
        &["language_bidi", "language_name", "language_name_local", "language_name_translated"],
    ),
    ("l10n", &["localize"], &["localize", "unlocalize"]),
    ("static", &["get_media_prefix", "get_static_prefix", "static"], &[]),
    ("tz", &["get_current_timezone", "localtime", "timezone"], &["localtime", "timezone", "utc"]),
];

/// What `{% load name %}` brings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Library {
    pub name: String,
    pub tags: BTreeSet<String>,
    pub filters: BTreeSet<String>,
}

pub fn bundled() -> Vec<Library> {
    let set = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect();
    BUNDLED.iter().map(|(n, t, f)| Library { name: (*n).into(), tags: set(t), filters: set(f) }).collect()
}

/// Whether `token` of `{% load %}`, or a module of the settings' `builtins`, is the library `name`.
pub(crate) fn names_library(token: &str, name: &str) -> bool {
    token.strip_suffix(name).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

/// The name of the library a file of a `templatetags` package is of.
pub fn library_of(path: &Path) -> Option<String> {
    let mut parts = path.components().rev().map(|c| c.as_os_str().to_str().unwrap_or_default());
    let file = parts.next()?.strip_suffix(".py")?;
    let mut name = file;
    for part in parts {
        if part == "templatetags" {
            let mut chars = name.chars();
            let word = chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
                && chars.all(|c| c.is_alphanumeric() || c == '_');
            return (word && name != "__init__").then(|| name.to_owned());
        }
        name = part;
    }
    None
}

pub(crate) fn parse(text: &str) -> Option<Tree> {
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&tree_sitter_python::LANGUAGE.into()).ok()?;
    parser.parse(text, None)
}

fn each<'t>(node: Node<'t>, visit: &mut dyn FnMut(Node<'t>)) {
    visit(node);
    let mut cursor = node.walk();
    node.named_children(&mut cursor).for_each(|child| each(child, visit));
}

/// The text of a string literal without interpolation.
pub(crate) fn literal<'t>(node: Node, text: &'t str) -> Option<(&'t str, Range<usize>)> {
    if node.kind() != "string" {
        return None;
    }
    let (start, end) = (node.child(0)?, node.child(node.child_count().checked_sub(1)? as u32)?);
    let inside = start.end_byte()..end.start_byte();
    let formatted = text[start.byte_range()].contains(['f', 'F', 't', 'T', 'b', 'B']);
    (start.kind() == "string_start" && end.kind() == "string_end" && !formatted)
        .then(|| (&text[inside.clone()], inside))
}

struct Arguments<'t> {
    positional: Vec<Node<'t>>,
    named: Vec<(&'t str, Node<'t>)>,
}

impl<'t> Arguments<'t> {
    fn of(call: Option<Node<'t>>, text: &'t str) -> Self {
        let mut out = Arguments { positional: Vec::new(), named: Vec::new() };
        let Some(list) = call.and_then(|c| c.child_by_field_name("arguments")) else { return out };
        let mut cursor = list.walk();
        for child in list.named_children(&mut cursor) {
            match (child.kind(), child.child_by_field_name("name"), child.child_by_field_name("value")) {
                ("keyword_argument", Some(name), Some(value)) => out.named.push((&text[name.byte_range()], value)),
                ("comment", ..) => {}
                _ => out.positional.push(child),
            }
        }
        out
    }

    fn get(&self, at: usize, names: &[&str]) -> Option<Node<'t>> {
        let named = self.named.iter().find(|(name, _)| names.contains(name)).map(|(_, value)| *value);
        named.or_else(|| self.positional.get(at).copied())
    }
}

/// Adds the tags and filters the source `text` of a library registers.
pub fn read_library(text: &str, library: &mut Library) {
    let Some(tree) = parse(text) else { return };
    let mut registers = BTreeSet::from(["register"]);
    let mut functions = BTreeSet::new();
    each(tree.root_node(), &mut |node| match node.kind() {
        "assignment" => {
            let call = node.child_by_field_name("right").filter(|n| n.kind() == "call");
            let made = call.and_then(|c| c.child_by_field_name("function")).map(|f| &text[f.byte_range()]);
            if let Some(name) = node.child_by_field_name("left")
                && made.is_some_and(|f| f == "Library" || f.ends_with(".Library"))
            {
                registers.insert(&text[name.byte_range()]);
            }
        }
        "function_definition" => {
            functions.extend(node.child_by_field_name("name").map(|n| &text[n.byte_range()]));
        }
        _ => {}
    });
    // `register.method`, and the call it is of when there is one.
    let method = |node: Node| -> Option<&str> {
        let attribute = if node.kind() == "call" { node.child_by_field_name("function")? } else { node };
        let object = attribute.child_by_field_name("object").filter(|_| attribute.kind() == "attribute")?;
        registers.contains(&text[object.byte_range()]).then_some(())?;
        Some(&text[attribute.child_by_field_name("attribute")?.byte_range()])
    };
    each(tree.root_node(), &mut |node| {
        let found = match node.kind() {
            "decorated_definition" => {
                let function = node.child_by_field_name("definition").and_then(|d| d.child_by_field_name("name"));
                let mut cursor = node.walk();
                for decorator in node.named_children(&mut cursor).filter(|n| n.kind() == "decorator") {
                    let Some(call) = decorator.named_child(0) else { continue };
                    let Some(method) = method(call) else { continue };
                    let arguments = Arguments::of(Some(call).filter(|c| c.kind() == "call"), text);
                    let at = if method == "inclusion_tag" { usize::MAX } else { 0 };
                    let name = match arguments.get(at, &["name"]) {
                        Some(given) => literal(given, text).map(|(name, _)| name),
                        None => function.map(|f| &text[f.byte_range()]),
                    };
                    add(library, method, name);
                }
                return;
            }
            "call" if node.parent().is_none_or(|p| p.kind() != "decorator") => node,
            _ => return,
        };
        let Some(method) = method(found) else { return };
        let arguments = Arguments::of(Some(found), text);
        let own = |node: Option<Node>| {
            let name = &text[node?.byte_range()];
            functions.contains(name).then_some(name)
        };
        let string = |node: Option<Node>| literal(node?, text).map(|(name, _)| name);
        let first = arguments.positional.first().copied();
        let (function, name) = match method {
            "tag" | "filter" if first.is_some_and(|f| literal(f, text).is_some()) => {
                (arguments.get(1, &["compile_function", "filter_func", "func"]), first)
            }
            "tag" | "filter" => (first, arguments.get(usize::MAX, &["name"])),
            "simple_tag" | "simple_block_tag" => (arguments.get(0, &["func"]), arguments.get(2, &["name"])),
            "inclusion_tag" => (arguments.get(1, &["func"]), arguments.get(3, &["name"])),
            "tag_function" | "filter_function" => (arguments.get(0, &["func"]), None),
            _ => return,
        };
        let registered = if name.is_some() { string(name).filter(|_| function.is_some()) } else { own(function) };
        add(library, method, registered);
    });
}

fn add(library: &mut Library, method: &str, name: Option<&str>) {
    let Some(name) = name.filter(|n| !n.is_empty()) else { return };
    match method {
        "filter" | "filter_function" => library.filters.insert(name.to_owned()),
        "tag" | "tag_function" | "simple_tag" | "simple_block_tag" | "inclusion_tag" => {
            library.tags.insert(name.to_owned())
        }
        _ => false,
    };
}

/// A constant of a settings module, and where its name is.
#[derive(Debug, Clone, PartialEq)]
pub struct Setting {
    pub name: String,
    pub bytes: Range<usize>,
}

/// What a settings module says that templates and code use.
#[derive(Debug, Default, PartialEq)]
pub struct Settings {
    pub constants: Vec<Setting>,
    /// The modules `TEMPLATES` lists as `builtins`: loaded in every template.
    pub builtins: Vec<String>,
    pub static_dirs: Vec<PathBuf>,
    /// Where `collectstatic` copies files: not a source of them.
    pub static_root: Option<PathBuf>,
}

/// `base`: the folder `BASE_DIR` stands for.
pub fn read_settings(text: &str, base: &Path) -> Settings {
    let mut out = Settings::default();
    let Some(tree) = parse(text) else { return out };
    module_level(tree.root_node(), &mut |node| {
        let Some(left) = node.child_by_field_name("left").filter(|n| n.kind() == "identifier") else { return };
        let name = &text[left.byte_range()];
        if !(name.starts_with("__") && name.ends_with("__")) {
            out.constants.push(Setting { name: name.to_owned(), bytes: left.byte_range() });
        }
        let Some(value) = node.child_by_field_name("right") else { return };
        match name {
            "STATICFILES_DIRS" if matches!(value.kind(), "list" | "tuple") => {
                let mut cursor = value.walk();
                out.static_dirs.extend(value.named_children(&mut cursor).filter_map(|n| folder(n, text, base)));
            }
            "STATIC_ROOT" => out.static_root = folder(value, text, base),
            _ => {}
        }
    });
    each(tree.root_node(), &mut |node| {
        let key = node.child_by_field_name("key").filter(|_| node.kind() == "pair");
        if key.and_then(|k| literal(k, text)).is_some_and(|(key, _)| key == "builtins")
            && let Some(value) = node.child_by_field_name("value")
        {
            each(value, &mut |n| out.builtins.extend(literal(n, text).map(|(module, _)| module.to_owned())));
        }
    });
    out
}

/// The assignments of a module, those inside `if` and `try` too, not those of functions and classes.
fn module_level<'t>(node: Node<'t>, visit: &mut dyn FnMut(Node<'t>)) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        match child.kind() {
            "function_definition" | "class_definition" | "decorated_definition" => {}
            "assignment" => visit(child),
            _ => module_level(child, visit),
        }
    }
}

/// `"static"`, `BASE_DIR / "static"` or `os.path.join(BASE_DIR, "static")` as a folder.
fn folder(node: Node, text: &str, base: &Path) -> Option<PathBuf> {
    match node.kind() {
        "string" => literal(node, text).filter(|(s, _)| !s.is_empty()).map(|(s, _)| base.join(s)),
        "identifier" => (&text[node.byte_range()] == "BASE_DIR").then(|| base.to_path_buf()),
        "parenthesized_expression" => folder(node.named_child(0)?, text, base),
        "binary_operator" => {
            let left = folder(node.child_by_field_name("left")?, text, base)?;
            let operator = &text[node.child_by_field_name("operator")?.byte_range()];
            let right = literal(node.child_by_field_name("right")?, text)?.0;
            (operator == "/").then(|| left.join(right))
        }
        "call" => {
            let function = &text[node.child_by_field_name("function")?.byte_range()];
            let arguments = Arguments::of(Some(node), text).positional;
            let (first, rest) = arguments.split_first()?;
            match function {
                "os.path.join" | "path.join" | "join" => {
                    let start = folder(*first, text, base)?;
                    rest.iter().try_fold(start, |path, part| Some(path.join(literal(*part, text)?.0)))
                }
                "str" | "Path" if rest.is_empty() => folder(*first, text, base),
                _ => None,
            }
        }
        _ => None,
    }
}
