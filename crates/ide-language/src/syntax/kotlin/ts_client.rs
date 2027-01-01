//! A TypeScript client for a Spring handler written in Kotlin: the handler and the DTOs are read from the
//! tree-sitter tree (no language server, nothing runs), the types are mapped to TypeScript, and what cannot be
//! mapped is reported as a problem instead of becoming `any`. The generator is pure: DTOs come through a lookup the
//! caller backs with the project's files.

use crate::{LanguageId, Syntax};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashMap;
use tree_sitter::Node;

/// A Kotlin type as written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KotlinType {
    /// With its qualifier when written with one (`java.util.UUID`).
    pub name: String,
    pub args: Vec<KotlinType>,
    pub nullable: bool,
    /// A `*` projection.
    pub star: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParamKind {
    /// The `{name}` of the path it fills.
    Path(String),
    Query {
        name: String,
        optional: bool,
    },
    Header {
        name: String,
        optional: bool,
    },
    Body {
        optional: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandlerParam {
    pub name: String,
    pub ty: KotlinType,
    pub kind: ParamKind,
}

/// A Spring request handler.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KotlinHandler {
    pub name: String,
    pub method: String,
    /// The class's and the function's paths joined.
    pub path: String,
    pub params: Vec<HandlerParam>,
    /// The response body; `None` for none.
    pub returns: Option<KotlinType>,
    /// Why the client cannot be generated as it is.
    pub problems: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KotlinImport {
    /// `a.b.C`, or `a.b` for a star import.
    pub path: String,
    pub alias: Option<String>,
    pub star: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KotlinProp {
    pub name: String,
    /// The name in JSON (`@JsonProperty`).
    pub json_name: String,
    pub ty: KotlinType,
    pub has_default: bool,
    /// `@JsonInclude(NON_NULL ...)`: the key may be absent.
    pub omittable: bool,
    /// `@JsonProperty(access = WRITE_ONLY)` / `READ_ONLY`.
    pub write_only: bool,
    pub read_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeclKind {
    Class {
        props: Vec<KotlinProp>,
        note: Option<String>,
    },
    /// The JSON values; `renamed` when an entry has another JSON name than its constant name.
    Enum {
        values: Vec<String>,
        renamed: bool,
    },
    /// A declaration that cannot be typed, and what it is.
    Unsupported(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KotlinDecl {
    pub name: String,
    pub kind: DeclKind,
}

/// A Kotlin file as far as DTO lookup needs it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KotlinUnit {
    pub package: String,
    pub imports: Vec<KotlinImport>,
    /// Top-level classes.
    pub decls: Vec<KotlinDecl>,
    /// Names of classes declared inside other classes of the file.
    pub nested: Vec<String>,
}

/// One TypeScript declaration of the client.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TsDecl {
    pub name: String,
    pub text: String,
}

/// The generated client.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TsClient {
    /// The function's name.
    pub name: String,
    /// `POST /api/users/{id}`.
    pub route: String,
    pub function: String,
    /// In dependency order.
    pub interfaces: Vec<TsDecl>,
    pub transport: String,
    /// Reasons the client cannot be inserted; empty when it can.
    pub problems: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub enum TsItemKind {
    Transport,
    Interface,
    Function,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub enum TsItemState {
    New,
    /// The file already declares the same.
    Reused,
    /// The file declares or imports the name differently.
    Conflict(String),
}

/// A piece of the client and what the destination file makes of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TsPlanItem {
    pub name: String,
    pub kind: TsItemKind,
    pub text: String,
    pub state: TsItemState,
}

/// A name the top level of a TypeScript file declares or imports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TsDeclared {
    pub name: String,
    /// The declaration's text; empty for an import.
    pub text: String,
    pub imported: bool,
}

fn text_of<'a>(n: Node, text: &'a str) -> &'a str {
    &text[n.byte_range()]
}

fn named(n: Node) -> Vec<Node> {
    let mut c = n.walk();
    n.named_children(&mut c).collect()
}

fn is_type(kind: &str) -> bool {
    matches!(kind, "user_type" | "nullable_type" | "function_type" | "parenthesized_type" | "non_nullable_type")
}

fn first_of<'t>(n: Node<'t>, kind: &str) -> Option<Node<'t>> {
    named(n).into_iter().find(|c| c.kind() == kind)
}

fn ktype(n: Node, text: &str) -> KotlinType {
    match n.kind() {
        "nullable_type" => {
            let mut t = named(n).into_iter().find(|c| is_type(c.kind())).map(|c| ktype(c, text)).unwrap_or_default();
            t.nullable = true;
            t
        }
        "parenthesized_type" => {
            named(n).into_iter().find(|c| is_type(c.kind())).map(|c| ktype(c, text)).unwrap_or_default()
        }
        "user_type" => {
            let mut names = Vec::new();
            let mut args = Vec::new();
            for c in named(n) {
                match c.kind() {
                    "identifier" => names.push(text_of(c, text).to_owned()),
                    "type_arguments" => {
                        for p in named(c).into_iter().filter(|p| p.kind() == "type_projection") {
                            match named(p).into_iter().find(|t| is_type(t.kind())) {
                                Some(t) => args.push(ktype(t, text)),
                                None => args.push(KotlinType { name: "*".into(), star: true, ..Default::default() }),
                            }
                        }
                    }
                    _ => {}
                }
            }
            KotlinType { name: names.join("."), args, nullable: false, star: false }
        }
        _ => KotlinType { name: text_of(n, text).to_owned(), ..Default::default() },
    }
}

/// An annotation: its name without package and use-site target, and its arguments.
struct Annotation<'t> {
    name: String,
    args: Vec<(Option<String>, Node<'t>)>,
}

fn annotation<'t>(a: Node<'t>, text: &str) -> Option<Annotation<'t>> {
    let call = first_of(a, "constructor_invocation");
    let ty = first_of(call.unwrap_or(a), "user_type")?;
    let name = ktype(ty, text).name.rsplit('.').next().unwrap_or("").to_owned();
    let mut args = Vec::new();
    if let Some(list) = call.and_then(|c| first_of(c, "value_arguments")) {
        for v in named(list).into_iter().filter(|v| v.kind() == "value_argument") {
            let parts = named(v);
            match parts.as_slice() {
                [id, value, ..]
                    if id.kind() == "identifier" && text[id.end_byte()..value.start_byte()].contains('=') =>
                {
                    args.push((Some(text_of(*id, text).to_owned()), *value));
                }
                [value, ..] => args.push((None, *value)),
                [] => {}
            }
        }
    }
    Some(Annotation { name, args })
}

/// The annotations among `nodes` (or inside their `modifiers`).
fn annotations<'t>(nodes: &[Node<'t>], text: &str) -> Vec<Annotation<'t>> {
    let mut out = Vec::new();
    for n in nodes {
        match n.kind() {
            "annotation" => out.extend(annotation(*n, text)),
            "modifiers" | "parameter_modifiers" => {
                out.extend(
                    named(*n).into_iter().filter(|c| c.kind() == "annotation").filter_map(|c| annotation(c, text)),
                );
            }
            _ => {}
        }
    }
    out
}

