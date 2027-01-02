//! Whether the classes jOOQ generated are behind the migrations of their module, or of another that only has migrations:
//! compared by what both say, not by
//! when they were written. In doubt they are not.

use super::config::Filter;
use super::{BUILD_FILES, Index, JooqDifference, Migrations, SOURCES, Table, read, same};
use ide_language::JooqTable;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Folders nested deeper hold no generated classes.
const MAX_DEPTH: usize = 16;

/// A generated class and its file.
type Class = (PathBuf, JooqTable);

/// Whether `path` may be a generated table class: `…/tables/Orders.kt`.
pub(super) fn is_class(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "kt" || e == "java")
        && path.parent().and_then(Path::file_name).is_some_and(|dir| dir == "tables")
}

/// Compares the modules of a project, each once.
pub(super) struct Comparison<'a> {
    index: &'a Index,
    /// The source folders the build reported for a module.
    sources: &'a dyn Fn(&Path) -> Vec<PathBuf>,
    classes: RefCell<HashMap<PathBuf, Rc<Vec<Class>>>>,
}

impl<'a> Comparison<'a> {
    pub(super) fn new(index: &'a Index, sources: &'a dyn Fn(&Path) -> Vec<PathBuf>) -> Self {
        Self { index, sources, classes: RefCell::default() }
    }

    fn classes(&self, module: &Path) -> Rc<Vec<Class>> {
        if let Some(known) = self.classes.borrow().get(module) {
            return known.clone();
        }
        let mut sources = (self.sources)(module);
        sources.extend(SOURCES.iter().map(|s| module.join(s)));
        let mut found = classes(&sources);
        // Those of a module below the folder are its own.
        found
            .retain(|(path, _)| path.ancestors().find(|dir| self.index.contains_key(*dir)).is_none_or(|m| m == module));
        let found = Rc::new(found);
        self.classes.borrow_mut().insert(module.to_path_buf(), found.clone());
        found
    }

    /// The differences that concern a file of `module`, of the project in `root`.
    pub(super) fn of(&self, module: &Path, root: &Path) -> Vec<JooqDifference> {
        let Some((of_migrations, of_classes)) = self.pair(module, root) else { return Vec::new() };
        let Some(migrations) = self.index.get(&of_migrations) else { return Vec::new() };
        if migrations.partial || migrations.tables.is_empty() {
            return Vec::new();
        }
        let mut filter = Filter::default();
        // The generator is configured next to what it writes or what it reads, or above.
        for (name, text) in self.build(&of_classes, root).into_iter().chain(self.build(&of_migrations, root)) {
            filter.read(&name, &text);
        }
        if filter.unknown {
            return Vec::new();
        }
        differences(migrations, &self.classes(&of_classes), &filter)
    }

    /// The build files that may configure a module, by name and text: its own, those above and the conventions it uses.
    fn build(&self, module: &Path, root: &Path) -> Vec<(String, String)> {
        let dirs = module.ancestors().take_while(|dir| dir.starts_with(root));
        let files = dirs.flat_map(|dir| BUILD_FILES.iter().map(|name| ((*name).to_owned(), dir.join(name))));
        let mut found: Vec<_> = files.filter_map(|(name, path)| Some((name, read(&path)?))).collect();
        found.extend(self.index.get(module).into_iter().flat_map(|m| m.conventions.iter().cloned()));
        found
    }

    /// The module with the migrations and the one with the classes, when a file of `module` is in one of them. Two
    /// modules belong together when no other could be meant.
    fn pair(&self, module: &Path, root: &Path) -> Option<(PathBuf, PathBuf)> {
        let migrates = |m: &Path| self.index.get(m).is_some_and(|m| !m.tables.is_empty());
        let has_classes = |m: &Path| !self.classes(m).is_empty();
        let own = module.to_path_buf();
        match (migrates(module), has_classes(module)) {
            (true, true) => Some((own.clone(), own)),
            (false, false) => None,
            (true, false) => {
                let classes = self.other(module, root, &|m| !migrates(m) && has_classes(m))?;
                let back = self.other(&classes, root, &|m| migrates(m) && !has_classes(m))?;
                (back == own).then_some((own, classes))
            }
            (false, true) => {
                let migrations = self.other(module, root, &|m| migrates(m) && !has_classes(m))?;
                let back = self.other(&migrations, root, &|m| !migrates(m) && has_classes(m))?;
                (back == own).then_some((migrations, own))
            }
        }
    }

