//! Java to Kotlin over the tree-sitter-java tree, for Code › Convert Java File to Kotlin File and for
//! Java code pasted into a Kotlin file. Types come from the declarations in the text only, so the
//! result follows the usual conventions (non-null types unless the code compares or assigns
//! `null`, `lateinit` for fields set later); what cannot be converted is left as commented Java
//! under a `TODO` line and reported in [`JavaToKotlin::problems`].

use crate::Syntax;
use ide_core::LanguageId;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

/// Kotlin converted from Java.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct JavaToKotlin {
    pub text: String,
    /// What was left as commented Java, as `line N: what` with the line of the Java text.
    pub problems: Vec<String>,
}

type R = Result<String, String>;

const INDENT: &str = "    ";
const KEYWORDS: &[&str] = &["as", "fun", "in", "is", "object", "typealias", "typeof", "val", "var", "when"];
const INTERFACES: &[&str] = &[
    "Runnable",
    "Callable",
    "Comparator",
    "Comparable",
    "Iterator",
    "Iterable",
    "Consumer",
    "Supplier",
    "Function",
    "BiFunction",
    "Predicate",
    "BiConsumer",
    "UnaryOperator",
    "BinaryOperator",
    "AutoCloseable",
    "Closeable",
    "InvocationHandler",
    "FileFilter",
    "FilenameFilter",
    "ThreadFactory",
];

fn pad(ind: usize) -> String {
    INDENT.repeat(ind)
}

fn esc(name: &str) -> String {
    if KEYWORDS.contains(&name) { format!("`{name}`") } else { name.to_owned() }
}

fn is_comment(n: Node) -> bool {
    matches!(n.kind(), "line_comment" | "block_comment")
}

fn kids<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.named_children(&mut c).filter(|k| !is_comment(*k)).collect()
}

fn all_kids<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.named_children(&mut c).collect()
}

fn fields<'t>(n: Node<'t>, name: &str) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.children_by_field_name(name, &mut c).collect()
}

fn declarators<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    fields(n, "declarator")
}

fn primitive(java: &str) -> Option<&'static str> {
    Some(match java {
        "int" => "Int",
        "long" => "Long",
        "short" => "Short",
        "byte" => "Byte",
        "char" => "Char",
        "float" => "Float",
        "double" => "Double",
        "boolean" => "Boolean",
        _ => return None,
    })
}

fn mapped(java: &str) -> Option<&'static str> {
    Some(match java {
        "Integer" => "Int",
        "Character" => "Char",
        "Object" => "Any",
        "List" => "MutableList",
        "Map" => "MutableMap",
        "Set" => "MutableSet",
        "Collection" => "MutableCollection",
        "Iterator" => "MutableIterator",
        "Iterable" => "MutableIterable",
        "ListIterator" => "MutableListIterator",
        "Map.Entry" | "java.util.Map.Entry" | "Entry" => "MutableMap.MutableEntry",
        _ => return None,
    })
}

fn is_primitive_kt(t: &str) -> bool {
    matches!(t, "Int" | "Long" | "Short" | "Byte" | "Char" | "Float" | "Double" | "Boolean")
}

fn rank(t: &str) -> Option<u8> {
    Some(match t {
        "Byte" => 1,
        "Short" => 2,
        "Int" => 3,
        "Long" => 4,
        "Float" => 5,
        "Double" => 6,
        _ => return None,
    })
}

fn default_value(t: &str) -> Option<&'static str> {
    Some(match t {
        "Int" | "Short" | "Byte" => "0",
        "Long" => "0L",
        "Float" => "0f",
        "Double" => "0.0",
        "Boolean" => "false",
        "Char" => "'\\u0000'",
        _ => return None,
    })
}

fn array_of(elem: &str, innermost: bool) -> String {
    if innermost && is_primitive_kt(elem) { format!("{elem}Array") } else { format!("Array<{elem}>") }
}

fn vis(m: &Mods, public_default: bool) -> &'static str {
    if m.has("private") {
        "private "
    } else if m.has("protected") {
        "protected "
    } else if m.has("public") || public_default {
        ""
    } else {
        "internal "
    }
}

fn int_literal(t: &str) -> String {
    let (digits, long) = match t.strip_suffix(['l', 'L']) {
        Some(d) => (d, true),
        None => (t, false),
    };
    let octal = digits.len() > 1 && digits.starts_with('0') && digits.chars().all(|c| c.is_ascii_digit() || c == '_');
    let out = if octal {
        i64::from_str_radix(&digits.replace('_', ""), 8).map_or_else(|_| digits.to_owned(), |v| v.to_string())
    } else {
        digits.to_owned()
    };
    if long { out + "L" } else { out }
}

fn float_literal(t: &str) -> String {
    let float = t.ends_with(['f', 'F']);
    let mut s = t.trim_end_matches(['f', 'F', 'd', 'D']).to_owned();
    if s.starts_with('.') {
        s.insert(0, '0');
    }
    if s.ends_with('.') {
        s.push('0');
    }
    s = s.replace(".e", ".0e").replace(".E", ".0E");
    if !float && !s.contains(['.', 'e', 'E']) {
        s.push_str(".0");
    }
    if float {
        s.push('f');
    }
    s
}

/// `<A, B>` becomes `<*, *>`: `is` checks erase type arguments.
fn star_projected(t: &str) -> String {
    let Some(open) = t.find('<') else { return t.to_owned() };
    let mut depth = 0;
    let mut count = 1;
    for c in t[open..].chars() {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            ',' if depth == 1 => count += 1,
            _ => {}
        }
    }
    format!("{}<{}>", &t[..open], vec!["*"; count].join(", "))
}

#[derive(Default)]
struct Mods {
    words: Vec<String>,
    annotations: Vec<String>,
}

impl Mods {
    fn has(&self, w: &str) -> bool {
        self.words.iter().any(|x| x == w)
    }

    fn nullable(&self) -> bool {
        self.annotations.iter().any(|a| a.trim_start_matches('@').ends_with("Nullable"))
    }

    fn overrides(&self) -> bool {
        self.annotations.iter().any(|a| a.trim() == "@Override")
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Class,
    Interface,
    Enum,
    Record,
    Object,
}

#[derive(Default)]
struct ClassCx {
    fields: HashMap<String, String>,
    nullable: HashSet<String>,
    /// Properties named by a `getX`, `isX` or `setX` method: a non-private field of that name
    /// gets `@JvmField`, or its accessors would clash with the method on the JVM.
    accessors: HashSet<String>,
}

fn property_of(method: &str) -> Option<String> {
    let rest = ["get", "set", "is"].iter().find_map(|p| method.strip_prefix(p))?;
    let mut chars = rest.chars();
    let first = chars.next().filter(|c| c.is_uppercase())?;
    Some(first.to_lowercase().chain(chars).collect())
}

/// How the constructors of a class become Kotlin.
#[derive(Default)]
struct Plan {
    /// Fields declared by the primary constructor.
    folded: HashSet<String>,
    /// The `init` block of the only constructor's statements.
    init: Option<String>,
    /// Fields the `init` block assigns, declared without a value.
    assigned: HashSet<String>,
    /// Several constructors: secondary ones.
    secondary: bool,
    superclass: bool,
}

struct Conv<'a> {
    src: &'a str,
    problems: Vec<String>,
    scopes: Vec<HashMap<String, String>>,
    classes: Vec<ClassCx>,
    extended: HashSet<String>,
    interfaces: HashSet<String>,
    enums: HashSet<String>,
    declared: HashSet<String>,
    records: HashMap<String, Vec<String>>,
    aliases: HashMap<String, String>,
    returns: Vec<String>,
    ind: usize,
    kinds: Vec<Kind>,
    /// Locals assigned inside an expression (`(line = r.readLine()) != null`): set in a lambda, so
    /// declared nullable and read with `!!`.
    captured: HashSet<String>,
    /// A pasted fragment: static members stay where they are.
    fragment: bool,
}

