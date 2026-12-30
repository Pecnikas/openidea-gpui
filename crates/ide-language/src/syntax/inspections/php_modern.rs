//! PhpStorm's inspections for calls and expressions that newer PHP spells shorter. Each needs a language level, only
//! global functions with plain arguments count, and code with a comment or an error in it is left alone.

use super::Finding;
use super::php::{has_comment, walk};
use crate::syntax::intentions::{Ask, Intention};
use crate::syntax::rewrites::{all_children, ancestors, children, ends_in_word, starts_with_word};
use tree_sitter::Node;

type Values = Vec<(&'static str, String)>;

/// What a rule finds: the text that replaces the node, and what is said about it.
struct Rewrite<'t> {
    node: Node<'t>,
    insert: String,
    message: (&'static str, Values),
    fix: (&'static str, Values),
}

fn source<'a>(ask: &Ask<'a>, node: Node) -> &'a str {
    &ask.text[node.byte_range()]
}

/// The language level of the project; without one everything is allowed.
pub(super) fn level_allows(ask: &Ask, least: f32) -> bool {
    ask.style.php_level.as_deref().and_then(|l| l.parse::<f32>().ok()).is_none_or(|level| level >= least)
}

fn report<'t>(
    ask: &Ask<'t>,
    out: &mut Vec<Finding>,
    producer: &'static str,
    least: f32,
    find: impl Fn(Node<'t>) -> Option<Rewrite<'t>>,
) {
    if !level_allows(ask, least) {
        return;
    }
    walk(ask, &mut |node| {
        if let Some(Rewrite { node, mut insert, message, fix }) = find(node) {
            let range = node.byte_range();
            // `return(int) 5` → `return 5`
            if ends_in_word(&ask.text[..range.start]) && starts_with_word(&insert) {
                insert.insert(0, ' ');
            }
            let caret = range.start + insert.len();
            let fix = Intention {
                title: fix.0.into(),
                values: fix.1,
                edits: vec![(range.clone(), insert)],
                select: caret..caret,
                also: None,
                copy: None,
            };
            out.push(Finding {
                producer,
                reach: range.clone(),
                range,
                message: message.0.into(),
                values: message.1,
                fixes: vec![fix],
            });
        }
        true
    });
}

pub(super) fn is_clean(node: Node) -> bool {
    !node.has_error() && !has_comment(node)
}

/// The global function `call` calls (`strpos` or `\strpos`), in lower case.
fn callee(ask: &Ask, call: Node) -> Option<String> {
    let name = call.child_by_field_name("function").filter(|_| call.kind() == "function_call_expression")?;
    if !matches!(name.kind(), "name" | "qualified_name") {
        return None;
    }
    let name = source(ask, name);
    let name = name.strip_prefix('\\').unwrap_or(name);
    (!name.contains('\\')).then(|| name.to_ascii_lowercase())
}

/// The arguments of a call without comments and errors; `None` with a spread, named or missing one.
fn arguments(call: Node) -> Option<Vec<Node>> {
    let list = call.child_by_field_name("arguments").filter(|_| is_clean(call))?;
    all_children(list)
        .into_iter()
        .filter(Node::is_named)
        .map(|argument| match all_children(argument)[..] {
            [value] if argument.kind() == "argument" && value.is_named() && value.kind() != "variadic_unpacking" => {
                Some(value)
            }
            _ => None,
        })
        .collect()
}

/// The leaves of `node`, so that `$a[ 'k' ]` and `$a['k']` are the same.
pub(super) fn tokens<'a>(ask: &Ask<'a>, node: Node) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut stack = vec![node];
    while let Some(node) = stack.pop() {
        let children = all_children(node);
        if children.is_empty() {
            out.push(source(ask, node));
        }
        stack.extend(children.into_iter().rev());
    }
    out
}

/// Whether reading `node` twice is the same as reading it once.
pub(in crate::syntax) fn is_pure(node: Node) -> bool {
    let impure = node.kind().ends_with("call_expression")
        || matches!(
            node.kind(),
            "object_creation_expression"
                | "update_expression"
                | "assignment_expression"
                | "augmented_assignment_expression"
                | "reference_assignment_expression"
        );
    !impure && all_children(node).into_iter().all(is_pure)
}

fn is_string(node: Node) -> bool {
    matches!(node.kind(), "string" | "encapsed_string")
}

/// The length in bytes of a string literal whose text is what it says.
fn literal_length(literal: &str) -> Option<usize> {
    if let Some(body) = literal.strip_prefix('\'').and_then(|l| l.strip_suffix('\'')) {
        return Some(body.replace("\\\\", "\\").replace("\\'", "'").len());
    }
    let body = literal.strip_prefix('"')?.strip_suffix('"')?;
    (!body.contains(['\\', '$'])).then_some(body.len())
}

fn integer(ask: &Ask, node: Node) -> Option<usize> {
    let digits = source(ask, node).replace('_', "");
    // `010` is eight.
    let decimal = digits == "0" || !digits.starts_with('0');
    digits.parse().ok().filter(|_| node.kind() == "integer" && decimal)
}

/// `a op b` as its three parts.
fn binary<'a, 't>(ask: &Ask<'a>, node: Node<'t>) -> Option<(Node<'t>, &'a str, Node<'t>)> {
    let field = |name| node.child_by_field_name(name).filter(|_| node.kind() == "binary_expression");
    Some((field("left")?, source(ask, field("operator")?), field("right")?))
}

/// The operand of `op x`.
fn unary<'t>(ask: &Ask, node: Node<'t>, op: &str) -> Option<Node<'t>> {
    let [sign, operand] = children(node)[..] else { return None };
    (node.kind() == "unary_op_expression" && source(ask, sign) == op).then_some(operand)
}

