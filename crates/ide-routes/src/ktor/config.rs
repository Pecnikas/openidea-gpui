//! The keys of `application.conf` that Kotlin code reads through Ktor's `ApplicationConfig` and Typesafe Config, and
//! the functions that `ktor.application.modules` names.

use super::super::RouteSource;
use super::super::matching::has_hole;
use super::client::{Declared, Reader};
use super::plugins::{MAKERS, PLUGINS, configuration_path};
use super::source::{Call, Found, Function, Index, KotlinFile, Place, children, read};
use super::{is_kotlin, on_deep_stack};
use ide_core::{Pos, Range};
use ide_language::conf::hocon::parse_path;
use std::path::{Path, PathBuf};
use tree_sitter::Node;

const KTOR_CONFIG: &[&str] = &["io.ktor.server.config"];
/// How far a configuration is followed through variables and functions.
const MAX_DEPTH: usize = 8;

/// Whether a file may read a configuration.
pub fn reads_config(text: &str) -> bool {
    ["io.ktor.", "com.typesafe.config"].iter().any(|w| text.contains(w))
}

/// A key that code reads.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyUse {
    pub path: PathBuf,
    /// The argument with the key.
    pub range: Range,
    pub key: Vec<String>,
}

/// Where a configuration starts.
#[derive(Clone, Debug, PartialEq)]
enum Base {
    /// The object under these keys of the application's configuration; no keys for all of it.
    Under(Vec<String>),
    /// Only known at run time: a parameter.
    Unknown,
}

fn is_getter(name: &str) -> bool {
    matches!(
        name,
        "property" | "propertyOrNull" | "config" | "configList" | "tryGetString" | "tryGetStringList" | "hasPath"
    ) || matches!(name, "hasPathOrNull" | "getIsNull" | "getAnyRef" | "getAnyRefList" | "getValue" | "getEnum")
        || name.strip_prefix("get").is_some_and(|ty| {
            let ty = ty.strip_suffix("List").unwrap_or(ty);
            matches!(
                ty,
                "" | "String"
                    | "Int"
                    | "Long"
                    | "Double"
                    | "Number"
                    | "Boolean"
                    | "Config"
                    | "Object"
                    | "Bytes"
                    | "MemorySize"
                    | "Duration"
                    | "Period"
                    | "Temporal"
                    | "Milliseconds"
                    | "Nanoseconds"
            ) && name != "get"
        })
}

fn is_config_type(ty: Option<&str>) -> bool {
    matches!(ty, Some("ApplicationConfig" | "HoconApplicationConfig" | "MergedApplicationConfig" | "Config"))
}

/// `application`, `application.conf` and its variants: the layers of one configuration.
fn is_application(resource: &str) -> bool {
    let name = resource.trim_start_matches('/');
    let stem = name.strip_suffix(".conf").unwrap_or(name);
    !name.contains('/') && stem.strip_prefix("application").is_some_and(|r| r.is_empty() || r.starts_with(['.', '-']))
}

struct Config<'a> {
    reader: Reader<'a>,
}

impl<'a> Config<'a> {
    fn known(&self, place: &Place<'a>, node: Node<'a>) -> Option<String> {
        Some(self.reader.text(place, node)).filter(|t| !has_hole(t))
    }

    /// The key that a call reads and the argument that names it.
    fn read(&self, file: usize, node: Node<'a>) -> Option<(Vec<String>, Node<'a>)> {
        let source = &self.reader.index.files[file];
        let call = source.call(node)?;
        let name = source.text(call.name?);
        // `createApplicationPlugin("Timer", "http.timer", ::TimerConfig)`
        if source.imported(name, PLUGINS).is_some_and(|name| MAKERS.contains(&name)) {
            let given = configuration_path(&call)?;
            let place = Place { file, owner: source.owner(node) };
            return Some((parse_path(&self.known(&place, given)?)?, given));
        }
        let given = call.args.first()?.value;
        if !is_getter(name) || given.kind() == "lambda_literal" {
            return None;
        }
        let place = Place { file, owner: source.owner(node) };
        let base = match call.receiver {
            Some(receiver) => self.base(&place, receiver, 0),
            None => self.implicit(&place, node, 0),
        };
        let base = base.or_else(|| self.of_application(&place, &call, name))?;
        let own = parse_path(&self.known(&place, given)?)?;
        match base {
            Base::Under(above) => Some((above.into_iter().chain(own).collect(), given)),
            // A single name could be of any object; a path from the root is hardly found by chance.
            Base::Unknown => (own.len() > 1).then_some((own, given)),
        }
    }

