//! An example of the JSON a FastAPI function takes: the fields of its Pydantic models with their defaults, or a value of
//! their type. Read from the source, without running any of it.

use crate::ops::routes::Endpoint;
use crate::ops::routes::python::{File, module_paths};
use crate::ops::routes::python_calls::{Input, inputs, split_default};
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Models inside models, and modules that pass a name on.
const DEPTH: usize = 6;

/// JSON whose fields keep the order of the source.
#[derive(Clone, Debug, PartialEq)]
enum Json {
    Plain(String),
    List(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    fn text(text: &str) -> Self {
        Self::Plain(serde_json::Value::from(text).to_string())
    }

    fn write(&self, indent: usize, out: &mut String) {
        let pad = |n: usize| "  ".repeat(n);
        match self {
            Self::Plain(text) => out.push_str(text),
            Self::List(items) if items.is_empty() => out.push_str("[]"),
            Self::Object(fields) if fields.is_empty() => out.push_str("{}"),
            Self::List(items) => {
                out.push_str("[\n");
                for (i, item) in items.iter().enumerate() {
                    out.push_str(&pad(indent + 1));
                    item.write(indent + 1, out);
                    out.push_str(if i + 1 < items.len() { ",\n" } else { "\n" });
                }
                out.push_str(&format!("{}]", pad(indent)));
            }
            Self::Object(fields) => {
                out.push_str("{\n");
                for (i, (name, value)) in fields.iter().enumerate() {
                    out.push_str(&format!("{}{}: ", pad(indent + 1), serde_json::Value::from(name.as_str())));
                    value.write(indent + 1, out);
                    out.push_str(if i + 1 < fields.len() { ",\n" } else { "\n" });
                }
                out.push_str(&format!("{}}}", pad(indent)));
            }
        }
    }
}

/// The body of a request to `endpoint`; `None` when nothing is known of it.
pub(in crate::ops::routes) fn sample(endpoint: &Endpoint, roots: &[PathBuf]) -> Option<String> {
    let path = &endpoint.path.0;
    let text = crate::ops::routes::read_source(path)?;
    let file = File::new(path, &text);
    let open = file.function_at(endpoint.line, &endpoint.method_name)?;
    let reader = Reader { roots };
    let known = |name: &str| reader.with_class(path, name, 0, &mut |_, _| ()).is_some();
    let bodies: Vec<Input> = inputs(&file.src, open, &endpoint.url, &known).body;
    let value = |input: &Input| reader.value(&file, input.kind.clone(), &[]);
    let json = match bodies.as_slice() {
        [] => return None,
        // `Body(embed=True)` names a single one too.
        [one] if !file.src.code[one.whole.clone()].contains("embed") => value(one),
        many => Json::Object(many.iter().map(|b| (b.name.clone(), value(b))).collect()),
    };
    let mut out = String::new();
    json.write(0, &mut out);
    Some(out)
}

struct Reader<'r> {
    roots: &'r [PathBuf],
}

