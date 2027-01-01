//! Maven projects for the Maven tool window, read straight from `pom.xml`:
//! coordinates, `<modules>` (aggregators), profiles, plugins (declared plus
//! the default lifecycle bindings of the packaging) and direct dependencies.
//!
//! `${properties}` are resolved through the parent chain, which is followed
//! into the local repository (`~/.m2/repository`) when the parent is not in the
//! project, together with imported BOMs. Nothing here runs Maven: [`crate::sync`]
//! later replaces plugins and dependencies with the effective build.

pub mod pom_edit;
pub mod surefire;

pub mod completion;
pub(crate) mod effective;
pub(crate) mod goals;
pub(crate) mod linked;
pub(crate) mod model;
mod pom;
pub(crate) mod reactor;
mod schema;
pub(crate) mod settings;
pub mod sources;
#[cfg(test)]
mod tests;
pub(crate) mod version;
pub mod wrapper;

pub use effective::{
    build_files, effective_pom_project, parse_dependency_tree, parse_effective_pom, parse_effective_pom_in,
};
pub use goals::{goal_prefix, plugin_goal};
pub(crate) use goals::{newest_local_plugin, pinned_plugin};
pub(crate) use ide_core::maven_config::interpolate;
pub use linked::{
    UnlinkedProjects, external_pom_dirs, internal_build_dirs, internal_pom_dirs, linked_poms_below_projects,
    normalize_linked_poms, pom_name_ok,
};
pub use model::activation::ProfileActivation;
pub use model::{
    MavenDependency, MavenPlugin, MavenProfile, NonJavaCompilers, Omission, artifact_file, load, load_linked,
    load_linked_skipping, load_with_activation, load_with_linked, load_with_linked_jdk,
};
pub(crate) use model::{launch_inputs, load_from_poms, model_inputs};
#[cfg(test)]
pub(crate) use model::{load_with_repo, plugin};
pub use pom::PomNavigationOptions;
pub use pom::completion_context::{
    ManagedCompletionDep, PomCompletionContext, completion_context, completion_context_stamp,
};
pub use pom::duplicates::{PomDuplicateDependency, duplicate_dependencies, duplicate_dependencies_with};
pub use pom::goto::{
    ModulePom, PomGoto, PomGotoKind, PomManagedDeclaration, goto_declaration, goto_declaration_in,
    goto_declaration_with, managed_declarations, managed_declarations_with, parent_pom_files, property_declaration,
};
pub use pom::problems::{PomModelProblem, PomModelProblemKind, pom_model_problems, pom_model_problems_with};
pub use pom::undefined::{PomUndefinedProperty, undefined_properties, undefined_properties_with};
pub use pom::usages::{PomDependencyVersion, pom_dependency_versions, property_name_at, property_usages_in};
pub use reactor::{
    has_projects, has_projects_skipping, is_maven_project, reactor_dirs, reactor_external_dirs, reactor_member_dirs,
};
pub(crate) use reactor::{module_selector, project_poms, reactor_for_dir, reactor_for_pom, reactor_projects};
use serde::{Deserialize, Serialize};
pub use settings::{
    default_local_repo, local_repository_for, local_repository_of, settings_active_profiles, settings_profiles,
    user_settings_file,
};
use specta::Type;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
pub use version::{MavenVersion, is_mvnd_command, maven_version};

/// Lets the IDE's own Maven runs (Reload, Build) use what the local repository already
/// has. Maven 3.9 re-resolves an artifact whose recorded origin repository (`_remote.repositories`)
/// isn't declared in the build, such as a vendor jar downloaded through another project or
/// installed by hand, and fails when no declared repository has it. Tracking under another
/// file name makes such artifacts count as locally installed. Maven goals the user runs keep
/// plain Maven's behaviour.
pub const LOCAL_REPO_TRACKING_ARG: &str = "-Daether.enhancedLocalRepository.trackingFilename=openidea.repositories";

