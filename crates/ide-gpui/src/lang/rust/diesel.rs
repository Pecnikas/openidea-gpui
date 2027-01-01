//! Diesel: `table!` macros against the connected database, structs against those macros, and New Diesel Migration
//! (Tools), which makes the folder of `diesel migration generate` without the Diesel CLI. Running migrations is a run
//! configuration (`ide_run`). For sqlx, the columns of a query against the struct its rows are read into.

use crate::app::backend::BackendEvent;
use crate::app::locale::messages;
use crate::edit::editor::DocView;
use crate::lang::py::pyintent::stamp;
use crate::shell::workspace::Workspace;
use crate::ui::prompt::{Choice, Level, Prompt};
use gpui_kit::*;
use ide_core::{Diagnostic, IdeEvent, IdeResult, IpcPath, Severity};
use ide_db::{CompletionModel, CompletionTable};
use ide_host::Host;
use ide_host::ops::{self, diesel::DieselTableNames};
use ide_language::{DieselModel, DieselTable, SqlxQuery};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Duration;

actions!(diesel, [NewDieselMigration]);

/// How long the text rests before it is checked.
const DELAY: Duration = Duration::from_millis(500);
/// The producers of the problems, as the inspection profile names them.
pub const SCHEMA: &str = "diesel-schema";
pub const MODEL: &str = "diesel-models";
pub const ROWS: &str = "sqlx-rows";

#[derive(Default)]
pub struct Check {
    task: Option<Task<()>>,
    marked: bool,
}

/// Something that doesn't fit: its place in bytes and what is wrong.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Problem {
    producer: &'static str,
    range: Range<usize>,
    message: String,
}

/// The fields of structs that no column of their table stands for. A table with several macros, or none, is left alone.
fn model_problems(models: &[DieselModel], tables: &[DieselTableNames]) -> Vec<Problem> {
    let mut out = Vec::new();
    for model in models {
        let mut named = tables.iter().filter(|t| t.name == model.table);
        let (Some(table), None) = (named.next(), named.next()) else { continue };
        let missing = model.fields.iter().filter(|f| !table.columns.contains(&f.name));
        out.extend(missing.map(|f| Problem {
            producer: MODEL,
            range: f.range.clone(),
            message: messages("Table '{table}' has no column '{name}'", &[("table", &table.name), ("name", &f.name)]),
        }));
    }
    out
}

/// What the `table!` macros of a file say otherwise than the database that has most of their tables.
fn schema_problems(tables: &[DieselTable], databases: &[(&str, &CompletionModel)]) -> Vec<Problem> {
    fn find<'m>(model: &'m CompletionModel, table: &DieselTable) -> Option<&'m CompletionTable> {
        let schema = table.schema.as_deref().unwrap_or(&model.default_schema);
        model.tables.iter().find(|t| t.name == table.sql_name && t.schema == schema)
    }
    let count = |model: &CompletionModel| tables.iter().filter(|t| find(model, t).is_some()).count();
    let best = databases.iter().max_by_key(|(_, m)| count(m)).filter(|(_, m)| count(m) > 0);
    let Some(&(source, model)) = best else { return Vec::new() };
    let mut out = Vec::new();
    for table in tables {
        let mut add = |range: &Range<usize>, message: &str, name: &str| {
            let values = [("table", table.sql_name.as_str()), ("source", source), ("name", name)];
            out.push(Problem { producer: SCHEMA, range: range.clone(), message: messages(message, &values) });
        };
        let Some(real) = find(model, table) else {
            add(&table.range, "Table '{table}' is not in {source}", "");
            continue;
        };
        if real.columns.is_empty() {
            continue;
        }
        for column in table.columns.iter().filter(|c| !real.columns.iter().any(|r| r.name == c.sql_name)) {
            add(&column.range, "Table '{table}' has no column '{name}'", &column.sql_name);
        }
        let unlisted = real.columns.iter().filter(|r| !table.columns.iter().any(|c| c.sql_name == r.name));
        let unlisted: Vec<&str> = unlisted.map(|c| c.name.as_str()).collect();
        if !unlisted.is_empty() {
            add(&table.range, "Columns of '{table}' in {source} are missing here: {name}", &unlisted.join(", "));
        }
    }
    out
}

