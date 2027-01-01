//! Syncing Maven projects.

use super::{SyncOptions, SyncProgress, command_line, read_cache, run, write_cache};
use crate::maven::MavenModel;
use crate::maven::model::{MavenDependency, MavenPlugin};
use crate::sync::errors::{error_summary, truncation_note};
use crate::sync::gradle::{hash_contents, installed_settings};
use crate::{maven, process};
use ide_core::maven_config::MavenConfig;
use ide_core::{CancellationToken, IdeResult};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct CachedMavenProject {
    pub(super) key: String,
    #[serde(default)]
    pub(super) pom: Option<String>,
    pub(super) plugins: Vec<MavenPlugin>,
    /// Effective direct dependencies, with transitive ones when `dependency:tree` ran.
    pub(super) dependencies: Vec<MavenDependency>,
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct CachedMissingPom {
    #[serde(flatten)]
    pub(super) pom: MissingPom,
    /// Where the local repository keeps the artifact itself, which can be published without a POM.
    pub(super) file: PathBuf,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct MavenCache {
    /// Bumped whenever what the cache holds stops matching what the model would be
    /// built as now (plugin goals read from a descriptor, say): an older cache is
    /// dropped instead of shadowing the model.
    #[serde(default)]
    pub(super) version: u32,
    pub(super) hash: String,
    pub(super) at_ms: f64,
    pub(super) error: Option<String>,
    pub(super) projects: Vec<CachedMavenProject>,
    #[serde(default)]
    pub(super) missing_poms: Vec<CachedMissingPom>,
    /// The trees list omitted occurrences (`-Dverbose`); older caches are reloaded.
    #[serde(default)]
    pub(super) verbose: bool,
    /// [`MavenModel::jdk_activations`] of the sync; `None` in caches from before they were recorded.
    #[serde(default)]
    pub(super) jdk_activations: Option<BTreeSet<String>>,
    /// Hash of the `.mvn` option files of the sync; `None` in caches from before they were hashed.
    #[serde(default)]
    pub(super) option_hash: Option<String>,
}

pub(super) const MAVEN_CACHE: &str = "maven.json";

pub(super) const MAVEN_CACHE_VERSION: u32 = 1;

/// The goals that read the effective POM into `effective` and the verbose dependency trees;
/// `repo` is the local repository the build resolves from and `maven` the version of the Maven
/// that runs them, when known. Both goals name their plugin by coordinates: offline, a prefix
/// resolves only from group metadata the repository may lack. The tree uses a pinned
/// `maven-dependency-plugin` whose `-Dverbose` lists the occurrences Maven omitted (conflicts,
/// duplicates; dropped in 3.0, back since 3.2), the newest that `maven` can load; offline it is
/// used only when an earlier sync downloaded it, otherwise the newest compatible version in the
/// local repository is. Offline without a cached compatible 3.x `maven-help-plugin`,
/// `effective-pom` is skipped so `mvn -o` still resolves the dependency tree instead of failing
/// to download the help plugin.
pub(super) fn maven_sync_goals(
    effective: &Path,
    offline: bool,
    repo: Option<&Path>,
    maven: Option<maven::MavenVersion>,
) -> Vec<String> {
    let version = maven::pinned_plugin("maven-dependency-plugin", maven);
    let jar =
        format!("org/apache/maven/plugins/maven-dependency-plugin/{version}/maven-dependency-plugin-{version}.jar");
    let pinned = !offline || repo.is_some_and(|repo| repo.join(jar).is_file());
    let tree = if pinned {
        format!("org.apache.maven.plugins:maven-dependency-plugin:{version}:tree")
    } else {
        repo.and_then(|repo| maven::newest_local_plugin(repo, "maven-dependency-plugin", 2, maven)).map_or_else(
            || "dependency:tree".to_owned(),
            |v| format!("org.apache.maven.plugins:maven-dependency-plugin:{v}:tree"),
        )
    };
    let has_help =
        !offline || repo.is_some_and(|repo| maven::newest_local_plugin(repo, "maven-help-plugin", 3, maven).is_some());
    let mut goals = Vec::with_capacity(4);
    if has_help {
        goals.push(maven::plugin_goal("help:effective-pom", repo, maven));
        goals.push(format!("-Doutput={}", effective.to_string_lossy()));
    }
    goals.push(tree);
    goals.push("-Dverbose".into());
    goals
}

/// The settings' Maven options for the sync runs: the thread count (`-T`, also
/// `--threads`) is left out, because the sync pins its own `-T1` — its console
/// output is parsed as one stream, which a parallel build interleaves.
pub(super) fn sync_maven_options(options: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(options.len());
    let mut args = options.iter();
    while let Some(arg) = args.next() {
        if arg == "-T" || arg == "--threads" {
            args.next(); // the count itself
        } else if (arg.starts_with("-T") && arg.len() > 2) || arg.starts_with("--threads=") {
            // `--threads=4` / `-T4`: the count is part of the argument.
        } else {
            out.push(arg.clone());
        }
    }
    out
}

/// FNV-1a over the paths and contents of `files` (missing files count as empty).
pub(super) fn hash_files(files: &[PathBuf]) -> String {
    hash_contents(files, |f| std::fs::read(f).unwrap_or_default())
}

/// The local repository of the Maven run `command` in `dir`, as Maven chooses it. `None` when that
/// can't be told.
fn run_repository(root: &Path, dir: &Path, command: &str, options: &SyncOptions) -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    let var =
        |name: &str| options.env.get(name).map(Into::into).or_else(|| ide_core::process::host_var_os_in(dir, name));
    let config = MavenConfig::file(dir);
    let files = [&config, &config.with_file_name("jvm.config")].map(|f| std::fs::read_to_string(f).unwrap_or_default());
    let [opts, args] = ["MAVEN_OPTS", "MAVEN_ARGS"].map(|v| var(v).unwrap_or_default().to_string_lossy().into_owned());
    let written = [files.join("\n"), opts, args.clone()].join("\n");
    // `maven.repo.local.tail` and `.head` add a repository.
    if written.contains("maven.repo.local.") {
        return None;
    }
    if let Some(repo) = ide_core::maven_config::local_repository_option(&options.maven_options) {
        return Some(PathBuf::from(repo));
    }
    if let Some(repo) = MavenConfig::local_repository_in(dir, &home, var) {
        return Some(repo);
    }
    let has = |text: &str, names: [&str; 2]| text.split_whitespace().any(|w| names.iter().any(|n| w.starts_with(n)));
    if written.contains("maven.repo.local")
        || has(&written, ["-gs", "--global-settings"])
        || has(&args, ["-s", "--settings"])
    {
        return None;
    }
    // A relative file in Settings is in the folder that is open.
    let base = if options.maven_settings.user_settings.trim().is_empty() { dir } else { root };
    let mut settings = Vec::from_iter(maven::user_settings_file(base, &options.maven_settings));
    settings.extend(installed_settings(&process::program_path(command, &options.env, dir)));
    let named = settings.iter().find_map(|file| maven::local_repository_of(file));
    Some(named.unwrap_or_else(|| home.join(".m2/repository")))
}

/// The dependencies the projects in `trees` use whose POM a run that printed `text` didn't find.
/// `name` names a project by its key, `None` for one that is left out. Maven notes a failed lookup in
/// the local repository it uses: without that note `repo` can be another one, and the artifact can be
/// in the one it used.
pub(super) fn missing_poms(
    text: &str,
    trees: &[(String, Vec<MavenDependency>)],
    repo: &Path,
    name: impl Fn(&str) -> Option<String>,
) -> Vec<CachedMissingPom> {
    // `[WARNING] The POM for g:a:jar:1 is missing, no dependency information available`
    let warned: HashSet<String> = text
        .lines()
        .filter_map(|line| line.strip_prefix("[WARNING] The POM for ")?.split_once(" is missing"))
        .filter_map(|(artifact, _)| {
            let (group, rest) = artifact.split_once(':')?;
            Some(format!("{group}:{}:{}", rest.split(':').next()?, rest.rsplit(':').next()?))
        })
        .collect();
    let mut missing: Vec<CachedMissingPom> = Vec::new();
    if warned.is_empty() {
        return missing;
    }
    let file = |dep: &MavenDependency, kind: &str, classifier: Option<&str>| {
        maven::artifact_file(repo, &dep.group_id, &dep.artifact_id, dep.version.as_deref()?, kind, classifier)
    };
    for (key, tree) in trees {
        let Some(module) = name(key) else { continue };
        let mut pending: Vec<_> = tree.iter().rev().collect();
        while let Some(dep) = pending.pop() {
            pending.extend(dep.children.iter().rev());
            let dependency = coordinates(dep);
            if !dep.resolved() || !warned.contains(&dependency) {
                continue;
            }
            if !file(dep, "pom.lastUpdated", None).is_some_and(|note| note.is_file()) {
                continue;
            }
            // Their files have another extension than `artifact_file` gives.
            if matches!(dep.kind.as_str(), "ejb-client" | "java-source" | "javadoc") {
                continue;
            }
            let Some(file) = file(dep, &dep.kind, dep.classifier.as_deref()) else { continue };
            // Artifacts of one POM (`jar`, `tests`) are downloaded one by one.
            if let Some(known) = missing.iter_mut().find(|m| m.pom.dependency == dependency && m.file == file) {
                if !known.pom.modules.contains(&module) {
                    known.pom.modules.push(module.clone());
                }
                continue;
            }
            missing.push(CachedMissingPom { pom: MissingPom { dependency, modules: vec![module.clone()] }, file });
        }
    }
    missing
}

/// Leaves out the missing POMs of the model's own projects: one that was never installed is read
/// from its sources. A version with an unknown `${…}` can be any.
pub fn drop_own_missing_poms(model: &mut MavenModel) {
    let projects = &model.projects;
    model.missing_poms.retain(|missing| {
        !projects.iter().any(|p| {
            missing
                .dependency
                .rsplit_once(':')
                .is_some_and(|(key, version)| key == p.key() && (version == p.version || p.version.contains("${")))
        })
    });
}

/// `text` without the user names and passwords of its URLs.
fn without_credentials(text: &str) -> String {
    let mut parts = text.split("://");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let url = part.split(|c: char| c.is_whitespace()).next().unwrap_or_default();
        out.push_str("://");
        out.push_str(&part[url.rfind('@').map_or(0, |at| at + 1)..]);
    }
    out
}

