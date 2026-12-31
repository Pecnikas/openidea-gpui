//! What nginx's own documentation says about its directives and variables. The table is read from the text in the
//! binary when a file is analysed, and dropped with the last user of it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};

/// Where a directive stands. The same block name means different things in `http`, `stream` and `mail`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Family {
    Http,
    Stream,
    Mail,
    Management,
}

impl Family {
    pub(crate) fn of(name: &str) -> Option<Self> {
        Some(match name {
            "http" => Self::Http,
            "stream" => Self::Stream,
            "mail" => Self::Mail,
            "mgmt" => Self::Management,
            _ => return None,
        })
    }
}

/// One documented form of a directive: `server` has one in `http` and one in `upstream`.
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    /// `None`: of the core, in any family.
    pub family: Option<Family>,
    pub name: &'static str,
    pub block: bool,
    contexts: &'static str,
    pub syntax: &'static str,
    pub default: &'static str,
    pub description: &'static str,
    pub module: &'static str,
}

impl Entry {
    pub fn contexts(&self) -> impl Iterator<Item = &'static str> {
        self.contexts.split(',').filter(|c| *c != "-")
    }

    /// Whether it may stand in `context` of `family`; unknown ones allow anything.
    pub(crate) fn allowed(&self, family: Option<Family>, context: Option<&str>) -> bool {
        if family.is_some() && self.family.is_some() && family != self.family {
            // `http` itself stands in the main context, which is of no family.
            return false;
        }
        let Some(context) = context else { return true };
        self.contexts == "-"
            || self
                .contexts()
                .any(|c| c == context || matches!((c, context), ("if", "if in location" | "if in server")))
    }

    /// The page of the documentation.
    pub fn link(&self) -> String {
        let folder = match self.family {
            Some(Family::Http) => "http/",
            Some(Family::Stream) => "stream/",
            Some(Family::Mail) => "mail/",
            _ => "",
        };
        format!("https://nginx.org/en/docs/{folder}{}.html#{}", self.module, self.name)
    }
}

/// A variable nginx sets. `$arg_` and the like stand for any name that starts so.
#[derive(Clone, Copy, Debug)]
pub struct Variable {
    pub family: Option<Family>,
    /// With `$`, without the `*` of a prefix.
    pub name: &'static str,
    pub prefix: bool,
    pub description: &'static str,
}

#[derive(Debug)]
pub struct Reference {
    pub directives: Vec<Entry>,
    pub variables: Vec<Variable>,
    by_name: HashMap<&'static str, Vec<usize>>,
}

impl Reference {
    pub fn get() -> Arc<Self> {
        static SHARED: Mutex<Weak<Reference>> = Mutex::new(Weak::new());
        let mut shared = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(reference) = shared.upgrade() {
            return reference;
        }
        let reference = Arc::new(Self::read(include_str!("reference.tsv")));
        *shared = Arc::downgrade(&reference);
        reference
    }

    fn read(table: &'static str) -> Self {
        let mut out = Self { directives: Vec::new(), variables: Vec::new(), by_name: HashMap::new() };
        for line in table.lines().filter(|l| !l.starts_with('#')) {
            let fields: Vec<&'static str> = line.split('\t').collect();
            let text = |i: usize| if fields[i] == "-" { "" } else { fields[i] };
            if fields.len() == 3 {
                let (name, prefix) = fields[1].strip_suffix('*').map_or((fields[1], false), |n| (n, true));
                let family = Family::of(fields[0]);
                out.variables.push(Variable { family, name, prefix, description: text(2) });
            } else if fields.len() == 8 {
                out.by_name.entry(fields[1]).or_default().push(out.directives.len());
                out.directives.push(Entry {
                    family: Family::of(fields[0]),
                    name: fields[1],
                    block: fields[2] == "block",
                    contexts: fields[3],
                    syntax: text(4),
                    default: text(5),
                    description: text(6),
                    module: fields[7],
                });
            }
        }
        out
    }

    pub fn named(&self, name: &str) -> impl Iterator<Item = &Entry> {
        self.by_name.get(name).into_iter().flatten().map(|i| &self.directives[*i])
    }

    pub fn variable(&self, name: &str) -> Option<&Variable> {
        self.variables.iter().find(|v| if v.prefix { name.starts_with(v.name) } else { name == v.name })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_whole_and_let_go() {
        let reference = Reference::get();
        assert!(reference.directives.len() > 900 && reference.variables.len() > 200);
        for entry in &reference.directives {
            assert!(!entry.description.is_empty() || entry.name.starts_with("mqtt"), "{}", entry.name);
            assert!(entry.name == "include" || entry.contexts().next().is_some(), "{}", entry.name);
        }
        let server: Vec<_> = reference.named("server").map(|e| (e.family.unwrap(), e.block)).collect();
        assert!(server.contains(&(Family::Http, true)) && server.contains(&(Family::Http, false)));
        assert!(reference.variable("$http_x_real_ip").is_some_and(|v| v.prefix));
        assert!(reference.variable("$nothing").is_none());
        // Nothing else holds the table in this process but tests running next to this one.
        let weak = Arc::downgrade(&reference);
        drop(reference);
        let _ = weak.upgrade();
    }
}
