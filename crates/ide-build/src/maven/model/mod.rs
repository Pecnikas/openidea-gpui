//! The effective model of a reactor: its projects, plugins and dependencies.

pub(crate) mod activation;
pub(super) mod raw;
pub(super) mod resolver;

use super::{MavenModel, MavenProject};
use crate::maven::goals::{descriptor_goals, goal_prefix, known_goals};
use crate::maven::linked::{linked_identities, project_rel};
use crate::maven::pom::goto::module_pom;
use crate::maven::reactor::{MAX_PROJECTS, project_poms, wrapper};
use crate::maven::settings::default_local_repo;
use crate::xml;
use crate::xml::Element;
use activation::{Env, ProfileActivation};
use ide_core::maven_config::interpolate;
use raw::{RawDep, RawPlugin};
use resolver::{MAX_PARENT_DEPTH, Resolver};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Non-Java JVM compiler configuration statically inferred from a Maven POM and its parent chain.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NonJavaCompilers {
    pub kotlin: bool,
    pub groovy: bool,
    pub scala: bool,
    /// Parent POMs were unreadable, build/core extensions are present, `maven-compiler-plugin`
    /// uses a non-`javac` `<compilerId>`, or packaging is non-standard: treat any non-Java
    /// source extension conservatively as compiled.
    pub unknown: bool,
}

impl NonJavaCompilers {
    pub(crate) const fn all() -> Self {
        Self { kotlin: true, groovy: true, scala: true, unknown: true }
    }

    pub(crate) const fn any(self) -> bool {
        self.kotlin || self.groovy || self.scala || self.unknown
    }

    pub(crate) fn matches_ext(self, ext: &str) -> bool {
        if self.unknown {
            matches!(ext, "kt" | "groovy" | "scala")
        } else {
            (self.kotlin && ext == "kt") || (self.groovy && ext == "groovy") || (self.scala && ext == "scala")
        }
    }