fn coordinates(dep: &MavenDependency) -> String {
    format!("{}:{}:{}", dep.group_id, dep.artifact_id, dep.version.as_deref().unwrap_or("?"))
}

pub(super) fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

/// Merges the cached effective build into `model`.
pub fn apply_maven_cache(root: &Path, cache_dir: &Path, model: &mut MavenModel) {
    let Some(cache) = read_cache::<MavenCache>(cache_dir, MAVEN_CACHE) else { return };
    if cache.version != MAVEN_CACHE_VERSION {
        return; // built by an older IDE: what it holds no longer matches the model
    }
    model.synced_at = Some(cache.at_ms);
    model.sync_error = cache.error.as_deref().map(without_credentials);
    // Checked now: the Java language server can have downloaded the artifact since.
    model.missing_poms = cache.missing_poms.into_iter().filter(|m| !m.file.is_file()).map(|m| m.pom).collect();
    drop_own_missing_poms(model);
    // Keep an older cache usable, but include it in the next workspace reload until options are hashed.
    model.untracked_inputs |= cache.option_hash.is_none();
    // Another JDK can switch profiles of the same build files.
    let changed = cache.hash != hash_files(&maven::build_files(root, model))
        || cache.jdk_activations.is_some_and(|jdks| jdks != model.jdk_activations)
        || cache.option_hash.is_some_and(|hash| hash != hash_files(&model.option_files));
    model.stale = !cache.verbose || changed;
    // A cache older than the current build files: its effective-POM plugins and
    // resolved dependencies would hide what the POMs declare now (a just added
    // dependency never appears). The static parse stays until Reload.
    if changed {
        return;
    }
    for p in &mut model.projects {
        let key = p.key();
        if let Some(c) = cache.projects.iter().find(|c| c.key == key && c.pom.as_ref().is_none_or(|pom| pom == &p.pom))
        {
            if !c.plugins.is_empty() {
                p.plugins = c.plugins.clone();
            }
            p.dependencies = c.dependencies.clone();
        }
    }
}