/// `a ? b : c` as its three parts; `None` for `a ?: c`.
fn ternary<'t>(node: Node<'t>) -> Option<[Node<'t>; 3]> {
    if node.kind() != "conditional_expression" || !is_clean(node) {
        return None;
    }
    let [condition, _, yes, _, no] = all_children(node)[..] else { return None };
    Some([condition, yes, no])
}

/// `strpos($h, $n) !== false` and the like are `str_contains`, `str_starts_with` and `str_ends_with`.
pub(super) fn str_functions(ask: &Ask, out: &mut Vec<Finding>) {
    report(ask, out, "php-str-functions", 8.0, |node| {
        let (left, op, right) = binary(ask, node).filter(|b| matches!(b.1, "===" | "!=="))?;
        let (call, other) = if left.kind() == "function_call_expression" { (left, right) } else { (right, left) };
        let name = callee(ask, call).filter(|n| n == "strpos" || n == "substr")?;
        let arguments = arguments(call).filter(|_| is_clean(node))?;
        let same = op == "===";
        let (function, needle, negated) = match (&*name, &arguments[..]) {
            ("strpos", [_, needle]) if other.kind() == "boolean" => {
                let to_false = source(ask, other).eq_ignore_ascii_case("false");
                to_false.then_some(("str_contains", *needle, same))?
            }
            ("strpos", [_, needle]) if integer(ask, other) == Some(0) => ("str_starts_with", *needle, !same),
            ("substr", [_, from, rest @ ..]) => {
                let length = is_string(other).then(|| literal_length(source(ask, other))).flatten();
                let length = length.filter(|l| *l > 0);
                match rest {
                    [] if length.is_some() && unary(ask, *from, "-").and_then(|n| integer(ask, n)) == length => {
                        ("str_ends_with", other, !same)
                    }
                    [count] if integer(ask, *from) == Some(0) => {
                        let measured = callee(ask, *count).is_some_and(|c| c == "strlen")
                            && other.kind() == "variable_name"
                            && matches!(self::arguments(*count)?[..], [n] if tokens(ask, n) == tokens(ask, other));
                        let counted = length.is_some() && integer(ask, *count) == length;
                        (measured || counted).then_some(("str_starts_with", other, !same))?
                    }
                    _ => return None,
                }
            }
            _ => return None,
        };
        let root = if source(ask, call).starts_with('\\') { "\\" } else { "" };
        let not = if negated { "!" } else { "" };
        let insert = format!("{not}{root}{function}({}, {})", source(ask, arguments[0]), source(ask, needle));
        Some(Rewrite {
            node,
            insert,
            message: ("'{old}()' can be replaced with '{new}()'", vec![("old", name), ("new", function.into())]),
            fix: ("Replace with '{new}'", vec![("new", format!("{function}()"))]),
        })
    });
}

/// `dirname(__FILE__)` is `__DIR__`.
pub(super) fn dirname_file(ask: &Ask, out: &mut Vec<Finding>) {
    report(ask, out, "php-dirname-file", 5.3, |node| {
        callee(ask, node).filter(|n| n == "dirname")?;
        let arguments = arguments(node)?;
        let (file, levels) = match arguments[..] {
            [file] => (file, 1),
            [file, levels] => (file, integer(ask, levels).filter(|l| *l > 0)?),
            _ => return None,
        };
        if file.kind() != "name" || !source(ask, file).eq_ignore_ascii_case("__FILE__") {
            return None;
        }
        let name = source(ask, node.child_by_field_name("function")?);
        let insert = match levels {
            1 => "__DIR__".to_owned(),
            2 => format!("{name}(__DIR__)"),
            _ => format!("{name}(__DIR__, {})", levels - 1),
        };
        Some(Rewrite {
            node,
            insert,
            message: ("'dirname(__FILE__)' can be replaced with '__DIR__'", Vec::new()),
            fix: ("Replace with '{new}'", vec![("new", "__DIR__".into())]),
        })
    });
}

/// `isset($a) ? $a : $b` is `$a ?? $b`.
pub(super) fn isset_coalesce(ask: &Ask, out: &mut Vec<Finding>) {
    report(ask, out, "php-isset-coalesce", 7.0, |node| {
        let [condition, yes, no] = ternary(node)?;
        let negated = unary(ask, condition, "!");
        let call = negated.unwrap_or(condition);
        callee(ask, call).filter(|n| n == "isset")?;
        let [asked] = arguments(call)?[..] else { return None };
        let (value, fallback) = if negated.is_some() { (no, yes) } else { (yes, no) };
        if tokens(ask, value) != tokens(ask, asked) {
            return None;
        }
        let loose = fallback.kind() == "conditional_expression"
            || binary(ask, fallback).is_some_and(|b| matches!(&*b.1.to_ascii_lowercase(), "and" | "or" | "xor"));
        let right = source(ask, fallback);
        let right = if loose { format!("({right})") } else { right.to_owned() };
        Some(Rewrite {
            node,
            insert: format!("{} ?? {right}", source(ask, asked)),
            message: ("'isset' can be replaced with '??'", Vec::new()),
            fix: ("Replace with '{new}'", vec![("new", "??".into())]),
        })
    });
}

/// Operands a cast or `=== null` can stand beside without parentheses.
fn is_tight(node: Node) -> bool {
    matches!(
        node.kind(),
        "variable_name"
            | "member_access_expression"
            | "nullsafe_member_access_expression"
            | "subscript_expression"
            | "function_call_expression"
            | "member_call_expression"
            | "nullsafe_member_call_expression"
            | "scoped_call_expression"
            | "scoped_property_access_expression"
            | "class_constant_access_expression"
            | "parenthesized_expression"
            | "name"
            | "qualified_name"
            | "string"
            | "encapsed_string"
            | "integer"
            | "float"
            | "boolean"
            | "array_creation_expression"
    )
}

