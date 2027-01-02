//! Single-file Java compilation with `javac` for the Recompile action (#2476).
//!
//! A module build (`-pl … -am`) still walks every upstream module, and packaging
//! walks the whole reactor; compiling one file only needs that file's module
//! outputs plus its dependency classpath, which is much faster to assemble.
use super::*;
use crate::compile::fingerprint::{LaunchFingerprint, launch_fingerprint};
use crate::compile::launch::{add_shaded_jars, add_test_jar_extension, has_shaded_module};
use crate::compile::output::normalize;
use crate::compile::output::parse::Format;
use crate::compile::plans::maven::{
    has_reactor_test_jar, maven_build_step, maven_class_projects, maven_classpath_projects, maven_reactor,
    maven_upstream_projects,
};
use crate::compile::plans::{rel_str, subdir};
use crate::compile::structure::language_release;
use crate::jbuild::{CompilerConfig, SourceSet};
use crate::{BuildModel, maven, process};
use ide_core::{CancellationToken, IdeError, IdeResult};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

// Older records include undeclared reactor test outputs even in runtime classpaths, record
// reactor modules a module only needs as `provided` (#9537), or lack system-scope jars of
// upstream reactor modules.
const CLASSPATH_CACHE_VERSION: u32 = 4;
const GRADLE_COMPILE_CP_INIT_SCRIPT: &str = include_str!("../gradle/scripts/compile-cp.init.gradle");