/// Phases shown under "Lifecycle" (IDEA's default list).
pub const LIFECYCLE: &[&str] =
    &["clean", "validate", "compile", "test", "package", "verify", "install", "site", "deploy"];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MavenModel {
    /// Members to reload after an external change. `None` for an unscoped reload.
    #[specta(optional)]
    pub stale_roots: Option<Vec<String>>,
    /// Those of `stale_roots` whose hashed build files changed since their sync: a follow-up
    /// reload runs only these.
    #[specta(optional)]
    pub changed_roots: Option<Vec<String>>,
    /// The sync hash only covers retained projects. Another POM can change their effective model.
    #[serde(skip)]
    #[specta(skip)]
    pub untracked_inputs: bool,
    /// Pre-order: every aggregator comes before its modules.
    pub projects: Vec<MavenProject>,
    /// Profiles declared by any project, first declaration wins.
    pub profiles: Vec<MavenProfile>,
    /// When the effective build was last read (Unix ms); `None` = only the static POM parse.
    pub synced_at: Option<f64>,
    /// Build files changed since that sync.
    pub stale: bool,
    pub sync_error: Option<String>,
    /// Dependencies whose POM the last sync didn't find. The sync worked: only their own
    /// dependencies are unknown.
    #[serde(default)]
    #[specta(optional)]
    pub missing_poms: Vec<MissingPom>,
    /// By project POM, the parent POMs Maven reads through `relativePath` above it, each with
    /// the project POM it is, if it is one.
    #[serde(skip)]
    #[specta(skip)]
    pub(crate) parent_poms: HashMap<String, Vec<(PathBuf, Option<String>)>>,
    /// Those parents of the projects that are not themselves a project. Recompute with
    /// [`MavenModel::refresh_parent_files`] after removing projects.
    #[serde(skip)]
    #[specta(skip)]
    pub(crate) parent_files: Vec<PathBuf>,
    /// The `.mvn` option files Maven reads for the projects (`maven.config`, `jvm.config`,
    /// `extensions.xml`) that exist: creating, editing or deleting one makes the sync stale.
    /// Hashed apart from [`build_files`] so caches from before keep their hash.
    #[serde(skip)]
    #[specta(skip)]
    pub(crate) option_files: Vec<PathBuf>,
    /// The `<activation><jdk>` values of the projects' own POMs that the JDK matches.
    #[serde(skip)]
    #[specta(skip)]
    pub(crate) jdk_activations: std::collections::BTreeSet<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MavenProject {
    /// Owning project folder when displayed in a workspace.
    #[specta(optional)]
    pub project_root: Option<String>,
    /// Project-relative, `/`-separated (`pom.xml`, `core/pom.xml`).
    pub pom: String,
    /// Project-relative directory; `""` = the project root.
    pub dir: String,
    pub group_id: String,
    pub artifact_id: String,
    pub version: String,
    pub packaging: String,
    /// `<name>` (resolved), else the artifactId.
    pub display_name: String,
    /// `groupId:artifactId:version` of the parent POM.
    pub parent: Option<String>,
    /// `pom` paths of this aggregator's modules.
    pub modules: Vec<String>,
    /// Listed as a module of another project here.
    pub aggregated: bool,
    pub plugins: Vec<MavenPlugin>,
    pub dependencies: Vec<MavenDependency>,
    /// Local classpath entries from the POM. The synced dependency tree has coordinates only.
    #[serde(skip)]
    pub system_paths: Vec<PathBuf>,
    /// A system-scope dependency may be missing from `system_paths`: its path needs a property
    /// only Maven knows (`${java.home}`), or its profile may be on for the JDK of a run.
    #[serde(skip)]
    pub maven_system_paths: bool,
    /// Non-Java compiler configuration inferred from this POM and its parent chain.
    /// `None` on manually constructed `MavenProject::default()` values (treated as unknown).
    #[serde(skip)]
    #[specta(skip)]
    pub non_java_compilers: Option<NonJavaCompilers>,
    /// Profile ids declared in this POM.
    pub profiles: Vec<String>,
    /// Java feature version the project compiles for (`maven.compiler.release`, `java.version`…).
    pub java_version: Option<u32>,
    /// `project.build.sourceEncoding` as the POM spells it (a Java charset name such as `ISO-8859-15`).
    pub source_encoding: Option<String>,
    /// Maven launcher: the nearest `mvnw` (absolute), else `mvn`. Inside the opened
    /// project the search stops at its root; outside it, the search stops before
    /// that root so a linked project keeps its own wrapper.
    pub command: String,
    /// Options before the goals (`-s`, `-Dmaven.repo.local=`); filled in by the shell from settings.
    pub options: Vec<String>,
    /// Environment for runs (`JAVA_HOME` of the matching JDK); filled in by the shell.
    pub env: BTreeMap<String, String>,
}

impl MavenProject {
    pub fn key(&self) -> String {
        format!("{}:{}", self.group_id, self.artifact_id)
    }

    /// `-f <file>` for a POM that Maven would not find by itself.
    pub fn pom_args(&self) -> Option<[&str; 2]> {
        let file = self.pom.rsplit('/').next()?;
        (!file.is_empty() && !file.eq_ignore_ascii_case("pom.xml")).then_some(["-f", file])
    }

    pub(crate) fn reactor_cache_key(&self) -> String {
        match self.pom_args() {
            Some(_) => format!("_alternate-pom-{}", blake3::hash(self.pom.as_bytes())),
            None => self.dir.clone(),
        }
    }
}

impl MavenModel {
    /// Lists the parents of the kept projects that are not a kept project themselves, once each.
    pub(crate) fn refresh_parent_files(&mut self) {
        let kept: HashSet<&str> = self.projects.iter().map(|p| p.pom.as_str()).collect();
        let mut files = BTreeSet::new();
        for project in &self.projects {
            for (path, owner) in self.parent_poms.get(&project.pom).into_iter().flatten() {
                if owner.as_deref().is_none_or(|o| !kept.contains(o)) {
                    files.insert(path.clone());
                }
            }
        }
        self.parent_files = files.into_iter().collect();
    }
}

/// A dependency of a Maven project whose POM Maven found nowhere. Maven only warns about it and
/// goes on without the dependency's own dependencies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MissingPom {
    /// `groupId:artifactId:version`.
    pub dependency: String,
    /// Names of the projects that use it.
    pub modules: Vec<String>,
}
