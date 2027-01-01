//! Convert to f-string literal and Replace with str.format() call, for `%` formatting, `str.format()` calls and strings
//! joined with `+`. What could change the value, or an older Python can't read, is not offered. As in PyCharm a single
//! `%` operand that is no tuple counts as one value.

use super::{has_comment, is_keyword};
use crate::syntax::python::intentions::{PythonIntention, slice};
use crate::syntax::rewrites::{all_children, ancestors, child_of_kind, operands, rewrite};
use regex::Regex;
use std::sync::LazyLock;
use tree_sitter::Node;

const TO_FSTRING: &str = "Convert to f-string literal";
const TO_FORMAT: &str = "Replace with str.format() call";
const MOST_OPERANDS: usize = 50;

/// A string literal without fields of its own.
struct Text<'a> {
    prefix: &'a str,
    raw: bool,
    quote: &'a str,
    body: &'a str,
}

fn literal<'a>(node: Node, text: &'a str) -> Option<Text<'a>> {
    let own = slice(text, node);
    let start = own.find(['"', '\''])?;
    let (prefix, rest) = own.split_at(start);
    let quote = &rest[..if rest.starts_with("\"\"\"") || rest.starts_with("'''") { 3 } else { 1 }];
    let body = rest.strip_prefix(quote)?.strip_suffix(quote)?;
    (node.kind() == "string" && !node.has_error()).then_some(Text {
        prefix,
        raw: prefix.contains(['r', 'R']),
        quote,
        body,
    })
}

/// A literal that can become an f-string, without its `u`.
fn plain<'a>(node: Node, text: &'a str) -> Option<Text<'a>> {
    let own = literal(node, text).filter(|t| !t.prefix.to_ascii_lowercase().contains(['b', 'f', 't']))?;
    Some(Text { prefix: own.prefix.trim_matches(['u', 'U']), ..own })
}

/// The length of a `\\` or `\N{NAME}` escape `text` starts with: its braces are no fields.
fn escape(text: &str) -> usize {
    if text.starts_with("\\\\") {
        2
    } else if text.starts_with("\\N{") {
        text.find('}').map_or(0, |end| end + 1)
    } else {
        0
    }
}

#[derive(Clone, PartialEq)]
enum Key {
    /// The next argument.
    Next,
    At(usize),
    Named(String),
}

struct Field {
    key: Key,
    /// `.attribute` and `[0]` after the name.
    tail: String,
    conversion: String,
    spec: String,
    /// `%d` truncates a float, the `d` of a format spec raises.
    whole: bool,
}

enum Part {
    /// Text with its braces doubled.
    Text(String),
    Field(Field),
}

/// The parts of a `%` format string; `None` when one has no equal in an f-string.
fn percent_parts(own: &Text) -> Option<Vec<Part>> {
    static FIELD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^%(?:\(([A-Za-z0-9_]+)\))?([#0 +-]*)([0-9]+)?(?:\.([0-9]+))?[hlL]?([diouxXeEfFgGrsa%])")
            .expect("a valid pattern")
    });
    let (mut out, mut text, mut rest) = (Vec::new(), String::new(), own.body);
    while let Some(c) = rest.chars().next() {
        let escaped = if own.raw { 0 } else { escape(rest) };
        if escaped > 0 || c != '%' {
            let taken = escaped.max(c.len_utf8());
            text.push_str(&rest[..taken]);
            if escaped == 0 && matches!(c, '{' | '}') {
                text.push(c);
            }
            rest = &rest[taken..];
            continue;
        }
        let found = FIELD.captures(rest)?;
        let group = |i: usize| found.get(i).map_or("", |m| m.as_str());
        rest = &rest[found[0].len()..];
        let (flags, width, kind) = (group(2), group(3), group(5));
        if kind == "%" {
            if &found[0] != "%%" {
                return None;
            }
            text.push('%');
            continue;
        }
        let precision = found.get(4).map(|m| format!(".{}", m.as_str())).unwrap_or_default();
        // `%.3d` pads with zeros; a format spec refuses the precision.
        if !precision.is_empty() && "diuoxX".contains(kind) {
            return None;
        }
        let whole = "diu".contains(kind);
        let left = flags.contains('-');
        let (conversion, spec) = if "sra".contains(kind) {
            let plain = kind == "s" && width.is_empty() && precision.is_empty();
            let align = if width.is_empty() {
                ""
            } else if left {
                "<"
            } else {
                ">"
            };
            (if plain { String::new() } else { format!("!{kind}") }, format!("{align}{width}{precision}"))
        } else {
            let sign = if flags.contains('+') {
                "+"
            } else if flags.contains(' ') {
                " "
            } else {
                ""
            };
            let zero = if flags.contains('0') && !left && !width.is_empty() { "0" } else { "" };
            let sharp = if flags.contains('#') { "#" } else { "" };
            let rest = format!("{}{sign}{sharp}{zero}{width}{precision}", if left { "<" } else { "" });
            let kind = if !whole {
                kind
            } else if rest.is_empty() {
                ""
            } else {
                "d"
            };
            (String::new(), format!("{rest}{kind}"))
        };
        out.push(Part::Text(std::mem::take(&mut text)));
        out.push(Part::Field(Field {
            key: found.get(1).map_or(Key::Next, |m| Key::Named(m.as_str().to_owned())),
            tail: String::new(),
            conversion,
            spec: if spec.is_empty() { spec } else { format!(":{spec}") },
            whole,
        }));
    }
    out.push(Part::Text(text));
    Some(out)
}

