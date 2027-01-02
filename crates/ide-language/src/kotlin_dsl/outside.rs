//! What other files of a project declare, for the colours of a file that uses it: functions and properties at the top
//! level, the properties of classes and the constants of enums. [`kotlin_declared`] reads a file once; [`KotlinNames`]
//! is what one file sees of them, by its package and imports.

use super::Reader;
use super::scan::{self, Kind};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// What a function is, as far as its colour depends on it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KotlinCallable {
    pub extension: bool,
    pub suspends: bool,
    pub infix: bool,
    /// The class of a library that is its receiver or that of its block, which may have a style.
    pub scope: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KotlinType {
    /// Its properties, and whether each is a `var`; without those that can't be told.
    pub properties: HashMap<String, bool>,
    /// The functions and properties it does not override: a supertype has none of them.
    pub own: HashSet<String>,
    /// The constants of an enum.
    pub entries: Vec<String>,
}

/// The declarations of a file that others can see.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KotlinDeclared {
    pub package: String,
    /// `None` for a name of functions of several kinds.
    pub functions: HashMap<String, Option<KotlinCallable>>,
    pub properties: HashMap<String, bool>,
    /// By the name with the classes around it: `Order.Status`.
    pub types: HashMap<String, KotlinType>,
    /// Private classes too: for the file itself.
    pub(super) all: bool,
}

/// What a file sees of the others, by the names it uses.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KotlinNames {
    pub functions: HashMap<String, KotlinCallable>,
    pub properties: HashMap<String, bool>,
    pub types: HashMap<String, KotlinType>,
    /// Constants of enums that are imported by themselves.
    pub entries: HashSet<String>,
}

/// Members so common that an extension of the name says nothing about a call, unless it is imported by name.
const COMMON: &[&str] = &[
    "add", "append", "build", "clear", "close", "contains", "copy", "create", "equals", "execute", "find", "format",
    "get", "init", "invoke", "load", "next", "put", "read", "remove", "reset", "run", "save", "send", "set", "start",
    "stop", "toString", "update", "write",
];
const MODIFIERS: &[&str] = &[
    "abstract",
    "actual",
    "const",
    "data",
    "enum",
    "expect",
    "external",
    "final",
    "infix",
    "inline",
    "inner",
    "internal",
    "lateinit",
    "open",
    "operator",
    "override",
    "private",
    "protected",
    "public",
    "sealed",
    "suspend",
    "tailrec",
    "value",
];

/// What a Kotlin file declares for others.
pub fn kotlin_declared(text: &str) -> KotlinDeclared {
    let tokens = scan::tokens(text);
    let reader = Reader::new(text, &tokens, Default::default());
    let mut found = KotlinDeclared::default();
    if let Some(at) = (0..tokens.len().min(200)).find(|at| tokens[*at].first && reader.word(*at) == "package") {
        let end = (at + 1..tokens.len()).find(|n| tokens[*n].first).unwrap_or(tokens.len());
        found.package =
            (at + 1..end).map(|n| &text[tokens[n].range.clone()]).collect::<String>().replace(['`', ';'], "");
    }
    reader.declarations(0, tokens.len(), "", &mut found);
    found
}

/// The package of a Kotlin file and what it imports: the name it uses and the full one, and the packages of `*`.
struct Imports<'t> {
    package: String,
    named: HashMap<String, &'t str>,
    stars: HashSet<&'t str>,
}

impl<'t> Imports<'t> {
    fn of(text: &'t str) -> Self {
        let mut found = Imports { package: String::new(), named: HashMap::new(), stars: HashSet::new() };
        for line in
            text.lines().map(|l| l.split("//").next().unwrap_or_default().trim().trim_end_matches(';').trim_end())
        {
            if let Some(package) = line.strip_prefix("package ").filter(|_| found.package.is_empty()) {
                found.package = package.trim().replace('`', "");
            } else if let Some(import) = line.strip_prefix("import ").map(str::trim) {
                if let Some(star) = import.strip_suffix(".*") {
                    found.stars.insert(star);
                } else {
                    let (path, used) =
                        import.split_once(" as ").unwrap_or((import, import.rsplit('.').next().unwrap_or(import)));
                    found.named.insert(used.trim().to_owned(), path.trim());
                }
            } else if line.starts_with("class ") || line.starts_with("fun ") || line.starts_with("object ") {
                break;
            }
        }
        found
    }
}

