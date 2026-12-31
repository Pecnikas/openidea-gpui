//! The Flyway migrations behind jOOQ's generated names: which files created a table or column, and which changed it
//! since. The migrations of a project are read once, and again after one of them changes.

use crate::{Host, Project};
use ide_build::gradle::ReportedProject;
use ide_command::command;
use ide_core::{IdeResult, IpcPath, Pos};
use ide_db::DbDriver;
use ide_language::sqlddl::{self, ColumnChange, TableChange, TableName};
use ide_language::{JooqName, JooqReference, JooqTable};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{self, AtomicUsize};
use std::sync::{Arc, LazyLock, Mutex};

/// A bigger file holds data, not the definition of a table.
const MAX_FILE_BYTES: u64 = 4 << 20;
const BUILD_FILES: &[&str] = &["pom.xml", "build.gradle", "build.gradle.kts"];
/// Where generated classes usually are, for a build that has not been synced.
const SOURCES: &[&str] =
    &["build/generated-sources/jooq", "build/generated-src/jooq/main", "src/main/kotlin", "src/main/java"];

/// A statement of a migration that made or changed what was asked for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct JooqMigration {
    pub path: IpcPath,
    /// Where the statement names the table or column.
    pub pos: Pos,
    /// The text of that line.
    pub text: String,
}

/// The tables of the migrations of each module.
type Index = BTreeMap<PathBuf, Vec<Table>>;

type Cache = Mutex<HashMap<PathBuf, Arc<Index>>>;
static CACHE: LazyLock<Cache> = LazyLock::new(Default::default);
/// Bumped on every invalidation, so a scan that raced with a file change is not stored.
static EPOCH: AtomicUsize = AtomicUsize::new(0);

/// Files that came, went or changed: the migrations are read again when one or the module of one may be among them.
pub(crate) fn files_changed<'a>(root: &Path, changed: impl IntoIterator<Item = &'a PathBuf>) {
    let matters = |path: &PathBuf| match path.extension().and_then(|e| e.to_str()) {
        Some(extension) => extension == "sql" || path.file_name().is_some_and(is_build_file),
        // A folder.
        None => true,
    };
    if changed.into_iter().any(matters) {
        EPOCH.fetch_add(1, atomic::Ordering::SeqCst);
        if let Ok(mut cache) = CACHE.lock() {
            cache.remove(root);
        }
    }
}

fn is_build_file(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|n| BUILD_FILES.contains(&n))
}

/// The order Flyway applies migrations in: versions by their numbers, then the repeatable ones by description.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Order {
    Version(Vec<u64>, String),
    Repeatable(String),
}

/// The place of a migration by its file name; `None` for undo migrations and other files.
fn order_of(name: &str) -> Option<Order> {
    let stem = name.strip_suffix(".sql")?;
    let (prefix, rest) = stem.split_at_checked(1)?;
    let (version, description) = rest.split_once("__").unwrap_or((rest, ""));
    match prefix {
        // A baseline stands for the versions up to its own.
        "V" | "B" => {
            let numbers: Option<Vec<u64>> = version.split(['.', '_']).map(|n| n.parse().ok()).collect();
            let mut numbers = numbers?;
            while numbers.last() == Some(&0) {
                numbers.pop();
            }
            Some(Order::Version(numbers, description.to_owned()))
        }
        "R" if version.is_empty() && !description.is_empty() => Some(Order::Repeatable(description.to_owned())),
        _ => None,
    }
}

/// Whether `path` is below a folder `db/migration`, Flyway's default location.
fn in_migrations(path: &Path) -> bool {
    let parts: Vec<_> = path.parent().into_iter().flatten().collect();
    parts.windows(2).any(|w| w[0] == "db" && w[1] == "migration")
}

/// A table through its history: the names it had, the current one last, and the statements about it in order.
#[derive(Clone, Debug, Default)]
struct Table {
    schema: Option<String>,
    names: Vec<String>,
    dropped: bool,
    columns: Vec<Named>,
    places: Vec<JooqMigration>,
}

#[derive(Clone, Debug, Default)]
struct Named {
    names: Vec<String>,
    dropped: bool,
    places: Vec<JooqMigration>,
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || a.to_lowercase() == b.to_lowercase()
}

/// PostgreSQL's `public` is where unqualified names go.
fn same_schema(a: Option<&str>, b: Option<&str>) -> bool {
    same(a.unwrap_or("public"), b.unwrap_or("public"))
}

