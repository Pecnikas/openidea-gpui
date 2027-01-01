//! The Gradle command, its JVM and the toolchains it is told about, for builds and for the import of jdtls.

use super::*;

/// Project launcher policy for sync and tool-window tasks.
pub fn gradle_command(root: &Path, build_dir: &Path, s: &Settings) -> PathBuf {
    resolve_gradle_command(root, build_dir, s, true)
}

pub(crate) fn resolve_gradle_command(root: &Path, build_dir: &Path, s: &Settings, use_wrapper: bool) -> PathBuf {
    let g = &s.languages.java.gradle;
    let name = if cfg!(windows) { "gradle.bat" } else { "gradle" };
    if g.distribution == ide_core::settings::GradleDistribution::Local
        && let Some(home) = setting_path(root, &g.home)
    {
        return home.join("bin").join(name);
    }
    let wrapper = build_dir.join(if cfg!(windows) { "gradlew.bat" } else { "gradlew" });
    if use_wrapper && wrapper.is_file() {
        // `gradlew` can't start without its jar, which `.gitignore`s with `*.jar` often leave
        // out: run the distribution the wrapper already unpacked instead.
        if build_dir.join("gradle/wrapper/gradle-wrapper.jar").is_file() {
            return wrapper;
        }
        let home = setting_path(root, &g.user_home)
            .or_else(|| std::env::var_os("GRADLE_USER_HOME").map(PathBuf::from))
            .or_else(|| Some(crate::home_dir()?.join(".gradle")));
        if let Some(gradle) = home.and_then(|home| unpacked_wrapper_distribution(build_dir, &home)) {
            return gradle;
        }
        // Nothing to run instead: the wrapper's failure explains what is missing.
        return wrapper;
    }
    pinned::pinned_install(build_dir, Tool::Gradle)
        .map(|(home, _)| home.join("bin").join(name))
        .unwrap_or_else(|| name.into())
}

/// `bin/gradle` of the distribution `gradle/wrapper/gradle-wrapper.properties` names, once the
/// wrapper has unpacked it in `<gradle_user_home>/wrapper/dists` (and marked it complete).
fn unpacked_wrapper_distribution(build_dir: &Path, gradle_user_home: &Path) -> Option<PathBuf> {
    let properties = std::fs::read_to_string(build_dir.join("gradle/wrapper/gradle-wrapper.properties")).ok()?;
    let url = properties.lines().find_map(|line| line.trim().strip_prefix("distributionUrl="))?;
    let zip = url.trim().replace("\\:", ":").rsplit('/').next()?.to_owned();
    let name = zip.strip_suffix(".zip")?;
    let gradle = if cfg!(windows) { "gradle.bat" } else { "gradle" };
    // One directory per distribution URL hash, each holding the unpacked `gradle-<version>`.
    let hashes = std::fs::read_dir(gradle_user_home.join("wrapper/dists").join(name)).ok()?;
    hashes.flatten().map(|e| e.path()).filter(|dir| dir.join(format!("{zip}.ok")).is_file()).find_map(|dir| {
        std::fs::read_dir(&dir).ok()?.flatten().map(|e| e.path().join("bin").join(gradle)).find(|p| p.is_file())
    })
}

fn gradle_run_jdk<'a>(
    release: Option<u32>,
    configured: Option<&'a crate::java::Jdk>,
    installed: &'a [crate::java::Jdk],
    gradle: Option<(u32, u32)>,
) -> Option<&'a crate::java::Jdk> {
    configured.or_else(|| {
        let release = release?;
        // An unknown Gradle version cannot narrow the choice: the release alone decides.
        let Some(gradle) = gradle else { return crate::java::pick_jdk(installed, Some(release)) };
        let compatible: Vec<_> = installed.iter().filter(|jdk| gradle_supports_java(gradle, jdk.major)).collect();
        compatible
            .iter()
            .copied()
            .find(|jdk| jdk.major == release)
            .or_else(|| compatible.iter().copied().filter(|jdk| jdk.major > release).min_by_key(|jdk| jdk.major))
            .or_else(|| compatible.iter().copied().max_by_key(|jdk| jdk.major))
    })
}

/// The newest installed JDK that Gradle `gradle` runs on.
fn newest_gradle_jdk(gradle: (u32, u32), installed: &[crate::java::Jdk]) -> Option<&crate::java::Jdk> {
    installed.iter().filter(|jdk| gradle_supports_java(gradle, jdk.major)).max_by_key(|jdk| jdk.major)
}