/// `[INFO] Building core 1.0-SNAPSHOT   [2/3]` → ("core 1.0-SNAPSHOT", 2, 3).
pub(crate) fn maven_building(line: &str) -> Option<(String, u32, u32)> {
    let body = line.strip_prefix("[INFO] Building ")?;
    let open = body.rfind('[')?;
    let (n, m) = body[open + 1..].trim_end_matches(']').split_once('/')?;
    Some((body[..open].trim().to_owned(), n.trim().parse().ok()?, m.trim().parse().ok()?))
}

/// Runs Maven on every top-level project and caches effective plugins and dependency trees.
pub fn sync_maven(
    root: &Path,
    cache_dir: &Path,
    options: &SyncOptions,
    cancel: &CancellationToken,
    progress: &dyn Fn(SyncProgress),
) -> IdeResult<()> {
    sync_maven_skipping(root, cache_dir, options, cancel, progress, |_| false)
}

/// Sync with the same discovery exclusions as the project model.
pub fn sync_maven_skipping(
    root: &Path,
    cache_dir: &Path,
    options: &SyncOptions,
    cancel: &CancellationToken,
    progress: &dyn Fn(SyncProgress),
    skip_dir: impl Fn(&Path) -> bool,
) -> IdeResult<()> {
    let activation = crate::maven::model::activation::ProfileActivation::new(
        root,
        &options.maven_settings,
        &options.profiles,
        options.jdk_version,
    );
    let linked = &options.maven_settings.linked_projects;
    let poms = maven::project_poms(root, linked, skip_dir);
    let mut model = maven::load_from_poms(root, maven::default_local_repo(), &activation, linked, poms);
    crate::maven::linked::UnlinkedProjects::from_model(&model, &options.maven_settings).filter(&mut model);
    std::fs::create_dir_all(cache_dir)?;
    let mut cache = MavenCache {
        version: MAVEN_CACHE_VERSION,
        hash: hash_files(&maven::build_files(root, &model)),
        verbose: true,
        jdk_activations: Some(model.jdk_activations.clone()),
        option_hash: Some(hash_files(&model.option_files)),
        ..MavenCache::default()
    };
    // Where the build resolves its jars, and therefore where the plugin goals are read from.
    let repo = maven::local_repository_for(&options.maven_options);
    let mut errors: Vec<String> = Vec::new();
    for (n, top) in model.projects.iter().filter(|p| !p.aggregated).enumerate() {
        let effective = cache_dir.join(format!("effective-pom-{n}.xml"));
        let _ = std::fs::remove_file(&effective);
        let command = options.maven_command.as_deref().unwrap_or(&top.command);
        // `-T1` keeps mvnd serial: its default parallel build interleaves the
        // `dependency:tree` output of concurrent modules, which the sync parses
        // as one stream. Plain mvn is serial already, and its multi-threaded
        // builder crashes on `-T1` with some plugin sets (NPE in
        // MultiThreadedBuilder, issue #9099) — so only the daemon gets the flag.
        let mut args: Vec<String> = vec!["-B".into(), "-fae".into(), "-Dstyle.color=never".into()];
        if maven::is_mvnd_command(command) {
            args.push("-T1".into());
        }
        args.push(maven::LOCAL_REPO_TRACKING_ARG.into());
        args.extend(top.pom_args().into_iter().flatten().map(str::to_owned));
        args.extend(sync_maven_options(&options.maven_options));
        if options.offline {
            args.push("-o".into());
        }
        if !options.profiles.is_empty() {
            args.push(format!("-P{}", options.profiles.join(",")));
        }
        args.extend(maven_sync_goals(&effective, options.offline, repo.as_deref(), maven::maven_version(command)));
        progress(SyncProgress::step(format!("Reading {}", top.display_name), None));
        progress(SyncProgress::line(command_line(command, &args)));
        let out = run(command, &args, &root.join(&top.dir), &options.env, cancel, |line| {
            progress(SyncProgress::line(line));
            if let Some((name, i, total)) = maven_building(line) {
                let fraction = (i.saturating_sub(1) as f32 / total.max(1) as f32).min(1.0);
                progress(SyncProgress::step(format!("Building model of {name}"), Some(fraction)));
            } else if let Some(url) =
                line.strip_prefix("Downloading from ").and_then(|l| l.split_once(": ")).map(|(_, u)| u)
            {
                progress(SyncProgress::step(format!("Downloading {}", url.rsplit('/').next().unwrap_or(url)), None));
            }
        })?;
        let effective_projects = std::fs::read_to_string(&effective)
            .map(|t| maven::parse_effective_pom_in(&t, repo.as_deref()))
            .unwrap_or_default();
        let trees = maven::parse_dependency_tree(&out.text);
        let members: HashMap<_, _> =
            maven::reactor_projects(&model, top).into_iter().map(|project| (project.key(), &project.pom)).collect();
        let start = cache.projects.len();
        for (key, plugins, deps) in effective_projects {
            let Some(pom) = members.get(&key) else { continue };
            let dependencies = trees.iter().find(|(k, _)| *k == key).map(|(_, t)| t.clone()).unwrap_or(deps);
            cache.projects.push(CachedMavenProject { key, pom: Some((*pom).clone()), plugins, dependencies });
        }
        if let Some(repo) = run_repository(root, &root.join(&top.dir), command, options) {
            cache.missing_poms.extend(missing_poms(&out.text, &trees, &repo, |key| {
                let own = model.projects.iter().find(|p| members.get(key).is_some_and(|pom| **pom == p.pom))?;
                Some(own.display_name.clone())
            }));
        }
        // Modules whose effective POM could not be written still get their tree.
        for (key, tree) in trees {
            let Some(pom) = members.get(&key) else { continue };
            if !cache.projects[start..].iter().any(|c| c.key == key) {
                cache.projects.push(CachedMavenProject {
                    key,
                    pom: Some((*pom).clone()),
                    plugins: Vec::new(),
                    dependencies: tree,
                });
            }
        }
        if !out.success {
            errors.push(error_summary(&out));
        } else if let Some(note) = truncation_note(&out) {
            errors.push(note);
        }
    }
    cache.at_ms = now_ms();
    cache.error = (!errors.is_empty()).then(|| errors.join("\n"));
    write_cache(cache_dir, MAVEN_CACHE, &cache)
}
