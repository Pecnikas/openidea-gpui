//! Statements.

use super::*;

impl<'a> Conv<'a> {
    pub(crate) fn statement_or_comment(&mut self, s: Node, ind: usize) -> String {
        if is_comment(s) {
            return format!("{}{}\n", pad(ind), self.t(s));
        }
        match self.stmt(s, ind) {
            Ok(x) => x,
            Err(e) => self.commented(s, e, ind),
        }
    }

    pub(crate) fn block_inner(&mut self, b: Node, ind: usize) -> String {
        self.scopes.push(HashMap::new());
        let mut out = String::new();
        for s in all_kids(b) {
            out += &self.statement_or_comment(s, ind);
        }
        self.scopes.pop();
        out
    }

    pub(crate) fn braced(&mut self, body: Node, ind: usize) -> String {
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

    pub(crate) fn cond(&mut self, n: Node) -> R {
        let c = self.field_of(n, "condition")?;
        let inner = if c.kind() == "parenthesized_expression" { kids(c).first().copied().unwrap_or(c) } else { c };
        self.ex(inner)
    }

    pub(crate) fn stmt(&mut self, n: Node, ind: usize) -> R {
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

    pub(crate) fn handlers(&mut self, n: Node, ind: usize) -> R {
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

    pub(crate) fn local(&mut self, n: Node, ind: usize) -> R {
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

    pub(crate) fn switch(&mut self, n: Node, ind: usize, value: bool) -> R {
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

    fn expr_stmt(&mut self, e: Node) -> R {
        match e.kind() {
            "assignment_expression" => self.assign(e),
            _ => self.ex(e),
        }
    }

    pub(crate) fn assign(&mut self, e: Node) -> R {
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
}