/// Default environment shared by Gradle model builds and Run configurations.
pub fn gradle_build_env(
    root: &Path,
    build_dir: &Path,
    command: &str,
    settings: &Settings,
    release: Option<u32>,
) -> std::collections::BTreeMap<String, String> {
    let configured = project_jdk(root, settings);
    let installed = crate::java::installed_jdks();
    let jdk = gradle_run_jdk(
        release.or_else(|| crate::java::project_java_version(build_dir)),
        configured.as_ref(),
        &installed,
        gradle_distribution_version(build_dir, command),
    );
    // No Project JDK and no declared Java version: still run Gradle on an installed JDK it supports
    // (a Mac without a system JDK fails with "Unable to locate a Java Runtime" otherwise).
    let jdk = jdk.or_else(|| {
        let gradle = gradle_distribution_version(build_dir, command)?;
        std::env::var_os("JAVA_HOME").is_none().then(|| newest_gradle_jdk(gradle, &installed)).flatten()
    });
    let env = jdk
        .map(|jdk| std::collections::BTreeMap::from([("JAVA_HOME".into(), jdk.home.to_string_lossy().into_owned())]))
        .unwrap_or_default();
    gradle_env(root, settings, env)
}

const GRADLE_FROM_ENV: &str = "-Porg.gradle.java.installations.fromEnv=";

/// The installed JDKs, one per major version, as `OPENIDEA_JDK_<major>` variables and the
/// Gradle property that makes the toolchain lookup read them (`jvmToolchain(17)` finds the
/// downloaded JDK 17 instead of failing with "Cannot find a Java installation"). Paths stay out of
/// the arguments: Buildship splits them at spaces and a data folder has one on macOS. `-P`, not `-D`:
/// Gradle reads the property as a Gradle property only.
fn gradle_toolchain_env() -> Option<(String, std::collections::BTreeMap<String, String>)> {
    let mut env = std::collections::BTreeMap::new();
    for jdk in crate::java::installed_jdks().iter() {
        env.entry(format!("OPENIDEA_JDK_{}", jdk.major)).or_insert_with(|| jdk.home.to_string_lossy().into_owned());
    }
    let names: Vec<_> = env.keys().cloned().collect();
    (!names.is_empty()).then(|| (format!("{GRADLE_FROM_ENV}{}", names.join(",")), env))
}

/// The same toolchain lookup for a Gradle run the IDE builds itself (classpath and model builds), which has no
/// argument list of a run configuration: Gradle reads the property from `ORG_GRADLE_PROJECT_*` too.
pub fn add_gradle_toolchain_env(env: &mut std::collections::BTreeMap<String, String>) {
    if let Some((arg, jdks)) = gradle_toolchain_env() {
        let property = GRADLE_FROM_ENV.trim_start_matches("-P").trim_end_matches('=');
        env.insert(format!("ORG_GRADLE_PROJECT_{property}"), arg.trim_start_matches(GRADLE_FROM_ENV).to_owned());
        for (key, value) in jdks {
            env.entry(key).or_insert(value);
        }
    }
}

pub(crate) fn add_gradle_installations(c: &mut RunConfig) {
    if !c.args.iter().any(|a| a.starts_with(GRADLE_FROM_ENV))
        && let Some((arg, env)) = gradle_toolchain_env()
    {
        c.args.insert(0, arg);
        for (key, value) in env {
            c.env.entry(key).or_insert(value);
        }
    }
}

/// Majors the import lists in `fromEnv`: a fixed list, so the arguments never change when a JDK is installed
/// (Buildship keeps them in the workspace and an import that failed once would keep the old ones).
const IMPORT_JDK_MAJORS: std::ops::RangeInclusive<u32> = 8..=27;

fn import_toolchain_arg() -> String {
    let names: Vec<_> = IMPORT_JDK_MAJORS.map(|major| format!("OPENIDEA_JDK_{major}")).collect();
    format!("{GRADLE_FROM_ENV}{}", names.join(","))
}

/// The program that the `/bin/sh` launcher of an installed tool (`ide_tools`' `link_executable`) starts: dash would
/// not hand on the variable with dots in its name. `None` for any other command.
fn behind_our_launcher(cfg: &LanguageServerConfig) -> Option<PathBuf> {
    let search = cfg.env.get("PATH").map_or_else(ide_core::tool_path::search_path, std::ffi::OsString::from);
    let launcher = ide_core::process::find_executable(&cfg.command, &search)?;
    // A server's own program may be large.
    if std::fs::metadata(&launcher).ok()?.len() > 4096 {
        return None;
    }
    let script = std::fs::read_to_string(launcher).ok()?;
    let program = script.strip_prefix("#!/bin/sh\nexec '")?.strip_suffix("' \"$@\"\n")?;
    Some(PathBuf::from(program.replace(r"'\''", "'"))).filter(|p| p.is_file())
}

