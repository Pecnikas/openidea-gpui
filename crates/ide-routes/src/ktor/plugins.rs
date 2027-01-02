//! From where Ktor code names a plugin or an authentication provider to what configures it: `install(Timer)` to the
//! class of its settings and their keys, `authenticate("admin")` to `basic("admin") { … }`, and back.

use super::super::RouteSource;
use super::super::matching::has_hole;
use super::client::Reader;
use super::config::{literal_at, range};
use super::source::{Call, Index, KotlinFile, Place, children, read};
use super::{is_kotlin, on_deep_stack};
use ide_core::Range;
use std::path::{Path, PathBuf};
use tree_sitter::Node;

const AUTH: &[&str] = &["io.ktor.server.auth", "io.ktor.auth"];
pub(super) const PLUGINS: &[&str] = &["io.ktor.server.application", "io.ktor.application"];
/// Functions that make a plugin: its name, the key of its settings, the function that makes them.
pub(super) const MAKERS: &[&str] = &["createApplicationPlugin", "createRouteScopedPlugin"];
/// The receivers of functions that declare providers.
const AUTH_CONFIGS: &[&str] = &["AuthenticationConfig", "Authentication.Configuration"];

/// The settings of the plugin at a place.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    /// Declarations in code.
    pub places: Vec<(PathBuf, Range)>,
    /// The key in the application's configuration that they are read from, and the file that names it.
    pub key: Option<(PathBuf, Vec<String>)>,
}

/// What configures the plugin or the provider that the code around `offset` of the file `path` names; on a provider,
/// the routes that ask for it.
pub fn settings(sources: &[RouteSource], path: &Path, offset: usize) -> Settings {
    let found = on_deep_stack(|| {
        let files = read(sources.iter().filter(is_kotlin));
        let own = files.iter().position(|f| f.path == path)?;
        let index = Index::new(&files);
        let plugins = Plugins { reader: Reader { index: &index } };
        let mut at = Some(files[own].root().descendant_for_byte_range(offset, offset)?);
        while let Some(node) = at {
            // The block of a call is not about the call.
            if node.kind() == "lambda_literal" {
                return None;
            }
            if let Some(call) = files[own].call(node) {
                let found = plugins.of_call(own, node, &call);
                if found.is_some() {
                    return found;
                }
            }
            at = node.parent();
        }
        None
    });
    found.unwrap_or_default()
}

/// The providers that the string at `offset` of the file `path` names, when `authenticate` takes it.
pub fn providers_at(sources: &[RouteSource], path: &Path, offset: usize) -> Vec<(PathBuf, Range)> {
    let found = on_deep_stack(|| {
        let files = read(sources.iter().filter(is_kotlin));
        let own = files.iter().position(|f| f.path == path)?;
        let file = &files[own];
        let literal = literal_at(file, offset)?;
        let mut node = literal.parent()?;
        while matches!(node.kind(), "value_argument" | "value_arguments") {
            node = node.parent()?;
        }
        let call = file.call(node).filter(|c| is_authenticate(file, c))?;
        call.args.iter().find(|a| a.value == literal)?;
        let index = Index::new(&files);
        let plugins = Plugins { reader: Reader { index: &index } };
        let place = Place { file: own, owner: file.owner(node) };
        let name = plugins.known(&place, literal)?;
        Some(plugins.named(own, &[name], Side::Providers))
    });
    found.unwrap_or_default()
}

fn is_authenticate<'a>(file: &KotlinFile<'a>, call: &Call<'a>) -> bool {
    call.name.is_some_and(|n| file.text(n) == "authenticate") && file.imported("authenticate", AUTH).is_some()
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Providers,
    Routes,
}

struct Plugins<'a> {
    reader: Reader<'a>,
}

impl<'a> Plugins<'a> {
    fn known(&self, place: &Place<'a>, node: Node<'a>) -> Option<String> {
        let string = node.kind() != "lambda_literal" && node.kind() != "callable_reference";
        string.then(|| self.reader.text(place, node)).filter(|t| !has_hole(t))
    }

