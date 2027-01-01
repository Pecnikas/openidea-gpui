//! Plugin versions this Maven can load, and the goals plugins declare.

use crate::maven::version::{MavenVersion, required_maven_version};
use crate::xml;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// A goal of the IDE's own (`help:evaluate`, `dependency:build-classpath`, …) by its plugin's
/// coordinates rather than its prefix: offline, Maven resolves a prefix only from group metadata
/// in the local repository, which a repository filled from a private mirror often lacks even when
/// the plugin itself is there. Uses the newest 3.x version already in `repo` that `maven` (the
/// version of the Maven that runs it, when known) can load, so nothing is downloaded, else a
/// pinned one for that Maven.
pub fn plugin_goal(goal: &str, repo: Option<&Path>, maven: Option<MavenVersion>) -> String {
    let (prefix, goal) = goal.split_once(':').expect("prefix:goal");
    let artifact = match prefix {
        "help" => "maven-help-plugin",
        "dependency" => "maven-dependency-plugin",
        "wrapper" => "maven-wrapper-plugin",
        _ => unreachable!("not a goal of the IDE's own: {prefix}"),
    };
    let version = repo
        .and_then(|repo| newest_local_plugin(repo, artifact, 3, maven))
        .unwrap_or_else(|| pinned_plugin(artifact, maven).to_owned());
    format!("org.apache.maven.plugins:{artifact}:{version}:{goal}")
}

/// The version of the IDE's own plugin `artifact` to download for `maven`: the current one,
/// or the newest that still loads in an older Maven (their `requiredMavenVersion`).
pub(crate) fn pinned_plugin(artifact: &str, maven: Option<MavenVersion>) -> &'static str {
    let at_least = |v: MavenVersion| maven.is_none_or(|m| m >= v);
    match artifact {
        "maven-help-plugin" if at_least((3, 6, 3)) => "3.5.1",
        "maven-help-plugin" if at_least((3, 2, 5)) => "3.3.0",
        "maven-help-plugin" => "3.2.0",
        "maven-dependency-plugin" if at_least((3, 6, 3)) => "3.8.1",
        "maven-dependency-plugin" if at_least((3, 2, 5)) => "3.6.1",
        "maven-dependency-plugin" => "3.1.2",
        "maven-wrapper-plugin" if at_least((3, 6, 3)) => "3.3.4",
        "maven-wrapper-plugin" if at_least((3, 2, 5)) => "3.2.0",
        "maven-wrapper-plugin" => "3.1.1",
        _ => unreachable!("not a plugin of the IDE's own: {artifact}"),
    }
}

/// The newest release of `org.apache.maven.plugins:<artifact>` whose jar is in `repo`,
/// from major version `min_major` up, that `maven` can load (when it is known).
pub(crate) fn newest_local_plugin(
    repo: &Path,
    artifact: &str,
    min_major: u64,
    maven: Option<MavenVersion>,
) -> Option<String> {
    let dir = repo.join("org/apache/maven/plugins").join(artifact);
    let parse = |v: &str| v.split('.').map(|n| n.parse::<u64>().ok()).collect::<Option<Vec<u64>>>();
    let mut versions: Vec<(Vec<u64>, String)> = std::fs::read_dir(&dir)
        .ok()?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter_map(|v| parse(&v).map(|n| (n, v)))
        .filter(|(n, v)| {
            n.first().is_some_and(|&major| major >= min_major)
                && dir.join(v).join(format!("{artifact}-{v}.jar")).is_file()
        })
        .collect();
    versions.sort();
    versions.into_iter().rev().map(|(_, v)| v).find(|v| {
        maven.is_none_or(|maven| {
            required_maven_version(&dir.join(v).join(format!("{artifact}-{v}.jar")), artifact)
                .is_none_or(|need| maven >= need)
        })
    })
}

// ---------------------------------------------------------------- plugins

/// `maven-clean-plugin` → `clean`, `spring-boot-maven-plugin` → `spring-boot`.
pub fn goal_prefix(artifact_id: &str) -> String {
    if let Some(p) = artifact_id.strip_prefix("maven-").and_then(|r| r.strip_suffix("-plugin")) {
        return p.to_owned();
    }
    if let Some(p) = artifact_id.strip_suffix("-maven-plugin") {
        return p.to_owned();
    }
    artifact_id.strip_suffix("-plugin").unwrap_or(artifact_id).to_owned()
}

/// Goals of every plugin jar read so far, by the path of that jar.
static DESCRIPTOR: OnceLock<Mutex<HashMap<String, Vec<String>>>> = OnceLock::new();

/// `<goal>` names of the plugin descriptor inside its jar (`META-INF/maven/plugin.xml`),
/// which is where Maven itself takes the list `plugin:help` prints. Empty when the jar
/// is not in the local repository yet.
pub(super) fn descriptor_goals(repo: &Path, group_id: &str, artifact_id: &str, version: &str) -> Vec<String> {
    // Keyed by the jar itself, not by its coordinates: a repository can be replaced
    // between runs, and a test's empty repository must not answer for another's.
    // One `push` per group segment: the layout is `<repo>/<group as directories>/…` on
    // every platform, Windows' separator included.
    let mut dir = repo.to_path_buf();
    dir.extend(group_id.split('.'));
    dir.push(artifact_id);
    dir.push(version);
    let Some(jar) = plugin_jar(&dir, artifact_id, version) else { return Vec::new() };
    let key = jar.to_string_lossy().into_owned();
    let cache = DESCRIPTOR.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(cached) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return cached.clone();
    }
    // A failed read is not remembered: the jar may be half written by Maven right now.
    let Some(goals) = read_descriptor(&jar) else { return Vec::new() };
    cache.lock().unwrap_or_else(|e| e.into_inner()).insert(key, goals.clone());
    goals
}

