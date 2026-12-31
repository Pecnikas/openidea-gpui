//! JSON Schema over [`Node`]s: validation, and what a schema says about a place in a document.

use crate::value::{Data, Node, Step};
use crate::{Problem, Severity};
use jsonschema::error::{TypeKind, ValidationErrorKind};
use jsonschema::paths::LocationSegment;
use jsonschema::{PatternOptions, Retrieve, Uri, ValidationError, Validator};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

/// Schemas one schema may pull in.
const MAX_DOCUMENTS: usize = 60;
/// How deep `$ref`, `allOf` and the like are followed at one place.
const MAX_DEPTH: usize = 24;
/// Subschemas looked at for one place.
const MAX_SUBSCHEMAS: usize = 600;
const MAX_LISTED: usize = 12;

/// A schema with every schema it refers to.
pub struct Schema {
    url: String,
    documents: HashMap<String, Arc<Value>>,
    /// `$id` and `$anchor` inside the documents: the document and the JSON pointer they stand for.
    ids: HashMap<String, (String, String)>,
    validator: Option<Validator>,
    /// Schemas that were not loaded: they describe the value at a path the document did not have.
    deferred: Vec<(Vec<String>, String)>,
    /// What the catalog or the settings call it.
    pub name: OnceLock<String>,
    /// Why nothing is validated with it.
    pub problem: Option<String>,
}

/// A subschema and the URL its references are relative to.
#[derive(Clone, Copy)]
pub struct Sub<'s> {
    value: &'s Value,
    base: &'s str,
}

struct Local(HashMap<String, Arc<Value>>);

impl Retrieve for Local {
    fn retrieve(&self, uri: &Uri<String>) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        let url = uri.as_str();
        let found = self.0.get(url).or_else(|| self.0.get(without_fragment(url)));
        found.map(|v| (**v).clone()).ok_or_else(|| format!("{url} is not loaded").into())
    }
}

fn without_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

fn join(base: &str, reference: &str) -> String {
    match url::Url::parse(base).ok().and_then(|b| b.join(reference).ok()) {
        Some(url) => url.to_string(),
        None => reference.to_owned(),
    }
}

/// The dialects themselves: the validator has them built in.
fn is_dialect(url: &str) -> bool {
    url.contains("://json-schema.org/")
}

