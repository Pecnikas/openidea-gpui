//! PyCharm's Convert to variable annotation: `x = []  # type: List[int]` becomes `x: List[int] = []`.

use crate::syntax::intentions::Ask;
use crate::syntax::python::intentions::{PythonIntention, each, line_end, line_start, slice};
use crate::syntax::rewrites::{ancestors, child_of_kind, children, innermost, is_blank, is_word, operands, rewrite};
use std::collections::HashMap;
use tree_sitter::{Node, Tree};

/// Any syntax may be used: the annotations are not evaluated.
const ANY: u32 = 99;

const BUILTINS: [&str; 13] = [
    "int",
    "float",
    "complex",
    "bool",
    "str",
    "bytes",
    "bytearray",
    "list",
    "dict",
    "set",
    "frozenset",
    "tuple",
    "object",
];
/// The ones that take type arguments since Python 3.9.
const GENERIC: [&str; 6] = ["list", "dict", "set", "frozenset", "tuple", "type"];

/// What a name is bound to.
#[derive(Clone, Copy, PartialEq)]
enum Bound {
    Typing,
    Type,
    Value,
}

type Bindings<'a> = HashMap<&'a str, Bound>;

pub(super) fn type_comment(ask: &Ask, tree: &Tree, at: usize) -> Option<PythonIntention> {
    let (text, file) = (ask.text, &ask.style.python);
    let minor = if file.is_stub || postponed(tree.root_node(), text) { ANY } else { file.minor };
    // Python 3.6 added variable annotations.
    if (1..6).contains(&minor) {
        return None;
    }
    let (statement, comment) = commented_assignment(tree, text, at)?;
    let (target, value) = (statement.child_by_field_name("left")?, statement.child_by_field_name("right")?);
    let assign = child_of_kind(statement, "=")?;
    // Chained and unpacked targets take no annotation.
    if statement.has_error()
        || statement.parent().is_none_or(|p| p.kind() != "expression_statement")
        || statement.child_by_field_name("type").is_some()
        || value.kind() == "assignment"
        || !matches!(target.kind(), "identifier" | "attribute")
    {
        return None;
    }
    let (written, rest) = split_comment(slice(text, comment))?;
    if written.strip_prefix("ignore").is_some_and(|after| !after.starts_with(is_word)) {
        return None;
    }
    let code = format!("({written})");
    let grammar = ask.syntax.grammar(&crate::syntax::LanguageId::new("python"))?;
    let parsed = crate::syntax::parse(&grammar.language, &code, None)?;
    let parsed = one_type(parsed.root_node(), &code)?;
    let scope = ancestors(statement)
        .skip(1)
        .find(|n| matches!(n.kind(), "function_definition" | "class_definition" | "lambda" | "module"))?;
    if target.kind() == "identifier"
        && (declared_global(scope, slice(text, target), text) || becomes_field(scope, value, text))
    {
        return None;
    }
    let mut annotation = written.to_owned();
    if needs_quotes(tree, scope, target, &code, parsed, minor, text) {
        let quote = if written.contains('"') { '\'' } else { '"' };
        if written.contains([quote, '\\']) {
            return None;
        }
        annotation = format!("{quote}{written}{quote}");
    }
    let before = if assign.start_byte() == target.end_byte() { " " } else { "" };
    let after = if assign.end_byte() == value.start_byte() { " " } else { "" };
    // Before Python 3.8, `x: T = 1, 2` is a syntax error.
    let (open, close) = if value.kind() == "expression_list" { ("(", ")") } else { ("", "") };
    let end = statement.end_byte();
    let mut edits = vec![(target.end_byte()..target.end_byte(), format!(": {annotation}{before}"))];
    edits.push((value.start_byte()..value.start_byte(), format!("{after}{open}")));
    if rest == 0 {
        edits.push((end..comment.end_byte(), close.to_owned()));
    } else {
        edits.push((end..end, close.to_owned()));
        edits.push((comment.start_byte()..comment.end_byte() - rest, String::new()));
    }
    edits.retain(|(range, insert)| !range.is_empty() || !insert.is_empty());
    Some(rewrite("Convert to variable annotation", edits, at))
}

/// Whether `from __future__ import annotations` is in the file.
fn postponed(root: Node, text: &str) -> bool {
    children(root).into_iter().filter(|n| n.kind() == "future_import_statement").any(|statement| {
        operands(statement).into_iter().any(|name| match name.kind() {
            "aliased_import" => name.child_by_field_name("name").is_some_and(|n| slice(text, n) == "annotations"),
            _ => slice(text, name) == "annotations",
        })
    })
}

