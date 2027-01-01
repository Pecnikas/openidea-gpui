//! Maven steps, and which reactor projects a build or launch needs.

use super::{Narrowing, modules, rel_str, subdir};
use crate::compile::launch::{add_shaded_jars, has_shaded_module};
use crate::compile::output::parse::Format;
use crate::compile::{BuildKind, BuildStep, linked};
use crate::{BuildModel, maven};
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::collections::HashSet;
use std::path::Path;

pub(crate) fn maven_steps(
    root: &Path,
    model: &BuildModel,
    kind: BuildKind,
    module: Option<&Path>,
    narrowing: Option<&mut Narrowing>,
    cancel: &CancellationToken,
) -> IdeResult<Vec<BuildStep>> {
    let fallback;
    let m = match &model.maven {
        Some(m) => m,
        None => {
            fallback = maven::load(root);
            &fallback
        }
    };
    let goals: &[&str] = match kind {
        BuildKind::Build => &["test-compile"],
        BuildKind::Rebuild => &["clean", "test-compile"],
        BuildKind::Artifacts => &["package", "-DskipTests"],
    };
    // The IDE's compile builds are not coverage runs. JaCoCo's offline `instrument`
    // rewrites target/classes in `process-classes`; `jacoco.skip` prevents that in this
    // build. It does not restore classes instrumented by an earlier build: Rebuild's
    // `clean` removes those, while an incremental Build can still reuse them.
    let skip_jacoco = matches!(kind, BuildKind::Build | BuildKind::Rebuild);
    let tops: Vec<&maven::MavenProject> = m.projects.iter().filter(|p| !p.aggregated).collect();
    if tops.is_empty() {
        return Err(IdeError::not_found("no Maven project found"));
    }
    let step = |p: &maven::MavenProject, extra: &[String]| -> IdeResult<BuildStep> {
        let mut s = BuildStep::new(
            &p.command,
            &["-B", "-Dstyle.color=never", maven::LOCAL_REPO_TRACKING_ARG],
            &subdir(root, &p.dir),
            Format::Maven,
        );
        s.args.extend(p.pom_args().into_iter().flatten().map(str::to_owned));
        s.args.extend(p.options.iter().cloned());
        if skip_jacoco {
            s.args.push("-Djacoco.skip=true".into());
        }
        s.args.extend(extra.iter().cloned());
        s.args.extend(goals.iter().map(|g| (*g).to_owned()));
        s.env = p.env.clone();
        linked::enable_if_linked(&mut s)?;
        if kind != BuildKind::Artifacts && has_shaded_module(root, m, p) {
            add_shaded_jars(&mut s)?;
        }
        Ok(s)
    };
    let Some(module) = module else {
        if kind == BuildKind::Build
            && let Some(narrowing) = narrowing
            && let Some(steps) = modules::narrowed_maven_steps(narrowing, root, m, &step, cancel)?
        {
            return Ok(steps);
        }
        return tops.iter().map(|p| step(p, &[])).collect();
    };
    // The reactor root containing the module builds it with what it depends on (`-pl … -am`).
    let rel = rel_str(root, module);
    let Some(target) = m.projects.iter().find(|p| p.dir == rel) else {
        return Err(IdeError::not_found("no linked Maven project found for module"));
    };
    let top = maven_reactor(m, &rel).ok_or_else(|| IdeError::not_found("no linked Maven project found for module"))?;
    if let Some(pl) = maven::module_selector(root, top, target) {
        return Ok(vec![step(top, &["-pl".into(), pl, "-am".into()])?]);
    }
    Ok(vec![step(top, &[])?])
}

// ---------------------------------------------------------------- JVM launches of non-Java modules

/// Whether the JVM module at `module` has Kotlin, Groovy or Scala sources, which jdtls does not compile.
pub fn has_non_java_sources(module: &Path) -> bool {
    has_non_java_sources_with(module, true, crate::maven::model::NonJavaCompilers::all())
}

