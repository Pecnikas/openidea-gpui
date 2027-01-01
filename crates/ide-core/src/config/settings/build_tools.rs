//! Settings › Build, Execution, Deployment: CMake, toolchains, Kotlin, Gradle, sbt and Maven.

use super::*;

/// Absent profiles retain automatic discovery for existing projects.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct CMakeSettings {
    /// Serialized as `null` when absent, so `cmake.profiles` stays a known settings key.
    #[specta(optional)]
    pub profiles: Option<Vec<CMakeProfile>>,
    /// `true` ignores `CMakePresets.json` / `CMakeUserPresets.json`; otherwise every visible
    /// configure preset whose condition holds is listed after the explicit profiles.
    pub ignore_presets: bool,
    /// Configure presets (by name) enabled as profiles. As in CLion, a preset is listed but
    /// disabled until enabled here.
    pub enabled_presets: Vec<String>,
    /// The profile (by name) that build, run and debug use, as CLion's toolbar switcher;
    /// empty or unknown = the first enabled one.
    pub active_profile: String,
}

/// The presets a profile made from `CMakePresets.json` runs with.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct CMakePresetRef {
    pub configure: String,
    /// The first build preset of `configure`, used by `cmake --build --preset`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub build: Option<String>,
    /// The first test preset of `configure`, used by `ctest --preset`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub test: Option<String>,
    /// Cache variables the resolved preset sets itself, read when presets are loaded (never
    /// saved): a toolchain does not override them.
    #[serde(skip)]
    #[specta(skip)]
    pub cache_variables: Vec<String>,
    /// The preset names a toolchain file, which picks the compilers.
    #[serde(skip)]
    #[specta(skip)]
    pub toolchain_file: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct CMakeProfile {
    pub name: String,
    pub build_type: String,
    pub generator: String,
    pub cmake_args: Vec<String>,
    /// Empty uses cmake-build-<lowercase build type>.
    pub build_dir: String,
    pub build_args: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// `false` keeps the profile listed but unused (CLion's "Enable profile").
    pub enabled: bool,
    /// Toolchain name (Settings › Toolchains); empty = the default (first) toolchain.
    pub toolchain: String,
    /// Set only on the profiles made from presets: configure with `cmake --preset`, and the
    /// generator and cache variables come from the preset.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub preset: Option<CMakePresetRef>,
    /// Resolved from the toolchain when profiles are put to use (never saved): the `cmake`
    /// to run (`ctest` next to it) and the debugger to prefer.
    #[serde(skip)]
    #[specta(skip)]
    pub cmake_program: Option<std::path::PathBuf>,
    #[serde(skip)]
    #[specta(skip)]
    pub debugger: Option<std::path::PathBuf>,
    /// Set from the toolchain when profiles are put to use (never saved): a Docker toolchain
    /// runs the profile's commands in a container, where this machine's paths mean nothing.
    #[serde(skip)]
    #[specta(skip)]
    pub container: bool,
}

impl Default for CMakeProfile {
    fn default() -> Self {
        Self {
            name: "Debug".into(),
            build_type: "Debug".into(),
            generator: String::new(),
            cmake_args: Vec::new(),
            build_dir: String::new(),
            build_args: Vec::new(),
            env: BTreeMap::new(),
            enabled: true,
            toolchain: String::new(),
            preset: None,
            cmake_program: None,
            debugger: None,
            container: false,
        }
    }
}

/// Splits a profile's build options into the cache variables (`-DNAME=VALUE`) a configure
/// takes and the options `cmake --build` takes (`-j 8`, `--clean-first`, `--target x`).
///
/// `cmake --build` rejects `-D` (it prints its option help and fails), while CLion's Build
/// options accept cache variables for the configure step in the same field, so a profile
/// written for CLion keeps working. Options after `--` belong to the native build tool and
/// are always kept.
pub fn split_build_args(args: &[String]) -> (Vec<String>, Vec<String>) {
    let at = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let (own, native) = args.split_at(at);
    let mut defines = Vec::new();
    let mut build = Vec::new();
    for arg in own {
        if arg.starts_with("-D") && arg.len() > 2 {
            defines.push(arg.clone());
        } else {
            build.push(arg.clone());
        }
    }
    build.extend_from_slice(native);
    (defines, build)
}

