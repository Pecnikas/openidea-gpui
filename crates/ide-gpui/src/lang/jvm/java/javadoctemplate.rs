//! The JavaDoc code templates: what `/**` + Enter writes above a Java declaration. IntelliJ IDEA's defaults, which the
//! `code` entries of `file-templates.json` (Edit File Templates…) replace. Their syntax is the part of Velocity those
//! defaults use: `#foreach`, `#if`, `#else`, `#end` on lines of their own, and variables.

use crate::edit::typing::doccomment::{JavaDecl, JavaKind};
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::LazyLock;

const PARAMS: &str = "#foreach($param in $PARAMS)\n $COMMENT_PREFIX @param $param\n#end\n";
const TYPE_PARAMS: &str = "#foreach($param in $TYPE_PARAMS)\n $COMMENT_PREFIX @param <$param>\n#end\n";
const RETURN: &str = "#if($RETURN_TYPE != \"void\")\n $COMMENT_PREFIX @return\n#end\n";
const THROWS: &str = "#foreach($exception in $THROWS)\n $COMMENT_PREFIX @throws $exception\n#end\n";

/// The templates with their names, as File and Code Templates has them.
pub fn defaults() -> [(&'static str, String); 5] {
    let components = PARAMS.replace("PARAMS", "RECORD_COMPONENTS");
    let inherited = PARAMS.replace("PARAMS", "PARAMS_INHERITED");
    [
        ("JavaDoc Class", format!("{components}{TYPE_PARAMS}")),
        ("JavaDoc Constructor", format!("{PARAMS}{TYPE_PARAMS}{THROWS}")),
        ("JavaDoc Field", String::new()),
        ("JavaDoc Method", format!("{PARAMS}{TYPE_PARAMS}{RETURN}{THROWS}")),
        (
            "JavaDoc Overriding Method",
            format!("{inherited}#if(!$PARAMS_INHERITED)\n{PARAMS}#end\n{RETURN}{TYPE_PARAMS}{THROWS}"),
        ),
    ]
}

fn name(decl: &JavaDecl) -> &'static str {
    match decl.kind {
        JavaKind::Class => "JavaDoc Class",
        JavaKind::Constructor => "JavaDoc Constructor",
        JavaKind::Field => "JavaDoc Field",
        JavaKind::Method if decl.overriding => "JavaDoc Overriding Method",
        JavaKind::Method => "JavaDoc Method",
    }
}

#[derive(Clone)]
enum Value {
    Text(String),
    List(Vec<String>),
}

type Variables = BTreeMap<String, Value>;

/// The lines a comment for `decl` gets, without their asterisks. `custom` has the user's templates by name, `context`
/// the variables every file template knows (`USER`, `DATE`, …).
pub fn lines(decl: &JavaDecl, custom: &BTreeMap<String, String>, context: &[(&str, String)]) -> Vec<String> {
    let name = name(decl);
    let default = || defaults().into_iter().find(|(n, _)| *n == name).map(|(_, body)| body);
    let Some(body) = custom.get(name).cloned().or_else(default) else { return Vec::new() };
    let mut variables: Variables = context.iter().map(|(k, v)| ((*k).to_owned(), Value::Text(v.clone()))).collect();
    let lists = [
        ("RECORD_COMPONENTS", &decl.components),
        ("TYPE_PARAMS", &decl.type_params),
        ("PARAMS", &decl.params),
        ("PARAMS_INHERITED", &Vec::new()),
        ("THROWS", &decl.throws),
    ];
    variables.extend(lists.map(|(k, v)| (k.to_owned(), Value::List(v.clone()))));
    let returned = decl.returns.clone().unwrap_or_else(|| "void".into());
    variables.insert("RETURN_TYPE".into(), Value::Text(returned));
    variables.insert("COMMENT_PREFIX".into(), Value::Text("*".into()));
    let nodes = parse(&mut body.lines().peekable()).0;
    let mut out = Vec::new();
    render(&nodes, &mut variables, &mut out);
    let content = |line: String| {
        let line = line.trim();
        let inner = line.strip_prefix('*').unwrap_or(line);
        inner.strip_prefix(' ').unwrap_or(inner).to_owned()
    };
    let out: Vec<String> = out.into_iter().map(content).collect();
    let first = out.iter().position(|l| !l.is_empty()).unwrap_or(out.len());
    let end = out.iter().rposition(|l| !l.is_empty()).map_or(first, |i| i + 1);
    out[first..end].to_vec()
}

enum Node {
    Text(String),
    Each { item: String, list: String, inner: Vec<Node> },
    If { condition: String, then: Vec<Node>, otherwise: Vec<Node> },
}

static EACH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^#foreach\s*\(\s*\$(\w+)\s+in\s+\$(\w+)\s*\)$").expect("a valid pattern"));
static IF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^#if\s*\((.*)\)$").expect("a valid pattern"));
static COMPARISON: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^\$(\w+)\s*(==|!=)\s*"([^"]*)"$"#).expect("a valid pattern"));
/// `$NAME$` as in the other templates, `${NAME}` or `$NAME`.
static VARIABLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$\{(\w+)\}|\$(\w+)").expect("a valid pattern"));