/// The Gradle imports of jdtls and kotlin-lsp see every installed JDK as a toolchain (the Tooling API passes the
/// client's environment on). jdtls gets the property as an import argument, kotlin-lsp, which has no argument
/// to pass, as the `ORG_GRADLE_PROJECT_` form of it.
pub fn configure_gradle_toolchains(cfg: &mut LanguageServerConfig) {
    if !matches!(cfg.name.as_str(), "jdtls" | "kotlin-lsp") {
        return;
    }
    let installed = crate::java::installed_jdks();
    for jdk in installed.iter() {
        cfg.env.entry(format!("OPENIDEA_JDK_{}", jdk.major)).or_insert_with(|| jdk.home.to_string_lossy().into_owned());
    }
    let arg = import_toolchain_arg();
    if cfg.name == "kotlin-lsp" {
        cfg.env.insert(
            format!("ORG_GRADLE_PROJECT_{}", GRADLE_FROM_ENV.trim_start_matches("-P").trim_end_matches('=')),
            arg.trim_start_matches(GRADLE_FROM_ENV).to_owned(),
        );
        if let Some(program) = behind_our_launcher(cfg) {
            cfg.command = program.to_string_lossy().into_owned();
        }
        return;
    }
    let settings = cfg.settings.get_or_insert_with(|| json!({}));
    let mut all =
        settings.pointer("/java/import/gradle/arguments").and_then(Value::as_array).cloned().unwrap_or_default();
    all.push(json!(arg));
    merge(settings, json!({"java": {"import": {"gradle": {"arguments": all}}}}));
}

/// jdtls writes `bin/` into every module of a Gradle import that fails for want of the toolchain JDK, and keeps
/// it when a later import goes elsewhere: no Gradle import until the JDK exists. The env marker makes the change
/// restart the server when the JDK arrives.
pub fn hold_gradle_import_without_toolchain(cfg: &mut LanguageServerConfig, build_dir: &Path) {
    if cfg.name != "jdtls" || missing_gradle_toolchain(build_dir).is_none() {
        return;
    }
    merge(cfg.settings.get_or_insert_with(|| json!({})), json!({"java": {"import": {"gradle": {"enabled": false}}}}));
    cfg.env.insert("OPENIDEA_GRADLE_IMPORT_HELD".into(), "1".into());
}

/// Buildship keeps a project's Gradle arguments in the jdtls workspace and an import that failed leaves the ones
/// it started with: a workspace from before [`configure_gradle_toolchains`] listed every JDK (or one that listed
/// only the JDKs installed then) would never see a JDK installed later. Rewrites that argument in place; call
/// it before jdtls starts.
pub fn refresh_buildship_toolchain_args(cfg: &LanguageServerConfig) {
    let Some(data) = cfg.args.iter().position(|a| a == "-data").and_then(|i| cfg.args.get(i + 1)) else { return };
    let projects = Path::new(data).join(".metadata/.plugins/org.eclipse.core.resources/.projects");
    let Ok(entries) = std::fs::read_dir(projects) else { return };
    let wanted = import_toolchain_arg().replace('=', "\\=");
    let marker = GRADLE_FROM_ENV.replace('=', "\\=");
    let script =
        cfg.settings.as_ref().and_then(|s| s.pointer("/java/import/gradle/arguments")?.as_array().cloned()).and_then(
            |args| args.iter().filter_map(Value::as_str).find(|a| a.contains("openidea-classpath-")).map(str::to_owned),
        );
    for entry in entries.flatten() {
        let file = entry.path().join(".settings/org.eclipse.buildship.core.prefs");
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        let mut next = text.clone();
        if let Some(at) = next.find(&marker) {
            let end = next[at..].find([' ', '\n']).map_or(next.len(), |n| at + n);
            next.replace_range(at..end, &wanted);
        }
        // Its init script too: the one it started with may predate the current one.
        if let Some(script) = &script
            && let Some(name) = next.find("openidea-classpath-")
            && let Some(len) = next[name..].find(".init.gradle")
        {
            let start = next[..name].rfind([' ', '=']).map_or(0, |i| i + 1);
            next.replace_range(start..name + len + ".init.gradle".len(), script);
        }
        if next != text {
            let _ = std::fs::write(&file, next);
        }
    }
}

/// A Java version the build in `build_dir` asks a toolchain for that no installed JDK has.
pub fn missing_gradle_toolchain(build_dir: &Path) -> Option<u32> {
    let installed = crate::java::installed_jdks();
    crate::java::gradle_toolchain_versions(build_dir).into_iter().find(|v| !installed.iter().any(|jdk| jdk.major == *v))
}