/// Whether a configured build directory already holds the values `defines` (`-DNAME=VALUE`, as
/// `split_build_args` returns them) ask for. A configure that is skipped keeps the values it
/// wrote, so the caller runs one when this is false.
pub fn cache_holds(cache: &str, defines: &[String]) -> bool {
    defines.iter().all(|define| {
        let Some(entry) = define.strip_prefix("-D").filter(|d| !d.is_empty()) else { return true };
        let (name, want) = entry.split_once('=').unwrap_or((entry, ""));
        let name = name.split_once(':').map_or(name, |(name, _)| name);
        cache.lines().any(|line| {
            let Some((key, value)) = line.trim_end_matches('\r').split_once('=') else { return false };
            let key = key.split_once(':').map_or(key, |(name, _)| name);
            // CMake quotes a value holding a `;`, which the `-D` on the command line does not.
            let value = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value);
            key == name && value == want
        })
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ToolchainKind {
    /// Tools from the chosen paths, else from `PATH`.
    #[default]
    System,
    /// A MinGW / MSYS2 directory: its `bin` goes first on `PATH`, with gcc, g++,
    /// mingw32-make and gdb from there.
    #[serde(rename = "mingw")]
    MinGw,
    /// A container of a Docker image: its CMake configures and builds the project folder,
    /// mounted at the path it has here, so the recorded build directory and
    /// `compile_commands.json` are the ones this machine reads.
    #[serde(rename = "docker")]
    Docker,
}

/// Build, Execution, Deployment › Toolchains (IDE-wide, as in CLion). Empty fields are
/// detected: from the MinGW directory, else from `PATH`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct Toolchain {
    pub name: String,
    pub kind: ToolchainKind,
    /// The MinGW directory (the one holding `bin`).
    pub path: String,
    pub cmake: String,
    /// `CMAKE_MAKE_PROGRAM`: make, mingw32-make or ninja.
    pub build_tool: String,
    pub c_compiler: String,
    pub cxx_compiler: String,
    pub debugger: String,
    /// The image a Docker toolchain's CMake, compilers and make are in (`ubuntu:24.04`).
    pub image: String,
    /// A Docker connection (Services tool window) by id; empty = the CLI's daemon.
    pub docker_connection: String,
    /// Extra `docker run` options (`--network host`, `-e CCACHE_DIR=/ccache`).
    pub run_options: String,
    /// Run as the image's user rather than the project folder's owner (Linux only).
    pub image_user: bool,
}

/// Build › Compiler › Kotlin Compiler. Gradle builds get it through an init script that sets the
/// `compilerOptions` of every Kotlin compile task; empty values keep the build script's own.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct KotlinSettings {
    /// `-language-version` (`2.0`); empty = the build's.
    pub language_version: String,
    /// `-api-version` (`2.0`); empty = the build's.
    pub api_version: String,
    /// `-jvm-target` (`1.8`, `17`); empty = the build's.
    pub jvm_target: String,
    /// `-Werror`.
    pub warnings_as_errors: bool,
}

impl KotlinSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Languages & Frameworks › Detekt: static analysis of Kotlin files. Empty paths use the tool's and the
/// project's usual places.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct DetektSettings {
    /// Check a Kotlin file when it is saved.
    pub check_on_save: bool,
    /// The `detekt` command; empty = `detekt` on the `PATH`.
    pub executable: String,
    /// The configuration file; empty = `detekt.yml` and its usual places in the project.
    pub config: String,
    /// The baseline file; empty = `detekt-baseline.xml` and its usual places in the project.
    pub baseline: String,
    /// Jars with more rules (`--plugins`), absolute or relative to the project.
    pub rule_jars: Vec<String>,
}