pub(super) fn is_java_file(file: &Path) -> IdeResult<String> {
    if file.extension().is_none_or(|ext| !ext.eq_ignore_ascii_case("java")) {
        return Err(IdeError::invalid("only Java sources can be compiled as a single file"));
    }
    if !file.is_file() {
        return Err(IdeError::not_found("no Java source found for single-file compilation"));
    }
    Ok(file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
}

pub(super) fn is_test_source(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split(['/', '\\']).collect();
    parts.windows(2).any(|w| w == ["src", "test"])
}

pub(super) fn java_home_major(env: &BTreeMap<String, String>) -> Option<u32> {
    let home = env.get("JAVA_HOME").filter(|h| !h.trim().is_empty())?;
    let release = fs::read_to_string(Path::new(home).join("release")).ok()?;
    let value = release.lines().find_map(|l| l.trim().strip_prefix("JAVA_VERSION="))?;
    let value = value.trim().trim_matches(['"', '\'']);
    language_release(value)
}

/// `--release N` from JDK 9 on; older compilers only know `-source` / `-target`.
pub(super) fn release_args(level: Option<u32>, jdk_major: Option<u32>) -> Vec<String> {
    let Some(level) = level else { return Vec::new() };
    if jdk_major.is_none_or(|m| m >= 9) {
        vec!["--release".into(), level.to_string()]
    } else {
        vec!["-source".into(), format!("1.{level}"), "-target".into(), format!("1.{level}")]
    }
}

pub(super) fn join_classpath(entries: impl IntoIterator<Item = String>) -> String {
    let separator = if cfg!(windows) { ";" } else { ":" };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in entries {
        if !entry.is_empty() && seen.insert(entry.clone()) {
            out.push(entry);
        }
    }
    out.join(separator)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_javac_step(
    javac: &str,
    cwd: &Path,
    out_dir: &Path,
    classpath: &str,
    encoding: &str,
    sources: &[PathBuf],
    release: Vec<String>,
    proc_full: bool,
    extra: &[String],
    file: &Path,
    env: BTreeMap<String, String>,
) -> IdeResult<BuildStep> {
    fs::create_dir_all(out_dir)
        .map_err(|e| IdeError::internal(format!("cannot create {} ({e})", out_dir.display())))?;
    // Raw `javac` prints `path:line: error: …`, the same form Gradle forwards.
    let mut step = BuildStep::new(javac, &[], cwd, Format::Gradle);
    step.args.extend(["-encoding".into(), encoding.to_owned(), "-g".into()]);
    step.args.extend(["-d".into(), out_dir.to_string_lossy().into_owned()]);
    if !classpath.is_empty() {
        step.args.extend(["-cp".into(), classpath.to_owned()]);
    }
    // Classes of the module that were never built (or are older than their source) are read
    // from its sources; only `file` is written, so a test compile never puts main classes
    // into test-classes.
    if !sources.is_empty() {
        let separator = if cfg!(windows) { ";" } else { ":" };
        step.args.push("-sourcepath".into());
        step.args.push(sources.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join(separator));
        step.args.push("-implicit:none".into());
    }
    step.args.extend(release);
    if proc_full {
        // JDK 23+ disables implicit annotation processing; `-proc:full` re-enables it
        // (Lombok on the classpath, #13939).
        step.args.push("-proc:full".into());
    }
    step.args.extend(extra.iter().cloned());
    step.args.push(file.to_string_lossy().into_owned());
    step.env = env;
    step.mkdirs = vec![out_dir.to_path_buf()];
    Ok(step)
}

/// The last resolved dependency classpath for one module and scope. A fingerprint
/// permits reuse during a build; NoBuild also uses records without one.
#[derive(Debug, Deserialize, Serialize)]
struct CachedClasspath {
    version: u32,
    fingerprint: Option<LaunchFingerprint>,
    classpath: String,
}

/// A `.java` source and the module build that compiles it.
pub struct SingleFileTarget {
    /// Absolute module directory.
    pub module: PathBuf,
    /// The source is under `src/test`: compile to test classes with the test classpath.
    pub test: bool,
    /// Absolute `target/classes` (or `target/test-classes`).
    pub out_dir: PathBuf,
    /// Reactor root building the module (owns the Maven command and options).
    pub top: maven::MavenProject,
    /// `-pl` value of the module relative to the reactor root; empty when the
    /// module is the root itself.
    pub pl: String,
    /// `maven.compiler.release` (or equivalent) of the module's project.
    pub java_version: Option<u32>,
    /// `project.build.sourceEncoding` of the module's project, as the POM spells it.
    pub source_encoding: Option<String>,
}

/// Locates the linked Maven module owning a `.java` source file.
pub fn single_file_target(root: &Path, model: &BuildModel, file: &Path) -> IdeResult<SingleFileTarget> {
    is_java_file(file)?;
    let Some(m) = &model.maven else {
        return Err(IdeError::not_found("no linked Maven project found for module"));
    };
    // The innermost project whose directory contains the file owns it; the
    // aggregator root (`""`) is a prefix of everything, so take the longest match.
    let rel = rel_str(root, file);
    let project = m
        .projects
        .iter()
        .filter(|p| rel == p.dir || rel.starts_with(&format!("{}/", p.dir)) || p.dir.is_empty())
        .max_by_key(|p| p.dir.len())
        .ok_or_else(|| IdeError::not_found("no linked Maven project found for module"))?;
    if project.packaging == "pom" {
        // An aggregator owns no sources itself: a file that only matches it
        // belongs to no linked module.
        return Err(IdeError::not_found("no linked Maven project found for module"));
    }
    let module = subdir(root, &project.dir);
    let top = maven_reactor(m, &project.dir)
        .ok_or_else(|| IdeError::not_found("no linked Maven project found for module"))?;
    let pl = maven::module_selector(root, top, project).unwrap_or_default();
    // Test sources see the test classpath and compile into test classes.
    let test = is_test_source(&rel);
    let out_dir = module.join("target").join(if test { "test-classes" } else { "classes" });
    Ok(SingleFileTarget {
        module,
        test,
        out_dir,
        top: top.clone(),
        pl,
        java_version: project.java_version,
        source_encoding: project.source_encoding.clone(),
    })
}

/// The Maven reactor target for a launch module whose source file is not known yet.
fn module_target(root: &Path, model: &BuildModel, module: &Path, test: bool) -> IdeResult<SingleFileTarget> {
    let Some(m) = &model.maven else {
        return Err(IdeError::not_found("no linked Maven project found for module"));
    };
    let module = if module.is_absolute() { module.to_path_buf() } else { root.join(module) };
    let project = m
        .projects
        .iter()
        .find(|p| root.join(&p.dir) == module)
        .ok_or_else(|| IdeError::not_found("no linked Maven project found for module"))?;
    let top = maven_reactor(m, &project.dir)
        .ok_or_else(|| IdeError::not_found("no linked Maven reactor found for module"))?;
    let pl = maven::module_selector(root, top, project).unwrap_or_default();
    let out_dir = module.join("target").join(if test { "test-classes" } else { "classes" });
    Ok(SingleFileTarget {
        module,
        test,
        out_dir,
        top: top.clone(),
        pl,
        java_version: project.java_version,
        source_encoding: project.source_encoding.clone(),
    })
}

/// `javac` for the module: its `JAVA_HOME`, else `PATH`.
pub fn find_javac(env: &BTreeMap<String, String>) -> String {
    let home = env.get("JAVA_HOME").map(Path::new);
    let exe = if cfg!(windows) { "javac.exe" } else { "javac" };
    if let Some(javac) = home.map(|h| h.join("bin").join(exe)).filter(|p| p.is_file()) {
        return javac.to_string_lossy().into_owned();
    }
    exe.to_owned()
}

/// The module and the upstream reactor modules on its launch runtime classpath.
/// A `system`-scope dependency declared by any of them reaches that classpath.
fn launch_maven_projects<'a>(root: &Path, model: &'a BuildModel, module: &Path) -> Vec<&'a maven::MavenProject> {
    let Some(m) = &model.maven else { return Vec::new() };
    let module = if module.is_absolute() { module.to_path_buf() } else { root.join(module) };
    let mut projects: Vec<_> =
        maven_upstream_projects(root, m, &module, false, true).into_iter().map(|(project, _, _)| project).collect();
    if projects.is_empty() {
        projects.extend(m.projects.iter().find(|p| root.join(&p.dir) == module));
    }
    projects
}