fn in_parentheses(ask: &Ask, node: Node, tight: bool) -> String {
    if tight { source(ask, node).to_owned() } else { format!("({})", source(ask, node)) }
}

/// Whether a comparison can take the place of `node` without parentheses.
fn takes_comparison(ask: &Ask, node: Node) -> bool {
    let Some(parent) = node.parent() else { return false };
    match parent.kind() {
        "expression_statement"
        | "return_statement"
        | "echo_statement"
        | "argument"
        | "parenthesized_expression"
        | "array_element_initializer"
        | "match_condition_list"
        | "match_conditional_expression"
        | "match_default_expression"
        | "assignment_expression"
        | "conditional_expression"
        | "arrow_function" => true,
        "binary_expression" => binary(ask, parent)
            .is_some_and(|b| matches!(&*b.1.to_ascii_lowercase(), "&&" | "||" | "and" | "or" | "xor")),
        _ => false,
    }
}

/// `is_null($x)` is `$x === null`.
pub(super) fn is_null(ask: &Ask, out: &mut Vec<Finding>) {
    report(ask, out, "php-is-null", 0.0, |call| {
        callee(ask, call).filter(|n| n == "is_null")?;
        let [argument] = arguments(call)?[..] else { return None };
        let negated = call.parent().filter(|p| unary(ask, *p, "!") == Some(call));
        let (node, op) = negated.map_or((call, "==="), |p| (p, "!=="));
        let comparison = format!("{} {op} null", in_parentheses(ask, argument, is_tight(argument)));
        let values = || vec![("new", format!("{op} null"))];
        Some(Rewrite {
            node,
            insert: if takes_comparison(ask, node) { comparison } else { format!("({comparison})") },
            message: ("'is_null(...)' can be replaced with '{new}'", values()),
            fix: ("Replace with '{new}'", values()),
        })
    });
}

/// Whether `node` is in a method, closures in it included.
fn in_method(node: Node) -> bool {
    let around = ancestors(node).skip(1).find(|n| matches!(n.kind(), "function_definition" | "method_declaration"));
    around.is_some_and(|n| n.kind() == "method_declaration")
}

/// `get_class($this)` is `static::class`.
pub(super) fn get_class(ask: &Ask, out: &mut Vec<Finding>) {
    report(ask, out, "php-get-class", 5.5, |node| {
        callee(ask, node).filter(|n| n == "get_class")?;
        let insert = match arguments(node)?[..] {
            [] if in_method(node) => "self::class".to_owned(),
            [object] if object.kind() == "variable_name" => match source(ask, object) {
                "$this" => in_method(node).then(|| "static::class".to_owned())?,
                name => level_allows(ask, 8.0).then(|| format!("{name}::class"))?,
            },
            _ => return None,
        };
        let values = || vec![("new", insert.clone())];
        Some(Rewrite {
            node,
            message: ("'get_class()' can be replaced with '{new}'", values()),
            fix: ("Replace with '{new}'", values()),
            insert,
        })
    });
}

/// `intval($x)` is `(int) $x`.
pub(super) fn type_cast(ask: &Ask, out: &mut Vec<Finding>) {
    report(ask, out, "php-type-cast", 0.0, |node| {
        let name = callee(ask, node)?;
        let ty = match &*name {
            "intval" => "int",
            "floatval" | "doubleval" => "float",
            "strval" => "string",
            "boolval" => "bool",
            _ => return None,
        };
        let [argument] = arguments(node)?[..] else { return None };
        let tight = is_tight(argument) || matches!(argument.kind(), "cast_expression" | "unary_op_expression");
        let cast = format!("({ty}) {}", in_parentheses(ask, argument, tight));
        // What binds tighter than a cast would take the argument alone.
        let operand = node.parent().is_some_and(|p| {
            p.child(0) == Some(node)
                && (binary(ask, p).is_some_and(|b| b.1 == "**")
                    || p.kind().ends_with("call_expression")
                    || p.kind().ends_with("access_expression")
                    || p.kind() == "subscript_expression")
        });
        Some(Rewrite {
            node,
            insert: if operand { format!("({cast})") } else { cast },
            message: ("'{old}()' can be replaced with a '({type})' cast", vec![("old", name), ("type", ty.into())]),
            fix: ("Replace with '({type})' cast", vec![("type", ty.into())]),
        })
    });
}

fn is_place(node: Node) -> bool {
    matches!(
        node.kind(),
        "variable_name" | "member_access_expression" | "subscript_expression" | "scoped_property_access_expression"
    )
}

/// `$x = $x + 1` is `$x += 1`.
pub(super) fn combined_assignment(ask: &Ask, out: &mut Vec<Finding>) {
    report(ask, out, "php-combined-assignment", 0.0, |node| {
        let [target, equals, value] = all_children(node)[..] else { return None };
        if node.kind() != "assignment_expression" || source(ask, equals) != "=" || !is_place(target) {
            return None;
        }
        let (mut left, op, _) = binary(ask, value)?;
        let combines = matches!(op, "+" | "-" | "*" | "/" | "%" | "**" | "." | "&" | "|" | "^" | "<<" | ">>" | "??");
        if !combines || (op == "??" && !level_allows(ask, 7.4)) || !is_clean(node) || !is_pure(target) {
            return None;
        }
        let same = tokens(ask, target);
        // `$s . 'a' . 'b'` is `$s . ('a' . 'b')`, which only holds for `.`.
        while tokens(ask, left) != same {
            left = binary(ask, left).filter(|b| op == "." && b.1 == op)?.0;
        }
        let operator = left.parent()?.child_by_field_name("operator")?;
        let rest = ask.text[operator.end_byte()..value.end_byte()].trim();
        let values = || vec![("new", format!("{op}="))];
        Some(Rewrite {
            node,
            insert: format!("{} {op}= {rest}", source(ask, target)),
            message: ("Assignment can be replaced with '{new}'", values()),
            fix: ("Replace with '{new}'", values()),
        })
    });
}