/// The JDK to offer for a Gradle build that has none it can run on: the newest LTS the build's
/// Gradle supports, else the newest release it supports. `None` when the Gradle version is unknown.
pub fn gradle_jdk_to_download(root: &Path, build_dir: &Path, s: &Settings) -> Option<u32> {
    let command = gradle_command(root, build_dir, s);
    let gradle = gradle_distribution_version(build_dir, &command.to_string_lossy())?;
    if let Some(missing) = missing_gradle_toolchain(build_dir)
        && crate::java::installed_jdks().iter().any(|jdk| gradle_supports_java(gradle, jdk.major))
    {
        return Some(missing);
    }
    [25, 21, 17, 11, 8].into_iter().chain((8..=27).rev()).find(|java| gradle_supports_java(gradle, *java))
}

fn gradle_supports_java(gradle: (u32, u32), java: u32) -> bool {
    // https://docs.gradle.org/current/userguide/compatibility.html#java_runtime
    let minimum = match java {
        8 => (2, 0),
        9 => (4, 3),
        10 => (4, 7),
        11 => (5, 0),
        12 => (5, 4),
        13 => (6, 0),
        14 => (6, 3),
        15 => (6, 7),
        16 => (7, 0),
        17 => (7, 3),
        18 => (7, 5),
        19 => (7, 6),
        20 => (8, 3),
        21 => (8, 5),
        22 => (8, 8),
        23 => (8, 10),
        24 => (8, 14),
        25 => (9, 1),
        26 => (9, 4),
        27 => (9, 8),
        _ => return false,
    };
    gradle >= minimum && (java >= 17 || gradle < (9, 0))
}

pub(crate) fn gradle_distribution_version(build_dir: &Path, command: &str) -> Option<(u32, u32)> {
    let version = |text: &str| {
        let mut parts = text.split('.');
        Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
    };
    if Path::new(command).file_stem().is_some_and(|name| name == "gradlew") {
        let wrapper_dir = build_dir.join(command).parent()?.to_path_buf();
        let properties = std::fs::read_to_string(wrapper_dir.join("gradle/wrapper/gradle-wrapper.properties")).ok()?;
        let url = properties.lines().find_map(|line| line.trim().strip_prefix("distributionUrl="))?;
        return version(url.rsplit_once("gradle-")?.1.split('-').next()?);
    }
    let path = Path::new(command);
    let path = if path.is_absolute() { path.to_path_buf() } else { crate::exec::which(command)? };
    let path = dunce::canonicalize(path).ok()?;
    let home = path.parent()?.parent()?;
    for lib in [home.join("lib"), home.join("libexec/lib")] {
        let Ok(entries) = std::fs::read_dir(lib) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if let Some(v) = name.strip_prefix("gradle-launcher-").and_then(|name| name.strip_suffix(".jar")) {
                return version(v);
            }
        }
    }
    None
}

/// Gradle JVM overrides Project JDK; model callers supply the module's fallback environment.
pub fn gradle_env(
    root: &Path,
    s: &Settings,
    mut env: std::collections::BTreeMap<String, String>,
) -> std::collections::BTreeMap<String, String> {
    if let Some(home) = setting_path(root, &s.languages.java.gradle.jvm) {
        env.insert("JAVA_HOME".into(), home.to_string_lossy().into_owned());
    }
    if let Some(home) = setting_path(root, &s.languages.java.gradle.user_home) {
        env.insert("GRADLE_USER_HOME".into(), home.to_string_lossy().into_owned());
    }
    env
}

/// Settings › Build Tools › Gradle → jdtls `java.import.gradle.*`: the Java import of the Gradle
/// build in `build_dir` runs the same Gradle installation, user home and JVM as the IDE's own
/// Gradle runs ([`gradle_build_env`]: Gradle JVM, else the Project JDK, else an installed JDK
/// this Gradle version runs on). Without it a project that ships no wrapper is never imported,
/// one whose caches live in a configured user home resolves no dependencies, and an older Gradle
/// fails on the JDK jdtls itself runs on. The wrapper stays jdtls's default unless a local
/// distribution is chosen.
pub fn configure_gradle_runtime(cfg: &mut LanguageServerConfig, root: &Path, build_dir: &Path, s: &Settings) {
    if cfg.name != "jdtls" {
        return;
    }
    let g = &s.languages.java.gradle;
    let mut gradle = serde_json::Map::new();
    if g.distribution == ide_core::settings::GradleDistribution::Local
        && let Some(home) = setting_path(root, &g.home)
    {
        gradle.insert("home".into(), json!(home.to_string_lossy()));
        gradle.insert("wrapper".into(), json!({"enabled": false}));
    }
    let env = gradle_import_env(root, build_dir, s);
    if let Some(home) = env.get("GRADLE_USER_HOME") {
        gradle.insert("user".into(), json!({"home": home}));
    }
    if let Some(home) = env.get("JAVA_HOME") {
        gradle.insert("java".into(), json!({"home": home}));
    }
    if gradle.is_empty() {
        return;
    }
    merge(cfg.settings.get_or_insert_with(|| json!({})), json!({"java": {"import": {"gradle": gradle}}}));
}