/// Build Tools › Gradle.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct GradleSettings {
    /// Linked build directories; absent preserves automatic discovery, empty unlinks all builds.
    pub linked_projects: Option<Vec<String>>,
    /// Empty = Project JDK; otherwise a JDK home.
    pub jvm: String,
    pub distribution: GradleDistribution,
    /// Used only for the local distribution.
    pub home: String,
    /// Empty = Gradle's default user home.
    pub user_home: String,
    /// IDEA's "Build and run using": who builds and launches an Application main.
    pub run_using: GradleRunUsing,
    /// Offline work (`--offline`) for every Gradle run of the project, on top of the Gradle tool
    /// window's own toggle.
    pub offline: bool,
    /// Build decoupled projects in parallel (`--parallel`).
    pub parallel: bool,
}

/// IDEA's "Build and run using" for Gradle builds; IDEA defaults to Gradle.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum GradleRunUsing {
    /// A `JavaExec` task on the source set's runtime classpath (`gradleRun.gradle`).
    #[default]
    Gradle,
    /// The Java language server's classpath, launched by OpenIDEA.
    Ide,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum GradleDistribution {
    #[default]
    Wrapper,
    Local,
}

/// Build Tools › sbt.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct SbtSettings {
    /// Linked build directories; absent preserves automatic discovery, empty unlinks all builds.
    /// Inside the opened project a folder is project-relative with forward slashes; outside it,
    /// the canonical absolute path.
    pub linked_projects: Option<Vec<String>>,
    /// sbt home (or its `sbt` executable); empty = the build's `sbt` script, else `sbt` on `PATH`.
    pub home: String,
}

/// Build Tools › Maven.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct MavenSettings {
    /// JDK home used to run Maven; empty = Project JDK, else the POM's Java version.
    pub runner_jre: String,
    /// JVM options for Maven itself (`MAVEN_OPTS`, or `MVND_OPTS` under the Maven Daemon):
    /// heap limits (`-Xmx2g`), `-D…` properties; empty = the environment's own options.
    pub vm_options: String,
    /// Project-relative root POMs removed from the Maven project model.
    pub unlinked_projects: Vec<String>,
    /// POMs added as independent top-level projects. Inside the opened project the path is
    /// project-relative (`tools/pom.xml`); outside it, the canonical absolute path. Linking
    /// does not edit either POM.
    pub linked_projects: Vec<String>,
    /// Maven home (or its `mvn` executable); empty = the project's `mvnw`, else `mvn` on `PATH`.
    pub home: String,
    /// User `settings.xml` (`-s`); empty = `~/.m2/settings.xml`.
    pub user_settings: String,
    /// Toolchains file (`-t`); empty = `~/.m2/toolchains.xml`.
    pub toolchains: String,
    /// Local repository (`-Dmaven.repo.local`); empty = from `settings.xml`.
    pub local_repository: String,
    /// Run Maven through the Maven Daemon (`mvnd`) for faster builds. mvnd embeds
    /// its own Maven, so `home` and the project's `mvnw` are bypassed when it is on.
    pub daemon: bool,
    /// Maven Daemon home (or its `mvnd` executable); empty = `$MVND_HOME`, else
    /// `mvnd` on `PATH` / common install dirs. Only used when `daemon` is on.
    pub mvnd_home: String,
    /// Thread count of Maven builds (`-T`): a number of threads (`4`) or a core
    /// multiplier (`2C`, `2.5C`); empty = Maven's default (one thread per module).
    pub threads: String,
    /// Active Maven profiles (`-P`), comma-separated; empty leaves profiles to the POM/settings.
    pub active_profiles: String,
    /// Delegate IDE build/run actions to Maven: launches build with Maven (`javac`) instead of jdtls (ECJ).
    pub delegate_build: bool,
    /// Maven goals (`groupId:artifactId:goal`) the IDE may skip in compile phases. Empty by default.
    pub ignored_compile_goals: Vec<String>,
    /// Download `-sources.jar` of dependencies when the Java language server imports the
    /// project (jdtls `java.maven.downloadSources`). Off: sources are fetched on demand
    /// from a library class's Download Sources banner.
    pub download_sources: bool,
    /// Always update snapshots (`-U`): Maven checks remote repositories for newer SNAPSHOT
    /// dependencies on every sync, build and run, and jdtls on import (`java.maven.updateSnapshots`).
    pub update_snapshots: bool,
    /// Who runs the JUnit 5 tests of the gutter's Run / Debug.
    pub run_tests_using: MavenRunTestsUsing,
}