const ALIASES: &[(&str, &str)] = &[
    ("sizeof", "count"),
    ("join", "implode"),
    ("chop", "rtrim"),
    ("is_integer", "is_int"),
    ("is_long", "is_int"),
    ("is_double", "is_float"),
    ("is_writeable", "is_writable"),
    ("key_exists", "array_key_exists"),
    ("fputs", "fwrite"),
    ("strchr", "strstr"),
    ("pos", "current"),
    ("ini_alter", "ini_set"),
    ("show_source", "highlight_file"),
    ("diskfreespace", "disk_free_space"),
];

/// `sizeof($a)` is `count($a)`: only the name changes.
pub(super) fn alias_function(ask: &Ask, out: &mut Vec<Finding>) {
    report(ask, out, "php-alias-function", 0.0, |call| {
        let alias = callee(ask, call)?;
        let (_, function) = *ALIASES.iter().find(|(a, _)| *a == alias)?;
        // Its arguments change places first.
        if separator_last(ask, call).is_some() {
            return None;
        }
        let name = call.child_by_field_name("function")?;
        let node = if name.kind() == "name" { name } else { *all_children(name).last()? };
        Some(Rewrite {
            node,
            insert: function.into(),
            message: ("'{old}()' is an alias of '{new}()'", vec![("old", alias), ("new", function.into())]),
            fix: ("Replace with '{new}'", vec![("new", format!("{function}()"))]),
        })
    });
}

/// `$a ? $a : $b` is `$a ?: $b`.
pub(super) fn short_ternary(ask: &Ask, out: &mut Vec<Finding>) {
    report(ask, out, "php-short-ternary", 5.3, |node| {
        let [condition, yes, no] = ternary(node)?;
        if !is_pure(condition) || tokens(ask, condition) != tokens(ask, yes) {
            return None;
        }
        let right = in_parentheses(ask, no, no.kind() != "conditional_expression");
        Some(Rewrite {
            node,
            insert: format!("{} ?: {right}", source(ask, condition)),
            message: ("Ternary can be replaced with '{new}'", vec![("new", "?:".into())]),
            fix: ("Replace with '{new}'", vec![("new", "?:".into())]),
        })
    });
}

pub(super) fn cast_type(name: &str) -> Option<&'static str> {
    Some(match &*name.trim().to_ascii_lowercase() {
        "int" | "integer" => "int",
        "float" | "double" => "float",
        "string" | "binary" => "string",
        "bool" | "boolean" => "bool",
        "array" => "array",
        _ => return None,
    })
}

/// The type of `node` as its syntax says it: that of a cast or a literal.
pub(super) fn own_type(ask: &Ask, node: Node) -> Option<&'static str> {
    Some(match node.kind() {
        "cast_expression" => cast_type(source(ask, node.child_by_field_name("type")?))?,
        "integer" => "int",
        "float" => "float",
        "string" | "encapsed_string" => "string",
        "boolean" => "bool",
        "array_creation_expression" => "array",
        _ => return None,
    })
}

/// `(int) (int) $x` and `(int) 5`.
pub(super) fn redundant_cast(ask: &Ask, out: &mut Vec<Finding>) {
    report(ask, out, "php-redundant-cast", 0.0, |node| {
        let ty = own_type(ask, node).filter(|_| node.kind() == "cast_expression" && is_clean(node))?;
        let value = node.child_by_field_name("value")?;
        let mut inner = value;
        while inner.kind() == "parenthesized_expression" {
            inner = inner.named_child(0)?;
        }
        (own_type(ask, inner) == Some(ty)).then(|| Rewrite {
            node,
            insert: source(ask, value).into(),
            message: ("Redundant '({type})' cast", vec![("type", ty.into())]),
            fix: ("Remove redundant cast", Vec::new()),
        })
    });
}

/// Whether the code may need `$this`, which a static closure does not have; an included file and a method of the
/// class or its parent may.
fn uses_this(ask: &Ask, node: Node) -> bool {
    let own = match node.kind() {
        "variable_name" => source(ask, node).eq_ignore_ascii_case("$this"),
        "scoped_call_expression" => node.child_by_field_name("scope").is_some_and(|s| s.kind() == "relative_scope"),
        kind => kind.starts_with("include_") || kind.starts_with("require_"),
    };
    own || all_children(node).into_iter().any(|n| uses_this(ask, n))
}

/// `function () {…}` that never reads `$this` can be static.
pub(super) fn static_closure(ask: &Ask, out: &mut Vec<Finding>) {
    report(ask, out, "php-static-closure", 5.4, |closure| {
        let node = closure.child(0).filter(|k| matches!(k.kind(), "function" | "fn"))?;
        if !matches!(closure.kind(), "anonymous_function" | "arrow_function")
            || !is_clean(closure)
            || uses_this(ask, closure)
        {
            return None;
        }
        Some(Rewrite {
            node,
            insert: format!("static {}", source(ask, node)),
            message: ("Closure does not use '$this' and can be static", Vec::new()),
            fix: ("Make closure static", Vec::new()),
        })
    });
}