/// The environment Gradle runs a language server's import in: the IDE's Gradle runs ([`gradle_build_env`]),
/// else an installed JDK this Gradle version runs on.
pub(crate) fn gradle_import_env(
    root: &Path,
    build_dir: &Path,
    s: &Settings,
) -> std::collections::BTreeMap<String, String> {
    let gradle_build = ["settings.gradle", "settings.gradle.kts", "build.gradle", "build.gradle.kts"]
        .iter()
        .any(|f| build_dir.join(f).is_file());
    if gradle_build {
        let command = jdtls_gradle_command(root, build_dir, s);
        let command = command.to_string_lossy();
        let mut env = gradle_build_env(root, build_dir, &command, s, None);
        let gradle = gradle_distribution_version(build_dir, &command);
        // A Project JDK this Gradle cannot run on (25 with Gradle 8.10) is no JVM for an import; an explicit Gradle JVM is.
        if s.languages.java.gradle.jvm.trim().is_empty()
            && let Some(gradle) = gradle
            && env
                .get("JAVA_HOME")
                .and_then(|home| crate::java::jdk_at(Path::new(home)))
                .is_some_and(|jdk| !gradle_supports_java(gradle, jdk.major))
        {
            env.remove("JAVA_HOME");
        }
        // No usable Project JDK and no Java version the build declares: jdtls would import on its own
        // runtime, which an older Gradle cannot run on. Use an installed JDK this Gradle supports.
        if !env.contains_key("JAVA_HOME")
            && let Some(gradle) = gradle
            && let Some(jdk) = newest_gradle_jdk(gradle, &crate::java::installed_jdks())
        {
            env.insert("JAVA_HOME".into(), jdk.home.to_string_lossy().into_owned());
        }
        env
    } else {
        gradle_env(root, s, Default::default())
    }
}

/// kotlin-lsp imports a Gradle build with the JAVA_HOME it starts with, else with no JDK at all
/// ("There are no compatible JDKs found on the machine. Unable to run Gradle."), and then has no
/// project model: give it the JDK the IDE's own Gradle runs use. Its own JVM stays the bundled one.
pub fn configure_kotlin_gradle_jvm(cfg: &mut LanguageServerConfig, root: &Path, build_dir: &Path, s: &Settings) {
    if cfg.name != "kotlin-lsp" {
        return;
    }
    let inherited = std::env::var("JAVA_HOME").ok().and_then(|home| crate::java::jdk_at(Path::new(&home)));
    kotlin_gradle_jvm(cfg, root, build_dir, s, inherited);
}

/// [`configure_kotlin_gradle_jvm`] with the JDK of the shell's `JAVA_HOME`, if any.
pub(crate) fn kotlin_gradle_jvm(
    cfg: &mut LanguageServerConfig,
    root: &Path,
    build_dir: &Path,
    s: &Settings,
    inherited: Option<crate::java::Jdk>,
) {
    // A JAVA_HOME from the shell stays when this Gradle runs on it.
    let command = gradle_command(root, build_dir, s);
    let gradle = gradle_distribution_version(build_dir, &command.to_string_lossy());
    if s.languages.java.gradle.jvm.trim().is_empty()
        && inherited.is_some_and(|jdk| gradle.is_none_or(|gradle| gradle_supports_java(gradle, jdk.major)))
    {
        return;
    }
    if let Some(home) = gradle_import_env(root, build_dir, s).remove("JAVA_HOME") {
        cfg.env.entry("JAVA_HOME".into()).or_insert(home);
    }
}