/// Existing system-scope dependencies of this module and its upstream reactor modules.
/// Maven resolves these from their local files.
pub fn maven_system_classpath(root: &Path, model: &BuildModel, module: &Path) -> Vec<PathBuf> {
    launch_maven_projects(root, model, module)
        .iter()
        .flat_map(|p| &p.system_paths)
        .filter(|p| p.is_file())
        .cloned()
        .collect()
}

fn with_system_classpath(root: &Path, model: &BuildModel, module: &Path, classpath: String) -> String {
    let system = maven_system_classpath(root, model, module);
    if system.is_empty() {
        return classpath;
    }
    join_classpath(std::env::split_paths(&classpath).chain(system).map(|p| p.to_string_lossy().into_owned()))
}

/// Dependency classpath of the module: existing reactor class directories plus
/// `mvn dependency:build-classpath` (which resolves without compiling anything,
/// so `-am` stays cheap). Entries are platform-separated (`;` on Windows).
pub fn single_file_classpath(root: &Path, model: &BuildModel, target: &SingleFileTarget) -> IdeResult<String> {
    single_file_classpath_cancellable(root, model, target, &CancellationToken::new())
}

fn single_file_classpath_cancellable(
    root: &Path,
    model: &BuildModel,
    target: &SingleFileTarget,
    cancel: &CancellationToken,
) -> IdeResult<String> {
    let scope = if target.test { "test" } else { "compile" };
    classpath(root, model, target, scope, false, false, cancel)
}

/// Runtime (or test) dependency classpath for a launch module.
///
/// The Java language server runs on its own JDK, so its Maven model can select a
/// different JDK profile and dependency classifier than the project launch. Use the
/// same Maven process that builds the module instead.
#[allow(clippy::too_many_arguments)]
pub fn module_classpath(
    root: &Path,
    model: &BuildModel,
    module: &Path,
    test: bool,
    include_provided: bool,
    local_repo: Option<PathBuf>,
    cache: &Path,
    cancel: &ide_core::CancellationToken,
) -> IdeResult<String> {
    module_classpaths(root, model, &[module.to_path_buf()], test, include_provided, local_repo, cache, cancel)
}

/// Uses the last launch classpath, or probes dependencies without invoking the compile lifecycle.
pub fn module_classpath_without_build(
    root: &Path,
    model: &BuildModel,
    module: &Path,
    test: bool,
    include_provided: bool,
    cache: &Path,
    cancel: &CancellationToken,
) -> IdeResult<String> {
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let include_provided = include_provided && !test;
    let target = module_target(root, model, module, test)?;
    if let Some(path) = classpath_cache_path(root, cache, module, test, include_provided)
        && let Ok(bytes) = fs::read(path)
        && let Ok(cached) = serde_json::from_slice::<CachedClasspath>(&bytes)
        && cached.version == CLASSPATH_CACHE_VERSION
        && classpath_entries_exist(root, &cached.classpath)
    {
        return Ok(with_system_classpath(root, model, &target.module, cached.classpath));
    }
    classpath(root, model, &target, if test { "test" } else { "runtime" }, false, include_provided, cancel)
}