impl Reader<'_> {
    /// Calls `f` with the file that has the class `name` of the file at `path`, followed through its imports, and the
    /// name there.
    fn with_class<T>(&self, path: &Path, name: &str, hops: usize, f: &mut dyn FnMut(&File, &str) -> T) -> Option<T> {
        let text = crate::ops::routes::read_source(path)?;
        let file = File::new(path, &text);
        if file.classes.contains_key(name) {
            return Some(f(&file, name));
        }
        let bound = file.imports.get(name).filter(|_| hops < DEPTH)?;
        let own = bound.name.as_ref()?;
        let places = module_paths(path, &bound.module, self.roots);
        places.iter().filter(|p| p.is_file()).find_map(|p| self.with_class(p, own, hops + 1, f))
    }

    /// The fields of a class and of those it extends, the base's first; the nearest declaration of a name counts.
    /// `above`: the classes this one is a field of.
    fn fields(&self, file: &File, class: &str, above: &[String]) -> Vec<(String, Json)> {
        let Some((bases, body)) = file.class_body(class) else { return Vec::new() };
        if above.len() >= DEPTH || above.iter().any(|name| name == class) {
            return Vec::new();
        }
        let above = [above, &[class.to_owned()]].concat();
        let mut out: Vec<(String, Json)> = Vec::new();
        for base in &bases {
            out.extend(self.with_class(file.path, base, 0, &mut |f, n| self.fields(f, n, &above)).unwrap_or_default());
        }
        for (name, whole) in body {
            let code = &file.src.code[whole.clone()];
            if name.starts_with('_')
                || name == "model_config"
                || code.contains("ClassVar")
                || code.contains("PrivateAttr")
            {
                continue;
            }
            let (kind, default) = split_default(&file.src, whole.clone());
            let value = default.and_then(|d| plain(file, d)).unwrap_or_else(|| self.value(file, kind, &above));
            let name = alias(file, whole).unwrap_or(name);
            match out.iter_mut().find(|(n, _)| *n == name) {
                Some(field) => field.1 = value,
                None => out.push((name, value)),
            }
        }
        out
    }

    /// An example of a value of a type.
    fn value(&self, file: &File, kind: Range<usize>, above: &[String]) -> Json {
        let null = || Json::Plain("null".into());
        let src = &file.src;
        // `Item | None`, and a type in quotes.
        let Some(kind) = src.split(kind, b'|').into_iter().find(|r| src.code[r.clone()] != *"None") else {
            return null();
        };
        if let Some(name) = file.literal(kind.clone()) {
            return self.class(file, name.trim(), above).unwrap_or_else(null);
        }
        let whole = src.word(kind.start, true);
        let name = whole.rsplit('.').next().unwrap_or(whole);
        let open = src.skip_space(kind.start + whole.len());
        let inner = if open < kind.end && src.bytes()[open] == b'[' { src.inside(open) } else { None };
        let inner = inner.map(|r| src.split(r, b',')).unwrap_or_default();
        let first = inner.iter().find(|r| src.code[(*r).clone()] != *"None").cloned();
        let list = || Json::List(first.iter().map(|r| self.value(file, r.clone(), above)).collect());
        match name {
            "str" | "AnyStr" | "SecretStr" => Json::text(""),
            "int" | "PositiveInt" | "NonNegativeInt" => Json::Plain("1".into()),
            "float" | "Decimal" | "PositiveFloat" | "NonNegativeFloat" => Json::Plain("1.0".into()),
            "bool" => Json::Plain("false".into()),
            "datetime" | "AwareDatetime" => Json::text("2026-01-01T00:00:00Z"),
            "date" => Json::text("2026-01-01"),
            "time" => Json::text("00:00:00"),
            "UUID" | "UUID4" => Json::text("00000000-0000-4000-8000-000000000000"),
            "EmailStr" => Json::text("user@example.com"),
            "HttpUrl" | "AnyUrl" | "AnyHttpUrl" => Json::text("https://example.com/"),
            "dict" | "Dict" | "Mapping" => Json::Object(Vec::new()),
            "list" | "List" | "set" | "Set" | "frozenset" | "Sequence" | "Iterable" | "tuple" | "Tuple" => list(),
            "Annotated" | "Optional" | "Union" => first.map_or_else(null, |r| self.value(file, r, above)),
            "Literal" => first.and_then(|r| plain(file, r)).unwrap_or_else(null),
            _ => self.class(file, name, above).unwrap_or_else(null),
        }
    }

    /// An example of a class: the first member of an enumeration, or an object with the fields.
    fn class(&self, file: &File, name: &str, above: &[String]) -> Option<Json> {
        self.with_class(file.path, name, 0, &mut |f, n| {
            let enumeration = f.class_body(n).is_some_and(|(bases, _)| bases.iter().any(|b| b.ends_with("Enum")));
            if enumeration {
                let members = f.classes.get(n)?;
                let first = members.values().min_by_key(|span| span.start)?;
                return Some(plain(f, first.clone()).unwrap_or_else(|| Json::text("")));
            }
            Some(Json::Object(self.fields(f, n, above)))
        })
        .flatten()
    }
}

/// The JSON of a literal, or of the default in `Field(…)` and `Body(…)`; `None` for what only a run knows.
fn plain(file: &File, span: Range<usize>) -> Option<Json> {
    let span = file.src.trim(span);
    if let Some(text) = file.literal(span.clone()) {
        return Some(Json::text(&text));
    }
    let code = &file.src.code[span.clone()];
    match code {
        "None" => return Some(Json::Plain("null".into())),
        "True" => return Some(Json::Plain("true".into())),
        "False" => return Some(Json::Plain("false".into())),
        "[]" | "()" | "list" | "set" | "tuple" => return Some(Json::List(Vec::new())),
        "{}" | "dict" => return Some(Json::Object(Vec::new())),
        _ => {}
    }
    let digits = code.replace('_', "");
    if serde_json::from_str::<serde_json::Number>(&digits).is_ok() {
        return Some(Json::Plain(digits));
    }
    let name = file.src.word(span.start, true);
    let open = file.src.skip_space(span.start + name.len());
    if name.rsplit('.').next() != Some("Field") || file.src.bytes().get(open) != Some(&b'(') {
        return None;
    }
    let args = file.call(open);
    let given = args.positional(0).or_else(|| args.named("default")).or_else(|| args.named("default_factory"))?;
    plain(file, given)
}