    /// The only other module that `fits`; of several the only one that names `module` in its build or is named there.
    fn other(&self, module: &Path, root: &Path, fits: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
        let near = self.index.keys().filter(|m| m.starts_with(root) && *m != module);
        let found: Vec<&PathBuf> = near.filter(|m| fits(m)).collect();
        if let [one] = found[..] {
            return Some(one.clone());
        }
        let text = |m: &Path| BUILD_FILES.iter().filter_map(|name| read(&m.join(name))).collect::<String>();
        let own = text(module);
        let named = found.into_iter().filter(|m| names(&own, m, root) || names(&text(m), module, root));
        let named: Vec<&PathBuf> = named.collect();
        let [one] = named[..] else { return None };
        Some(one.clone())
    }
}

/// Whether the text of a build file names a module: `:db:migrations`, `projects.db.migrations` or its folder.
fn names(text: &str, module: &Path, root: &Path) -> bool {
    let Ok(relative) = module.strip_prefix(root) else { return false };
    let parts: Vec<_> = relative.iter().map(|p| p.to_string_lossy()).collect();
    if parts.is_empty() {
        return false;
    }
    let accessor = |part: &str| {
        let mut words = part.split(['-', '_']);
        let first = words.next().unwrap_or_default().to_owned();
        words.fold(first, |out, word| {
            let mut chars = word.chars();
            let upper: String = chars.next().into_iter().flat_map(char::to_uppercase).collect();
            out + &upper + chars.as_str()
        })
    };
    let dotted = parts.iter().map(|p| accessor(p)).collect::<Vec<_>>().join(".");
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
    let whole = |name: &str| {
        text.match_indices(name).any(|(at, _)| {
            let after = text[at + name.len()..].chars().next();
            let before = text[..at].chars().next_back();
            !after.is_some_and(|c| word(c) || c == ':' || c == '.') && !before.is_some_and(word)
        })
    };
    whole(&format!(":{}", parts.join(":")))
        || whole(&format!("projects.{dotted}"))
        || whole(&format!("<artifactId>{}</artifactId>", parts[parts.len() - 1]))
        || in_path(text, &format!("{}/", parts.join("/")))
}

/// Whether a path in `text` leads to `folder` of the project: `../db/`, `$rootDir/db/`, but not `stock/db/`.
fn in_path(text: &str, folder: &str) -> bool {
    text.match_indices(folder).any(|(at, _)| {
        let Some(before) = text[..at].strip_suffix('/') else {
            return !text[..at].ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'));
        };
        let above = before.rsplit(['/', '"', '\'', ' ']).next().unwrap_or_default();
        above.starts_with('$') || matches!(above, "." | "..") || above.ends_with('}')
    })
}

/// The generated table classes in the source folders.
fn classes(sources: &[PathBuf]) -> Vec<Class> {
    fn walk(dir: &Path, depth: usize, found: &mut BTreeSet<PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() && depth < MAX_DEPTH => walk(&path, depth + 1, found),
                Ok(kind) if kind.is_file() && is_class(&path) => {
                    found.insert(path);
                }
                _ => {}
            }
        }
    }
    let mut files = BTreeSet::new();
    sources.iter().for_each(|dir| walk(dir, 0, &mut files));
    let class = |path: PathBuf| {
        let text = read(&path)?;
        let class = ide_language::jooq_table(&text)?;
        // Every column of the class was understood.
        (text.matches("createField(").count() == class.columns.len()).then_some((path, class))
    };
    files.into_iter().filter_map(class).collect()
}