fn walk<'v>(value: &'v Value, base: &str, visit: &mut dyn FnMut(&'v serde_json::Map<String, Value>, &str)) {
    match value {
        Value::Object(map) => {
            let own = map.get("$id").and_then(Value::as_str).filter(|id| !id.starts_with('#')).map(|id| join(base, id));
            let base = own.as_deref().unwrap_or(base);
            visit(map, base);
            for (key, value) in map {
                // Their values are data, not schemas.
                if !matches!(key.as_str(), "enum" | "const" | "default" | "examples" | "defaultSnippets") {
                    walk(value, base, visit);
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|v| walk(v, base, visit)),
        _ => {}
    }
}

fn collect_ids(value: &Value, base: &str, document: &str, pointer: &str, ids: &mut HashMap<String, (String, String)>) {
    match value {
        Value::Object(map) => {
            let id = map.get("$id").or_else(|| map.get("id")).and_then(Value::as_str);
            let own = id.map(|id| join(base, id));
            if let Some(own) = own.as_ref().filter(|own| own.as_str() != document) {
                ids.insert(own.trim_end_matches('#').to_owned(), (document.to_owned(), pointer.to_owned()));
            }
            let base = own.as_deref().filter(|own| !own.contains('#')).unwrap_or(base);
            if let Some(anchor) = map.get("$anchor").and_then(Value::as_str) {
                let anchored = format!("{}#{anchor}", without_fragment(base));
                ids.insert(anchored, (document.to_owned(), pointer.to_owned()));
            }
            for (key, value) in map {
                if value.is_object() || value.is_array() {
                    let key = key.replace('~', "~0").replace('/', "~1");
                    collect_ids(value, base, document, &format!("{pointer}/{key}"), ids);
                }
            }
        }
        Value::Array(items) => {
            for (i, value) in items.iter().enumerate() {
                collect_ids(value, base, document, &format!("{pointer}/{i}"), ids);
            }
        }
        _ => {}
    }
}

/// Takes the references to `missing` schemas out: they accept everything.
fn drop_references(value: &mut Value, base: &str, missing: &HashSet<String>) {
    match value {
        Value::Object(map) => {
            let own = map.get("$id").and_then(Value::as_str).filter(|id| !id.starts_with('#')).map(|id| join(base, id));
            let base = own.as_deref().unwrap_or(base).to_owned();
            let gone = map
                .get("$ref")
                .and_then(Value::as_str)
                .is_some_and(|r| missing.contains(without_fragment(&join(&base, r))));
            if gone {
                map.remove("$ref");
            }
            map.values_mut().for_each(|v| drop_references(v, &base, missing));
        }
        Value::Array(items) => items.iter_mut().for_each(|v| drop_references(v, base, missing)),
        _ => {}
    }
}

/// The references of the main schema that only describe the value of a property: its path, and the URL. Those of
/// pyproject.toml are twenty schemas of tools, of which a project uses a few.
fn references_by_path(value: &Value, base: &str, path: &mut Vec<String>, out: &mut Vec<(Vec<String>, String)>) {
    let Some(properties) = value.get("properties").and_then(Value::as_object) else { return };
    for (name, schema) in properties {
        path.push(name.clone());
        walk(schema, base, &mut |map, base| {
            if let Some(reference) = map.get("$ref").and_then(Value::as_str).filter(|r| !r.starts_with('#')) {
                out.push((path.clone(), without_fragment(&join(base, reference)).to_owned()));
            }
        });
        // The longest path wins: it comes last.
        references_by_path(schema, base, path, out);
        path.pop();
    }
}

fn has(node: &Node, path: &[String]) -> bool {
    path.iter().try_fold(node, |n, key| n.get(key)).is_some()
}

impl Schema {
    /// Loads the schema at `url` and everything it refers to; `fetch` gets URLs without fragments and may block.
    pub fn load(url: &str, fetch: &mut dyn FnMut(&str) -> Option<Arc<Value>>) -> Option<Self> {
        Self::load_with(url, None, &[], fetch)
    }

    /// Only with the schemas `node` needs and the ones in `keep`.
    pub fn load_for(
        url: &str,
        node: &Node,
        keep: &[String],
        fetch: &mut dyn FnMut(&str) -> Option<Arc<Value>>,
    ) -> Option<Self> {
        Self::load_with(url, Some(node), keep, fetch)
    }

    /// Whether `node` has a value a schema that was left out describes.
    pub fn lacks(&self, node: &Node) -> bool {
        self.deferred.iter().any(|(path, _)| has(node, path))
    }

    /// The other schemas it was loaded with.
    pub fn loaded(&self) -> Vec<String> {
        let main = without_fragment(&self.url);
        let mut urls: Vec<String> = self.documents.keys().filter(|u| *u != main).cloned().collect();
        urls.sort();
        urls
    }

    fn load_with(
        url: &str,
        node: Option<&Node>,
        keep: &[String],
        fetch: &mut dyn FnMut(&str) -> Option<Arc<Value>>,
    ) -> Option<Self> {
        let url = url.to_owned();
        let main = without_fragment(&url).to_owned();
        let mut documents = HashMap::from([(main.clone(), fetch(&main)?)]);
        let mut missing = HashSet::new();
        let mut deferred = Vec::new();
        if let Some(node) = node {
            let document = documents[&main].clone();
            let mut by_path = Vec::new();
            // Its references are relative to the name it gives itself.
            let id = document.get("$id").and_then(Value::as_str).filter(|id| !id.starts_with('#'));
            let base = id.map_or_else(|| main.clone(), |id| join(&main, id));
            references_by_path(&document, &base, &mut Vec::new(), &mut by_path);
            // The deepest path of each reference is the one that tells most.
            let mut deepest: HashMap<String, Vec<Vec<String>>> = HashMap::new();
            for (path, url) in by_path {
                let paths = deepest.entry(url).or_default();
                paths.retain(|p| !path.starts_with(p));
                paths.push(path);
            }
            let mut anywhere = HashMap::new();
            walk(&document, &main, &mut |map, base| {
                if let Some(reference) = map.get("$ref").and_then(Value::as_str) {
                    *anywhere.entry(without_fragment(&join(base, reference)).to_owned()).or_insert(0usize) += 1;
                }
            });
            for (url, paths) in deepest {
                // Used once per path: nothing outside the properties needs it.
                let only_there = anywhere.get(&url) == Some(&paths.len());
                if only_there && !keep.contains(&url) && !paths.iter().any(|p| has(node, p)) {
                    missing.insert(url.clone());
                    deferred.extend(paths.into_iter().map(|p| (p, url.clone())));
                }
            }
        }
        let mut queue = vec![main];
        while let Some(at) = queue.pop() {
            let document = documents[&at].clone();
            let mut inside = HashMap::new();
            collect_ids(&document, &at, &at, "", &mut inside);
            let mut wanted = BTreeSet::new();
            walk(&document, &at, &mut |map, base| {
                if let Some(reference) = map.get("$ref").and_then(Value::as_str).filter(|r| !r.starts_with('#')) {
                    let target = join(base, reference);
                    let file = without_fragment(&target);
                    if !is_dialect(file) && !inside.contains_key(file) && file != without_fragment(base) {
                        wanted.insert(file.to_owned());
                    }
                }
            });
            for file in wanted {
                if documents.contains_key(&file) || missing.contains(&file) {
                    continue;
                }
                let found = (documents.len() < MAX_DOCUMENTS).then(|| fetch(&file)).flatten();
                match found {
                    Some(document) => {
                        documents.insert(file.clone(), document);
                        queue.push(file);
                    }
                    None => {
                        missing.insert(file);
                    }
                }
            }
        }
        if !missing.is_empty() {
            for (url, document) in &mut documents {
                drop_references(Arc::make_mut(document), url, &missing);
            }
        }
        let mut ids = HashMap::new();
        for (at, document) in &documents {
            collect_ids(document, at, at, "", &mut ids);
        }
        let mut schema = Self { url, documents, ids, validator: None, deferred, name: OnceLock::new(), problem: None };
        match schema.build() {
            Ok(validator) => schema.validator = Some(validator),
            Err(e) => schema.problem = Some(e),
        }
        Some(schema)
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// The name it is known by, or its own title.
    pub fn title(&self) -> Option<&str> {
        if let Some(name) = self.name.get() {
            return Some(name);
        }
        self.root()?.value.get("title")?.as_str()
    }

    fn build(&self) -> Result<Validator, String> {
        let root = self.root().ok_or("the schema has no such part")?.value;
        jsonschema::options()
            .with_base_uri(without_fragment(&self.url))
            .with_retriever(Local(self.documents.clone()))
            .should_validate_formats(false)
            .with_pattern_options(PatternOptions::fancy_regex().size_limit(4 << 20).backtrack_limit(100_000))
            .build(root)
            .map_err(|e| e.to_string())
    }

    fn root(&self) -> Option<Sub<'_>> {
        self.resolve(without_fragment(&self.url), &self.url)
    }

    fn resolve(&self, base: &str, reference: &str) -> Option<Sub<'_>> {
        let target = join(base, reference);
        let (file, fragment) = target.split_once('#').unwrap_or((&target, ""));
        let (base, document, prefix) = match self.documents.get_key_value(file) {
            Some((base, document)) => (base.as_str(), document, ""),
            None => {
                let (id, (document, pointer)) = self.ids.get_key_value(file)?;
                (id.as_str(), self.documents.get(document)?, pointer.as_str())
            }
        };
        let value = if fragment.is_empty() || fragment.starts_with('/') {
            let fragment = decoded(fragment);
            document.pointer(&format!("{prefix}{fragment}"))?
        } else {
            let (document, pointer) = self.ids.get(target.as_str())?;
            self.documents.get(document)?.pointer(pointer)?
        };
        Some(Sub { value, base })
    }

    /// The problems of `node`.
    pub fn validate(&self, node: &Node, severity: Severity) -> Vec<Problem> {
        let Some(validator) = &self.validator else { return Vec::new() };
        let value = node.to_json();
        let mut out = Vec::new();
        for error in validator.iter_errors(&value).take(crate::json::MAX_PROBLEMS) {
            self.report(node, &error, severity, &mut out, 0);
        }
        out.sort_by_key(|p| p.span.start);
        out.dedup_by(|a, b| a.span == b.span && a.message == b.message);
        out
    }

    fn report(
        &self,
        root: &Node,
        error: &ValidationError<'_>,
        severity: Severity,
        out: &mut Vec<Problem>,
        depth: usize,
    ) {
        let path = steps(error);
        let Some(node) = root.at(&path) else { return };
        // The object itself is marked by the name it has, or by its first character.
        let whole = match root.entry_at(&path) {
            Some(entry) => entry.key_span.clone(),
            None => node.span.start..(node.span.start + 1).min(node.span.end),
        };
        let own = if node.is_scalar() { node.span.clone() } else { whole.clone() };
        let mut add = |span, message: String, code| {
            out.push(Problem { span, message, code, severity, deprecated: false });
        };
        match error.kind() {
            ValidationErrorKind::AdditionalProperties { unexpected }
            | ValidationErrorKind::UnevaluatedProperties { unexpected } => {
                for name in unexpected {
                    let span =
                        node.entries().iter().find(|e| e.key == *name).map_or(whole.clone(), |e| e.key_span.clone());
                    add(span, format!("Property {name} is not allowed."), "additional-property");
                }
            }
            ValidationErrorKind::Required { property } => {
                let name = property.as_str().unwrap_or_default();
                add(whole, format!("Missing property \"{name}\"."), "missing-property");
            }
            ValidationErrorKind::AnyOf { context } | ValidationErrorKind::OneOfNotValid { context }
                if depth < MAX_DEPTH =>
            {
                self.report_branches(root, &path, own, context, severity, out, depth);
            }
            // vscode-json-languageservice stays silent only without another problem; a match of two branches is
            // nearly always an imprecise schema.
            ValidationErrorKind::OneOfMultipleValid { .. } => {}
            kind => {
                let (message, code) = message(kind, error);
                add(own, message, code);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn report_branches(
        &self,
        root: &Node,
        path: &[Step],
        span: crate::Span,
        branches: &[Vec<ValidationError<'static>>],
        severity: Severity,
        out: &mut Vec<Problem>,
        depth: usize,
    ) {
        let here = |e: &ValidationError<'_>| steps(e) == path;
        let wrong_type = |b: &Vec<ValidationError<'_>>| {
            b.iter().any(|e| here(e) && matches!(e.kind(), ValidationErrorKind::Type { .. }))
        };
        let fitting: Vec<_> = branches.iter().filter(|b| !b.is_empty() && !wrong_type(b)).collect();
        if fitting.is_empty() {
            let mut types = BTreeSet::new();
            for error in branches.iter().flatten().filter(|e| here(e)) {
                if let ValidationErrorKind::Type { kind } = error.kind() {
                    types.extend(type_names(kind));
                }
            }
            if !types.is_empty() {
                let (message, code) = (type_message(&types.into_iter().collect::<Vec<_>>()), "type");
                out.push(Problem { span, message, code, severity, deprecated: false });
            }
            return;
        }
        // `soon` where a number or `${{ … }}` belongs: what the other alternatives take says more than the pattern.
        let only_pattern = |b: &&&Vec<ValidationError<'_>>| {
            b.iter().all(|e| here(e) && matches!(e.kind(), ValidationErrorKind::Pattern { .. }))
        };
        let scalar = root.at(path).is_some_and(Node::is_scalar);
        if scalar && fitting.iter().all(|b| only_pattern(&b)) {
            let mut types = BTreeSet::new();
            for error in branches.iter().flatten().filter(|e| here(e)) {
                if let ValidationErrorKind::Type { kind } = error.kind() {
                    types.extend(type_names(kind));
                }
            }
            if !types.is_empty() {
                let message = type_message(&types.into_iter().collect::<Vec<_>>());
                out.push(Problem { span, message, code: "type", severity, deprecated: false });
                return;
            }
        }
        // Alternatives of a scalar: the accepted values of all of them.
        let mut values = Vec::new();
        let listed = fitting.iter().all(|b| {
            b.iter().all(|e| match e.kind() {
                ValidationErrorKind::Enum { options } if here(e) => {
                    values.extend(options.as_array().into_iter().flatten().cloned());
                    true
                }
                ValidationErrorKind::Constant { expected_value } if here(e) => {
                    values.push((**expected_value).clone());
                    true
                }
                _ => false,
            })
        });
        if listed {
            let mut seen = HashSet::new();
            values.retain(|v| seen.insert(v.to_string()));
            let message = valid_values(&values);
            out.push(Problem { span, message, code: "enum", severity, deprecated: false });
            return;
        }
        // The branch the author most likely meant: the one whose marks (`type: "x"`) agree, then the one that got
        // furthest with the fewest problems.
        let marks = |b: &[ValidationError<'_>]| {
            b.iter()
                .filter(|e| matches!(e.kind(), ValidationErrorKind::Constant { .. } | ValidationErrorKind::Enum { .. }))
                .filter(|e| steps(e).len() <= path.len() + 1)
                .count()
        };
        let unknown = |b: &[ValidationError<'_>]| {
            b.iter()
                .map(|e| match e.kind() {
                    ValidationErrorKind::AdditionalProperties { unexpected } if here(e) => unexpected.len(),
                    ValidationErrorKind::Required { .. } if here(e) => 1,
                    _ => 0,
                })
                .sum::<usize>()
        };
        let best = fitting.iter().min_by_key(|b| (marks(b), unknown(b), b.len()));
        for error in best.into_iter().flat_map(|b| b.iter()) {
            self.report(root, error, severity, out, depth + 1);
        }
    }

    /// The subschemas that describe the value at `path` of `root`.
    pub fn at<'s>(&'s self, root: &Node, path: &[Step]) -> Vec<Sub<'s>> {
        let mut subs = Vec::new();
        let Some(start) = self.root() else { return subs };
        self.expand(start, Some(root), &mut subs, 0);
        let mut node = Some(root);
        for step in path {
            node = node.and_then(|n| n.at(std::slice::from_ref(step)));
            let mut next = Vec::new();
            for sub in subs {
                for child in self.child(sub, step) {
                    self.expand(child, node, &mut next, 0);
                }
            }
            subs = next;
        }
        subs
    }

    /// Adds `sub` and everything that applies along with it.
    fn expand<'s>(&'s self, sub: Sub<'s>, node: Option<&Node>, out: &mut Vec<Sub<'s>>, depth: usize) {
        if depth > MAX_DEPTH || out.len() >= MAX_SUBSCHEMAS || out.iter().any(|s| std::ptr::eq(s.value, sub.value)) {
            return;
        }
        out.push(sub);
        let Some(map) = sub.value.as_object() else { return };
        if let Some(target) = map.get("$ref").and_then(Value::as_str).and_then(|r| self.resolve(sub.base, r)) {
            self.expand(target, node, out, depth + 1);
        }
        let of = |value| Sub { value, base: sub.base };
        for part in map.get("allOf").and_then(Value::as_array).into_iter().flatten() {
            self.expand(of(part), node, out, depth + 1);
        }
        for choice in ["anyOf", "oneOf"] {
            let branches = map.get(choice).and_then(Value::as_array).into_iter().flatten();
            for branch in branches.filter(|b| self.fits(of(b), node, false, depth + 1)) {
                self.expand(of(branch), node, out, depth + 1);
            }
        }
        if let Some(condition) = map.get("if") {
            let part = if self.fits(of(condition), node, true, depth + 1) { "then" } else { "else" };
            if let Some(part) = map.get(part) {
                self.expand(of(part), node, out, depth + 1);
            }
        }
        for dependent in ["dependencies", "dependentSchemas"] {
            for (name, part) in map.get(dependent).and_then(Value::as_object).into_iter().flatten() {
                if part.is_object() && node.is_some_and(|n| n.get(name).is_some()) {
                    self.expand(of(part), node, out, depth + 1);
                }
            }
        }
    }

    /// Whether `node` can still become what `sub` describes: its type, and the properties that tell alternatives
    /// apart. `strict` also asks for the required ones (the condition of an `if`).
    fn fits(&self, sub: Sub<'_>, node: Option<&Node>, strict: bool, depth: usize) -> bool {
        let Some(node) = node.filter(|n| !matches!(n.data, Data::Missing | Data::Null)) else { return !strict };
        let Some(map) = sub.value.as_object() else { return sub.value != &Value::Bool(false) };
        if depth > MAX_DEPTH {
            return true;
        }
        let of = |value| Sub { value, base: sub.base };
        if let Some(target) = map.get("$ref").and_then(Value::as_str).and_then(|r| self.resolve(sub.base, r))
            && !self.fits(target, Some(node), strict, depth + 1)
        {
            return false;
        }
        let container = !node.is_scalar();
        if container || strict {
            let types = types(map);
            if !types.is_empty() && !types.iter().any(|t| is_type(node, t)) {
                return false;
            }
        }
        let accepted = |schema: &Value, node: &Node| {
            let value = node.to_json();
            schema.get("const").is_none_or(|c| *c == value)
                && schema.get("enum").and_then(Value::as_array).is_none_or(|list| list.contains(&value))
        };
        if strict && node.is_scalar() && !accepted(sub.value, node) {
            return false;
        }
        for (name, schema) in map.get("properties").and_then(Value::as_object).into_iter().flatten() {
            if let Some(child) = node.get(name).filter(|c| c.is_scalar() && !matches!(c.data, Data::Null))
                && !(accepted(schema, child) && (!strict || self.fits(of(schema), Some(child), strict, depth + 1)))
            {
                return false;
            }
        }
        if strict {
            let required = map.get("required").and_then(Value::as_array).into_iter().flatten();
            if required.filter_map(Value::as_str).any(|name| node.get(name).is_none()) {
                return false;
            }
            if map.get("not").is_some_and(|n| self.fits(of(n), Some(node), true, depth + 1)) {
                return false;
            }
        }
        let list = |name: &str| map.get(name).and_then(Value::as_array);
        list("allOf").is_none_or(|l| l.iter().all(|s| self.fits(of(s), Some(node), strict, depth + 1)))
            && ["anyOf", "oneOf"]
                .iter()
                .all(|k| list(k).is_none_or(|l| l.iter().any(|s| self.fits(of(s), Some(node), strict, depth + 1))))
    }

    fn child<'s>(&'s self, sub: Sub<'s>, step: &Step) -> Vec<Sub<'s>> {
        let Some(map) = sub.value.as_object() else { return Vec::new() };
        let mut found: Vec<&'s Value> = Vec::new();
        match step {
            Step::Key(key) => {
                found.extend(map.get("properties").and_then(|p| p.get(key)));
                for (pattern, schema) in map.get("patternProperties").and_then(Value::as_object).into_iter().flatten() {
                    if matches_pattern(pattern, key) {
                        found.push(schema);
                    }
                }
                if found.is_empty() {
                    found.extend(map.get("additionalProperties").filter(|v| v.is_object()));
                }
            }
            Step::Index(i) => {
                let items = map.get("items");
                let listed = map.get("prefixItems").or(items).and_then(Value::as_array);
                match listed.and_then(|l| l.get(*i)) {
                    Some(item) => found.push(item),
                    None => {
                        found.extend(items.or_else(|| map.get("additionalItems")).filter(|v| v.is_object()));
                        if found.is_empty() {
                            found.extend(map.get("additionalItems").filter(|v| v.is_object()));
                        }
                    }
                }
            }
        }
        found.into_iter().map(|value| Sub { value, base: sub.base }).collect()
    }

    /// The properties the object at `path` can have, required ones first.
    pub fn properties(&self, root: &Node, path: &[Step]) -> Vec<Property> {
        let mut found: BTreeMap<String, Property> = BTreeMap::new();
        let mut order = 0;
        let node = root.at(path);
        for sub in self.at(root, path) {
            let Some(map) = sub.value.as_object() else { continue };
            let required: HashSet<&str> =
                map.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
            for (name, schema) in map.get("properties").and_then(Value::as_object).into_iter().flatten() {
                // `"name": false` forbids it.
                if schema == &Value::Bool(false) || schema.get("doNotSuggest").is_some_and(|v| v == true) {
                    continue;
                }
                let mut parts = Vec::new();
                self.expand(Sub { value: schema, base: sub.base }, None, &mut parts, 0);
                let about = About::of(&parts);
                let property = found.entry(name.clone()).or_insert_with(|| {
                    order += 1;
                    Property { name: name.clone(), about: about.clone(), required: false, order }
                });
                property.required |= required.contains(name.as_str());
                if property.about.documentation.is_none() {
                    property.about = about;
                }
            }
            for name in
                map.get("propertyNames").and_then(|p| p.get("enum")).and_then(Value::as_array).into_iter().flatten()
            {
                if let Some(name) = name.as_str() {
                    found.entry(name.to_owned()).or_insert_with(|| {
                        order += 1;
                        Property { name: name.to_owned(), about: About::default(), required: false, order }
                    });
                }
            }
        }
        let has = |name: &str| node.is_some_and(|n| n.get(name).is_some());
        let mut out: Vec<Property> = found.into_values().filter(|p| !has(&p.name)).collect();
        out.sort_by_key(|p| (p.about.deprecated, !p.required, p.order));
        out
    }

    /// What is known about the value at `path`: its types, accepted values and documentation.
    pub fn about(&self, root: &Node, path: &[Step]) -> About {
        About::of(&self.at(root, path))
    }
}