/// [`module_classpath`] of `modules[0]`. The other modules, launched together with it
/// (#3971), share its Maven probe when they have no cached classpath, which leaves
/// theirs cached for their own launches. `include_provided` adds the `provided` dependencies
/// to a runtime classpath (Spring Boot launches).
#[allow(clippy::too_many_arguments)]
pub fn module_classpaths(
    root: &Path,
    model: &BuildModel,
    modules: &[PathBuf],
    test: bool,
    include_provided: bool,
    local_repo: Option<PathBuf>,
    cache: &Path,
    cancel: &ide_core::CancellationToken,
) -> IdeResult<String> {
    let include_provided = include_provided && !test;
    let mut probes: Vec<Probe> = Vec::new();
    for (i, module) in modules.iter().enumerate() {
        let target = match module_target(root, model, module, test) {
            Ok(target) => target,
            Err(e) if i == 0 => return Err(e),
            Err(_) => continue,
        };
        if i > 0 && (target.top.dir != probes[0].0.top.dir || probes.iter().any(|p| p.0.module == target.module)) {
            continue;
        }
        let fingerprint = launch_fingerprint(root, model, &target.module, test, local_repo.clone(), cancel)?;
        let cache_path = classpath_cache_path(root, cache, &target.module, test, include_provided);
        if let (Some(fingerprint), Some(path)) = (&fingerprint, &cache_path)
            && let Ok(bytes) = fs::read(path)
            && let Ok(cached) = serde_json::from_slice::<CachedClasspath>(&bytes)
            && cached.version == CLASSPATH_CACHE_VERSION
            && classpath_entries_exist(root, &cached.classpath)
            // The class path starts with the output folders of the reactor's modules.
            && cached.fingerprint.as_ref().is_some_and(|recorded| {
                let dirs: Vec<PathBuf> = std::env::split_paths(&cached.classpath).filter(|p| p.is_dir()).collect();
                recorded.same_inputs(fingerprint, root, &dirs)
            })
        {
            if i == 0 {
                return Ok(with_system_classpath(root, model, &target.module, cached.classpath));
            }
            continue;
        }
        probes.push(Probe(target, fingerprint, cache_path));
    }
    let scope = if test { "test" } else { "runtime" };
    let targets: Vec<&SingleFileTarget> = probes.iter().map(|p| &p.0).collect();
    let classpaths = match classpaths(root, model, &targets, scope, true, include_provided, cancel) {
        Ok(classpaths) => classpaths,
        // Another module's failure must not cost this launch its own probe.
        Err(_) if targets.len() > 1 && !cancel.is_cancelled() => {
            classpaths(root, model, &targets[..1], scope, true, include_provided, cancel)?
        }
        Err(e) => return Err(e),
    };
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    for (Probe(_, fingerprint, cache_path), classpath) in probes.into_iter().zip(&classpaths) {
        if let Some(path) = cache_path {
            let cached =
                CachedClasspath { version: CLASSPATH_CACHE_VERSION, fingerprint, classpath: classpath.clone() };
            if let Err(error) = cache_classpath(&path, &cached) {
                tracing::debug!(path = %path.display(), %error, "Cannot cache the Java launch classpath");
            }
        }
    }
    let classpath = classpaths.into_iter().next().ok_or_else(no_classpath)?;
    Ok(with_system_classpath(root, model, &modules[0], classpath))
}

/// A module whose classpath the Maven probe resolves, with its cache key and file.
struct Probe(SingleFileTarget, Option<LaunchFingerprint>, Option<PathBuf>);

/// One cache file per module and scope. Mirroring the module path keeps nested
/// modules and their different dependency scopes from overwriting each other.
fn classpath_cache_path(
    root: &Path,
    cache: &Path,
    module: &Path,
    test: bool,
    include_provided: bool,
) -> Option<PathBuf> {
    let relative = module.strip_prefix(root).ok()?;
    let mut path = cache.join("java-launch/classpaths");
    path.push(if relative.as_os_str().is_empty() { Path::new("_root") } else { relative });
    path.push(match (test, include_provided) {
        (true, _) => "test.json",
        (false, false) => "runtime.json",
        (false, true) => "runtime-provided.json",
    });
    Some(path)
}

/// Best-effort cache persistence. A failed write only costs one later Maven
/// probe, so the launch still succeeds even when the cache directory is unusable.
fn cache_classpath(path: &Path, cached: &CachedClasspath) -> IdeResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, serde_json::to_vec(cached).map_err(|e| IdeError::internal(e.to_string()))?)?;
    Ok(())
}

/// A cache entry stays valid while every file exists. Maven also emits reactor
/// output directories for modules with no classes, which may legitimately never be
/// created; the launch snapshot already supplies the module's classes in that case.
fn classpath_entries_exist(root: &Path, classpath: &str) -> bool {
    // Temp directories on macOS are commonly reached through `/var`, while Maven
    // reports the canonical `/private/var` path. Compare against both spellings.
    let canonical_root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    std::env::split_paths(classpath).all(|entry| {
        entry.exists()
            || ((entry.starts_with(root) || entry.starts_with(&canonical_root))
                && (entry.ends_with(Path::new("target/classes")) || entry.ends_with(Path::new("target/test-classes"))))
    })
}

fn classpath(
    root: &Path,
    model: &BuildModel,
    target: &SingleFileTarget,
    scope: &str,
    compile_first: bool,
    include_provided: bool,
    cancel: &CancellationToken,
) -> IdeResult<String> {
    let classpath = classpaths(root, model, &[target], scope, compile_first, include_provided, cancel)?
        .pop()
        .ok_or_else(no_classpath)?;
    Ok(with_system_classpath(root, model, &target.module, classpath))
}

fn no_classpath() -> IdeError {
    IdeError::internal("no class path was resolved for the module")
}