/// The table a statement means: the one with its schema, else the only one of its name.
fn table_of<'a>(tables: &'a mut [Table], name: &TableName) -> Option<&'a mut Table> {
    let found: Vec<usize> = (0..tables.len())
        .filter(|&i| !tables[i].dropped && tables[i].names.last().is_some_and(|n| same(n, &name.name)))
        .collect();
    let exact = found.iter().find(|&&i| same_schema(tables[i].schema.as_deref(), name.schema.as_deref()));
    let lenient = || {
        let [one] = found[..] else { return None };
        (name.schema.is_none() || tables[one].schema.is_none()).then_some(one)
    };
    let at = exact.copied().or_else(lenient)?;
    Some(&mut tables[at])
}

fn column_of<'a>(table: &'a mut Table, name: &str) -> &'a mut Named {
    let known = |c: &Named| !c.dropped && c.names.last().is_some_and(|n| same(n, name));
    let at = table.columns.iter().position(known).unwrap_or_else(|| {
        table.columns.push(Named { names: vec![name.to_owned()], ..Default::default() });
        table.columns.len() - 1
    });
    &mut table.columns[at]
}

/// Applies the statements of the migration `path` to `tables`.
fn apply(tables: &mut Vec<Table>, path: &Path, text: &str) {
    let text = text.replace("\r\n", "\n");
    let mysql = text.contains('`') || text.to_ascii_lowercase().contains("engine=");
    let driver = if mysql { DbDriver::Mysql } else { DbDriver::Postgres };
    let lines = ide_text::Document::new(&text);
    for statement in ide_db::split::split(&text, driver) {
        let base = lines.offset_to_byte(statement.from);
        let place = |at: usize| {
            let pos = lines.byte_to_pos(base + at);
            let line = text.lines().nth(pos.line as usize).unwrap_or_default().trim();
            JooqMigration { path: path.to_path_buf().into(), pos, text: line.to_owned() }
        };
        for ddl in sqlddl::table_changes(&statement.text) {
            let schema = ddl.table.schema.as_deref();
            // A second table of a name in another schema is a table of its own.
            let creates = matches!(ddl.change, TableChange::Create(_));
            let known =
                table_of(tables, &ddl.table).is_some_and(|t| !creates || same_schema(t.schema.as_deref(), schema));
            if !known {
                // The statement that created it may be one that can't be read.
                let names = vec![ddl.table.name.clone()];
                tables.push(Table { schema: ddl.table.schema.clone(), names, ..Default::default() });
            }
            let Some(table) = table_of(tables, &ddl.table) else { continue };
            table.places.push(place(ddl.at));
            match ddl.change {
                TableChange::Create(columns) => {
                    for column in columns {
                        column_of(table, &column.name).places.push(place(column.at));
                    }
                }
                TableChange::Drop => table.dropped = true,
                TableChange::Rename(to) => table.names.push(to.name),
                TableChange::Alter(changes) => {
                    for (column, change) in changes {
                        let named = column_of(table, &column.name);
                        named.places.push(place(column.at));
                        match change {
                            ColumnChange::Add | ColumnChange::Alter => {}
                            ColumnChange::Drop => named.dropped = true,
                            ColumnChange::Rename(to) => named.names.push(to),
                        }
                    }
                }
            }
        }
    }
}

/// Reads the migrations under `roots`; `modules` are the folders of the projects the build reported.
fn read_index(roots: &[(PathBuf, Vec<String>)], modules: &[PathBuf]) -> Index {
    let found: Mutex<Vec<(PathBuf, Order, PathBuf)>> = Mutex::default();
    for (root, excludes) in roots {
        ide_vfs::walk_files(root, excludes, |path| {
            let order = path.file_name().and_then(|n| n.to_str()).and_then(order_of);
            if let Some(order) = order
                && in_migrations(path.strip_prefix(root).unwrap_or(path))
                && let Ok(mut found) = found.lock()
            {
                found.push((module_of(path, root, modules), order, path.to_path_buf()));
            }
        });
    }
    let mut found = found.into_inner().unwrap_or_default();
    found.sort();
    found.dedup();
    let mut index = Index::new();
    for (module, _, path) in found {
        if let Some(text) = read(&path) {
            apply(index.entry(module).or_default(), &path, &text);
        }
    }
    index
}

fn read(path: &Path) -> Option<String> {
    std::fs::metadata(path).ok().filter(|m| m.len() <= MAX_FILE_BYTES)?;
    std::fs::read_to_string(path).ok()
}