/// How close a declaration is to a name: Kotlin takes an import by name first, then the own package, then a `*`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    Star,
    Package,
    Named,
}

/// Keeps the closest `value` of a name; of several that differ none.
fn keep<T: PartialEq>(all: &mut HashMap<String, (Rank, Option<T>)>, name: &str, rank: Rank, value: Option<T>) {
    match all.get_mut(name) {
        Some((known, _)) if *known > rank => {}
        Some((known, own)) if *known == rank => {
            if *own != value {
                *own = None;
            }
        }
        _ => _ = all.insert(name.to_owned(), (rank, value)),
    }
}

impl KotlinNames {
    /// What the file `text` sees of `others`.
    pub fn of<'f>(text: &str, others: impl Iterator<Item = &'f KotlinDeclared>) -> Self {
        let imports = Imports::of(text);
        let (mut functions, mut properties, mut types) = (HashMap::new(), HashMap::new(), HashMap::new());
        let mut entries = HashSet::new();
        let mut members: HashSet<&str> = HashSet::new();
        for file in others {
            let full =
                |name: &str| if file.package.is_empty() { name.to_owned() } else { format!("{}.{name}", file.package) };
            let ranked = |name: &str| -> Vec<(String, Rank)> {
                let path = full(name);
                let named =
                    imports.named.iter().filter(|(_, own)| **own == path).map(|(used, _)| (used.clone(), Rank::Named));
                let mut found: Vec<_> = named.collect();
                let near = [
                    (imports.package == file.package, Rank::Package),
                    (imports.stars.contains(file.package.as_str()), Rank::Star),
                ];
                found.extend(near.into_iter().find(|(own, _)| *own).map(|(_, rank)| (name.to_owned(), rank)));
                found
            };
            for (name, function) in &file.functions {
                for (used, rank) in ranked(name) {
                    keep(&mut functions, &used, rank, function.clone());
                }
            }
            for (name, mutable) in &file.properties {
                for (used, rank) in ranked(name) {
                    keep(&mut properties, &used, rank, Some(*mutable));
                }
            }
            for (name, ty) in &file.types {
                let simple = name.rsplit('.').next().unwrap_or(name);
                let (outer, path) = (name.split('.').next().unwrap_or(name), full(name));
                // `Order.Status` is written after its outer class, or imported by itself.
                let mut seen = ranked(name);
                if outer != name {
                    seen.retain(|(_, rank)| *rank == Rank::Named);
                    seen.extend(
                        ranked(outer).into_iter().map(|(_, rank)| (simple.to_owned(), rank.min(Rank::Package))),
                    );
                    if imports.stars.iter().any(|star| path.strip_suffix(simple) == Some(&format!("{star}."))) {
                        seen.push((simple.to_owned(), Rank::Star));
                    }
                }
                if !seen.is_empty() {
                    members.extend(ty.own.iter().map(String::as_str));
                }
                for (used, rank) in seen {
                    keep(&mut types, &used, rank, Some(ty.clone()));
                }
                if imports.stars.contains(path.as_str()) {
                    entries.extend(ty.entries.iter().cloned());
                }
                let single = |entry: &&String| {
                    imports.named.values().any(|own| own.strip_suffix(entry.as_str()) == Some(&format!("{path}.")))
                };
                for entry in ty.entries.iter().filter(single) {
                    let used = imports.named.iter().filter(|(_, own)| **own == format!("{path}.{entry}"));
                    entries.extend(used.map(|(used, _)| used.clone()));
                }
            }
        }
        // Which of an extension and a member of the name a call means takes the type it is called on.
        functions.retain(|name, (rank, function): &mut (Rank, Option<KotlinCallable>)| {
            let unclear = COMMON.contains(&name.as_str()) || members.contains(name.as_str());
            *rank == Rank::Named || !(unclear && function.as_ref().is_some_and(|f| f.extension))
        });
        KotlinNames { functions: clear(functions), properties: clear(properties), types: clear(types), entries }
    }

    pub fn is_empty(&self) -> bool {
        self.functions.is_empty() && self.properties.is_empty() && self.types.is_empty() && self.entries.is_empty()
    }
}

