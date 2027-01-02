//! Koin requests that no definition answers. Koin finds that out when the program runs; here it is only said of types
//! that the project declares, and only where every module the application loads is in the project and can be read. A
//! module of a library, one put together while the program runs or a definition whose type is not written may hold what
//! is missing, and then nothing is said.

use super::{Asked, Declared, Defined, File, From, Index, Places, may_equal, with_own};
use ide_core::Range;
use ide_language::{KoinQualifier, KoinScope, KoinUnit, Syntax};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

/// A dependency that Koin will not find.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KoinProblem {
    pub range: Range,
    /// The simple name of the type that is asked for.
    pub wanted: String,
    /// The constructor that needs it, when Koin calls it by itself.
    pub needed_by: Option<String>,
    /// The scope of the only definitions there are, when the request does not look there.
    pub only_in: Option<String>,
}

/// Whether the module or list of modules with this full name is in a file.
fn declares(unit: &KoinUnit, full: &str) -> bool {
    let name = full.rsplit('.').next().unwrap_or(full);
    let own = full.strip_prefix(unit.package.as_str()).is_some_and(|r| r.starts_with('.') || unit.package.is_empty());
    own && (unit.wiring.modules.iter().any(|m| m == name) || unit.wiring.lists.iter().any(|(l, _)| l == name))
}

/// Whether the modules that the application loads, and all they are made of, are in sight.
fn closed(index: &Index) -> bool {
    let (mut modules, mut extensions) = (HashSet::new(), HashSet::new());
    let mut lists = Vec::new();
    let mut named: Vec<&str> = Vec::new();
    let mut called: Vec<&str> = Vec::new();
    for (file, unit) in index.units() {
        let wiring = &unit.wiring;
        modules.extend(wiring.modules.iter().map(String::as_str));
        extensions.extend(wiring.extensions.iter().map(String::as_str));
        lists.extend(wiring.lists.iter().map(|(name, names)| (name.as_str(), names)));
        called.extend(wiring.called.iter().map(String::as_str));
        if file.test {
            continue;
        }
        if wiring.open {
            return false;
        }
        for name in &wiring.loaded {
            // Another package than the one that declares a module of this name.
            let import = unit.imports.iter().find(|(used, _)| used == name);
            if let Some((_, full)) = import
                && !index.units().any(|(_, u)| declares(u, full))
            {
                return false;
            }
            // `import com.example.appModule as module`
            named.push(import.and_then(|(_, full)| full.rsplit('.').next()).unwrap_or(name));
        }
    }
    if named.is_empty() || called.iter().any(|name| !extensions.contains(name)) {
        return false;
    }
    let mut seen = HashSet::new();
    while let Some(name) = named.pop() {
        if modules.contains(name) || !seen.insert(name) {
            continue;
        }
        let own: Vec<_> = lists.iter().filter(|(list, _)| *list == name).collect();
        if own.is_empty() {
            return false;
        }
        named.extend(own.into_iter().flat_map(|(_, names)| names.iter().map(String::as_str)));
    }
    true
}

struct Checker<'a> {
    index: &'a Index<'a>,
    places: Places<'a>,
}

/// Why a dependency is not found.
enum Missing {
    Nowhere,
    /// Only in the scope of this name.
    Elsewhere(String),
}

impl Checker<'_> {
    /// Whether nothing answers a request for the type with the full `names`.
    fn missing(&self, asked: &Asked, names: &[String], qualifier: Option<&KoinQualifier>) -> Option<Missing> {
        let [name] = names else { return None };
        let (_, Declared::Class(class)) = self.index.declared(names)? else { return None };
        if class.alias || !class.type_parameters.is_empty() {
            return None;
        }
        let (_, _, from) = asked.sight();
        let linked = || self.index.units().any(|(_, u)| u.wiring.linked);
        // What has no type in sight may have this one.
        let mut units = self.index.units();
        if units.any(|(_, u)| u.wiring.unknown.iter().any(|(own, _)| may_equal(qualifier, own.as_ref()))) {
            return None;
        }
        let mut elsewhere = None;
        for defined in &self.places.definitions {
            if !may_equal(qualifier, defined.definition.qualifier.as_ref()) || !self.may_be(defined, name) {
                continue;
            }
            if self.places.sees(asked, defined) || linked() {
                return None;
            }
            elsewhere = Some(match &defined.definition.scope {
                KoinScope::Of(
                    KoinQualifier::Name(name) | KoinQualifier::Type(name) | KoinQualifier::Constant(name),
                ) => name.clone(),
                _ => return None,
            });
        }
        Some(match elsewhere {
            Some(scope) if *from != KoinScope::Unknown => Missing::Elsewhere(scope),
            Some(_) => return None,
            None => Missing::Nowhere,
        })
    }

    /// Whether a definition is one of the type `name`, or may be.
    fn may_be(&self, defined: &Defined, name: &String) -> bool {
        let alias = |names: &Vec<String>| match self.index.declared(names) {
            Some((_, Declared::Class(class))) => class.alias,
            _ => false,
        };
        defined.definition.more
            || defined.types.iter().any(|names| names.is_empty() || names.contains(name) || alias(names))
    }

    fn found(&self, asked: &Asked, parameters: bool) -> Vec<KoinProblem> {
        let simple = |name: &str| name.rsplit('.').next().unwrap_or(name).to_owned();
        let problem = |range, names: &[String], needed_by: Option<&str>, missing| KoinProblem {
            range,
            wanted: names.first().map(|n| simple(n)).unwrap_or_default(),
            needed_by: needed_by.map(simple),
            only_in: match missing {
                Missing::Elsewhere(scope) => Some(scope),
                Missing::Nowhere => None,
            },
        };
        match asked.from {
            From::Request(r) if r.optional || r.all || r.defining && parameters => Vec::new(),
            From::Request(r) => {
                let names = self.index.wanted(asked.unit, r);
                let missing = self.missing(asked, &names, r.qualifier.as_ref());
                missing.map(|m| problem(Range::new(r.at, r.end), &names, None, m)).into_iter().collect()
            }
            From::Wired(_) if parameters => Vec::new(),
            From::Wired(d) => {
                let Some(wired) = &d.wired else { return Vec::new() };
                let needed = self.index.parameters(asked.unit, &d.within, wired);
                let needed = needed.into_iter().filter(|(p, _)| !p.optional && p.ty.argument.is_none());
                let missing = needed.filter_map(|(_, names)| {
                    let missing = self.missing(asked, &names, None)?;
                    Some(problem(Range::new(wired.start, wired.end), &names, Some(&wired.callee), missing))
                });
                missing.collect()
            }
        }
    }
}

/// The requests of `path`, whose text is `text` now, that no definition answers.
pub(super) fn problems(syntax: &Syntax, files: &[Arc<File>], root: &Path, path: &Path, text: &str) -> Vec<KoinProblem> {
    let own = Arc::new(File::of(syntax, path, root, text));
    let nothing = own.unit(syntax).is_none_or(|u| u.definitions.is_empty() && u.requests.is_empty());
    if own.test || nothing {
        return Vec::new();
    }
    let index = Index::new(syntax, with_own(files, &own));
    if !closed(&index) {
        return Vec::new();
    }
    let checker = Checker { places: Places::of(&index), index: &index };
    let parameters = index.units().any(|(_, u)| u.wiring.parameters);
    let asked = checker.places.requests.iter().filter(|a| a.file.path == path);
    let mut found: Vec<KoinProblem> = asked.flat_map(|a| checker.found(a, parameters)).collect();
    found.sort_by_key(|p| (p.range.start.line, p.range.start.col));
    found.dedup();
    found
}