/// The folder of the module of `path`: the nearest one the build reported or with a build file, else `root`.
fn module_of(path: &Path, root: &Path, modules: &[PathBuf]) -> PathBuf {
    let own = path.ancestors().skip(1).take_while(|dir| dir.starts_with(root));
    let mut own =
        own.filter(|dir| modules.iter().any(|m| m == dir) || BUILD_FILES.iter().any(|f| dir.join(f).is_file()));
    own.next().unwrap_or(root).to_path_buf()
}

/// A table or column by the names the database gives it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Query {
    schema: Option<String>,
    /// None: the column of any table.
    table: Option<String>,
    column: Option<String>,
}

/// The ones of `all` called `name` now; else those that were before, for classes generated earlier.
fn called<'a, T>(all: &'a [T], names: impl Fn(&T) -> &[String], name: &str) -> Vec<&'a T> {
    let now: Vec<&T> = all.iter().filter(|t| names(t).last().is_some_and(|n| same(n, name))).collect();
    if now.is_empty() { all.iter().filter(|t| names(t).iter().any(|n| same(n, name))).collect() } else { now }
}

/// Those still there; the last of those dropped when none is.
fn kept<'a, T>(all: Vec<&'a T>, dropped: impl Fn(&T) -> bool) -> Vec<&'a T> {
    if all.iter().any(|t| !dropped(t)) {
        return all.into_iter().filter(|t| !dropped(t)).collect();
    }
    all.last().copied().into_iter().collect()
}

fn places(tables: &[Table], query: &Query) -> Vec<JooqMigration> {
    let mut found: Vec<&Table> = match &query.table {
        Some(table) => kept(called(tables, |t| &t.names, table), |t| t.dropped),
        None => tables.iter().filter(|t| !t.dropped).collect(),
    };
    if let Some(schema) = &query.schema
        && found.iter().any(|t| same_schema(t.schema.as_deref(), Some(schema)))
    {
        found.retain(|t| same_schema(t.schema.as_deref(), Some(schema)));
    }
    let Some(column) = &query.column else { return found.iter().flat_map(|t| t.places.clone()).collect() };
    let columns = found.iter().flat_map(|t| kept(called(&t.columns, |c| &c.names, column), |c| c.dropped));
    columns.flat_map(|c| c.places.clone()).collect()
}

/// What `queries` find: the first that finds anything in one of `modules`, else in the whole project.
fn find(index: &Index, modules: &[PathBuf], queries: &[Query]) -> Vec<JooqMigration> {
    let own: Vec<&Vec<Table>> = index.iter().filter(|(m, _)| modules.contains(m)).map(|(_, t)| t).collect();
    let all: Vec<&Vec<Table>> = index.values().collect();
    [own, all]
        .iter()
        .flat_map(|tables| queries.iter().map(move |q| tables.iter().flat_map(|t| places(t, q)).collect::<Vec<_>>()))
        .find(|found| !found.is_empty())
        .unwrap_or_default()
}

/// The generated classes of `table` in the packages, each with its source folder.
fn generated(sources: &[PathBuf], packages: &[String], table: &str) -> Vec<(PathBuf, JooqTable)> {
    let mut found: Vec<(PathBuf, JooqTable)> = Vec::new();
    for source in sources {
        for package in packages {
            let dir = package.split('.').fold(source.clone(), |dir, part| dir.join(part)).join("tables");
            let Ok(entries) = std::fs::read_dir(dir) else { continue };
            for path in entries.flatten().map(|e| e.path()) {
                let class = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
                let source_file = path.extension().is_some_and(|e| e == "kt" || e == "java");
                if source_file
                    && ide_language::is_jooq_table_class(class, table)
                    && let Some(read) = read(&path).as_deref().and_then(ide_language::jooq_table)
                {
                    found.push((source.clone(), read));
                }
            }
        }
    }
    found
}

