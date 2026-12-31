//! An introspection result (`schema.json`) as a schema document.

use serde_json::Value;
use std::fmt::Write as _;

fn items<'v>(value: &'v Value, key: &str) -> impl Iterator<Item = &'v Value> {
    value.get(key).and_then(Value::as_array).into_iter().flatten()
}

fn text<'v>(value: &'v Value, key: &str) -> &'v str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn ty(value: &Value) -> String {
    let inner = value.get("ofType").filter(|v| v.is_object());
    match (text(value, "kind"), inner) {
        ("NON_NULL", Some(inner)) => format!("{}!", ty(inner)),
        ("LIST", Some(inner)) => format!("[{}]", ty(inner)),
        _ => text(value, "name").to_owned(),
    }
}

fn describe(out: &mut String, value: &Value, indent: &str) {
    let about = text(value, "description");
    if !about.is_empty() {
        let about = about.replace("\"\"\"", "\\\"\"\"");
        let _ =
            writeln!(out, "{indent}\"\"\"\n{indent}{}\n{indent}\"\"\"", about.replace('\n', &format!("\n{indent}")));
    }
}

fn deprecation(value: &Value) -> String {
    if value.get("isDeprecated").and_then(Value::as_bool) != Some(true) {
        return String::new();
    }
    let reason = Value::String(text(value, "deprecationReason").to_owned());
    format!(" @deprecated(reason: {reason})")
}

fn inputs(out: &mut String, value: &Value, key: &str, indent: &str) {
    for input in items(value, key) {
        describe(out, input, indent);
        let default = input.get("defaultValue").and_then(Value::as_str);
        let default = default.map(|d| format!(" = {d}")).unwrap_or_default();
        let ty = input.get("type").map(ty).unwrap_or_default();
        let _ = writeln!(out, "{indent}{}: {ty}{default}{}", text(input, "name"), deprecation(input));
    }
}

/// The schema language document of an introspection result; `None` for other JSON.
pub fn to_document(json: &str) -> Option<String> {
    let value: Value = serde_json::from_str(json).ok()?;
    let data = value.get("data").unwrap_or(&value);
    let schema = data.get("__schema")?;
    let mut out = String::new();
    let roots = [("query", "queryType"), ("mutation", "mutationType"), ("subscription", "subscriptionType")];
    out.push_str("schema {\n");
    for (word, key) in roots {
        if let Some(root) = schema.get(key).map(|r| text(r, "name")).filter(|n| !n.is_empty()) {
            let _ = writeln!(out, "  {word}: {root}");
        }
    }
    out.push_str("}\n");
    for def in items(schema, "types") {
        let name = text(def, "name");
        if name.starts_with("__") || matches!(name, "Int" | "Float" | "String" | "Boolean" | "ID") {
            continue;
        }
        describe(&mut out, def, "");
        let names = |key: &str| items(def, key).map(|t| text(t, "name")).collect::<Vec<_>>();
        match text(def, "kind") {
            "SCALAR" => {
                let _ = writeln!(out, "scalar {name}");
            }
            "UNION" => {
                let _ = writeln!(out, "union {name} = {}", names("possibleTypes").join(" | "));
            }
            "ENUM" => {
                let _ = writeln!(out, "enum {name} {{");
                for variant in items(def, "enumValues") {
                    describe(&mut out, variant, "  ");
                    let _ = writeln!(out, "  {}{}", text(variant, "name"), deprecation(variant));
                }
                out.push_str("}\n");
            }
            "INPUT_OBJECT" => {
                let _ = writeln!(out, "input {name} {{");
                inputs(&mut out, def, "inputFields", "  ");
                out.push_str("}\n");
            }
            kind @ ("OBJECT" | "INTERFACE") => {
                let word = if kind == "OBJECT" { "type" } else { "interface" };
                let interfaces = names("interfaces");
                let implements = if interfaces.is_empty() {
                    String::new()
                } else {
                    format!(" implements {}", interfaces.join(" & "))
                };
                let _ = writeln!(out, "{word} {name}{implements} {{");
                for field in items(def, "fields") {
                    describe(&mut out, field, "  ");
                    let _ = write!(out, "  {}", text(field, "name"));
                    if items(field, "args").next().is_some() {
                        out.push_str("(\n");
                        inputs(&mut out, field, "args", "    ");
                        out.push_str("  )");
                    }
                    let _ = writeln!(out, ": {}{}", field.get("type").map(ty).unwrap_or_default(), deprecation(field));
                }
                out.push_str("}\n");
            }
            _ => {}
        }
    }
    for directive in items(schema, "directives") {
        let name = text(directive, "name");
        if matches!(name, "skip" | "include" | "deprecated" | "specifiedBy" | "oneOf") {
            continue;
        }
        describe(&mut out, directive, "");
        let _ = write!(out, "directive @{name}");
        if items(directive, "args").next().is_some() {
            out.push_str("(\n");
            inputs(&mut out, directive, "args", "  ");
            out.push(')');
        }
        let locations: Vec<&str> = items(directive, "locations").filter_map(Value::as_str).collect();
        let _ = writeln!(out, " on {}", locations.join(" | "));
    }
    Some(out)
}