impl<'a> Conv<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            problems: Vec::new(),
            scopes: vec![HashMap::new()],
            classes: Vec::new(),
            extended: HashSet::new(),
            interfaces: HashSet::new(),
            enums: HashSet::new(),
            declared: HashSet::new(),
            records: HashMap::new(),
            aliases: HashMap::new(),
            returns: Vec::new(),
            ind: 0,
            kinds: Vec::new(),
            captured: HashSet::new(),
            fragment: false,
        }
    }

    fn t(&self, n: Node) -> &'a str {
        &self.src[n.byte_range()]
    }

    fn fail<T>(&self, n: Node, why: impl std::fmt::Display) -> Result<T, String> {
        Err(format!("line {}: {why}", n.start_position().row + 1))
    }

    fn field_of<'t>(&self, n: Node<'t>, name: &str) -> Result<Node<'t>, String> {
        n.child_by_field_name(name).map_or_else(|| self.fail(n, format!("{} without {name}", n.kind())), Ok)
    }

    /// `n` as commented Java at `ind`, with the reason in a `TODO` line; the reason is reported.
    fn commented(&mut self, n: Node, why: String, ind: usize) -> String {
        let p = pad(ind);
        let reason = why.split_once(": ").map_or(why.as_str(), |(_, r)| r).to_owned();
        self.problems.push(why);
        let col = n.start_position().column;
        let mut out = format!("{p}// TODO: not converted from Java ({reason}):\n");
        for (i, line) in self.t(n).lines().enumerate() {
            let line = if i == 0 {
                line
            } else {
                let strip = line.len() - line.trim_start().len();
                &line[strip.min(col)..]
            };
            out.push_str(format!("{p}// {line}").trim_end());
            out.push('\n');
        }
        out
    }

    fn declare(&mut self, name: &str, ty: String) {
        if let Some(s) = self.scopes.last_mut() {
            s.insert(name.to_owned(), ty);
        }
    }

    fn var_type(&self, name: &str) -> Option<String> {
        for s in self.scopes.iter().rev() {
            if let Some(t) = s.get(name) {
                return Some(t.clone());
            }
        }
        self.classes.iter().rev().find_map(|c| c.fields.get(name).cloned())
    }

    fn nullable_field(&self, name: &str, explicit: bool) -> bool {
        if !explicit && self.scopes.iter().any(|s| s.contains_key(name)) {
            return false;
        }
        self.classes.iter().rev().find(|c| c.fields.contains_key(name)).is_some_and(|c| c.nullable.contains(name))
    }

    fn mods(&self, n: Node) -> Mods {
        let mut m = Mods::default();
        let mut c = n.walk();
        let Some(node) = n.children(&mut c).find(|k| k.kind() == "modifiers") else { return m };
        let mut c2 = node.walk();
        for k in node.children(&mut c2) {
            match k.kind() {
                "marker_annotation" | "annotation" => m.annotations.push(self.t(k).to_owned()),
                _ => m.words.push(self.t(k).to_owned()),
            }
        }
        m
    }

    fn annotations(&self, m: &Mods, p: &str) -> String {
        let mut out = String::new();
        for a in &m.annotations {
            let name = a.trim_start_matches('@').split('(').next().unwrap_or("").trim();
            let line = match name.rsplit('.').next().unwrap_or(name) {
                "Override"
                | "FunctionalInterface"
                | "SafeVarargs"
                | "SuppressWarnings"
                | "Nullable"
                | "NotNull"
                | "NonNull"
                | "Nonnull" => continue,
                "Deprecated" => "@Deprecated(\"\")".to_owned(),
                _ => a.replace('{', "[").replace('}', "]"),
            };
            out += &format!("{p}{line}\n");
        }
        out
    }

    // ---- types ----

    fn ty(&self, n: Node) -> R {
        let t = self.t(n);
        match n.kind() {
            "integral_type" | "floating_point_type" | "boolean_type" => Ok(primitive(t).unwrap_or(t).to_owned()),
            "void_type" => Ok("Unit".into()),
            "type_identifier" | "identifier" => Ok(mapped(t).unwrap_or(t).to_owned()),
            "scoped_type_identifier" => {
                let plain: String = t.split_whitespace().collect();
                if let Some(m) = mapped(&plain) {
                    return Ok(m.into());
                }
                if plain.contains('<') {
                    return self.fail(n, "a type nested in a generic type");
                }
                Ok(plain)
            }
            "generic_type" => {
                let k = kids(n);
                let Some(base) = k.first() else { return self.fail(n, "a generic type") };
                let base = self.ty(*base)?;
                let Some(args) = k.iter().find(|c| c.kind() == "type_arguments") else { return Ok(base) };
                let parts = kids(*args).into_iter().map(|a| self.targ(a)).collect::<Result<Vec<_>, _>>()?;
                if parts.is_empty() { Ok(base) } else { Ok(format!("{base}<{}>", parts.join(", "))) }
            }
            "array_type" => {
                let el = self.field_of(n, "element")?;
                let dims = n.child_by_field_name("dimensions").map_or(1, |d| self.t(d).matches('[').count());
                let mut out = self.ty(el)?;
                for i in 0..dims {
                    out = array_of(&out, i == 0);
                }
                Ok(out)
            }
            "annotated_type" => match kids(n).last() {
                Some(c) => self.ty(*c),
                None => self.fail(n, "a type"),
            },
            _ => self.fail(n, format!("the type `{t}`")),
        }
    }

    fn targ(&self, n: Node) -> R {
        if n.kind() != "wildcard" {
            return self.ty(n);
        }
        let k = kids(n);
        let sup = k.iter().any(|c| c.kind() == "super");
        match k.iter().find(|c| !matches!(c.kind(), "annotation" | "marker_annotation" | "super")) {
            None => Ok("*".into()),
            Some(t) => Ok(format!("{} {}", if sup { "in" } else { "out" }, self.ty(*t)?)),
        }
    }

    fn tparams(&self, n: Option<Node>) -> R {
        let Some(n) = n else { return Ok(String::new()) };
        let mut out = Vec::new();
        for p in kids(n) {
            let k = kids(p);
            let name =
                k.iter().find(|c| matches!(c.kind(), "type_identifier" | "identifier")).map_or("T", |c| self.t(*c));
            match k.iter().find(|c| c.kind() == "type_bound") {
                Some(b) => {
                    let bounds = kids(*b);
                    if bounds.len() > 1 {
                        return self.fail(p, "a type parameter with several bounds");
                    }
                    out.push(format!("{name} : {}", self.ty(bounds[0])?));
                }
                None => out.push(name.to_owned()),
            }
        }
        Ok(format!("<{}>", out.join(", ")))
    }

    fn declarator_type(&self, base: &str, d: Node) -> String {
        match d.child_by_field_name("dimensions") {
            Some(dims) => {
                let mut out = base.to_owned();
                for i in 0..self.t(dims).matches('[').count() {
                    out = array_of(&out, i == 0);
                }
                out
            }
            None => base.to_owned(),
        }
    }

    // ---- what the code does with names ----

    /// Names compared with or set to `null`.
    fn null_names(&self, scope: Node) -> HashSet<String> {
        let mut out = HashSet::new();
        let name = |n: Node| match n.kind() {
            "identifier" => Some(self.t(n).to_owned()),
            "field_access" if n.child_by_field_name("object").is_some_and(|o| o.kind() == "this") => {
                n.child_by_field_name("field").map(|f| self.t(f).to_owned())
            }
            _ => None,
        };
        let mut stack = vec![scope];
        while let Some(n) = stack.pop() {
            match n.kind() {
                "binary_expression" => {
                    let op = n.child_by_field_name("operator").map(|o| self.t(o));
                    if let (Some("==" | "!="), Some(l), Some(r)) =
                        (op, n.child_by_field_name("left"), n.child_by_field_name("right"))
                    {
                        if r.kind() == "null_literal" {
                            out.extend(name(l));
                        } else if l.kind() == "null_literal" {
                            out.extend(name(r));
                        }
                    }
                }
                "assignment_expression" => {
                    if let (Some(l), Some(r)) = (n.child_by_field_name("left"), n.child_by_field_name("right"))
                        && r.kind() == "null_literal"
                    {
                        out.extend(name(l));
                    }
                }
                "variable_declarator" => {
                    if let (Some(nm), Some(v)) = (n.child_by_field_name("name"), n.child_by_field_name("value"))
                        && v.kind() == "null_literal"
                    {
                        out.insert(self.t(nm).to_owned());
                    }
                }
                _ => {}
            }
            stack.extend(kids(n));
        }
        out
    }

    /// How often each name is assigned or incremented in `scope`; `this.f` counts as `this.f`.
    fn assignments(&self, scope: Node) -> HashMap<String, usize> {
        let mut out = HashMap::new();
        let mut stack = vec![scope];
        while let Some(n) = stack.pop() {
            let target = match n.kind() {
                "assignment_expression" => n.child_by_field_name("left"),
                "update_expression" => kids(n).first().copied(),
                _ => None,
            };
            if let Some(t) = target {
                let name = match t.kind() {
                    "identifier" => Some(self.t(t).to_owned()),
                    "field_access" if t.child_by_field_name("object").is_some_and(|o| o.kind() == "this") => {
                        t.child_by_field_name("field").map(|f| format!("this.{}", self.t(f)))
                    }
                    _ => None,
                };
                if let Some(name) = name {
                    *out.entry(name).or_insert(0) += 1;
                }
            }
            stack.extend(kids(n));
        }
        out
    }

    /// Names assigned by an assignment used as a value.
    fn assigned_in_expressions(&self, scope: Node) -> HashSet<String> {
        let mut out = HashSet::new();
        let mut stack = vec![scope];
        while let Some(n) = stack.pop() {
            if n.kind() == "assignment_expression"
                && n.parent().is_some_and(|p| p.kind() != "expression_statement" && p.kind() != "for_statement")
                && let Some(l) = n.child_by_field_name("left").filter(|l| l.kind() == "identifier")
            {
                out.insert(self.t(l).to_owned());
            }
            stack.extend(kids(n));
        }
        out
    }

    /// Whether `body` returns a local made with `new T[n]` of a reference type, whose elements
    /// are nullable in Kotlin.
    fn returns_null_array(&self, body: Node) -> bool {
        let mut made = HashSet::new();
        let mut returned = Vec::new();
        let mut stack = vec![body];
        while let Some(n) = stack.pop() {
            match n.kind() {
                "lambda_expression" | "class_body" => continue,
                "variable_declarator" => {
                    if let (Some(nm), Some(v)) = (n.child_by_field_name("name"), n.child_by_field_name("value"))
                        && v.kind() == "array_creation_expression"
                        && v.child_by_field_name("value").is_none()
                        && v.child_by_field_name("type").is_some_and(|t| primitive(self.t(t)).is_none())
                    {
                        made.insert(self.t(nm).to_owned());
                    }
                }
                "return_statement" => {
                    if let Some(v) = kids(n).first().filter(|v| v.kind() == "identifier") {
                        returned.push(self.t(*v).to_owned());
                    }
                }
                _ => {}
            }
            stack.extend(kids(n));
        }
        returned.iter().any(|r| made.contains(r))
    }

    fn returns_null(&self, body: Node) -> bool {
        let mut stack = vec![body];
        while let Some(n) = stack.pop() {
            match n.kind() {
                "lambda_expression" | "class_body" => continue,
                "return_statement" => {
                    let v = kids(n).first().copied();
                    let null = |x: Option<Node>| x.is_some_and(|x| x.kind() == "null_literal");
                    if null(v)
                        || v.is_some_and(|v| {
                            v.kind() == "ternary_expression"
                                && (null(v.child_by_field_name("consequence"))
                                    || null(v.child_by_field_name("alternative")))
                        })
                    {
                        return true;
                    }
                }
                _ => {}
            }
            stack.extend(kids(n));
        }
        false
    }

    /// Whether `body` has a statement of `kind` that is not inside a nested loop, lambda or class.
    fn has_jump(&self, body: Node, kind: &str, stop_at_switch: bool) -> bool {
        let mut stack = kids(body);
        while let Some(n) = stack.pop() {
            match n.kind() {
                k if k == kind && kids(n).is_empty() => return true,
                "for_statement"
                | "enhanced_for_statement"
                | "while_statement"
                | "do_statement"
                | "lambda_expression"
                | "class_body" => continue,
                "switch_expression" if stop_at_switch => continue,
                _ => stack.extend(kids(n)),
            }
        }
        false
    }

    fn has_return(&self, body: Node, except: Option<Node>) -> bool {
        let mut stack = kids(body);
        while let Some(n) = stack.pop() {
            if Some(n.id()) == except.map(|e| e.id()) {
                continue;
            }
            match n.kind() {
                "return_statement" => return true,
                "lambda_expression" | "class_body" => continue,
                _ => stack.extend(kids(n)),
            }
        }
        false
    }

    fn infer(&self, n: Node) -> Option<String> {
        let t = self.t(n);
        let s = |x: &str| Some(x.to_owned());
        match n.kind() {
            "decimal_integer_literal" | "hex_integer_literal" | "octal_integer_literal" | "binary_integer_literal" => {
                s(if t.ends_with(['l', 'L']) { "Long" } else { "Int" })
            }
            "decimal_floating_point_literal" => s(if t.ends_with(['f', 'F']) { "Float" } else { "Double" }),
            "string_literal" => s("String"),
            "character_literal" => s("Char"),
            "true" | "false" => s("Boolean"),
            "identifier" => self.var_type(t).map(|t| t.trim_end_matches('?').to_owned()),
            "field_access" => {
                let o = n.child_by_field_name("object")?;
                let f = n.child_by_field_name("field")?;
                if o.kind() == "this" {
                    self.classes.last()?.fields.get(self.t(f)).map(|t| t.trim_end_matches('?').to_owned())
                } else {
                    None
                }
            }
            "parenthesized_expression" => self.infer(*kids(n).first()?),
            "cast_expression" => self.ty(n.child_by_field_name("type")?).ok(),
            "object_creation_expression" => self.ty(n.child_by_field_name("type")?).ok(),
            "unary_expression" => match self.t(n.child_by_field_name("operator")?) {
                "!" => s("Boolean"),
                _ => self.infer(n.child_by_field_name("operand")?),
            },
            "update_expression" => self.infer(*kids(n).first()?),
            "binary_expression" => {
                let op = self.t(n.child_by_field_name("operator")?);
                let (l, r) = (self.infer(n.child_by_field_name("left")?), self.infer(n.child_by_field_name("right")?));
                match op {
                    "==" | "!=" | "<" | ">" | "<=" | ">=" | "&&" | "||" => s("Boolean"),
                    "+" if l.as_deref() == Some("String") || r.as_deref() == Some("String") => s("String"),
                    "<<" | ">>" | ">>>" => l.filter(|t| t == "Long").or(Some("Int".to_owned())),
                    "&" | "|" | "^" if l.as_deref() == Some("Boolean") => s("Boolean"),
                    "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" => {
                        let (l, r) = (l?, r?);
                        let (a, b) = (rank(&l)?.max(3), rank(&r)?.max(3));
                        Some(if a >= b { l } else { r }).map(|t| if rank(&t)? < 3 { s("Int") } else { Some(t) })?
                    }
                    _ => None,
                }
            }
            "method_invocation" => match self.t(n.child_by_field_name("name")?) {
                "length" | "size" | "indexOf" | "lastIndexOf" | "compareTo" | "hashCode" => s("Int"),
                "toString" | "substring" | "trim" | "toUpperCase" | "toLowerCase" | "concat" | "repeat" | "strip" => {
                    s("String")
                }
                "equals" | "isEmpty" | "contains" | "startsWith" | "endsWith" | "equalsIgnoreCase" => s("Boolean"),
                _ => None,
            },
            _ => None,
        }
    }

    // ---- files and classes ----

    fn scan(&mut self, root: Node) {
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            match n.kind() {
                "class_declaration" | "record_declaration" | "enum_declaration" | "interface_declaration" => {
                    if let Some(name) = n.child_by_field_name("name") {
                        let name = self.t(name).to_owned();
                        match n.kind() {
                            "interface_declaration" => {
                                self.interfaces.insert(name.clone());
                            }
                            "enum_declaration" => {
                                self.enums.insert(name.clone());
                            }
                            "record_declaration" => {
                                let comps = n
                                    .child_by_field_name("parameters")
                                    .map(kids)
                                    .unwrap_or_default()
                                    .into_iter()
                                    .filter_map(|p| p.child_by_field_name("name").map(|x| self.t(x).to_owned()))
                                    .collect();
                                self.records.insert(name.clone(), comps);
                            }
                            _ => {}
                        }
                        self.declared.insert(name);
                    }
                }
                "superclass" => {
                    if let Some(t) = kids(n).first() {
                        let name = self.t(*t);
                        let base = name.split('<').next().unwrap_or(name);
                        self.extended.insert(base.rsplit('.').next().unwrap_or(base).trim().to_owned());
                    }
                }
                _ => {}
            }
            stack.extend(kids(n));
        }
    }

    fn file(&mut self, root: Node) -> String {
        self.scan(root);
        let mut out = String::new();
        let mut prev = "";
        for n in all_kids(root) {
            let piece = match n.kind() {
                "package_declaration" => {
                    let name = kids(n).into_iter().find(|k| !k.kind().contains("annotation")).map_or("", |k| self.t(k));
                    format!("package {name}\n")
                }
                "import_declaration" => match self.import(n) {
                    Some(s) => s,
                    None => continue,
                },
                "line_comment" | "block_comment" => format!("{}\n", self.t(n)),
                "class_declaration"
                | "interface_declaration"
                | "enum_declaration"
                | "record_declaration"
                | "annotation_type_declaration" => match self.class_decl(n, 0, None) {
                    Ok(s) => s,
                    Err(e) => self.commented(n, e, 0),
                },
                _ => {
                    let why = format!("line {}: `{}`", n.start_position().row + 1, n.kind());
                    self.commented(n, why, 0)
                }
            };
            let together = prev == n.kind() && prev == "import_declaration" || is_comment_kind(prev);
            if !out.is_empty() && !together {
                out.push('\n');
            }
            out += &piece;
            prev = n.kind();
        }
        out
    }

    fn import(&self, n: Node) -> Option<String> {
        let t = self.t(n).trim().trim_start_matches("import").trim().trim_end_matches(';').trim();
        let t = t.strip_prefix("static").map_or(t, str::trim);
        let body: String = t.split_whitespace().collect();
        let last = body.rsplit('.').next().unwrap_or("");
        let collection =
            matches!(last, "List" | "Map" | "Set" | "Collection" | "Iterator" | "Iterable" | "ListIterator" | "Entry");
        if body.starts_with("java.util.") && collection {
            return None;
        }
        Some(format!("import {body}\n"))
    }

    fn class_decl(&mut self, n: Node, ind: usize, outer: Option<Kind>) -> R {
        let kind = match n.kind() {
            "class_declaration" => Kind::Class,
            "interface_declaration" => Kind::Interface,
            "enum_declaration" => Kind::Enum,
            "record_declaration" => Kind::Record,
            _ => return self.fail(n, "an annotation type"),
        };
        let name = self.t(self.field_of(n, "name")?).to_owned();
        let body = n.child_by_field_name("body");
        let all = body.map(all_kids).unwrap_or_default();
        let (constants, members): (Vec<Node>, Vec<Node>) = if kind == Kind::Enum {
            let constants = all.iter().copied().filter(|k| k.kind() == "enum_constant").collect();
            let members =
                all.iter().find(|k| k.kind() == "enum_body_declarations").map(|d| all_kids(*d)).unwrap_or_default();
            (constants, members)
        } else {
            (Vec::new(), all)
        };
        let null_names = body.map(|b| self.null_names(b)).unwrap_or_default();
        let mut cx = ClassCx::default();
        for f in members.iter().filter(|m| matches!(m.kind(), "field_declaration" | "constant_declaration")) {
            let ty = f.child_by_field_name("type").and_then(|t| self.ty(t).ok()).unwrap_or_default();
            let fm = self.mods(*f);
            for d in declarators(*f) {
                let Some(nm) = d.child_by_field_name("name").map(|x| self.t(x).to_owned()) else { continue };
                let nullable = null_names.contains(&nm)
                    || d.child_by_field_name("value").is_some_and(|v| v.kind() == "null_literal")
                    || fm.nullable();
                let ty = self.declarator_type(&ty, d);
                cx.fields.insert(nm.clone(), if nullable { format!("{ty}?") } else { ty });
                if nullable {
                    cx.nullable.insert(nm);
                }
            }
        }
        if kind == Kind::Record {
            for p in n.child_by_field_name("parameters").map(kids).unwrap_or_default() {
                if let (Some(nm), Some(t)) = (p.child_by_field_name("name"), p.child_by_field_name("type")) {
                    cx.fields.insert(self.t(nm).to_owned(), self.ty(t).unwrap_or_default());
                }
            }
        }
        for m in members.iter().filter(|m| m.kind() == "method_declaration") {
            if let Some(p) = m.child_by_field_name("name").and_then(|nm| property_of(self.t(nm))) {
                cx.accessors.insert(p);
            }
        }
        self.classes.push(cx);
        self.kinds.push(kind);
        let r = self.class_inner(n, ind, outer, kind, &name, &constants, &members);
        self.kinds.pop();
        self.classes.pop();
        r
    }

    #[allow(clippy::too_many_arguments)]
    fn class_inner(
        &mut self,
        n: Node,
        ind: usize,
        outer: Option<Kind>,
        kind: Kind,
        name: &str,
        constants: &[Node],
        members: &[Node],
    ) -> R {
        let p = pad(ind);
        let m = self.mods(n);
        let local = outer.is_none() && ind > 0;
        let superclass = n.child_by_field_name("superclass").and_then(|s| kids(s).into_iter().next());
        let ctors: Vec<Node> = members.iter().copied().filter(|k| k.kind() == "constructor_declaration").collect();
        let tparams = self.tparams(n.child_by_field_name("type_parameters"))?;
        let utility = kind == Kind::Class
            && !self.fragment
            && superclass.is_none()
            && n.child_by_field_name("interfaces").is_none()
            && tparams.is_empty()
            && !self.extended.contains(name)
            && !m.has("abstract")
            && members.iter().any(|k| !is_comment(*k) && k.kind() != "constructor_declaration")
            && members.iter().all(|k| {
                is_comment(*k)
                    || (k.kind() != "constructor_declaration"
                        && !k.kind().ends_with("_declaration")
                        && k.kind() != "block")
                    || (k.kind() == "constructor_declaration" && self.mods(*k).has("private"))
                    || (k.kind() != "constructor_declaration" && self.mods(*k).has("static"))
            });
        let open =
            kind == Kind::Class && !utility && (m.has("abstract") || (!m.has("final") && self.extended.contains(name)));
        let enum_open = kind == Kind::Enum && constants.iter().any(|c| c.child_by_field_name("body").is_some());
        let keyword = match kind {
            Kind::Interface => "interface".to_owned(),
            Kind::Enum => "enum class".into(),
            Kind::Record => "data class".into(),
            _ if utility => "object".into(),
            _ => {
                let inner =
                    matches!(outer, Some(Kind::Class | Kind::Enum | Kind::Record | Kind::Object)) && !m.has("static");
                let modality = if m.has("abstract") {
                    "abstract "
                } else if open {
                    "open "
                } else {
                    ""
                };
                format!("{}{modality}class", if inner { "inner " } else { "" })
            }
        };
        let mut plan = Plan { secondary: ctors.len() > 1, superclass: superclass.is_some(), ..Plan::default() };
        let mut primary = String::new();
        let mut super_args = String::new();
        if kind == Kind::Record {
            self.scopes.push(HashMap::new());
            let params = self.params(n.child_by_field_name("parameters"), &HashSet::new(), false);
            self.scopes.pop();
            let params = params?;
            let props: Vec<String> = params.split(", ").filter(|s| !s.is_empty()).map(|s| format!("val {s}")).collect();
            primary = format!("({})", props.join(", "));
            if let Some(c) = members.iter().find(|k| k.kind() == "compact_constructor_declaration") {
                let body = self.field_of(*c, "body")?;
                self.returns.push("Unit".into());
                let init = self.block_inner(body, ind + 2);
                self.returns.pop();
                plan.init = Some(format!("{}init {{\n{init}{}}}\n", pad(ind + 1), pad(ind + 1)));
            }
        } else if ctors.len() == 1 && !utility {
            let pr = self.primary(ctors[0], ind, members, kind)?;
            primary = pr.0;
            super_args = pr.1;
            plan.folded = pr.2;
            plan.init = pr.3;
            plan.assigned = pr.4;
        }
        let mut supers = Vec::new();
        if let Some(sc) = superclass {
            let st = self.ty(sc)?;
            supers.push(if plan.secondary { st } else { format!("{st}({super_args})") });
        }
        let mut c = n.walk();
        for k in n.children(&mut c) {
            if matches!(k.kind(), "super_interfaces" | "extends_interfaces") {
                for list in kids(k) {
                    for t in kids(list) {
                        supers.push(self.ty(t)?);
                    }
                }
            }
        }
        let mut out = self.annotations(&m, &p);
        let vis = if local || utility && outer.is_none() && m.has("public") {
            ""
        } else {
            vis(&m, outer == Some(Kind::Interface))
        };
        let shown = if utility { "" } else { tparams.as_str() };
        out += &format!("{p}{vis}{keyword} {name}{shown}{primary}");
        if !supers.is_empty() {
            out += &format!(" : {}", supers.join(", "));
        }
        let mut inner = String::new();
        let has_members = members.iter().any(|k| !is_comment(*k));
        for (i, c) in constants.iter().enumerate() {
            let cname = esc(self.t(self.field_of(*c, "name")?));
            let args = match c.child_by_field_name("arguments") {
                Some(a) => format!("({})", self.args(&kids(a))?),
                None => String::new(),
            };
            let body = match c.child_by_field_name("body") {
                Some(b) => {
                    self.classes.push(ClassCx::default());
                    let members = self.body(Kind::Object, &all_kids(b), ind + 2, &Plan::default(), false, false);
                    self.classes.pop();
                    format!(" {{\n{members}{}}}", pad(ind + 1))
                }
                None => String::new(),
            };
            let sep = if i + 1 < constants.len() {
                ","
            } else if has_members {
                ";"
            } else {
                ""
            };
            inner += &format!("{}{cname}{args}{body}{sep}\n", pad(ind + 1));
        }
        let body = self.body(kind, members, ind + 1, &plan, open || enum_open, utility);
        if !inner.is_empty() && !body.is_empty() {
            inner.push('\n');
        }
        inner += &body;
        if inner.trim().is_empty() {
            out.push('\n');
        } else {
            out += &format!(" {{\n{inner}{p}}}\n");
        }
        Ok(out)
    }

    /// The parameters of the only constructor, the superclass arguments, the fields it declares,
    /// its `init` block and the fields that block assigns.
    #[allow(clippy::type_complexity)]
    fn primary(
        &mut self,
        ctor: Node,
        ind: usize,
        members: &[Node],
        kind: Kind,
    ) -> Result<(String, String, HashSet<String>, Option<String>, HashSet<String>), String> {
        let cm = self.mods(ctor);
        let body = self.field_of(ctor, "body")?;
        let mut later: HashMap<String, (String, bool, &'static str)> = HashMap::new();
        for f in members.iter().filter(|k| k.kind() == "field_declaration") {
            let fm = self.mods(*f);
            if fm.has("static") {
                continue;
            }
            for d in declarators(*f) {
                if d.child_by_field_name("value").is_some() {
                    continue;
                }
                let Some(nm) = d.child_by_field_name("name").map(|x| self.t(x).to_owned()) else { continue };
                let ty = self.classes.last().and_then(|c| c.fields.get(&nm).cloned()).unwrap_or_default();
                later.insert(nm, (ty, fm.has("final"), vis(&fm, false)));
            }
        }
        let null_names = self.null_names(body);
        self.scopes.push(HashMap::new());
        let params = self.param_list(ctor.child_by_field_name("parameters"), &null_names, false);
        let r = params.and_then(|params| self.primary_body(ctor, body, ind, kind, &cm, &later, params));
        self.scopes.pop();
        r
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    fn primary_body(
        &mut self,
        ctor: Node,
        body: Node,
        ind: usize,
        kind: Kind,
        cm: &Mods,
        later: &HashMap<String, (String, bool, &'static str)>,
        params: Vec<(String, String, bool)>,
    ) -> Result<(String, String, HashSet<String>, Option<String>, HashSet<String>), String> {
        let stmts = all_kids(body);
        let mut counts: HashMap<String, usize> = HashMap::new();
        for (name, n) in self.assignments(body) {
            *counts.entry(name.strip_prefix("this.").unwrap_or(&name).to_owned()).or_insert(0) += n;
        }
        let mut skip = HashSet::new();
        let mut super_args = String::new();
        if let Some(i) = stmts.iter().position(|s| !is_comment(*s))
            && stmts[i].kind() == "explicit_constructor_invocation"
        {
            let call = stmts[i];
            if self.t(self.field_of(call, "constructor")?) != "super" {
                return self.fail(call, "this(…) in the only constructor");
            }
            super_args = self.args(&kids(self.field_of(call, "arguments")?))?;
            skip.insert(i);
        }
        let mut folded = HashSet::new();
        for (i, s) in stmts.iter().enumerate() {
            if s.kind() != "expression_statement" {
                continue;
            }
            let Some(a) = kids(*s).first().copied().filter(|a| a.kind() == "assignment_expression") else { continue };
            if a.child_by_field_name("operator").map(|o| self.t(o)) != Some("=") {
                continue;
            }
            let (Some(left), Some(right)) = (a.child_by_field_name("left"), a.child_by_field_name("right")) else {
                continue;
            };
            let target = match left.kind() {
                "field_access" if left.child_by_field_name("object").is_some_and(|o| o.kind() == "this") => {
                    left.child_by_field_name("field").map(|f| self.t(f))
                }
                _ => None,
            };
            let Some(target) = target else { continue };
            if right.kind() != "identifier" || self.t(right) != target || folded.contains(target) {
                continue;
            }
            let (Some((fty, _, _)), Some(p)) = (later.get(target), params.iter().find(|p| p.0 == target)) else {
                continue;
            };
            if p.2 || p.1.trim_end_matches('?') != fty.trim_end_matches('?') || counts.get(target) != Some(&1) {
                continue;
            }
            folded.insert(target.to_owned());
            skip.insert(i);
        }
        let text: Vec<String> = params
            .iter()
            .map(|(nm, kt, vararg)| match later.get(nm).filter(|_| folded.contains(nm)) {
                Some((fty, fin, fvis)) => format!(
                    "{}{fvis}{} {}: {fty}",
                    if self.clashes(nm, fvis) { "@JvmField " } else { "" },
                    if *fin { "val" } else { "var" },
                    esc(nm)
                ),
                None if *vararg => format!("vararg {}: {kt}", esc(nm)),
                None => format!("{}: {kt}", esc(nm)),
            })
            .collect();
        self.returns.push("Unit".into());
        let mut init = String::new();
        for (i, s) in stmts.iter().enumerate() {
            if skip.contains(&i) {
                continue;
            }
            init += &self.statement_or_comment(*s, ind + 2);
        }
        self.returns.pop();
        let init = (!init.trim().is_empty()).then(|| format!("{}init {{\n{init}{}}}\n", pad(ind + 1), pad(ind + 1)));
        let assigned: HashSet<String> =
            counts.keys().filter(|n| later.contains_key(*n) && !folded.contains(*n)).cloned().collect();
        let cvis = if kind == Kind::Enum {
            ""
        } else if cm.has("private") {
            "private "
        } else if cm.has("protected") {
            "protected "
        } else {
            ""
        };
        let _ = ctor;
        let head = if !cvis.is_empty() {
            format!(" {cvis}constructor({})", text.join(", "))
        } else if text.is_empty() {
            String::new()
        } else {
            format!("({})", text.join(", "))
        };
        Ok((head, super_args, folded, init, assigned))
    }

    fn body(&mut self, kind: Kind, members: &[Node], ind: usize, plan: &Plan, open: bool, utility: bool) -> String {
        let mut out = String::new();
        let mut companion = String::new();
        let last_field = members.iter().rposition(|m| m.kind() == "field_declaration" && !self.mods(*m).has("static"));
        let mut init_done = plan.init.is_none();
        let mut pending: Vec<Node> = Vec::new();
        for (i, m) in members.iter().enumerate() {
            if is_comment(*m) {
                pending.push(*m);
                continue;
            }
            let mods = self.mods(*m);
            let field = matches!(m.kind(), "field_declaration" | "constant_declaration");
            let to_companion = !utility
                && !self.fragment
                && (matches!(m.kind(), "static_initializer")
                    || (matches!(m.kind(), "field_declaration" | "method_declaration") && mods.has("static"))
                    || (kind == Kind::Interface && field));
            let mind = if to_companion { ind + 1 } else { ind };
            let res = match m.kind() {
                "field_declaration" | "constant_declaration" => {
                    self.field(*m, mind, kind, plan, to_companion || utility || kind == Kind::Interface)
                }
                "method_declaration" => self.method(*m, mind, kind, open, mods.has("static")),
                "constructor_declaration" => {
                    if plan.secondary {
                        self.secondary(*m, ind, plan.superclass)
                    } else if utility {
                        Ok(String::new())
                    } else if !init_done && last_field.is_none() {
                        init_done = true;
                        Ok(plan.init.clone().unwrap_or_default())
                    } else {
                        Ok(String::new())
                    }
                }
                "compact_constructor_declaration" => Ok(String::new()),
                "class_declaration"
                | "interface_declaration"
                | "enum_declaration"
                | "record_declaration"
                | "annotation_type_declaration" => self.class_decl(*m, ind, Some(kind)),
                "static_initializer" => match kids(*m).first() {
                    Some(b) => {
                        let body = self.block_inner(*b, mind + 1);
                        Ok(format!("{}init {{\n{body}{}}}\n", pad(mind), pad(mind)))
                    }
                    None => Ok(String::new()),
                },
                "block" => {
                    let body = self.block_inner(*m, ind + 1);
                    Ok(format!("{}init {{\n{body}{}}}\n", pad(ind), pad(ind)))
                }
                k => self.fail(*m, format!("`{k}`")),
            };
            let text = match res {
                Ok(s) => s,
                Err(e) => self.commented(*m, e, mind),
            };
            let dest = if to_companion { &mut companion } else { &mut out };
            if !text.is_empty() || !pending.is_empty() {
                if !dest.is_empty() {
                    let prev_field = dest.lines().last().is_some_and(|l| {
                        let l = l.trim_start();
                        l.starts_with("val ")
                            || l.starts_with("var ")
                            || l.contains(" val ")
                            || l.contains(" var ")
                            || l.starts_with("const ")
                            || l.starts_with("lateinit ")
                            || l.starts_with('@')
                    });
                    if !(field && prev_field && pending.is_empty()) {
                        dest.push('\n');
                    }
                }
                for c in pending.drain(..) {
                    dest.push_str(&format!("{}{}\n", pad(mind), self.t(c)));
                }
                dest.push_str(&text);
            }
            if Some(i) == last_field && !init_done {
                init_done = true;
                out.push('\n');
                out += plan.init.as_deref().unwrap_or("");
            }
        }
        for c in pending {
            out += &format!("{}{}\n", pad(ind), self.t(c));
        }
        if !init_done {
            out += plan.init.as_deref().unwrap_or("");
        }
        if !companion.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out += &format!("{}companion object {{\n{companion}{}}}\n", pad(ind), pad(ind));
        }
        out
    }

    fn field(&mut self, f: Node, ind: usize, kind: Kind, plan: &Plan, in_object: bool) -> R {
        let p = pad(ind);
        let m = self.mods(f);
        let base = self.ty(self.field_of(f, "type")?)?;
        let statik = m.has("static") || kind == Kind::Interface;
        let fin = m.has("final") || kind == Kind::Interface;
        let mut out = self.annotations(&m, &p);
        if m.has("volatile") {
            out += &format!("{p}@Volatile\n");
        }
        if m.has("transient") {
            out += &format!("{p}@Transient\n");
        }
        let fvis = vis(&m, kind == Kind::Interface);
        for d in declarators(f) {
            let name = self.t(self.field_of(d, "name")?).to_owned();
            if plan.folded.contains(&name) {
                continue;
            }
            let ty = self.declarator_type(&base, d);
            let value = d.child_by_field_name("value");
            let nullable = self.nullable_field(&name, true) || value.is_some_and(|v| v.kind() == "null_literal");
            let mut kt = if nullable { format!("{ty}?") } else { ty.clone() };
            let jf = if self.clashes(&name, fvis) { "@JvmField " } else { "" };
            let line = match value {
                Some(v) => {
                    let val = self.expr_as(v, &kt)?;
                    if let Some(rest) = val.strip_prefix("arrayOfNulls<") {
                        kt = format!("Array<{}?>", rest.split('>').next().unwrap_or(""));
                    }
                    let constant = statik
                        && fin
                        && in_object
                        && !nullable
                        && (is_primitive_kt(&ty) || ty == "String")
                        && self.is_constant(v);
                    let kw = if constant {
                        "const val"
                    } else if fin {
                        "val"
                    } else {
                        "var"
                    };
                    let jf = if constant { "" } else { jf };
                    format!("{p}{jf}{fvis}{kw} {}: {kt} = {val}\n", esc(&name))
                }
                None if plan.assigned.contains(&name) => {
                    format!("{p}{jf}{fvis}{} {}: {kt}\n", if fin { "val" } else { "var" }, esc(&name))
                }
                None => match default_value(&ty) {
                    _ if nullable => format!("{p}{jf}{fvis}var {}: {kt} = null\n", esc(&name)),
                    Some(dv) => format!("{p}{jf}{fvis}var {}: {kt} = {dv}\n", esc(&name)),
                    None if !jf.is_empty() => format!("{p}{jf}{fvis}var {}: {kt}? = null\n", esc(&name)),
                    None => format!("{p}{fvis}lateinit var {}: {kt}\n", esc(&name)),
                },
            };
            out += &line;
        }
        Ok(out)
    }

    fn clashes(&self, name: &str, vis: &str) -> bool {
        vis != "private " && self.classes.last().is_some_and(|c| c.accessors.contains(name))
    }

    fn is_constant(&self, n: Node) -> bool {
        match n.kind() {
            "decimal_integer_literal"
            | "hex_integer_literal"
            | "binary_integer_literal"
            | "octal_integer_literal"
            | "decimal_floating_point_literal"
            | "string_literal"
            | "character_literal"
            | "true"
            | "false" => true,
            "unary_expression" | "binary_expression" | "parenthesized_expression" => {
                kids(n).into_iter().all(|k| self.is_constant(k))
            }
            _ => false,
        }
    }

    /// The parameters as `(name, type, vararg)`, declared in the current scope.
    fn param_list(
        &mut self,
        n: Option<Node>,
        nullable: &HashSet<String>,
        equals: bool,
    ) -> Result<Vec<(String, String, bool)>, String> {
        let mut out = Vec::new();
        for prm in n.map(kids).unwrap_or_default() {
            match prm.kind() {
                "formal_parameter" => {
                    let m = self.mods(prm);
                    let name = self.t(self.field_of(prm, "name")?).to_owned();
                    let mut ty = self.ty(self.field_of(prm, "type")?)?;
                    if let Some(d) = prm.child_by_field_name("dimensions") {
                        for i in 0..self.t(d).matches('[').count() {
                            ty = array_of(&ty, i == 0);
                        }
                    }
                    if nullable.contains(&name) || m.nullable() || (equals && ty == "Any") {
                        ty.push('?');
                    }
                    self.declare(&name, ty.clone());
                    out.push((name, ty, false));
                }
                "spread_parameter" => {
                    let k = kids(prm);
                    let Some(d) = k.iter().find(|c| c.kind() == "variable_declarator") else {
                        return self.fail(prm, "a parameter");
                    };
                    let Some(t) = k.iter().find(|c| !matches!(c.kind(), "variable_declarator" | "modifiers")) else {
                        return self.fail(prm, "a parameter");
                    };
                    let name = self.t(self.field_of(*d, "name")?).to_owned();
                    let ty = self.ty(*t)?;
                    self.declare(&name, array_of(&ty, true));
                    out.push((name, ty, true));
                }
                "receiver_parameter" => {}
                _ => return self.fail(prm, "a parameter"),
            }
        }
        Ok(out)
    }

    fn params(&mut self, n: Option<Node>, nullable: &HashSet<String>, equals: bool) -> R {
        let list = self.param_list(n, nullable, equals)?;
        Ok(list
            .into_iter()
            .map(|(n, t, v)| format!("{}{}: {t}", if v { "vararg " } else { "" }, esc(&n)))
            .collect::<Vec<_>>()
            .join(", "))
    }

    fn method(&mut self, n: Node, ind: usize, kind: Kind, open: bool, statik: bool) -> R {
        let p = pad(ind);
        let m = self.mods(n);
        let name = self.t(self.field_of(n, "name")?).to_owned();
        let body = n.child_by_field_name("body");
        let mut out = self.annotations(&m, &p);
        if statik && !self.fragment {
            out += &format!("{p}@JvmStatic\n");
        }
        if m.has("synchronized") {
            out += &format!("{p}@Synchronized\n");
        }
        let mut c = n.walk();
        if let Some(throws) = n.children(&mut c).find(|k| k.kind() == "throws") {
            let types = kids(throws)
                .into_iter()
                .map(|t| self.ty(t).map(|t| format!("{t}::class")))
                .collect::<Result<Vec<_>, _>>()?;
            out += &format!("{p}@Throws({})\n", types.join(", "));
        }
        let fvis = if kind == Kind::Interface && !m.has("private") { "" } else { vis(&m, kind == Kind::Object) };
        let over = m.overrides();
        let modality = if m.has("abstract") && kind != Kind::Interface {
            "abstract "
        } else if over {
            if m.has("final") && open { "final override " } else { "override " }
        } else if open && !m.has("final") && !m.has("private") && !statik && body.is_some() {
            "open "
        } else {
            ""
        };
        let external = if m.has("native") { "external " } else { "" };
        let tparams = self.tparams(n.child_by_field_name("type_parameters"))?;
        let tparams = if tparams.is_empty() { tparams } else { format!("{tparams} ") };
        let null_names = body.map(|b| self.null_names(b)).unwrap_or_default();
        let counts = body.map(|b| self.assignments(b)).unwrap_or_default();
        let mut rt = self.ty(self.field_of(n, "type")?)?;
        if body.is_some_and(|b| self.returns_null_array(b))
            && let Some(el) = rt.strip_prefix("Array<").and_then(|r| r.strip_suffix('>'))
            && !el.ends_with('?')
        {
            rt = format!("Array<{el}?>");
        }
        if rt != "Unit" && (body.is_some_and(|b| self.returns_null(b)) || m.nullable()) {
            rt.push('?');
        }
        let ret = if rt == "Unit" { String::new() } else { format!(": {rt}") };
        self.scopes.push(HashMap::new());
        let r = (|| {
            let list = self.param_list(n.child_by_field_name("parameters"), &null_names, name == "equals")?;
            let params = list
                .iter()
                .map(|(n, t, v)| format!("{}{}: {t}", if *v { "vararg " } else { "" }, esc(n)))
                .collect::<Vec<_>>()
                .join(", ");
            let mut head = format!("{p}{fvis}{modality}{external}fun {tparams}{}({params}){ret}", esc(&name));
            match body {
                None => head.push('\n'),
                Some(b) => {
                    let mut inner = String::new();
                    for (pn, _, _) in &list {
                        if counts.contains_key(pn) {
                            inner += &format!("{}var {} = {}\n", pad(ind + 1), esc(pn), esc(pn));
                        }
                    }
                    self.returns.push(rt.clone());
                    inner += &self.block_inner(b, ind + 1);
                    self.returns.pop();
                    head += &format!(" {{\n{inner}{p}}}\n");
                }
            }
            Ok(head)
        })();
        self.scopes.pop();
        r.map(|h| out + &h)
    }

    fn secondary(&mut self, c: Node, ind: usize, superclass: bool) -> R {
        let p = pad(ind);
        let m = self.mods(c);
        let cvis = if m.has("private") {
            "private "
        } else if m.has("protected") {
            "protected "
        } else {
            ""
        };
        let body = self.field_of(c, "body")?;
        let null_names = self.null_names(body);
        self.scopes.push(HashMap::new());
        let r = (|| {
            let params = self.params(c.child_by_field_name("parameters"), &null_names, false)?;
            let stmts = all_kids(body);
            let mut deleg = if superclass { " : super()".to_owned() } else { String::new() };
            let mut skip = None;
            if let Some(i) = stmts.iter().position(|s| !is_comment(*s))
                && stmts[i].kind() == "explicit_constructor_invocation"
            {
                let call = stmts[i];
                let who = self.t(self.field_of(call, "constructor")?);
                deleg = format!(" : {who}({})", self.args(&kids(self.field_of(call, "arguments")?))?);
                skip = Some(i);
            }
            self.returns.push("Unit".into());
            let mut inner = String::new();
            for (i, s) in stmts.iter().enumerate() {
                if Some(i) != skip {
                    inner += &self.statement_or_comment(*s, ind + 1);
                }
            }
            self.returns.pop();
            Ok(if inner.is_empty() {
                format!("{p}{cvis}constructor({params}){deleg}\n")
            } else {
                format!("{p}{cvis}constructor({params}){deleg} {{\n{inner}{p}}}\n")
            })
        })();
        self.scopes.pop();
        r
    }

    // ---- statements ----

    fn statement_or_comment(&mut self, s: Node, ind: usize) -> String {
        if is_comment(s) {
            return format!("{}{}\n", pad(ind), self.t(s));
        }
        match self.stmt(s, ind) {
            Ok(x) => x,
            Err(e) => self.commented(s, e, ind),
        }
    }

    fn block_inner(&mut self, b: Node, ind: usize) -> String {
        self.scopes.push(HashMap::new());
        let mut out = String::new();
        for s in all_kids(b) {
            out += &self.statement_or_comment(s, ind);
        }
        self.scopes.pop();
        out
    }

    fn braced(&mut self, body: Node, ind: usize) -> String {
        let inner = if body.kind() == "block" {
            self.block_inner(body, ind + 1)
        } else {
            self.scopes.push(HashMap::new());
            let s = self.statement_or_comment(body, ind + 1);
            self.scopes.pop();
            s
        };
        format!("{{\n{inner}{}}}", pad(ind))
    }

    fn cond(&mut self, n: Node) -> R {
        let c = self.field_of(n, "condition")?;
        let inner = if c.kind() == "parenthesized_expression" { kids(c).first().copied().unwrap_or(c) } else { c };
        self.ex(inner)
    }

    fn stmt(&mut self, n: Node, ind: usize) -> R {
        let p = pad(ind);
        self.ind = ind;
        match n.kind() {
            "local_variable_declaration" => self.local(n, ind),
            "expression_statement" => match kids(n).first() {
                Some(e) => Ok(format!("{p}{}\n", self.expr_stmt(*e)?)),
                None => Ok(String::new()),
            },
            "if_statement" => Ok(format!("{p}{}\n", self.if_stmt(n, ind)?)),
            "while_statement" => {
                let c = self.cond(n)?;
                Ok(format!("{p}while ({c}) {}\n", self.braced(self.field_of(n, "body")?, ind)))
            }
            "do_statement" => {
                let body = self.braced(self.field_of(n, "body")?, ind);
                Ok(format!("{p}do {body} while ({})\n", self.cond(n)?))
            }
            "for_statement" => self.for_stmt(n, ind),
            "enhanced_for_statement" => {
                let name = self.t(self.field_of(n, "name")?).to_owned();
                let tn = self.field_of(n, "type")?;
                let vt = if self.t(tn) == "var" { String::new() } else { self.ty(tn)? };
                let value = self.ex(self.field_of(n, "value")?)?;
                self.scopes.push(HashMap::new());
                self.declare(&name, vt);
                let body = self.braced(self.field_of(n, "body")?, ind);
                self.scopes.pop();
                Ok(format!("{p}for ({} in {value}) {body}\n", esc(&name)))
            }
            "return_statement" => match kids(n).first() {
                None => Ok(format!("{p}return\n")),
                Some(e) => {
                    let rt = self.returns.last().cloned().unwrap_or_default();
                    Ok(format!("{p}return {}\n", self.expr_as(*e, &rt)?))
                }
            },
            "throw_statement" => match kids(n).first() {
                Some(e) => Ok(format!("{p}throw {}\n", self.ex(*e)?)),
                None => self.fail(n, "throw"),
            },
            "break_statement" | "continue_statement" => {
                let kw = if n.kind() == "break_statement" { "break" } else { "continue" };
                match kids(n).first() {
                    Some(l) => Ok(format!("{p}{kw}@{}\n", self.t(*l))),
                    None => Ok(format!("{p}{kw}\n")),
                }
            }
            "block" => Ok(self.block_inner(n, ind)),
            "try_statement" => {
                let body = self.block_inner(self.field_of(n, "body")?, ind + 1);
                let handlers = self.handlers(n, ind)?;
                Ok(format!("{p}try {{\n{body}{p}}}{handlers}\n"))
            }
            "try_with_resources_statement" => self.try_resources(n, ind),
            "switch_expression" => Ok(format!("{p}{}\n", self.switch(n, ind, false)?)),
            "synchronized_statement" => {
                let k = kids(n);
                let (Some(lock), Some(body)) = (k.first(), k.last()) else { return self.fail(n, "synchronized") };
                let lock = match lock.kind() {
                    "parenthesized_expression" => self.ex(*kids(*lock).first().unwrap_or(lock))?,
                    _ => self.ex(*lock)?,
                };
                Ok(format!("{p}synchronized({lock}) {{\n{}{p}}}\n", self.block_inner(*body, ind + 1)))
            }
            "labeled_statement" => {
                let k = kids(n);
                let (Some(label), Some(inner)) = (k.first(), k.get(1)) else { return self.fail(n, "a label") };
                let inner = self.stmt(*inner, ind)?;
                Ok(format!("{p}{}@ {}", self.t(*label), inner.trim_start()))
            }
            "assert_statement" => {
                let k = kids(n);
                let Some(c) = k.first() else { return self.fail(n, "assert") };
                let c = self.ex(*c)?;
                match k.get(1) {
                    Some(m) => Ok(format!("{p}assert({c}) {{ {} }}\n", self.ex(*m)?)),
                    None => Ok(format!("{p}assert({c})\n")),
                }
            }
            "class_declaration" | "record_declaration" | "enum_declaration" | "interface_declaration" => {
                self.class_decl(n, ind.max(1), None).map(|s| {
                    // A local class: indented like the statements around it.
                    s.lines()
                        .map(|l| format!("{}{}\n", pad(ind), l.strip_prefix(&pad(ind.max(1))).unwrap_or(l)))
                        .collect()
                })
            }
            "explicit_constructor_invocation" => self.fail(n, "a constructor call after the first statement"),
            "yield_statement" => self.fail(n, "yield"),
            k => self.fail(n, format!("the statement `{k}`")),
        }
    }

    fn handlers(&mut self, n: Node, ind: usize) -> R {
        let p = pad(ind);
        let mut out = String::new();
        for c in kids(n) {
            match c.kind() {
                "catch_clause" => {
                    let Some(param) = kids(c).into_iter().find(|k| k.kind() == "catch_formal_parameter") else {
                        return self.fail(c, "catch");
                    };
                    let name = self.t(self.field_of(param, "name")?).to_owned();
                    let types =
                        kids(param).into_iter().find(|k| k.kind() == "catch_type").map(kids).unwrap_or_default();
                    let block = self.field_of(c, "body")?;
                    for t in types {
                        let tt = self.ty(t)?;
                        self.scopes.push(HashMap::new());
                        self.declare(&name, tt.clone());
                        let b = self.block_inner(block, ind + 1);
                        self.scopes.pop();
                        out += &format!(" catch ({}: {tt}) {{\n{b}{p}}}", esc(&name));
                    }
                }
                "finally_clause" => {
                    let Some(b) = kids(c).first().copied() else { continue };
                    out += &format!(" finally {{\n{}{p}}}", self.block_inner(b, ind + 1));
                }
                _ => {}
            }
        }
        Ok(out)
    }

    fn try_resources(&mut self, n: Node, ind: usize) -> R {
        let res = kids(self.field_of(n, "resources")?);
        let handled = kids(n).iter().any(|k| matches!(k.kind(), "catch_clause" | "finally_clause"));
        let base = if handled { ind + 1 } else { ind };
        self.scopes.push(HashMap::new());
        let r = (|| {
            let mut s = String::new();
            for (i, r) in res.iter().enumerate() {
                let (name, value) = match r.child_by_field_name("value") {
                    Some(v) => {
                        let name = self.t(self.field_of(*r, "name")?).to_owned();
                        let value = self.ex(v)?;
                        if let Some(t) = r.child_by_field_name("type").filter(|t| self.t(*t) != "var") {
                            let t = self.ty(t)?;
                            self.declare(&name, t);
                        }
                        (format!(" {} ->", esc(&name)), value)
                    }
                    None => (String::new(), self.ex(*kids(*r).first().unwrap_or(r))?),
                };
                s += &format!("{}{value}.use {{{name}\n", pad(base + i));
            }
            s += &self.block_inner(self.field_of(n, "body")?, base + res.len());
            for i in (0..res.len()).rev() {
                s += &format!("{}}}\n", pad(base + i));
            }
            if !handled {
                return Ok(s);
            }
            let p = pad(ind);
            Ok(format!("{p}try {{\n{s}{p}}}{}\n", self.handlers(n, ind)?))
        })();
        self.scopes.pop();
        r
    }

    fn if_stmt(&mut self, n: Node, ind: usize) -> R {
        let c = self.cond(n)?;
        let then = self.braced(self.field_of(n, "consequence")?, ind);
        let mut s = format!("if ({c}) {then}");
        if let Some(alt) = n.child_by_field_name("alternative") {
            if alt.kind() == "if_statement" {
                s += &format!(" else {}", self.if_stmt(alt, ind)?);
            } else {
                s += &format!(" else {}", self.braced(alt, ind));
            }
        }
        Ok(s)
    }

    fn local(&mut self, n: Node, ind: usize) -> R {
        let p = pad(ind);
        let tn = self.field_of(n, "type")?;
        let infer = self.t(tn) == "var";
        let base = if infer { String::new() } else { self.ty(tn)? };
        let scope = n.parent().unwrap_or(n);
        let counts = self.assignments(scope);
        let null_names = self.null_names(scope);
        let in_expr = self.assigned_in_expressions(scope);
        let mut out = String::new();
        for d in declarators(n) {
            let name = self.t(self.field_of(d, "name")?).to_owned();
            let mut ty = self.declarator_type(&base, d);
            let value = d.child_by_field_name("value");
            if !infer && null_names.contains(&name) {
                ty.push('?');
            }
            let kw = if counts.contains_key(&name) || value.is_none() { "var" } else { "val" };
            let line = match value {
                Some(v) => {
                    let val = self.expr_as(v, &ty)?;
                    if let Some(rest) = val.strip_prefix("arrayOfNulls<") {
                        ty = format!("Array<{}?>", rest.split('>').next().unwrap_or(""));
                    }
                    if infer {
                        format!("{p}{kw} {} = {val}\n", esc(&name))
                    } else {
                        format!("{p}{kw} {}: {ty} = {val}\n", esc(&name))
                    }
                }
                None if in_expr.contains(&name) && !infer => {
                    self.captured.insert(name.clone());
                    if !ty.ends_with('?') {
                        ty.push('?');
                    }
                    format!("{p}var {}: {ty} = null\n", esc(&name))
                }
                None => format!("{p}var {}: {ty}\n", esc(&name)),
            };
            let known = if infer { value.and_then(|v| self.infer(v)).unwrap_or_default() } else { ty };
            self.declare(&name, known);
            out += &line;
        }
        Ok(out)
    }

    fn for_stmt(&mut self, n: Node, ind: usize) -> R {
        let p = pad(ind);
        let inits = fields(n, "init");
        let updates = fields(n, "update");
        let cond = n.child_by_field_name("condition");
        let body = self.field_of(n, "body")?;
        if let Some((var, range)) = self.for_range(&inits, cond, &updates, body)? {
            self.scopes.push(HashMap::new());
            self.declare(&var, "Int".into());
            let b = self.braced(body, ind);
            self.scopes.pop();
            return Ok(format!("{p}for ({} in {range}) {b}\n", esc(&var)));
        }
        if self.has_jump(body, "continue_statement", false) {
            return self.fail(n, "a for loop with continue");
        }
        let mut out = String::new();
        for i in &inits {
            if i.kind() == "local_variable_declaration" {
                out += &self.local(*i, ind)?;
            } else {
                out += &format!("{p}{}\n", self.expr_stmt(*i)?);
            }
        }
        let c = match cond {
            Some(c) => self.ex(c)?,
            None => "true".into(),
        };
        let mut inner = if body.kind() == "block" {
            self.block_inner(body, ind + 1)
        } else {
            self.statement_or_comment(body, ind + 1)
        };
        for u in &updates {
            inner += &format!("{}{}\n", pad(ind + 1), self.expr_stmt(*u)?);
        }
        out += &format!("{p}while ({c}) {{\n{inner}{p}}}\n");
        Ok(out)
    }

    fn for_range(
        &mut self,
        inits: &[Node],
        cond: Option<Node>,
        updates: &[Node],
        body: Node,
    ) -> Result<Option<(String, String)>, String> {
        let ([init], Some(cond), [update]) = (inits, cond, updates) else { return Ok(None) };
        if init.kind() != "local_variable_declaration" || cond.kind() != "binary_expression" {
            return Ok(None);
        }
        let Some(tn) = init.child_by_field_name("type") else { return Ok(None) };
        if !matches!(self.t(tn), "int" | "long") {
            return Ok(None);
        }
        let [d] = declarators(*init)[..] else { return Ok(None) };
        let (Some(name), Some(start)) = (d.child_by_field_name("name"), d.child_by_field_name("value")) else {
            return Ok(None);
        };
        let var = self.t(name).to_owned();
        let (Some(left), Some(op), Some(end)) =
            (cond.child_by_field_name("left"), cond.child_by_field_name("operator"), cond.child_by_field_name("right"))
        else {
            return Ok(None);
        };
        if left.kind() != "identifier" || self.t(left) != var {
            return Ok(None);
        }
        let step: String = self.t(*update).split_whitespace().collect();
        let up = [format!("{var}++"), format!("++{var}"), format!("{var}+=1")].contains(&step);
        let down = [format!("{var}--"), format!("--{var}"), format!("{var}-=1")].contains(&step);
        if !(up || down) || self.assignments(body).contains_key(&var) {
            return Ok(None);
        }
        let (s, e) = (self.ex(start)?, self.ex(end)?);
        Ok(match (up, self.t(op)) {
            (true, "<") => Some(format!("{s} until {e}")),
            (true, "<=") => Some(format!("{s}..{e}")),
            (false, ">=") => Some(format!("{s} downTo {e}")),
            (false, ">") => Some(format!("{s} downTo {e} + 1")),
            _ => None,
        }
        .map(|r| (var, r)))
    }

    fn switch(&mut self, n: Node, ind: usize, value: bool) -> R {
        let c = self.field_of(n, "condition")?;
        let inner = if c.kind() == "parenthesized_expression" { kids(c).first().copied().unwrap_or(c) } else { c };
        let subject = self.ex(inner)?;
        let enum_ty = self.infer(inner).filter(|t| self.enums.contains(t));
        let items = kids(self.field_of(n, "body")?);
        let p1 = pad(ind + 1);
        let mut arms = Vec::new();
        let mut otherwise = None;
        // `case 1: case 2:` with nothing between them: one arm.
        let mut carried: Vec<String> = Vec::new();
        let mut carried_default = false;
        for (gi, g) in items.iter().enumerate() {
            let labels: Vec<Node> = kids(*g).into_iter().filter(|k| k.kind() == "switch_label").collect();
            let mut conds = Vec::new();
            let mut default = false;
            for l in &labels {
                let lk = kids(*l);
                if lk.is_empty() {
                    default = true;
                }
                for e in lk {
                    if e.kind() == "guard" || e.kind().contains("pattern") {
                        return self.fail(*l, "a pattern in a case");
                    }
                    conds.push(match (&enum_ty, e.kind()) {
                        (Some(t), "identifier") => format!("{t}.{}", self.t(e)),
                        _ => self.ex(e)?,
                    });
                }
            }
            conds.splice(0..0, carried.drain(..));
            default |= std::mem::take(&mut carried_default);
            let cond = if default { "else".to_owned() } else { conds.join(", ") };
            let arm = match g.kind() {
                "switch_block_statement_group" => {
                    if value {
                        return self.fail(*g, "a switch expression with `case …:`");
                    }
                    let mut stmts: Vec<Node> =
                        all_kids(*g).into_iter().filter(|k| k.kind() != "switch_label").collect();
                    if stmts.iter().all(|s| is_comment(*s)) && gi + 1 < items.len() {
                        carried = conds;
                        carried_default = default;
                        continue;
                    }
                    if let Some(i) = stmts.iter().rposition(|s| !is_comment(*s))
                        && stmts[i].kind() == "block"
                    {
                        let block = stmts.remove(i);
                        for (j, k) in all_kids(block).into_iter().enumerate() {
                            stmts.insert(i + j, k);
                        }
                    }
                    let last = stmts.iter().rposition(|s| !is_comment(*s));
                    let ends = match last.map(|i| stmts[i]) {
                        Some(s) if s.kind() == "break_statement" && kids(s).is_empty() => {
                            if let Some(i) = last {
                                stmts.remove(i);
                            }
                            true
                        }
                        Some(s) => matches!(s.kind(), "return_statement" | "throw_statement" | "continue_statement"),
                        None => false,
                    };
                    if !ends && gi + 1 < items.len() {
                        return self.fail(*g, "a case that falls through");
                    }
                    if stmts.iter().any(|s| s.kind() == "break_statement" && kids(*s).is_empty())
                        || stmts.iter().any(|s| self.has_jump(*s, "break_statement", true))
                    {
                        return self.fail(*g, "break inside a case");
                    }
                    self.scopes.push(HashMap::new());
                    let mut body = String::new();
                    for s in stmts {
                        body += &self.statement_or_comment(s, ind + 2);
                    }
                    self.scopes.pop();
                    if body.is_empty() {
                        format!("{p1}{cond} -> {{}}\n")
                    } else {
                        format!("{p1}{cond} -> {{\n{body}{p1}}}\n")
                    }
                }
                "switch_rule" => {
                    let Some(b) = kids(*g).into_iter().find(|k| k.kind() != "switch_label") else {
                        return self.fail(*g, "a case");
                    };
                    self.ind = ind + 1;
                    match b.kind() {
                        "expression_statement" => match kids(b).first() {
                            Some(e) => format!("{p1}{cond} -> {}\n", self.expr_stmt(*e)?),
                            None => return self.fail(b, "a case"),
                        },
                        "throw_statement" => match kids(b).first() {
                            Some(e) => format!("{p1}{cond} -> throw {}\n", self.ex(*e)?),
                            None => return self.fail(b, "a case"),
                        },
                        "block" if !value => format!("{p1}{cond} -> {{\n{}{p1}}}\n", self.block_inner(b, ind + 2)),
                        _ => return self.fail(b, "a block in a switch expression"),
                    }
                }
                _ => continue,
            };
            if default {
                otherwise = Some(arm);
            } else {
                arms.push(arm);
            }
        }
        arms.extend(otherwise);
        self.ind = ind;
        Ok(format!("when ({subject}) {{\n{}{}}}", arms.concat(), pad(ind)))
    }

    // ---- expressions ----

    fn expr_stmt(&mut self, e: Node) -> R {
        match e.kind() {
            "assignment_expression" => self.assign(e),
            _ => self.ex(e),
        }
    }

    fn assign(&mut self, e: Node) -> R {
        let left = self.field_of(e, "left")?;
        let right = self.field_of(e, "right")?;
        let op = self.t(self.field_of(e, "operator")?);
        if right.kind() == "assignment_expression" {
            return self.fail(e, "a chained assignment");
        }
        let l = self.ex(left)?;
        let lt = self.infer(left).unwrap_or_default();
        let r = if op == "=" { self.expr_as(right, &lt)? } else { self.ex(right)? };
        let word = match op {
            "&=" => "and",
            "|=" => "or",
            "^=" => "xor",
            "<<=" => "shl",
            ">>=" => "shr",
            ">>>=" => "ushr",
            _ => return Ok(format!("{l} {op} {r}")),
        };
        Ok(format!("{l} = {l} {word} {}", self.paren_if_op(right, r)))
    }

    fn paren_if_op(&self, n: Node, s: String) -> String {
        if matches!(n.kind(), "binary_expression" | "instanceof_expression") && !enclosed(&s) {
            format!("({s})")
        } else {
            s
        }
    }

    /// Whether the expression at `n` needs parentheses to keep its place among the operators around it.
    fn tight(&self, n: Node) -> bool {
        n.parent().is_some_and(|p| {
            matches!(
                p.kind(),
                "binary_expression"
                    | "unary_expression"
                    | "field_access"
                    | "method_invocation"
                    | "array_access"
                    | "cast_expression"
                    | "instanceof_expression"
            )
        })
    }

    fn wrapped(&mut self, n: Node) -> R {
        let s = self.ex(n)?;
        let simple = matches!(
            n.kind(),
            "identifier"
                | "field_access"
                | "method_invocation"
                | "parenthesized_expression"
                | "this"
                | "array_access"
                | "string_literal"
                | "character_literal"
                | "decimal_integer_literal"
                | "decimal_floating_point_literal"
                | "object_creation_expression"
                | "cast_expression"
        );
        Ok(if simple || s.starts_with('(') && s.ends_with(')') { s } else { format!("({s})") })
    }

    /// `n` where a value of Kotlin type `kt` is expected: array initializers and widened numbers.
    fn expr_as(&mut self, n: Node, kt: &str) -> R {
        let base = kt.trim_end_matches('?');
        if n.kind() == "ternary_expression" && rank(base).is_some() {
            let c = self.field_of(n, "condition")?;
            let c = if c.kind() == "parenthesized_expression" { kids(c).first().copied().unwrap_or(c) } else { c };
            let s = format!(
                "if ({}) {} else {}",
                self.ex(c)?,
                self.expr_as(self.field_of(n, "consequence")?, kt)?,
                self.expr_as(self.field_of(n, "alternative")?, kt)?
            );
            return Ok(if self.tight(n) { format!("({s})") } else { s });
        }
        if n.kind() == "array_initializer" {
            let (func, inner) = match base.strip_suffix("Array").filter(|p| is_primitive_kt(p)) {
                Some(prim) => (format!("{}ArrayOf", prim.to_lowercase()), prim.to_owned()),
                None => match base.strip_prefix("Array<").and_then(|s| s.strip_suffix('>')) {
                    Some(i) => ("arrayOf".to_owned(), i.to_owned()),
                    None => ("arrayOf".to_owned(), String::new()),
                },
            };
            let parts = kids(n).into_iter().map(|e| self.expr_as(e, &inner)).collect::<Result<Vec<_>, _>>()?;
            return Ok(format!("{func}({})", parts.join(", ")));
        }
        let s = self.ex(n)?;
        if n.kind() == "lambda_expression" && !base.is_empty() {
            return Ok(format!("{base} {s}"));
        }
        let literal = n.kind() == "decimal_integer_literal"
            || (n.kind() == "unary_expression"
                && n.child_by_field_name("operand").is_some_and(|o| o.kind() == "decimal_integer_literal"));
        Ok(match base {
            "Double" if literal && !s.ends_with('L') => format!("{s}.0"),
            "Float" if literal && !s.ends_with('L') => format!("{s}f"),
            "Long" | "Double" | "Float" if !literal => match self.infer(n).as_deref().and_then(rank) {
                Some(from) if from < rank(base).unwrap_or(0) => {
                    format!("{}.to{base}()", self.paren_unless_simple(n, s))
                }
                _ => s,
            },
            _ => s,
        })
    }

    fn paren_unless_simple(&self, n: Node, s: String) -> String {
        if matches!(n.kind(), "identifier" | "field_access" | "method_invocation" | "parenthesized_expression") {
            s
        } else {
            format!("({s})")
        }
    }

    fn ex(&mut self, n: Node) -> R {
        let t = self.t(n);
        match n.kind() {
            "parenthesized_expression" => match kids(n).first() {
                Some(e) => Ok(format!("({})", self.ex(*e)?)),
                None => self.fail(n, "()"),
            },
            "identifier" => Ok(self.aliases.get(t).cloned().unwrap_or_else(|| esc(t))),
            "this" | "super" | "true" | "false" => Ok(t.to_owned()),
            "null_literal" => Ok("null".into()),
            "decimal_integer_literal" | "hex_integer_literal" | "binary_integer_literal" | "octal_integer_literal" => {
                Ok(int_literal(t))
            }
            "decimal_floating_point_literal" => Ok(float_literal(t)),
            "character_literal" => Ok(if t == "'\\0'" { "'\\u0000'".into() } else { t.to_owned() }),
            "string_literal" => self.string(n),
            "class_literal" => {
                let Some(tn) = kids(n).first().copied() else { return self.fail(n, "a class literal") };
                let ty = self.ty(tn)?;
                let ty = ty.split('<').next().unwrap_or(&ty).to_owned();
                Ok(if is_primitive_kt(&ty) && tn.kind() != "type_identifier" {
                    format!("{ty}::class.javaPrimitiveType!!")
                } else {
                    format!("{ty}::class.java")
                })
            }
            "field_access" => self.field_access(n),
            "array_access" => {
                let a = self.receiver(self.field_of(n, "array")?)?;
                Ok(format!("{a}[{}]", self.ex(self.field_of(n, "index")?)?))
            }
            "method_invocation" => self.call(n),
            "object_creation_expression" => self.new_object(n),
            "array_creation_expression" => self.new_array(n),
            "array_initializer" => self.expr_as(n, ""),
            "assignment_expression" => {
                let left = self.field_of(n, "left")?;
                if self.t(self.field_of(n, "operator")?) != "=" || left.kind() != "identifier" {
                    return self.fail(n, "an assignment inside an expression");
                }
                let l = self.ex(left)?;
                let r = self.wrapped(self.field_of(n, "right")?)?;
                Ok(format!("{r}.also {{ {l} = it }}"))
            }
            "binary_expression" => self.binary(n),
            "unary_expression" => {
                let op = self.t(self.field_of(n, "operator")?);
                let operand = self.field_of(n, "operand")?;
                let inner =
                    if operand.kind() == "parenthesized_expression" { kids(operand).first().copied() } else { None };
                if op == "!"
                    && let Some(i) =
                        inner.filter(|i| i.kind() == "instanceof_expression" && i.child_by_field_name("name").is_none())
                {
                    let l = self.ex(self.field_of(i, "left")?)?;
                    let ty = self.ty(self.field_of(i, "right")?)?;
                    return Ok(format!("{l} !is {}", star_projected(&ty)));
                }
                if op == "~" {
                    return Ok(format!("{}.inv()", self.wrapped(operand)?));
                }
                Ok(format!("{op}{}", self.ex(operand)?))
            }
            "update_expression" => {
                let Some(e) = kids(n).first().copied() else { return self.fail(n, "++") };
                let s = self.ex(e)?;
                let op = if t.contains("++") { "++" } else { "--" };
                Ok(if t.trim_start().starts_with(op) { format!("{op}{s}") } else { format!("{s}{op}") })
            }
            "ternary_expression" => {
                let c = self.field_of(n, "condition")?;
                let c = if c.kind() == "parenthesized_expression" { kids(c).first().copied().unwrap_or(c) } else { c };
                let s = format!(
                    "if ({}) {} else {}",
                    self.ex(c)?,
                    self.ex(self.field_of(n, "consequence")?)?,
                    self.ex(self.field_of(n, "alternative")?)?
                );
                Ok(if self.tight(n) { format!("({s})") } else { s })
            }
            "instanceof_expression" => {
                let l = self.ex(self.field_of(n, "left")?)?;
                let ty = self.ty(self.field_of(n, "right")?)?;
                if n.child_by_field_name("pattern").is_some() {
                    return self.fail(n, "a record pattern");
                }
                if let Some(name) = n.child_by_field_name("name") {
                    self.aliases.insert(self.t(name).to_owned(), format!("({l} as {ty})"));
                }
                Ok(format!("{l} is {}", star_projected(&ty)))
            }
            "cast_expression" => self.cast(n),
            "lambda_expression" => self.lambda(n),
            "method_reference" => {
                let text: String = t.split_whitespace().collect();
                let Some((lhs, rhs)) = text.split_once("::") else { return self.fail(n, "a method reference") };
                let lhs = mapped(lhs).unwrap_or(lhs);
                Ok(if rhs == "new" { format!("::{lhs}") } else { format!("{lhs}::{rhs}") })
            }
            "switch_expression" => {
                let ind = self.ind;
                self.switch(n, ind, true)
            }
            k => self.fail(n, format!("`{k}`")),
        }
    }

    fn string(&self, n: Node) -> R {
        let t = self.t(n);
        if t.starts_with("\"\"\"") {
            if t.contains('\\') {
                return self.fail(n, "a text block with escapes");
            }
            return Ok(format!("{}.trimIndent()", t.replace('$', "${'$'}")));
        }
        Ok(t.replace('$', "\\$").replace("\\s", " ").replace("\\0", "\\u0000"))
    }

    fn receiver(&mut self, n: Node) -> R {
        let s = self.ex(n)?;
        let nullable = match n.kind() {
            "identifier" => self.nullable_field(self.t(n), false) || self.captured.contains(self.t(n)),
            "field_access" => {
                n.child_by_field_name("object").is_some_and(|o| o.kind() == "this")
                    && n.child_by_field_name("field").is_some_and(|f| self.nullable_field(self.t(f), true))
            }
            _ => false,
        };
        Ok(if nullable { s + "!!" } else { s })
    }

    fn field_access(&mut self, n: Node) -> R {
        let obj = self.field_of(n, "object")?;
        let field = self.t(self.field_of(n, "field")?);
        if field == "this" {
            return Ok(format!("this@{}", self.t(obj)));
        }
        if field == "length" {
            let local = self.infer(obj).is_some_and(|t| self.declared.contains(&t));
            if !local {
                return Ok(format!("{}.size", self.receiver(obj)?));
            }
        }
        let o = match self.t(obj) {
            "Integer" => "Int".to_owned(),
            "Character" => "Char".to_owned(),
            _ => self.receiver(obj)?,
        };
        Ok(format!("{o}.{}", esc(field)))
    }

    fn args(&mut self, args: &[Node]) -> R {
        Ok(args.iter().map(|a| self.ex(*a)).collect::<Result<Vec<_>, _>>()?.join(", "))
    }

    /// The text after a callee: `(a, b)`, `(a) { … }` or ` { … }` for a last lambda.
    fn call_args(&mut self, args: &[Node]) -> R {
        if let Some((last, rest)) = args.split_last()
            && last.kind() == "lambda_expression"
        {
            let lambda = self.ex(*last)?;
            let rest = self.args(rest)?;
            return Ok(if rest.is_empty() { format!(" {lambda}") } else { format!("({rest}) {lambda}") });
        }
        Ok(format!("({})", self.args(args)?))
    }

    fn call(&mut self, n: Node) -> R {
        let name = self.t(self.field_of(n, "name")?).to_owned();
        let args = kids(self.field_of(n, "arguments")?);
        let targs = match n.child_by_field_name("type_arguments") {
            Some(ta) => {
                let parts = kids(ta).into_iter().map(|x| self.targ(x)).collect::<Result<Vec<_>, _>>()?;
                format!("<{}>", parts.join(", "))
            }
            None => String::new(),
        };
        let obj = n.child_by_field_name("object");
        let ot = obj.map(|o| self.t(o).split_whitespace().collect::<String>());
        let one = |s: &mut Self| -> R { s.wrapped(args[0]) };
        match (ot.as_deref(), name.as_str(), args.len()) {
            (Some("System.out"), "println" | "print", _) => return Ok(format!("{name}({})", self.args(&args)?)),
            (Some("String"), "valueOf", 1) => return Ok(format!("{}.toString()", one(self)?)),
            (Some("String"), "join", _) => return Ok(format!("java.lang.String.join({})", self.args(&args)?)),
            (Some("Integer"), "parseInt", 1) => return Ok(format!("{}.toInt()", one(self)?)),
            (Some("Long"), "parseLong", 1) => return Ok(format!("{}.toLong()", one(self)?)),
            (Some("Double"), "parseDouble", 1) => return Ok(format!("{}.toDouble()", one(self)?)),
            (Some("Boolean"), "parseBoolean", 1) => return Ok(format!("{}.toBoolean()", one(self)?)),
            (Some("Integer" | "Long" | "Double" | "Float"), "toString", 1) => {
                return Ok(format!("{}.toString()", one(self)?));
            }
            (None, "getClass", 0) => return Ok("javaClass".into()),
            (None, "name" | "ordinal", 0) if self.kinds.last() == Some(&Kind::Enum) => return Ok(name),
            _ => {}
        }
        let Some(o) = obj else {
            return Ok(format!("{}{targs}{}", esc(&name), self.call_args(&args)?));
        };
        let r = self.receiver(o)?;
        let rt = self.infer(o).unwrap_or_default();
        let local = self.declared.contains(&rt);
        let record = self.records.get(&rt).is_some_and(|c| c.contains(&name));
        let lower = ot.as_deref().is_some_and(|t| t.starts_with(|c: char| c.is_lowercase()));
        let prop = |p: &str| Ok(format!("{r}.{p}"));
        match (name.as_str(), args.len()) {
            (_, 0) if record => return prop(&name),
            ("equals", 1) => {
                let s = format!("{r} == {}", self.ex(args[0])?);
                let logical = n.parent().is_some_and(|p| {
                    p.kind() == "binary_expression"
                        && p.child_by_field_name("operator").is_some_and(|o| matches!(self.t(o), "&&" | "||"))
                });
                return Ok(if self.tight(n) && !logical { format!("({s})") } else { s });
            }
            ("sort", 1) if args[0].kind() == "lambda_expression" => {
                return Ok(format!("{r}.sortWith {}", self.ex(args[0])?));
            }
            ("compareToIgnoreCase", 1) => {
                return Ok(format!("{r}.compareTo({}, ignoreCase = true)", self.ex(args[0])?));
            }
            ("equalsIgnoreCase", 1) => return Ok(format!("{r}.equals({}, ignoreCase = true)", self.ex(args[0])?)),
            ("length", 0) if !local => return prop("length"),
            ("size", 0) if !local => return prop("size"),
            ("getClass", 0) => return prop("javaClass"),
            ("entrySet", 0) if !local => return prop("entries"),
            ("keySet", 0) if !local => return prop("keys"),
            ("values", 0) if !local && (lower || rt.contains("Map")) => return prop("values"),
            ("getKey", 0) if !local => return prop("key"),
            ("getValue", 0) if !local => return prop("value"),
            ("getMessage", 0) if !local => return prop("message"),
            ("getCause", 0) if !local => return prop("cause"),
            ("name" | "ordinal", 0) if !local || self.enums.contains(&rt) => return prop(&name),
            ("charAt", 1) => return Ok(format!("{r}[{}]", self.ex(args[0])?)),
            ("toLowerCase", 0) => return Ok(format!("{r}.lowercase()")),
            ("toUpperCase", 0) => return Ok(format!("{r}.uppercase()")),
            ("getBytes", 0) => return Ok(format!("{r}.toByteArray()")),
            ("split", 1) if !local => {
                let regex = self.wrapped(args[0])?;
                return Ok(format!("{r}.split({regex}.toRegex()).dropLastWhile {{ it.isEmpty() }}.toTypedArray()"));
            }
            ("toArray", 1) if args[0].kind() == "array_creation_expression" => {
                return Ok(format!("{r}.toTypedArray()"));
            }
            _ => {}
        }
        Ok(format!("{r}.{}{targs}{}", esc(&name), self.call_args(&args)?))
    }

    fn binary(&mut self, n: Node) -> R {
        let op = self.t(self.field_of(n, "operator")?).to_owned();
        let (l, r) = (self.field_of(n, "left")?, self.field_of(n, "right")?);
        if op == "+"
            && let Some(s) = self.concat(n)?
        {
            return Ok(s);
        }
        let (ls, rs) = (self.ex(l)?, self.ex(r)?);
        let word = match op.as_str() {
            "&" => "and",
            "|" => "or",
            "^" => "xor",
            "<<" => "shl",
            ">>" => "shr",
            ">>>" => "ushr",
            _ => return Ok(format!("{ls} {op} {rs}")),
        };
        let (mut ls, mut rs) = (self.paren_if_op(l, ls), self.paren_if_op(r, rs));
        if matches!(word, "and" | "or" | "xor") {
            match (self.infer(l).as_deref(), self.infer(r).as_deref()) {
                (Some("Long"), Some("Int" | "Short" | "Byte")) => {
                    rs = format!("{}.toLong()", self.paren_unless_simple(r, rs))
                }
                (Some("Int" | "Short" | "Byte"), Some("Long")) => {
                    ls = format!("{}.toLong()", self.paren_unless_simple(l, ls))
                }
                _ => {}
            }
        }
        let s = format!("{ls} {word} {rs}");
        Ok(if self.tight(n) { format!("({s})") } else { s })
    }

    /// `a + b + "x"`: Kotlin adds a string only to a string, so what comes before the first
    /// string becomes one.
    fn concat(&mut self, n: Node) -> Result<Option<String>, String> {
        let mut ops = Vec::new();
        let mut cur = n;
        while cur.kind() == "binary_expression" && cur.child_by_field_name("operator").map(|o| self.t(o)) == Some("+") {
            let (Some(l), Some(r)) = (cur.child_by_field_name("left"), cur.child_by_field_name("right")) else { break };
            ops.push(r);
            cur = l;
        }
        ops.push(cur);
        ops.reverse();
        let is_str = |s: &Self, o: Node| o.kind() == "string_literal" || s.infer(o).as_deref() == Some("String");
        let Some(k) = ops.iter().position(|o| is_str(self, *o)) else { return Ok(None) };
        if k == 0 {
            return Ok(None);
        }
        let head = if k == 1 {
            self.wrapped(ops[0])?
        } else {
            let parts = ops[..k].iter().map(|o| self.ex(*o)).collect::<Result<Vec<_>, _>>()?;
            format!("({})", parts.join(" + "))
        };
        let rest = ops[k..].iter().map(|o| self.ex(*o)).collect::<Result<Vec<_>, _>>()?;
        Ok(Some(format!("{head}.toString() + {}", rest.join(" + "))))
    }

    fn cast(&mut self, n: Node) -> R {
        let types = fields(n, "type");
        if types.len() != 1 {
            return self.fail(n, "an intersection cast");
        }
        let t = self.ty(types[0])?;
        let v = self.field_of(n, "value")?;
        let vs = self.wrapped(v)?;
        let conv = match t.as_str() {
            "Int" | "Long" | "Double" | "Float" | "Short" | "Byte" | "Char" => t.as_str(),
            _ => "",
        };
        if !conv.is_empty() {
            let from = self.infer(v);
            if from.is_none() || from.as_deref().is_some_and(|f| rank(f).is_some() || f == "Char") {
                return Ok(format!("{vs}.to{conv}()"));
            }
        }
        Ok(format!("({vs} as {t})"))
    }

    fn lambda(&mut self, n: Node) -> R {
        let params = self.field_of(n, "parameters")?;
        let body = self.field_of(n, "body")?;
        let ind = self.ind;
        self.scopes.push(HashMap::new());
        self.returns.push(String::new());
        let r = self.lambda_inner(params, body, ind);
        self.returns.pop();
        self.scopes.pop();
        self.ind = ind;
        r
    }

    fn lambda_inner(&mut self, params: Node, body: Node, ind: usize) -> R {
        let ps: Vec<String> = match params.kind() {
            "identifier" => {
                self.declare(self.t(params), String::new());
                vec![esc(self.t(params))]
            }
            "inferred_parameters" => kids(params)
                .into_iter()
                .map(|p| {
                    self.declare(self.t(p), String::new());
                    esc(self.t(p))
                })
                .collect(),
            "formal_parameters" => self
                .param_list(Some(params), &HashSet::new(), false)?
                .into_iter()
                .map(|(n, t, _)| format!("{}: {t}", esc(&n)))
                .collect(),
            _ => return self.fail(params, "lambda parameters"),
        };
        let head = if ps.is_empty() { String::new() } else { format!(" {} ->", ps.join(", ")) };
        if body.kind() != "block" {
            return Ok(format!("{{{head} {} }}", self.ex(body)?));
        }
        let stmts = all_kids(body);
        let last = stmts.iter().rposition(|s| !is_comment(*s)).map(|i| stmts[i]);
        let final_return = last.filter(|s| s.kind() == "return_statement");
        if self.has_return(body, final_return) {
            return self.fail(body, "a lambda that returns early");
        }
        let mut inner = String::new();
        for s in &stmts {
            if Some(s.id()) == final_return.map(|f| f.id()) {
                if let Some(e) = kids(*s).first() {
                    self.ind = ind + 1;
                    inner += &format!("{}{}\n", pad(ind + 1), self.ex(*e)?);
                }
                continue;
            }
            inner += &self.statement_or_comment(*s, ind + 1);
        }
        Ok(format!("{{{head}\n{inner}{}}}", pad(ind)))
    }

    fn new_object(&mut self, n: Node) -> R {
        if n.child(0).is_some_and(|c| c.kind() != "new") {
            return self.fail(n, "an inner class created from an outer instance");
        }
        let ty = self.ty(self.field_of(n, "type")?)?;
        let args = n.child_by_field_name("arguments").map(kids).unwrap_or_default();
        let Some(body) = kids(n).into_iter().find(|k| k.kind() == "class_body") else {
            return Ok(format!("{ty}{}", self.call_args(&args)?));
        };
        let base = ty.split('<').next().unwrap_or(&ty);
        let base = base.rsplit('.').next().unwrap_or(base);
        let interface = args.is_empty()
            && (self.interfaces.contains(base)
                || INTERFACES.contains(&base)
                || base.ends_with("Listener")
                || base.ends_with("Handler")
                || base.ends_with("Callback"));
        let sup = if interface { ty.clone() } else { format!("{ty}({})", self.args(&args)?) };
        let ind = self.ind;
        self.classes.push(ClassCx::default());
        let members = self.body(Kind::Object, &all_kids(body), ind + 1, &Plan::default(), false, false);
        self.classes.pop();
        self.ind = ind;
        Ok(format!("object : {sup} {{\n{members}{}}}", pad(ind)))
    }

    fn new_array(&mut self, n: Node) -> R {
        let el = self.ty(self.field_of(n, "type")?)?;
        let sizes: Vec<Node> = kids(n).into_iter().filter(|k| k.kind() == "dimensions_expr").collect();
        let extra = kids(n)
            .into_iter()
            .filter(|k| k.kind() == "dimensions")
            .map(|d| self.t(d).matches('[').count())
            .sum::<usize>();
        if let Some(v) = n.child_by_field_name("value") {
            let mut kt = el.clone();
            for i in 0..extra.max(1) {
                kt = array_of(&kt, i == 0);
            }
            return self.expr_as(v, &kt);
        }
        let size = |s: &mut Self, d: Node| -> R {
            match kids(d).into_iter().find(|k| !k.kind().contains("annotation")) {
                Some(e) => s.ex(e),
                None => s.fail(d, "an array size"),
            }
        };
        match (sizes.as_slice(), extra) {
            ([a], 0) => {
                let a = size(self, *a)?;
                Ok(if is_primitive_kt(&el) { format!("{el}Array({a})") } else { format!("arrayOfNulls<{el}>({a})") })
            }
            ([a, b], 0) if is_primitive_kt(&el) => {
                let (a, b) = (size(self, *a)?, size(self, *b)?);
                Ok(format!("Array({a}) {{ {el}Array({b}) }}"))
            }
            _ => self.fail(n, "a multi-dimensional array"),
        }
    }
}

/// Whether the first `(` of `s` closes at its end.
fn enclosed(s: &str) -> bool {
    if !s.starts_with('(') || !s.ends_with(')') {
        return false;
    }
    let mut depth = 0;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1 == s.len();
                }
            }
            _ => {}
        }
    }
    false
}

