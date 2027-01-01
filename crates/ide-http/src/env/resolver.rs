//! Filling in `{{variables}}`.

use crate::env::dynamic::dynamic;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

type DynamicCache = Rc<RefCell<HashMap<String, String>>>;

/// Resolves `{{name}}` references. File variables may reference other
/// variables; unresolved names are collected in `missing` and left as written.
pub struct Resolver<'a> {
    /// `(@name=value)` from `run`, closest to the user first. Above every other layer.
    /// Empty for an ordinary request.
    pub overrides: &'a [(String, String)],
    pub file_vars: &'a [(String, String)],
    pub env: Rc<HashMap<String, String>>,
    /// Session variables from `client.global.set`.
    pub globals: &'a HashMap<String, String>,
    /// `request.variables.set` for this request. A script cannot override env,
    /// `$shared`, `client.global`, or file variables.
    pub request_vars: &'a HashMap<String, String>,
    /// An environment is selected: its values override file variables.
    pub env_first: bool,
    /// Plain requests generate a fresh value per occurrence. Scripts share this cache with
    /// `tryGetSubstituted` so the body that is signed is the body that is sent.
    pub dynamic: Option<DynamicCache>,
    pub(crate) budget: Rc<crate::script::budget::Budget>,
}

impl Resolver<'_> {
    fn push(&self, out: &mut String, part: &str) {
        if self.budget.charge(part.len()) {
            out.push_str(part);
        }
    }

    fn lookup(&self, name: &str, allow_overrides: bool) -> Option<(&str, bool)> {
        let matches = |(key, _): &&(String, String)| key == name;
        if allow_overrides
            && let Some((_, value)) = self.overrides.iter().take_while(|_| self.budget.active()).find(matches)
        {
            return Some((value, false));
        }
        let file = || self.file_vars.iter().rev().take_while(|_| self.budget.active()).find(matches).map(|(_, v)| v);
        let env = || self.env.get(name);
        let global = || self.globals.get(name);
        let value =
            if self.env_first { env().or_else(global).or_else(file) } else { global().or_else(file).or_else(env) }
                .or_else(|| self.request_vars.get(name))?;
        Some((value, allow_overrides))
    }

    fn cached_dynamic(&self, name: &str) -> Option<String> {
        let Some(cache) = &self.dynamic else { return dynamic(name) };
        if let Some(v) = cache.borrow().get(name).cloned() {
            return Some(v);
        }
        let v = dynamic(name)?;
        cache.borrow_mut().insert(name.to_owned(), v.clone());
        Some(v)
    }

    // Append directly into one output, even across recursive references. Charge
    // each lookup too: a tree of empty values can do exponential work.
    fn substitute_inner(
        &self,
        mut rest: &str,
        depth: u32,
        missing: &mut BTreeSet<String>,
        allow_overrides: bool,
        out: &mut String,
    ) {
        while self.budget.active() {
            let Some((prefix, after)) = rest.split_once("{{") else {
                break;
            };
            let Some((key, tail)) = after.split_once("}}") else {
                break;
            };
            self.push(out, prefix);
            if !self.budget.charge(size_of::<String>() + key.len()) {
                return;
            }
            let name = key.trim();
            if let Some((value, allow)) = self.lookup(name, allow_overrides) {
                if depth < 8 {
                    self.substitute_inner(value, depth + 1, missing, allow, out);
                } else {
                    self.push(out, value);
                }
            } else if let Some(value) = self.cached_dynamic(name) {
                self.push(out, &value);
            } else {
                missing.insert(name.to_owned());
                self.push(out, &rest[prefix.len()..rest.len() - tail.len()]);
            }
            rest = tail;
        }
        self.push(out, rest);
    }

    pub fn substitute(&self, text: &str, missing: &mut BTreeSet<String>) -> String {
        let mut out = String::new();
        self.substitute_inner(text, 0, missing, true, &mut out);
        out
    }
}