    pub(crate) fn record_plugin(&mut self, group_id: &str, artifact_id: &str) {
        let g = group_id.to_ascii_lowercase();
        let a = artifact_id.to_ascii_lowercase();
        if g.contains("kotlin") || a.contains("kotlin") {
            self.kotlin = true;
        }
        if g.contains("groovy") || a.contains("groovy") || g.contains("gmaven") || a.contains("gmaven") {
            self.groovy = true;
        }
        if g.contains("scala") || a.contains("scala") || a.contains("scalor") || a.contains("sbt-compiler") {
            self.scala = true;
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MavenPlugin {
    pub group_id: String,
    pub artifact_id: String,
    pub version: Option<String>,
    /// Goal prefix (`clean`, `spring-boot`): goals run as `<prefix>:<goal>`.
    pub prefix: String,
    /// Sorted goal names.
    pub goals: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MavenDependency {
    pub group_id: String,
    pub artifact_id: String,
    pub version: Option<String>,
    /// `jar`, `pom`, `test-jar`…
    #[serde(rename = "type")]
    pub kind: String,
    pub classifier: Option<String>,
    pub scope: String,
    pub optional: bool,
    /// Transitive dependencies (only after a sync).
    pub children: Vec<MavenDependency>,
    /// Why Maven left this occurrence out of the resolved graph (`dependency:tree -Dverbose`).
    #[serde(default)]
    #[specta(optional)]
    pub omitted: Option<Omission>,
    /// The version that won when `omitted` is `Conflict`.
    #[serde(default)]
    #[specta(optional)]
    pub conflict_with: Option<String>,
    /// The version requested before `<dependencyManagement>` replaced it.
    #[serde(default)]
    #[specta(optional)]
    pub managed_from: Option<String>,
}

impl MavenDependency {
    /// Part of the resolved graph (not a verbose-tree placeholder for an omitted occurrence).
    pub fn resolved(&self) -> bool {
        self.omitted.is_none()
    }
}

/// Where the local repository `repo` keeps an artifact, whether it is there or not.
pub fn artifact_file(
    repo: &Path,
    group: &str,
    artifact: &str,
    version: &str,
    kind: &str,
    classifier: Option<&str>,
) -> Option<PathBuf> {
    if group.is_empty() || artifact.is_empty() || version.is_empty() {
        return None;
    }
    let (ext, effective_classifier) = match kind {
        "" | "jar" | "bundle" | "maven-plugin" | "ejb" | "eclipse-plugin" => ("jar", classifier),
        "test-jar" => ("jar", classifier.or(Some("tests"))),
        other => (other, classifier),
    };
    let mut path = repo.to_path_buf();
    for seg in group.split('.') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains(['/', '\\', '\0']) {
            return None;
        }
        path.push(seg);
    }
    if artifact == "." || artifact == ".." || version == "." || version == ".." {
        return None;
    }
    path.push(artifact);
    path.push(version);
    let file_name = match effective_classifier.filter(|c| !c.is_empty()) {
        Some(c) => format!("{artifact}-{version}-{c}.{ext}"),
        None => format!("{artifact}-{version}.{ext}"),
    };
    path.push(file_name);
    Some(path)
}

/// Why a dependency occurrence is not part of the resolved graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Omission {
    /// Another occurrence of the same version is nearer the root.
    Duplicate,
    /// Another version is nearer the root (or declared first) and wins.
    Conflict,
    /// The artifact depends on itself through this path.
    Cycle,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MavenProfile {
    /// Owning project folder when displayed in a workspace.
    #[specta(optional)]
    pub project_root: Option<String>,
    pub id: String,
    /// On unless the Maven tool window turns it off: `activeByDefault` while no other profile of
    /// its POM is on, its `<activation>` holds, or `.mvn/maven.config`, Settings or `settings.xml`
    /// turn it on. Unticking such a profile passes `-P !id`.
    pub active_by_default: bool,
}

/// Files and source/resource trees consumed by a launch build. Unresolved custom
/// roots disable reuse rather than silently omitting an input.
pub(crate) fn launch_inputs(
    root: &Path,
    projects: &[&MavenProject],
    local_repo: Option<PathBuf>,
) -> Option<Vec<PathBuf>> {
    project_inputs(root, projects, local_repo, true)
}

/// The POM chains (with imported BOMs) of `projects` and the files their profiles activate
/// on: what Maven's model of them is built from, without their sources.
pub(crate) fn model_inputs(
    root: &Path,
    projects: &[&MavenProject],
    local_repo: Option<PathBuf>,
) -> Option<Vec<PathBuf>> {
    project_inputs(root, projects, local_repo, false)
}

fn project_inputs(
    root: &Path,
    projects: &[&MavenProject],
    local_repo: Option<PathBuf>,
    sources: bool,
) -> Option<Vec<PathBuf>> {
    fn roots(el: &Element, parent: &str, dir: &Path, sources: bool, out: &mut Vec<PathBuf>) -> Option<()> {
        let input =
            matches!(el.name.as_str(), "sourceDirectory" | "testSourceDirectory" | "sourceDir" | "testSourceDir")
                || (matches!(parent, "sources" | "sourceDirs" | "testSources" | "testSourceDirs")
                    && matches!(el.name.as_str(), "source" | "sourceDir" | "testSourceDir"))
                || (matches!(parent, "resource" | "testResource" | "source" | "testSource") && el.name == "directory")
                || (parent == "filters" && el.name == "filter");
        // Profile activation may depend on the presence of an otherwise unrelated file.
        let activation = parent == "file" && matches!(el.name.as_str(), "exists" | "missing");
        let input = input && sources;
        if input || activation {
            // A source root under Maven's build directory is generated by the build itself.
            // Skip it without resolving the property: `<build><directory>` may be custom, and
            // hashing its rewritten files would make every launch look changed.
            if !(input && el.text.contains("${project.build.directory}")) {
                // `user.home` is machine-level, not overridable by project settings, and
                // profile activation resolves it the same way, so expand it like `${basedir}`.
                // Other properties can be overridden by -D, profiles or settings. Without
                // Maven's effective model, leave them unresolved to conservatively disable reuse.
                let mut value = el
                    .text
                    .trim()
                    .replace("${project.basedir}", &dir.to_string_lossy())
                    .replace("${basedir}", &dir.to_string_lossy());
                if value.contains("${user.home}") {
                    let home = dirs::home_dir()?;
                    value = value.replace("${user.home}", &home.to_string_lossy());
                }
                if value.contains("${") {
                    return None;
                }
                if !value.is_empty() {
                    let path = dir.join(value);
                    // Conventional generated sources under target are also build outputs.
                    if !(input && path.starts_with(dir.join("target"))) {
                        out.push(path);
                    }
                }
            }
        }
        for child in &el.children {
            roots(child, &el.name, dir, sources, out)?;
        }
        Some(())
    }
    let mut resolver = Resolver::new(local_repo.or_else(default_local_repo), ProfileActivation::default());
    let mut out = Vec::new();
    for project in projects {
        let dir = root.join(&project.dir);
        // Include all conventional language/resource roots, including nonstandard files under src.
        if sources {
            out.push(dir.join("src"));
        }
        let pom = root.join(&project.pom);
        resolver.context(&pom, &dir, &project.packaging, 0);
        let mut path = pom;
        let mut seen = HashSet::new();
        loop {
            let canonical = dunce::canonicalize(&path).ok()?;
            if !seen.insert(canonical) || seen.len() > MAX_PARENT_DEPTH {
                return None;
            }
            out.push(path.clone());
            let text = xml::read_text(&path)?;
            roots(&xml::parse(&text)?, "", &dir, sources, &mut out)?;
            let raw = resolver.pom(&path)?;
            let Some(parent) = raw.parent else { break };
            path = resolver.parent_path(path.parent()?, &parent)?;
        }
    }
    // Also track imported BOMs read while resolving inheritance.
    out.extend(resolver.poms.into_keys());
    out.sort();
    out.dedup();
    Some(out)
}

/// Plugins Maven binds to the default lifecycle of `packaging` (plus clean and site).
fn lifecycle_plugins(packaging: &str) -> &'static [&'static str] {
    match packaging {
        "pom" => &["maven-clean-plugin", "maven-install-plugin", "maven-deploy-plugin", "maven-site-plugin"],
        "war" => &[
            "maven-clean-plugin",
            "maven-resources-plugin",
            "maven-compiler-plugin",
            "maven-surefire-plugin",
            "maven-war-plugin",
            "maven-install-plugin",
            "maven-deploy-plugin",
            "maven-site-plugin",
        ],
        "maven-plugin" => &[
            "maven-clean-plugin",
            "maven-resources-plugin",
            "maven-compiler-plugin",
            "maven-plugin-plugin",
            "maven-surefire-plugin",
            "maven-jar-plugin",
            "maven-install-plugin",
            "maven-deploy-plugin",
            "maven-site-plugin",
        ],
        _ => &[
            "maven-clean-plugin",
            "maven-resources-plugin",
            "maven-compiler-plugin",
            "maven-surefire-plugin",
            "maven-jar-plugin",
            "maven-install-plugin",
            "maven-deploy-plugin",
            "maven-site-plugin",
        ],
    }
}

/// A plugin as shown in the tree: the goals its jar declares, the ones known by name for
/// the common plugins, and the ones the project binds in `<executions>`, sorted. IDEA lists
/// a plugin's goals the same way, which is why a plugin outside the table (checkstyle, say)
/// still shows every goal it offers instead of only the bound one.
pub(crate) fn plugin(
    group_id: &str,
    artifact_id: &str,
    version: Option<String>,
    goals: &[String],
    local_repo: Option<&Path>,
) -> MavenPlugin {
    let mut all: Vec<String> = known_goals(artifact_id).iter().map(|g| (*g).to_owned()).collect();
    let repo = local_repo.map(Path::to_path_buf).or_else(default_local_repo);
    // An unresolved `${…}` version names no jar: the table and the bound goals stand in.
    if let (Some(repo), Some(version)) = (repo.as_deref(), version.as_deref().filter(|v| !v.contains("${"))) {
        for g in descriptor_goals(repo, group_id, artifact_id, version) {
            if !all.contains(&g) {
                all.push(g);
            }
        }
    }
    for g in goals {
        if !all.contains(g) {
            all.push(g.clone());
        }
    }
    all.sort();
    MavenPlugin {
        group_id: group_id.to_owned(),
        artifact_id: artifact_id.to_owned(),
        version,
        prefix: goal_prefix(artifact_id),
        goals: all,
    }
}

pub(super) fn java_version(v: &str) -> Option<u32> {
    let v = v.trim();
    let mut parts = v.split('.');
    let first: u32 = parts.next()?.trim().parse().ok()?;
    if first == 1 { parts.next()?.trim().parse().ok() } else { Some(first) }
}

/// Reads every Maven project under `root` from its POMs (no Maven run).
pub fn load(root: &Path) -> MavenModel {
    load_with_repo(root, default_local_repo())
}

/// [`load`] with the POMs `settings` link (Add Maven Projects).
pub fn load_linked(root: &Path, settings: &ide_core::settings::MavenSettings) -> MavenModel {
    load_linked_skipping(root, settings, |_| false)
}

/// As in the tool window, exclusions apply only to automatic discovery.
pub fn load_linked_skipping(
    root: &Path,
    settings: &ide_core::settings::MavenSettings,
    skip_dir: impl Fn(&Path) -> bool,
) -> MavenModel {
    let activation = ProfileActivation::new(root, settings, &[], None);
    let poms = project_poms(root, &settings.linked_projects, skip_dir);
    load_from_poms(root, default_local_repo(), &activation, &settings.linked_projects, poms)
}

pub(crate) fn load_with_repo(root: &Path, local_repo: Option<PathBuf>) -> MavenModel {
    load_with(root, local_repo, &[])
}

/// Maven `<activation><jdk>` matching for the forms used by real POMs: exact/prefix
/// (`21`, `1.8`), negation (`!21`) and major-version ranges (`[17,)`).
pub(super) fn jdk_matches(spec: &str, jdk_version: Option<u32>) -> bool {
    let Some(jdk) = jdk_version else { return false };
    let spec = spec.trim();
    match spec.strip_prefix('!') {
        Some(spec) => !jdk_term_matches(spec.trim(), jdk),
        None => jdk_term_matches(spec, jdk),
    }
}

fn jdk_term_matches(term: &str, jdk: u32) -> bool {
    let term = term.trim();
    if let Some(range) = term.strip_prefix('[').or_else(|| term.strip_prefix('('))
        && let Some((lower, upper)) = range.split_once(',')
    {
        let lower = lower.trim().trim_end_matches([']', ')']);
        let upper = upper.trim().trim_end_matches([']', ')']);
        let lower_ok = lower.is_empty()
            || java_version(lower).is_some_and(|v| if term.starts_with('[') { jdk >= v } else { jdk > v });
        let upper_ok = upper.is_empty()
            || java_version(upper).is_some_and(|v| if term.ends_with(']') { jdk <= v } else { jdk < v });
        return lower_ok && upper_ok;
    }
    java_version(term).is_some_and(|v| v == jdk)
}

pub(crate) fn load_with(root: &Path, local_repo: Option<PathBuf>, profiles: &[String]) -> MavenModel {
    load_with_linked(root, local_repo, profiles, &[])
}

/// The model with the chosen `profiles` (`-P` entries; `!id` deactivates: their modules,
/// dependencies and properties are part of the model, those turned off are not) and the
/// `linked` POMs (Add Maven Projects): builds that no reactor lists, shown as independent
/// top-level projects, including a `pom.xml` outside the opened root. A linked POM that
/// turns out to be a module of the root reactor stays that module. The same canonical file
/// is loaded once, so a cycle or a second spelling does not duplicate it or edit either POM.
pub fn load_with_linked(
    root: &Path,
    local_repo: Option<PathBuf>,
    profiles: &[String],
    linked: &[String],
) -> MavenModel {
    load_with_linked_jdk(root, local_repo, profiles, None, linked)
}

/// [`load_with_linked`] with the JDK Maven runs on, so `<activation><jdk>`
/// profiles contribute the same modules, properties and management as the build.
pub fn load_with_linked_jdk(
    root: &Path,
    local_repo: Option<PathBuf>,
    profiles: &[String],
    jdk_version: Option<u32>,
    linked: &[String],
) -> MavenModel {
    let activation = ProfileActivation { profiles: profiles.to_vec(), choices: Vec::new(), jdk: jdk_version };
    load_with_activation(root, local_repo, &activation, linked)
}

/// [`load_with_linked`] with the profiles Maven turns on as it would build the projects: those
/// `activation` and `.mvn/maven.config` choose, and those whose conditions hold.
pub fn load_with_activation(
    root: &Path,
    local_repo: Option<PathBuf>,
    activation: &ProfileActivation,
    linked: &[String],
) -> MavenModel {
    load_from_poms(root, local_repo, activation, linked, project_poms(root, linked, |_| false))
}

pub(crate) fn load_from_poms(
    root: &Path,
    local_repo: Option<PathBuf>,
    activation: &ProfileActivation,
    linked: &[String],
    tops: Vec<PathBuf>,
) -> MavenModel {
    load_resolving(&mut Resolver::new(local_repo, activation.clone()), root, linked, tops)
}

pub(super) fn load_resolving(
    resolver: &mut Resolver,
    root: &Path,
    linked: &[String],
    tops: Vec<PathBuf>,
) -> MavenModel {
    let mut model = MavenModel::default();
    // Canonical POM → its project, for a module listed again by a later aggregator.
    let mut seen: HashMap<PathBuf, Option<usize>> = HashMap::new();
    let canonical_root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let linked_ids = linked_identities(&canonical_root, linked);
    // Each project's POM as the model reaches it, which is how the parent chains spell it.
    let mut project_paths: HashMap<PathBuf, String> = HashMap::new();
    // (pom, aggregated); the root reactor and its modules come before linked POMs.
    // (pom, listed by): a module carries the top-level project its chain started from and
    // whether the aggregator listing it lies inside the opened root.
    let mut stack: Vec<(PathBuf, Option<(usize, bool)>)> = tops.into_iter().rev().map(|p| (p, None)).collect();
    while let Some((path, listed_by)) = stack.pop() {
        let aggregated = listed_by.is_some();
        if model.projects.len() >= MAX_PROJECTS {
            break;
        }
        let canonical = dunce::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if let Some(known) = seen.get(&canonical) {
            // Found as a top-level POM first, then listed by an aggregator elsewhere
            // (`<module>../</module>` of `parent/pom.xml`): it is that aggregator's module.
            // Not when the chain leads back to where it started (a cycle), and not for an
            // aggregator outside the opened root: a linked sibling does not take it over.
            if let (Some(known), Some((origin, true))) = (*known, listed_by)
                && known != origin
            {
                model.projects[known].aggregated = true;
            }
            continue;
        }
        seen.insert(canonical.clone(), None);
        let Some(pom) = resolver.pom(&path) else { continue };
        let dir = path.parent().unwrap_or(root).to_path_buf();
        let dir_canon = dunce::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        let ctx = resolver.context(&path, &dir, pom.packaging(), 0);
        let props = resolver.properties_for(&pom, &ctx, &dir);
        let i = |s: &str| interpolate(s, &props);

        let mut module_names: Vec<String> = pom.modules.clone();
        for p in resolver.active(&pom, &dir, pom.packaging()) {
            module_names.extend(p.modules.iter().cloned());
        }
        let (_, config) = resolver.config(&dir);
        let env = Env { activation: &resolver.activation, config: &config, basedir: &dir, packaging: pom.packaging() };
        model.jdk_activations.extend(env.matching_jdks(&pom));
        let mut modules: Vec<PathBuf> = Vec::new();
        for m in module_names {
            let mp = module_pom(&dir, &i(&m));
            if mp.is_file() && !modules.contains(&mp) {
                modules.push(mp);
            }
        }

        let packaging = i(pom.packaging());
        let managed: HashMap<String, &RawDep> = if ctx.deps.is_empty() {
            HashMap::new()
        } else {
            ctx.managed.iter().map(|m| (m.resolved_key(&props), m)).collect()
        };
        let management = |d: &RawDep| managed.get(&d.resolved_key(&props));
        let scope = |d: &RawDep| {
            d.scope
                .as_deref()
                .or_else(|| management(d).and_then(|m| m.scope.as_deref()))
                .map(i)
                .unwrap_or_else(|| "compile".into())
        };
        let dependencies = ctx
            .deps
            .iter()
            .map(|d| MavenDependency {
                group_id: i(&d.group_id),
                artifact_id: i(&d.artifact_id),
                version: d.version.as_deref().or_else(|| management(d).and_then(|m| m.version.as_deref())).map(i),
                kind: d.kind.as_deref().map(i).unwrap_or_else(|| "jar".into()),
                classifier: d.classifier.as_deref().map(i),
                scope: scope(d),
                optional: d.optional.as_deref().is_some_and(|v| i(v).eq_ignore_ascii_case("true")),
                ..MavenDependency::default()
            })
            .collect();
        let system_paths: Vec<PathBuf> = ctx
            .deps
            .iter()
            .filter(|d| scope(d) == "system")
            .filter_map(|d| {
                let path = d.system_path.as_deref().or_else(|| management(d).and_then(|m| m.system_path.as_deref()))?;
                let path = i(path);
                // Rebuilt from its components: `${pom.basedir}/lib/x.jar` on Windows mixes `\\` and `/`.
                (!path.contains("${") && Path::new(&path).is_absolute())
                    .then(|| Path::new(&path).components().collect::<PathBuf>())
            })
            .collect();
        let maven_system_paths =
            ctx.inactive_system_deps || ctx.deps.iter().filter(|d| scope(d) == "system").count() > system_paths.len();

        let mut plugins: Vec<RawPlugin> = ctx.plugins.clone();
        for a in lifecycle_plugins(&packaging) {
            if !plugins.iter().any(|p| p.artifact_id == *a) {
                plugins.push(RawPlugin {
                    group_id: "org.apache.maven.plugins".into(),
                    artifact_id: (*a).into(),
                    ..RawPlugin::default()
                });
            }
        }
        let plugins: Vec<MavenPlugin> = plugins
            .iter()
            .map(|p| {
                let version = p
                    .version
                    .clone()
                    .or_else(|| ctx.managed_plugins.iter().find(|m| m.key() == p.key()).and_then(|m| m.version.clone()))
                    .map(|v| i(&v))
                    .filter(|v| !v.contains("${"));
                plugin(&i(&p.group_id), &i(&p.artifact_id), version, &p.goals, resolver.local_repo.as_deref())
            })
            .collect();

        // As maven-compiler-plugin hands it to javac: `release` wins over `source` and `target`, and
        // the plugin's configuration over the `maven.compiler.*` property it defaults to.
        let compiler = ctx.compiler.with_managed(&ctx.managed_compiler);
        let compiler_id = compiler.compiler_id.as_deref().map(|v| i(v).trim().to_owned()).filter(|v| !v.is_empty());
        let non_standard_packaging =
            !matches!(packaging.as_str(), "jar" | "war" | "ear" | "ejb" | "pom" | "maven-plugin" | "bundle");
        let mut non_java_compilers = NonJavaCompilers {
            unknown: ctx.parent_missing
                || ctx.has_extensions
                || non_standard_packaging
                || compiler_id.as_deref().is_some_and(|id| !id.eq_ignore_ascii_case("javac")),
            ..NonJavaCompilers::default()
        };
        for p in &plugins {
            non_java_compilers.record_plugin(&p.group_id, &p.artifact_id);
        }
        let mut levels = vec![
            compiler.release,
            props.get("maven.compiler.release").cloned(),
            compiler.source,
            props.get("maven.compiler.source").cloned(),
            compiler.target,
            props.get("maven.compiler.target").cloned(),
        ];
        // A profile turned on by whether some file exists reads a file the sync hash skips.
        model.untracked_inputs |= ctx.per_project;
        // `java.version` reaches the compiler only through a parent such as spring-boot-starter-parent,
        // which is unknown until it is in the local repository.
        if ctx.parent_missing {
            model.untracked_inputs = true;
            levels.push(props.get("java.version").cloned());
        }
        let jv = levels.into_iter().flatten().find_map(|v| java_version(&i(&v)));
        let source_encoding = props
            .get("project.build.sourceEncoding")
            .map(|v| i(v).trim().to_owned())
            .filter(|v| !v.is_empty() && !v.contains("${"));

        // The project can activate the profiles of its own POM and its ancestors'. One Maven
        // turns on by itself (its `<os>`, say) is unticked with an explicit `-P !id`: only that
        // keeps it out of the build (#8171).
        for (id, implicit) in &ctx.profiles {
            if let Some(existing) = model.profiles.iter_mut().find(|x| x.id == *id) {
                existing.active_by_default |= *implicit;
            } else {
                model.profiles.push(MavenProfile {
                    id: id.clone(),
                    active_by_default: *implicit,
                    ..Default::default()
                });
            }
        }
        let artifact_id = i(&pom.artifact_id);
        let module_ids: Vec<String> = modules
            .iter()
            .map(|m| {
                let canonical = dunce::canonicalize(m).unwrap_or_else(|_| m.clone());
                linked_ids.get(&canonical).cloned().unwrap_or_else(|| project_rel(&canonical_root, &canonical))
            })
            .collect();
        model.projects.push(MavenProject {
            project_root: None,
            pom: linked_ids.get(&canonical).cloned().unwrap_or_else(|| project_rel(&canonical_root, &canonical)),
            dir: project_rel(&canonical_root, &dir_canon),
            group_id: i(props.get("project.groupId").map(String::as_str).unwrap_or_default()),
            version: i(props.get("project.version").map(String::as_str).unwrap_or_default()),
            display_name: pom.name.as_deref().map(i).filter(|n| !n.is_empty()).unwrap_or_else(|| artifact_id.clone()),
            artifact_id,
            packaging,
            parent: pom.parent.as_ref().map(|p| format!("{}:{}:{}", p.group_id, p.artifact_id, i(&p.version))),
            modules: module_ids,
            aggregated,
            plugins,
            dependencies,
            system_paths,
            maven_system_paths,
            non_java_compilers: Some(non_java_compilers),
            profiles: ctx.profiles.iter().map(|(id, ..)| id.clone()).collect(),
            java_version: jv,
            source_encoding,
            command: wrapper(&canonical_root, &dir_canon),
            options: Vec::new(),
            env: BTreeMap::new(),
        });
        let index = model.projects.len() - 1;
        let pom_id = model.projects[index].pom.clone();
        project_paths.insert(crate::gradle::normalize(&path), pom_id.clone());
        let parents = resolver.maven_parents(&path);
        // Maven takes the parent above the chain from the local repository, which the sync hash skips.
        let top = parents.last().unwrap_or(&path).clone();
        model.untracked_inputs |= resolver.pom_ref(&top).is_some_and(|p| p.parent.is_some());
        if !parents.is_empty() {
            model.parent_poms.insert(pom_id, parents.into_iter().map(|p| (p, None)).collect());
        }
        seen.insert(canonical, Some(index));
        let origin = listed_by.map_or(index, |(origin, _)| origin);
        let inside = dir_canon.starts_with(&canonical_root);
        for m in modules.into_iter().rev() {
            stack.push((m, Some((origin, inside))));
        }
    }
    // Check the actual inputs rather than coordinates: two local parents
    // can have the same group and artifact but different relative paths.
    // The relative parents Maven reads are hashed with the projects (`build_files`).
    let hashed: HashSet<&PathBuf> = model.parent_poms.values().flatten().map(|(p, _)| p).collect();
    model.untracked_inputs |= resolver.untracked_import;
    // `.mvn` options (profiles, properties, extensions) change what Maven resolves but are not hashed.
    let mvn_dirs: BTreeSet<&Path> = resolver.configs.values().filter_map(|(file, _)| file.parent()).collect();
    model.option_files = mvn_dirs
        .into_iter()
        .filter(|mvn| mvn.is_dir())
        .flat_map(|mvn| ["extensions.xml", "jvm.config", "maven.config"].map(|name| mvn.join(name)))
        .filter(|file| file.is_file())
        .collect();
    model.untracked_inputs |= resolver.poms.keys().any(|path| {
        !seen.contains_key(path)
            && !hashed.contains(&crate::gradle::normalize(path))
            && !dunce::canonicalize(path).is_ok_and(|p| seen.contains_key(&p))
    });
    for (path, owner) in model.parent_poms.values_mut().flatten() {
        *owner = project_paths.get(path).cloned();
    }
    model.refresh_parent_files();
    model
}