/// The queries that return no column of the name a field of their struct needs: sqlx finds out when it reads the first
/// row. A struct whose name several have, and columns that cannot be told, are left alone.
fn row_problems(queries: &[SqlxQuery], structs: &[DieselTableNames]) -> Vec<Problem> {
    let mut out = Vec::new();
    for query in queries {
        let mut named = structs.iter().filter(|s| s.name == query.name);
        let (Some(row), None) = (named.next(), named.next()) else { continue };
        let Some(returned) = ide_db::names::returned(&query.sql, ide_db::DbDriver::Postgres) else { continue };
        let missing = row.columns.iter().filter(|c| !returned.iter().any(|r| r.eq_ignore_ascii_case(c)));
        let missing: Vec<&str> = missing.map(String::as_str).collect();
        if !missing.is_empty() {
            let values = [("struct", row.name.as_str()), ("name", &missing.join(", "))];
            let message = messages("The query returns no column '{name}', which '{struct}' needs", &values);
            out.push(Problem { producer: ROWS, range: query.range.clone(), message });
        }
    }
    out
}

async fn problems(host: &Host, window: &str, path: IpcPath, text: String) -> IdeResult<Vec<Problem>> {
    let syntax = host.syntax();
    let read = tokio::task::spawn_blocking(move || {
        let (tables, models) = (syntax.diesel_tables(&text), syntax.diesel_models(&text));
        (tables, models, syntax.sqlx_queries(&text), syntax.sqlx_structs(&text))
    });
    let (tables, models, queries, rows) = read.await.unwrap_or_default();
    let mut out = Vec::new();
    if !queries.is_empty() {
        // A struct of the file itself comes before one of the same name elsewhere.
        let mut all: Vec<_> = rows.into_iter().map(|s| DieselTableNames { name: s.name, columns: s.columns }).collect();
        let others = ops::diesel::sqlx_project_structs(host, window, path.clone()).await?;
        let others: Vec<_> = others.into_iter().filter(|o| !all.iter().any(|s| s.name == o.name)).collect();
        all.extend(others);
        out.extend(row_problems(&queries, &all));
    }
    if !models.is_empty() {
        let mut all = ops::diesel::diesel_project_tables(host, window, path).await?;
        all.extend(tables.iter().map(|t| DieselTableNames {
            name: t.name.clone(),
            columns: t.columns.iter().map(|c| c.name.clone()).collect(),
        }));
        out.extend(model_problems(&models, &all));
    }
    if !tables.is_empty() {
        let catalogs = crate::database::sqlstrings::catalogs(host, window).await;
        let databases: Vec<_> = catalogs.iter().map(|c| (c.name.as_str(), &c.model)).collect();
        out.extend(schema_problems(&tables, &databases));
    }
    Ok(out)
}

/// Checks the file again once its text has rested (`now`: at once).
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    let library = view.path.to_str().is_some_and(ide_core::is_virtual_uri);
    if view.language != "rust" || view.read_only || library {
        return;
    }
    view.diesel.task = Some(cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(DELAY).await;
        }
        let asked = this.update(cx, |v, cx| {
            let text = v.text(cx);
            let (of, path) = (stamp(&text), v.path.clone());
            let found = ["table!", "table_name", "query_as"].iter().any(|w| text.contains(w)).then(|| {
                v.backend.call_trusted(cx, move |host, w| async move { problems(&host, &w, path.into(), text).await })
            });
            (of, found)
        });
        let Ok((of, asked)) = asked else { return };
        let found = match asked {
            Some(asked) => asked.await.unwrap_or_default(),
            None => Vec::new(),
        };
        this.update(cx, |v, cx| {
            if stamp(&v.text(cx)) == of && (v.diesel.marked || !found.is_empty()) {
                publish(v, &found, cx);
            }
        })
        .ok();
    }));
}

fn publish(view: &mut DocView, found: &[Problem], cx: &mut Context<DocView>) {
    view.diesel.marked = !found.is_empty();
    let text = view.state.read(cx).text().clone();
    let at = |byte| crate::code::lsp::pos_at(&text, byte);
    let diagnostic = |p: &Problem| Diagnostic {
        range: ide_core::Range::new(at(p.range.start), at(p.range.end)),
        severity: Severity::Warning,
        message: p.message.clone(),
        source: Some(if p.producer == ROWS { "sqlx" } else { "Diesel" }.into()),
        code: None,
        unnecessary: false,
        deprecated: false,
        server: None,
    };
    let of = |producer| found.iter().filter(|p| p.producer == producer).map(diagnostic).collect::<Vec<_>>();
    let (found, path) = ([SCHEMA, MODEL, ROWS].map(|p| (p, of(p))), view.path.clone());
    view.intel.clone().update(cx, |i, cx| {
        found.into_iter().for_each(|(producer, problems)| i.publish(path.clone(), producer, problems, cx));
    });
}

