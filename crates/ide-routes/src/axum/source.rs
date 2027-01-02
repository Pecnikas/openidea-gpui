//! The Rust sources of a project as the Axum reader needs them: their crates and modules, and the functions, constants
//! and structs a path in one of them leads to.

use super::super::RouteSource;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use tree_sitter::{Node, Parser, Tree};

/// How many names may lead to one another: `pub use` of a `pub use`.
const MAX_HOPS: usize = 8;

pub(super) type Names = Vec<String>;
/// A crate and the path of an item in it, its own name last; a method's has the type before that.
pub(super) type ItemPath = (usize, Names);

pub(super) struct File<'s> {
    pub text: &'s str,
    pub path: &'s Path,
    pub krate: usize,
    /// The module the file is.
    module: Names,
    tree: Tree,
}

#[derive(Default)]
struct Crate {
    dir: PathBuf,
    /// As paths write it, with underscores.
    name: Option<String>,
    /// The minor version of Axum 0.x it depends on.
    axum: Option<u32>,
}

/// A node and the file it is in.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct At<'t> {
    pub file: usize,
    pub node: Node<'t>,
}

pub(super) struct Files<'s> {
    pub all: Vec<File<'s>>,
    crates: Vec<Crate>,
}

impl<'s> Files<'s> {
    pub fn read(sources: &'s [RouteSource]) -> Self {
        let mut crates = manifests(sources);
        let mut parser = Parser::new();
        let mut all = Vec::new();
        if parser.set_language(&tree_sitter_rust::LANGUAGE.into()).is_err() {
            return Files { all, crates };
        }
        for source in sources.iter().filter(|s| s.path.0.extension().is_some_and(|e| e == "rs")) {
            let Some(tree) = parser.parse(&source.text, None) else { continue };
            let (krate, module) = place(&source.path.0, &mut crates);
            all.push(File { text: &source.text, path: &source.path.0, krate, module, tree });
        }
        Files { all, crates }
    }
}

/// The packages the manifests describe, the deepest folder first.
fn manifests(sources: &[RouteSource]) -> Vec<Crate> {
    let tables: Vec<(&Path, toml::Table)> = sources
        .iter()
        .filter(|s| s.path.0.file_name().is_some_and(|n| n == "Cargo.toml"))
        .filter_map(|s| Some((s.path.0.parent()?, s.text.parse().ok()?)))
        .collect();
    let version = |value: &toml::Value| {
        let text = value.as_str().or_else(|| value.get("version")?.as_str())?;
        let mut parts = text.trim_start_matches(['^', '=', '~', ' ']).split('.');
        (parts.next()? == "0").then(|| parts.next()?.trim().parse::<u32>().ok())?
    };
    let shared = |dir: &Path| {
        let workspaces = tables.iter().filter(|(root, _)| dir.starts_with(root));
        workspaces.filter_map(|(_, t)| version(t.get("workspace")?.get("dependencies")?.get("axum")?)).next()
    };
    let mut crates: Vec<Crate> = tables
        .iter()
        .filter_map(|(dir, table)| {
            let package = table.get("package")?.get("name")?.as_str()?;
            let name = table.get("lib").and_then(|l| l.get("name")?.as_str()).unwrap_or(package).replace('-', "_");
            let axum = table.get("dependencies").and_then(|d| d.get("axum")).and_then(|value| {
                let inherited = value.get("workspace").and_then(toml::Value::as_bool) == Some(true);
                if inherited { shared(dir) } else { version(value) }
            });
            Some(Crate { dir: dir.to_path_buf(), name: Some(name), axum })
        })
        .collect();
    crates.sort_by_key(|c| std::cmp::Reverse(c.dir.components().count()));
    crates
}

/// The crate and module of a file. An example, a `src/bin` program and the like are crates of their own.
fn place(path: &Path, crates: &mut Vec<Crate>) -> (usize, Names) {
    let owner = crates.iter().position(|c| c.name.is_some() && path.starts_with(&c.dir));
    let dir = match owner {
        Some(i) => crates[i].dir.clone(),
        None => {
            let src = path.ancestors().find(|a| a.file_name().is_some_and(|n| n == "src"));
            src.and_then(Path::parent).or_else(|| path.parent()).unwrap_or(path).to_path_buf()
        }
    };
    let inside = path.strip_prefix(&dir).unwrap_or(path).with_extension("");
    let mut module: Names = inside.iter().map(|c| c.to_string_lossy().into_owned()).collect();
    let library = module.first().is_some_and(|m| m == "src") && module.get(1).is_none_or(|m| m != "bin");
    if !library {
        let axum = owner.and_then(|i| crates[i].axum);
        crates.push(Crate { dir: path.to_path_buf(), name: None, axum });
        return (crates.len() - 1, Vec::new());
    }
    module.remove(0);
    if module.last().is_some_and(|m| m == "mod") || (module.len() == 1 && matches!(&*module[0], "lib" | "main")) {
        module.pop();
    }
    let krate = owner.or_else(|| crates.iter().position(|c| c.dir == dir)).unwrap_or_else(|| {
        crates.push(Crate { dir, ..Default::default() });
        crates.len() - 1
    });
    (krate, module)
}