impl<'t> Annotation<'t> {
    fn named_arg(&self, name: &str) -> Option<Node<'t>> {
        self.args.iter().find(|(n, _)| n.as_deref() == Some(name)).map(|(_, v)| *v)
    }

    /// The argument by its name, or else the first one without a name.
    fn arg(&self, name: &str) -> Option<Node<'t>> {
        self.named_arg(name).or_else(|| self.args.iter().find(|(n, _)| n.is_none()).map(|(_, v)| *v))
    }
}

fn unescape(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(c) => out.push(c),
            None => {}
        }
    }
    out
}

/// The text of a string literal that has no `$` interpolation.
fn plain_string(n: Node, text: &str) -> Option<String> {
    if !matches!(n.kind(), "string_literal" | "multiline_string_literal")
        || named(n).iter().any(|c| c.kind() == "interpolation")
    {
        return None;
    }
    let raw = text_of(n, text);
    if raw.contains('$') {
        return None;
    }
    match raw.strip_prefix("\"\"\"").and_then(|r| r.strip_suffix("\"\"\"")) {
        Some(inner) => Some(inner.to_owned()),
        None => Some(unescape(raw.strip_prefix('"')?.strip_suffix('"')?)),
    }
}

/// The strings of a literal argument: `"/a"`, `["/a", "/b"]`, `arrayOf("/a")`.
fn plain_strings(n: Node, text: &str) -> Option<Vec<String>> {
    match n.kind() {
        "string_literal" | "multiline_string_literal" => plain_string(n, text).map(|s| vec![s]),
        "collection_literal" => named(n).into_iter().map(|c| plain_string(c, text)).collect(),
        "call_expression" => {
            let callee = named(n).into_iter().next()?;
            if !matches!(text_of(callee, text), "arrayOf" | "listOf" | "setOf") {
                return None;
            }
            let list = first_of(n, "value_arguments")?;
            named(list)
                .into_iter()
                .filter(|v| v.kind() == "value_argument")
                .map(|v| plain_string(*named(v).last()?, text))
                .collect()
        }
        _ => None,
    }
}

/// The one path an annotation names (`""` when it names none).
fn one_path(a: &Annotation, text: &str) -> Result<String, String> {
    let Some(arg) = a.named_arg("value").or_else(|| a.named_arg("path")).or_else(|| a.arg("value")) else {
        return Ok(String::new());
    };
    if a.args.iter().filter(|(n, _)| n.is_none()).count() > 1 {
        return Err(format!("@{} has several paths", a.name));
    }
    let paths =
        plain_strings(arg, text).ok_or_else(|| format!("the path of @{} is not a plain string literal", a.name))?;
    match paths.as_slice() {
        [] => Ok(String::new()),
        [one] => Ok(one.clone()),
        _ => Err(format!("@{} has several paths", a.name)),
    }
}

fn join_paths(prefix: &str, path: &str) -> String {
    let mut out = String::new();
    for c in format!("/{prefix}/{path}").chars() {
        if c == '/' && out.ends_with('/') {
            continue;
        }
        out.push(c);
    }
    let slash = path.ends_with('/') || (path.is_empty() && prefix.ends_with('/'));
    if out.len() > 1 && !slash { out.trim_end_matches('/').to_owned() } else { out }
}

/// The request method an annotation maps to; `None` when it maps none.
fn mapping_method(a: &Annotation, text: &str) -> Result<Option<String>, String> {
    let fixed = match a.name.as_str() {
        "GetMapping" => Some("GET"),
        "PostMapping" => Some("POST"),
        "PutMapping" => Some("PUT"),
        "DeleteMapping" => Some("DELETE"),
        "PatchMapping" => Some("PATCH"),
        _ => None,
    };
    if let Some(m) = fixed {
        return Ok(Some(m.to_owned()));
    }
    if a.name != "RequestMapping" {
        return Ok(None);
    }
    let methods: Vec<String> = match a.named_arg("method") {
        None => Vec::new(),
        Some(v) if v.kind() == "collection_literal" => {
            named(v).into_iter().map(|c| text_of(c, text).to_owned()).collect()
        }
        Some(v) if v.kind() == "call_expression" => first_of(v, "value_arguments")
            .map(|l| named(l).into_iter().map(|c| text_of(c, text).to_owned()).collect())
            .unwrap_or_default(),
        Some(v) => vec![text_of(v, text).to_owned()],
    };
    match methods.as_slice() {
        [one] => {
            let m = one.rsplit('.').next().unwrap_or("").trim().to_uppercase();
            if matches!(m.as_str(), "GET" | "POST" | "PUT" | "DELETE" | "PATCH") {
                Ok(Some(m))
            } else {
                Err(format!("the request method {m} is not supported"))
            }
        }
        [] => Err("@RequestMapping names no request method".into()),
        _ => Err("@RequestMapping names several request methods".into()),
    }
}

const FRAMEWORK_TYPES: &[&str] = &[
    "HttpServletRequest",
    "HttpServletResponse",
    "HttpSession",
    "Principal",
    "Authentication",
    "Model",
    "ModelMap",
    "Locale",
    "TimeZone",
    "WebRequest",
    "NativeWebRequest",
    "BindingResult",
    "Errors",
    "UriComponentsBuilder",
    "ServerHttpRequest",
    "ServerHttpResponse",
    "ServerWebExchange",
    "RedirectAttributes",
    "SessionStatus",
    "Pageable",
    "Sort",
];

fn bool_arg(a: &Annotation, name: &str, text: &str) -> Option<bool> {
    a.named_arg(name).map(|v| text_of(v, text) == "true")
}

/// The name an annotation gives its parameter (`@RequestParam("q")`, `@PathVariable(name = "id")`); `None` when
/// it gives none, an error when it gives one that is not a string literal.
fn name_arg(a: &Annotation, text: &str) -> Result<Option<String>, String> {
    let Some(v) = a.named_arg("name").or_else(|| a.named_arg("value")).or_else(|| a.arg("name")) else {
        return Ok(None);
    };
    plain_string(v, text).map(Some).ok_or_else(|| format!("the name in @{} is not a string literal", a.name))
}

fn function_at(root: Node, at: usize) -> Option<Node> {
    let mut n = root.descendant_for_byte_range(at, at)?;
    loop {
        if n.kind() == "function_declaration" {
            return Some(n);
        }
        n = n.parent()?;
    }
}

