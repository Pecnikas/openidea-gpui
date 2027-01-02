//! What Rust files say about rows, by project: Diesel's `table!` macros, which its structs are checked against, and
//! the structs that sqlx reads rows into.

pub mod migrations;

use crate::Host;
use ide_command::command;
use ide_core::{IdeResult, IpcPath};
use ide_language::{DieselTable, SqlxStruct, Syntax};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

#[derive(Default)]
struct File {
    tables: Vec<DieselTable>,
    rows: Vec<SqlxStruct>,
}

/// The Rust files of a project by their path, also those that describe nothing.
type Files = HashMap<PathBuf, Arc<File>>;

/// What the files of one project say. Whoever asks first reads them, the others wait for that.
#[derive(Default)]
struct Scan {
    /// The files and the excludes they were found with; held while they are read.
    known: Mutex<Option<(Vec<String>, Files)>>,
    changes: Mutex<Changes>,
}

/// What happened on disk since the files were read.
#[derive(Default)]
struct Changes {
    files: HashSet<PathBuf>,
    /// More than `files` may have changed.
    all: bool,
}

/// By project.
static SCANS: LazyLock<Mutex<HashMap<PathBuf, Arc<Scan>>>> = LazyLock::new(Default::default);
/// A generated schema of a thousand tables is well below it.
const MAX_SCHEMA_BYTES: u64 = 4 << 20;

/// A table as the program names it, or a struct for its rows, and the columns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DieselTableNames {
    pub name: String,
    pub columns: Vec<String>,
}

/// What a panic left behind is whole: the files are taken out while they are read.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Files of the project changed on disk; with `all` also others than `changed`, or what counts as a file of it.
pub(crate) fn files_changed<'a>(root: &Path, changed: impl IntoIterator<Item = &'a PathBuf>, all: bool) {
    let scan = locked(&SCANS).get(root).cloned();
    // Without a scan nothing was read yet.
    if let Some(scan) = scan {
        scan.changed(changed, all);
    }
}

fn is_rust(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "rs")
}

impl Scan {
    fn changed<'a>(&self, changed: impl IntoIterator<Item = &'a PathBuf>, all: bool) {
        let mut changes = locked(&self.changes);
        changes.files.extend(changed.into_iter().filter(|p| is_rust(p)).cloned());
        changes.all |= all;
    }

    /// The files as they are now: those that changed since the last call are read again with `read`, which gives
    /// `None` for one that is gone. A change that comes while this reads is for the next call.
    fn files(&self, root: &Path, excludes: &[String], read: &(dyn Fn(&Path) -> Option<File> + Sync)) -> Files {
        let mut known = locked(&self.known);
        let changes = std::mem::take(&mut *locked(&self.changes));
        let held = known.take().filter(|(with, _)| with == excludes && !changes.all);
        // The walk knows which of the new files the project leaves out.
        let mut walk = held.is_none();
        let mut files = held.map(|(_, files)| files).unwrap_or_default();
        for path in &changes.files {
            if files.remove(path).is_none() {
                walk = true;
            } else if let Some(file) = read(path) {
                files.insert(path.clone(), Arc::new(file));
            }
        }
        if walk {
            let found = Mutex::new(Files::new());
            ide_vfs::walk_files(root, excludes, |path| {
                if !is_rust(path) {
                    return;
                }
                let file = files.get(path).cloned().or_else(|| read(path).map(Arc::new));
                if let Some(file) = file {
                    locked(&found).insert(path.to_path_buf(), file);
                }
            });
            files = found.into_inner().unwrap_or_else(|e| e.into_inner());
        }
        *known = Some((excludes.to_vec(), files.clone()));
        files
    }
}

/// What the file at `path` describes, `None` when it is gone. A file that is too large describes nothing.
fn read_file(syntax: &Syntax, path: &Path) -> Option<File> {
    if std::fs::metadata(path).ok()?.len() > MAX_SCHEMA_BYTES {
        return Some(File::default());
    }
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let tables = if text.contains("diesel") { syntax.diesel_tables(&text) } else { Vec::new() };
    Some(File { tables, rows: syntax.sqlx_structs(&text) })
}

/// What `read` takes from the saved files of the project, those of the file `except` left out: its text may have
/// changed since.
async fn project_files<T: Send + 'static>(
    host: &Host,
    window: &str,
    except: IpcPath,
    read: impl Fn(&File) -> Vec<T> + Send + 'static,
) -> IdeResult<Vec<T>> {
    let project = host.project(window)?;
    let (syntax, root, excludes) = (host.syntax(), project.root.clone(), project.search_excludes());
    host.blocking(move || {
        let scan = locked(&SCANS).entry(root.clone()).or_default().clone();
        let files = scan.files(&root, &excludes, &|path| read_file(&syntax, path));
        Ok(files.iter().filter(|(path, _)| **path != except.0).flat_map(|(_, file)| read(file)).collect())
    })
    .await
}