pub(super) struct Func<'t> {
    pub at: At<'t>,
    pub name: String,
    /// The type whose `impl` it is in.
    pub owner: Option<String>,
}

/// What a `use` brings in: the name it has here, and its path.
struct Use {
    alias: String,
    path: Names,
}

pub(super) struct Program<'t> {
    files: &'t [File<'t>],
    crates: &'t [Crate],
    names: HashMap<&'t str, usize>,
    pub funcs: Vec<Func<'t>>,
    functions: HashMap<ItemPath, usize>,
    constants: HashMap<ItemPath, At<'t>>,
    structs: HashMap<ItemPath, At<'t>>,
    uses: HashMap<ItemPath, Vec<Use>>,
    modules: HashSet<ItemPath>,
    /// Calls of methods that register something on a router, outside tests.
    pub registrations: Vec<At<'t>>,
}

pub(super) const REGISTERS: [&str; 7] =
    ["route", "route_service", "nest", "nest_service", "merge", "routes", "api_route"];

impl<'t> Program<'t> {
    pub fn new(files: &'t Files<'t>) -> Self {
        let named = |(i, c): (usize, &'t Crate)| Some((c.name.as_deref()?, i));
        let mut program = Program {
            files: &files.all,
            crates: &files.crates,
            names: files.crates.iter().enumerate().filter_map(named).collect(),
            funcs: Vec::new(),
            functions: HashMap::new(),
            constants: HashMap::new(),
            structs: HashMap::new(),
            uses: HashMap::new(),
            modules: HashSet::new(),
            registrations: Vec::new(),
        };
        for (i, file) in files.all.iter().enumerate() {
            for depth in 0..=file.module.len() {
                program.modules.insert((file.krate, file.module[..depth].to_vec()));
            }
            program.declare(i, file.tree.root_node(), &file.module);
        }
        program
    }

    pub fn file(&self, file: usize) -> &'t File<'t> {
        &self.files[file]
    }

    pub fn text(&self, at: At<'t>) -> &'t str {
        &self.files[at.file].text[at.node.byte_range()]
    }

    /// The minor version of the Axum 0.x the file is written for.
    pub fn axum(&self, file: usize) -> Option<u32> {
        self.crates[self.files[file].krate].axum
    }

    fn declare(&mut self, file: usize, top: Node<'t>, module: &[String]) {
        let krate = self.files[file].krate;
        // The module and the type of the `impl` around a node.
        let mut stack = vec![(top, Rc::new((module.to_vec(), None::<String>)))];
        while let Some((node, around)) = stack.pop() {
            let at = At { file, node };
            let mut inside = around.clone();
            let (module, owner) = &*around;
            let name = node.child_by_field_name("name").filter(|_| node.kind().ends_with("_item"));
            let name = name.map(|node| self.text(At { file, node }).to_owned());
            let key = |name: &str| {
                let path = module.iter().cloned().chain(owner.clone()).chain([name.to_owned()]);
                (krate, path.collect::<Names>())
            };
            match (node.kind(), name) {
                ("mod_item" | "function_item", _) if self.is_test(at) => continue,
                ("mod_item", Some(name)) => {
                    let module = [&module[..], &[name]].concat();
                    self.modules.insert((krate, module.clone()));
                    inside = Rc::new((module, None));
                }
                ("impl_item", _) => {
                    let ty = node.child_by_field_name("type").map(|node| self.text(At { file, node }));
                    let ty = ty.map(|t| t.split('<').next().unwrap_or(t).trim().to_owned());
                    inside = Rc::new((module.clone(), ty));
                }
                ("function_item", Some(name)) => {
                    self.functions.insert(key(&name), self.funcs.len());
                    self.funcs.push(Func { at, name, owner: owner.clone() });
                }
                ("const_item" | "static_item", Some(name)) => {
                    if let Some(value) = node.child_by_field_name("value") {
                        self.constants.insert(key(&name), At { file, node: value });
                    }
                }
                ("struct_item", Some(name)) => {
                    self.structs.insert(key(&name), at);
                }
                ("use_declaration", _) => {
                    if let Some(argument) = node.child_by_field_name("argument") {
                        let uses = self.uses.entry((krate, module.clone())).or_default();
                        used(self.files[file].text, argument, &[], uses);
                    }
                    continue;
                }
                ("call_expression", _) => {
                    let callee = node.child_by_field_name("function").filter(|f| f.kind() == "field_expression");
                    let method = callee.and_then(|f| f.child_by_field_name("field"));
                    if method.is_some_and(|node| REGISTERS.contains(&self.text(At { file, node }))) {
                        self.registrations.push(at);
                    }
                }
                _ => {}
            }
            let mut cursor = node.walk();
            stack.extend(node.named_children(&mut cursor).map(|c| (c, inside.clone())));
        }
    }

    /// Whether an attribute makes it part of the tests.
    fn is_test(&self, item: At<'t>) -> bool {
        self.attributes(item).any(|a| {
            let name = a.split(['(', ' ', '=']).next().unwrap_or(a);
            name == "test" || name.ends_with("::test") || (name == "cfg" && a.contains("test") && !a.contains("not("))
        })
    }

    /// What is between the brackets of the attributes above an item.
    pub fn attributes(&self, item: At<'t>) -> impl Iterator<Item = &'t str> + '_ {
        let above = std::iter::successors(item.node.prev_named_sibling(), |n| n.prev_named_sibling());
        above
            .take_while(|n| matches!(n.kind(), "attribute_item" | "line_comment" | "block_comment"))
            .filter(|n| n.kind() == "attribute_item")
            .map(move |node| {
                let text = self.text(At { file: item.file, node });
                text.trim_start_matches(['#', '[']).trim_end_matches(']').trim()
            })
    }

    /// The module an expression is in and the type of the `impl` around it.
    fn scope(&self, at: At<'t>) -> (Names, Option<String>) {
        let (mut inner, mut owner) = (Vec::new(), None);
        let mut node = at.node;
        while let Some(parent) = node.parent() {
            let text = |field| parent.child_by_field_name(field).map(|node| self.text(At { file: at.file, node }));
            match parent.kind() {
                "mod_item" => inner.extend(text("name").map(str::to_owned)),
                "impl_item" if owner.is_none() => {
                    owner = text("type").map(|t| t.split('<').next().unwrap_or(t).trim().to_owned());
                }
                _ => {}
            }
            node = parent;
        }
        let module = self.files[at.file].module.iter().cloned().chain(inner.into_iter().rev()).collect();
        (module, owner)
    }

    /// The item a path written at `at` names, by what `items` has.
    fn find<T>(&self, items: &HashMap<ItemPath, T>, path: &str, at: At<'t>) -> Option<ItemPath> {
        let krate = self.files[at.file].krate;
        let (module, owner) = self.scope(at);
        let mut names = segments(path);
        if let (Some(first), Some(owner)) = (names.first_mut(), owner)
            && first == "Self"
        {
            *first = owner;
        }
        let absolute = self.absolute(krate, &module, &names, true)?;
        if let Some(found) = self.reach(items, absolute.clone()) {
            return Some(found);
        }
        // Behind a `pub use` in a file that was not read: the only one of its name, when the path leads into the project.
        let known =
            names.len() == 1 || self.modules.contains(&(absolute.0, absolute.1.first().cloned().into_iter().collect()));
        let name = names.last().filter(|_| known || absolute.0 != krate)?;
        let mut same = items.keys().filter(|(k, path)| *k == absolute.0 && path.last() == Some(name));
        same.next().filter(|_| same.next().is_none()).cloned()
    }

    /// A path as the crate it leads to sees it.
    fn absolute(&self, krate: usize, module: &[String], names: &[String], imported: bool) -> Option<ItemPath> {
        let (first, rest) = names.split_first()?;
        let within = |module: &[String], rest: &[String]| Some((krate, [module, rest].concat()));
        match first.as_str() {
            "crate" => return within(&[], rest),
            "self" => return within(module, rest),
            "super" => {
                let ups = names.iter().take_while(|n| *n == "super").count();
                return within(&module[..module.len().checked_sub(ups)?], &names[ups..]);
            }
            _ => {}
        }
        let uses = self.uses.get(&(krate, module.to_vec())).filter(|_| imported);
        if let Some(found) = uses.and_then(|u| u.iter().find(|u| u.alias == *first)) {
            return self.absolute(krate, module, &[&found.path[..], rest].concat(), false);
        }
        let child = [module, std::slice::from_ref(first)].concat();
        if let Some(other) = self.names.get(first.as_str())
            && !self.modules.contains(&(krate, child))
        {
            return Some((*other, rest.to_vec()));
        }
        within(module, names)
    }

    /// Follows the `pub use` on the way to an item, the nearest first. Modules that bring in all of one another lead to
    /// the same path in a great many ways: each is followed once.
    fn reach<T>(&self, items: &HashMap<ItemPath, T>, path: ItemPath) -> Option<ItemPath> {
        let mut seen = HashSet::from([path.clone()]);
        let mut paths = vec![path];
        for _ in 0..=MAX_HOPS {
            if let Some(found) = paths.iter().find(|path| items.contains_key(path)) {
                return Some(found.clone());
            }
            let mut next = Vec::new();
            for (krate, names) in &paths {
                for depth in (0..names.len()).rev() {
                    let (module, rest) = names.split_at(depth);
                    // A module of its own goes before what a `*` brings in.
                    let own = depth + 1 < names.len() && self.modules.contains(&(*krate, names[..=depth].to_vec()));
                    for each in self.uses.get(&(*krate, module.to_vec())).into_iter().flatten() {
                        let leads = if each.alias == "*" { !own } else { each.alias == names[depth] };
                        if !leads {
                            continue;
                        }
                        let rest = if each.alias == "*" { rest } else { &rest[1..] };
                        let to = self.absolute(*krate, module, &[&each.path[..], rest].concat(), false);
                        next.extend(to.filter(|to| seen.insert(to.clone())));
                    }
                }
            }
            paths = next;
        }
        None
    }

    pub fn function(&self, path: &str, at: At<'t>) -> Option<usize> {
        self.find(&self.functions, path, at).map(|found| self.functions[&found])
    }

    pub fn constant(&self, path: &str, at: At<'t>) -> Option<At<'t>> {
        self.find(&self.constants, path, at).map(|found| self.constants[&found])
    }

    pub fn structure(&self, path: &str, at: At<'t>) -> Option<At<'t>> {
        self.find(&self.structs, path, at).map(|found| self.structs[&found])
    }

    /// The method `name` of the type around `at`, else the only one of that name in the crate.
    pub fn method(&self, name: &str, at: At<'t>, of_self: bool) -> Option<usize> {
        if of_self && let Some(found) = self.function(&format!("Self::{name}"), at) {
            return Some(found);
        }
        let krate = self.files[at.file].krate;
        let mut same = self
            .funcs
            .iter()
            .enumerate()
            .filter(|(_, f)| f.owner.is_some() && f.name == name && self.files[f.at.file].krate == krate);
        same.next().filter(|_| same.next().is_none()).map(|(i, _)| i)
    }

    /// Whether `Router` at `at` can be Axum's: another crate's is brought in by a `use`.
    pub fn is_axum(&self, path: &str, at: At<'t>) -> bool {
        let names = segments(path);
        let krate = self.files[at.file].krate;
        let uses = self.uses.get(&(krate, self.scope(at).0));
        let found = names.first().and_then(|first| uses?.iter().find(|u| u.alias == *first));
        let origin = found.map_or(names.as_slice(), |u| u.path.as_slice()).first().map_or("", String::as_str);
        let known = ["axum", "utoipa_axum", "aide", "crate", "super", "self"];
        known.contains(&origin) || self.names.contains_key(origin) || (found.is_none() && names.len() == 1)
    }
}

/// `a::b::<T>::c` as its names.
pub(super) fn segments(path: &str) -> Names {
    let (mut plain, mut depth) = (String::new(), 0);
    for c in path.chars() {
        depth += i32::from(c == '<');
        if depth == 0 && !c.is_whitespace() {
            plain.push(c);
        }
        depth -= i32::from(c == '>');
    }
    plain.split("::").filter(|s| !s.is_empty()).map(|s| s.trim_start_matches("r#").to_owned()).collect()
}

/// The names a `use` brings in; one with the alias `*` stands for everything in its path.
fn used(text: &str, node: Node, prefix: &[String], out: &mut Vec<Use>) {
    let of = |node: Node| segments(&text[node.byte_range()]);
    let under = |node: Option<Node>| [prefix, &node.map(of).unwrap_or_default()].concat();
    match node.kind() {
        "use_list" => {
            let mut cursor = node.walk();
            node.named_children(&mut cursor).for_each(|n| used(text, n, prefix, out));
        }
        "scoped_use_list" => {
            if let Some(list) = node.child_by_field_name("list") {
                used(text, list, &under(node.child_by_field_name("path")), out);
            }
        }
        "use_as_clause" => {
            let alias = node.child_by_field_name("alias").map(|a| text[a.byte_range()].to_owned());
            out.extend(alias.map(|alias| Use { alias, path: under(node.child_by_field_name("path")) }));
        }
        "use_wildcard" => out.push(Use { alias: "*".to_owned(), path: under(node.named_child(0)) }),
        "identifier" | "scoped_identifier" | "self" | "crate" => {
            let mut path = under(Some(node));
            // `use users::{self, …}`
            if path.len() > 1 && path.last().is_some_and(|p| p == "self") {
                path.pop();
            }
            out.extend(path.last().cloned().map(|alias| Use { alias, path }));
        }
        _ => {}
    }
}