fn is_comment_kind(k: &str) -> bool {
    matches!(k, "line_comment" | "block_comment")
}

impl Syntax {
    /// A Java file as Kotlin; `None` when no Java grammar is loaded.
    pub fn java_to_kotlin(&self, text: &str) -> Option<JavaToKotlin> {
        self.analyze(&LanguageId::new("java"), text, |_, tree, src| {
            let root = tree.root_node();
            let mut c = Conv::new(src);
            let text = c.file(root);
            let mut problems = c.problems;
            if root.has_error() {
                problems.insert(0, "the Java text has syntax errors: check the result".to_owned());
            }
            Some(JavaToKotlin { text, problems })
        })
    }

    /// Java code pasted into a Kotlin file, as Kotlin: a whole file, class members or statements.
    /// `None` when the text is not Java (or is already Kotlin).
    pub fn java_fragment_to_kotlin(&self, text: &str) -> Option<JavaToKotlin> {
        let java = LanguageId::new("java");
        if !text.contains(';') && !text.contains("class ") {
            return None;
        }
        let whole = self.analyze(&java, text, |_, tree, src| {
            let root = tree.root_node();
            let declares = kids(root).iter().any(|k| {
                matches!(
                    k.kind(),
                    "class_declaration"
                        | "interface_declaration"
                        | "enum_declaration"
                        | "record_declaration"
                        | "import_declaration"
                        | "package_declaration"
                )
            });
            if root.has_error() || !declares {
                return None;
            }
            let mut c = Conv::new(src);
            c.fragment = true;
            let text = c.file(root);
            Some(JavaToKotlin { text, problems: c.problems })
        });
        if whole.is_some() {
            return whole;
        }
        let members = format!("class J2kFragment {{\n{text}\n}}\n");
        let as_members = self.analyze(&java, &members, |_, tree, src| {
            let root = tree.root_node();
            let class = kids(root).into_iter().find(|k| k.kind() == "class_declaration")?;
            let body = class.child_by_field_name("body")?;
            let list = all_kids(body);
            let only_members = list.iter().any(|m| m.kind().ends_with("_declaration"))
                && list.iter().all(|m| is_comment(*m) || m.kind().ends_with("_declaration"));
            if root.has_error() || !only_members {
                return None;
            }
            let mut c = Conv::new(src);
            c.fragment = true;
            c.scan(root);
            c.classes.push(ClassCx::default());
            let text = c.body(Kind::Class, &list, 0, &Plan::default(), false, true);
            Some(JavaToKotlin { text, problems: c.problems })
        });
        if as_members.is_some() {
            return as_members;
        }
        let statements = format!("class J2kFragment {{ void fragment() {{\n{text}\n}} }}\n");
        self.analyze(&java, &statements, |_, tree, src| {
            let root = tree.root_node();
            if root.has_error() {
                return None;
            }
            let class = kids(root).into_iter().find(|k| k.kind() == "class_declaration")?;
            let method =
                kids(class.child_by_field_name("body")?).into_iter().find(|k| k.kind() == "method_declaration")?;
            let block = method.child_by_field_name("body")?;
            let mut c = Conv::new(src);
            c.fragment = true;
            c.scan(root);
            c.classes.push(ClassCx::default());
            c.returns.push(String::new());
            let text = c.block_inner(block, 0);
            Some(JavaToKotlin { text, problems: c.problems })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kt(java: &str) -> JavaToKotlin {
        Syntax::new().java_to_kotlin(java).unwrap()
    }

    #[test]
    fn a_class_with_fields_a_constructor_and_methods() {
        let java = r#"package com.example.shop;

import java.util.ArrayList;
import java.util.List;

/** A basket. */
public class Basket {
    private static final int LIMIT = 10;
    private final String owner;
    private final List<String> items = new ArrayList<>();
    private int count;

    public Basket(String owner) {
        this.owner = owner;
    }

    public String getOwner() {
        return owner;
    }

    // Adds one.
    public boolean add(String item) {
        if (items.size() >= LIMIT) {
            return false;
        }
        items.add(item);
        count++;
        return true;
    }

    public double average(int[] prices) {
        int total = 0;
        for (int i = 0; i < prices.length; i++) {
            total += prices[i];
        }
        return prices.length == 0 ? 0 : (double) total / prices.length;
    }
}
"#;
        let out = kt(java);
        assert!(out.problems.is_empty(), "{:?}", out.problems);
        let expected = r#"package com.example.shop

import java.util.ArrayList

/** A basket. */
class Basket(private val owner: String) {
    private val items: MutableList<String> = ArrayList()
    private var count: Int = 0

    fun getOwner(): String {
        return owner
    }

    // Adds one.
    fun add(item: String): Boolean {
        if (items.size >= LIMIT) {
            return false
        }
        items.add(item)
        count++
        return true
    }

    fun average(prices: IntArray): Double {
        var total: Int = 0
        for (i in 0 until prices.size) {
            total += prices[i]
        }
        return if (prices.size == 0) 0.0 else total.toDouble() / prices.size
    }

    companion object {
        private const val LIMIT: Int = 10
    }
}
"#;
        assert_eq!(out.text, expected);
    }

    #[test]
    fn statements_and_expressions() {
        let java = r#"class Shapes {
    static String describe(Object o, int n) {
        String label = null;
        if (o instanceof String s) {
            label = s.toUpperCase();
        } else if (o == null) {
            label = "none";
        }
        switch (n) {
            case 1:
            case 2:
                label = label + n;
                break;
            default:
                label = n + " items";
        }
        for (String part : label.split(",")) {
            System.out.println(part.length() + part.charAt(0));
        }
        int flags = n & 4 | 1;
        long big = n;
        return label != null && label.equals("x") ? "$" + flags : label + big;
    }
}
"#;
        let out = kt(java);
        assert!(out.problems.is_empty(), "{:?}", out.problems);
        let text = &out.text;
        for wanted in [
            "internal object Shapes {",
            "@JvmStatic",
            "internal fun describe(o: Any?, n: Int): String {",
            "var label: String? = null",
            "if (o is String) {",
            "label = (o as String).uppercase()",
            "} else if (o == null) {",
            "when (n) {",
            "1, 2 -> {",
            "label = label + n",
            "else -> {",
            "label = n.toString() + \" items\"",
            "for (part in label.split(\",\".toRegex()).dropLastWhile { it.isEmpty() }.toTypedArray()) {",
            "println(part.length + part[0])",
            "val flags: Int = (n and 4) or 1",
            "val big: Long = n.toLong()",
            "return if (label != null && label == \"x\") \"\\$\" + flags else label + big",
        ] {
            assert!(text.contains(wanted), "{wanted}\n{text}");
        }
    }

    #[test]
    fn what_cannot_be_converted_is_commented_with_a_notice() {
        let java = "class A {\n    void f(int a, int b) {\n        a = b = 0;\n        g();\n    }\n}\n";
        let out = kt(java);
        assert_eq!(out.problems, ["line 3: a chained assignment"]);
        assert!(
            out.text
                .contains("        // TODO: not converted from Java (a chained assignment):\n        // a = b = 0;\n"),
            "{}",
            out.text
        );
        assert!(out.text.contains("        g()\n"), "{}", out.text);
        assert!(out.text.contains("var a = a"), "a reassigned parameter becomes a local: {}", out.text);
    }

    #[test]
    fn interfaces_enums_records_and_lambdas() {
        let java = r#"import java.util.function.Function;
interface Shape { double area(); default String name() { return "shape"; } }
enum Color { RED("r"), GREEN("g"); private final String code; Color(String code) { this.code = code; } String code() { return code; } }
record Point(int x, int y) { int sum() { return x + y; } }
class Square implements Shape {
    private final double side;
    Square(double side) { this.side = side; }
    @Override public double area() { return side * side; }
    Runnable printer() { return () -> System.out.println(area()); }
    Function<Integer, Integer> twice() { return v -> { int w = v * 2; return w; }; }
    int code(Color c) { switch (c) { case RED: return 1; default: return 2; } }
    int sum(Point p) { return p.x() + p.y(); }
}
"#;
        let out = kt(java);
        assert!(out.problems.is_empty(), "{:?}", out.problems);
        let text = &out.text;
        for wanted in [
            "import java.util.function.Function",
            "internal interface Shape {\n    fun area(): Double\n\n    fun name(): String {",
            "internal enum class Color(private val code: String) {\n    RED(\"r\"),\n    GREEN(\"g\");",
            "internal data class Point(val x: Int, val y: Int) {",
            "internal class Square(private val side: Double) : Shape {",
            "override fun area(): Double {",
            "return Runnable { println(area()) }",
            "return Function<Int, Int> { v ->\n            val w: Int = v * 2\n            w\n        }",
            "when (c) {\n            Color.RED -> {",
            "return p.x + p.y",
        ] {
            assert!(text.contains(wanted), "{wanted}\n{text}");
        }
    }

    #[test]
    fn several_constructors_become_secondary_ones() {
        let java = "public class Range extends Base {\n    private int from;\n    private String name;\n    public Range() { this(0); }\n    public Range(int from) { super(from); this.from = from; }\n}\n";
        let out = kt(java);
        assert!(out.problems.is_empty(), "{:?}", out.problems);
        assert!(out.text.contains("class Range : Base {"), "{}", out.text);
        assert!(out.text.contains("private var from: Int = 0\n    private lateinit var name: String"), "{}", out.text);
        assert!(out.text.contains("constructor() : this(0)\n"), "{}", out.text);
        assert!(
            out.text.contains("constructor(from: Int) : super(from) {\n        this.from = from\n    }"),
            "{}",
            out.text
        );
    }

    #[test]
    fn pasted_java_is_converted_as_members_or_statements() {
        let s = Syntax::new();
        let members = s.java_fragment_to_kotlin("public int twice(int x) {\n    return x * 2;\n}\n").unwrap();
        assert_eq!(members.text, "fun twice(x: Int): Int {\n    return x * 2\n}\n");
        let statements = s.java_fragment_to_kotlin("int total = 0;\nfor (int v : values) total += v;\n").unwrap();
        assert_eq!(statements.text, "var total: Int = 0\nfor (v in values) {\n    total += v\n}\n");
        assert!(s.java_fragment_to_kotlin("val x = listOf(1)\nprintln(x)").is_none());
        assert!(s.java_fragment_to_kotlin("fun f() = 1").is_none());
    }

    #[test]
    fn literals() {
        assert_eq!(int_literal("010"), "8");
        assert_eq!(int_literal("10l"), "10L");
        assert_eq!(float_literal("1d"), "1.0");
        assert_eq!(float_literal(".5f"), "0.5f");
        assert_eq!(float_literal("1.e3"), "1.0e3");
        assert_eq!(star_projected("MutableMap<String, Int>"), "MutableMap<*, *>");
    }
}