fn read_handler(func: Node, text: &str) -> Result<KotlinHandler, String> {
    let name = func
        .child_by_field_name("name")
        .map(|n| text_of(n, text).trim_matches('`').to_owned())
        .ok_or("the function has no name")?;
    let class = func
        .parent()
        .filter(|b| b.kind() == "class_body")
        .and_then(|b| b.parent())
        .filter(|c| c.kind() == "class_declaration")
        .ok_or("the function is not a member of a controller class")?;
    let class_notes = annotations(&named(class), text);
    if !class_notes.iter().any(|a| matches!(a.name.as_str(), "RestController" | "Controller")) {
        return Err("the class is not a @RestController or @Controller".into());
    }
    let mut prefix = String::new();
    for a in class_notes.iter().filter(|a| a.name == "RequestMapping") {
        prefix = one_path(a, text)?;
    }
    let mut mapped = Vec::new();
    for a in annotations(&named(func), text) {
        if let Some(m) = mapping_method(&a, text)? {
            mapped.push((m, one_path(&a, text)?));
        }
    }
    let (method, path) = match mapped.len() {
        0 => return Err("the function is not a request handler (no @GetMapping, @PostMapping, ...)".into()),
        1 => mapped.remove(0),
        _ => return Err("the function has several request mappings".into()),
    };
    let path = join_paths(&prefix, &path);
    if path_parts(&path).iter().any(|(var, t)| if *var { t.starts_with('*') } else { t.contains(['*', '?']) }) {
        return Err("the path has a wildcard".into());
    }
    let mut h = KotlinHandler { name, method, path, ..Default::default() };
    let list = first_of(func, "function_value_parameters").ok_or("the function has no parameter list")?;
    let mut pending: Vec<Node> = Vec::new();
    let mut bodies = 0;
    let mut last_bound = false;
    for c in named(list) {
        match c.kind() {
            "annotation" | "modifiers" | "parameter_modifiers" => pending.push(c),
            "parameter" => {
                let parts = named(c);
                let Some(pname) = parts.first().map(|n| text_of(*n, text).trim_matches('`').to_owned()) else {
                    continue;
                };
                let ty = parts.iter().find(|n| is_type(n.kind())).map(|n| ktype(*n, text)).unwrap_or_default();
                let notes = annotations(&pending, text);
                pending.clear();
                let has = |n: &str| notes.iter().find(|a| a.name == n);
                let short = ty.name.rsplit('.').next().unwrap_or("").to_owned();
                let bound = |a: &Annotation, h: &mut KotlinHandler| match name_arg(a, text) {
                    Ok(name) => name.unwrap_or_else(|| pname.clone()),
                    Err(why) => {
                        h.problems.push(format!("parameter {pname}: {why}"));
                        pname.clone()
                    }
                };
                last_bound = true;
                if let Some(a) = has("PathVariable") {
                    let var = bound(a, &mut h);
                    if ty.nullable {
                        h.problems.push(format!("parameter {pname}: a path variable cannot be nullable"));
                    }
                    h.params.push(HandlerParam { name: pname, ty, kind: ParamKind::Path(var) });
                } else if let Some(a) = has("RequestParam") {
                    let name = bound(a, &mut h);
                    let optional = bool_arg(a, "required", text) == Some(false)
                        || a.named_arg("defaultValue").is_some()
                        || ty.nullable;
                    h.params.push(HandlerParam { name: pname, ty, kind: ParamKind::Query { name, optional } });
                } else if let Some(a) = has("RequestHeader") {
                    let name = bound(a, &mut h);
                    let optional = bool_arg(a, "required", text) == Some(false)
                        || a.named_arg("defaultValue").is_some()
                        || ty.nullable;
                    h.params.push(HandlerParam { name: pname, ty, kind: ParamKind::Header { name, optional } });
                } else if let Some(a) = has("RequestBody") {
                    bodies += 1;
                    let optional = bool_arg(a, "required", text) == Some(false);
                    h.params.push(HandlerParam { name: pname, ty, kind: ParamKind::Body { optional } });
                } else if let Some(a) = notes.iter().find(|a| {
                    matches!(a.name.as_str(), "RequestPart" | "ModelAttribute" | "CookieValue" | "MatrixVariable")
                }) {
                    last_bound = false;
                    h.problems.push(format!("parameter {pname}: @{} is not supported", a.name));
                } else if matches!(short.as_str(), "HttpEntity" | "RequestEntity") {
                    last_bound = false;
                    h.problems.push(format!("parameter {pname}: {short} carries a request body that is not typed"));
                } else if FRAMEWORK_TYPES.contains(&short.as_str()) {
                    last_bound = false;
                    h.notes
                        .push(format!("parameter {pname} ({short}) comes from the framework and is not in the client"));
                } else {
                    last_bound = false;
                    h.notes.push(format!("parameter {pname} has no binding annotation and is not in the client"));
                }
            }
            kind if kind.contains("comment") => {}
            _ => {
                if last_bound
                    && let Some(HandlerParam {
                        kind: ParamKind::Query { optional, .. } | ParamKind::Header { optional, .. },
                        ..
                    }) = h.params.last_mut()
                {
                    *optional = true;
                }
                last_bound = false;
            }
        }
    }
    if bodies > 1 {
        h.problems.push("the function has several @RequestBody parameters".into());
    }
    let vars: Vec<String> = path_parts(&h.path).into_iter().filter(|(v, _)| *v).map(|(_, n)| n).collect();
    for v in &vars {
        if !h.params.iter().any(|p| matches!(&p.kind, ParamKind::Path(n) if n == v)) {
            h.problems.push(format!("the path variable {{{v}}} has no @PathVariable parameter"));
        }
    }
    let unbound: Vec<String> = h
        .params
        .iter()
        .filter_map(|p| match &p.kind {
            ParamKind::Path(v) if !vars.contains(v) => {
                Some(format!("parameter {} is a @PathVariable for {{{v}}}, which the path does not have", p.name))
            }
            _ => None,
        })
        .collect();
    h.problems.extend(unbound);
    let after: Vec<Node> = named(func).into_iter().skip_while(|c| c.id() != list.id()).skip(1).collect();
    let ret =
        after.iter().take_while(|c| c.kind() != "function_body").find(|c| is_type(c.kind())).map(|c| ktype(*c, text));
    let expression_body =
        first_of(func, "function_body").is_some_and(|b| text_of(b, text).trim_start().starts_with('='));
    h.returns = match ret {
        None if expression_body => {
            h.problems.push("the return type is inferred: declare it to type the response".into());
            None
        }
        None => None,
        Some(t) => response_type(t, &mut h),
    };
    Ok(h)
}

/// The type of the response body; `None` for no body.
fn response_type(mut t: KotlinType, h: &mut KotlinHandler) -> Option<KotlinType> {
    if simple_name(&t.name).1 == "ResponseEntity" {
        match t.args.pop() {
            Some(inner) if !inner.star => t = inner,
            _ => {
                h.problems.push("the response body of ResponseEntity<*> is not known".into());
                return None;
            }
        }
    }
    let short = simple_name(&t.name).1.to_owned();
    match short.as_str() {
        "Unit" | "Void" if t.args.is_empty() => None,
        "Flow" | "Mono" | "Flux" | "Deferred" | "Publisher" | "SharedFlow" | "StateFlow" | "Observable" | "Single" => {
            h.problems.push(format!("the reactive return type {short} is not supported"));
            None
        }
        _ if t.star => {
            h.problems.push("the return type is a `*` projection".into());
            None
        }
        _ => Some(t),
    }
}

fn declared_unit(root: Node, text: &str) -> KotlinUnit {
    let mut unit = KotlinUnit::default();
    for n in named(root) {
        match n.kind() {
            "package_header" => {
                unit.package =
                    text_of(n, text).trim_start_matches("package").trim().trim_end_matches(';').trim().to_owned();
            }
            "import" => {
                let raw = text_of(n, text).trim_start_matches("import").trim().trim_end_matches(';').trim();
                let (path, alias) = match raw.split_once(" as ") {
                    Some((p, a)) => (p.trim(), Some(a.trim().trim_matches('`').to_owned())),
                    None => (raw, None),
                };
                match path.strip_suffix(".*") {
                    Some(p) => unit.imports.push(KotlinImport { path: p.to_owned(), alias: None, star: true }),
                    None => unit.imports.push(KotlinImport { path: path.to_owned(), alias, star: false }),
                }
            }
            "class_declaration" => {
                unit.decls.extend(read_decl(n, text));
                nested_names(n, text, &mut unit.nested);
            }
            _ => {}
        }
    }
    unit
}

