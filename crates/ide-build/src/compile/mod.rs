//! Build › Build Project / Rebuild / Build Module / Build Artifacts: picks the
//! build system of the project (or of the file's module), runs it in the
//! background with cancellation and parses the compiler output into messages
//! for the Build tool window, the Problems view and the editor.

pub(crate) mod fingerprint;
mod launch;
pub(crate) mod linked;
mod output;
mod plans;
mod runner;
pub(crate) mod single;
mod structure;
#[cfg(test)]
mod tests;
mod up_to_date;

pub use crate::build_turn::with_build_slot;
pub use fingerprint::{LaunchFingerprint, builds_outside, launch_fingerprint, menu_fingerprint};
use ide_core::{Range, Severity};
pub use launch::launch_resources::process_launch_resources;
pub use launch::{
    LaunchBuild, build_for_launch, build_for_launches, launch_class_dirs, launch_failure, launch_has_non_java_sources,
    launch_reactor, launch_required_class_dirs, maven_classpath_output_dirs, maven_launch_output_dirs,
};
pub use linked::{launch_may_clean, prepare_linked_launch, uses_linked_artifacts};
use output::parse::Format;
pub use output::{OutputMessages, diagnostics, diagnostics_from};
pub use plans::android::AndroidSources;
pub use plans::dotnet::{dotnet_build_plan, dotnet_ef_plan, dotnet_format_plan, dotnet_publish_plan, t4_plan};
pub use plans::go::go_modules_plan;
pub use plans::maven::has_non_java_sources;
pub(crate) use plans::maven::{
    gradle_build_step, maven_build_step, maven_reactor_dir, maven_steps, reactor_projects_of,
};
pub use plans::modules::record_module_build;
pub use plans::native::{MAKEFILES, MESON_BUILD_DIR, meson_configured};
pub use plans::tsc_watch::{ts_out_dir, tsc_watch, tsc_watch_roots};
pub use plans::{Narrowing, compdb, plan};
pub use runner::run;
pub(crate) use runner::{claim_maven_outputs, run_sharing_outputs};
use serde::{Deserialize, Serialize};
pub use single::{
    SingleFileTarget, compile_file_plan, compile_file_plan_cancellable, find_javac, gradle_compile_file_plan,
    gradle_source_set, has_gradle_file_target, javac_step, maven_system_classpath, module_classpath,
    module_classpath_without_build, module_classpaths, single_file_classpath, single_file_target,
};
use specta::Type;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
pub use structure::{
    StructureBuildContext, StructureJdk, StructureRoots, artifact_file, artifact_output, language_release,
    structure_build, structure_build_war, structure_compile_file_plan, structure_outputs, structure_plan,
    structure_war_plan, structure_web_artifacts,
};
pub use up_to_date::{class_files_stamp, forget_menu_builds, menu_up_to_date, record_menu_build};

