//! The Flyway migrations behind jOOQ's generated names: which files created a table or column, and which changed it
//! since. The migrations of a project are read once, and again after one of them changes. `stale` compares them with
//! the generated classes.

mod config;
mod conventions;
mod stale;

use crate::{Host, Project};
use ide_build::gradle::ReportedProject;
use ide_command::command;
use ide_core::{IdeResult, IpcPath, Pos};
use ide_db::DbDriver;
use ide_language::sqlddl::{self, ColumnChange, Reading, TableChange, TableName};
use ide_language::{JooqName, JooqReference, JooqTable};
use serde::{Deserialize, Serialize};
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JooqMigration {
    pub path: IpcPath,
    /// Where the statement names the table or column.
    pub pos: Pos,
    /// The text of that line.
    pub text: String,
}

/// A table or column by its names in the database.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JooqDbName {
    pub schema: Option<String>,
    pub table: String,
    pub column: Option<String>,
}

/// A table or column that the generated classes and the migrations do not agree on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JooqDifference {
    pub table: String,
    pub column: Option<String>,
    /// Not generated yet; otherwise it was dropped and the classes still have it.
    pub missing: bool,
    /// The statement the classes are behind.
    pub migration: JooqMigration,
    /// The generated class of the table.
    pub class: Option<IpcPath>,
}

/// The migrations of a module, read in Flyway's order.
#[derive(Debug, Default)]
struct Migrations {
    tables: Vec<Table>,
    /// Something changed tables in a way that was not read: the tables are no complete account.
    partial: bool,
    /// Statements that were not read whole but only change tables they name.
    unread: Vec<String>,
    /// What the build takes from elsewhere for the module: convention plugins and applied scripts, by name and text.
    conventions: Vec<(String, String)>,
}

impl Migrations {
    /// Whether the table is as the migrations say, whatever else was not read.
    fn is_sure(&self, table: &Table) -> bool {
        !table.names.iter().any(|name| self.unread.iter().any(|text| text.contains(&name.to_lowercase())))
    }
}

/// The migrations of each module.
type Index = BTreeMap<PathBuf, Migrations>;

/// What decides which files are read and which module each belongs to, besides the files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Layout {
    /// The folders of the project, each with what is excluded in it.
    roots: Vec<(PathBuf, Vec<String>)>,
    /// The folders of the projects the build reported.
    modules: Vec<PathBuf>,
}

impl Layout {
    fn of(project: &Project, modules: Vec<PathBuf>) -> Self {
        let roots = std::iter::once(project.root.clone()).chain(project.content_roots());
        Self { roots: roots.map(|r| (r.clone(), project.search_excludes_in(&r))).collect(), modules }
    }

    fn read(&self, unsaved: &HashMap<PathBuf, String>) -> Index {
        read_index(&self.roots, &self.modules, unsaved)
    }
}

/// By the folder of the project: its migrations, and the layout they were read with.
type Cache = Mutex<HashMap<PathBuf, (Layout, Arc<Index>)>>;
static CACHE: LazyLock<Cache> = LazyLock::new(Default::default);
/// Bumped on every invalidation, so a scan that raced with a file change is not stored.
static EPOCH: AtomicUsize = AtomicUsize::new(0);