/// Another file may have the tables or structs that this one names, or the data sources are others or were read again.
pub fn on_event(view: &mut DocView, event: &BackendEvent, cx: &mut Context<DocView>) {
    let rust = |p: &Path| p.extension().is_some_and(|e| e == "rs");
    let stale = match event {
        BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) => {
            [created, modified, removed].into_iter().flatten().any(|p| rust(p))
        }
        BackendEvent::DatabaseRead => true,
        BackendEvent::Ide(IdeEvent::DbSourcesChanged | IdeEvent::ProjectTrustChanged { trusted: true, .. }) => true,
        _ => false,
    };
    if stale {
        schedule(view, false, cx);
    }
}

/// The migrations folder of the Diesel project around `file`, else of the one at `root`: the nearest folder with a
/// `diesel.toml`, which may name it.
pub fn migrations(root: &Path, file: Option<&Path>) -> Option<PathBuf> {
    let above = file.into_iter().flat_map(|f| f.ancestors().skip(1)).take_while(|d| d.starts_with(root));
    let (dir, text) =
        above.chain([root]).find_map(|dir| Some((dir, std::fs::read_to_string(dir.join("diesel.toml")).ok()?)))?;
    let table: toml::Table = text.parse().unwrap_or_default();
    let named = table.get("migrations_directory").and_then(|m| m.get("dir")?.as_str());
    Some(dir.join(named.unwrap_or("migrations")))
}

/// Why a migration cannot be called `name`.
fn refused(name: &str) -> Option<&'static str> {
    let fits = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
    match name.trim() {
        "" => Some("Enter a name"),
        name if !name.chars().all(fits) => Some("Use letters, digits, '_' and '-'"),
        _ => None,
    }
}

/// Makes `<folder>/<time>_<name>` with its two files and returns `up.sql`.
fn create(folder: &Path, name: &str, now: jiff::Zoned) -> std::io::Result<PathBuf> {
    let dir = folder.join(format!("{}_{}", now.strftime("%Y-%m-%d-%H%M%S"), name.trim()));
    std::fs::create_dir_all(folder)?;
    std::fs::create_dir(&dir)?;
    std::fs::write(dir.join("down.sql"), "-- This file should undo anything in `up.sql`\n")?;
    let up = dir.join("up.sql");
    std::fs::write(&up, "-- Your SQL goes here\n")?;
    Ok(up)
}

