//! What Rust files say about rows, by project: Diesel's `table!` macros, which its structs are checked against, and
//! the structs that sqlx reads rows into.

use crate::Host;
use ide_command::command;
use ide_core::{IdeResult, IpcPath};
use ide_language::{DieselTable, SqlxStruct, Syntax};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

struct File {
    path: PathBuf,
    tables: Vec<DieselTable>,
    rows: Vec<SqlxStruct>,
}

type Found = Arc<Vec<File>>;
/// By project, as the files are saved.
static TABLES: LazyLock<Mutex<HashMap<PathBuf, Found>>> = LazyLock::new(Default::default);
/// Bumped on every invalidation, so a scan that raced with a file change is not stored.
static EPOCH: AtomicUsize = AtomicUsize::new(0);
/// A generated schema of a thousand tables is well below it.
const MAX_SCHEMA_BYTES: u64 = 4 << 20;

/// A table as the program names it, or a struct for its rows, and the columns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DieselTableNames {
    pub name: String,
    pub columns: Vec<String>,
}

/// Files of the project changed on disk.
pub(crate) fn files_changed<'a>(root: &Path, changed: impl IntoIterator<Item = &'a PathBuf>) {
    if changed.into_iter().any(|p| p.extension().is_some_and(|e| e == "rs")) {
        EPOCH.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut tables) = TABLES.lock() {
            tables.remove(root);
        }
    }
}

fn scan(syntax: &Syntax, root: &Path, excludes: &[String]) -> Vec<File> {
    let found = Mutex::new(Vec::new());
    ide_vfs::walk_files(root, excludes, |path| {
        let rust = path.extension().is_some_and(|e| e == "rs");
        if !rust || std::fs::metadata(path).map_or(true, |m| m.len() > MAX_SCHEMA_BYTES) {
            return;
        }
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let tables = if text.contains("diesel") { syntax.diesel_tables(&text) } else { Vec::new() };
        let rows = syntax.sqlx_structs(&text);
        if !(tables.is_empty() && rows.is_empty())
            && let Ok(mut found) = found.lock()
        {
            found.push(File { path: path.to_path_buf(), tables, rows });
        }
    });
    found.into_inner().unwrap_or_default()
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
        let known = TABLES.lock().ok().and_then(|t| t.get(&root).cloned());
        let found = known.unwrap_or_else(|| {
            let epoch = EPOCH.load(Ordering::SeqCst);
            let found = Arc::new(scan(&syntax, &root, &excludes));
            if EPOCH.load(Ordering::SeqCst) == epoch
                && let Ok(mut tables) = TABLES.lock()
            {
                tables.insert(root, found.clone());
            }
            found
        });
        Ok(found.iter().filter(|file| file.path != except.0).flat_map(read).collect())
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

    #[test]
    fn tables_are_found_in_any_file_that_is_not_excluded() {
        let dir = tempfile::tempdir().unwrap();
        for path in ["src/schema.rs", "gen/schema.rs"] {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "diesel::table! { users (id) { id -> Int4, } }").unwrap();
        }
        std::fs::write(dir.path().join("src/lib.rs"), "macro_rules! table { () => {} }").unwrap();
        std::fs::write(dir.path().join("src/rows.rs"), "#[derive(FromRow)] struct Row { id: i64 }").unwrap();
        let mut found = scan(&Syntax::new(), dir.path(), &["gen/**".to_owned()]);
        found.sort_by(|a, b| a.path.cmp(&b.path));
        assert_eq!(found.len(), 2);
        assert_eq!(
            (found[0].path.as_path(), found[0].rows[0].name.as_str()),
            (&*dir.path().join("src/rows.rs"), "Row")
        );
        assert_eq!(
            (found[1].path.as_path(), found[1].tables[0].name.as_str()),
            (&*dir.path().join("src/schema.rs"), "users")
        );
    }
}
