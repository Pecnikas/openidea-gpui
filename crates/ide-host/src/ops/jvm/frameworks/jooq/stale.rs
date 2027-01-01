//! Whether the classes jOOQ generated are behind the migrations of their module: compared by what both say, not by
//! when they were written. In doubt they are not.

use super::config::Filter;
use super::{BUILD_FILES, JooqDifference, Migrations, SOURCES, Table, read, same};
use ide_language::JooqTable;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Folders nested deeper hold no generated classes.
const MAX_DEPTH: usize = 16;

/// A generated class and its file.
type Class = (PathBuf, JooqTable);

/// Whether `path` may be a generated table class: `…/tables/Orders.kt`.
pub(super) fn is_class(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "kt" || e == "java")
        && path.parent().and_then(Path::file_name).is_some_and(|dir| dir == "tables")
}

/// The differences of the module in `module`; `sources` are the source folders its build reported.
pub(super) fn check(
    migrations: &Migrations,
    module: &Path,
    root: &Path,
    mut sources: Vec<PathBuf>,
) -> Vec<JooqDifference> {
    if migrations.partial || migrations.tables.is_empty() {
        return Vec::new();
    }
    let mut filter = Filter::default();
    // The module's own build file and those above it, which may configure it too.
    for dir in module.ancestors().take_while(|dir| dir.starts_with(root)) {
        for name in BUILD_FILES {
            if let Some(text) = read(&dir.join(name)) {
                filter.read(name, &text);
            }
        }
    }
    if filter.unknown {
        return Vec::new();
    }
    sources.extend(SOURCES.iter().map(|s| module.join(s)));
    differences(migrations, &classes(&sources), &filter)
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
        live.iter().filter(|t| !t.view).filter(single).copied()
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
    for table in migrations.tables.iter().filter(|t| t.dropped && !t.view && t.made.is_some()) {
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