/// Whether `module/src` contains non-Java JVM sources compiled by `compilers`.
/// Skips `src/*/resources` directories (runtime scripts and test fixtures are resources, not
/// compiled sources) and, when `include_tests` is false, skips test source sets (`src/test`,
/// `src/testFixtures`, `src/androidTest`).
pub(in crate::compile) fn has_non_java_sources_with(
    module: &Path,
    include_tests: bool,
    compilers: maven::NonJavaCompilers,
) -> bool {
    if !compilers.any() {
        return false;
    }
    fn walk(
        dir: &Path,
        depth_from_src: u32,
        max_depth: u32,
        include_tests: bool,
        compilers: maven::NonJavaCompilers,
    ) -> bool {
        let Ok(entries) = std::fs::read_dir(dir) else { return false };
        entries.flatten().any(|e| {
            let p = e.path();
            if p.is_dir() {
                if max_depth == 0 {
                    return false;
                }
                let name = e.file_name();
                if depth_from_src == 0
                    && !include_tests
                    && (name == "test" || name == "testFixtures" || name == "androidTest")
                {
                    return false;
                }
                if depth_from_src == 1 && name == "resources" {
                    return false;
                }
                walk(&p, depth_from_src + 1, max_depth - 1, include_tests, compilers)
            } else {
                p.extension().and_then(|x| x.to_str()).is_some_and(|x| compilers.matches_ext(x))
            }
        })
    }
    walk(&module.join("src"), 0, 12, include_tests, compilers)
}

pub(in crate::compile) fn reactor_projects<'a>(
    m: &'a maven::MavenModel,
    top: &'a maven::MavenProject,
) -> Vec<&'a maven::MavenProject> {
    maven::reactor_projects(m, top)
}

/// A step running Maven, its output parsed as Maven's.
pub(crate) fn maven_build_step(program: &str, args: &[&str], cwd: &Path) -> BuildStep {
    BuildStep::new(program, args, cwd, Format::Maven)
}

pub(crate) fn gradle_build_step(program: &str, args: &[&str], cwd: &Path) -> BuildStep {
    BuildStep::new(program, args, cwd, Format::Gradle)
}

/// The linked reactor root building the project at `module` (project-relative).
pub(crate) fn maven_reactor_dir<'a>(m: &'a maven::MavenModel, module: &str) -> Option<&'a maven::MavenProject> {
    maven_reactor(m, module)
}

/// The projects of the reactor `top`.
pub(crate) fn reactor_projects_of<'a>(
    m: &'a maven::MavenModel,
    top: &'a maven::MavenProject,
) -> Vec<&'a maven::MavenProject> {
    reactor_projects(m, top)
}

pub(in crate::compile) fn maven_reactor<'a>(m: &'a maven::MavenModel, module: &str) -> Option<&'a maven::MavenProject> {
    maven::reactor_for_dir(m, module)
}

/// Launch module first, followed by its upstream modules in the same Maven reactor.
/// External artifacts and unrelated linked reactors are never rebuilt for this launch.
pub(in crate::compile) fn maven_launch_projects<'a>(
    root: &Path,
    m: &'a maven::MavenModel,
    module: &Path,
    test: bool,
) -> Vec<&'a maven::MavenProject> {
    maven_upstream_projects(root, m, module, test, false).into_iter().map(|(project, _, _)| project).collect()
}

/// [`maven_launch_projects`] paired with whether each module's test sources are compiled for this launch.
pub(in crate::compile) fn maven_launch_projects_with_tests<'a>(
    root: &Path,
    m: &'a maven::MavenModel,
    module: &Path,
    test: bool,
) -> Vec<(&'a maven::MavenProject, bool)> {
    maven_upstream_projects(root, m, module, test, false)
        .into_iter()
        .map(|(project, _, needs_tests)| (project, needs_tests))
        .collect()
}

/// The upstream reactor modules whose classes a launch's classpath carries, using Maven
/// runtime scope for production launches.
/// Maven's runtime classpath leaves `provided` out — the container supplies those — while a
/// `provided` reactor module is still built by `-am` for the app to compile against, so
/// handing its `target/classes` to the launched JVM loads classes the app must not see.
pub(in crate::compile) fn maven_classpath_projects<'a>(
    root: &Path,
    m: &'a maven::MavenModel,
    module: &Path,
    test: bool,
) -> Vec<&'a maven::MavenProject> {
    // Maven's test classpath, like javac's compile classpath, does include `provided`.
    maven_class_projects(root, m, module, test, !test)
}

/// Of [`maven_upstream_projects`], those whose classes are on the classpath. A jar another
/// classifier selects holds only what the module packs into it, so Maven's resolved classpath
/// supplies that jar and the module's whole output stays off (#12209).
pub(in crate::compile) fn maven_class_projects<'a>(
    root: &Path,
    m: &'a maven::MavenModel,
    module: &Path,
    test: bool,
    runtime_only: bool,
) -> Vec<&'a maven::MavenProject> {
    maven_upstream_projects(root, m, module, test, runtime_only)
        .into_iter()
        .filter_map(|(project, classes, _)| classes.then_some(project))
        .collect()
}

