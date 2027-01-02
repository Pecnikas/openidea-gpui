//! New Diesel Migration: the folder that `diesel migration generate` makes, without the Diesel CLI.

use crate::Host;
use ide_command::command;
use ide_core::{IdeError, IdeResult, IpcPath};
use jiff::{Timestamp, Zoned, tz::TimeZone};
use std::path::{Path, PathBuf};

/// The migrations folder of the Diesel project around `file`, else of the one at `root`: the nearest folder with a
/// `diesel.toml`, which may name it.
fn folder(root: &Path, file: Option<&Path>) -> Option<PathBuf> {
    let above = file.into_iter().flat_map(|f| f.ancestors().skip(1)).take_while(|d| d.starts_with(root));
    let (dir, text) =
        above.chain([root]).find_map(|dir| Some((dir, std::fs::read_to_string(dir.join("diesel.toml")).ok()?)))?;
    let table: toml::Table = text.parse().unwrap_or_default();
    let named = table.get("migrations_directory").and_then(|m| m.get("dir")?.as_str());
    Some(dir.join(named.unwrap_or("migrations")))
}

/// Why a migration cannot be called `name`.
pub fn refused(name: &str) -> Option<&'static str> {
    let fits = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
    match name.trim() {
        "" => Some("Enter a name"),
        name if !name.chars().all(fits) => Some("Use letters, digits, '_' and '-'"),
        _ => None,
    }
}

/// Makes `<folder>/<time>_<name>` with its two files and returns `up.sql`.
fn create(folder: &Path, name: &str, now: Zoned) -> IdeResult<PathBuf> {
    if let Some(why) = refused(name) {
        return Err(IdeError::invalid(why));
    }
    let dir = folder.join(format!("{}_{}", now.strftime("%Y-%m-%d-%H%M%S"), name.trim()));
    std::fs::create_dir_all(folder)?;
    std::fs::create_dir(&dir)?;
    std::fs::write(dir.join("down.sql"), "-- This file should undo anything in `up.sql`\n")?;
    let up = dir.join("up.sql");
    std::fs::write(&up, "-- Your SQL goes here\n")?;
    Ok(up)
}

/// Where the migrations of the Diesel project around `file` are, `None` without a `diesel.toml`.
#[command(trust = always)]
pub async fn diesel_migrations_dir(host: &Host, window: &str, file: Option<IpcPath>) -> IdeResult<Option<IpcPath>> {
    let root = host.project(window)?.root.clone();
    host.blocking(move || Ok(folder(&root, file.as_deref()).map(IpcPath))).await
}

/// Makes the migration `name` in `folder`, which [`diesel_migrations_dir`] gave, and returns its `up.sql`.
#[command(trust = always)]
pub async fn diesel_create_migration(host: &Host, folder: IpcPath, name: String) -> IdeResult<IpcPath> {
    let now = Timestamp::now().to_zoned(TimeZone::UTC);
    host.blocking(move || create(&folder, &name, now).map(IpcPath)).await
}

ide_command::domain!(diesel_migrations: diesel_migrations_dir, diesel_create_migration);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_migration_is_made_where_diesel_looks_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(folder(root, None), None);
        std::fs::write(root.join("diesel.toml"), "").unwrap();
        std::fs::create_dir_all(root.join("crates/db/src")).unwrap();
        std::fs::write(root.join("crates/db/diesel.toml"), "[migrations_directory]\ndir = \"sql\"\n").unwrap();
        assert_eq!(folder(root, Some(&root.join("src/main.rs"))), Some(root.join("migrations")));
        let sql = folder(root, Some(&root.join("crates/db/src/lib.rs"))).unwrap();
        assert_eq!(sql, root.join("crates/db/sql"));

        let now = || "2026-02-03T04:05:06[UTC]".parse().unwrap();
        let up = create(&sql, "add_users", now()).unwrap();
        assert_eq!(up, sql.join("2026-02-03-040506_add_users/up.sql"));
        assert!(up.with_file_name("down.sql").is_file());
        assert!(create(&sql, "add_users", now()).is_err());
        assert_eq!((refused("add_users"), refused("a/b").is_some(), refused(" ").is_some()), (None, true, true));
        assert!(create(&sql, "../../out", now()).is_err(), "a name leads nowhere else");
    }
}