/// `%22` and the like in the fragment of a URL.
fn decoded(fragment: &str) -> String {
    if !fragment.contains('%') {
        return fragment.to_owned();
    }
    let mut bytes = Vec::new();
    let mut rest = fragment.as_bytes();
    while let Some((&b, tail)) = rest.split_first() {
        let code = tail.get(..2).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match code.filter(|_| b == b'%') {
            Some(code) => {
                bytes.push(code);
                rest = &tail[2..];
            }
            None => {
                bytes.push(b);
                rest = tail;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn matches_pattern(pattern: &str, key: &str) -> bool {
    if matches!(pattern, "" | ".*" | "^.*$" | ".+" | "^.+$") {
        return true;
    }
    fancy_regex::Regex::new(pattern).is_ok_and(|r| r.is_match(key).unwrap_or(false))
}

fn steps(error: &ValidationError<'_>) -> Vec<Step> {
    let step = |s: LocationSegment<'_>| match s {
        LocationSegment::Property(key) => Step::Key(key.into_owned()),
        LocationSegment::Index(i) => Step::Index(i),
    };
    error.instance_path().iter().map(step).collect()
}

fn types(map: &serde_json::Map<String, Value>) -> Vec<&str> {
    match map.get("type") {
        Some(Value::String(t)) => vec![t],
        Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

fn is_type(node: &Node, name: &str) -> bool {
    match &node.data {
        Data::Missing => true,
        Data::Null => name == "null",
        Data::Bool(_) => name == "boolean",
        Data::Number(n) => name == "number" || name == "integer" && n.as_f64().is_some_and(|f| f.fract() == 0.0),
        Data::String(_) => name == "string",
        Data::Array(_) => name == "array",
        Data::Object(_) => name == "object",
    }
}

fn type_names(kind: &TypeKind) -> Vec<String> {
    match kind {
        TypeKind::Single(t) => vec![t.to_string()],
        TypeKind::Multiple(set) => set.iter().map(|t| t.to_string()).collect(),
    }
}

fn type_message(types: &[String]) -> String {
    match types {
        [one] => format!("Incorrect type. Expected \"{one}\"."),
        many => format!("Incorrect type. Expected one of {}.", many.join(", ")),
    }
}

fn valid_values(values: &[Value]) -> String {
    let mut shown: Vec<String> = values.iter().take(MAX_LISTED).map(Value::to_string).collect();
    if values.len() > MAX_LISTED {
        shown.push("…".into());
    }
    match values {
        [one] => format!("Value must be {one}."),
        _ => format!("Value is not accepted. Valid values: {}.", shown.join(", ")),
    }
}

/// In the words of the JSON server, which Show Context Actions reads for its fixes.
fn message(kind: &ValidationErrorKind, error: &ValidationError<'_>) -> (String, &'static str) {
    use ValidationErrorKind as K;
    match kind {
        K::Type { kind } => (type_message(&type_names(kind)), "type"),
        K::Enum { options } => (valid_values(options.as_array().map_or(&[], Vec::as_slice)), "enum"),
        K::Constant { expected_value } => (format!("Value must be {expected_value}."), "const"),
        K::Pattern { pattern } => (format!("String does not match the pattern of \"{pattern}\"."), "pattern"),
        K::MinLength { limit } => (format!("String is shorter than the minimum length of {limit}."), "min-length"),
        K::MaxLength { limit } => (format!("String is longer than the maximum length of {limit}."), "max-length"),
        K::MinItems { limit } => (format!("Array has too few items. Expected {limit} or more."), "min-items"),
        K::MaxItems { limit } => (format!("Array has too many items. Expected {limit} or fewer."), "max-items"),
        K::Minimum { limit } => (format!("Value is below the minimum of {limit}."), "minimum"),
        K::Maximum { limit } => (format!("Value is above the maximum of {limit}."), "maximum"),
        K::ExclusiveMinimum { limit } => (format!("Value is below the exclusive minimum of {limit}."), "minimum"),
        K::ExclusiveMaximum { limit } => (format!("Value is above the exclusive maximum of {limit}."), "maximum"),
        K::MinProperties { limit } => {
            (format!("Object has fewer properties than the required number of {limit}."), "min-properties")
        }
        K::MaxProperties { limit } => (format!("Object has more properties than limit of {limit}."), "max-properties"),
        K::UniqueItems => ("Array has duplicate items.".into(), "unique-items"),
        K::Contains => ("Array does not contain required item.".into(), "contains"),
        K::Not { .. } => ("Matches a schema that is not allowed.".into(), "not"),
        K::FalseSchema => ("Value is not allowed here.".into(), "not-allowed"),
        K::PropertyNames { error } => (format!("Property name is not allowed: {error}."), "property-names"),
        _ => (error.to_string(), "schema"),
    }
}

/// A property a schema allows.
#[derive(Clone, Debug)]
pub struct Property {
    pub name: String,
    pub about: About,
    pub required: bool,
    order: usize,
}

#[derive(Clone, Debug, Default)]
pub struct About {
    pub title: Option<String>,
    /// Markdown.
    pub documentation: Option<String>,
    pub types: Vec<String>,
    /// Accepted values with what the schema says about each.
    pub values: Vec<(Value, Option<String>)>,
    pub default: Option<Value>,
    pub examples: Vec<Value>,
    pub deprecated: bool,
}

impl About {
    fn of(subs: &[Sub<'_>]) -> Self {
        let mut about = Self::default();
        for map in subs.iter().filter_map(|s| s.value.as_object()) {
            let text = |key: &str| map.get(key).and_then(Value::as_str).filter(|t| !t.trim().is_empty());
            if about.title.is_none() {
                about.title = text("title").map(str::to_owned);
            }
            if about.documentation.is_none() {
                about.documentation = text("markdownDescription").or_else(|| text("description")).map(str::to_owned);
            }
            for name in types(map) {
                if !about.types.iter().any(|t| t == name) {
                    about.types.push(name.to_owned());
                }
            }
            let notes =
                map.get("markdownEnumDescriptions").or_else(|| map.get("enumDescriptions")).and_then(Value::as_array);
            let listed = map.get("enum").and_then(Value::as_array).into_iter().flatten();
            for (i, value) in listed.chain(map.get("const")).enumerate() {
                if !about.values.iter().any(|(v, _)| v == value) {
                    let note = notes.and_then(|n| n.get(i)).and_then(Value::as_str).map(str::to_owned);
                    // A constant is documented by the schema around it.
                    let note = note.or_else(|| map.get("const").and(text("description")).map(str::to_owned));
                    about.values.push((value.clone(), note));
                }
            }
            if about.default.is_none() {
                about.default = map.get("default").cloned();
            }
            for example in map.get("examples").and_then(Value::as_array).into_iter().flatten() {
                if about.examples.len() < 50 && !about.examples.contains(example) {
                    about.examples.push(example.clone());
                }
            }
            about.deprecated |=
                map.get("deprecated").is_some_and(|d| d == true) || text("deprecationMessage").is_some();
        }
        about
    }

    /// The type when there is only one, or what the values are.
    pub fn single_type(&self) -> Option<&str> {
        match self.types.as_slice() {
            [one] => Some(one),
            _ => None,
        }
    }

    /// Shown beside the name in the list.
    pub fn summary(&self) -> Option<String> {
        if !self.types.is_empty() {
            return Some(self.types.join(" | "));
        }
        (!self.values.is_empty()).then(|| "enum".to_owned())
    }
}