/// The classpath of each of `targets` (modules of one reactor) from one Maven probe, or two
/// when only Maven can tell their system-scope jars.
fn classpaths(
    root: &Path,
    model: &BuildModel,
    targets: &[&SingleFileTarget],
    scope: &str,
    compile_first: bool,
    include_provided: bool,
    cancel: &CancellationToken,
) -> IdeResult<Vec<String>> {
    let probe = run_probe(root, model, targets, scope, compile_first, cancel)?;
    let provided = include_provided && scope == "runtime";
    let mut classpaths: Vec<String> = targets
        .iter()
        .map(|target| target_classpath(root, model, target, scope, provided, &probe))
        .collect::<IdeResult<_>>()?;
    // Maven's runtime scope leaves provided dependencies out, as an embedded servlet container
    // declared `provided` in a war project. The compile scope has them, so append what it adds.
    // A failed compile probe must not cost the launch the classpath the runtime probe already
    // resolved (#11244): the run still starts, only without the `provided` additions.
    if provided {
        match run_probe(root, model, targets, "compile", compile_first, cancel) {
            Ok(probe) => {
                for (target, classpath) in targets.iter().zip(&mut classpaths) {
                    let mut entries: Vec<String> =
                        std::env::split_paths(classpath.as_str()).map(|p| p.to_string_lossy().into_owned()).collect();
                    let known = entries.len();
                    match probe_entries(target, &probe) {
                        Ok(entries_from_probe) => {
                            for entry in entries_from_probe {
                                if !entries.contains(&entry) {
                                    entries.push(entry);
                                }
                            }
                        }
                        Err(error) => tracing::debug!(%error, "Cannot read the compile probe's classpath entries"),
                    }
                    if entries.len() > known {
                        *classpath = join_classpath(entries);
                    }
                }
            }
            Err(error) => tracing::debug!(
                %error,
                "The compile probe for the provided dependencies failed; running without them"
            ),
        }
    }
    // Maven's runtime scope leaves system-scope dependencies out; its other scopes have them
    // (the compile probe above already added them).
    if scope == "runtime" && !provided {
        let needs_maven = |target: &SingleFileTarget| {
            launch_maven_projects(root, model, &target.module).iter().any(|p| p.maven_system_paths)
        };
        let (indices, system): (Vec<usize>, Vec<&SingleFileTarget>) =
            targets.iter().copied().enumerate().filter(|(_, target)| needs_maven(target)).unzip();
        if !system.is_empty() {
            let probe = run_probe(root, model, &system, "system", compile_first, cancel)?;
            for (i, target) in indices.into_iter().zip(system) {
                let entries = probe_entries(target, &probe)?;
                classpaths[i] = join_classpath(
                    std::env::split_paths(&classpaths[i]).map(|p| p.to_string_lossy().into_owned()).chain(entries),
                );
            }
        }
    }
    Ok(classpaths)
}

/// Runs `dependency:build-classpath` for `targets`; returns the file, relative to each
/// module, it wrote that module's dependencies of `scope` to.
fn run_probe(
    root: &Path,
    model: &BuildModel,
    targets: &[&SingleFileTarget],
    scope: &str,
    compile_first: bool,
    cancel: &CancellationToken,
) -> IdeResult<String> {
    let top = &targets[0].top;
    // Each module writes its own result. Concurrent probes for different scopes need distinct files.
    let probe = format!("target/ide-{scope}-cp.txt");
    let mut args = vec!["-B", "-Dstyle.color=never", maven::LOCAL_REPO_TRACKING_ARG];
    args.extend(top.pom_args().into_iter().flatten());
    args.extend(top.options.iter().map(String::as_str));
    // The reactor root among them builds every module.
    let selection = if targets.iter().any(|t| t.pl.is_empty()) {
        String::new()
    } else {
        let mut pl: Vec<&str> = targets.iter().map(|t| t.pl.as_str()).collect();
        pl.sort();
        pl.dedup();
        pl.join(",")
    };
    if !selection.is_empty() {
        args.extend(["-pl", selection.as_str(), "-am"]);
    }
    let output_arg = format!("-Dmdep.outputFile={probe}");
    let scope_arg = format!("-DincludeScope={scope}");
    // The dependency plugin needs the reactor outputs in this Maven session too.
    if compile_first {
        args.push("compile");
    }
    let build_classpath = maven::plugin_goal(
        "dependency:build-classpath",
        maven::local_repository_for(&top.options).as_deref(),
        maven::maven_version(&top.command),
    );
    args.extend([build_classpath.as_str(), output_arg.as_str(), scope_arg.as_str(), "-q"]);
    let top_dir = subdir(root, &top.dir);
    let mut step = maven_build_step(&top.command, &args, &top_dir);
    step.env = top.env.clone();
    super::linked::enable_if_linked(&mut step)?;
    if compile_first && targets.iter().any(|target| has_reactor_test_jar(root, model, &target.module)) {
        add_test_jar_extension(&mut step)?;
    }
    if compile_first && model.maven.as_ref().is_some_and(|m| has_shaded_module(root, m, top)) {
        add_shaded_jars(&mut step)?;
    }
    let out =
        process::run_bounded(&step.program, &step.args, &step.cwd, &step.env, cancel, |_, _| {}).map_err(|e| {
            if e.kind == ide_core::error::ErrorKind::Cancelled {
                e
            } else {
                IdeError::internal(format!("cannot resolve the compile classpath: {}", e.message))
            }
        })?;
    if !out.success {
        // Maven reports reactor/dependency failures on stdout, not only stderr.
        let tail: Vec<&str> = out.text.lines().filter(|l| !l.trim().is_empty()).collect();
        let tail = tail.iter().rev().take(5).rev().cloned().collect::<Vec<_>>().join("\n");
        return Err(IdeError::internal(format!("cannot resolve the compile classpath:\n{tail}")));
    }
    Ok(probe)
}

