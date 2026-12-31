//! jOOQ: Regenerate jOOQ Sources runs the build's code generation task, and Navigate › Related Symbol on a generated
//! table or column lists the Flyway migrations behind it.

use crate::editor::DocView;
use crate::prompt::Level;
use crate::quick::{Item, ItemRun};
use crate::workspace::{ToolId, Workspace};
use gpui_kit::*;
use ide_build::{GradleModel, GradleTask};
use ide_host::ops::jooq::{JooqMigration, jooq_migrations};
use std::path::PathBuf;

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

/// Navigate › Related Symbol in a Kotlin file: the migrations of the jOOQ table or column at the caret.
pub fn related(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    let (path, text) = (view.path.clone(), view.state.read(cx).text().to_string());
    view.ask(
        move |host, w, _, _, pos| async move { jooq_migrations(&host, &w, path.into(), text, pos).await },
        |view, found: Vec<JooqMigration>, _, cx| match found.as_slice() {
            [] => view.say(Level::Info, "No related symbols found".into(), cx),
            [one] => view.intel.update(cx, |i, cx| i.open(one.path.to_path_buf(), Some(one.pos), cx)),
            _ => {
                let items = found.iter().map(item).collect();
                view.intel.update(cx, |i, cx| i.pick_items("Related Symbol", items, cx));
            }
        },
        window,
        cx,
    );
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