/// The parts of a `str.format()` string; `None` with nested or malformed fields.
fn format_parts(own: &Text) -> Option<Vec<Part>> {
    static FIELD: LazyLock<Regex> = LazyLock::new(|| {
        let name = "[A-Za-z_][A-Za-z0-9_]*";
        Regex::new(&format!(r"^([0-9]+|{name})?((?:\.{name}|\[[0-9]+\])*)(![rsa])?(:[^{{}}]*)?$"))
            .expect("a valid pattern")
    });
    let (mut out, mut text, mut rest) = (Vec::new(), String::new(), own.body);
    while let Some(c) = rest.chars().next() {
        let escaped = if own.raw { 0 } else { escape(rest) };
        let taken = if escaped > 0 {
            escaped
        } else if rest.starts_with("{{") || rest.starts_with("}}") {
            2
        } else if !matches!(c, '{' | '}') {
            c.len_utf8()
        } else {
            let end = rest.find('}').filter(|_| c == '{')?;
            let found = FIELD.captures(&rest[1..end])?;
            let group = |i: usize| found.get(i).map_or("", |m| m.as_str()).to_owned();
            let key = match found.get(1).map(|m| m.as_str()) {
                None => Key::Next,
                Some(name) if name.starts_with(|c: char| c.is_ascii_digit()) => Key::At(name.parse().ok()?),
                Some(name) => Key::Named(name.to_owned()),
            };
            out.push(Part::Text(std::mem::take(&mut text)));
            out.push(Part::Field(Field { key, tail: group(2), conversion: group(3), spec: group(4), whole: false }));
            rest = &rest[end + 1..];
            continue;
        };
        text.push_str(&rest[..taken]);
        rest = &rest[taken..];
    }
    out.push(Part::Text(text));
    Some(out)
}

/// The arguments of a format, in the order they are evaluated in.
struct Arguments<'t> {
    positional: Vec<Node<'t>>,
    named: Vec<(String, Node<'t>)>,
}

/// `node` as the value of a `%d`.
fn whole(node: Node, text: &str) -> String {
    let own = slice(text, node);
    let is_whole = node.kind() == "integer"
        || node.kind() == "call" && ["len(", "int(", "ord("].iter().any(|start| own.starts_with(start));
    if is_whole {
        return own.to_owned();
    }
    let inner = if node.kind() == "parenthesized_expression" { &own[1..own.len() - 1] } else { own };
    format!("int({inner})")
}

fn needs_brackets(node: Node, own: &str) -> bool {
    node.kind() == "lambda" || own.contains(":=")
}

/// Whether a field of a string in `quote` can hold `own` before Python 3.12.
fn fits(own: &str, quote: &str) -> bool {
    !own.contains('\\') && !own.contains('#') && !own.contains(&quote[..1]) && (quote.len() == 3 || !own.contains('\n'))
}

