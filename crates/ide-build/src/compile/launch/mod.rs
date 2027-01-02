//! Building what a run configuration needs before it starts.

pub(super) mod launch_resources;

use super::{BuildEvent, BuildKind, BuildPlan, BuildResult, BuildStep, BuildSystem, fingerprint};
use crate::compile::plans::maven::{
    has_non_java_sources_with, has_reactor_test_jar, maven_classpath_projects, maven_launch_projects,
    maven_launch_projects_with_tests, maven_reactor, reactor_dependency, reactor_projects,
};
use crate::compile::plans::{plan, rel_str, subdir};
use crate::compile::runner::run;
use crate::{BuildModel, maven};
use ide_core::maven_config::MavenConfig;
use ide_core::{CancellationToken, IdeError, IdeResult, Severity};
use std::path::{Path, PathBuf};

pub(super) const LAUNCH_TEST_JARS: &str = "-Dopenidea.launch.testJars=true";

/// Whether a module that the reactor `top` depends on looks like one whose classes exist only in
/// the jar the shade plugin makes: it has no sources. The extension knows for sure (#13612).
pub(super) fn has_shaded_module(root: &Path, m: &maven::MavenModel, top: &maven::MavenProject) -> bool {
    let shaded = |p: &maven::MavenProject| {
        p.packaging == "jar"
            && p.plugins.iter().any(|plugin| plugin.artifact_id == "maven-shade-plugin")
            && !subdir(root, &p.dir).join("src/main/java").exists()
    };
    if !m.projects.iter().any(shaded) {
        return false;
    }
    let reactor = reactor_projects(m, top);
    let mut dependencies = reactor.iter().flat_map(|p| &p.dependencies);
    dependencies.any(|dep| reactor_dependency(&reactor, dep).is_some_and(shaded))
}

/// Before the goals: callers replace the last argument.
pub(super) fn add_shaded_jars(step: &mut BuildStep) -> IdeResult<()> {
    // This option replaces the project's own.
    if !step.args.iter().any(|arg| arg.starts_with(EXTENSIONS)) {
        step.args.extend(own_extensions(step).map(|paths| format!("{EXTENSIONS}{paths}")));
    }
    add_extension(step)?;
    step.args.insert(0, "-Dopenidea.build.shadedJars=true".into());
    Ok(())
}

pub(super) const EXTENSIONS: &str = "-Dmaven.ext.class.path=";

/// The extensions the project or its environment gives Maven with `-Dmaven.ext.class.path`, from the
/// place Maven takes it from: `MAVEN_ARGS`, `.mvn/maven.config`, then the options of its JVM.
pub(super) fn own_extensions(step: &BuildStep) -> Option<String> {
    let named =
        |text: &str| text.split_whitespace().rev().find_map(|word| word.strip_prefix(EXTENSIONS)).map(str::to_owned);
    let config = MavenConfig::file(&step.cwd);
    let [opts, args] = fingerprint::option_vars(step).map(|v| v.unwrap_or_default().to_string_lossy().into_owned());
    let jvm = || {
        let text = std::fs::read_to_string(config.with_file_name("jvm.config")).unwrap_or_default();
        let base = config.parent()?.parent()?.to_string_lossy();
        Some(named(&text)?.replace("${MAVEN_PROJECTBASEDIR}", &base))
    };
    named(&args)
        .or_else(|| MavenConfig::read(&config).properties.remove("maven.ext.class.path"))
        .or_else(|| named(&opts))
        .or_else(jvm)
}

/// The same extension as the IDE's Java build, here only to extend the producers' lifecycle.
pub(super) fn add_test_jar_extension(step: &mut BuildStep) -> IdeResult<()> {
    add_extension(step)?;
    step.args.push(LAUNCH_TEST_JARS.into());
    Ok(())
}