/// The name a request gives a field: `Field(alias="itemName")`.
fn alias(file: &File, whole: Range<usize>) -> Option<String> {
    let at = file.src.words("Field").find(|at| whole.contains(at))?;
    let open = file.src.skip_space(at + "Field".len());
    let args = file.call(open);
    args.named("validation_alias").or_else(|| args.named("alias")).and_then(|r| file.literal(r))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::routes::{RouteSource, python};

    fn samples(files: &[(&str, &str)]) -> Vec<Option<serde_json::Value>> {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("мой проект");
        let source = |(name, text): &(&str, &str)| {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            RouteSource { path: path.into(), text: (*text).to_owned() }
        };
        let sources: Vec<RouteSource> = files.iter().map(source).collect();
        let found = python::endpoints(&sources);
        let roots = [root.clone()];
        found.iter().map(|e| sample(e, &roots).map(|t| serde_json::from_str(&t).unwrap())).collect()
    }

    #[test]
    fn a_body_has_the_fields_of_its_models_from_other_modules() {
        let main = "from fastapi import Body, FastAPI\r\nfrom .schemas import Item, Заказ\r\napp = FastAPI()\r\n@app.post('/items/{id}')\r\ndef add(id: int, item: Item): ...\r\n@app.post('/two')\r\ndef two(item: Item | None, заказ: Заказ): ...\r\n@app.put('/many')\r\ndef many(items: list[Заказ]): ...\r\n@app.get('/none')\r\ndef none(q: str): ...\r\n";
        let schemas = r#"from enum import Enum
from datetime import datetime
from typing import Annotated, ClassVar, Literal, Optional
from pydantic import BaseModel, EmailStr, Field
from . import other
from .base import Base

class Color(str, Enum):
    RED = "red"
    BLUE = "blue"

class Заказ(BaseModel):
    номер: int = 7

class Item(Base):
    """A thing: on sale."""
    model_config = {"extra": "forbid"}
    kinds: ClassVar[list[str]] = []
    name: str
    price: float = Field(..., gt=0)
    count: int = Field(default=3, alias="itemCount")
    tags: list[str] = Field(default_factory=list)
    color: Color
    size: Literal["S", "M"]
    mail: Annotated[EmailStr, "x"]
    orders: list[Заказ]
    parent: Optional["Item"] = None
    made: datetime

    def total(self) -> float:
        rate: float = 2
        return rate
"#;
        let base = "from pydantic import BaseModel\nclass Base(BaseModel):\n    id: int\n    name: str = 'base'\n";
        let found = samples(&[("app/main.py", main), ("app/schemas.py", schemas), ("app/base.py", base)]);
        let item = serde_json::json!({
            "id": 1, "name": "", "price": 1.0, "itemCount": 3, "tags": [], "color": "red", "size": "S",
            "mail": "user@example.com", "orders": [{"номер": 7}], "parent": null, "made": "2026-01-01T00:00:00Z"
        });
        assert_eq!(found[0], Some(item.clone()));
        assert_eq!(found[1], Some(serde_json::json!({"item": item, "заказ": {"номер": 7}})));
        assert_eq!(found[2], Some(serde_json::json!([{"номер": 7}])));
        assert_eq!(found[3], None);
    }

    #[test]
    fn a_model_in_itself_ends_and_what_is_unknown_is_null() {
        let main = "from fastapi import FastAPI\nfrom lib import Thing\napp = FastAPI()\nclass Node(BaseModel):\n    next: 'Node'\n    thing: Thing\n    at: int = now()\n@app.post('/n')\ndef add(node: Node): ...\n";
        let found = samples(&[("main.py", main)]);
        assert_eq!(found[0], Some(serde_json::json!({"next": {}, "thing": null, "at": 1})));
    }
}