/// Files that came, went or changed: the migrations are read again when one or the module of one may be among them.
pub(crate) fn files_changed<'a>(root: &Path, changed: impl IntoIterator<Item = &'a PathBuf>) {
    let matters = |path: &PathBuf| match path.extension().and_then(|e| e.to_str()) {
        Some(extension) => {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            extension == "sql"
                || is_build_file(name)
                || config::is_config(name)
                || is_code_migration(path)
                || conventions::is_convention(path)
        }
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

fn is_build_file(name: &str) -> bool {
    BUILD_FILES.contains(&name)
}

/// A migration written in Kotlin or Java, `V2__fill.kt`, wherever its package is.
fn is_code_migration(path: &Path) -> bool {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
    path.extension().is_some_and(|e| e == "kt" || e == "java")
        && stem.contains("__")
        && order_of(&format!("{stem}.sql")).is_some()
}

/// The order Flyway applies migrations in: versions by their numbers, then the repeatable ones by description.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Order {
    Version(Vec<u64>, String),
    Repeatable(String),
}

impl Order {
    /// Without the description of a version, which Flyway knows by its numbers alone.
    fn numbered(self) -> Self {
        match self {
            Order::Version(numbers, _) => Order::Version(numbers, String::new()),
            repeatable => repeatable,
        }
    }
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

/// Whether `path` is below a folder that ends with `folder`.
fn in_folder<S: AsRef<str>>(path: &Path, folder: &[S]) -> bool {
    let parts: Vec<_> = path.parent().into_iter().flatten().collect();
    parts.windows(folder.len()).any(|w| w.iter().zip(folder).all(|(a, b)| a.to_str() == Some(b.as_ref())))
}

/// Whether `path` is in the test sources of its module.
fn in_tests(path: &Path) -> bool {
    let parts: Vec<_> = path.iter().map(|p| p.to_string_lossy().to_lowercase()).collect();
    parts.windows(2).any(|w| w[0] == "src" && w[1].contains("test"))
}

/// Where migrations are, by the configuration of each module.
#[derive(Default)]
struct Places {
    by_module: HashMap<PathBuf, config::Locations>,
}

impl Places {
    /// Whether `path` is a migration: in a location its module configures, else in Flyway's default one or a resource
    /// folder that another module configures.
    fn has(&self, path: &Path, root: &Path, module: &Path) -> bool {
        let rel = path.strip_prefix(root).unwrap_or(path);
        let at = |location: &config::Location| match location {
            config::Location::Classpath(parts) => in_folder(rel, parts),
            config::Location::Folder(parts) => [module, root]
                .iter()
                .any(|dir| path.starts_with(parts.iter().fold(dir.to_path_buf(), |dir, part| dir.join(part)))),
        };
        match self.by_module.get(module).map(|l| &l.known).filter(|known| !known.is_empty()) {
            Some(own) => own.iter().any(at),
            None => {
                let shared = self.by_module.values().flat_map(|l| &l.known);
                in_folder(rel, &["db", "migration"])
                    || shared.filter(|l| matches!(l, config::Location::Classpath(_))).any(at)
            }
        }
    }
}

/// A table through its history: the names it had, the current one last, and the statements about it in order.
#[derive(Clone, Debug, Default)]
struct Table {
    schema: Option<String>,
    names: Vec<String>,
    dropped: bool,
    columns: Vec<Named>,
    places: Vec<JooqMigration>,
    /// The number of the migration that created it, when one did.
    made: Option<usize>,
    /// Its columns are not told.
    view: bool,
    /// What gave it its name, or dropped it.
    since: Option<JooqMigration>,
}

#[derive(Clone, Debug, Default)]
struct Named {
    names: Vec<String>,
    dropped: bool,
    places: Vec<JooqMigration>,
    /// The number of the migration that gave it its name.
    made: usize,
    /// What gave it its name, or dropped it.
    since: Option<JooqMigration>,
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

/// Applies the statements of the migration `path`, the one with this `number`, to `tables`; false when they do more
/// than was read, except to the tables that the statements in `unread` name.
fn apply(tables: &mut Vec<Table>, unread: &mut Vec<String>, path: &Path, number: usize, text: &str) -> bool {
    let mut whole = true;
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
        match sqlddl::reading(&statement.text) {
            Reading::Whole => {}
            Reading::Temporary => continue,
            Reading::Partial if sqlddl::names_what_it_changes(&statement.text) => {
                unread.push(statement.text.to_lowercase());
            }
            Reading::Partial => whole = false,
        }
        for ddl in sqlddl::table_changes(&statement.text) {
            let schema = ddl.table.schema.as_deref();
            // A second table of a name in another schema is a table of its own.
            let creates = matches!(ddl.change, TableChange::Create(_));
            let known =
                table_of(tables, &ddl.table).is_some_and(|t| !creates || same_schema(t.schema.as_deref(), schema));
            // `if not exists` of one that does: which columns it has is not told.
            if creates && known && !matches!(&ddl.change, TableChange::Create(columns) if columns.is_empty()) {
                unread.push(ddl.table.name.to_lowercase());
            }
            if !known {
                // The statement that created it may be one that can't be read.
                let names = vec![ddl.table.name.clone()];
                tables.push(Table { schema: ddl.table.schema.clone(), names, ..Default::default() });
            }
            let Some(table) = table_of(tables, &ddl.table) else { continue };
            let here = place(ddl.at);
            table.places.push(here.clone());
            match ddl.change {
                TableChange::Create(columns) => {
                    table.made = Some(number);
                    table.view = columns.is_empty();
                    table.since = Some(here);
                    for column in columns {
                        let named = column_of(table, &column.name);
                        named.places.push(place(column.at));
                        (named.made, named.since) = (number, Some(place(column.at)));
                    }
                }
                TableChange::Drop => {
                    table.dropped = true;
                    table.since = Some(here);
                }
                TableChange::Rename(to) => {
                    table.names.push(to.name);
                    table.since = Some(here);
                }
                TableChange::Alter(changes) => {
                    for (column, change) in changes {
                        let named = column_of(table, &column.name);
                        named.places.push(place(column.at));
                        if change != ColumnChange::Alter {
                            (named.made, named.since) = (number, Some(place(column.at)));
                        }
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
    whole
}

/// Reads the migrations under `roots`, those of `unsaved` from there; `modules` are the folders of the projects the
/// build reported.
fn read_index(roots: &[(PathBuf, Vec<String>)], modules: &[PathBuf], unsaved: &HashMap<PathBuf, String>) -> Index {
    let found: Mutex<Vec<(PathBuf, PathBuf)>> = Mutex::default();
    for (root, excludes) in roots {
        ide_vfs::walk_files(root, excludes, |path| {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let ours = order_of(name).is_some() || is_build_file(name) || config::is_config(name);
            if (ours || is_code_migration(path) || conventions::is_convention(path))
                && let Ok(mut found) = found.lock()
            {
                found.push((root.clone(), path.to_path_buf()));
            }
        });
    }
    let found = found.into_inner().unwrap_or_default();
    let (mut places, mut index) = (Places::default(), Index::new());
    let mut migrations = Vec::new();
    let shared = conventions::Conventions::read(&found);
    for (root, path) in found {
        let module = module_of(&path, &root, modules);
        let of_build = path.file_name().and_then(|n| n.to_str()).is_some_and(is_build_file);
        if of_build {
            index.entry(module.clone()).or_default();
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let tests = in_tests(path.strip_prefix(&root).unwrap_or(&path));
        if let Some(order) = order_of(name) {
            migrations.push((module, order, path, root, tests));
        } else if is_code_migration(&path) {
            index.entry(module).or_default().partial |= !tests;
        } else if conventions::is_convention(&path) {
            continue;
        } else if let Some(own) = (!tests).then_some(&path).and_then(|p| config::locations(name, &read(p)?)) {
            let all = places.by_module.entry(module).or_default();
            all.known.extend(own.known);
            all.partial |= own.partial;
        }
    }
    for (module, own) in &mut index {
        let Some((root, _)) =
            roots.iter().filter(|(r, _)| module.starts_with(r)).max_by_key(|(r, _)| r.as_os_str().len())
        else {
            continue;
        };
        own.conventions = shared.of(module, root);
        for (name, text) in &own.conventions {
            if let Some(found) = config::locations(name, text) {
                let all = places.by_module.entry(module.clone()).or_default();
                all.known.extend(found.known);
                all.partial |= found.partial;
            }
        }
    }
    migrations.retain(|(module, _, path, root, _)| places.has(path, root, module));
    migrations.sort();
    migrations.dedup_by(|a, b| a.2 == b.2);
    let mut last: Option<(PathBuf, Order)> = None;
    for (number, (module, order, path, _, tests)) in migrations.into_iter().enumerate() {
        let computed = places.by_module.get(&module).is_some_and(|l| l.partial);
        let own = index.entry(module.clone()).or_default();
        // Two of one version are of different databases.
        let this = Some((module, order.numbered()));
        let twice = last == this;
        last = this;
        let before = own.tables.iter().map(|t| t.places.len()).sum::<usize>();
        let text = unsaved.get(&path).cloned().or_else(|| read(&path));
        let whole = text.is_some_and(|text| apply(&mut own.tables, &mut own.unread, &path, number, &text));
        // Of the tests: another database than the one the classes are for.
        let foreign = tests && own.tables.iter().map(|t| t.places.len()).sum::<usize>() != before;
        own.partial |= !whole || twice || computed || foreign;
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
fn kept<T>(all: Vec<&T>, dropped: impl Fn(&T) -> bool) -> Vec<&T> {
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
    let own: Vec<&Vec<Table>> = index.iter().filter(|(m, _)| modules.contains(m)).map(|(_, m)| &m.tables).collect();
    let all: Vec<&Vec<Table>> = index.values().map(|m| &m.tables).collect();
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

/// The migrations as they are saved.
async fn index(host: &Host, project: Arc<Project>, modules: Vec<PathBuf>) -> IdeResult<Arc<Index>> {
    host.blocking(move || {
        let epoch = EPOCH.load(atomic::Ordering::SeqCst);
        let layout = Layout::of(&project, modules);
        // A sync of the build moves migrations to other modules without a change of a file.
        let known = CACHE.lock().ok().and_then(|c| c.get(&project.root).filter(|(of, _)| *of == layout).cloned());
        if let Some((_, found)) = known {
            return Ok(found);
        }
        let found = Arc::new(layout.read(&HashMap::new()));
        if let Ok(mut cache) = CACHE.lock()
            && EPOCH.load(atomic::Ordering::SeqCst) == epoch
        {
            cache.insert(project.root.clone(), (layout, found.clone()));
        }
        Ok(found)
    })
    .await
}

/// The projects the Gradle builds reported when they were read last.
async fn reported(host: &Host, project: &Arc<Project>) -> IdeResult<Vec<ReportedProject>> {
    let project = project.clone();
    host.blocking(move || {
        let settings = project.settings.effective();
        let gradle = &settings.languages.java.gradle;
        Ok(ide_build::reported_gradle_projects(&project.root, &project.build_cache_dir(), gradle))
    })
    .await
}

/// What the caret is on, by the names the database gives it.
struct Referenced {
    project: Arc<Project>,
    /// The folders of the projects the build reported.
    modules: Vec<PathBuf>,
    /// Best first.
    queries: Vec<Query>,
    /// The modules of the generated classes, and the one of the file.
    near: Vec<PathBuf>,
}

async fn referenced(host: &Host, window: &str, path: IpcPath, text: String, at: Pos) -> IdeResult<Option<Referenced>> {
    let project = host.project(window)?;
    let syntax = host.syntax();
    let read = host.blocking(move || {
        let text = text.replace("\r\n", "\n");
        let caret = ide_text::Document::new(&text).pos_to_byte(at);
        Ok(syntax.jooq_reference(&text, caret))
    });
    let Some(reference) = read.await? else { return Ok(None) };
    let reported = reported(host, &project).await?;
    let modules: Vec<PathBuf> = reported.iter().map(|p| PathBuf::from(&p.dir)).collect();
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
        Ok(Some(Referenced { project, modules, queries, near }))
    })
    .await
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
    let Some(found) = referenced(host, window, path, text, at).await? else { return Ok(Vec::new()) };
    let is_migration = |p: &Path| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| order_of(n).is_some());
    let unsaved: HashMap<_, _> = found.project.documents.unsaved_texts(is_migration).into_iter().collect();
    let index = if unsaved.is_empty() {
        index(host, found.project, found.modules).await?
    } else {
        // Not kept: the next key typed changes it.
        host.blocking(move || Ok(Arc::new(Layout::of(&found.project, found.modules).read(&unsaved)))).await?
    };
    host.blocking(move || Ok(find(&index, &found.near, &found.queries))).await
}

/// The names in the database of the jOOQ table or column at `at` in the Kotlin file `path`, best first.
#[command(trust = trusted)]
pub async fn jooq_names(host: &Host, window: &str, path: IpcPath, text: String, at: Pos) -> IdeResult<Vec<JooqDbName>> {
    let found = referenced(host, window, path, text, at).await?;
    let queries = found.into_iter().flat_map(|f| f.queries);
    Ok(queries.filter_map(|q| Some(JooqDbName { schema: q.schema, table: q.table?, column: q.column })).collect())
}

/// Where the generated classes are behind the migrations of their module or of the one they are made from, for each of the files `paths`, migrations or
/// such classes. Nothing when either is not known completely. However many files a module has here, it is compared once.
#[command(trust = trusted)]
pub async fn jooq_stale(host: &Host, window: &str, paths: Vec<IpcPath>) -> IdeResult<Vec<Vec<JooqDifference>>> {
    let concerned = |path: &IpcPath| {
        let name = path.0.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        order_of(name).is_some() || stale::is_class(&path.0)
    };
    if !paths.iter().any(concerned) {
        return Ok(vec![Vec::new(); paths.len()]);
    }
    let project = host.project(window)?;
    let reported = reported(host, &project).await?;
    let modules: Vec<PathBuf> = reported.iter().map(|p| PathBuf::from(&p.dir)).collect();
    let index = index(host, project.clone(), modules.clone()).await?;
    host.blocking(move || {
        let roots: Vec<PathBuf> = std::iter::once(project.root.clone()).chain(project.content_roots()).collect();
        let module = |path: &IpcPath| {
            let root = roots.iter().filter(|r| path.0.starts_with(r)).max_by_key(|r| r.components().count())?;
            concerned(path).then(|| (module_of(&path.0, root, &modules), root.clone()))
        };
        let sources = |module: &Path| {
            let sets = reported.iter().filter(|p| Path::new(&p.dir) == module).flat_map(|p| &p.source_sets);
            sets.filter(|s| !s.test).flat_map(|s| s.src.iter().map(PathBuf::from)).collect()
        };
        let compare = stale::Comparison::new(&index, &sources);
        Ok(by_module(&paths, module, |module, root| compare.of(module, root)))
    })
    .await
}

/// The differences that concern each of `paths`, from one comparison of every module they are in.
fn by_module(
    paths: &[IpcPath],
    module: impl Fn(&IpcPath) -> Option<(PathBuf, PathBuf)>,
    check: impl Fn(&Path, &Path) -> Vec<JooqDifference>,
) -> Vec<Vec<JooqDifference>> {
    let mut compared: HashMap<(PathBuf, PathBuf), Vec<JooqDifference>> = HashMap::new();
    let found = paths.iter().map(|path| {
        let Some(of) = module(path) else { return Vec::new() };
        let all = compared.entry(of).or_insert_with_key(|(module, root)| check(module, root));
        all.iter().filter(|d| d.migration.path == *path || d.class.as_ref() == Some(path)).cloned().collect()
    });
    found.collect()
}

ide_command::domain!(jooq: jooq_migrations, jooq_names, jooq_stale);

#[cfg(test)]
#[path = "jooq_tests.rs"]
mod tests;