/// A file for Maven with `content`, which another run can be reading.
pub(super) fn launch_file(content: &[u8], extension: &str) -> IdeResult<PathBuf> {
    use std::io::Write;

    let dir = ide_core::private_temp::dir("maven-launch")?;
    let path = dir.join(format!("{}.{extension}", blake3::hash(content)));
    if std::fs::read(&path).as_deref().ok() != Some(content) {
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(content)?;
        ide_core::replace::persist(file, &path)?;
    }
    Ok(path)
}

pub(super) fn add_extension(step: &mut BuildStep) -> IdeResult<()> {
    let jar = launch_file(include_bytes!("../../../../../toolkits/java/java-build/openidea-java-build.jar"), "jar")?;
    let mut extensions = vec![jar];
    step.args.retain(|arg| {
        let Some(paths) = arg.strip_prefix(EXTENSIONS) else { return true };
        for path in std::env::split_paths(paths) {
            if !extensions.contains(&path) {
                extensions.push(path);
            }
        }
        false
    });
    let paths = std::env::join_paths(extensions).map_err(|e| IdeError::invalid(e.to_string()))?;
    step.args.insert(0, format!("{EXTENSIONS}{}", paths.to_string_lossy()));
    Ok(())
}

fn maven_non_java_compilers(project: &maven::MavenProject, has_core_extensions: bool) -> maven::NonJavaCompilers {
    let mut compilers = project.non_java_compilers.unwrap_or_else(crate::maven::model::NonJavaCompilers::all);
    if has_core_extensions {
        compilers.unknown = true;
    }
    for plugin in &project.plugins {
        compilers.record_plugin(&plugin.group_id, &plugin.artifact_id);
    }
    compilers
}

/// Whether a launch requires the external JVM compiler. Maven includes upstream
/// reactor dependencies; adapter selection remains a separate, module-local decision.
pub fn launch_has_non_java_sources(root: &Path, model: &BuildModel, module: &Path, test: bool) -> bool {
    if let Some(m) = &model.maven {
        let projects = maven_launch_projects_with_tests(root, m, module, test);
        if !projects.is_empty() {
            let has_core_extensions = m.option_files.iter().any(|f| {
                f.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case("extensions.xml"))
            });
            return projects.iter().any(|(p, needs_tests)| {
                let compilers = maven_non_java_compilers(p, has_core_extensions);
                has_non_java_sources_with(&subdir(root, &p.dir), *needs_tests, compilers)
            });
        }
    }
    has_non_java_sources_with(module, test, crate::maven::model::NonJavaCompilers::all())
}

pub(super) fn launch_plan(
    root: &Path,
    model: &BuildModel,
    module: &Path,
    test: bool,
    kind: BuildKind,
    cancel: &CancellationToken,
) -> IdeResult<BuildPlan> {
    let mut plan = plan(root, model, kind, Some(module), None, None, cancel)?;
    // Up to the phase after compiling: goals bound to `process-classes` (bytecode enhancers) are
    // why a module is left to Maven at all.
    if plan.system == BuildSystem::Maven && kind != BuildKind::Artifacts {
        for step in &mut plan.steps {
            if let Some(goal) = step.args.last_mut() {
                *goal = if test { "process-test-classes" } else { "process-classes" }.into();
            }
            if !test && has_reactor_test_jar(root, model, module) {
                add_test_jar_extension(step)?;
            }
        }
    }
    // An application runs without the test classes, so tests that don't compile must not block it.
    if plan.system == BuildSystem::Gradle && !test {
        for step in &mut plan.steps {
            step.args.retain(|arg| arg != "testClasses" && !arg.ends_with(":testClasses"));
        }
    }
    if plan.system == BuildSystem::Sbt && !test {
        for step in &mut plan.steps {
            step.args.retain(|arg| arg != "Test/compile" && !arg.ends_with("/Test/compile"));
        }
    }
    Ok(plan)
}

/// Directory of the linked Maven reactor that builds the launch module at `module`;
/// launches of one reactor can share a build ([`build_for_launches`]).
pub fn launch_reactor(root: &Path, model: &BuildModel, module: &Path) -> Option<String> {
    maven_reactor(model.maven.as_ref()?, &rel_str(root, module)).map(|top| top.dir.clone())
}