impl MavenSettings {
    /// Settings profiles followed by the Maven tool window's choices.
    pub fn profiles(&self, choices: &[String]) -> Vec<String> {
        let mut profiles = Vec::new();
        for profile in self.active_profiles.split(',').chain(choices.iter().map(String::as_str)).map(str::trim) {
            // Maven's explicit activation marker is not part of the profile ID in settings.xml.
            let profile = profile.strip_prefix('+').unwrap_or(profile);
            if !profile.is_empty() && !profiles.iter().any(|p| p == profile) {
                profiles.push(profile.to_owned());
            }
        }
        let excluded: Vec<String> =
            profiles.iter().filter_map(|p| p.strip_prefix(['!', '-']).map(str::to_owned)).collect();
        profiles.retain(|p| !excluded.contains(p));
        profiles
    }

    /// The `-T` value when it is one Maven accepts: a thread count (`4`) or a
    /// core multiplier with an optional decimal fraction (`1C`, `2.5C`).
    /// Anything else is dropped: a bad `-T` would make every Maven run fail.
    pub fn thread_count(&self) -> Option<&str> {
        let value = self.threads.trim();
        let number = value.strip_suffix('C').unwrap_or(value);
        let mut decimal = number.split('.');
        let well_formed = number.parse::<f64>().is_ok_and(|n| n > 0.0)
            && decimal.clone().count() <= 2
            && decimal.all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()));
        well_formed.then_some(value)
    }
}

/// Build Tools › Maven › Run tests using. IDEA runs a Maven project's tests itself unless its build
/// and run actions are delegated to Maven.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum MavenRunTestsUsing {
    /// OpenIDEA's JUnit Platform runner on the language server's test classpath (`toolkits/java/junit-runner`).
    #[default]
    Ide,
    /// Surefire (`mvn test -Dtest=…`).
    Maven,
}

#[cfg(test)]
mod gradle_settings_tests {
    use super::*;