/// The classpath of `target` after a probe: its reactor class directories, then
/// the dependencies Maven wrote to the module's probe file.
fn target_classpath(
    root: &Path,
    model: &BuildModel,
    target: &SingleFileTarget,
    scope: &str,
    include_provided: bool,
    probe: &str,
) -> IdeResult<String> {
    let mut entries: Vec<String> = Vec::new();
    // The module's own classes first: the file almost always uses classes next to it.
    let own: &[&str] = if target.test { &["target/test-classes", "target/classes"] } else { &["target/classes"] };
    for out in own {
        let path = target.module.join(out);
        if path.is_dir() {
            entries.push(path.to_string_lossy().into_owned());
        }
    }
    if let Some(m) = &model.maven {
        // Upstream reactor modules first: their freshly built classes shadow
        // installed snapshots of the same artifacts. A runtime classpath leaves the
        // `provided` ones out, as `dependency:build-classpath` would, unless asked to keep them.
        let projects = if scope == "runtime" && !include_provided {
            maven_classpath_projects(root, m, &target.module, target.test)
        } else {
            maven_class_projects(root, m, &target.module, target.test, false)
        };
        for project in projects {
            let dir = subdir(root, &project.dir);
            if dir == target.module {
                continue;
            }
            // A dependency's tests are not exported with its main artifact. Any explicitly
            // declared test artifact is supplied by Maven's resolved classpath below.
            let path = dir.join("target/classes");
            if path.is_dir() {
                entries.push(path.to_string_lossy().into_owned());
            }
        }
    }
    entries.extend(probe_entries(target, probe)?);
    Ok(join_classpath(entries))
}

/// The classpath entries a probe wrote for `target`.
fn probe_entries(target: &SingleFileTarget, probe: &str) -> IdeResult<Vec<String>> {
    // With `-am` every visited module writes its own file; only this module's counts.
    let cp_file = target.module.join(probe);
    let content = fs::read_to_string(&cp_file).map_err(|e| {
        IdeError::internal(format!("cannot resolve the compile classpath: {} ({e})", cp_file.display()))
    })?;
    let separator = if cfg!(windows) { ';' } else { ':' };
    Ok(content.split([separator, '\n', '\r']).map(str::trim).filter(|e| !e.is_empty()).map(str::to_owned).collect())
}

/// The `javac` step compiling `file` into `target`'s output directory.
pub fn javac_step(target: &SingleFileTarget, file: &Path, classpath: &str, javac: &str) -> IdeResult<BuildStep> {
    let sources = source_roots(target);
    let release = release_args(target.java_version, java_home_major(&target.top.env));
    build_javac_step(
        javac,
        &target.module,
        &target.out_dir,
        classpath,
        target.source_encoding.as_deref().unwrap_or("UTF-8"),
        &sources,
        release,
        java_home_major(&target.top.env).is_some_and(|m| m >= 23),
        &[],
        file,
        target.top.env.clone(),
    )
}

/// The module's Java source folders that exist, generated ones included; test sources see
/// the main ones too.
fn source_roots(target: &SingleFileTarget) -> Vec<PathBuf> {
    let scopes: &[(&str, &str)] = if target.test {
        &[("src/test/java", "target/generated-test-sources"), ("src/main/java", "target/generated-sources")]
    } else {
        &[("src/main/java", "target/generated-sources")]
    };
    let mut roots = Vec::new();
    for (src, generated) in scopes {
        roots.push(target.module.join(src));
        let generated = target.module.join(generated);
        let mut dirs: Vec<PathBuf> =
            fs::read_dir(&generated).into_iter().flatten().flatten().map(|d| d.path()).filter(|p| p.is_dir()).collect();
        dirs.sort();
        roots.extend(dirs);
    }
    roots.retain(|p| p.is_dir());
    roots
}

