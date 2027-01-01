//! jOOQ: Regenerate jOOQ Sources runs the build's code generation task, and Navigate › Related Symbol on a generated
//! table or column lists the Flyway migrations behind it, and the table or column itself in the connected databases.
//! `stale` tells when the generated sources are behind the migrations.

pub mod stale;

use crate::code::lsp::{Intel, IntelEvent};
use crate::database::db::Node;
use crate::database::sqlstrings::Catalog;
use crate::edit::editor::DocView;
use crate::navigate::quick::{Item, ItemRun};
use crate::shell::workspace::{ToolId, Workspace};
use crate::ui::prompt::Level;
use gpui_kit::*;
use ide_build::{GradleModel, GradleTask};
use ide_host::ops::jooq::{JooqDbName, JooqMigration, jooq_migrations, jooq_names};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

actions!(jooq, [RegenerateJooqSources]);

/// Whether the task runs jOOQ's code generator: `jooqCodegen` and `jooqCodegenMain` of the official plugin,
/// `generateJooq` and `generateMainJooq` of others.
fn generates(task: &GradleTask) -> bool {
    let name = task.name.to_lowercase();
    let described = task.description.as_deref().unwrap_or_default().to_lowercase();
    let texts = [name.as_str(), &task.group.to_lowercase(), &described];
    let says = |word: &str| texts.iter().any(|t| t.contains(word));
    let other = ["clean", "compile"].iter().any(|verb| name.starts_with(verb));
    says("jooq") && (says("codegen") || says("generat")) && !other
}

/// The code generation tasks of the builds: the indices of the build and project, and the task's name. The root project
/// also lists the tasks of the others in the Gradle tool window, but not in the model.
pub fn tasks(models: &[GradleModel]) -> Vec<(usize, usize, String)> {
    let projects =
        models.iter().enumerate().flat_map(|(b, m)| m.projects.iter().enumerate().map(move |(p, x)| (b, p, x)));
    projects
        .flat_map(|(b, p, project)| project.tasks.iter().filter(|t| generates(t)).map(move |t| (b, p, t.name.clone())))
        .collect()
}

/// Regenerate jOOQ Sources: runs the code generation task in the Run window, chosen from a list when there are several.
/// Never on its own: the task may start a container or migrate a database.
pub fn regenerate(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let gradle = ws.gradle().clone();
    let models = gradle.read(cx).models();
    let found = tasks(models);
    if let [(build, project, task)] = found.as_slice() {
        let Some(config) = gradle.read(cx).task_config(*build, *project, task) else { return };
        return cx.defer(move |cx| gradle.update(cx, |g, cx| g.run(config, cx)));
    }
    if found.is_empty() {
        let text = "No jOOQ code generation task found in the Gradle projects.";
        let reload = {
            let ws = cx.weak_entity();
            move |_: &mut Window, cx: &mut App| {
                ws.update(cx, |ws, cx| {
                    ws.show_tool(ToolId::Gradle, cx);
                    ws.gradle().update(cx, |g, cx| g.reload(None, cx));
                })
                .ok();
            }
        };
        // Without a Gradle build there is nothing to read again.
        let actions = if models.is_empty() {
            Vec::new()
        } else {
            vec![("Reload All Gradle Projects", std::rc::Rc::new(reload) as _)]
        };
        ws.overlay().update(cx, |o, cx| o.notify_with(Level::Warning, text, actions, cx));
        return;
    }
    let root = ws.project().map(|p| p.root.clone()).unwrap_or_default();
    let items = found
        .into_iter()
        .filter_map(|(build, project, task)| {
            let owner = &models[build].projects[project];
            let config = gradle.read(cx).task_config(build, project, &task)?;
            let gradle = gradle.downgrade();
            Some(Item {
                label: task,
                detail: if owner.path == ":" { owner.name.clone() } else { owner.path.clone() },
                path: owner.build_file.as_ref().map_or_else(PathBuf::new, |f| root.join(f)),
                pos: None,
                find: None,
                run: Some(ItemRun::new(move |_, cx| {
                    gradle.update(cx, |g, cx| g.run(config.clone(), cx)).ok();
                })),
                pinned: false,
            })
        })
        .collect();
    ws.quick().update(cx, |q, cx| q.pick("Regenerate jOOQ Sources".into(), items, window, cx));
}

/// How long the list waits for the tables of a connected database that were not read yet.
const PATIENCE: Duration = Duration::from_secs(3);