/// `$a !== null ? $a->b() : null` is `$a?->b()`.
pub(super) fn nullsafe(ask: &Ask, out: &mut Vec<Finding>) {
    report(ask, out, "php-nullsafe", 8.0, |node| {
        let [condition, yes, no] = ternary(node)?;
        let (left, op, right) = binary(ask, condition)?;
        let null = |n: Node| n.kind() == "null";
        let (value, empty) = match op {
            "!==" => (yes, no),
            "===" => (no, yes),
            _ => return None,
        };
        let subject = if null(right) { left } else { Some(right).filter(|_| null(left))? };
        if !null(empty) || !is_place(subject) || !is_pure(subject) {
            return None;
        }
        let same = tokens(ask, subject);
        let mut at = value;
        let arrow = loop {
            at = match at.kind() {
                "function_call_expression" | "subscript_expression" => at.child(0)?,
                "member_access_expression"
                | "member_call_expression"
                | "nullsafe_member_access_expression"
                | "nullsafe_member_call_expression" => {
                    let object = at.child_by_field_name("object")?;
                    if tokens(ask, object) == same {
                        break object.next_sibling().filter(|a| a.kind() == "->")?;
                    }
                    object
                }
                _ => return None,
            };
        };
        let (before, after) = (value.start_byte()..arrow.start_byte(), arrow.end_byte()..value.end_byte());
        Some(Rewrite {
            node,
            insert: format!("{}?->{}", &ask.text[before], &ask.text[after]),
            message: ("Ternary can be replaced with '{new}'", vec![("new", "?->".into())]),
            fix: ("Replace with '{new}'", vec![("new", "?->".into())]),
        })
    });
}

fn is_identifier(name: &str) -> bool {
    let letter = |c: char| c.is_ascii_alphabetic() || c == '_' || !c.is_ascii();
    name.starts_with(letter) && name.chars().all(|c| letter(c) || c.is_ascii_digit())
}

/// The text of a string literal without escapes and variables.
fn plain_string<'a>(ask: &Ask<'a>, node: Node) -> Option<&'a str> {
    let literal = source(ask, node);
    let quote = literal.chars().next().filter(|_| is_string(node))?;
    let body = literal.strip_prefix(quote)?.strip_suffix(quote)?;
    (!body.contains('\\') && (quote == '\'' || !body.contains('$'))).then_some(body)
}

/// A name from a string: such a one is always fully qualified.
fn qualified(ask: &Ask, name: &str) -> Option<String> {
    let relative = ["self", "parent", "static"].iter().any(|r| name.eq_ignore_ascii_case(r));
    if relative || !name.strip_prefix('\\').unwrap_or(name).split('\\').all(is_identifier) {
        return None;
    }
    let mut resolves = false;
    walk(ask, &mut |n| {
        resolves |= matches!(n.kind(), "namespace_definition" | "namespace_use_declaration");
        !resolves
    });
    Some(if resolves && !name.starts_with('\\') { format!("\\{name}") } else { name.to_owned() })
}

/// What `Closure::fromCallable(callable)` is in the syntax of PHP 8.1.
fn callable_syntax(ask: &Ask, callable: Node) -> Option<String> {
    if let Some(name) = plain_string(ask, callable) {
        return match name.split_once("::") {
            None => Some(format!("{}(...)", qualified(ask, name)?)),
            Some((class, method)) if is_identifier(method) => {
                Some(format!("{}::{method}(...)", qualified(ask, class)?))
            }
            _ => None,
        };
    }
    if callable.kind() != "array_creation_expression" {
        return None;
    }
    let items: Vec<Node> = all_children(callable).into_iter().filter(Node::is_named).collect();
    let single = |n: &Node| all_children(*n).len() == 1;
    let [target, method] = items[..] else { return None };
    if !single(&target) || !single(&method) {
        return None;
    }
    let (target, method) = (target.child(0)?, plain_string(ask, method.child(0)?).filter(|m| is_identifier(m))?);
    match target.kind() {
        "variable_name" if source(ask, target) == "$this" => Some(format!("$this->{method}(...)")),
        "class_constant_access_expression" => {
            let [class, _, constant] = all_children(target)[..] else { return None };
            let named = matches!(class.kind(), "name" | "qualified_name");
            (named && source(ask, constant).eq_ignore_ascii_case("class"))
                .then(|| format!("{}::{method}(...)", source(ask, class)))
        }
        _ => Some(format!("{}::{method}(...)", qualified(ask, plain_string(ask, target)?)?)),
    }
}

/// `Closure::fromCallable('strlen')` is `strlen(...)`.
pub(super) fn first_class_callable(ask: &Ask, out: &mut Vec<Finding>) {
    report(ask, out, "php-first-class-callable", 8.1, |node| {
        let field = |name| node.child_by_field_name(name).filter(|_| node.kind() == "scoped_call_expression");
        let class = source(ask, field("scope")?);
        if !class.trim_start_matches('\\').eq_ignore_ascii_case("closure")
            || !source(ask, field("name")?).eq_ignore_ascii_case("fromCallable")
        {
            return None;
        }
        let [callable] = arguments(node)?[..] else { return None };
        Some(Rewrite {
            node,
            insert: callable_syntax(ask, callable)?,
            message: ("'Closure::fromCallable()' can be replaced with a first-class callable", Vec::new()),
            fix: ("Replace with first-class callable", Vec::new()),
        })
    });
}

/// The arguments of an `implode($pieces, ',')`.
fn separator_last<'t>(ask: &Ask, call: Node<'t>) -> Option<[Node<'t>; 2]> {
    callee(ask, call).filter(|n| n == "implode" || n == "join")?;
    let [pieces, separator] = arguments(call)?[..] else { return None };
    let text = |n: Node| own_type(ask, n) == Some("string") || binary(ask, n).is_some_and(|b| b.1 == ".");
    (is_string(separator) && !text(pieces)).then_some([pieces, separator])
}