    fn of_call(&self, file: usize, node: Node<'a>, call: &Call<'a>) -> Option<Settings> {
        let source = &self.reader.index.files[file];
        let place = Place { file, owner: source.owner(node) };
        let name = source.text(call.name?);
        if name == "install" && source.imported(name, PLUGINS).is_some() {
            return self.plugin(&place, source.text(call.args.first()?.value));
        }
        let places = if is_authenticate(source, call) {
            let names: Vec<String> = call.args.iter().filter_map(|a| self.known(&place, a.value)).collect();
            self.named(file, &names, Side::Providers)
        } else {
            let name = self.provider(&place, node, call)?;
            self.named(file, &[name.0], Side::Routes)
        };
        Some(Settings { places, key: None })
    }

    /// The name of the provider that a call in `install(Authentication) { … }` declares, and the argument with it.
    fn provider(&self, place: &Place<'a>, node: Node<'a>, call: &Call<'a>) -> Option<(String, Node<'a>)> {
        call.receiver.is_none().then_some(())?;
        let named =
            call.args.iter().find(|a| a.name == Some("name")).or(call.args.first().filter(|a| a.name.is_none()))?;
        self.configures(place, node).then_some(())?;
        Some((self.known(place, named.value)?, named.value))
    }

    /// Whether the statement `node` is one of those that configure the authentication.
    fn configures(&self, place: &Place<'a>, node: Node<'a>) -> bool {
        let file = self.reader.file(place);
        let mut at = node.parent();
        while let Some(node) = at {
            match node.kind() {
                "lambda_literal" => {
                    let Some((outer, call)) = self.reader.taking(place, node) else { return false };
                    match call.name.map(|n| file.text(n)).unwrap_or_default() {
                        "install" => {
                            let plugin = call.args.first().map(|a| file.text(a.value)).unwrap_or_default();
                            return plugin == "Authentication" && file.imported(plugin, AUTH).is_some();
                        }
                        name @ "authentication" => return file.imported(name, AUTH).is_some(),
                        "apply" | "also" | "run" | "let" | "with" | "forEach" => at = outer.parent(),
                        _ => return false,
                    }
                    continue;
                }
                // `fun AuthenticationConfig.staff() { basic("staff") { … } }`
                "function_declaration" => {
                    let Some(name) = node.child_by_field_name("name") else { return false };
                    let before = file.text.get(node.start_byte()..name.start_byte()).unwrap_or_default().trim_end();
                    let receiver = before.strip_suffix('.').unwrap_or_default();
                    return AUTH_CONFIGS.iter().any(|c| receiver.ends_with(c));
                }
                // The value of an argument declares nothing.
                "value_arguments" => return false,
                _ => at = node.parent(),
            }
        }
        false
    }

