//! Files, classes, fields, constructors and methods.

use super::*;

pub(crate) const INTERFACES: &[&str] = &[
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

pub(crate) fn vis(m: &Mods, public_default: bool) -> &'static str {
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

pub(crate) fn property_of(method: &str) -> Option<String> {
    let rest = ["get", "set", "is"].iter().find_map(|p| method.strip_prefix(p))?;
    let mut chars = rest.chars();
    let first = chars.next().filter(|c| c.is_uppercase())?;
    Some(first.to_lowercase().chain(chars).collect())
}

impl<'a> Conv<'a> {
    pub(crate) fn file(&mut self, root: Node) -> String {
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

    pub(crate) fn import(&self, n: Node) -> Option<String> {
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

    pub(crate) fn class_decl(&mut self, n: Node, ind: usize, outer: Option<Kind>) -> R {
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
    pub(crate) fn primary(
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

    pub(crate) fn body(
        &mut self,
        kind: Kind,
        members: &[Node],
        ind: usize,
        plan: &Plan,
        open: bool,
        utility: bool,
    ) -> String {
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

    pub(crate) fn field(&mut self, f: Node, ind: usize, kind: Kind, plan: &Plan, in_object: bool) -> R {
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

    pub(crate) fn clashes(&self, name: &str, vis: &str) -> bool {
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
    pub(crate) fn param_list(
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

    pub(crate) fn params(&mut self, n: Option<Node>, nullable: &HashSet<String>, equals: bool) -> R {
        let list = self.param_list(n, nullable, equals)?;
        Ok(list
            .into_iter()
            .map(|(n, t, v)| format!("{}{}: {t}", if v { "vararg " } else { "" }, esc(&n)))
            .collect::<Vec<_>>()
            .join(", "))
    }

    pub(crate) fn method(&mut self, n: Node, ind: usize, kind: Kind, open: bool, statik: bool) -> R {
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

    pub(crate) fn secondary(&mut self, c: Node, ind: usize, superclass: bool) -> R {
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
}