fn nested_names(class: Node, text: &str, out: &mut Vec<String>) {
    for member in first_of(class, "class_body").map(named).unwrap_or_default() {
        if member.kind() == "class_declaration" {
            out.extend(member.child_by_field_name("name").map(|n| text_of(n, text).to_owned()));
            nested_names(member, text, out);
        }
    }
}

/// `@JsonIgnoreProperties` that lists properties (`ignoreUnknown` and the accessor switches change nothing).
fn names_properties(a: &Annotation) -> bool {
    a.name == "JsonIgnoreProperties"
        && a.args.iter().any(|(n, _)| !matches!(n.as_deref(), Some("ignoreUnknown" | "allowGetters" | "allowSetters")))
}

/// The annotations that give a property or an enum constant its JSON name.
fn renames(a: &Annotation) -> bool {
    matches!(a.name.as_str(), "JsonProperty" | "SerialName")
}

/// `@JsonInclude(NON_NULL)` and its kin: null or empty values are left out of the JSON.
fn omits_keys(a: &Annotation, text: &str) -> bool {
    a.name == "JsonInclude" && a.args.iter().any(|(_, v)| text_of(*v, text).contains("NON_"))
}

/// Jackson annotations that change the JSON in ways the interface does not follow.
const JACKSON_UNSUPPORTED: &[&str] =
    &["JsonNaming", "JsonValue", "JsonUnwrapped", "JsonAnyGetter", "JsonSerialize", "JsonTypeInfo", "JsonRawValue"];

/// The words of a node's modifiers that are no annotations.
fn modifier_words<'a>(decl: Node, text: &'a str) -> Vec<&'a str> {
    first_of(decl, "modifiers")
        .map(|m| {
            named(m)
                .into_iter()
                .filter(|c| c.kind() != "annotation")
                .flat_map(|c| text_of(c, text).split_whitespace())
                .collect()
        })
        .unwrap_or_default()
}

fn read_decl(class: Node, text: &str) -> Option<KotlinDecl> {
    let name = text_of(class.child_by_field_name("name")?, text).to_owned();
    let words = modifier_words(class, text);
    let after = first_of(class, "modifiers").map_or(class.start_byte(), |m| m.end_byte());
    let head = text[after..].trim_start();
    let unsupported = |why: &str| Some(KotlinDecl { name: name.clone(), kind: DeclKind::Unsupported(why.to_owned()) });
    if head.starts_with("interface") || head.starts_with("fun interface") {
        return unsupported("an interface");
    }
    if first_of(class, "type_parameters").is_some() {
        return unsupported("a generic class");
    }
    if let Some(specs) = first_of(class, "delegation_specifiers")
        && named(specs).iter().any(|d| first_of(*d, "constructor_invocation").is_some())
    {
        return unsupported("a class with a superclass, whose properties are not listed");
    }
    let class_notes = annotations(&named(class), text);
    if class_notes.iter().any(names_properties) {
        return unsupported("a class with @JsonIgnoreProperties naming properties, which changes its JSON");
    }
    let class_omits = class_notes.iter().any(|a| omits_keys(a, text));
    if let Some(a) = JACKSON_UNSUPPORTED.iter().find(|a| text_of(class, text).contains(*a)) {
        return unsupported(&format!("a class with @{a}, which changes its JSON"));
    }
    for w in &words {
        match *w {
            "sealed" => return unsupported("a sealed class"),
            "open" | "abstract" => return unsupported("an open or abstract class"),
            "value" | "inline" => return unsupported("a value class"),
            "annotation" => return unsupported("an annotation class"),
            _ => {}
        }
    }
    if words.contains(&"enum") {
        let values = first_of(class, "enum_class_body")
            .map(|b| {
                named(b)
                    .into_iter()
                    .filter(|e| e.kind() == "enum_entry")
                    .map(|e| {
                        let id = first_of(e, "identifier").map(|i| text_of(i, text).to_owned())?;
                        match annotations(&named(e), text).iter().find(|a| renames(a)) {
                            None => Some((id.clone(), id)),
                            Some(a) => match a.arg("value") {
                                None => Some((id.clone(), id)),
                                Some(v) => plain_string(v, text).map(|json| (json, id)),
                            },
                        }
                    })
                    .collect::<Option<Vec<(String, String)>>>()
            })
            .unwrap_or_default();
        let Some(pairs) = values else {
            return unsupported("an enum with a @JsonProperty name that is not a string literal");
        };
        let renamed = pairs.iter().any(|(json, id)| json != id);
        return Some(KotlinDecl {
            name,
            kind: DeclKind::Enum { values: pairs.into_iter().map(|p| p.0).collect(), renamed },
        });
    }
    let params = first_of(class, "primary_constructor").and_then(|p| first_of(p, "class_parameters"));
    let mut props = Vec::new();
    for p in params.map(named).unwrap_or_default().into_iter().filter(|p| p.kind() == "class_parameter") {
        let parts = named(p);
        let Some(id) = parts.iter().find(|n| n.kind() == "identifier") else { continue };
        let own = first_of(p, "modifiers");
        let before = &text[own.map_or(p.start_byte(), |m| m.end_byte())..id.start_byte()];
        if !before.split_whitespace().any(|w| w == "val" || w == "var") {
            continue;
        }
        if modifier_words(p, text).iter().any(|w| matches!(*w, "private" | "protected")) {
            continue;
        }
        let notes = annotations(&parts, text);
        if notes.iter().any(|a| a.name == "JsonIgnore") {
            continue;
        }
        if notes.iter().any(names_properties) {
            return unsupported("a class with @JsonIgnoreProperties naming properties, which changes its JSON");
        }
        let Some(ty_node) = parts.iter().find(|n| is_type(n.kind())) else {
            return unsupported("a class with a property without a type");
        };
        let pname = text_of(*id, text).trim_matches('`').to_owned();
        let json_name = match notes.iter().find(|a| renames(a)).and_then(|a| a.arg("value")) {
            None => pname.clone(),
            Some(v) => match plain_string(v, text) {
                Some(n) => n,
                None => return unsupported("a class with a @JsonProperty name that is not a string literal"),
            },
        };
        let access = notes.iter().find(|a| a.name == "JsonProperty").and_then(|a| a.named_arg("access"));
        let access = access.map(|v| text_of(v, text)).unwrap_or("");
        let has_default = text[ty_node.end_byte()..p.end_byte()].trim_start().starts_with('=');
        props.push(KotlinProp {
            name: pname,
            json_name,
            ty: ktype(*ty_node, text),
            has_default,
            omittable: notes.iter().find(|a| a.name == "JsonInclude").map_or(class_omits, |a| omits_keys(a, text)),
            write_only: access.contains("WRITE_ONLY"),
            read_only: access.contains("READ_ONLY"),
        });
    }
    if props.is_empty() {
        return unsupported("a class without constructor properties");
    }
    let note = first_of(class, "class_body")
        .filter(|b| {
            named(*b).iter().any(|m| {
                m.kind() == "property_declaration"
                    && !modifier_words(*m, text).iter().any(|w| matches!(*w, "private" | "protected"))
            })
        })
        .map(|_| "properties declared in the class body are not in the interface".to_owned());
    Some(KotlinDecl { name, kind: DeclKind::Class { props, note } })
}