    /// Where a provider of one of `names` is declared, or asked for. Code of tests counts for tests alone, and another
    /// module only when this one has none.
    fn named(&self, from: usize, names: &[String], side: Side) -> Vec<(PathBuf, Range)> {
        let files = self.reader.index.files;
        let mut found: Vec<(usize, Node<'a>)> = Vec::new();
        for (i, file) in files.iter().enumerate() {
            if file.tests && !files[from].tests || !file.text.contains(".auth.") {
                continue;
            }
            let mut nodes = vec![file.root()];
            while let Some(node) = nodes.pop() {
                if let Some(call) = file.call(node) {
                    let place = Place { file: i, owner: file.owner(node) };
                    let args: Vec<(String, Node<'a>)> = match side {
                        Side::Providers => self.provider(&place, node, &call).into_iter().collect(),
                        Side::Routes if is_authenticate(file, &call) => {
                            call.args.iter().filter_map(|a| Some((self.known(&place, a.value)?, a.value))).collect()
                        }
                        Side::Routes => Vec::new(),
                    };
                    found.extend(args.into_iter().filter(|(n, _)| names.contains(n)).map(|(_, arg)| (i, arg)));
                }
                nodes.extend(children(node).into_iter().rev());
            }
        }
        if found.iter().any(|(i, _)| files[*i].module == files[from].module) {
            found.retain(|(i, _)| files[*i].module == files[from].module);
        }
        // `f(x) { … }` is a call in a call of the same arguments.
        found.dedup();
        found.into_iter().map(|(i, node)| (files[i].path.to_path_buf(), range(&files[i], node))).collect()
    }

    /// The settings of a plugin of the project; none for one of a library.
    fn plugin(&self, place: &Place<'a>, name: &'a str) -> Option<Settings> {
        let index = self.reader.index;
        let Some(property) = index.property(place, name) else {
            // `class Timer { companion object Plugin : BaseApplicationPlugin<Application, Configuration, Timer> }`
            let (file, class) = self.class(place.file, name, None)?;
            let source = &index.files[file];
            let (_, rest) = ["ApplicationPlugin<", "RouteScopedPlugin<", "ApplicationFeature<"]
                .iter()
                .find_map(|base| source.text.get(class.byte_range())?.split_once(base))?;
            let made = rest.split([',', '>']).nth(1)?.trim().rsplit('.').next()?;
            return Some(self.declared(self.class(file, made, Some(class))?));
        };
        let file = self.reader.file(&property.place);
        let call = file.call(property.value?)?;
        file.imported(file.text(call.name?), PLUGINS).filter(|name| MAKERS.contains(name))?;
        let made = call.args.iter().find(|a| a.value.kind() == "callable_reference");
        let made = made.and_then(|a| file.text(a.value).rsplit("::").next());
        let mut found = made
            .and_then(|made| self.class(property.place.file, made, None))
            .map_or_else(Settings::default, |class| self.declared(class));
        found.key = configuration_path(&call)
            .and_then(|node| self.known(&property.place, node))
            .and_then(|key| ide_language::conf::hocon::parse_path(&key))
            .map(|key| (file.path.to_path_buf(), key));
        Some(found)
    }

    fn declared(&self, (file, class): (usize, Node<'a>)) -> Settings {
        let source = &self.reader.index.files[file];
        let name = class.child_by_field_name("name").unwrap_or(class);
        Settings { places: vec![(source.path.to_path_buf(), range(source, name))], key: None }
    }

    /// The one class of a name that the file `from` can mean: the one in `within` before others.
    fn class(&self, from: usize, name: &str, within: Option<Node<'a>>) -> Option<(usize, Node<'a>)> {
        let files = self.reader.index.files;
        let mut found: Vec<(usize, Node<'a>)> = Vec::new();
        for (i, file) in files.iter().enumerate().filter(|(_, f)| f.text.contains(name)) {
            let near = i == from
                || file.package == files[from].package
                || files[from].imports.iter().any(|import| match import.name {
                    Some(used) => used == name && import.path.starts_with(file.package),
                    None => import.path == file.package,
                });
            let mut nodes = if near { vec![file.root()] } else { Vec::new() };
            while let Some(node) = nodes.pop() {
                let declares = matches!(node.kind(), "class_declaration" | "object_declaration");
                if declares && node.child_by_field_name("name").is_some_and(|n| file.text(n) == name) {
                    found.push((i, node));
                }
                nodes.extend(children(node));
            }
        }
        if let Some(within) = within.map(|n| n.byte_range()) {
            let inner = |(i, n): &(usize, Node)| *i == from && within.contains(&n.start_byte());
            if found.iter().any(inner) {
                found.retain(inner);
            }
        }
        if found.iter().any(|(i, _)| files[*i].module == files[from].module) {
            found.retain(|(i, _)| files[*i].module == files[from].module);
        }
        match found[..] {
            [one] => Some(one),
            _ => None,
        }
    }
}

/// The argument `configurationPath` of a function that makes a plugin.
pub(super) fn configuration_path<'a>(call: &Call<'a>) -> Option<Node<'a>> {
    let second = || call.args.get(1).filter(|a| a.name.is_none() && a.value.kind().ends_with("string_literal"));
    call.args.iter().find(|a| a.name == Some("configurationPath")).or_else(second).map(|a| a.value)
}

#[cfg(test)]
mod tests;