/// The Gradle jdtls's import runs, to choose the JDK for: with the wrapper on, Buildship runs the
/// distribution `gradle-wrapper.properties` names even when the `gradlew` scripts are missing, while
/// the IDE's own runs then fall back to another Gradle ([`gradle_command`]). A JDK chosen for that
/// one (Java 17+ for Gradle 9) fails an older wrapper Gradle's import, which then drops dependencies
/// without an error.
pub(crate) fn jdtls_gradle_command(root: &Path, build_dir: &Path, s: &Settings) -> PathBuf {
    let local = s.languages.java.gradle.distribution == ide_core::settings::GradleDistribution::Local
        && setting_path(root, &s.languages.java.gradle.home).is_some();
    if !local && build_dir.join("gradle/wrapper/gradle-wrapper.properties").is_file() {
        return build_dir.join(if cfg!(windows) { "gradlew.bat" } else { "gradlew" });
    }
    gradle_command(root, build_dir, s)
}

/// Gradle's Eclipse model, which jdtls imports the build through, leaves out project dependencies
/// a source set only compiles against (`compileOnly(project(":a"))`) and marks some as test-only,
/// so their classes don't resolve in the editor although Gradle compiles. jdtls's Gradle import
/// runs an init script that adds them, written to the first of `dirs` whose path has no
/// whitespace: Buildship stores the import's arguments joined by spaces and splits them again,
/// so `Application Support` would break the path. The name carries the script's hash, so
/// releases running side by side never overwrite each other's script.
pub fn configure_gradle_classpath(cfg: &mut LanguageServerConfig, dirs: &[PathBuf]) {
    const SCRIPT: &str = include_str!("gradle-classpath.init.gradle");
    if cfg.name != "jdtls" {
        return;
    }
    let mut hash = 0xcbf29ce484222325u64;
    for byte in SCRIPT.bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
    }
    let name = format!("openidea-classpath-{hash:016x}.init.gradle");
    let Some(script) = dirs
        .iter()
        .map(|dir| dir.join(&name))
        .filter(|script| !script.to_string_lossy().contains(char::is_whitespace))
        .find(|script| {
            std::fs::read(script).ok().as_deref() == Some(SCRIPT.as_bytes())
                || script.parent().is_some_and(|dir| std::fs::create_dir_all(dir).is_ok())
                    && std::fs::write(script, SCRIPT).is_ok()
        })
    else {
        tracing::warn!("no directory without spaces for the Gradle classpath init script: {dirs:?}");
        return;
    };
    merge(
        cfg.settings.get_or_insert_with(|| json!({})),
        json!({"java": {"import": {"gradle": {"arguments": ["--init-script", script.to_string_lossy()]}}}}),
    );
}

pub(crate) fn is_gradle_build(root: &Path) -> bool {
    // `pom.xml` is the first of them.
    let manifest = crate::libraries::JAVA_MANIFESTS.iter().find(|name| root.join(name).is_file());
    manifest.is_some_and(|name| *name != "pom.xml")
}

/// Explicit Gradle links constrain discovery and isolate JDT's persisted import state.
pub fn configure_gradle_import(
    cfg: &mut LanguageServerConfig,
    linked: Option<&[String]>,
    build_files: Option<&[String]>,
) {
    let Some(linked) = linked.filter(|_| cfg.name == "jdtls") else { return };
    merge_init_options(
        cfg,
        json!({
            "settings": {"java": {"import": {"gradle": {"enabled": !linked.is_empty()}}}},
            "projectConfigurations": build_files.unwrap_or_default()
        }),
    );
    if let Some(settings) = &mut cfg.settings {
        merge(settings, json!({"java": {"import": {"gradle": {"enabled": !linked.is_empty()}}}}));
    }
    if let Some(index) = cfg.args.iter().position(|arg| arg == "-data")
        && let Some(workspace) = cfg.args.get_mut(index + 1)
    {
        let mut hash = 0xcbf29ce484222325u64;
        for dir in linked {
            for byte in dir.bytes().chain([0]) {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
            }
        }
        *workspace = format!("{workspace}-gradle-{hash:016x}");
    }
}

#[cfg(all(test, unix))]
mod gradle_jdk_tests {
    use super::*;