impl Syntax {
    /// The Spring handler the function around byte `at` of a Kotlin `text` is; `Err` says why it is none.
    pub fn kotlin_handler_at(&self, lang: &LanguageId, text: &str, at: usize) -> Result<KotlinHandler, String> {
        if lang.as_str() != "kotlin" {
            return Err("not a Kotlin file".into());
        }
        self.analyze(lang, text, |_, tree, text| {
            Some(match function_at(tree.root_node(), at) {
                Some(f) => read_handler(f, text),
                None => Err("the caret is not in a function".into()),
            })
        })
        .unwrap_or_else(|| Err("the file cannot be parsed".into()))
    }

    /// The package, imports and top-level classes of a Kotlin file.
    pub fn kotlin_unit(&self, lang: &LanguageId, text: &str) -> Option<KotlinUnit> {
        if lang.as_str() != "kotlin" {
            return None;
        }
        self.analyze(lang, text, |_, tree, text| Some(declared_unit(tree.root_node(), text)))
    }

    /// The names the top level of a TypeScript file declares or imports.
    pub fn typescript_declared(&self, text: &str, tsx: bool) -> Result<Vec<TsDeclared>, String> {
        let lang = LanguageId::new(if tsx { "tsx" } else { "typescript" });
        self.analyze(&lang, text, |_, tree, text| {
            if tree.root_node().has_error() {
                return Some(Err("has syntax errors: fix them first".to_owned()));
            }
            let mut out = Vec::new();
            for n in named(tree.root_node()) {
                declared_in(n, text, &mut out);
            }
            Some(Ok(out))
        })
        .unwrap_or_else(|| Err("cannot be parsed".to_owned()))
    }
}

const REQUEST: u8 = 1;
const RESPONSE: u8 = 2;

const TS_RESERVED: &[&str] = &[
    "arguments",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "eval",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "interface",
    "let",
    "new",
    "null",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
];

const TRANSPORT: &str = "export interface Transport {\n  request<T>(init: {\n    method: string;\n    path: string;\n    query?: Record<string, string | number | boolean | (string | number | boolean)[] | undefined>;\n    headers?: Record<string, string | number | boolean | (string | number | boolean)[] | undefined>;\n    body?: unknown;\n  }): Promise<T>;\n}\n";

const JAVA_PACKAGES: &[&str] = &["java.util", "java.time", "java.math", "java.lang", "kotlin", "kotlin.collections"];

const TEMPORAL: &[&str] = &[
    "UUID",
    "LocalDate",
    "LocalDateTime",
    "LocalTime",
    "Instant",
    "OffsetDateTime",
    "OffsetTime",
    "ZonedDateTime",
    "Date",
    "Duration",
    "Period",
    "YearMonth",
    "Year",
    "ZoneId",
];

fn ts_name(name: &str) -> String {
    let name = name.trim_matches('`');
    if TS_RESERVED.contains(&name) { format!("{name}_") } else { name.to_owned() }
}

fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn property_key(name: &str) -> String {
    if is_identifier(name) { name.to_owned() } else { quote(name) }
}

fn paren(ts: String) -> String {
    if ts.contains(" | ") { format!("({ts})") } else { ts }
}

fn push_unique(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

/// A qualified name as its qualifier and its last part.
fn simple_name(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) => (&name[..i], &name[i + 1..]),
        None => ("", name),
    }
}

fn describe(ty: &KotlinType) -> String {
    if ty.star {
        return "*".into();
    }
    let mut out = ty.name.clone();
    if !ty.args.is_empty() {
        let args: Vec<_> = ty.args.iter().map(describe).collect();
        out = format!("{out}<{}>", args.join(", "));
    }
    if ty.nullable { out + "?" } else { out }
}

/// A declaration of the project that a handler's types lead to.
struct Dto {
    fqn: String,
    name: String,
    shape: Shape,
    usage: u8,
    refs: Vec<usize>,
    /// An enum whose JSON values differ from its constant names.
    renamed: bool,
}

enum Shape {
    Interface(Vec<Field>),
    Union(Vec<String>),
}

struct Field {
    name: String,
    ty: String,
    has_default: bool,
    omittable: bool,
    write_only: bool,
    read_only: bool,
}

struct Found {
    fqn: String,
    package: String,
    unit: KotlinUnit,
    decl: KotlinDecl,
}

struct Generator<'a> {
    lookup: &'a mut dyn FnMut(&str) -> Vec<KotlinUnit>,
    cache: HashMap<String, Vec<KotlinUnit>>,
    dtos: Vec<Dto>,
    index: HashMap<String, usize>,
    stack: Vec<usize>,
    /// The DTOs in dependency order.
    order: Vec<usize>,
    /// The DTOs a type named directly (not through another DTO), in the order they were met.
    roots: Vec<usize>,
    problems: Vec<String>,
    notes: Vec<String>,
}

