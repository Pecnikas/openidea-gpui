//! Gradle's isolated projects mode.

use crate::gradle::script::file_properties;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const ISOLATED_PROJECTS: [&str; 2] = ["org.gradle.isolated-projects", "org.gradle.unsafe.isolated-projects"];

/// Tells the IDE's model-reading init scripts that the build enables Isolated Projects: each project
/// then adds itself instead of being read from the root, and a task reports, which a reused
/// configuration cache still runs.
pub(crate) const ISOLATED_PROJECTS_ARG: &str = "-Popenidea.isolated=true";

/// Arguments turning Isolated Projects off for the IDE build step of the build at `dir`, when the
/// build enables it: Gradle refuses the step without the configuration cache, and its init script
/// reads projects across the build. Other builds keep their command line.
pub(crate) fn no_isolated_projects(dir: &Path, env: &BTreeMap<String, String>) -> Vec<String> {
    if !enables_isolated_projects(dir, env) {
        return Vec::new();
    }
    ISOLATED_PROJECTS.iter().map(|key| format!("-D{key}=false")).collect()
}

/// Whether the build at `dir` enables Isolated Projects, which Gradle refuses to run without the
/// configuration cache. Gradle 9 still reads the Gradle 8 name.
pub(crate) fn enables_isolated_projects(dir: &Path, env: &BTreeMap<String, String>) -> bool {
    // The variable as the Gradle process gets it: the project's and the login shell's environment too.
    let inherited = ide_core::process::host_vars_in(dir)
        .chain(ide_core::process::shell_env_in(dir))
        .find(|(key, _)| key == "GRADLE_USER_HOME")
        .map(|(_, value)| value);
    let home = user_home(dir, env, inherited, dirs::home_dir());
    isolated_projects(dir, home.as_deref())
}

pub(super) fn user_home(
    dir: &Path,
    env: &BTreeMap<String, String>,
    inherited: Option<std::ffi::OsString>,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    let set = env.get("GRADLE_USER_HOME").map(PathBuf::from).or_else(|| inherited.map(PathBuf::from));
    set.map(|path| dir.join(path)).or_else(|| Some(home?.join(".gradle")))
}

/// The user home's `gradle.properties` overrides the build's; when the two names disagree, Gradle
/// keeps Isolated Projects off.
pub(super) fn isolated_projects(dir: &Path, user_home: Option<&Path>) -> bool {
    let user = user_home.map(file_properties).unwrap_or_default();
    let build = file_properties(dir);
    let values: Vec<bool> = ISOLATED_PROJECTS
        .iter()
        .filter_map(|key| user.get(*key).or_else(|| build.get(*key)))
        .map(|value| value.eq_ignore_ascii_case("true"))
        .collect();
    values.contains(&true) && !values.contains(&false)
}

/// Groovy for init scripts that add a task to one project (needs `GradleVersion` imported): `isolated`
/// is whether the build enables Isolated Projects on Gradle 8.8+, where such a script must register
/// it from `gradle.lifecycle` instead of reading the project from the root. `BuildFeatures` (8.5+) is
/// only injected, so a class compiled at run time reads it.
pub(crate) const ISOLATED_PROJECTS_SCRIPT: &str = r#"def isolated = false
// When that fails, the build is treated as one without Isolated Projects.
if (GradleVersion.current() >= GradleVersion.version('8.8')) try {
    def features = new GroovyClassLoader(Gradle.classLoader).parseClass('''
        abstract class OpenideaIsolatedProjects implements org.gradle.api.Plugin<org.gradle.api.invocation.Gradle> {
            @javax.inject.Inject abstract org.gradle.api.configuration.BuildFeatures getFeatures()
            boolean active
            void apply(org.gradle.api.invocation.Gradle gradle) { active = features.isolatedProjects.active.getOrElse(false) }
        }''')
    gradle.pluginManager.apply(features)
    isolated = gradle.plugins.getPlugin(features).active
} catch (Throwable ignored) {}
"#;