/// The plugin's jar in its version directory: `<artifactId>-<version>.jar`, or — for a
/// SNAPSHOT installed from a repository, whose file name carries a timestamp — the newest
/// `<artifactId>-*.jar` that is neither sources nor javadoc.
fn plugin_jar(dir: &Path, artifact_id: &str, version: &str) -> Option<PathBuf> {
    let exact = dir.join(format!("{artifact_id}-{version}.jar"));
    if exact.is_file() {
        return Some(exact);
    }
    let prefix = format!("{artifact_id}-");
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        if !name.starts_with(&prefix) || !name.ends_with(".jar") || name.ends_with("-sources.jar") {
            continue;
        }
        if name.ends_with("-javadoc.jar") {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|m| m.modified()) else { continue };
        if best.as_ref().is_none_or(|(at, _)| modified > *at) {
            best = Some((modified, path));
        }
    }
    best.map(|(_, p)| p)
}

fn read_descriptor(jar: &Path) -> Option<Vec<String>> {
    let file = std::fs::File::open(jar).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;
    let mut entry = archive.by_name("META-INF/maven/plugin.xml").ok()?;
    let mut text = String::new();
    entry.read_to_string(&mut text).ok()?;
    let root = xml::parse(&text)?;
    let mut goals: Vec<String> =
        root.list("mojos", "mojo").iter().filter_map(|m| m.text_of("goal")).map(|g| g.trim().to_owned()).collect();
    goals.retain(|g| !g.is_empty());
    goals.sort();
    goals.dedup();
    Some(goals)
}

/// Goals of well-known plugins, for a jar that is not in the local repository yet.
pub(super) fn known_goals(artifact_id: &str) -> &'static [&'static str] {
    match artifact_id {
        "maven-clean-plugin" => &["clean", "help"],
        "maven-resources-plugin" => &["copy-resources", "help", "resources", "testResources"],
        "maven-compiler-plugin" => &["compile", "help", "testCompile"],
        "maven-surefire-plugin" => &["help", "test"],
        "maven-failsafe-plugin" => &["help", "integration-test", "verify"],
        "maven-jar-plugin" => &["help", "jar", "test-jar"],
        "maven-war-plugin" => &["exploded", "help", "inplace", "war"],
        "maven-ear-plugin" => &["ear", "generate-application-xml", "help"],
        "maven-install-plugin" => &["help", "install", "install-file"],
        "maven-deploy-plugin" => &["deploy", "deploy-file", "help"],
        "maven-site-plugin" => {
            &["attach-descriptor", "deploy", "effective-site", "help", "jar", "run", "site", "stage", "stage-deploy"]
        }
        "maven-source-plugin" => &["aggregate", "help", "jar", "jar-no-fork", "test-jar", "test-jar-no-fork"],
        "maven-javadoc-plugin" => {
            &["aggregate", "aggregate-jar", "fix", "help", "jar", "javadoc", "test-jar", "test-javadoc"]
        }
        "maven-dependency-plugin" => &[
            "analyze",
            "analyze-dep-mgt",
            "build-classpath",
            "copy",
            "copy-dependencies",
            "get",
            "go-offline",
            "help",
            "list",
            "properties",
            "purge-local-repository",
            "resolve",
            "resolve-plugins",
            "sources",
            "tree",
            "unpack",
            "unpack-dependencies",
        ],
        "maven-help-plugin" => &[
            "active-profiles",
            "all-profiles",
            "describe",
            "effective-pom",
            "effective-settings",
            "evaluate",
            "help",
            "system",
        ],
        "maven-enforcer-plugin" => &["display-info", "enforce", "help"],
        "maven-shade-plugin" => &["help", "shade"],
        "maven-assembly-plugin" => &["help", "single"],
        "maven-antrun-plugin" => &["help", "run"],
        "maven-release-plugin" => {
            &["branch", "clean", "help", "perform", "prepare", "rollback", "stage", "update-versions"]
        }
        "maven-plugin-plugin" => &["addPluginArtifactMetadata", "descriptor", "help", "helpmojo", "report"],
        "maven-gpg-plugin" => &["help", "sign", "sign-and-deploy-file"],
        "spring-boot-maven-plugin" => &[
            "build-image",
            "build-image-no-fork",
            "build-info",
            "help",
            "process-aot",
            "process-test-aot",
            "repackage",
            "run",
            "start",
            "stop",
            "test-run",
        ],
        "exec-maven-plugin" => &["exec", "help", "java"],
        "jacoco-maven-plugin" => &[
            "check",
            "dump",
            "help",
            "instrument",
            "merge",
            "prepare-agent",
            "prepare-agent-integration",
            "report",
            "restore-instrumented-classes",
        ],
        "build-helper-maven-plugin" => &[
            "add-resource",
            "add-source",
            "add-test-resource",
            "add-test-source",
            "attach-artifact",
            "help",
            "parse-version",
            "regex-property",
            "reserve-network-port",
            "timestamp-property",
        ],
        "versions-maven-plugin" => &[
            "display-dependency-updates",
            "display-plugin-updates",
            "display-property-updates",
            "help",
            "set",
            "update-parent",
            "update-properties",
            "use-latest-releases",
        ],
        "kotlin-maven-plugin" => &["compile", "help", "kapt", "test-compile", "test-kapt"],
        "flatten-maven-plugin" => &["clean", "flatten", "help"],
        "native-maven-plugin" => {
            &["add-reachability-metadata", "compile", "compile-no-fork", "generate-metadata", "help", "test"]
        }
        _ => &[],
    }
}
