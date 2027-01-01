//! Java's types in Kotlin, and what the code around a name says of its type: nullability, mutability.

use super::*;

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

pub(crate) fn mapped(java: &str) -> Option<&'static str> {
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

pub(crate) fn is_primitive_kt(t: &str) -> bool {
    matches!(t, "Int" | "Long" | "Short" | "Byte" | "Char" | "Float" | "Double" | "Boolean")
}

pub(crate) fn rank(t: &str) -> Option<u8> {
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

pub(crate) fn default_value(t: &str) -> Option<&'static str> {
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

pub(crate) fn array_of(elem: &str, innermost: bool) -> String {
    if innermost && is_primitive_kt(elem) { format!("{elem}Array") } else { format!("Array<{elem}>") }
}

pub(crate) fn int_literal(t: &str) -> String {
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

pub(crate) fn float_literal(t: &str) -> String {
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
pub(crate) fn star_projected(t: &str) -> String {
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

impl<'a> Conv<'a> {
    pub(crate) fn ty(&self, n: Node) -> R {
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

    pub(crate) fn targ(&self, n: Node) -> R {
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

    pub(crate) fn tparams(&self, n: Option<Node>) -> R {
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

    pub(crate) fn declarator_type(&self, base: &str, d: Node) -> String {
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

    /// Names compared with or set to `null`.
    pub(crate) fn null_names(&self, scope: Node) -> HashSet<String> {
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
    pub(crate) fn assignments(&self, scope: Node) -> HashMap<String, usize> {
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
    pub(crate) fn assigned_in_expressions(&self, scope: Node) -> HashSet<String> {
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
    pub(crate) fn returns_null_array(&self, body: Node) -> bool {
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

    pub(crate) fn returns_null(&self, body: Node) -> bool {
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
    pub(crate) fn has_jump(&self, body: Node, kind: &str, stop_at_switch: bool) -> bool {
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

    pub(crate) fn has_return(&self, body: Node, except: Option<Node>) -> bool {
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

    pub(crate) fn infer(&self, n: Node) -> Option<String> {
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

    pub(crate) fn scan(&mut self, root: Node) {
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
}