/// `parts` with the arguments in their fields; `None` when that could change the value.
fn inlined(parts: &[Part], arguments: &Arguments, quote: &str, text: &str) -> Option<String> {
    let all: Vec<Node> = arguments.positional.iter().copied().chain(arguments.named.iter().map(|(_, n)| *n)).collect();
    // How often each argument is used, in the order of the first use.
    let mut used: Vec<(usize, usize)> = Vec::new();
    let (mut next, mut numbered) = (0, false);
    let mut out = String::new();
    for part in parts {
        let field = match part {
            Part::Text(own) => {
                out.push_str(own);
                continue;
            }
            Part::Field(field) => field,
        };
        let index = match &field.key {
            Key::Next if numbered => return None,
            Key::Next => {
                next += 1;
                next - 1
            }
            Key::At(_) if next > 0 => return None,
            Key::At(at) => {
                numbered = true;
                *at
            }
            Key::Named(name) => arguments.positional.len() + arguments.named.iter().position(|(n, _)| n == name)?,
        };
        if !matches!(field.key, Key::Named(_)) && index >= arguments.positional.len() {
            return None;
        }
        let node = *all.get(index)?;
        match used.iter_mut().find(|(i, _)| *i == index) {
            Some((_, count)) => *count += 1,
            None => used.push((index, 1)),
        }
        let own = if field.whole { whole(node, text) } else { slice(text, node).to_owned() };
        if !fits(&own, quote) {
            return None;
        }
        let changed = own != slice(text, node);
        let mut value = if !changed && needs_brackets(node, &own) { format!("({own})") } else { own.clone() };
        if !field.tail.is_empty() {
            let mut names = field.tail.split(['.', '[']).filter(|n| !n.is_empty() && !n.ends_with(']'));
            if names.any(is_keyword) {
                return None;
            }
            static ZEROS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[0+([0-9])").expect("a valid pattern"));
            let atomic = matches!(node.kind(), "identifier" | "attribute" | "call" | "subscript");
            value =
                format!("{}{}", if atomic { value } else { format!("({own})") }, ZEROS.replace_all(&field.tail, "[$1"));
        }
        let gap = if value.starts_with('{') { " " } else { "" };
        out.push_str(&format!("{{{gap}{value}{}{}}}", field.conversion, field.spec));
    }
    // The call evaluates every argument once and in their order.
    let name = |i: usize| all[i].kind() == "identifier";
    let once = (0..all.len()).all(|i| match used.iter().find(|(at, _)| *at == i) {
        Some((_, count)) => *count == 1 || name(i),
        None => false,
    });
    let ordered = used.iter().enumerate().all(|(i, (at, _))| i == *at);
    (once && (ordered || (0..all.len()).all(name))).then_some(out)
}

fn percent_arguments<'t>(node: Node<'t>, text: &str) -> Option<Arguments<'t>> {
    let mut out = Arguments { positional: Vec::new(), named: Vec::new() };
    match node.kind() {
        "tuple" => {
            out.positional = operands(node);
            if out.positional.iter().any(|n| n.kind() == "list_splat") {
                return None;
            }
        }
        "dictionary" => {
            for pair in operands(node) {
                let (key, value) = (pair.child_by_field_name("key")?, pair.child_by_field_name("value")?);
                let key = literal(key, text).filter(|k| k.prefix.is_empty() && k.quote.len() == 1)?.body;
                let named = key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                    && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                if !named || out.named.iter().any(|(k, _)| k == key) {
                    return None;
                }
                out.named.push((key.to_owned(), value));
            }
        }
        _ => out.positional.push(node),
    }
    Some(out)
}