fn clear<T>(all: HashMap<String, (Rank, Option<T>)>) -> HashMap<String, T> {
    all.into_iter().filter_map(|(name, (_, value))| Some((name, value?))).collect()
}

impl<'t> Reader<'t> {
    /// The classes of the file by their simple names, without those of a name it has twice.
    pub(super) fn own_types(&self) -> HashMap<String, KotlinType> {
        let mut found = KotlinDeclared { all: true, ..Default::default() };
        self.declarations(0, self.tokens.len(), "", &mut found);
        let mut types = HashMap::new();
        for (name, ty) in found.types {
            keep(&mut types, name.rsplit('.').next().unwrap_or(&name), Rank::Package, Some(ty));
        }
        clear(types)
    }

    /// Whether one of the modifiers before the keyword at `at` is `modifier`.
    fn has_modifier(&self, at: usize, modifier: &str) -> bool {
        let before = (0..at).rev().map(|n| self.word(n)).take_while(|word| MODIFIERS.contains(word));
        before.into_iter().any(|word| word == modifier)
    }

    /// Reads the declarations between two places into `found`; `within` are the classes around them.
    fn declarations(&self, from: usize, to: usize, within: &str, found: &mut KotlinDeclared) {
        let mut at = from;
        while at < to {
            let all = found.all;
            let hidden = |this: &Self| !all && this.has_modifier(at, "private");
            match self.word(at) {
                "import" if self.tokens[at].first => {
                    at += 1;
                    while at < to && !self.tokens[at].first {
                        at += 1;
                    }
                    continue;
                }
                "fun" if !self.is(at + 1, "interface") => {
                    let (receiver, name) = self.function(at);
                    let (word, overrides) = (self.word(name), self.has_modifier(at, "override"));
                    if let Some(ty) = found.types.get_mut(within) {
                        if !overrides && !word.is_empty() {
                            ty.own.insert(word.to_owned());
                        }
                    } else if within.is_empty() && !word.is_empty() && !hidden(self) {
                        let function = KotlinCallable {
                            extension: receiver.is_some(),
                            suspends: self.has_modifier(at, "suspend"),
                            infix: self.has_modifier(at, "infix"),
                            scope: self.scope(receiver, name + 1),
                        };
                        let known = found.functions.entry(word.to_owned());
                        known
                            .and_modify(|known| *known = known.take().filter(|known| *known == function))
                            .or_insert(Some(function));
                    }
                    // Past the parameters; a body in braces is passed over as any other.
                    at = name.max(at + 1);
                    continue;
                }
                word @ ("val" | "var") => {
                    let name = self.declared_name(at + 1);
                    if let Some(name) = name.filter(|_| !hidden(self)) {
                        let (name, mutable) = (name.to_owned(), word == "var");
                        match found.types.get_mut(within) {
                            Some(ty) => {
                                if !self.has_modifier(at, "override") {
                                    ty.own.insert(name.clone());
                                }
                                ty.properties.insert(name, mutable);
                            }
                            None if within.is_empty() => _ = found.properties.insert(name, mutable),
                            None => {}
                        }
                    }
                    at += 2;
                    continue;
                }
                "class" | "interface" | "object" if !self.is(at.wrapping_sub(1), "::") => {
                    at = self.ty(at, to, within, hidden(self), found);
                    continue;
                }
                _ => {}
            }
            // Bodies, arguments and the values of properties have no declarations of the file.
            at = self.tokens[at].pair.filter(|pair| *pair > at).unwrap_or(at) + 1;
        }
    }

    /// The class of a library that gives a function its style: the receiver of its block, else its own.
    fn scope(&self, receiver: Option<&str>, open: usize) -> Option<String> {
        let close = self.tokens.get(open).filter(|t| t.kind == Kind::Open(b'(')).and_then(|t| t.pair);
        let blocks = (open + 1..close.unwrap_or(open)).filter(|n| self.is(n + 1, ".") && self.opens(n + 2, b'('));
        // Which classes have a style depends on the version of the library, which the one that uses it knows.
        let library = |name: &&str| {
            self.names.contains_key(name) || !self.taken.contains(name) && !name.is_empty() && !self.stars.is_empty()
        };
        let found = blocks.into_iter().map(|n| self.word(n)).find(library);
        found.or_else(|| receiver.filter(|ty| library(ty))).map(str::to_owned)
    }

