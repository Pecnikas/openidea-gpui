//! Gradle, Android and sbt steps.

use super::{rel_str, subdir};
use crate::BuildModel;
use crate::compile::output::normalize;
use crate::compile::output::parse::Format;
use crate::compile::{BuildKind, BuildStep};
use ide_core::{IdeError, IdeResult};
use std::path::Path;

pub(super) fn gradle_steps(
    root: &Path,
    model: &BuildModel,
    kind: BuildKind,
    module: Option<&Path>,
) -> IdeResult<Vec<BuildStep>> {
    if module.is_none() && !model.gradle.is_empty() {
        return Ok(model.gradle.iter().flat_map(|g| gradle_step(root, g, kind, None)).collect());
    }
    let g = module
        .and_then(|m| model.gradle_for_module(root, m))
        .ok_or_else(|| IdeError::not_found("module does not belong to a linked Gradle build"))?;
    Ok(gradle_step(root, g, kind, module))
}

fn gradle_step(root: &Path, g: &crate::GradleModel, kind: BuildKind, module: Option<&Path>) -> Vec<BuildStep> {
    let project = module.and_then(|m| {
        let rel = rel_str(root, m);
        g.projects.iter().find(|p| p.dir == rel)
    });
    let prefix = project.filter(|p| p.path != ":").map(|p| format!("{}:", p.path)).unwrap_or_default();
    let compile = || {
        let compiled: Vec<&crate::GradleProject> = match project {
            Some(p) => vec![p],
            // A task name alone runs in every project of the opened build that has it.
            None => g.projects.iter().filter(|p| p.build.is_none()).collect(),
        };
        if compiled.iter().any(|p| p.android) {
            compiled.into_iter().flat_map(android_build_tasks).collect()
        } else {
            vec![format!("{prefix}classes"), format!("{prefix}testClasses")]
        }
    };
    let tasks: Vec<String> = match kind {
        BuildKind::Build => compile(),
        BuildKind::Rebuild => std::iter::once(format!("{prefix}clean")).chain(compile()).collect(),
        BuildKind::Artifacts => vec![format!("{prefix}assemble")],
    };
    let mut s = BuildStep::new(&g.command, &["--console=plain"], &subdir(root, &g.dir), Format::Gradle);
    s.args.extend(tasks);
    s.env = g.env.clone();
    s.gradle_build = Some(g.dir.clone());
    vec![s]
}

/// The tasks that build `project` of a build with Android modules, which have no `classes`:
/// the selected variant of an Android module, the classes of a JVM one.
fn android_build_tasks(project: &crate::GradleProject) -> Vec<String> {
    let path = project.path.trim_end_matches(':');
    let has = |name: &str| project.tasks.iter().any(|t| t.name == name);
    if !project.android {
        return ["classes", "testClasses"].into_iter().filter(|t| has(t)).map(|t| format!("{path}:{t}")).collect();
    }
    let Some(variant) = project.android_variant.as_deref().map(crate::android::cap) else {
        return vec![format!("{path}:assemble")];
    };
    let tests = Some(format!("compile{variant}UnitTestSources")).filter(|t| has(t));
    std::iter::once(format!("assemble{variant}")).chain(tests).map(|t| format!("{path}:{t}")).collect()
}

pub(super) fn sbt_project_for_module<'a>(
    root: &Path,
    model: &'a BuildModel,
    module: &Path,
) -> Option<(&'a crate::SbtBuild, &'a crate::SbtProject)> {
    let module = normalize(module);
    model
        .sbt
        .iter()
        .flat_map(|build| build.projects.iter().map(move |project| (build, project)))
        .filter(|(build, project)| normalize(&root.join(&build.dir).join(&project.dir)) == module)
        .max_by_key(|(build, _)| root.join(&build.dir).components().count())
}

/// sbt: compile main and test sources of each build, or only the selected project.
pub(super) fn sbt_steps(root: &Path, model: &BuildModel, kind: BuildKind, module: Option<&Path>) -> Vec<BuildStep> {
    let step = |command: &str, cwd: &Path, prefix: &str| {
        let tasks: Vec<String> = match kind {
            BuildKind::Build => vec!["compile".into(), "Test/compile".into()],
            BuildKind::Rebuild => vec!["clean".into(), "compile".into(), "Test/compile".into()],
            BuildKind::Artifacts => vec!["package".into()],
        };
        let mut s = BuildStep::new(command, &["-batch", "-Dsbt.color=false"], cwd, Format::Gradle);
        s.args.extend(tasks.into_iter().map(|t| format!("{prefix}{t}")));
        s
    };
    if let Some(module) = module {
        if let Some((build, project)) = sbt_project_for_module(root, model, module) {
            let prefix = if project.root { String::new() } else { format!("{}/", project.id) };
            return vec![step(&build.command, &subdir(root, &build.dir), &prefix)];
        }
        return vec![step("sbt", module, "")];
    }
    if model.sbt.is_empty() {
        return vec![step("sbt", root, "")];
    }
    model.sbt.iter().map(|build| step(&build.command, &subdir(root, &build.dir), "")).collect()
}
