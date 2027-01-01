//! The IDE's own Java build of Maven and Gradle modules (#4078): javac compiles the modules a
//! launch or build needs, in a resident process, with the configuration the build tool itself
//! gives the compiler.
//!
//! - **Model.** A prepare run generates sources, processes resources and records each
//!   project's source roots, classpaths, compiler configuration and annotation processor path:
//!   Maven's `process-resources` and `testResources` with the `toolkits/java/java-build` extension, or
//!   Gradle's `openideaBuildModel` task from `gradle-build.init.gradle`. It runs only when what
//!   the model is built from changes ([`model::prepare_fingerprint`],
//!   [`model::gradle_prepare_fingerprint`]): build scripts, settings, the launcher, generator
//!   inputs, or a missing generated root.
//! - **Outputs.** Maven projects compile into Maven's own output folders, so the tools that read
//!   them see the IDE's builds; the few whose folders the IDE can't share, and Gradle projects,
//!   compile into the IDE's cache. Projects of the build resolve to those folders, never to jars.
//!   A terminal build may clean or rewrite Maven's folders: each build compares the files with
//!   what it left there, compiles what isn't the same any more and removes the classes of sources
//!   that are gone.
//! - **Compile.** Projects compile in dependency order with javac (`jbuild::javac`), class by
//!   class ([`incremental`]): the changed sources, then those an API change reaches.
//! - **Fallback.** Projects the build compiles with more than javac (Kotlin, Groovy, AspectJ,
//!   enhancers, another compiler id), multi-release jars and Java modules are left to the build
//!   tool's own build.

pub mod application_update;
mod build;
pub mod bytecode;
pub(crate) mod classfile;
mod incremental;
pub(crate) mod javac;
mod model;
mod old_jdk;
mod options;
mod outputs;
mod reactors;
mod service;
mod sources;
#[cfg(test)]
mod tests;

use crate::compile::{BuildMessage, BuildSystem, maven_reactor_dir};
use crate::{BuildModel, maven};
pub use classfile::{ClassFile, ConstantValue, class_file_name, constant_fields};
pub(crate) use javac::with_ide_options;
pub use javac::{JavacPool, Reply, ServerKey};
pub use model::{CompilerConfig, ProjectModel, ReactorModel, ResourceRoot, SourceSet};
pub(crate) use outputs::keeps_users_files;
use parking_lot::Mutex;
pub use sources::java_sources;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// The `-pl` value selecting `projects` in their Maven reactor, by `groupId:artifactId`. Their
/// directories are the absolute `basedir`s Maven reported, which need not share a spelling with the
/// opened folder (drive letter case, separators, links), so a path selector could miss the reactor.
fn maven_project_selection<'a>(projects: impl Iterator<Item = &'a ProjectModel>) -> String {
    let mut selection: Vec<String> = projects.map(|p| format!("{}:{}", p.group_id, p.artifact_id)).collect();
    selection.sort();
    selection.dedup();
    selection.join(",")
}

/// The resident part of the build: javac servers and workspace and reactor build locks.
#[derive(Default)]
pub struct JavaBuildService {
    pub servers: JavacPool,
    locks: Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>,
    /// The homes of the installed JDKs, for projects whose own JDK is too old to run the compiler.
    installed_jdks: Option<fn() -> Vec<PathBuf>>,
}

