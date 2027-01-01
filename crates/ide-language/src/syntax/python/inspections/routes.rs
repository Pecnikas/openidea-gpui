//! Parameters in the path of a FastAPI route that its function does not take: FastAPI leaves them out without a word.

use super::{Found, Source, decorators};
use crate::syntax::rewrites::{children, operands};
use tree_sitter::Node;

const METHODS: &[&str] =
    &["get", "post", "put", "delete", "patch", "head", "options", "trace", "api_route", "websocket", "route"];
/// Types of parameters that take their value from the path, the query or the body.
const VALUES: &[&str] = &[
    "Annotated",
    "Any",
    "Body",
    "Cookie",
    "Decimal",
    "Dict",
    "File",
    "Form",
    "Header",
    "List",
    "Literal",
    "None",
    "Optional",
    "Path",
    "Query",
    "Set",
    "UUID",
    "Union",
    "UploadFile",
    "bool",
    "bytes",
    "date",
    "datetime",
    "dict",
    "float",
    "int",
    "list",
    "set",
    "str",
    "time",
    "timedelta",
    "tuple",
];

/// The names in braces of a path, `{file:path}` without its converter, and where they are in it.
fn names(path: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    for (open, _) in path.match_indices('{') {
        let inner = path[open + 1..].split('}').next().unwrap_or_default();
        let name = inner.split(':').next().unwrap_or_default();
        let closed = path.len() > open + 1 + inner.len();
        if closed && !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            out.push((open + 1, name));
        }
    }
    out
}

/// The path of a route's decorator: the string, as it is written.
fn route<'t>(source: &Source<'t>, decorator: Node<'t>) -> Option<Node<'t>> {
    let call = decorators::expression(decorator).filter(|e| e.kind() == "call")?;
    let callee = call.child_by_field_name("function").filter(|f| f.kind() == "attribute")?;
    if !METHODS.contains(&source.of(callee.child_by_field_name("attribute")?)) {
        return None;
    }
    let arguments = operands(call.child_by_field_name("arguments")?);
    // `dependencies=[Depends(…)]` may take the parameters.
    if arguments.iter().any(|a| source.of(*a).contains("Depends")) {
        return None;
    }
    let path = arguments.into_iter().next().filter(|a| a.kind() == "string")?;
    let prefix = source.of(path).split(['"', '\'']).next()?;
    (!prefix.contains(['f', 'F']) && source.of(path)[prefix.len() + 1..].starts_with('/')).then_some(path)
}

/// The names of a function's parameters; `None` when one of them may take the path's parameters by itself: a
/// dependency, the request, or a type that is not known to be a value.
fn taken<'t>(source: &Source<'t>, parameters: Node<'t>) -> Option<Vec<&'t str>> {
    let mut out = Vec::new();
    for parameter in operands(parameters) {
        let text = source.of(parameter);
        if ["Depends", "Security", "alias"].iter().any(|word| text.contains(word)) {
            return None;
        }
        match parameter.kind() {
            "identifier" => out.push(text),
            "default_parameter" => out.push(source.of(parameter.child_by_field_name("name")?)),
            "typed_parameter" | "typed_default_parameter" => {
                let name = parameter.child_by_field_name("name").or_else(|| parameter.named_child(0))?;
                if name.kind() != "identifier" {
                    return None;
                }
                let words = source.of(parameter.child_by_field_name("type")?);
                let words = words.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty());
                let value =
                    |w: &str| VALUES.contains(&w) || w.starts_with(|c: char| c.is_ascii_digit() || c.is_lowercase());
                let first = words.clone().find(|w| !matches!(*w, "Annotated" | "Optional" | "Union" | "typing"));
                if !first.is_none_or(|w| value(w) || source.defines_class(w)) {
                    return None;
                }
                out.push(source.of(name));
            }
            "keyword_separator" | "positional_separator" => {}
            _ => return None,
        }
    }
    Some(out)
}

pub(super) fn path_parameters(source: &Source, out: &mut Vec<Found>) {
    if !source.text.contains("fastapi") {
        return;
    }
    source.each(|node| {
        if node.kind() != "decorated_definition" || node.has_error() {
            return;
        }
        let function = node.child_by_field_name("definition").filter(|d| d.kind() == "function_definition");
        let Some(parameters) = function.and_then(|f| f.child_by_field_name("parameters")) else { return };
        let mut known = None;
        for decorator in children(node).into_iter().filter(|c| c.kind() == "decorator") {
            let Some(path) = route(source, decorator) else { continue };
            let Some(known) = known.get_or_insert_with(|| taken(source, parameters)) else { return };
            // A method's `self` is no parameter of a route.
            if known.first().is_some_and(|name| matches!(*name, "self" | "cls")) {
                return;
            }
            for (at, name) in names(source.of(path)) {
                if known.contains(&name) {
                    continue;
                }
                let start = path.start_byte() + at;
                let open = parameters.start_byte() + 1;
                let text = if known.is_empty() && operands(parameters).is_empty() {
                    name.to_owned()
                } else {
                    format!("{name}, ")
                };
                let message = format!("Path parameter '{name}' is not a parameter of the function");
                out.push(
                    Found::new(start..start + name.len(), message)
                        .fix(format!("Add parameter '{name}'"), vec![(open..open, text)]),
                );
            }
        }
    });
}