/// The only one of `all` called `name`.
fn only<'a, T>(all: impl Iterator<Item = &'a T>, called: impl Fn(&T) -> &str, name: &str) -> Option<&'a T> {
    let mut found = all.filter(|t| same(called(t), name));
    found.next().filter(|_| found.next().is_none())
}

fn now(names: &[String]) -> &str {
    names.last().map_or("", String::as_str)
}

fn differences(migrations: &Migrations, classes: &[Class], filter: &Filter) -> Vec<JooqDifference> {
    let class_of = |name: &str| only(classes.iter(), |c| &c.1.name, name);
    let has_class = |name: &str| classes.iter().any(|c| same(&c.1.name, name));
    let live: Vec<&Table> = migrations.tables.iter().filter(|t| !t.dropped).collect();
    // One of several tables of a name could be in any schema.
    let tables = || {
        let single = |t: &&&Table| live.iter().filter(|o| same(now(&o.names), now(&t.names))).count() == 1;
        live.iter().filter(|t| !t.view && migrations.is_sure(t)).filter(single).copied()
    };
    let generated: Vec<(&Table, &Class)> =
        tables().filter_map(|t| Some((t, class_of(now(&t.names))?))).filter(|(_, c)| !c.1.columns.is_empty()).collect();
    let has_column = |class: &JooqTable, name: &str| class.columns.iter().any(|(_, c)| same(c, name));

    let mut found = Vec::new();
    let mut newest = None;
    for (table, (path, class)) in &generated {
        newest = newest.max(table.made);
        let mut add = |column: &str, missing: bool, since: &Option<super::JooqMigration>| {
            let Some(migration) = since.clone() else { return };
            let (table, class) = (class.name.clone(), Some(path.clone().into()));
            found.push(JooqDifference { table, column: Some(column.to_owned()), missing, migration, class });
        };
        for column in table.columns.iter().filter(|c| !c.dropped) {
            if has_column(class, now(&column.names)) {
                newest = newest.max(Some(column.made));
            } else {
                add(now(&column.names), true, &column.since);
            }
        }
        for column in table.columns.iter().filter(|c| c.dropped) {
            let again = |name: &str| table.columns.iter().any(|c| !c.dropped && same(now(&c.names), name));
            let left = column.names.iter().rev().find(|n| has_column(class, n) && !again(n));
            if let Some(left) = left {
                add(left, false, &column.since);
            }
        }
    }

    let in_use = |name: &str| live.iter().any(|t| same(now(&t.names), name));
    for table in tables() {
        let name = now(&table.names);
        let schema = table.schema.as_deref();
        if has_class(name) || !filter.takes(schema, name) {
            continue;
        }
        let former = table.names.iter().rev().skip(1).filter(|n| !in_use(n)).find_map(|n| class_of(n));
        // Tables left out of the generation are known by newer ones that are in it.
        let new = !generated.is_empty() && table.made > newest;
        let neighbours = generated.iter().any(|(t, _)| t.schema == table.schema);
        if let Some(migration) = table.since.clone()
            && (former.is_some() || new && neighbours)
        {
            let class = former.map(|(path, _)| path.clone().into());
            found.push(JooqDifference { table: name.to_owned(), column: None, missing: true, migration, class });
        }
    }
    for table in migrations.tables.iter().filter(|t| t.dropped && !t.view && t.made.is_some() && migrations.is_sure(t))
    {
        let name = now(&table.names);
        if let Some((path, class)) = class_of(name).filter(|_| !in_use(name))
            && let Some(migration) = table.since.clone()
            && !found.iter().any(|d| same(&d.table, name))
        {
            let (table, path) = (class.name.clone(), Some(path.clone().into()));
            found.push(JooqDifference { table, column: None, missing: false, migration, class: path });
        }
    }
    found
}

#[cfg(test)]
#[path = "stale_tests.rs"]
mod tests;