/// Inputs for compiling one source set incrementally with the resident `javac` server.
pub struct IncrementalSet<'a> {
    pub module_name: String,
    pub set_name: &'static str,
    pub cwd: PathBuf,
    pub sources: Vec<PathBuf>,
    pub output: PathBuf,
    /// Maven's build folder (`target`), when builds outside the IDE write `output` too.
    pub maven_build_dir: Option<PathBuf>,
    /// Delete nothing outside `output` and `generated_dir`: a set that compiled into Maven's folder
    /// before leaves its classes to whoever writes there now.
    pub only_inside: bool,
    /// The `.class` files in `output` that are copies of resources.
    pub resource_classes: BTreeSet<PathBuf>,
    pub options: Vec<String>,
    pub libraries: Vec<PathBuf>,
    /// Upstream `(output_dir, state_file)` pairs this set compiles against.
    pub upstream_states: Vec<(PathBuf, PathBuf)>,
    pub processor_path: Vec<PathBuf>,
    /// The compile states of the processor path's reactor outputs, which have no stamp of
    /// their own: a processor compiled again compiles this set from scratch.
    pub processor_states: Vec<PathBuf>,
    pub java_home: PathBuf,
    pub jvm_args: Vec<String>,
    pub encoding: Option<&'a str>,
    pub state_file: PathBuf,
    pub generated_dir: PathBuf,
    pub force: &'a BTreeSet<PathBuf>,
    pub jar: &'a Path,
    pub clean: bool,
}

impl IncrementalSet<'_> {
    /// Deletes a file an earlier compilation wrote.
    fn remove(&self, path: &Path) {
        if !self.only_inside || path.starts_with(&self.output) || path.starts_with(&self.generated_dir) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Result of compiling one source set incrementally.
#[derive(Debug, Default)]
pub struct IncrementalOutcome {
    pub failed: bool,
    pub compiled_files: usize,
    pub outputs_changed: bool,
    /// The class files javac wrote in this build: what a hot swap reloads.
    pub written_classes: Vec<PathBuf>,
}

/// Resolves a fallback Java charset name for a source root or module folder when the build file
/// declares no encoding (`None`: javac's default, UTF-8).
pub type FallbackEncoding<'a> = &'a (dyn Fn(&Path) -> Option<String> + Sync);

/// One build of the IDE's Java build service.
pub struct JavaBuild<'a> {
    pub root: &'a Path,
    pub model: &'a BuildModel,
    pub cache: &'a Path,
    /// `toolkits/java/java-build`'s jar: the javac server and the Maven extension.
    pub jar: &'a Path,
    /// Changes when the jar does, so models recorded by an older extension are prepared again.
    pub jar_version: &'a str,
    pub local_repo: Option<PathBuf>,
    /// Explicit Maven goals the project's settings allow the IDE to skip in compile phases.
    pub ignored_maven_compile_goals: &'a [String],
    pub javac_heap_mb: Option<u32>,
    pub javac_vm_options: &'a [String],
    pub service: &'a JavaBuildService,
    /// The JDK home that compiles for a release, when Maven's environment names none.
    pub jdk: &'a (dyn Fn(Option<u32>) -> Option<PathBuf> + Sync),
    /// Fallback source encoding when the build file declares none.
    pub fallback_encoding: Option<FallbackEncoding<'a>>,
}

/// A build the service compiles: a Maven reactor (its top project) or a Gradle build.
#[derive(Clone, Copy)]
enum Reactor<'a> {
    Maven(&'a maven::MavenProject),
    Gradle(&'a crate::GradleModel),
}

impl Reactor<'_> {
    /// Project-relative folder of the reactor.
    fn rel_dir(&self) -> &str {
        match self {
            Reactor::Maven(top) => &top.dir,
            Reactor::Gradle(g) => &g.dir,
        }
    }

    /// Where its state and outputs live under the cache (`java-build/<key>`).
    fn key(&self) -> String {
        match self {
            Reactor::Maven(top) => top.reactor_cache_key(),
            Reactor::Gradle(g) if g.dir.is_empty() => "_gradle".into(),
            Reactor::Gradle(g) => format!("{}/_gradle", g.dir),
        }
    }

    fn env(&self) -> &BTreeMap<String, String> {
        match self {
            Reactor::Maven(top) => &top.env,
            Reactor::Gradle(g) => &g.env,
        }
    }

    fn system(&self) -> BuildSystem {
        match self {
            Reactor::Maven(_) => BuildSystem::Maven,
            Reactor::Gradle(_) => BuildSystem::Gradle,
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Reactor::Maven(_) => "Maven",
            Reactor::Gradle(_) => "Gradle",
        }
    }
}