/// The assignment the caret is in or after, on the same line, and the comment that ends its line.
fn commented_assignment<'t>(tree: &'t Tree, text: &str, at: usize) -> Option<(Node<'t>, Node<'t>)> {
    let line = line_start(text, at);
    let next = at + text[at..].len() - text[at..].trim_start_matches([' ', '\t']).len();
    let around = [innermost(tree, at, false), innermost(tree, next, true)];
    let enclosing = |kind: &str| {
        around.iter().flatten().find_map(|n| ancestors(*n).find(|a| a.kind() == kind && a.end_byte() >= line))
    };
    let statement = match enclosing("assignment") {
        Some(statement) => statement,
        None => {
            let start = enclosing("comment")?.start_byte();
            let end = line + text.get(line..start)?.trim_end().len();
            if end == line {
                return None;
            }
            ancestors(innermost(tree, end, false)?).find(|n| n.kind() == "assignment" && n.end_byte() == end)?
        }
    };
    let last = line_end(text, statement.end_byte());
    let comment = innermost(tree, last, false).filter(|n| n.kind() == "comment")?;
    let gap = text.get(statement.end_byte()..comment.start_byte())?;
    is_blank(gap).then_some((statement, comment))
}

/// The type in `# type: T`, and the length of the comment after it.
fn split_comment(comment: &str) -> Option<(&str, usize)> {
    let blanks = [' ', '\t'];
    let own = comment.strip_prefix('#')?.trim_start_matches(blanks).strip_prefix("type:")?.trim_start_matches(blanks);
    let mut quote = None;
    let mut end = own.len();
    for (i, c) in own.char_indices() {
        match quote {
            Some(q) if q == c => quote = None,
            Some(_) => {}
            None if matches!(c, '"' | '\'') => quote = Some(c),
            None if c == '#' => {
                end = i;
                break;
            }
            None => {}
        }
    }
    let written = own[..end].trim();
    (quote.is_none() && !written.is_empty()).then_some((written, own.len() - end))
}

/// The parentheses of `(type)`, when there is one type in them.
fn one_type<'t>(root: Node<'t>, code: &str) -> Option<Node<'t>> {
    let [statement] = children(root)[..] else { return None };
    let [parens] = operands(statement)[..] else { return None };
    if root.has_error() || parens.kind() != "parenthesized_expression" || parens.end_byte() != code.len() {
        return None;
    }
    let mut valid = matches!(
        operands(parens).first()?.kind(),
        "identifier" | "attribute" | "subscript" | "string" | "none" | "binary_operator" | "parenthesized_expression"
    );
    each(parens, &mut |n| {
        valid &= match n.kind() {
            "binary_operator" => child_of_kind(n, "|").is_some(),
            // The minus of `Literal[-1]`.
            "unary_operator" => child_of_kind(n, "-").is_some(),
            "identifier"
            | "attribute"
            | "subscript"
            | "string"
            | "none"
            | "true"
            | "false"
            | "integer"
            | "float"
            | "ellipsis"
            | "list"
            | "tuple"
            | "parenthesized_expression" => true,
            _ => !n.is_named(),
        };
        n.kind() != "string"
    });
    valid.then_some(parens)
}

/// Whether `name` is declared `global` or `nonlocal` in `scope` itself, where annotating it is a syntax error.
fn declared_global(scope: Node, name: &str, text: &str) -> bool {
    let Some(body) = scope.child_by_field_name("body") else { return false };
    let mut found = false;
    each(body, &mut |n| match n.kind() {
        "function_definition" | "class_definition" | "lambda" => false,
        "global_statement" | "nonlocal_statement" => {
            found |= operands(n).into_iter().any(|declared| slice(text, declared) == name);
            false
        }
        _ => true,
    });
    found
}

/// Whether annotating a name of class `scope` makes it a field, as in a dataclass.
fn becomes_field(scope: Node, value: Node, text: &str) -> bool {
    if scope.kind() != "class_definition" {
        return false;
    }
    let bases = scope.child_by_field_name("superclasses").map_or("", |bases| slice(text, bases));
    if bases.split(|c| !is_word(c)).any(|word| matches!(word, "NamedTuple" | "Struct")) {
        return true;
    }
    if scope.parent().is_none_or(|p| p.kind() != "decorated_definition") {
        return false;
    }
    // `x = attr.ib()` is a field already, and `attr.ib(type=int)` takes no annotation.
    let code = slice(text, value);
    let called = code.strip_prefix("attrs.").or_else(|| code.strip_prefix("attr.")).unwrap_or(code);
    let field = ["ib(", "attrib(", "field("].iter().any(|call| called.starts_with(call));
    let typed = code
        .match_indices("type")
        .any(|(i, word)| !code[..i].ends_with(is_word) && code[i + word.len()..].trim_start().starts_with('='));
    !field || typed
}

fn is_typing(module: &str) -> bool {
    matches!(module, "typing" | "typing_extensions")
}