/// Resolves the classpath and plans the `javac` invocation for one Java source.
pub fn compile_file_plan(root: &Path, model: &BuildModel, file: &Path) -> IdeResult<BuildPlan> {
    compile_file_plan_cancellable(root, model, file, "UTF-8", &CancellationToken::new())
}

/// Cancellable [`compile_file_plan`].
pub fn compile_file_plan_cancellable(
    root: &Path,
    model: &BuildModel,
    file: &Path,
    fallback_encoding: &str,
    cancel: &CancellationToken,
) -> IdeResult<BuildPlan> {
    let mut target = single_file_target(root, model, file)?;
    target.source_encoding.get_or_insert_with(|| fallback_encoding.to_owned());
    let classpath = single_file_classpath_cancellable(root, model, &target, cancel)?;
    let javac = find_javac(&target.top.env);
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(BuildPlan {
        system: BuildSystem::Maven,
        title: format!("Compile {name}"),
        steps: vec![javac_step(&target, file, &classpath, &javac)?],
    })
}

fn gradle_for_file<'a>(
    root: &Path,
    model: &'a BuildModel,
    file: &Path,
) -> Option<(&'a crate::GradleModel, &'a crate::GradleProject, PathBuf)> {
    let file = normalize(file);
    let file_ref = &file;
    model
        .gradle
        .iter()
        .flat_map(|g| {
            let g_dir = normalize(&subdir(root, &g.dir));
            let g_depth = g_dir.components().count();
            g.projects.iter().filter_map(move |p| {
                let p_dir = normalize(&subdir(root, &p.dir));
                file_ref.starts_with(&p_dir).then_some((g, p, p_dir, g_depth))
            })
        })
        .max_by_key(|(_, _, p_dir, g_depth)| (p_dir.components().count(), *g_depth))
        .map(|(g, p, p_dir, _)| (g, p, p_dir))
}