    /// `property<Database>("database")`, an extension of `Application`.
    fn of_application(&self, place: &Place<'a>, call: &Call<'a>, name: &'a str) -> Option<Base> {
        let file = self.reader.file(place);
        let on = call.receiver.map_or("this", |r| file.text(r));
        let on = on.rsplit('.').next().unwrap_or(on);
        (matches!(name, "property" | "propertyOrNull")
            && (on == "application" || on == "this" || on.starts_with("this@"))
            && file.imported(name, KTOR_CONFIG).is_some())
        .then(|| Base::Under(Vec::new()))
    }

    /// The configuration that an expression is; none when it is something else.
    fn base(&self, place: &Place<'a>, node: Node<'a>, depth: usize) -> Option<Base> {
        if depth > MAX_DEPTH {
            return None;
        }
        let file = self.reader.file(place);
        match node.kind() {
            "parenthesized_expression" => self.base(place, *children(node).first()?, depth + 1),
            "this_expression" => self.implicit(place, node, depth),
            "call_expression" => self.made(place, &file.call(node)?, depth),
            "identifier" => {
                let name = file.text(node);
                match self.reader.declared(place, node, name) {
                    Some(Declared::Variable(ty, value)) => value
                        .and_then(|value| self.base(place, value, depth + 1))
                        .or_else(|| is_config_type(ty).then_some(Base::Unknown)),
                    Some(Declared::Lambda(lambda)) => {
                        let (_, call) = self.reader.taking(place, lambda)?;
                        let scope = matches!(call.name.map(|n| file.text(n)), Some("let" | "also"));
                        self.base(place, call.receiver.filter(|_| scope)?, depth + 1)
                    }
                    None => self.property(place, name, depth),
                }
            }
            "navigation_expression" => {
                let name = file.text(node);
                let parts: Vec<&str> = name.split('.').map(|p| p.trim().trim_end_matches('?')).collect();
                if let [.., "environment", "config"] = parts[..] {
                    return Some(Base::Under(Vec::new()));
                }
                self.property(place, name.strip_prefix("this.").unwrap_or(name), depth)
            }
            _ => None,
        }
    }

    fn property(&self, place: &Place<'a>, name: &str, depth: usize) -> Option<Base> {
        let property = self.reader.index.property(place, name)?;
        let made = property.value.and_then(|value| self.base(&property.place, value, depth + 1));
        made.or_else(|| is_config_type(property.ty).then_some(Base::Unknown))
    }

    fn made(&self, place: &Place<'a>, call: &Call<'a>, depth: usize) -> Option<Base> {
        let file = self.reader.file(place);
        let name = file.text(call.name?);
        let first = call.args.first().map(|a| a.value);
        if let Some(receiver) = call.receiver {
            if file.text(receiver).rsplit('.').next() == Some("ConfigFactory") {
                return match name {
                    "load" | "parseResources" | "parseResourcesAnySyntax" | "defaultApplication" => {
                        self.loaded(place, call, depth)
                    }
                    _ => None,
                };
            }
            let on = self.base(place, receiver, depth + 1)?;
            return match name {
                "config" | "getConfig" => {
                    let own = first.and_then(|node| parse_path(&self.known(place, node)?));
                    Some(match (on, own) {
                        (Base::Under(above), Some(own)) => Base::Under(above.into_iter().chain(own).collect()),
                        _ => Base::Unknown,
                    })
                }
                "resolve" | "resolveWith" | "withFallback" | "apply" | "also" => Some(on),
                _ => None,
            };
        }
        match name {
            "ApplicationConfig" if file.imported(name, KTOR_CONFIG).is_some() => match first {
                Some(node) if file.text(node) != "null" => {
                    is_application(&self.known(place, node)?).then(|| Base::Under(Vec::new()))
                }
                _ => Some(Base::Under(Vec::new())),
            },
            "HoconApplicationConfig" => self.base(place, first?, depth + 1),
            _ => {
                let fits = |f: &Function| f.receiver.is_none();
                let Found::One(id) = self.reader.index.function(place, name, None, false, &fits) else { return None };
                let function = &self.reader.index.functions[id];
                let body = function.body.filter(|b| b.kind() != "block")?;
                self.base(&function.place, body, depth + 1)
            }
        }
    }