/// PHP 8 takes the separator first.
pub(super) fn implode_order(ask: &Ask, out: &mut Vec<Finding>) {
    report(ask, out, "php-implode-order", 0.0, |node| {
        let [pieces, separator] = separator_last(ask, node)?;
        let name = source(ask, node.child_by_field_name("function")?);
        Some(Rewrite {
            node,
            insert: format!("{name}({}, {})", source(ask, separator), source(ask, pieces)),
            message: ("'{name}()' takes the separator as its first argument", vec![("name", callee(ask, node)?)]),
            fix: ("Swap arguments", Vec::new()),
        })
    });
}

#[cfg(test)]
mod tests {
    use crate::{IntentionStyle, LanguageId, Syntax};

    /// What the fixes of `producer` make of `php`, each alone.
    fn rewrites_at(producer: &str, level: Option<&str>, php: &str) -> Vec<String> {
        thread_local!(static SYNTAX: Syntax = Syntax::new());
        let text = format!("<?php {php}");
        let style = IntentionStyle { php_level: level.map(str::to_owned), ..Default::default() };
        let found = SYNTAX.with(|s| s.inspections(&LanguageId::new("php"), &text, &style, |r| r.producer == producer));
        let applied = |f: &crate::Finding| {
            let mut out = text.clone();
            let (range, insert) = &f.fixes[0].edits[0];
            out.replace_range(range.clone(), insert);
            out["<?php ".len()..].to_owned()
        };
        found.iter().map(applied).collect()
    }

    fn check(producer: &str, changed: &[(&str, &str)], kept: &[&str]) {
        for (before, after) in changed {
            assert_eq!(rewrites_at(producer, None, before), [*after], "{producer}: {before}");
        }
        for before in kept {
            assert_eq!(rewrites_at(producer, None, before), [""; 0], "{producer}: {before}");
        }
    }

    fn needs(producer: &str, level: &str, below: &str, php: &str) {
        assert_eq!(rewrites_at(producer, Some(below), php).len(), 0, "{producer} in PHP {below}");
        assert_eq!(rewrites_at(producer, Some(level), php).len(), 1, "{producer} in PHP {level}");
    }

    #[test]
    fn searches_in_strings_have_functions_of_their_own() {
        check(
            "php-str-functions",
            &[
                ("$r = strpos($h, $n) !== false;", "$r = str_contains($h, $n);"),
                ("$r = strpos($h, 'x') === false;", "$r = !str_contains($h, 'x');"),
                ("$r = false !== \\strpos($h, $n);", "$r = \\str_contains($h, $n);"),
                ("$r = strpos($h, $n) === 0;", "$r = str_starts_with($h, $n);"),
                ("$r = strpos($h, $n) !== 0;", "$r = !str_starts_with($h, $n);"),
                ("$r = substr($h, 0, 3) === 'abc';", "$r = str_starts_with($h, 'abc');"),
                ("$r = 'abc' !== substr($h, 0, 3);", "$r = !str_starts_with($h, 'abc');"),
                ("$r = substr($h, 0, strlen($n)) === $n;", "$r = str_starts_with($h, $n);"),
                ("$r = substr($h, -3) === \"xyz\";", "$r = str_ends_with($h, \"xyz\");"),
                ("$r = substr($h, -2) === 'ż';", "$r = str_ends_with($h, 'ż');"),
                ("if (SUBSTR($path, -4) === '.php') {}", "if (str_ends_with($path, '.php')) {}"),
            ],
            &[
                "$r = strpos($h, $n) != false; $s = strpos($h, $n) == 0;",
                "$r = strpos($h, $n, 2) !== false;",
                "$r = strpos($h, $n) === true;",
                "$r = stripos($h, $n) !== false;",
                "$r = substr($h, 0, 2) === 'abc'; $s = substr($h, -2) === 'abc';",
                "$r = substr($h, 0, 010) === '0123456789';",
                "$r = substr($h, 0, strlen($m)) === $n;",
                "$r = substr($h, 0, 2) === \"$x\";",
                "$r = substr($h, 0, 0) === '';",
                "$r = $s->strpos($h, $n) !== false;",
                "$r = Foo\\strpos($h, $n) !== false;",
                "$r = strpos(haystack: $h, needle: $n) !== false;",
                "$r = strpos(...$a) !== false;",
                "$r = strpos($h, /* n */ $n) !== false;",
            ],
        );
        needs("php-str-functions", "8.0", "7.4", "$r = strpos($h, $n) !== false;");
        assert_eq!(super::literal_length("'\\''"), Some(1));
        assert_eq!(super::literal_length("\"a\\n\""), None);
    }

    #[test]
    fn the_folder_of_the_file_is_a_constant() {
        check(
            "php-dirname-file",
            &[
                ("require dirname(__FILE__) . '/a.php';", "require __DIR__ . '/a.php';"),
                ("$d = \\dirname(__file__);", "$d = __DIR__;"),
                ("$d = dirname(__FILE__, 1);", "$d = __DIR__;"),
                ("$d = dirname(__FILE__, 2);", "$d = dirname(__DIR__);"),
                ("$d = dirname(__FILE__, 3);", "$d = dirname(__DIR__, 2);"),
            ],
            &["$d = dirname(__DIR__); $e = dirname($f); $g = dirname(__FILE__, $n);"],
        );
    }