/// The tables that the saved files of the project describe, except those of one file.
#[command(trust = trusted)]
pub async fn diesel_project_tables(host: &Host, window: &str, except: IpcPath) -> IdeResult<Vec<DieselTableNames>> {
    let names = |t: &DieselTable| DieselTableNames {
        name: t.name.clone(),
        columns: t.columns.iter().map(|c| c.name.clone()).collect(),
    };
    project_files(host, window, except, move |file| file.tables.iter().map(names).collect()).await
}

/// The structs with sqlx's `FromRow` in the saved files of the project, except those of one file: the columns a row
/// must have for each.
#[command(trust = trusted)]
pub async fn sqlx_project_structs(host: &Host, window: &str, except: IpcPath) -> IdeResult<Vec<DieselTableNames>> {
    let names = |s: &SqlxStruct| DieselTableNames { name: s.name.clone(), columns: s.columns.clone() };
    project_files(host, window, except, move |file| file.rows.iter().map(names).collect()).await
}

ide_command::domain!(diesel: diesel_project_tables, sqlx_project_structs);

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Barrier;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn write(root: &Path, path: &str, text: &str) -> PathBuf {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    /// The names of the tables and structs, sorted.
    fn names(files: &Files) -> Vec<String> {
        let of = |f: &Arc<File>| {
            let tables = f.tables.iter().map(|t| t.name.clone());
            tables.chain(f.rows.iter().map(|r| r.name.clone())).collect::<Vec<_>>()
        };
        let mut names: Vec<_> = files.values().flat_map(of).collect();
        names.sort();
        names
    }

    fn row(name: &str) -> String {
        format!("#[derive(FromRow)] struct {name} {{ id: i64 }}")
    }

    #[test]
    fn tables_are_found_in_any_file_that_is_not_excluded() {
        let dir = tempfile::tempdir().unwrap();
        for path in ["src/schema.rs", "gen/schema.rs"] {
            write(dir.path(), path, "diesel::table! { users (id) { id -> Int4, } }");
        }
        write(dir.path(), "src/lib.rs", "macro_rules! table { () => {} }");
        write(dir.path(), "src/rows.rs", &row("Row"));
        let syntax = Syntax::new();
        let (scan, read) = (Scan::default(), |path: &Path| read_file(&syntax, path));
        let found = scan.files(dir.path(), &["gen/**".to_owned()], &read);
        assert_eq!(names(&found), ["Row", "users"]);
        assert_eq!(found[&dir.path().join("src/schema.rs")].tables.len(), 1);
        // Other excludes, other files.
        assert_eq!(names(&scan.files(dir.path(), &[], &read)), ["Row", "users", "users"]);
    }

    #[test]
    fn files_are_read_once_and_then_as_they_change() {
        let dir = tempfile::tempdir().unwrap();
        let (root, excludes) = (dir.path(), ["gen/**".to_owned()]);
        let a = write(root, "src/a.rs", &row("A"));
        for name in ["B", "C", "D"] {
            write(root, &format!("src/{name}.rs"), &row(name));
        }
        let (syntax, scan, reads) = (Syntax::new(), Scan::default(), AtomicUsize::new(0));
        let read = |path: &Path| {
            reads.fetch_add(1, Ordering::SeqCst);
            read_file(&syntax, path)
        };
        let found = || (names(&scan.files(root, &excludes, &read)), reads.swap(0, Ordering::SeqCst));
        // Editors that ask at the same time share what the first of them reads.
        let start = Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    start.wait();
                    assert_eq!(names(&scan.files(root, &excludes, &read)), ["A", "B", "C", "D"]);
                });
            }
        });
        assert_eq!(reads.swap(0, Ordering::SeqCst), 4);

        let all = |names: &[&str], reads: usize| (names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>(), reads);
        write(root, "src/a.rs", &row("A2"));
        scan.changed([&a], false);
        assert_eq!(found(), all(&["A2", "B", "C", "D"], 1), "only the saved file");
        assert_eq!(found(), all(&["A2", "B", "C", "D"], 0));
        let new = [write(root, "src/e.rs", &row("E")), write(root, "gen/f.rs", &row("F"))];
        scan.changed(&new, false);
        assert_eq!(found(), all(&["A2", "B", "C", "D", "E"], 1), "the new file that is not excluded");
        std::fs::remove_file(&a).unwrap();
        scan.changed([&a], false);
        assert_eq!(found(), all(&["B", "C", "D", "E"], 1), "the removed one is asked for and gone");
        write(root, "src/B.rs", &row("B2"));
        scan.changed([], true);
        assert_eq!(found(), all(&["B2", "C", "D", "E"], 4), "changes that nobody listed");
    }

    /// A save during the scan is not lost: whoever asks next reads the file again.
    #[test]
    fn a_change_during_the_scan_is_read_by_the_next_call() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "a.rs", &row("A"));
        let (syntax, scan) = (Syntax::new(), Scan::default());
        let saved = |path: &Path| {
            let old = read_file(&syntax, path);
            write(dir.path(), "a.rs", &row("A2"));
            scan.changed([&a], false);
            old
        };
        assert_eq!(names(&scan.files(dir.path(), &[], &saved)), ["A"]);
        assert_eq!(names(&scan.files(dir.path(), &[], &|path| read_file(&syntax, path))), ["A2"]);
    }
}