pub fn new_migration(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(root) = ws.project().map(|p| p.root.clone()) else { return };
    let file = ws.active_editor(cx).map(|e| e.read(cx).path.clone());
    let Some(folder) = migrations(&root, file.as_deref()) else {
        return ws.notify(
            Level::Info,
            "No diesel.toml was found. Set Diesel up with `diesel setup`, or add an empty diesel.toml.",
            cx,
        );
    };
    let this = cx.weak_entity();
    let check: crate::ui::prompt::Validate =
        std::rc::Rc::new(|name, _| Task::ready(refused(&name).map(|why| crate::app::locale::text(why).to_string())));
    let prompt = Prompt {
        title: "New Diesel Migration".into(),
        body: crate::app::locale::message("A folder for it is made in {folder}.", "folder", &folder.to_string_lossy()),
        input: Some(String::new()),
        choices: vec![
            Choice::new("Create", move |name, _, cx| {
                let Some(name) = name.filter(|n| refused(n).is_none()) else { return };
                let made = cx.background_spawn(async move {
                    create(&folder, &name, jiff::Timestamp::now().to_zoned(jiff::tz::TimeZone::UTC))
                });
                cx.spawn(async move |cx| {
                    let made = made.await;
                    this.update(cx, |ws, cx| match made {
                        Ok(up) => ws.intel().clone().update(cx, |i, cx| i.open(up, None, cx)),
                        Err(e) => ws.notify(Level::Error, format!("Cannot create the migration: {e}"), cx),
                    })
                    .ok();
                })
                .detach();
            })
            .primary(),
            Choice::cancel(),
        ],
    };
    ws.overlay().clone().update(cx, |o, cx| o.ask_validated(prompt, check, window, cx));
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_db::{CompletionColumn, DbTableKind};

    fn database(name: &str, tables: &[(&str, &[&str])]) -> (String, CompletionModel) {
        let column = |c: &&str| CompletionColumn {
            name: (*c).into(),
            data_type: "text".into(),
            nullable: true,
            primary_key: false,
            has_default: false,
            comment: None,
        };
        let table = |(name, columns): &(&str, &[&str])| CompletionTable {
            schema: "main".into(),
            name: (*name).into(),
            kind: DbTableKind::Table,
            columns: columns.iter().map(column).collect(),
        };
        let tables = tables.iter().map(table).collect();
        (name.into(), CompletionModel { default_schema: "main".into(), tables, foreign_keys: Vec::new() })
    }

    #[test]
    fn tables_and_structs_that_no_longer_fit() {
        let syntax = ide_language::Syntax::new();
        let text = "diesel::table! { users (id) { id -> Int4, nme -> Text, } }\ndiesel::table! { posts (id) { id -> Int4, } }\n\
                    #[derive(Selectable)]\n#[diesel(table_name = users)]\nstruct User { id: i32, title: String }\n\
                    #[derive(Selectable)]\n#[diesel(table_name = elsewhere)]\nstruct Other { x: i32 }\n";
        let tables = syntax.diesel_tables(text);
        let shown = |found: Vec<Problem>| -> Vec<(String, String)> {
            found.into_iter().map(|p| (text[p.range].to_owned(), p.message)).collect()
        };
        let databases = [database("logs", &[("events", &["at"])]), database("shop", &[("users", &["id", "name"])])];
        let databases = [(databases[0].0.as_str(), &databases[0].1), (databases[1].0.as_str(), &databases[1].1)];
        let expected = [
            ("nme", "Table 'users' has no column 'nme'"),
            ("users", "Columns of 'users' in shop are missing here: name"),
            ("posts", "Table 'posts' is not in shop"),
        ];
        assert_eq!(shown(schema_problems(&tables, &databases)), expected.map(|(a, m)| (a.to_owned(), m.to_owned())));
        // Nothing here is about the other database.
        assert_eq!(shown(schema_problems(&tables, &databases[..1])), []);

        let names = |t: &DieselTable| DieselTableNames {
            name: t.name.clone(),
            columns: t.columns.iter().map(|c| c.name.clone()).collect(),
        };
        let names: Vec<_> = tables.iter().map(names).collect();
        let found = shown(model_problems(&syntax.diesel_models(text), &names));
        assert_eq!(found, [("title".to_owned(), "Table 'users' has no column 'title'".to_owned())]);
    }

    #[test]
    fn queries_that_lack_a_column_of_their_struct() {
        let row = |name: &str, columns: &[&str]| DieselTableNames {
            name: name.into(),
            columns: columns.iter().map(|c| (*c).to_owned()).collect(),
        };
        let structs = [row("User", &["id", "name"]), row("Twice", &["a"]), row("Twice", &["b"])];
        let text = "query_as::<_, User>(\"SELECT id, email FROM users\"); query_as::<_, User>(\"SELECT ID, u.name FROM users u\");\n\
                    query_as::<_, User>(\"SELECT * FROM users\"); query_as::<_, Twice>(\"SELECT c FROM t\"); query_as::<_, Lost>(\"SELECT c FROM t\");";
        let text = format!("fn f() {{ {text} }}");
        let found = row_problems(&ide_language::Syntax::new().sqlx_queries(&text), &structs);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(&text[found[0].range.clone()], "User");
        assert_eq!(found[0].message, "The query returns no column 'name', which 'User' needs");
    }

    #[test]
    fn a_migration_is_made_where_diesel_looks_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(migrations(root, None), None);
        std::fs::write(root.join("diesel.toml"), "").unwrap();
        std::fs::create_dir_all(root.join("crates/db/src")).unwrap();
        std::fs::write(root.join("crates/db/diesel.toml"), "[migrations_directory]\ndir = \"sql\"\n").unwrap();
        assert_eq!(migrations(root, Some(&root.join("src/main.rs"))), Some(root.join("migrations")));
        let folder = migrations(root, Some(&root.join("crates/db/src/lib.rs"))).unwrap();
        assert_eq!(folder, root.join("crates/db/sql"));

        let now = "2026-02-03T04:05:06[UTC]".parse().unwrap();
        let up = create(&folder, "add_users", now).unwrap();
        assert_eq!(up, folder.join("2026-02-03-040506_add_users/up.sql"));
        assert!(up.with_file_name("down.sql").is_file());
        assert!(create(&folder, "add_users", "2026-02-03T04:05:06[UTC]".parse().unwrap()).is_err());
        assert_eq!((refused("add_users"), refused("a/b").is_some(), refused(" ").is_some()), (None, true, true));
    }
}