/// Navigate › Related Symbol in a Kotlin file: the migrations of the jOOQ table or column at the caret, and the table
/// or column in the connected databases.
pub fn related(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    let (path, text) = (view.path.clone(), view.state.read(cx).text().to_string());
    view.ask(
        move |host, w, _, _, pos| async move {
            let names = jooq_names(&host, &w, path.clone().into(), text.clone(), pos).await?;
            let read = crate::database::sqlstrings::catalogs(&host, &w);
            let catalogs = if names.is_empty() {
                Vec::new()
            } else {
                tokio::time::timeout(PATIENCE, read).await.unwrap_or_default()
            };
            let migrations = jooq_migrations(&host, &w, path.into(), text, pos).await?;
            Ok((migrations, in_databases(&names, &catalogs)))
        },
        |view, (migrations, databases): (Vec<JooqMigration>, Vec<Shown>), window, cx| match (
            migrations.as_slice(),
            databases.as_slice(),
        ) {
            ([], []) => crate::lang::jvm::kotlin::koin::related(view, window, cx),
            ([one], []) => view.intel.update(cx, |i, cx| i.open(one.path.to_path_buf(), Some(one.pos), cx)),
            ([], [one]) => {
                let node = one.node.clone();
                view.intel.update(cx, |_, cx| cx.emit(IntelEvent::ShowInDatabase(node)));
            }
            _ => view.intel.update(cx, |i, cx| {
                let intel = cx.weak_entity();
                let databases = databases.iter().map(|d| database_item(d, &intel));
                i.pick_items("Related Symbol", migrations.iter().map(item).chain(databases).collect(), cx)
            }),
        },
        window,
        cx,
    );
}

/// A table or column of a connected data source.
#[derive(Debug, PartialEq)]
struct Shown {
    node: Node,
    label: String,
    /// The database and schema.
    place: String,
}

/// Where the connected databases have the table or column: the first of `names` that one of them has, once in each.
fn in_databases(names: &[JooqDbName], catalogs: &[Arc<Catalog>]) -> Vec<Shown> {
    let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
    let find = |name: &JooqDbName, catalog: &Catalog| {
        let model = &catalog.model;
        let called: Vec<_> = model.tables.iter().filter(|t| same(&t.name, &name.table)).collect();
        let schema = name.schema.as_deref().unwrap_or(&model.default_schema);
        let table = called.iter().find(|t| same(&t.schema, schema)).or(match called.as_slice() {
            [one] if name.schema.is_none() => Some(one),
            _ => None,
        })?;
        let place = [&catalog.database, &table.schema].into_iter().filter(|p| !p.is_empty()).cloned();
        let place = place.collect::<Vec<_>>().join(".");
        let (source, schema, own) = (catalog.source.clone(), table.schema.clone(), table.name.clone());
        Some(match &name.column {
            Some(column) => {
                let column = table.columns.iter().find(|c| same(&c.name, column))?.name.clone();
                let label = format!("{own}.{column}");
                Shown { node: Node::Column(source, schema, own, column), label, place }
            }
            None => Shown { label: own.clone(), node: Node::Table(source, schema, own), place },
        })
    };
    let found = names.iter().map(|n| catalogs.iter().filter_map(|c| find(n, c)).collect::<Vec<_>>());
    found.into_iter().find(|f| !f.is_empty()).unwrap_or_default()
}

fn database_item(shown: &Shown, intel: &WeakEntity<Intel>) -> Item {
    let (node, intel) = (shown.node.clone(), intel.clone());
    let database = crate::app::locale::text("Database");
    Item {
        label: shown.label.clone(),
        detail: if shown.place.is_empty() { database.to_string() } else { format!("{database}: {}", shown.place) },
        path: PathBuf::new(),
        pos: None,
        find: None,
        run: Some(ItemRun::new(move |_, cx| {
            intel.update(cx, |_, cx| cx.emit(IntelEvent::ShowInDatabase(node.clone()))).ok();
        })),
        pinned: false,
    }
}