    fn wrapper_project(version: &str, with_jar: bool) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        let wrapper = tmp.path().join("gradle/wrapper");
        std::fs::create_dir_all(&wrapper).unwrap();
        std::fs::write(tmp.path().join("settings.gradle.kts"), "").unwrap();
        std::fs::write(tmp.path().join("gradlew"), "#!/bin/sh\n").unwrap();
        std::fs::write(
            wrapper.join("gradle-wrapper.properties"),
            format!("distributionUrl=https\\://services.gradle.org/distributions/gradle-{version}-bin.zip\n"),
        )
        .unwrap();
        if with_jar {
            std::fs::write(wrapper.join("gradle-wrapper.jar"), "").unwrap();
        }
        tmp
    }

    #[test]
    fn the_jdk_offered_is_the_newest_lts_the_gradle_version_runs_on() {
        let s = Settings::default();
        for (gradle, java) in [("8.10", 21), ("9.1", 25), ("7.6", 17), ("6.9", 11)] {
            let p = wrapper_project(gradle, true);
            assert_eq!(gradle_jdk_to_download(p.path(), p.path(), &s), Some(java), "gradle {gradle}");
        }
    }

    #[test]
    fn a_wrapper_script_without_its_jar_runs_the_unpacked_distribution() {
        let p = wrapper_project("8.10", false);
        let home = tempfile::tempdir().unwrap();
        let hash = home.path().join("wrapper/dists/gradle-8.10-bin/abc");
        std::fs::create_dir_all(hash.join("gradle-8.10/bin")).unwrap();
        std::fs::write(hash.join("gradle-8.10/bin/gradle"), "").unwrap();
        std::fs::write(hash.join("gradle-8.10-bin.zip.ok"), "").unwrap();
        let mut s = Settings::default();
        s.languages.java.gradle.user_home = home.path().to_string_lossy().into_owned();
        let mut config = RunConfig {
            id: "g".into(),
            name: "g".into(),
            kind: "gradle".into(),
            command: "./gradlew".into(),
            args: vec!["test".into()],
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: true,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        apply_to_run_configs_in(std::slice::from_mut(&mut config), p.path(), None, &s);
        assert_eq!(config.command, hash.join("gradle-8.10/bin/gradle").to_string_lossy());
    }

    #[test]
    fn a_nested_build_takes_the_local_gradle_and_the_unpacked_distribution_of_its_wrapper() {
        let p = wrapper_project("8.10", false);
        let nested = p.path().join("a/b");
        std::fs::create_dir_all(&nested).unwrap();
        let home = tempfile::tempdir().unwrap();
        let hash = home.path().join("wrapper/dists/gradle-8.10-bin/abc");
        std::fs::create_dir_all(hash.join("gradle-8.10/bin")).unwrap();
        std::fs::write(hash.join("gradle-8.10/bin/gradle"), "").unwrap();
        std::fs::write(hash.join("gradle-8.10-bin.zip.ok"), "").unwrap();
        let config = || RunConfig {
            id: "g".into(),
            name: "g".into(),
            kind: "gradle".into(),
            command: "../../gradlew".into(),
            args: vec!["test".into()],
            cwd: Some("a/b".into()),
            env: Default::default(),
            detected: false,
            is_test: true,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let mut s = Settings::default();
        s.languages.java.gradle.user_home = home.path().to_string_lossy().into_owned();
        let mut unpacked = config();
        apply_to_run_configs_in(std::slice::from_mut(&mut unpacked), p.path(), None, &s);
        assert_eq!(unpacked.command, hash.join("gradle-8.10/bin/gradle").to_string_lossy());

        let local = p.path().join("local-gradle");
        s.languages.java.gradle.distribution = ide_core::settings::GradleDistribution::Local;
        s.languages.java.gradle.home = local.to_string_lossy().into_owned();
        let mut chosen = config();
        apply_to_run_configs_in(std::slice::from_mut(&mut chosen), p.path(), None, &s);
        let name = if cfg!(windows) { "gradle.bat" } else { "gradle" };
        assert_eq!(chosen.command, local.join("bin").join(name).to_string_lossy());
    }

    #[test]
    fn a_gutter_maven_run_takes_the_configured_maven_else_keeps_its_wrapper() {
        let p = tempfile::tempdir().unwrap();
        let name = if cfg!(windows) { "mvn.cmd" } else { "mvn" };
        let mvn = p.path().join("maven/bin").join(name);
        std::fs::create_dir_all(mvn.parent().unwrap()).unwrap();
        std::fs::write(&mvn, "").unwrap();
        let config = || RunConfig {
            id: "gutter:m/src/test/java/ATest.java:adds".into(),
            name: "Test adds".into(),
            kind: "maven".into(),
            command: "../mvnw".into(),
            args: vec!["test".into()],
            cwd: Some("m".into()),
            env: Default::default(),
            detected: false,
            is_test: true,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let mut s = Settings::default();
        let mut plain = config();
        apply_to_run_configs(std::slice::from_mut(&mut plain), p.path(), &s);
        assert_eq!(plain.command, "../mvnw");
        s.languages.java.maven.home = p.path().join("maven").to_string_lossy().into_owned();
        let mut configured = config();
        apply_to_run_configs(std::slice::from_mut(&mut configured), p.path(), &s);
        assert_eq!(configured.command, mvn.to_string_lossy());
    }
}

#[cfg(test)]
mod gradle_runtime_tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn gradle_runs_use_the_builds_toolchain_without_overriding_user_choices() {
        let temp = tempfile::tempdir().unwrap();
        let installed =
            [25, 21, 17, 11, 8].map(|major| crate::java::Jdk { major, home: temp.path().join(format!("jdk{major}")) });
        for (name, script, expected) in [
            ("kotlin", "kotlin { jvmToolchain(21) }", Some(21)),
            ("java", "java { toolchain { languageVersion = JavaLanguageVersion.of(17) } }", Some(17)),
            ("unspecified", "plugins { id 'java' }", None),
        ] {
            let dir = temp.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("build.gradle.kts"), script).unwrap();
            let picked = gradle_run_jdk(crate::java::project_java_version(&dir), None, &installed, Some((9, 0)));
            assert_eq!(picked.map(|jdk| jdk.major), expected);
            assert_eq!(gradle_run_jdk(expected, Some(&installed[0]), &installed, Some((9, 0))), Some(&installed[0]));
            let mut settings = Settings::default();
            settings.languages.java.gradle.jvm = "custom-gradle-jdk".into();
            let env = gradle_env(temp.path(), &settings, BTreeMap::from([("JAVA_HOME".into(), "/fallback".into())]));
            assert_eq!(env["JAVA_HOME"], temp.path().join("custom-gradle-jdk").to_string_lossy());
        }
        let dir = temp.path().join("kotlin");
        for (gradle, target, expected) in
            [((9, 0), 8, 17), ((8, 4), 21, 17), ((8, 5), 21, 21), ((7, 2), 21, 11), ((9, 0), 25, 21), ((9, 1), 25, 25)]
        {
            std::fs::write(dir.join("build.gradle.kts"), format!("kotlin {{ jvmToolchain({target}) }}")).unwrap();
            assert_eq!(gradle_run_jdk(Some(target), None, &installed, Some(gradle)).unwrap().major, expected);
        }
        assert_eq!(gradle_run_jdk(Some(21), None, &installed, None).unwrap().major, 21);
        assert_eq!(gradle_run_jdk(Some(19), None, &installed, None).unwrap().major, 21);
        assert!(gradle_run_jdk(None, None, &installed, None).is_none());
        // The Java import of a build that declares no Java version still needs a JVM its Gradle runs on.
        assert_eq!(newest_gradle_jdk((8, 4), &installed).unwrap().major, 17);
        assert_eq!(newest_gradle_jdk((7, 2), &installed).unwrap().major, 11);
        assert_eq!(newest_gradle_jdk((9, 1), &installed).unwrap().major, 25);
        assert!(newest_gradle_jdk((9, 0), &installed[4..]).is_none());
    }

    #[test]
    fn reads_wrapper_and_local_gradle_versions_without_running_them() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::create_dir_all(root.join("gradle/wrapper")).unwrap();
        std::fs::write(
            root.join("gradle/wrapper/gradle-wrapper.properties"),
            "distributionUrl=https\\://services.gradle.org/distributions/gradle-8.4.0-bin.zip\n",
        )
        .unwrap();
        for command in ["./gradlew", "gradlew.bat"] {
            assert_eq!(gradle_distribution_version(root, command), Some((8, 4)));
        }
        let nested = root.join("module");
        std::fs::create_dir_all(nested.join("gradle/wrapper")).unwrap();
        std::fs::write(
            nested.join("gradle/wrapper/gradle-wrapper.properties"),
            "distributionUrl=https\\://services.gradle.org/distributions/gradle-9.0.0-bin.zip\n",
        )
        .unwrap();
        assert_eq!(gradle_distribution_version(&nested, "./gradlew"), Some((9, 0)));
        std::fs::create_dir_all(nested.join("sub")).unwrap();
        assert_eq!(gradle_distribution_version(&nested.join("sub"), "../gradlew"), Some((9, 0)));
        assert_eq!(gradle_distribution_version(&nested, "../gradlew"), Some((8, 4)));
        for layout in ["lib", "libexec/lib"] {
            let home = root.join(layout.replace('/', "-"));
            std::fs::create_dir_all(home.join("bin")).unwrap();
            std::fs::create_dir_all(home.join(layout)).unwrap();
            let command = home.join("bin/gradle");
            std::fs::write(&command, "").unwrap();
            std::fs::write(home.join(layout).join("gradle-launcher-9.0.0.jar"), "").unwrap();
            assert_eq!(gradle_distribution_version(root, &command.to_string_lossy()), Some((9, 0)));
        }
    }
}