/// Adds what the statements of `body` before `end` bind for certain: not what is under `if TYPE_CHECKING:`.
fn bind<'a>(body: Node, end: usize, bound: &mut Bindings<'a>, text: &'a str) {
    for node in children(body).into_iter().take_while(|n| n.end_byte() <= end) {
        let name = node.child_by_field_name("name").map(|n| slice(text, n));
        match node.kind() {
            "decorated_definition" | "expression_statement" => bind(node, end, bound, text),
            "try_statement" => {
                // Only what every branch binds: `except ImportError: pass` leaves the name out.
                let blocks = children(node).into_iter().filter_map(|part| match part.kind() {
                    "block" => Some(part),
                    _ => child_of_kind(part, "block"),
                });
                let mut branches = blocks.map(|block| {
                    let mut own = Bindings::new();
                    bind(block, end, &mut own, text);
                    own
                });
                let first = branches.next().unwrap_or_default();
                let others: Vec<Bindings> = branches.collect();
                for (name, kind) in first {
                    if others.iter().all(|other| other.contains_key(name)) {
                        let types = others.iter().all(|other| other[name] != Bound::Value);
                        bound.insert(name, if types { kind } else { Bound::Value });
                    }
                }
            }
            "import_statement" | "import_from_statement" => {
                let module = node.child_by_field_name("module_name");
                let mut cursor = node.walk();
                for imported in node.children_by_field_name("name", &mut cursor) {
                    let alias = imported.child_by_field_name("alias").map(|n| slice(text, n));
                    let path = slice(text, imported.child_by_field_name("name").unwrap_or(imported));
                    let typing = is_typing(module.map_or(path, |m| slice(text, m)));
                    let name = alias.unwrap_or_else(|| path.split('.').next().unwrap_or(path));
                    bound.insert(name, if typing { Bound::Typing } else { Bound::Type });
                }
            }
            "class_definition" => bound.extend(name.map(|n| (n, Bound::Type))),
            "function_definition" => bound.extend(name.map(|n| (n, Bound::Value))),
            "type_alias_statement" => {
                let name = operands(node).first().map(|n| slice(text, *n));
                bound.extend(name.map(|n| (n.split('[').next().unwrap_or(n), Bound::Type)));
            }
            "assignment" => {
                let (target, value) = (node.child_by_field_name("left"), node.child_by_field_name("right"));
                if let (Some(target), Some(value)) = (target.filter(|t| t.kind() == "identifier"), value) {
                    // `A = int`, `A = List[int]` or `A = NewType("A", int)`, but not `A = None`.
                    let kind = match value.kind() {
                        "identifier" | "attribute" | "subscript" | "call" => Bound::Type,
                        _ => Bound::Value,
                    };
                    bound.insert(slice(text, target), kind);
                }
            }
            "delete_statement" => each(node, &mut |n| {
                if n.kind() == "identifier" {
                    bound.insert(slice(text, n), Bound::Value);
                }
                matches!(n.kind(), "delete_statement" | "expression_list")
            }),
            _ => {}
        }
    }
}

/// The Python 3 minor version that evaluating the type in `parsed` needs.
fn minor_needed(parsed: Node, code: &str) -> u32 {
    let mut needed = 0;
    each(parsed, &mut |n| {
        let generic = || n.child_by_field_name("value").is_some_and(|v| GENERIC.contains(&slice(code, v)));
        match n.kind() {
            "binary_operator" => needed = 10,
            "subscript" if generic() => needed = needed.max(9),
            _ => {}
        }
        true
    });
    needed
}

/// Whether the type `code`, as an annotation of `target` in `scope`, may raise an error when Python evaluates it, which
/// it never did with the comment.
fn needs_quotes(tree: &Tree, scope: Node, target: Node, code: &str, parsed: Node, minor: u32, text: &str) -> bool {
    // Python 3.14 evaluates annotations only on demand.
    if scope.kind() == "function_definition" || minor >= 14 {
        return false;
    }
    if minor_needed(parsed, code) > minor {
        return true;
    }
    let mut bound = Bindings::new();
    // The locals of a function around the class may hide the module's names.
    if !ancestors(scope).any(|n| n.kind() == "function_definition") {
        bind(tree.root_node(), target.start_byte(), &mut bound, text);
    }
    let class = scope.child_by_field_name("body").filter(|_| scope.kind() == "class_definition");
    if let Some(body) = class {
        bind(body, target.start_byte(), &mut bound, text);
    }
    // The value is assigned first, so `date = None  # type: date` would read None.
    bound.insert(slice(text, target), Bound::Value);
    let kind = |name: &str| match bound.get(name) {
        Some(Bound::Value) => None,
        Some(kind) => Some(*kind),
        None => BUILTINS.contains(&name).then_some(Bound::Typing),
    };
    let mut quotes = false;
    each(parsed, &mut |n| {
        let own = slice(code, n);
        let attribute = n.parent().is_some_and(|p| p.child_by_field_name("attribute") == Some(n));
        quotes |= match n.kind() {
            // `hashlib._Hash` is only in the stubs.
            "identifier" if attribute => own.starts_with('_'),
            // In a class, `__A` reads `_C__A`.
            "identifier" => kind(own).is_none() || (class.is_some() && own.starts_with("__")),
            // `int | "A"` is an error.
            "binary_operator" => operands(n).iter().any(|side| side.kind() == "string"),
            // `C[int]` is one when only the stubs of `C` make it generic.
            "subscript" => kind(own.split(|c| !is_word(c)).next().unwrap_or_default()) == Some(Bound::Type),
            _ => false,
        };
        !quotes && n.kind() != "string"
    });
    quotes
}