/// The database names behind `reference`, best first, and the modules its generated classes are in.
fn resolve(reference: &JooqReference, sources: &[PathBuf]) -> (Vec<Query>, Vec<PathBuf>) {
    match reference {
        JooqReference::Generated { packages, table, column } => {
            let classes = generated(sources, packages, table);
            if classes.is_empty() {
                let query = Query { table: Some(table.clone()), column: column.clone(), ..Default::default() };
                return (vec![query], Vec::new());
            }
            let mut queries = Vec::new();
            let mut folders = Vec::new();
            for (source, class) in classes {
                let column = match column {
                    // A member that is no column, such as `as`.
                    Some(member) => match class.columns.iter().find(|(m, _)| m == member) {
                        Some((_, name)) => Some(name.clone()),
                        None => continue,
                    },
                    None => None,
                };
                let query = Query { schema: class.schema, table: Some(class.name), column };
                if !queries.contains(&query) {
                    queries.push(query);
                }
                folders.push(source);
            }
            (queries, folders)
        }
        JooqReference::Named { parts, kind } => {
            let part = |back: usize| parts.len().checked_sub(back).map(|i| parts[i].clone());
            let table = Query { schema: part(2), table: part(1), column: None };
            let column = Query { schema: part(3), table: part(2), column: part(1) };
            let queries = match kind {
                JooqName::Table => vec![table],
                JooqName::Column => vec![column],
                JooqName::Unknown => vec![table, column],
            };
            (queries, Vec::new())
        }
    }
}

async fn index(host: &Host, project: Arc<Project>, modules: Vec<PathBuf>) -> IdeResult<Arc<Index>> {
    let root = project.root.clone();
    if let Some(found) = CACHE.lock().ok().and_then(|c| c.get(&root).cloned()) {
        return Ok(found);
    }
    let epoch = EPOCH.load(atomic::Ordering::SeqCst);
    let found = host
        .blocking(move || {
            let roots = std::iter::once(project.root.clone()).chain(project.content_roots());
            let roots: Vec<_> = roots.map(|r| (r.clone(), project.search_excludes_in(&r))).collect();
            Ok(Arc::new(read_index(&roots, &modules)))
        })
        .await?;
    if let Ok(mut cache) = CACHE.lock()
        && EPOCH.load(atomic::Ordering::SeqCst) == epoch
    {
        cache.insert(root, found.clone());
    }
    Ok(found)
}

/// The migrations of the jOOQ table or column at `at` in the Kotlin file `path`: the one that created it first, then
/// those that changed it, in Flyway's order. Of the file's module, or of the others when that has none.
#[command(trust = trusted)]
pub async fn jooq_migrations(
    host: &Host,
    window: &str,
    path: IpcPath,
    text: String,
    at: Pos,
) -> IdeResult<Vec<JooqMigration>> {
    let project = host.project(window)?;
    let syntax = host.syntax();
    let read = host.blocking(move || {
        let text = text.replace("\r\n", "\n");
        let caret = ide_text::Document::new(&text).pos_to_byte(at);
        Ok(syntax.jooq_reference(&text, caret))
    });
    let Some(reference) = read.await? else { return Ok(Vec::new()) };
    let builds = project.clone();
    let reported: Vec<ReportedProject> = host
        .blocking(move || {
            let settings = builds.settings.effective();
            let gradle = &settings.languages.java.gradle;
            Ok(ide_build::reported_gradle_projects(&builds.root, &builds.build_cache_dir(), gradle))
        })
        .await?;
    let modules: Vec<PathBuf> = reported.iter().map(|p| PathBuf::from(&p.dir)).collect();
    let index = index(host, project.clone(), modules.clone()).await?;
    host.blocking(move || {
        let roots: Vec<PathBuf> = std::iter::once(project.root.clone()).chain(project.content_roots()).collect();
        let module = |path: &Path| {
            let root = roots.iter().filter(|r| path.starts_with(r)).max_by_key(|r| r.components().count());
            root.map(|root| module_of(path, root, &modules))
        };
        let own = module(&path.0);
        let mut sources: Vec<PathBuf> =
            reported.iter().flat_map(|p| p.source_sets.iter().flat_map(|s| s.src.iter().map(PathBuf::from))).collect();
        if sources.is_empty() {
            sources = own.iter().flat_map(|m| SOURCES.iter().map(|s| m.join(s))).collect();
        }
        // The classes of the file's own module before those of another with the same package.
        sources.sort_by_key(|s| match &own {
            Some(own) if s.starts_with(own) => Ordering::Less,
            _ => Ordering::Equal,
        });
        let (queries, folders) = resolve(&reference, &sources);
        let mut near: Vec<PathBuf> = folders.iter().filter_map(|f| module(f)).collect();
        near.extend(own);
        Ok(find(&index, &near, &queries))
    })
    .await
}

ide_command::domain!(jooq: jooq_migrations);

#[cfg(test)]
#[path = "jooq_tests.rs"]
mod tests;