    #[test]
    fn isset_with_its_own_value_is_a_null_coalesce() {
        check(
            "php-isset-coalesce",
            &[
                ("$v = isset($a['k']) ? $a['k'] : 'none';", "$v = $a['k'] ?? 'none';"),
                ("$v = isset($a[ 'k' ]) ? $a['k'] : null;", "$v = $a[ 'k' ] ?? null;"),
                ("$v = !isset($o->p) ? 1 : $o->p;", "$v = $o->p ?? 1;"),
                ("$v = isset($a) ? $a : ($b ? 1 : 2);", "$v = $a ?? ($b ? 1 : 2);"),
            ],
            &[
                "$v = isset($a) ? $b : $c;",
                "$v = isset($a, $b) ? $a : $c;",
                "$v = isset($a) ?: $c;",
                "$v = !empty($a) ? $a : $c;",
            ],
        );
        needs("php-isset-coalesce", "7.0", "5.6", "$v = isset($a) ? $a : 1;");
    }

    #[test]
    fn is_null_is_a_comparison() {
        check(
            "php-is-null",
            &[
                ("if (is_null($x)) {}", "if ($x === null) {}"),
                ("if (!is_null($x)) {}", "if ($x !== null) {}"),
                ("return is_null($this->a) && $b;", "return $this->a === null && $b;"),
                ("$s = is_null($x) . 'x';", "$s = ($x === null) . 'x';"),
                ("$t = is_null($a ?: $b);", "$t = ($a ?: $b) === null;"),
                ("f(\\is_null($x));", "f($x === null);"),
            ],
            &["is_null(...$x);", "$o->is_null($x);"],
        );
    }

    #[test]
    fn get_class_is_a_constant() {
        check(
            "php-get-class",
            &[
                (
                    "class A { function f() { return get_class(); } }",
                    "class A { function f() { return self::class; } }",
                ),
                (
                    "trait T { function f() { return get_class($this); } }",
                    "trait T { function f() { return static::class; } }",
                ),
                (
                    "enum E { function f() { return \\get_class(); } }",
                    "enum E { function f() { return self::class; } }",
                ),
                (
                    "class A { function f() { return fn() => get_class($this); } }",
                    "class A { function f() { return fn() => static::class; } }",
                ),
                ("$n = get_class($x);", "$n = $x::class;"),
            ],
            &[
                "$n = get_class();",
                "$n = get_class($this);",
                "class A { function f() { function g() { return get_class(); } } }",
                "$n = get_class($a->b);",
                "$n = get_class($a, $b);",
            ],
        );
        needs("php-get-class", "5.5", "5.4", "class A { function f() { $a = get_class(); $b = get_class($o); } }");
        needs("php-get-class", "8.0", "7.4", "$b = get_class($o);");
    }

    #[test]
    fn conversion_functions_are_casts() {
        check(
            "php-type-cast",
            &[
                ("$i = intval($x);", "$i = (int) $x;"),
                ("$f = floatval($a['k']);", "$f = (float) $a['k'];"),
                ("$f = \\doubleval($o->p);", "$f = (float) $o->p;"),
                ("$s = strval(f());", "$s = (string) f();"),
                ("$b = BoolVal(-$x);", "$b = (bool) -$x;"),
                ("$i = intval($a + $b);", "$i = (int) ($a + $b);"),
                ("$i = intval($x) ** 2;", "$i = ((int) $x) ** 2;"),
                ("$i = 2 ** intval($x);", "$i = 2 ** (int) $x;"),
                ("$c = strval($x)[0];", "$c = ((string) $x)[0];"),
            ],
            &["$i = intval($x, 16);", "$i = intval(...$a);", "$i = intval(value: $x);", "$i = $o->intval($x);"],
        );
    }

    #[test]
    fn an_assignment_of_its_own_value_is_combined() {
        check(
            "php-combined-assignment",
            &[
                ("$x = $x + 1;", "$x += 1;"),
                ("$x = $x - $a * $b;", "$x -= $a * $b;"),
                ("$this->n = $this->n * 2;", "$this->n *= 2;"),
                ("$a['k'] = $a[ 'k' ] | 4;", "$a['k'] |= 4;"),
                ("self::$c = self::$c % 3;", "self::$c %= 3;"),
                ("$x = $x ** 2 ** 3;", "$x **= 2 ** 3;"),
                ("$x = $x << 1;", "$x <<= 1;"),
                ("$x = $x & $m;", "$x &= $m;"),
                ("$s = $s . 'a';", "$s .= 'a';"),
                ("$s = $s . 'a' . $b . 'c';", "$s .= 'a' . $b . 'c';"),
                ("$x = $x ?? [];", "$x ??= [];"),
                ("f($x = $x + 1);", "f($x += 1);"),
            ],
            &[
                "$x = 1 + $x;",
                "$x = $x - $a - $b;",
                "$x = $x && $y;",
                "$x = $x == 1;",
                "$x = $y + 1;",
                "$a[$i++] = $a[$i++] + 1;",
                "$a[f()] = $a[f()] + 1;",
                "$x = $x /* c */ + 1;",
                "$x += $x + 1;",
                "$x = &$x;",
            ],
        );
        needs("php-combined-assignment", "7.4", "7.3", "$x = $x ?? 1;");
    }

    #[test]
    fn aliases_get_the_name_of_the_function() {
        check(
            "php-alias-function",
            &[
                ("$n = sizeof($a);", "$n = count($a);"),
                ("$s = JOIN(',', $a);", "$s = implode(',', $a);"),
                ("$s = \\chop($s);", "$s = \\rtrim($s);"),
                ("$k = key_exists('k', $a);", "$k = array_key_exists('k', $a);"),
                ("fputs($h, $s);", "fwrite($h, $s);"),
            ],
            &["$o->join($a); A::pos($b); Foo\\sizeof($c); $f = 'sizeof';", "$s = join($a, ',');"],
        );
        assert_eq!(rewrites_at("php-alias-function", None, "is_integer($x) || is_long($y);").len(), 2);
    }