/// One Maven step building every module of `modules` (all of one reactor) with what they
/// depend on: `-pl a,b -am`, so their shared upstream modules build once (#3971).
pub(super) fn merged_launch_plan(
    root: &Path,
    model: &BuildModel,
    modules: &[PathBuf],
    test: bool,
    kind: BuildKind,
    cancel: &CancellationToken,
) -> IdeResult<BuildPlan> {
    let mut plan = launch_plan(root, model, &modules[0], test, kind, cancel)?;
    if plan.system != BuildSystem::Maven || modules.len() == 1 {
        return Ok(plan);
    }
    let mut selection = Vec::new();
    for module in modules {
        let one = launch_plan(root, model, module, test, kind, cancel)?;
        if one.steps.len() != 1 || one.steps[0].cwd != plan.steps[0].cwd {
            return Err(IdeError::invalid("launch modules belong to different Maven reactors"));
        }
        match one.steps[0].args.iter().position(|a| a == "-pl") {
            Some(i) => selection.push(one.steps[0].args[i + 1].clone()),
            // The reactor root itself builds every module.
            None => return Ok(one),
        }
        if one.steps[0].args.iter().any(|arg| arg == LAUNCH_TEST_JARS) {
            plan.steps = one.steps;
        }
    }
    selection.sort();
    selection.dedup();
    let step = &mut plan.steps[0];
    if let Some(i) = step.args.iter().position(|a| a == "-pl") {
        step.args[i + 1] = selection.join(",");
    }
    Ok(plan)
}

#[derive(Debug)]
pub struct LaunchBuild {
    pub class_dirs: Vec<PathBuf>,
    pub failure: Option<String>,
    /// The class files the IDE's Java build wrote; empty when Maven or Gradle compiled.
    pub written_classes: Vec<PathBuf>,
}

/// Compiles the module at `module` with its build system before a JVM launch and
/// returns the class directories it wrote, to put ahead of the jdtls classpath.
/// The build's console, messages and progress stream to `on_event` as it runs.
pub fn build_for_launch(
    root: &Path,
    model: &BuildModel,
    module: &Path,
    test: bool,
    kind: BuildKind,
    cancel: &CancellationToken,
    on_event: &(dyn Fn(BuildEvent) + Sync),
) -> IdeResult<LaunchBuild> {
    let mut built = build_for_launches(root, model, &[module.to_path_buf()], test, kind, cancel, on_event)?;
    built.pop().ok_or_else(|| IdeError::internal("no module was built"))
}

/// [`build_for_launch`] of several modules of one Maven reactor in a single Maven run:
/// one result per module, in order, sharing the build's failure.
pub fn build_for_launches(
    root: &Path,
    model: &BuildModel,
    modules: &[PathBuf],
    test: bool,
    kind: BuildKind,
    cancel: &CancellationToken,
    on_event: &(dyn Fn(BuildEvent) + Sync),
) -> IdeResult<Vec<LaunchBuild>> {
    let plan = merged_launch_plan(root, model, modules, test, kind, cancel)?;
    let result = run(root, &plan, cancel, on_event)?;
    let failure = launch_failure(&result);
    let class_dirs = |module: &Path| {
        if plan.system == BuildSystem::Maven
            && let Some(m) = &model.maven
        {
            maven_classpath_output_dirs(root, m, module, test).into_iter().filter(|dir| dir.is_dir()).collect()
        } else {
            launch_class_dirs(plan.system, module, test)
        }
    };
    Ok(modules
        .iter()
        .map(|m| LaunchBuild { class_dirs: class_dirs(m), failure: failure.clone(), written_classes: Vec::new() })
        .collect())
}