    /// `ConfigFactory.load()`, and with the name of a resource or a configuration to resolve.
    fn loaded(&self, place: &Place<'a>, call: &Call<'a>, depth: usize) -> Option<Base> {
        for arg in &call.args {
            if arg.value.kind().ends_with("string_literal") {
                return is_application(&self.known(place, arg.value)?).then(|| Base::Under(Vec::new()));
            }
            if let Some(base) = self.base(place, arg.value, depth + 1) {
                return Some(base);
            }
        }
        // The name of a resource that isn't written here, or a class loader.
        let loader = |text: &str| text.to_lowercase().contains("classloader");
        let text = |node| self.reader.file(place).text(node);
        call.args.iter().all(|a| loader(text(a.value))).then(|| Base::Under(Vec::new()))
    }

    /// The configuration that `this` is around a node: in `with(config) { … }` and `fun ApplicationConfig.url()`.
    fn implicit(&self, place: &Place<'a>, node: Node<'a>, depth: usize) -> Option<Base> {
        let file = self.reader.file(place);
        let mut at = node.parent();
        while let Some(node) = at {
            match node.kind() {
                "lambda_literal" => {
                    let (outer, call) = self.reader.taking(place, node)?;
                    let name = call.name.map(|n| file.text(n)).unwrap_or_default();
                    match (name, call.receiver, call.args.first()) {
                        ("with", None, Some(subject)) => return self.base(place, subject.value, depth + 1),
                        ("run" | "apply", Some(subject), _) => return self.base(place, subject, depth + 1),
                        _ => {}
                    }
                    at = Some(outer);
                }
                "function_declaration" => {
                    let name = node.child_by_field_name("name")?;
                    let before = file.text.get(node.start_byte()..name.start_byte())?.trim_end();
                    let ty = before.strip_suffix('.')?.rsplit(|c: char| !c.is_alphanumeric()).next();
                    return is_config_type(ty).then_some(Base::Unknown);
                }
                _ => {}
            }
            at = at.and_then(|n| n.parent());
        }
        None
    }
}

pub(super) fn range(file: &KotlinFile, node: Node) -> Range {
    let at = |byte| {
        let (line, col) = file.position(byte);
        Pos::new(line, col)
    };
    Range::new(at(node.start_byte()), at(node.end_byte()))
}

/// The string literal at an offset, unless the offset is on a `$name` or in a `${…}` of it.
pub(super) fn literal_at<'t>(file: &'t KotlinFile, offset: usize) -> Option<Node<'t>> {
    let before = file.text.get(..offset)?.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_');
    if before.ends_with('$') && !before.ends_with("\\$") {
        return None;
    }
    let mut at = file.root().descendant_for_byte_range(offset, offset)?;
    loop {
        match at.kind() {
            "string_literal" | "multiline_string_literal" => {
                return (at.start_byte() < offset && offset < at.end_byte()).then_some(at);
            }
            "interpolation" => return None,
            _ => at = at.parent()?,
        }
    }
}

/// The key named by the string at `offset` of the file `path`, one of `sources`.
pub fn key_at(sources: &[RouteSource], path: &Path, offset: usize) -> Option<Vec<String>> {
    on_deep_stack(|| {
        let files = read(sources.iter().filter(is_kotlin));
        let file = files.iter().position(|f| f.path == path)?;
        let literal = literal_at(&files[file], offset)?;
        let index = Index::new(&files);
        let config = Config { reader: Reader { index: &index } };
        let mut at = literal.parent()?;
        while at.kind() != "call_expression" {
            at = at.parent()?;
        }
        config.read(file, at).filter(|(_, given)| *given == literal).map(|(key, _)| key)
    })
}