pub(in crate::compile) fn is_test_jar_dependency(dep: &maven::MavenDependency) -> bool {
    matches!(
        (dep.kind.as_str(), dep.classifier.as_deref()),
        ("test-jar", None | Some("tests")) | ("jar" | "", Some("tests"))
    )
}

/// The launch module and its upstream modules in the same reactor, whether a dependency
/// asks for each one's own classes rather than only for a jar with another classifier, and
/// whether this launch compiles its test sources.
pub(in crate::compile) fn maven_upstream_projects<'a>(
    root: &Path,
    m: &'a maven::MavenModel,
    module: &Path,
    test: bool,
    runtime_only: bool,
) -> Vec<(&'a maven::MavenProject, bool, bool)> {
    let rel = rel_str(root, module);
    let Some(top) = maven_reactor(m, &rel) else { return Vec::new() };
    let reactor = reactor_projects(m, top);
    let Some(start) = reactor.iter().find(|p| p.dir == rel) else { return Vec::new() };
    let dependency_key =
        |dep: &'a maven::MavenDependency| (&dep.group_id, &dep.artifact_id, &dep.kind, &dep.classifier);
    // A direct declaration wins over an occurrence through another reactor module.
    let non_runtime: HashSet<_> = start
        .dependencies
        .iter()
        .filter(|dep| runtime_only && dep.resolved() && matches!(dep.scope.as_str(), "provided" | "test"))
        .map(dependency_key)
        .collect();
    let mut pending = vec![*start];
    let mut seen = HashSet::new();
    let mut classes = HashSet::from([&start.pom]);
    let mut tests = HashSet::new();
    if test {
        tests.insert(&start.pom);
    }
    let mut projects = Vec::new();
    while let Some(p) = pending.pop() {
        if !seen.insert(&p.pom) {
            continue;
        }
        projects.push(p);
        for dep in &p.dependencies {
            if !dep.resolved()
                || dep.scope == "system"
                || (dep.scope == "test" && (!test || p.pom != start.pom))
                || (runtime_only && (dep.scope == "provided" || non_runtime.contains(&dependency_key(dep))))
            {
                continue;
            }
            if let Some(upstream) = reactor_dependency(&reactor, dep) {
                if matches!(dep.classifier.as_deref(), None | Some("" | "tests")) || dep.kind == "test-jar" {
                    classes.insert(&upstream.pom);
                }
                if is_test_jar_dependency(dep) {
                    tests.insert(&upstream.pom);
                }
                pending.push(upstream);
            }
        }
    }
    projects.into_iter().map(|p| (p, classes.contains(&p.pom), tests.contains(&p.pom))).collect()
}

pub(in crate::compile) fn reactor_dependency<'a>(
    reactor: &[&'a maven::MavenProject],
    dep: &maven::MavenDependency,
) -> Option<&'a maven::MavenProject> {
    reactor.iter().copied().find(|u| {
        u.group_id == dep.group_id
            && u.artifact_id == dep.artifact_id
            && dep.version.as_ref().is_none_or(|v| *v == u.version)
    })
}

/// Plugins can resolve test dependencies of any module built by -am, including upstream
/// modules whose tests do not belong on the launch classpath (#13612).
pub(in crate::compile) fn has_reactor_test_jar(root: &Path, model: &BuildModel, module: &Path) -> bool {
    let Some(m) = &model.maven else { return false };
    if !m.projects.iter().flat_map(|p| &p.dependencies).any(is_test_jar_dependency) {
        return false;
    }
    let rel = rel_str(root, module);
    let Some(top) = maven_reactor(m, &rel) else { return false };
    let reactor = reactor_projects(m, top);
    let mut pending: Vec<_> = reactor.iter().copied().filter(|p| top.dir == rel || p.dir == rel).collect();
    let mut seen = HashSet::new();
    while let Some(project) = pending.pop() {
        if !seen.insert(&project.pom) {
            continue;
        }
        for dep in &project.dependencies {
            if !dep.resolved() || dep.scope == "system" {
                continue;
            }
            let Some(upstream) = reactor_dependency(&reactor, dep) else { continue };
            if is_test_jar_dependency(dep) {
                return true;
            }
            pending.push(upstream);
        }
    }
    false
}
