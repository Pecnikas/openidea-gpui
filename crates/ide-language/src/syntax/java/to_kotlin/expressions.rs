//! Expressions.

use super::*;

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

impl<'a> Conv<'a> {
    pub(crate) fn paren_if_op(&self, n: Node, s: String) -> String {
        if matches!(n.kind(), "binary_expression" | "instanceof_expression") && !enclosed(&s) {
            format!("({s})")
        } else {
            s
        }
    }

    /// Whether the expression at `n` needs parentheses to keep its place among the operators around it.
    pub(crate) fn tight(&self, n: Node) -> bool {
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

    pub(crate) fn wrapped(&mut self, n: Node) -> R {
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
    pub(crate) fn expr_as(&mut self, n: Node, kt: &str) -> R {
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

    pub(crate) fn ex(&mut self, n: Node) -> R {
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

    pub(crate) fn string(&self, n: Node) -> R {
        let t = self.t(n);
        if t.starts_with("\"\"\"") {
            if t.contains('\\') {
                return self.fail(n, "a text block with escapes");
            }
            return Ok(format!("{}.trimIndent()", t.replace('$', "${'$'}")));
        }
        Ok(t.replace('$', "\\$").replace("\\s", " ").replace("\\0", "\\u0000"))
    }

    pub(crate) fn receiver(&mut self, n: Node) -> R {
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

    pub(crate) fn field_access(&mut self, n: Node) -> R {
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

    pub(crate) fn args(&mut self, args: &[Node]) -> R {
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

    pub(crate) fn call(&mut self, n: Node) -> R {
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

    pub(crate) fn binary(&mut self, n: Node) -> R {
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
    pub(crate) fn concat(&mut self, n: Node) -> Result<Option<String>, String> {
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

    pub(crate) fn cast(&mut self, n: Node) -> R {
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

    pub(crate) fn lambda(&mut self, n: Node) -> R {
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