impl Generator<'_> {
    fn problem(&mut self, text: String) {
        push_unique(&mut self.problems, text);
    }

    fn note(&mut self, text: String) {
        push_unique(&mut self.notes, text);
    }

    fn ts(&mut self, ty: &KotlinType, from: &KotlinUnit, place: &str) -> String {
        if ty.star {
            self.problem(format!("{place}: a `*` projection cannot be typed"));
            return "unknown".into();
        }
        let base = self.base(ty, from, place);
        if ty.nullable { format!("{base} | null") } else { base }
    }

    fn base(&mut self, ty: &KotlinType, from: &KotlinUnit, place: &str) -> String {
        let (package, name) = simple_name(&ty.name);
        // A class of the project (imported, or of the same package) hides a built-in of the same name.
        let hidden_name =
            package.is_empty() && (TEMPORAL.contains(&name) || matches!(name, "BigDecimal" | "BigInteger"));
        let imported_elsewhere = from.imports.iter().any(|i| {
            let (qualifier, last) = simple_name(&i.path);
            !i.star && i.alias.is_none() && last == name && !JAVA_PACKAGES.contains(&qualifier)
        });
        let shadowed = hidden_name
            && (imported_elsewhere || from.nested.iter().any(|n| n == name) || !self.candidates(ty, from).is_empty());
        if !shadowed && (package.is_empty() || JAVA_PACKAGES.contains(&package)) {
            match (name, ty.args.len()) {
                ("String" | "Char" | "CharSequence", 0) => return "string".into(),
                ("Int" | "Short" | "Byte" | "Double" | "Float", 0) => return "number".into(),
                ("Long", 0) => {
                    self.note(format!("{place}: Long is a number; values above 2^53 lose precision"));
                    return "number".into();
                }
                ("BigDecimal" | "BigInteger", 0) => {
                    self.note(format!("{place}: {name} is a number; digits beyond double precision are lost"));
                    return "number".into();
                }
                ("Boolean", 0) => return "boolean".into(),
                (n, 0) if TEMPORAL.contains(&n) => {
                    self.note(format!("{place}: {n} is a string (its JSON text)"));
                    return "string".into();
                }
                ("Any", 0) => {
                    self.note(format!("{place}: Any is typed unknown"));
                    return "unknown".into();
                }
                ("IntArray" | "ShortArray" | "DoubleArray" | "FloatArray", 0) => return "number[]".into(),
                ("LongArray", 0) => {
                    self.note(format!("{place}: Long is a number; values above 2^53 lose precision"));
                    return "number[]".into();
                }
                ("BooleanArray", 0) => return "boolean[]".into(),
                (
                    "List" | "MutableList" | "ArrayList" | "Set" | "MutableSet" | "HashSet" | "LinkedHashSet"
                    | "Collection" | "MutableCollection" | "Iterable" | "Array",
                    1,
                ) => {
                    let item = self.ts(&ty.args[0], from, place);
                    return format!("{}[]", paren(item));
                }
                ("Map" | "MutableMap" | "HashMap" | "LinkedHashMap", 2) => {
                    if ty.args[0].name != "String" || ty.args[0].nullable {
                        self.problem(format!("{place}: only maps with String keys can be typed"));
                    }
                    let value = self.ts(&ty.args[1], from, place);
                    return format!("Record<string, {value}>");
                }
                _ => {}
            }
        }
        self.declared(ty, from, place)
    }

    /// The declarations of the project `ty` can mean in the file `from`: an explicit import first, then the same
    /// package, then star imports.
    fn candidates(&mut self, ty: &KotlinType, from: &KotlinUnit) -> Vec<Found> {
        let (qualifier, written) = simple_name(&ty.name);
        let explicit: Vec<&KotlinImport> = if qualifier.is_empty() {
            from.imports
                .iter()
                .filter(|i| !i.star && i.alias.as_deref().unwrap_or(simple_name(&i.path).1) == written)
                .collect()
        } else {
            Vec::new()
        };
        // An alias names the class by the last part of the import.
        let name = explicit.first().map_or(written, |i| simple_name(&i.path).1).to_owned();
        if !self.cache.contains_key(&name) {
            let units = (self.lookup)(&name);
            self.cache.insert(name.clone(), units);
        }
        let mut found = Vec::new();
        for unit in &self.cache[&name] {
            for decl in unit.decls.iter().filter(|d| d.name == name) {
                let fqn = if unit.package.is_empty() { name.clone() } else { format!("{}.{name}", unit.package) };
                found.push(Found { fqn, package: unit.package.clone(), unit: unit.clone(), decl: decl.clone() });
            }
        }
        if !qualifier.is_empty() {
            found.retain(|f| f.package == qualifier);
            return found;
        }
        if !explicit.is_empty() {
            found.retain(|f| explicit.iter().any(|i| i.path == f.fqn));
            return found;
        }
        if found.iter().any(|f| f.package == from.package) {
            found.retain(|f| f.package == from.package);
        } else {
            found.retain(|f| from.imports.iter().any(|i| i.star && i.path == f.package));
        }
        found
    }

    fn declared(&mut self, ty: &KotlinType, from: &KotlinUnit, place: &str) -> String {
        let shown = describe(ty);
        if !ty.args.is_empty() {
            self.problem(format!("{place}: the generic type {shown} is not supported"));
            return "unknown".into();
        }
        let name = simple_name(&ty.name).1.to_owned();
        if !ty.name.contains('.') && from.nested.contains(&name) {
            self.problem(format!("{place}: {name} is declared inside a class, which is not supported"));
            return "unknown".into();
        }
        let mut found = self.candidates(ty, from);
        let mut fqns: Vec<String> = found.iter().map(|f| f.fqn.clone()).collect();
        fqns.sort();
        fqns.dedup();
        if fqns.len() > 1 {
            self.problem(format!("{place}: {name} is ambiguous, it is declared as {}", fqns.join(" and ")));
            return "unknown".into();
        }
        if found.len() > 1 {
            self.problem(format!("{place}: {name} is declared in {} files of the project", found.len()));
            return "unknown".into();
        }
        let Some(Found { fqn, unit, decl, .. }) = found.pop() else {
            self.problem(format!("{place}: the type {shown} is not declared in the project's Kotlin files or imports"));
            return "unknown".into();
        };
        let name = decl.name.clone();
        let parent = self.stack.last().copied();
        if let Some(&i) = self.index.get(&fqn) {
            if self.stack.contains(&i) {
                let start = self.stack.iter().position(|s| *s == i).unwrap_or(0);
                let mut chain: Vec<String> = self.stack[start..].iter().map(|s| self.dtos[*s].name.clone()).collect();
                chain.push(name.clone());
                self.problem(format!("{place}: {name} refers to itself ({})", chain.join(" -> ")));
            }
            match parent {
                Some(p) if !self.dtos[p].refs.contains(&i) => self.dtos[p].refs.push(i),
                None => self.roots.push(i),
                _ => {}
            }
            return name;
        }
        if let Some(other) = self.dtos.iter().find(|d| d.name == name) {
            let message = format!("{place}: the name {name} is used by {} and {fqn}", other.fqn);
            self.problem(message);
            return "unknown".into();
        }
        let i = self.dtos.len();
        self.dtos.push(Dto {
            fqn: fqn.clone(),
            name: name.clone(),
            shape: Shape::Union(Vec::new()),
            usage: 0,
            refs: Vec::new(),
            renamed: false,
        });
        self.index.insert(fqn, i);
        match parent {
            Some(p) => self.dtos[p].refs.push(i),
            None => self.roots.push(i),
        }
        self.stack.push(i);
        let shape = match &decl.kind {
            DeclKind::Enum { values, renamed } => {
                self.dtos[i].renamed = *renamed;
                Shape::Union(values.clone())
            }
            DeclKind::Class { props, note } => {
                if let Some(note) = note {
                    self.note(format!("{name}: {note}"));
                }
                let mut fields = Vec::new();
                for prop in props {
                    let ty = self.ts(&prop.ty, &unit, &format!("{name}.{}", prop.name));
                    fields.push(Field {
                        name: prop.json_name.clone(),
                        ty,
                        has_default: prop.has_default,
                        omittable: prop.omittable && prop.ty.nullable,
                        write_only: prop.write_only,
                        read_only: prop.read_only,
                    });
                }
                Shape::Interface(fields)
            }
            DeclKind::Unsupported(reason) => {
                self.problem(format!("{place}: {name} cannot be typed, it is {reason}"));
                Shape::Interface(Vec::new())
            }
        };
        self.stack.pop();
        self.dtos[i].shape = shape;
        self.order.push(i);
        name
    }

    /// Marks `from` and the DTOs it leads to as used in a request and/or response.
    fn mark(&mut self, from: usize, usage: u8) {
        self.dtos[from].usage |= usage;
        for r in self.dtos[from].refs.clone() {
            if self.dtos[r].usage | usage != self.dtos[r].usage {
                self.mark(r, usage);
            }
        }
    }
}

/// The path as parts: text, and the `{variable}`s with the regex of `{id:\d+}` dropped.
fn path_parts(path: &str) -> Vec<(bool, String)> {
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut chars = path.chars();
    while let Some(c) = chars.next() {
        if c != '{' {
            text.push(c);
            continue;
        }
        let mut depth = 1;
        let mut inner = String::new();
        for c in chars.by_ref() {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                break;
            }
            inner.push(c);
        }
        if !text.is_empty() {
            parts.push((false, std::mem::take(&mut text)));
        }
        parts.push((true, inner.split(':').next().unwrap_or("").trim().to_owned()));
    }
    if !text.is_empty() {
        parts.push((false, text));
    }
    parts
}