/// The nodes up to the `#end` or `#else` that closes them, and whether it was an `#else`.
fn parse<'a>(lines: &mut impl Iterator<Item = &'a str>) -> (Vec<Node>, bool) {
    let mut nodes = Vec::new();
    while let Some(line) = lines.next() {
        let directive = line.trim();
        if matches!(directive, "#end" | "#else") {
            return (nodes, directive == "#else");
        }
        nodes.push(if let Some(each) = EACH.captures(directive) {
            Node::Each { item: each[1].to_owned(), list: each[2].to_owned(), inner: parse(lines).0 }
        } else if let Some(condition) = IF.captures(directive) {
            let (then, more) = parse(lines);
            let otherwise = if more { parse(lines).0 } else { Vec::new() };
            Node::If { condition: condition[1].to_owned(), then, otherwise }
        } else {
            Node::Text(line.to_owned())
        });
    }
    (nodes, false)
}

fn render(nodes: &[Node], variables: &mut Variables, out: &mut Vec<String>) {
    for node in nodes {
        match node {
            Node::Text(text) => out.push(fill(text, variables)),
            Node::Each { item, list, inner } => {
                let Some(Value::List(items)) = variables.get(list).cloned() else { continue };
                let hidden = variables.get(item).cloned();
                for one in items {
                    variables.insert(item.clone(), Value::Text(one));
                    render(inner, variables, out);
                }
                match hidden {
                    Some(value) => variables.insert(item.clone(), value),
                    None => variables.remove(item),
                };
            }
            Node::If { condition, then, otherwise } => {
                render(if holds(condition, variables) { then } else { otherwise }, variables, out);
            }
        }
    }
}

fn holds(condition: &str, variables: &Variables) -> bool {
    let condition = condition.trim();
    if let Some(inner) = condition.strip_prefix('!') {
        return !holds(inner, variables);
    }
    if let Some(m) = COMPARISON.captures(condition) {
        return (variables.get(&m[1]).map_or(String::new(), |v| text(v, ",")) == m[3]) == (&m[2] == "==");
    }
    match condition.strip_prefix('$').and_then(|name| variables.get(name)) {
        Some(Value::Text(text)) => !text.is_empty() && text != "false",
        Some(Value::List(items)) => !items.is_empty(),
        None => false,
    }
}

fn text(value: &Value, separator: &str) -> String {
    match value {
        Value::Text(text) => text.clone(),
        Value::List(items) => items.join(separator),
    }
}

fn fill(line: &str, variables: &Variables) -> String {
    let (mut out, mut done) = (String::new(), 0);
    for m in VARIABLE.captures_iter(line) {
        let whole = m.get_match();
        if whole.start() < done {
            continue;
        }
        let Some(value) = m.get(1).or(m.get(2)).and_then(|n| variables.get(n.as_str())) else { continue };
        out += &line[done..whole.start()];
        out += &text(value, ", ");
        // The `$` that closes `$NAME$`, unless it opens the next variable.
        let mut after = line[whole.end()..].chars();
        let closed = m.get(2).is_some()
            && after.next() == Some('$')
            && !after.next().is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '{');
        done = whole.end() + usize::from(closed);
    }
    out + &line[done..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::typing::doccomment::{java_declaration, java_doc_tags};
    use core::prelude::v1::test;

    fn written(code: &str, custom: &[(&str, &str)]) -> Vec<String> {
        let custom = custom.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        lines(&java_declaration(code).unwrap(), &custom, &[("USER", "me".into()), ("YEAR", "2026".into())])
    }

    #[test]
    fn the_default_templates_write_the_tags() {
        for code in [
            "public <K> String f(int a, K b) throws IOException {",
            "void run() {",
            "public App(int port) throws IOException {",
            "record Point<T>(int x, T y) {",
            "private int count;",
        ] {
            assert_eq!(written(code, &[]), java_doc_tags(code), "{code}");
        }
        assert_eq!(written("@Override public int f(int a) {", &[]), ["@param a", "@return"]);
    }

    #[test]
    fn the_users_templates_replace_them() {
        let method = "\n$COMMENT_PREFIX @author $USER\n\n#if($THROWS)\nthrows $THROWS\n#else\nsafe\n#end\n\n";
        assert_eq!(written("void f() {", &[("JavaDoc Method", method)]), ["@author me", "", "safe"]);
        assert_eq!(written("void f() throws A, B {", &[("JavaDoc Method", method)]), ["@author me", "", "throws A, B"]);
        let field = "@a $YEAR$\n@b ${YEAR}-x\n@c $YEAR-$USER$YEAR $OTHER$";
        assert_eq!(written("int a;", &[("JavaDoc Field", field)]), ["@a 2026", "@b 2026-x", "@c 2026-me2026 $OTHER$"]);
        let overriding = [("JavaDoc Overriding Method", "@since 1")];
        assert_eq!(written("@Override\npublic String f(int a) {", &overriding), ["@since 1"]);
    }
}