fn item(migration: &JooqMigration) -> Item {
    let path = migration.path.to_path_buf();
    Item {
        label: path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
        detail: migration.text.clone(),
        path,
        pos: Some(migration.pos),
        find: None,
        run: None,
        pinned: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_build::GradleProject;

    #[test]
    fn names_are_looked_up_in_the_connected_databases() {
        use ide_db::{CompletionColumn, CompletionModel, CompletionTable, DbDriver, DbTableKind};
        let table = |schema: &str, name: &str| CompletionTable {
            schema: schema.into(),
            name: name.into(),
            kind: DbTableKind::Table,
            columns: vec![CompletionColumn {
                name: "status".into(),
                data_type: "text".into(),
                nullable: true,
                primary_key: false,
                has_default: false,
                comment: None,
            }],
        };
        let catalog = |source: &str, tables: Vec<CompletionTable>| {
            let model = CompletionModel { default_schema: "public".into(), tables, foreign_keys: Vec::new() };
            let (source, name, database) = (source.to_owned(), source.to_owned(), "shop".to_owned());
            Arc::new(Catalog { source, name, database, driver: DbDriver::Postgres, model })
        };
        let all = [
            catalog("a", vec![table("public", "orders"), table("audit", "orders"), table("audit", "log")]),
            catalog("b", vec![table("public", "people")]),
        ];
        let found = |schema: Option<&str>, table: &str, column: Option<&str>| {
            let own = |s: &str| s.to_owned();
            let name = JooqDbName { schema: schema.map(own), table: own(table), column: column.map(own) };
            in_databases(&[name], &all).into_iter().map(|s| (s.node, s.label, s.place)).collect::<Vec<_>>()
        };
        let node = |schema: &str, table: &str| Node::Table("a".into(), schema.into(), table.into());
        assert_eq!(found(None, "ORDERS", None), [(node("public", "orders"), "orders".into(), "shop.public".into())]);
        assert_eq!(found(Some("AUDIT"), "orders", None)[0].0, node("audit", "orders"));
        assert_eq!(found(None, "log", None)[0].0, node("audit", "log"));
        let column = Node::Column("a".into(), "public".into(), "orders".into(), "status".into());
        assert_eq!(found(None, "orders", Some("STATUS")), [(column, "orders.status".into(), "shop.public".into())]);
        for (schema, table, column) in [
            (None, "orders", Some("note")),
            (Some("shop"), "orders", None),
            (Some("PUBLIC"), "log", None),
            (None, "x", None),
        ] {
            assert_eq!(found(schema, table, column), [], "{schema:?} {table} {column:?}");
        }
        assert_eq!(in_databases(&[JooqDbName { schema: None, table: "orders".into(), column: None }], &[]), []);
    }

    fn task(name: &str, group: &str, description: Option<&str>) -> GradleTask {
        GradleTask { name: name.into(), group: group.into(), description: description.map(str::to_owned) }
    }

    #[test]
    fn code_generation_tasks_are_known_by_name_group_and_description() {
        for (name, group, description) in [
            ("jooqCodegen", "jooq", Some("jOOQ code generation for all executions")),
            ("jooqCodegenMain", "jooq", None),
            ("generateJooq", "other", None),
            ("generateMainJooq", "other", None),
            ("generateSchemaSources", "jooq", None),
            ("dbClasses", "build", Some("Generates the jOOQ classes from the migrations")),
        ] {
            assert!(generates(&task(name, group, description)), "{name}");
        }
        for (name, group, description) in [
            ("build", "build", None),
            ("generateGrammarSource", "other", Some("Processes main ANTLR grammars")),
            ("jooqVersion", "help", None),
            ("cleanGenerateJooq", "other", None),
            ("compileJooqCodegenKotlin", "other", None),
            ("flywayMigrate", "flyway", Some("Migrates the schema")),
        ] {
            assert!(!generates(&task(name, group, description)), "{name}");
        }
    }

    #[test]
    fn tasks_of_every_project_and_build_are_found() {
        let project = |path: &str, tasks: &[&str]| GradleProject {
            path: path.into(),
            tasks: tasks.iter().map(|t| task(t, "other", None)).collect(),
            ..Default::default()
        };
        let shop = GradleModel {
            projects: vec![project(":", &["build"]), project(":db", &["jooqCodegen", "jooqCodegenMain"])],
            ..Default::default()
        };
        let stock = GradleModel { projects: vec![project(":", &["generateJooq"])], ..Default::default() };
        assert_eq!(
            tasks(&[shop, stock]),
            [(0, 1, "jooqCodegen".into()), (0, 1, "jooqCodegenMain".into()), (1, 0, "generateJooq".into())]
        );
        assert!(tasks(&[]).is_empty());
    }
}