fn path_expression(h: &KotlinHandler, names: &HashMap<String, String>) -> String {
    let parts = path_parts(&h.path);
    if parts.iter().all(|(var, _)| !var) {
        return quote(&h.path);
    }
    let mut out = String::from("`");
    for (var, text) in parts {
        if var {
            let name = h
                .params
                .iter()
                .find(|p| matches!(&p.kind, ParamKind::Path(v) if *v == text))
                .and_then(|p| names.get(&p.name))
                .cloned()
                .unwrap_or(text);
            out.push_str(&format!("${{encodeURIComponent(String({name}))}}"));
        } else {
            out.push_str(&text.replace('\\', "\\\\").replace('`', "\\`").replace("${", "\\${"));
        }
    }
    out.push('`');
    out
}

/// The TypeScript client of `handler`. `unit` is the controller's file; DTOs are looked up by name through `lookup`
/// (the units of the project's Kotlin files that mention it) and resolved as the compiler would: by the imports of
/// the file that uses them.
pub fn kotlin_ts_client(
    handler: &KotlinHandler,
    unit: &KotlinUnit,
    lookup: &mut dyn FnMut(&str) -> Vec<KotlinUnit>,
) -> TsClient {
    let mut g = Generator {
        lookup,
        cache: HashMap::new(),
        dtos: Vec::new(),
        index: HashMap::new(),
        stack: Vec::new(),
        order: Vec::new(),
        roots: Vec::new(),
        problems: handler.problems.clone(),
        notes: handler.notes.clone(),
    };
    let function = ts_name(&handler.name);
    let mut args: Vec<(String, String, bool)> = Vec::new();
    let mut names: HashMap<String, String> = HashMap::new();
    let (mut query, mut headers, mut body) = (Vec::new(), Vec::new(), None);
    for p in &handler.params {
        let mut name = ts_name(&p.name);
        if name == "transport" {
            name.push('_');
        }
        names.insert(p.name.clone(), name.clone());
        let place = format!("parameter {}", p.name);
        let roots = g.roots.len();
        let mut ty = g.ts(&p.ty, unit, &place);
        let optional = match &p.kind {
            ParamKind::Path(_) => false,
            ParamKind::Query { optional, .. } | ParamKind::Header { optional, .. } => *optional,
            ParamKind::Body { optional } => *optional,
        };
        let touched: Vec<usize> = g.roots[roots..].to_vec();
        match &p.kind {
            ParamKind::Body { .. } => {
                for i in touched {
                    g.mark(i, REQUEST);
                }
                body = Some(name.clone());
            }
            kind => {
                let classes = touched.iter().any(|i| matches!(g.dtos[*i].shape, Shape::Interface(_)));
                if touched.iter().any(|i| g.dtos[*i].renamed) {
                    g.problem(format!(
                        "{place}: the enum has JSON names that differ from its constants, which Spring does not use here"
                    ));
                }
                if classes || ty.contains("Record<") || ty.contains("unknown") || ty.contains("| null)") {
                    g.problem(format!(
                        "{place}: only strings, numbers, booleans, enums and lists of them fit in a path, query or header"
                    ));
                }
                match kind {
                    ParamKind::Query { name: key, .. } => query.push((key.clone(), name.clone())),
                    ParamKind::Header { name: key, .. } => headers.push((key.clone(), name.clone())),
                    _ => {}
                }
            }
        }
        if optional && matches!(p.kind, ParamKind::Query { .. } | ParamKind::Header { .. }) {
            ty = ty.trim_end_matches(" | null").to_owned();
        }
        args.push((name, ty, optional));
    }
    let returns = match &handler.returns {
        None => "void".to_owned(),
        Some(ty) => {
            let roots = g.roots.len();
            let text = g.ts(ty, unit, "the return type");
            let touched: Vec<usize> = g.roots[roots..].into();
            for i in touched {
                g.mark(i, RESPONSE);
            }
            text
        }
    };
    for d in &g.dtos {
        if d.usage == REQUEST | RESPONSE && matches!(&d.shape, Shape::Interface(f) if f.iter().any(|f| f.has_default)) {
            let note =
                format!("{} is in a request and a response: its properties with a default stay required", d.name);
            push_unique(&mut g.notes, note);
        }
    }
    let mut access = Vec::new();
    for d in &g.dtos {
        let Shape::Interface(fields) = &d.shape else { continue };
        for f in fields {
            if f.write_only && d.usage & RESPONSE != 0 {
                access.push(format!("{}.{} is WRITE_ONLY but is in a response", d.name, f.name));
            }
            if f.read_only && d.usage & REQUEST != 0 {
                access.push(format!("{}.{} is READ_ONLY but is in a request", d.name, f.name));
            }
        }
    }
    for message in access {
        g.problem(message);
    }
    for bad in std::iter::once(&handler.name).chain(handler.params.iter().map(|p| &p.name)) {
        if !is_identifier(bad.trim_matches('`')) {
            g.problem(format!("the Kotlin name {bad} is not a valid TypeScript identifier"));
        }
    }
    if g.dtos.iter().any(|d| matches!(d.name.as_str(), "Transport" | "Record" | "Promise") || d.name == function) {
        g.problem(format!("a type of the client is named like Transport or like the function {function}"));
    }

    args.sort_by_key(|(_, _, optional)| *optional);
    let mut text = format!("export async function {function}(transport: Transport");
    for (name, ty, optional) in &args {
        text.push_str(&format!(", {name}{}: {ty}", if *optional { "?" } else { "" }));
    }
    text.push_str(&format!("): Promise<{returns}> {{\n  return transport.request<{returns}>({{\n"));
    text.push_str(&format!("    method: {},\n", quote(&handler.method)));
    text.push_str(&format!("    path: {},\n", path_expression(handler, &names)));
    if !query.is_empty() {
        let items: Vec<String> = query
            .iter()
            .map(|(k, v)| if k == v && is_identifier(k) { v.clone() } else { format!("{}: {v}", property_key(k)) })
            .collect();
        text.push_str(&format!("    query: {{ {} }},\n", items.join(", ")));
    }
    if !headers.is_empty() {
        let items: Vec<String> = headers.iter().map(|(k, v)| format!("{}: {v}", quote(k))).collect();
        text.push_str(&format!("    headers: {{ {} }},\n", items.join(", ")));
    }
    if let Some(b) = body {
        text.push_str(&if b == "body" { "    body,\n".to_owned() } else { format!("    body: {b},\n") });
    }
    text.push_str("  });\n}\n");

    let interfaces = g
        .order
        .iter()
        .map(|&i| {
            let d = &g.dtos[i];
            let text = match &d.shape {
                Shape::Union(values) if values.is_empty() => format!("export type {} = never;\n", d.name),
                Shape::Union(values) => {
                    let items: Vec<_> = values.iter().map(|v| quote(v)).collect();
                    format!("export type {} = {};\n", d.name, items.join(" | "))
                }
                Shape::Interface(fields) if fields.is_empty() => format!("export interface {} {{}}\n", d.name),
                Shape::Interface(fields) => {
                    let mut t = format!("export interface {} {{\n", d.name);
                    for f in fields {
                        let optional = (f.has_default && d.usage == REQUEST) || f.omittable;
                        let key = property_key(&f.name);
                        t.push_str(&format!("  {key}{}: {};\n", if optional { "?" } else { "" }, f.ty));
                    }
                    t.push_str("}\n");
                    t
                }
            };
            TsDecl { name: d.name.clone(), text }
        })
        .collect();
    TsClient {
        name: function,
        route: format!("{} {}", handler.method, handler.path),
        function: text,
        interfaces,
        transport: TRANSPORT.to_owned(),
        problems: g.problems,
        notes: g.notes,
    }
}