/// `"%s" % x`
fn percent(node: Node, text: &str) -> Vec<(&'static str, String)> {
    let found = || {
        let (left, right) = (node.child_by_field_name("left")?, node.child_by_field_name("right")?);
        let sign = node.child_by_field_name("operator").filter(|o| o.kind() == "%")?;
        let own = plain(left, text).filter(|_| !node.has_error() && sign.end_byte() <= right.start_byte())?;
        let (parts, arguments) = (percent_parts(&own)?, percent_arguments(right, text)?);
        let fields: Vec<&Field> =
            parts.iter().filter_map(|p| if let Part::Field(f) = p { Some(f) } else { None }).collect();
        let is_named = |f: &Field| matches!(f.key, Key::Named(_));
        let named = fields.iter().all(|f| is_named(f));
        let known = |f: &Field| arguments.named.iter().any(|(name, _)| f.key == Key::Named(name.clone()));
        let match_up = if named {
            arguments.positional.is_empty() && fields.iter().all(|f| known(f))
        } else {
            arguments.named.is_empty()
                && fields.len() == arguments.positional.len()
                && !fields.iter().any(|f| is_named(f))
        };
        if !match_up {
            return None;
        }
        let mut out = Vec::new();
        let Text { prefix, quote, .. } = own;
        if let Some(body) = inlined(&parts, &arguments, quote, text) {
            out.push((TO_FSTRING, format!("{prefix}f{quote}{body}{quote}")));
        }
        let is_whole = |key: &Key| fields.iter().any(|f| f.whole && f.key == *key);
        // `.format(k=…)` takes no keywords as names, and a value can't be a whole number for one field alone.
        let mixed = fields.iter().any(|f| !f.whole && is_whole(&f.key));
        if named && (mixed || arguments.named.iter().any(|(name, _)| is_keyword(name))) {
            return Some(out);
        }
        let value =
            |node: Node, as_whole: bool| if as_whole { whole(node, text) } else { slice(text, node).to_owned() };
        let values: Vec<String> = if named {
            let entry =
                |(name, node): &(String, Node)| format!("{name}={}", value(*node, is_whole(&Key::Named(name.clone()))));
            arguments.named.iter().map(entry).collect()
        } else {
            arguments.positional.iter().zip(&fields).map(|(node, field)| value(*node, field.whole)).collect()
        };
        let body: String = parts
            .iter()
            .map(|part| match part {
                Part::Text(own) => own.clone(),
                Part::Field(f) => {
                    let key = if let Key::Named(name) = &f.key { name.as_str() } else { "" };
                    format!("{{{key}{}{}}}", f.conversion, f.spec)
                }
            })
            .collect();
        out.push((TO_FORMAT, format!("{prefix}{quote}{body}{quote}.format({})", values.join(", "))));
        Some(out)
    };
    found().unwrap_or_default()
}

/// `"{}".format(x)`
fn format_call(call: Node, text: &str) -> Option<String> {
    let function = call.child_by_field_name("function").filter(|f| f.kind() == "attribute")?;
    let string = function.child_by_field_name("object")?;
    if slice(text, function.child_by_field_name("attribute")?) != "format" || call.has_error() {
        return None;
    }
    let own = plain(string, text)?;
    let parts = format_parts(&own)?;
    let list = call.child_by_field_name("arguments").filter(|a| a.kind() == "argument_list")?;
    let mut arguments = Arguments { positional: Vec::new(), named: Vec::new() };
    for argument in operands(list) {
        match argument.kind() {
            "list_splat" | "dictionary_splat" => return None,
            "keyword_argument" => {
                let name = slice(text, argument.child_by_field_name("name")?).to_owned();
                if arguments.named.iter().any(|(n, _)| *n == name) {
                    return None;
                }
                arguments.named.push((name, argument.child_by_field_name("value")?));
            }
            _ => arguments.positional.push(argument),
        }
    }
    let Text { prefix, quote, .. } = own;
    Some(format!("{prefix}f{quote}{}{quote}", inlined(&parts, &arguments, quote, text)?))
}

/// The text of a literal with doubled braces, as an f-string holds it.
fn braced(own: &str, raw: bool) -> String {
    let (mut out, mut rest) = (String::with_capacity(own.len()), own);
    while let Some(c) = rest.chars().next() {
        let escaped = if raw { 0 } else { escape(rest) };
        out.push_str(&rest[..escaped.max(c.len_utf8())]);
        if escaped == 0 && matches!(c, '{' | '}') {
            out.push(c);
        }
        rest = &rest[escaped.max(c.len_utf8())..];
    }
    out
}

/// `own`, written between `from` quotes, for a string in `to`; `None` when it can't have the same value there.
fn requoted(own: &str, from: &str, to: &str, raw: bool) -> Option<String> {
    if from == to {
        return Some(own.to_owned());
    }
    let (mut out, mut rest) = (String::with_capacity(own.len()), own);
    while let Some(c) = rest.chars().next() {
        let mut taken = c.len_utf8();
        if c == '\\' {
            taken += if rest.starts_with("\\\r\n") { 2 } else { rest[1..].chars().next().map_or(0, char::len_utf8) };
        } else if rest.starts_with(to) {
            // The backslash would be part of a raw string's value.
            if raw {
                return None;
            }
            to.chars().for_each(|q| out.extend(['\\', q]));
            rest = &rest[to.len()..];
            continue;
        } else if !raw && to.len() == 1 && matches!(c, '\n' | '\r') {
            return None;
        }
        out.push_str(&rest[..taken]);
        rest = &rest[taken..];
    }
    Some(out)
}