/// Diagnostics source of build messages in the Problems view and the editor.
pub const DIAGNOSTICS_SOURCE: &str = "build";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum BuildKind {
    /// Incremental compile of sources and tests.
    Build,
    /// Clean, then build.
    Rebuild,
    /// Package the outputs (`package`, `assemble`, `cargo build --release`, `npm run build`).
    Artifacts,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum BuildSystem {
    Maven,
    Gradle,
    Cargo,
    Go,
    #[serde(rename = "typescript")]
    TypeScript,
    #[serde(rename = "cmake")]
    CMake,
    #[serde(rename = "dotnet")]
    Dotnet,
    Sbt,
    /// A Makefile project (`make`).
    Make,
    /// A Meson project, set up in `build/` (`meson compile`).
    Meson,
    /// A Java project without a build tool, compiled from its Project Structure.
    Javac,
    #[serde(rename = "swiftpm")]
    SwiftPm,
}

/// A command run when a step is cancelled, to end what it started outside this machine's process
/// tree: a `docker run` that dies leaves its container building.
#[derive(Clone, Debug, PartialEq)]
pub struct Cleanup {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

/// One command of a build.
#[derive(Clone, Debug, PartialEq)]
pub struct BuildStep {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    /// The progress line of a step whose console echo is a long launcher (`cmake --build build`
    /// inside a `docker run …`); the command line itself when unset.
    pub progress: Option<String>,
    /// Run when the step is cancelled: the launcher dies, what it started may not.
    pub cleanup: Option<Cleanup>,
    format: Format,
    /// Folders created before the command runs (a compiler's output).
    mkdirs: Vec<PathBuf>,
    /// Work done in the IDE instead of a command, with its console title.
    action: Option<(structure::Action, String)>,
    /// The linked Gradle build ([`crate::GradleModel::dir`]) a Gradle command runs.
    gradle_build: Option<String>,
    /// The Android modules it builds.
    android: Option<AndroidSources>,
}

impl BuildStep {
    fn new(program: impl Into<String>, args: &[&str], cwd: &Path, format: Format) -> Self {
        BuildStep {
            program: program.into(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            cwd: cwd.to_path_buf(),
            env: BTreeMap::new(),
            progress: None,
            cleanup: None,
            format,
            mkdirs: Vec::new(),
            action: None,
            gradle_build: None,
            android: None,
        }
    }

    fn action(action: structure::Action, root: &Path) -> Self {
        let title = action.display(root);
        BuildStep { action: Some((action, title)), ..Self::new("", &[], root, Format::Gradle) }
    }

    /// A CMake configure/build invocation, parsed as compiler output in the Build view.
    pub fn cmake(program: &str, args: Vec<String>, cwd: PathBuf, env: BTreeMap<String, String>) -> Self {
        Self { args, env, ..Self::new(program, &[], &cwd, Format::Gcc) }
    }

    /// What the status bar shows while the step runs.
    pub fn progress_message(&self) -> String {
        self.progress.clone().unwrap_or_else(|| self.display())
    }

    /// The command line as echoed in the console.
    pub fn display(&self) -> String {
        if let Some((_, title)) = &self.action {
            return title.clone();
        }
        let program = Path::new(&self.program).file_name().map_or(self.program.clone(), |n| n.to_string_lossy().into());
        std::iter::once(program)
            .chain(self.args.iter().map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a.clone() }))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BuildPlan {
    pub system: BuildSystem,
    /// Tree root title: `demo` / `Build module 'core'`.
    pub title: String,
    pub steps: Vec<BuildStep>,
}

impl BuildPlan {
    /// Tells the Gradle commands which Android modules their build has: those print more than
    /// compiler messages (resources, manifests, R8).
    pub fn add_android(&mut self, builds: &[crate::ReportedBuild]) {
        for step in &mut self.steps {
            let Some(build) = step.gradle_build.as_ref().and_then(|dir| builds.iter().find(|b| b.dir == *dir)) else {
                continue;
            };
            step.android = AndroidSources::new(&step.cwd, build.projects.iter());
            if step.android.is_some() {
                step.format = Format::AndroidGradle;
            }
        }
    }

    pub fn is_android(&self) -> bool {
        self.steps.iter().any(|s| s.android.is_some())
    }
}

/// A compiler message in IDE coordinates (0-based line, UTF-16 column).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BuildMessage {
    pub severity: Severity,
    pub text: String,
    /// Absolute path; `None` for messages about the build itself.
    pub path: Option<ide_core::IpcPath>,
    pub range: Option<Range>,
    pub code: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum BuildEvent {
    /// The build starts: its tree root.
    Started {
        system: BuildSystem,
        title: String,
    },
    /// A command starts (echoed in the console).
    Step {
        command: String,
        cwd: ide_core::IpcPath,
    },
    /// Console output (one or more lines, each ending in `\n`).
    Output {
        text: String,
        stderr: bool,
    },
    Message {
        message: BuildMessage,
    },
    /// Status bar progress; `fraction` 0..1 or `None` when indeterminate.
    Progress {
        message: String,
        fraction: Option<f32>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BuildResult {
    pub system: BuildSystem,
    pub title: String,
    pub success: bool,
    pub errors: u32,
    pub warnings: u32,
    pub duration_ms: f64,
    pub messages: Vec<BuildMessage>,
}