/// What a failed launch build reports: its first errors. `None` when it succeeded.
pub fn launch_failure(result: &BuildResult) -> Option<String> {
    if result.success {
        return None;
    }
    let errors: Vec<String> = result
        .messages
        .iter()
        .filter(|m| m.severity == Severity::Error)
        .take(5)
        .map(|m| match (&m.path, m.range) {
            (Some(p), Some(r)) => format!("{}:{}: {}", p.display(), r.start.line + 1, m.text),
            _ => m.text.clone(),
        })
        .collect();
    Some(format!("Build failed:\n{}", errors.join("\n")))
}

/// Maven output directories for a launch, including directories that have yet to be created.
pub fn maven_launch_output_dirs(root: &Path, model: &maven::MavenModel, module: &Path, test: bool) -> Vec<PathBuf> {
    output_dirs_of(maven_launch_projects(root, model, module, test), root, module, test)
}

/// Maven output directories on the launch classpath, including directories yet to be created.
/// Runtime classpaths exclude dependencies with `provided` or `test` scope.
pub fn maven_classpath_output_dirs(root: &Path, model: &maven::MavenModel, module: &Path, test: bool) -> Vec<PathBuf> {
    output_dirs_of(maven_classpath_projects(root, model, module, test), root, module, test)
}

fn output_dirs_of(projects: Vec<&maven::MavenProject>, root: &Path, module: &Path, test: bool) -> Vec<PathBuf> {
    projects
        .into_iter()
        .flat_map(|p| {
            let dir = subdir(root, &p.dir);
            maven_output_dirs(&dir, test && dir == module)
        })
        .collect()
}

/// The launch classpath directories that must hold classes after a Maven build: those of
/// the classpath projects with sources in a conventional JVM source root. One that is missing
/// or holds no class was caught mid-rewrite, e.g. cleaned by a concurrent `mvn` (#5404).
pub fn launch_required_class_dirs(root: &Path, model: &BuildModel, module: &Path, test: bool) -> Vec<PathBuf> {
    fn has_sources(dir: &Path, depth: u32) -> bool {
        let Ok(entries) = std::fs::read_dir(dir) else { return false };
        entries.flatten().any(|e| {
            let p = e.path();
            if p.is_dir() {
                depth > 0 && has_sources(&p, depth - 1)
            } else {
                // A package-info.java without annotations compiles to nothing.
                p.file_name() != Some("package-info.java".as_ref())
                    && p.extension().is_some_and(|x| x == "java" || x == "kt" || x == "groovy" || x == "scala")
            }
        })
    }
    let compiles = |dir: &Path, set: &str| {
        ["java", "kotlin", "groovy", "scala"].iter().any(|lang| has_sources(&dir.join("src").join(set).join(lang), 32))
    };
    let Some(m) = &model.maven else { return Vec::new() };
    let mut dirs = Vec::new();
    for p in maven_classpath_projects(root, m, module, test) {
        let dir = subdir(root, &p.dir);
        if test && dir == module && compiles(&dir, "test") {
            dirs.push(subdir(&dir, "target/test-classes"));
        }
        if compiles(&dir, "main") {
            dirs.push(subdir(&dir, "target/classes"));
        }
    }
    dirs
}

fn maven_output_dirs(module: &Path, test: bool) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if test {
        dirs.push(subdir(module, "target/test-classes"));
    }
    dirs.push(subdir(module, "target/classes"));
    dirs
}

pub fn launch_class_dirs(system: BuildSystem, module: &Path, test: bool) -> Vec<PathBuf> {
    let sets: &[&str] = if test { &["test", "main"] } else { &["main"] };
    let dirs: Vec<PathBuf> = match system {
        BuildSystem::Gradle => sets
            .iter()
            .flat_map(|s| {
                ["classes/kotlin", "classes/groovy", "classes/scala", "classes/java", "resources"]
                    .map(|d| subdir(module, &format!("build/{d}/{s}")))
            })
            .collect(),
        BuildSystem::Maven => maven_output_dirs(module, test),
        _ => Vec::new(),
    };
    dirs.into_iter().filter(|d| d.is_dir()).collect()
}