    #[test]
    fn a_ternary_of_its_condition_is_short() {
        check(
            "php-short-ternary",
            &[
                ("$v = $a ? $a : $b;", "$v = $a ?: $b;"),
                ("$v = $o->p['k'] ? $o->p[ 'k' ] : 'd';", "$v = $o->p['k'] ?: 'd';"),
                ("$v = $a ? $a : ($b ? 1 : 2);", "$v = $a ?: ($b ? 1 : 2);"),
            ],
            &[
                "$v = f() ? f() : 1;",
                "$v = $o->f() ? $o->f() : 1;",
                "$v = $a[$i++] ? $a[$i++] : 1;",
                "$v = $a ? $b : $a;",
                "$v = $a ?: $b;",
            ],
        );
        needs("php-short-ternary", "5.3", "5.2", "$v = $a ? $a : $b;");
    }

    #[test]
    fn casts_to_the_type_a_value_has_are_redundant() {
        check(
            "php-redundant-cast",
            &[
                ("$i = (int) (int) $x;", "$i = (int) $x;"),
                ("$i = (int)(integer)$x;", "$i = (integer)$x;"),
                ("$i = (int) 5;", "$i = 5;"),
                ("return(int) 5;", "return 5;"),
                ("$f = (float) 1.5;", "$f = 1.5;"),
                ("$s = (string) \"a$b\";", "$s = \"a$b\";"),
                ("$b = (bool) ((boolean) $x);", "$b = ((boolean) $x);"),
                ("$a = (array) [];", "$a = [];"),
            ],
            &["$i = (int) $x; $f = (float) 5; $s = (string) 5; $i = (int) (string) $x; $i = (int) -5;"],
        );
    }

    #[test]
    fn closures_without_this_can_be_static() {
        check(
            "php-static-closure",
            &[
                ("$f = function ($x) { return $x * 2; };", "$f = static function ($x) { return $x * 2; };"),
                ("$f = fn($x) => $x + $y;", "$f = static fn($x) => $x + $y;"),
                ("$f = function &() use ($a) { return $a; };", "$f = static function &() use ($a) { return $a; };"),
            ],
            &[
                "$f = function () { return $this->a; };",
                "$f = fn() => $THIS;",
                "$f = function () { include 'view.php'; };",
                "$f = static function () {}; $g = static fn() => 1;",
                "$f = function () { return fn() => $this; };",
                // It is called on the object the closure was made in.
                "class B extends A { function g() { return fn() => parent::g(); } }",
            ],
        );
        assert_eq!(rewrites_at("php-static-closure", None, "$f = function () { return fn() => 1; };").len(), 2);
        needs("php-static-closure", "5.4", "5.3", "$f = function () {};");
    }

    #[test]
    fn a_null_check_around_a_member_is_nullsafe() {
        check(
            "php-nullsafe",
            &[
                ("$v = $a !== null ? $a->b() : null;", "$v = $a?->b();"),
                ("$v = null !== $a ? $a->b : null;", "$v = $a?->b;"),
                ("$v = $a === null ? null : $a->b;", "$v = $a?->b;"),
                ("$v = $o->p !== NULL ? $o->p->q['k']->r() : null;", "$v = $o->p?->q['k']->r();"),
                ("$v = $a !== null ? $a->b->c($a->d) : null;", "$v = $a?->b->c($a->d);"),
            ],
            &[
                "$v = $a != null ? $a->b : null;",
                "$v = $a !== null ? $a->b : 0;",
                "$v = $a === null ? $a->b : null;",
                "$v = $a !== null ? $b->c : null;",
                "$v = $a !== null ? f($a->b) : null;",
                "$v = $a !== null ? $a::b() : null;",
                "$v = $a !== null ? $a?->b : null;",
                "$v = f() !== null ? f()->b : null;",
            ],
        );
        needs("php-nullsafe", "8.0", "7.4", "$v = $a !== null ? $a->b : null;");
    }

    #[test]
    fn from_callable_has_a_syntax() {
        check(
            "php-first-class-callable",
            &[
                ("$f = Closure::fromCallable('strlen');", "$f = strlen(...);"),
                ("$f = \\Closure::fromCallable(\"Foo::bar\");", "$f = Foo::bar(...);"),
                ("$f = Closure::fromCallable([$this, 'run']);", "$f = $this->run(...);"),
                ("$f = Closure::fromCallable(array(Foo::class, 'run'));", "$f = Foo::run(...);"),
                ("$f = closure::FROMCALLABLE(['Foo', 'run']);", "$f = Foo::run(...);"),
                ("namespace App; $f = Closure::fromCallable('strlen');", "namespace App; $f = \\strlen(...);"),
                ("use Foo\\Bar; $f = Closure::fromCallable([Bar::class, 'x']);", "use Foo\\Bar; $f = Bar::x(...);"),
            ],
            &[
                "$f = Closure::fromCallable($callable);",
                "$f = Closure::fromCallable([$obj, 'run']);",
                "$f = Closure::fromCallable(['a' => $this, 'run']);",
                "$f = Closure::fromCallable('self::run');",
                "$f = Closure::fromCallable(\"run$x\");",
                "$f = Foo::fromCallable('strlen');",
            ],
        );
        needs("php-first-class-callable", "8.1", "8.0", "$f = Closure::fromCallable('strlen');");
    }

    #[test]
    fn the_separator_of_implode_comes_first() {
        check(
            "php-implode-order",
            &[
                ("$s = implode($parts, ', ');", "$s = implode(', ', $parts);"),
                ("$s = \\JOIN(explode(\",\", $x), \"-\");", "$s = \\JOIN(\"-\", explode(\",\", $x));"),
            ],
            &[
                "$s = implode(', ', $parts); $t = implode($a, $b); $u = implode('a', 'b');",
                "$s = implode($glue . ' ', 'x');",
            ],
        );
    }
}