/// The names a binding pattern (`x`, `{ a, b: c }`, `[d]`) declares.
fn pattern_names(node: Node, text: &str, out: &mut Vec<String>) {
    match node.kind() {
        "identifier" | "shorthand_property_identifier_pattern" => out.push(text[node.byte_range()].to_owned()),
        "pair_pattern" => {
            if let Some(v) = node.child_by_field_name("value") {
                pattern_names(v, text, out);
            }
        }
        "object_pattern" | "array_pattern" | "rest_pattern" | "assignment_pattern" | "object_assignment_pattern" => {
            for c in named(node) {
                if matches!(node.kind(), "assignment_pattern" | "object_assignment_pattern")
                    && Some(c) != node.child_by_field_name("left")
                {
                    continue;
                }
                pattern_names(c, text, out);
            }
        }
        _ => {}
    }
}

fn declared_in(node: Node, text: &str, out: &mut Vec<TsDeclared>) {
    let body = |n: Node| text[n.byte_range()].trim().to_owned();
    match node.kind() {
        "export_statement" | "ambient_declaration" => {
            for child in named(node) {
                declared_in(child, text, out);
            }
        }
        "export_clause" => {
            for spec in named(node) {
                let local = spec.child_by_field_name("alias").or_else(|| spec.child_by_field_name("name"));
                out.extend(local.map(|n| TsDeclared {
                    name: text[n.byte_range()].to_owned(),
                    text: REEXPORT.to_owned(),
                    imported: true,
                }));
            }
        }
        "namespace_export" => {
            out.extend(named(node).into_iter().filter(|n| n.kind() == "identifier").map(|n| TsDeclared {
                name: text[n.byte_range()].to_owned(),
                text: String::new(),
                imported: true,
            }));
        }
        "import_alias" => {
            out.extend(named(node).into_iter().find(|n| n.kind() == "identifier").map(|n| TsDeclared {
                name: text[n.byte_range()].to_owned(),
                text: String::new(),
                imported: true,
            }));
        }
        "interface_declaration"
        | "type_alias_declaration"
        | "function_declaration"
        | "class_declaration"
        | "abstract_class_declaration"
        | "enum_declaration"
        | "generator_function_declaration"
        | "function_signature"
        | "internal_module"
        | "module" => {
            if let Some(name) = node.child_by_field_name("name") {
                out.push(TsDeclared { name: text[name.byte_range()].to_owned(), text: body(node), imported: false });
            }
        }
        "lexical_declaration" | "variable_declaration" => {
            for d in named(node).into_iter().filter(|d| d.kind() == "variable_declarator") {
                let mut names = Vec::new();
                if let Some(name) = d.child_by_field_name("name") {
                    pattern_names(name, text, &mut names);
                }
                out.extend(names.into_iter().map(|name| TsDeclared { name, text: body(node), imported: false }));
            }
        }
        "import_statement" => {
            let mut stack = vec![node];
            while let Some(n) = stack.pop() {
                for child in named(n) {
                    match child.kind() {
                        "identifier"
                            if matches!(n.kind(), "import_clause" | "namespace_import" | "import_require_clause") =>
                        {
                            out.push(TsDeclared {
                                name: text[child.byte_range()].to_owned(),
                                text: String::new(),
                                imported: true,
                            });
                        }
                        "import_specifier" => {
                            let local =
                                child.child_by_field_name("alias").or_else(|| child.child_by_field_name("name"));
                            if let Some(l) = local {
                                out.push(TsDeclared {
                                    name: text[l.byte_range()].to_owned(),
                                    text: String::new(),
                                    imported: true,
                                });
                            }
                        }
                        "import_clause" | "named_imports" | "namespace_import" | "import_require_clause" => {
                            stack.push(child)
                        }
                        _ => {}
                    }
                }
            }
        }
        _ => {}
    }
}

fn squash(text: &str) -> String {
    let t = text.trim_start();
    let t = t.strip_prefix("declare").map_or(t, str::trim_start);
    let t = t.strip_prefix("export").map_or(t, str::trim_start);
    t.chars().filter(|c| !c.is_whitespace() && *c != ';' && *c != ',').collect()
}

/// The text of a [`TsDeclared`] that only exports a name: it makes no name in the file.
const REEXPORT: &str = "export {}";

/// What `client` makes of a file that declares `existing`, in the order they are written: `Transport`, the
/// interfaces, the function. An identical declaration is reused, one of the same name that differs is a conflict.
pub fn plan_insertion(client: &TsClient, existing: &[TsDeclared]) -> Vec<TsPlanItem> {
    let state = |name: &str, text: &str, is_type: bool| match existing.iter().find(|d| d.name == name) {
        None => TsItemState::New,
        Some(e) if e.imported => TsItemState::Conflict(format!("{name} is imported from another module")),
        Some(e) if is_type && squash(&e.text) == squash(text) => TsItemState::Reused,
        Some(_) if is_type => TsItemState::Conflict(format!("{name} exists in the file and differs")),
        Some(_) => TsItemState::Conflict(format!("{name} already exists in the file")),
    };
    let transport = match existing.iter().find(|d| d.name == "Transport") {
        None => TsItemState::New,
        Some(d) if d.text == REEXPORT => {
            TsItemState::Conflict("Transport is only re-exported in the file, not declared".to_owned())
        }
        Some(_) => TsItemState::Reused,
    };
    let mut items = vec![TsPlanItem {
        name: "Transport".into(),
        kind: TsItemKind::Transport,
        text: client.transport.clone(),
        state: transport,
    }];
    for d in &client.interfaces {
        items.push(TsPlanItem {
            name: d.name.clone(),
            kind: TsItemKind::Interface,
            text: d.text.clone(),
            state: state(&d.name, &d.text, true),
        });
    }
    items.push(TsPlanItem {
        name: client.name.clone(),
        kind: TsItemKind::Function,
        text: client.function.clone(),
        state: state(&client.name, &client.function, false),
    });
    items
}

/// The text of the `include`d new items, one blank line apart; any conflict in the file is an error.
pub fn insertion_text(items: &[TsPlanItem], include: &[String]) -> Result<String, String> {
    if let Some(why) = items.iter().find_map(|i| match &i.state {
        TsItemState::Conflict(why) => Some(why),
        _ => None,
    }) {
        return Err(why.clone());
    }
    let blocks: Vec<&str> = items
        .iter()
        .filter(|i| i.state == TsItemState::New && include.contains(&i.name))
        .map(|i| i.text.as_str())
        .collect();
    if blocks.is_empty() {
        return Err("nothing new to insert".into());
    }
    Ok(blocks.join("\n"))
}

#[cfg(test)]
mod tests;