/// One source set to compile, and where its reactor's build keeps its state.
#[derive(Clone, Copy)]
struct SetBuild<'a> {
    top: Reactor<'a>,
    dir: &'a Path,
    project: &'a ProjectModel,
    test: bool,
    /// Output folders of the projects built here, with their compile state.
    outputs: &'a HashMap<PathBuf, PathBuf>,
    /// Sources to compile even unchanged (Recompile).
    force: &'a BTreeSet<PathBuf>,
}

/// What a launch runs after its build.
#[derive(Debug, Default)]
pub struct LaunchOutputs {
    /// The class folders of the launch's projects, then its runtime classpath.
    pub class_paths: Vec<PathBuf>,
    /// Why the build failed; the class folders keep the last successful classes.
    pub failure: Option<String>,
    pub messages: Vec<BuildMessage>,
    /// The class files javac wrote in this build, dependencies included: a hot swap reloads
    /// exactly these instead of scanning the output folders for changes.
    pub written_classes: Vec<PathBuf>,
}

#[derive(Debug)]
pub enum Built {
    Done(LaunchOutputs),
    /// The service doesn't build this module (and why); the caller builds it with Maven.
    Unsupported(String),
}

/// `(length, mtime in ns)` of a file.
type FileStamp = (u64, u128);

/// The stamps and content fingerprints of a set's library or processor files.
type ContentStamps = (Vec<(PathBuf, Option<FileStamp>)>, BTreeMap<PathBuf, u64>);

/// The previous stamp list and content fingerprints recorded for a set.
type PreviousContentStamps<'a> = (&'a [(PathBuf, Option<FileStamp>)], &'a BTreeMap<PathBuf, u64>);

/// Memoized content fingerprint key: `(path, size, mtime in ns)`.
type FingerprintKey = (PathBuf, u64, u128);

/// Process-wide memo of content fingerprints, keyed by [`FingerprintKey`].
type FingerprintMemo = Mutex<HashMap<FingerprintKey, u64>>;

/// `(length, mtime in ns)` of a file; `None` for a folder or a missing file.
fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    Some((meta.len(), mtime))
}

fn now_generation() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64)
}

/// What a build compiles.
#[derive(Clone, Copy, Debug)]
pub enum Target<'p> {
    /// What the launch of the module at this folder runs: its main (or test) classes and the
    /// reactor projects they depend on.
    Launch { module: &'p Path, test: bool, include_provided: bool },
    /// Build Module: the main and test classes of the module holding this file or folder, and
    /// the reactor projects they depend on.
    Module(&'p Path),
    /// Build Project: every module of every linked reactor.
    Project,
    /// Recompile: this source, even unchanged, and what its changes reach.
    File(&'p Path),
}

fn module_reactor<'a>(root: &Path, model: &'a BuildModel, module: &Path) -> Option<Reactor<'a>> {
    let rel = module.strip_prefix(root).unwrap_or(module).to_string_lossy().replace('\\', "/");
    if let Some(m) = &model.maven
        && let Some(top) = maven_reactor_dir(m, &rel)
    {
        return Some(Reactor::Maven(top));
    }
    model.gradle_for_module(root, module).map(Reactor::Gradle)
}

/// The module's production output in the IDE build, separate from dependency and test outputs.
pub fn recorded_main_output(root: &Path, cache: &Path, model: &BuildModel, module: &Path) -> Option<PathBuf> {
    let top = module_reactor(root, model, module)?;
    let dir = model::reactor_dir(cache, &top.key());
    let reactor = model::read_model(&dir.join("model.json")).ok()?;
    let project = reactor.projects.into_iter().find(|p| p.dir == module)?;
    Some(project.main.output)
}

/// The linked projects offered to the prepare run of the reactor in `dir`, for the Maven extension.
fn workspace_file(dir: &Path) -> PathBuf {
    dir.join("workspace.tsv")
}