/// Whether `file` lies inside a linked Gradle project of `model`.
pub fn has_gradle_file_target(root: &Path, model: &BuildModel, file: &Path) -> bool {
    gradle_for_file(root, model, file).is_some()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GradleCompileCp {
    out_dir: Option<String>,
    #[serde(default)]
    classpath: Vec<String>,
    #[serde(default)]
    src_dirs: Vec<String>,
    encoding: Option<String>,
    release: Option<u32>,
}

/// The dependencies Gradle compiles the Java sources (or tests) of `project` with, and what else a
/// single-file compile needs to know.
fn gradle_compile_cp(
    root: &Path,
    gradle: &crate::gradle::GradleModel,
    project: &crate::gradle::GradleProject,
    test: bool,
    cache: &Path,
    cancel: &CancellationToken,
) -> IdeResult<GradleCompileCp> {
    let scope = if test { "test" } else { "main" };
    fs::create_dir_all(cache)?;
    let gradle_dir = subdir(root, &gradle.dir);
    // `per_project`: the build enables Isolated Projects and keeps it, with the configuration cache.
    let attempt = |per_project: bool| {
        let extra = if per_project { crate::gradle::CANONICAL_PATHS_SCRIPT } else { "" };
        // Apart: a probe of another build in the project may be reading the other version.
        let name = if per_project { "gradle-compile-cp-isolated.init.gradle" } else { "gradle-compile-cp.init.gradle" };
        let init_script = cache.join(name);
        fs::write(&init_script, format!("{GRADLE_COMPILE_CP_INIT_SCRIPT}{extra}"))?;
        let mut args: Vec<String> = vec!["--console=plain".into(), "-q".into()];
        if per_project {
            args.push(crate::gradle::ISOLATED_PROJECTS_ARG.into());
        } else {
            args.extend(crate::gradle::NO_CONFIGURATION_CACHE.map(String::from));
            args.extend(crate::gradle::no_isolated_projects(&gradle_dir, &gradle.env));
        }
        args.extend([
            "--init-script".into(),
            init_script.to_string_lossy().into_owned(),
            format!("-Popenidea.target={}", project.path),
            format!("-Popenidea.scope={scope}"),
            // Without the configuration cache the script reports while it configures the build.
            // By name: Gradle 8.5 configures only the root project for `:openideaCompileCp`.
            if per_project { "openideaCompileCp" } else { "help" }.into(),
        ]);
        let mut reported: Option<String> = None;
        let out = process::run_bounded(&gradle.command, &args, &gradle_dir, &gradle.env, cancel, |_, line| {
            if let Some(json) = line.strip_prefix("@openidea-compile-cp\t") {
                reported = Some(json.to_owned());
            }
        })
        .map_err(|e| {
            if e.kind == ide_core::error::ErrorKind::Cancelled {
                e
            } else {
                IdeError::internal(format!("cannot resolve the compile classpath: {}", e.message))
            }
        })?;
        IdeResult::Ok((out, reported))
    };
    let isolated = crate::gradle::enables_isolated_projects(&gradle_dir, &gradle.env)
        && !crate::sync::isolated_projects_failed(root, cache, gradle);
    let (mut out, mut reported) = attempt(isolated)?;
    // No report with Isolated Projects kept (a Gradle too old for the script, a root project with a
    // task of that name, a violation of its own): probe with Isolated Projects off.
    if isolated && (!out.success || reported.is_none()) {
        (out, reported) = attempt(false)?;
    }
    if !out.success {
        let tail: Vec<&str> = out.text.lines().filter(|l| !l.trim().is_empty()).collect();
        let tail = tail.iter().rev().take(5).rev().cloned().collect::<Vec<_>>().join("\n");
        return Err(IdeError::internal(format!("cannot resolve the compile classpath:\n{tail}")));
    }
    let json = reported.ok_or_else(|| {
        IdeError::internal(format!(
            "cannot resolve the compile classpath: Gradle did not report source set '{scope}' for {}",
            project.path
        ))
    })?;
    serde_json::from_str(&json).map_err(|e| IdeError::internal(format!("cannot parse Gradle compile classpath: {e}")))
}

/// The main (or test) source set of the Gradle module at `module` as Gradle configures it: its source
/// folders, encoding and compile classpath, `compileOnly` dependencies included.
pub fn gradle_source_set(
    root: &Path,
    model: &BuildModel,
    module: &Path,
    test: bool,
    cache: &Path,
    cancel: &CancellationToken,
) -> IdeResult<SourceSet> {
    let (gradle, project, _) = gradle_for_file(root, model, module)
        .ok_or_else(|| IdeError::not_found("no linked Gradle project found for module"))?;
    let cp = gradle_compile_cp(root, gradle, project, test, cache, cancel)?;
    Ok(SourceSet {
        source_roots: cp.src_dirs.into_iter().map(PathBuf::from).collect(),
        classpath: cp.classpath.into_iter().map(PathBuf::from).collect(),
        compiler: Some(CompilerConfig { encoding: cp.encoding, ..Default::default() }),
        ..Default::default()
    })
}

/// Resolves the compile classpath from Gradle and plans a single-file `javac` step.
pub fn gradle_compile_file_plan(
    root: &Path,
    model: &BuildModel,
    file: &Path,
    encoding: &str,
    cache: &Path,
    cancel: &CancellationToken,
) -> IdeResult<BuildPlan> {
    let name = is_java_file(file)?;
    let (gradle, project, module_dir) = gradle_for_file(root, model, file)
        .ok_or_else(|| IdeError::not_found("no linked Gradle project found for file"))?;
    let rel = rel_str(&module_dir, file);
    let test = is_test_source(&rel);
    let scope = if test { "test" } else { "main" };
    let cp = gradle_compile_cp(root, gradle, project, test, cache, cancel)?;

    let out_dir = cp
        .out_dir
        .filter(|d| !d.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| module_dir.join("build/classes/java").join(scope));
    let mut cp_entries: Vec<String> = Vec::new();
    if out_dir.is_dir() {
        cp_entries.push(out_dir.to_string_lossy().into_owned());
    }
    if test {
        let main_out = module_dir.join("build/classes/java/main");
        if main_out.is_dir() {
            cp_entries.push(main_out.to_string_lossy().into_owned());
        }
    }
    for sibling in &gradle.projects {
        let sibling_dir = subdir(root, &sibling.dir);
        if sibling_dir == module_dir {
            continue;
        }
        let classes = sibling_dir.join("build/classes/java/main");
        if classes.is_dir() {
            cp_entries.push(classes.to_string_lossy().into_owned());
        }
    }
    cp_entries.extend(cp.classpath);
    let classpath = join_classpath(cp_entries);

    let mut sources: Vec<PathBuf> = cp.src_dirs.into_iter().map(PathBuf::from).filter(|p| p.is_dir()).collect();
    if sources.is_empty() {
        let fallback: &[&str] = if test { &["src/test/java", "src/main/java"] } else { &["src/main/java"] };
        sources.extend(fallback.iter().map(|s| module_dir.join(s)).filter(|p| p.is_dir()));
    }
    let javac = find_javac(&gradle.env);
    let release = release_args(cp.release.or(gradle.java_version), java_home_major(&gradle.env));
    let step = build_javac_step(
        &javac,
        &module_dir,
        &out_dir,
        &classpath,
        cp.encoding.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(encoding),
        &sources,
        release,
        java_home_major(&gradle.env).is_some_and(|m| m >= 23),
        &[],
        file,
        gradle.env.clone(),
    )?;
    Ok(BuildPlan { system: BuildSystem::Gradle, title: format!("Compile {name}"), steps: vec![step] })
}

#[cfg(test)]
mod tests;
