//! The `table!` macros of a project's Rust files, which its Diesel structs are checked against.

use crate::Host;
use ide_command::command;
use ide_core::{IdeResult, IpcPath};
use ide_language::{DieselTable, Syntax};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

type Found = Arc<Vec<(PathBuf, Vec<DieselTable>)>>;
/// By project, as the files are saved.
static TABLES: LazyLock<Mutex<HashMap<PathBuf, Found>>> = LazyLock::new(Default::default);
/// Bumped on every invalidation, so a scan that raced with a file change is not stored.
static EPOCH: AtomicUsize = AtomicUsize::new(0);
/// A generated schema of a thousand tables is well below it.
const MAX_SCHEMA_BYTES: u64 = 4 << 20;

/// A table as the program names it, and its columns.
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

fn scan(syntax: &Syntax, root: &Path, excludes: &[String]) -> Vec<(PathBuf, Vec<DieselTable>)> {
    let found = Mutex::new(Vec::new());
    ide_vfs::walk_files(root, excludes, |path| {
        let rust = path.extension().is_some_and(|e| e == "rs");
        if !rust || std::fs::metadata(path).map_or(true, |m| m.len() > MAX_SCHEMA_BYTES) {
            return;
        }
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let tables = if text.contains("diesel") { syntax.diesel_tables(&text) } else { Vec::new() };
        if !tables.is_empty()
            && let Ok(mut found) = found.lock()
        {
            found.push((path.to_path_buf(), tables));
        }
    });
    found.into_inner().unwrap_or_default()
}

/// The tables that the saved files of the project describe, those of the file `except` left out: its text may have
/// changed since.
#[command(trust = trusted)]
pub async fn diesel_project_tables(host: &Host, window: &str, except: IpcPath) -> IdeResult<Vec<DieselTableNames>> {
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
        let others = found.iter().filter(|(path, _)| *path != except.0).flat_map(|(_, tables)| tables);
        let names = |t: &DieselTable| DieselTableNames {
            name: t.name.clone(),
            columns: t.columns.iter().map(|c| c.name.clone()).collect(),
        };
        Ok(others.map(names).collect())
    })
    .await
}

ide_command::domain!(diesel: diesel_project_tables);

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
        let found = scan(&Syntax::new(), dir.path(), &["gen/**".to_owned()]);
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].0.as_path(), found[0].1[0].name.as_str()),
            (dir.path().join("src/schema.rs").as_path(), "users")
        );
    }
}