/// Every place in `sources` that reads `key`.
pub fn uses(sources: &[RouteSource], key: &[String]) -> Vec<KeyUse> {
    let found = on_deep_stack(|| {
        let files = read(sources.iter().filter(is_kotlin));
        let index = Index::new(&files);
        let config = Config { reader: Reader { index: &index } };
        let mut out = Vec::new();
        for (i, file) in files.iter().enumerate().filter(|(_, f)| reads_config(f.text)) {
            let mut nodes = vec![file.root()];
            while let Some(node) = nodes.pop() {
                if let Some((read, given)) = config.read(i, node).filter(|(read, _)| read == key) {
                    out.push(KeyUse { path: file.path.to_path_buf(), range: range(file, given), key: read });
                }
                nodes.extend(children(node).into_iter().rev());
            }
        }
        Some(out)
    });
    found.unwrap_or_default()
}

/// The function of `ktor.application.modules = [ com.example.ApplicationKt.module ]`, its file and the place of its
/// name; none when several may be meant. `module` is the folder of the module the configuration is in.
pub fn module_function(sources: &[RouteSource], reference: &str, module: &str) -> Option<(PathBuf, Range)> {
    let (class, method) = reference.rsplit_once('.')?;
    let class = class.replace('$', ".");
    let class = class.strip_suffix(".Companion").unwrap_or(&class);
    on_deep_stack(|| {
        let files = read(sources.iter().filter(is_kotlin));
        let index = Index::new(&files);
        let mut found: Vec<(usize, Node)> = Vec::new();
        for function in &index.functions {
            let application = Some("Application");
            if function.receiver != application && !function.params.iter().any(|p| p.ty == application) {
                continue;
            }
            let file = &files[function.place.file];
            let node = function.body.and_then(|b| b.parent()).and_then(|b| b.parent());
            let Some(node) = node.filter(|n| n.kind() == "function_declaration") else { continue };
            let Some(name) = node.child_by_field_name("name") else { continue };
            let own = file.text.get(node.start_byte()..name.start_byte()).and_then(jvm_name).unwrap_or(function.name);
            if own == method && class_of(file, &function.place.owner) == class {
                found.push((function.place.file, name));
            }
        }
        if found.len() > 1 {
            found.retain(|(file, _)| files[*file].module == module && !files[*file].tests);
        }
        match found[..] {
            [(file, name)] => Some((files[file].path.to_path_buf(), range(&files[file], name))),
            _ => None,
        }
    })
}

/// `Main` of `@JvmName("Main")` and `@file:JvmName("Main")`.
fn jvm_name(text: &str) -> Option<&str> {
    let (_, rest) = text.split_once("JvmName(")?;
    let rest = rest.trim_start().strip_prefix('"')?;
    rest.split('"').next()
}

/// The full name of the class that holds a declaration on the JVM.
fn class_of(file: &KotlinFile, owner: &[&str]) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.extend((!file.package.is_empty()).then(|| file.package.to_owned()));
    if owner.is_empty() {
        let annotated = children(file.root()).into_iter().filter(|n| n.kind() == "file_annotation");
        let named = annotated.filter_map(|n| jvm_name(file.text.get(n.byte_range())?)).next();
        parts.push(named.map_or_else(|| facade(file.path), str::to_owned));
    } else {
        parts.extend(owner.iter().map(|o| (*o).to_owned()));
    }
    parts.join(".")
}

/// `Order_routesKt` for `order-routes.kt`.
fn facade(path: &Path) -> String {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let mut chars = stem.chars().map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' });
    let first = match chars.next() {
        Some(c) if c.is_numeric() => format!("_{c}"),
        first => first.into_iter().flat_map(char::to_uppercase).collect(),
    };
    format!("{first}{}Kt", chars.collect::<String>())
}

#[cfg(test)]
mod tests;