    /// Reads the class whose keyword is at `at`; the place behind it.
    fn ty(&self, at: usize, to: usize, within: &str, hidden: bool, found: &mut KotlinDeclared) -> usize {
        let companion = self.word(at.wrapping_sub(1)) == "companion";
        let name = self.word(at + 1);
        if name.is_empty() || companion {
            // The members of a companion are called as those of the class, and read past here.
            let body = (at + 1..to.min(at + 40)).find(|n| self.opens(*n, b'{'));
            return body.and_then(|open| self.tokens[open].pair).map_or(at + 1, |close| close + 1);
        }
        let full = if within.is_empty() { name.to_owned() } else { format!("{within}.{name}") };
        let mut ty = KotlinType::default();
        let mut next = at + 2;
        if self.is(next, "<") {
            next = self.type_arguments(next).unwrap_or(next + 1);
        }
        while MODIFIERS.contains(&self.word(next)) || self.word(next) == "constructor" {
            next += 1;
        }
        if self.opens(next, b'(')
            && let Some(close) = self.tokens[next].pair
        {
            for own in (next..close).filter(|n| matches!(self.word(*n), "val" | "var")) {
                let name = self.word(own + 1).to_owned();
                if !self.has_modifier(own, "override") {
                    ty.own.insert(name.clone());
                }
                if !self.has_modifier(own, "private") {
                    ty.properties.insert(name, self.word(own) == "var");
                }
            }
            next = close + 1;
        }
        // Its supertypes, to the body or the next declaration.
        let mut body = None;
        while let Some(token) = self.tokens.get(next).filter(|_| next < to) {
            match token.kind {
                Kind::Open(b'{') => {
                    body = token.pair.map(|close| (next, close));
                    break;
                }
                Kind::Close(_) => break,
                Kind::Word if token.first && !self.is(next - 1, ":") && !self.is(next - 1, ",") => break,
                Kind::Symbol if self.is(next, "@") && token.first => break,
                _ => next = token.pair.filter(|pair| *pair > next).unwrap_or(next) + 1,
            }
        }
        let mut inside = body.map(|(open, _)| open + 1);
        if self.has_modifier(at, "enum")
            && let Some((open, close)) = body
        {
            let (entries, end) = self.entries(open, close);
            ty.entries = entries.into_iter().map(|n| self.word(n).to_owned()).collect();
            inside = Some(end);
        }
        // A private class is seen in its file alone.
        if hidden {
            return body.map_or(next, |(_, close)| close + 1);
        }
        found.types.insert(full.clone(), ty);
        if let (Some(inside), Some((_, close))) = (inside, body) {
            self.declarations(inside, close, &full, found);
            return close + 1;
        }
        next
    }

    /// The places of the constants in the body of an enum, and where its members start.
    pub(super) fn entries(&self, open: usize, close: usize) -> (Vec<usize>, usize) {
        let mut found = Vec::new();
        let (mut at, mut expected) = (open + 1, true);
        while at < close {
            let token = &self.tokens[at];
            match token.kind {
                Kind::Symbol if self.is(at, ";") => return (found, at + 1),
                Kind::Symbol if self.is(at, ",") => expected = true,
                // `@Deprecated("…") OLD`
                Kind::Symbol if self.is(at, "@") => at += 1,
                Kind::Word if expected => {
                    if matches!(self.word(at), "fun" | "val" | "var" | "companion" | "class" | "override") {
                        return (found, at);
                    }
                    found.push(at);
                    expected = false;
                }
                _ => {}
            }
            at = self.tokens[at].pair.filter(|pair| *pair > at).unwrap_or(at) + 1;
        }
        (found, close)
    }
}

/// Nothing is known of other files.
pub(super) static NONE: std::sync::LazyLock<KotlinNames> = std::sync::LazyLock::new(KotlinNames::default);

#[cfg(test)]
#[path = "outside_tests.rs"]
mod tests;