    #[test]
    fn absent_and_explicitly_empty_gradle_links_remain_distinct() {
        let automatic: GradleSettings = serde_json::from_str("{}").unwrap();
        let unlinked: GradleSettings = serde_json::from_str(r#"{"linkedProjects":[]}"#).unwrap();
        assert_eq!(automatic.linked_projects, None);
        assert_eq!(unlinked.linked_projects, Some(vec![]));
        let restored: GradleSettings = serde_json::from_str(&serde_json::to_string(&unlinked).unwrap()).unwrap();
        assert_eq!(restored.linked_projects, Some(vec![]));
    }

    #[test]
    fn defaults_and_round_trip() {
        let old: JavaSettings = serde_json::from_str(r#"{"jdk":"/jdk"}"#).unwrap();
        assert_eq!(old.gradle, GradleSettings::default());
        for distribution in [GradleDistribution::Wrapper, GradleDistribution::Local] {
            let mut settings = Settings::default();
            settings.languages.java.gradle = GradleSettings {
                jvm: "/jdk21".into(),
                distribution,
                home: "/gradle".into(),
                user_home: "/cache/gradle".into(),
                run_using: GradleRunUsing::Ide,
                linked_projects: Some(vec!["backend".into(), "../shared".into()]),
                offline: true,
                parallel: true,
            };
            let restored: Settings = serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
            assert_eq!(restored.languages.java.gradle, settings.languages.java.gradle);
        }
    }

    #[test]
    fn kotlin_compiler_settings_default_to_the_build_and_round_trip() {
        // Settings written before the Kotlin Compiler page have no `languages.kotlin`.
        let old: Settings = serde_json::from_str(r#"{"languages":{"java":{"jdk":"/jdk"}}}"#).unwrap();
        assert!(old.languages.kotlin.is_default());
        assert!(!old.languages.java.gradle.offline && !old.languages.java.gradle.parallel);
        let mut settings = Settings::default();
        settings.languages.kotlin = KotlinSettings {
            language_version: "2.0".into(),
            api_version: "1.9".into(),
            jvm_target: "17".into(),
            warnings_as_errors: true,
        };
        let json = serde_json::to_value(&settings).unwrap();
        assert_eq!(json["languages"]["kotlin"]["languageVersion"], "2.0");
        assert_eq!(json["languages"]["kotlin"]["warningsAsErrors"], true);
        let restored: Settings = serde_json::from_value(json).unwrap();
        assert_eq!(restored.languages.kotlin, settings.languages.kotlin);
    }

    #[test]
    fn detekt_settings_are_off_by_default_and_independent_of_kotlin() {
        let old: Settings = serde_json::from_str(r#"{"languages":{"kotlin":{"jvmTarget":"17"}}}"#).unwrap();
        assert_eq!(old.languages.detekt, DetektSettings::default());
        assert!(!old.languages.detekt.check_on_save);
        let mut settings = Settings::default();
        settings.languages.detekt = DetektSettings {
            check_on_save: true,
            executable: "/bin/detekt".into(),
            config: "d.yml".into(),
            baseline: "b.xml".into(),
            rule_jars: vec!["rules.jar".into()],
        };
        let json = serde_json::to_value(&settings).unwrap();
        assert_eq!(json["languages"]["detekt"]["checkOnSave"], true);
        assert_eq!(json["languages"]["detekt"]["ruleJars"][0], "rules.jar");
        assert!(json["languages"]["kotlin"].get("checkOnSave").is_none());
        let restored: Settings = serde_json::from_value(json).unwrap();
        assert_eq!(restored.languages.detekt, settings.languages.detekt);
    }

    #[test]
    fn detekt_settings_without_rule_jars_load_unchanged() {
        let old = r#"{"checkOnSave":true,"executable":"/bin/detekt","config":"d.yml","baseline":"b.xml"}"#;
        let detekt: DetektSettings = serde_json::from_str(old).unwrap();
        assert!(detekt.check_on_save && detekt.rule_jars.is_empty());
        assert_eq!((&*detekt.executable, &*detekt.config, &*detekt.baseline), ("/bin/detekt", "d.yml", "b.xml"));
    }
}

#[cfg(test)]
mod sbt_settings_tests {
    use super::*;

    #[test]
    fn absent_and_explicitly_empty_sbt_links_remain_distinct() {
        let automatic: SbtSettings = serde_json::from_str("{}").unwrap();
        let unlinked: SbtSettings = serde_json::from_str(r#"{"linkedProjects":[]}"#).unwrap();
        assert_eq!(automatic.linked_projects, None);
        assert_eq!(unlinked.linked_projects, Some(vec![]));
        let restored: SbtSettings = serde_json::from_str(&serde_json::to_string(&unlinked).unwrap()).unwrap();
        assert_eq!(restored.linked_projects, Some(vec![]));
    }

    #[test]
    fn sbt_links_survive_a_settings_round_trip() {
        let mut settings = Settings::default();
        settings.languages.sbt.linked_projects = Some(vec!["backend".into(), "../shared".into()]);
        let restored: Settings = serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert_eq!(restored.languages.sbt.linked_projects, Some(vec!["backend".into(), "../shared".into()]));
        assert!(serde_json::to_string(&Settings::default()).unwrap().contains("\"sbt\""));
        let home: SbtSettings = serde_json::from_str(r#"{"home":"/opt/sbt"}"#).unwrap();
        assert_eq!(home.home, "/opt/sbt");
    }
}