/// An operand after the first as the text of an f-string in `quote`.
fn joined(node: Node, quote: &str, raw: bool, text: &str) -> Option<String> {
    if node.kind() == "call" {
        let callee = node.child_by_field_name("function").filter(|f| f.kind() == "identifier")?;
        let list = node.child_by_field_name("arguments").filter(|a| a.kind() == "argument_list")?;
        let [argument] = operands(list)[..] else { return None };
        let own = slice(text, argument);
        let plain = !matches!(argument.kind(), "keyword_argument" | "list_splat" | "dictionary_splat");
        if slice(text, callee) != "str" || !plain || !fits(own, quote) {
            return None;
        }
        let value = if needs_brackets(argument, own) { format!("({own})") } else { own.to_owned() };
        return Some(format!("{{{}{value}}}", if value.starts_with('{') { " " } else { "" }));
    }
    let own = literal(node, text).filter(|t| t.raw == raw)?;
    match own.prefix.to_ascii_lowercase().as_str() {
        "" | "r" => requoted(&braced(own.body, raw), own.quote, quote, raw),
        "f" | "fr" | "rf" => {
            let start = node.start_byte() + own.prefix.len() + own.quote.len();
            let (mut out, mut at) = (String::new(), start);
            for field in all_children(node).into_iter().filter(|n| n.kind() == "interpolation") {
                out.push_str(&requoted(&text[at..field.start_byte()], own.quote, quote, raw)?);
                out.push_str(Some(slice(text, field)).filter(|f| fits(f, quote))?);
                at = field.end_byte();
            }
            Some(out + &requoted(&text[at..start + own.body.len()], own.quote, quote, raw)?)
        }
        _ => None,
    }
}

fn is_plus(node: Node) -> bool {
    node.kind() == "binary_operator" && child_of_kind(node, "+").is_some()
}

/// `"a " + str(x) + "!"`, from its outermost `+`.
fn concatenation<'t>(node: Node<'t>, text: &str) -> Option<(Node<'t>, String)> {
    let left_of = |n: Node<'t>| n.parent().filter(|p| is_plus(*p) && p.child_by_field_name("left") == Some(n));
    let whole = std::iter::successors(Some(node).filter(|n| is_plus(*n)), |n| left_of(*n)).last()?;
    let mut parts = Vec::new();
    let mut first = whole;
    while is_plus(first) {
        parts.push(first.child_by_field_name("right")?);
        first = first.child_by_field_name("left")?;
    }
    if whole.has_error() || has_comment(whole, whole.byte_range()) || parts.len() >= MOST_OPERANDS {
        return None;
    }
    let own = plain(first, text)?;
    let mut body = braced(own.body, own.raw);
    for part in parts.into_iter().rev() {
        body.push_str(&joined(part, own.quote, own.raw, text)?);
    }
    Some((whole, format!("f{}{}{body}{}", own.prefix, own.quote, own.quote)))
}

pub(super) fn conversions(sides: &[Node], text: &str, at: usize) -> Vec<PythonIntention> {
    let Some(first) = sides.first() else { return Vec::new() };
    let expressions =
        ancestors(*first).take_while(|n| !matches!(n.kind(), "module" | "block") && !n.kind().ends_with("_statement"));
    for node in expressions {
        let (node, found) = match node.kind() {
            "binary_operator" => match percent(node, text) {
                found if !found.is_empty() => (node, found),
                _ => match concatenation(node, text) {
                    Some((whole, insert)) => (whole, vec![(TO_FSTRING, insert)]),
                    None => continue,
                },
            },
            "call" => match format_call(node, text) {
                Some(insert) => (node, vec![(TO_FSTRING, insert)]),
                None => continue,
            },
            _ => continue,
        };
        return found
            .into_iter()
            .map(|(title, insert)| rewrite(title, vec![(node.byte_range(), insert)], at))
            .collect();
    }
    Vec::new()
}
