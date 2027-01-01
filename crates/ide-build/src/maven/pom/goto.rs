//! From a dependency, property, module or parent to its declaration.

use super::{
    PomNavigationOptions, active_profile_ids, coordinates, element_path, offset_at, pos_at, property_ref_at, range_of,
    value_range_of,
};
use crate::maven::model::activation::ProfileActivation;
use crate::maven::model::raw::{parse_pom, read_raw};
use crate::maven::model::resolver::{MAX_PARENT_DEPTH, Resolver};
use crate::xml;
use crate::xml::Element;
use ide_core::maven_config::interpolate;
use ide_core::{Pos, Range};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{HashMap, HashSet};

use std::path::{Path, PathBuf};

// ---------------------------------------------------------------- goto declaration

/// What a go-to-declaration in a POM found, and where.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PomGoto {
    /// Absolute path of the file with the declaration: the POM itself, or a parent
    /// POM of the local repository when the definition is inherited from one.
    pub path: PathBuf,
    pub range: Range,
    /// What was found.
    pub kind: PomGotoKind,
    /// The declaration as named for the user (`example.version`, `com.example:example-lib`).
    pub label: String,
}

/// The kind of declaration a POM go-to-declaration found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum PomGotoKind {
    /// A `<properties>` entry of the POM or one of its parents.
    Property,
    /// A `<dependencyManagement>` entry providing the dependency's version.
    ManagedDependency,
    /// A `<pluginManagement>` entry providing the plugin's version.
    ManagedPlugin,
    /// The POM of the artifact itself: a project module's, else the local repository's.
    ArtifactPom,
}

/// A dependency or plugin whose version comes from a management declaration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PomManagedDeclaration {
    /// 0-based line of the `<dependency>` or `<plugin>` declaration.
    pub line: u32,
    /// The interpolated version the management entry provides, when it has one.
    pub version: Option<String>,
    /// The management entry, possibly in a parent POM or an imported BOM.
    pub target: PomGoto,
}

/// A Maven project of the workspace, for going to a dependency on it.
#[derive(Clone, Debug)]
pub struct ModulePom {
    pub group_id: String,
    pub artifact_id: String,
    pub version: String,
    pub pom: PathBuf,
}

/// The coordinates that select a `<dependencyManagement>` entry. Type and
/// classifier participate because Maven can manage the same artifact in several
/// classifier-specific variants (the common `jdk8` / `jdk21` setup).
#[derive(Clone, Debug, PartialEq, Eq)]
struct DependencyKey {
    group_id: String,
    artifact_id: String,
    kind: String,
    classifier: String,
}

impl DependencyKey {
    fn label(&self) -> String {
        format!("{}:{}", self.group_id, self.artifact_id)
    }
}

/// A management declaration plus the version it supplies, used to resolve the
/// artifact POM for dependencies that omit `<version>`.
struct ManagedDeclaration {
    target: PomGoto,
    version: Option<String>,
}

/// The go-to-declaration target at `pos` (0-based line / UTF-16 column) of the POM
/// `text` stored at `path` (the current buffer text when the file is open): a
/// `${property}` reference to the `<properties>` entry that defines it along the
/// parent chain, or a dependency / plugin to the `<dependencyManagement>` /
/// `<pluginManagement>` entry that provides its version (a parent POM, followed into
/// the local repository when it is not in the project), or a `<module>` entry to the
/// module's POM. `None` when there is no resolvable declaration here.
pub fn goto_declaration(text: &str, path: &Path, pos: Pos, local_repo: Option<PathBuf>) -> Option<PomGoto> {
    goto_declaration_with(
        text,
        path,
        pos,
        PomNavigationOptions { local_repo, ..PomNavigationOptions::default() },
        Vec::new,
    )
}

/// The declaration of the property `name` in the pom at `path`, for files it configures
/// outside the pom itself (a YAML resource's `@name@`): the first `<properties>` entry
/// along the parent chain declaring it, `project.*` built-ins included.
pub fn property_declaration(pom: &Path, name: &str, options: &PomNavigationOptions) -> Option<PomGoto> {
    let text = xml::read_text(pom)?;
    property_target(&text, pom, name, options)
}

/// [`goto_declaration`], where a `<parent>` and a dependency or plugin whose version no
/// management entry provides (or a management entry itself) go to the artifact's own
/// POM: the project module among `modules` with its coordinates, else the local
/// repository's POM of its version.
pub fn goto_declaration_in(
    text: &str,
    path: &Path,
    pos: Pos,
    local_repo: Option<PathBuf>,
    modules: impl FnOnce() -> Vec<ModulePom>,
) -> Option<PomGoto> {
    goto_declaration_with(
        text,
        path,
        pos,
        PomNavigationOptions { local_repo, ..PomNavigationOptions::default() },
        modules,
    )
}

/// [`goto_declaration_in`] with the active profiles and Maven runtime JDK that decide
/// profile properties and `<dependencyManagement>` entries.
pub fn goto_declaration_with(
    text: &str,
    path: &Path,
    pos: Pos,
    options: PomNavigationOptions,
    modules: impl FnOnce() -> Vec<ModulePom>,
) -> Option<PomGoto> {
    let root = xml::parse(text).filter(|e| e.name == "project")?;
    let at = offset_at(text, pos);
    if let Some((name, _, _)) = property_ref_at(text, at)
        && !name.is_empty()
    {
        return property_target(text, path, name, &options);
    }

    // The build model is expensive to assemble and most navigation targets do not
    // need it (properties, parent POMs in the local repository, BOM imports), so
    // only read it when a project module can be the answer.
    let module_cache = std::cell::OnceCell::new();
    let mut load_modules = Some(modules);
    let mut module_poms =
        || module_cache.get_or_init(|| load_modules.take().expect("the module loader runs at most once")()).clone();

    let elements = element_path(&root, at);
    if elements.get(1).is_some_and(|e| e.name == "parent") {
        return parent_target(elements[1], path, text, &options, &mut module_poms);
    }
    if let Some(module) = module_entry(&elements) {
        return module_target(module, path, text, &options);
    }
    let e = elements.iter().rev().find(|e| e.name == "dependency" || e.name == "plugin")?;
    if elements.iter().any(|a| a.name == "dependencyManagement" || a.name == "pluginManagement") {
        // A management entry itself describes an artifact (a BOM import, for example),
        // not a declaration whose version is inherited from another management entry.
        return artifact_target(text, path, e, &options, &mut module_poms, false);
    }

    // IDEA's Ctrl/Cmd-click on a coordinate opens the artifact POM. A dependency on a
    // reactor module therefore opens that module even when the root POM also manages
    // its version. If the artifact POM is unavailable, the management entry remains a
    // useful fallback instead of leaving the coordinate without navigation.
    if let Some(found) = artifact_target(text, path, e, &options, &mut module_poms, true) {
        return Some(found);
    }
    // An explicit version wins over dependencyManagement. If its artifact POM is not
    // available, never navigate to a management entry for a different version.
    if e.text_of("version").is_some() {
        return None;
    }
    managed_target(text, path, e, &options, &mut module_poms).map(|m| m.target)
}

/// Where every unversioned direct dependency / plugin gets its version. These are
/// the gutter markers IDEA labels "Navigate to managing dependency"; a declaration
/// with its own `<version>` is intentionally absent because that value wins.
pub fn managed_declarations(
    text: &str,
    path: &Path,
    local_repo: Option<PathBuf>,
    modules: impl FnOnce() -> Vec<ModulePom>,
) -> Vec<PomManagedDeclaration> {
    managed_declarations_with(
        text,
        path,
        PomNavigationOptions { local_repo, ..PomNavigationOptions::default() },
        modules,
    )
}

/// [`managed_declarations`] with active profiles and the Maven runtime JDK.
pub fn managed_declarations_with(
    text: &str,
    path: &Path,
    options: PomNavigationOptions,
    modules: impl FnOnce() -> Vec<ModulePom>,
) -> Vec<PomManagedDeclaration> {
    let Some(root) = xml::parse(text).filter(|e| e.name == "project") else { return Vec::new() };
    let module_cache = std::cell::OnceCell::new();
    let mut load_modules = Some(modules);
    let mut module_poms =
        || module_cache.get_or_init(|| load_modules.take().expect("the module loader runs at most once")()).clone();
    let pom = read_raw(&root);
    let active_profiles = active_profile_ids(&pom, path, pom.packaging(), &options);

    let mut elements = root.list("dependencies", "dependency");
    elements.extend(root.list("build/plugins", "plugin"));
    for profile in root.list("profiles", "profile") {
        if profile.text_of("id").is_some_and(|id| active_profiles.contains(&id)) {
            elements.extend(profile.list("dependencies", "dependency"));
            elements.extend(profile.list("build/plugins", "plugin"));
        }
    }
    elements.retain(|e| e.text_of("version").is_none());

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (e, managed) in elements.iter().zip(managed_targets(text, path, &elements, &options, &mut module_poms)) {
        let Some(managed) = managed else { continue };
        let line = pos_at(text, e.start).line;
        if seen.insert(line) {
            out.push(PomManagedDeclaration { line, version: managed.version, target: managed.target });
        }
    }
    out.sort_by_key(|d| d.line);
    out
}

/// The `<parent>` target: the POM `relativePath` leads to when it is the declared parent, else a
/// project module with its coordinates, else the local repository's POM.
fn parent_target(
    parent: &Element,
    path: &Path,
    text: &str,
    options: &PomNavigationOptions,
    modules: &mut dyn FnMut() -> Vec<ModulePom>,
) -> Option<PomGoto> {
    let group = parent.text_of("groupId")?;
    let artifact = parent.text_of("artifactId")?;
    let version = parent.text_of("version").unwrap_or_default();
    if let Some(parent) = parse_pom(text).and_then(|pom| pom.parent)
        && let Some(pom) = options.resolver().maven_parent(path.parent()?, &parent)
        && let Some(parent_text) = xml::read_text(&pom)
    {
        let pom = dunce::canonicalize(&pom).unwrap_or(pom);
        return Some(pom_goto(pom, &parent_text, artifact));
    }
    // Prefer the source POM when the parent is another project in the workspace;
    // an installed copy in the local repository is only the fallback. A stale module
    // entry must not hide that fallback when its file has since disappeared.
    if let Some(module) = modules().into_iter().find(|m| module_matches(m, &group, &artifact, Some(&version)))
        && let Some(module_text) = xml::read_text(&module.pom)
    {
        return Some(pom_goto(module.pom, &module_text, artifact));
    }
    let chain = parent_chain(path, text, options.local_repo.clone());
    if let Some((pom, parent_text)) = chain.get(1) {
        return Some(pom_goto(pom.clone(), parent_text, artifact));
    }
    let pom = options.resolver().repo_pom(&group, &artifact, &version)?;
    let parent_text = xml::read_text(&pom)?;
    Some(pom_goto(pom, &parent_text, artifact))
}

/// The `<module>` / `<subproject>` entry the path ends in: one of the project's own
/// list or of a profile's, not an element of the same name in plugin configuration.
fn module_entry<'a>(elements: &[&'a Element]) -> Option<&'a Element> {
    let names: Vec<&str> = elements.iter().map(|e| e.name.as_str()).collect();
    let list = match names[1..] {
        [list, _] | ["profiles", "profile", list, _] => list,
        _ => return None,
    };
    let entry = elements.last()?;
    matches!((list, entry.name.as_str()), ("modules", "module") | ("subprojects", "subproject")).then_some(*entry)
}

/// The path `written` in the POM in `dir`, as Maven reads it: below `dir` even when it starts
/// with a separator (`/core` is `core`), which `Path::join` would take from the root instead.
/// `\` is a separator too, as POMs written on Windows use.
pub(in crate::maven) fn pom_path(dir: &Path, written: &str) -> PathBuf {
    dir.join(written.replace('\\', "/").trim_start_matches('/'))
}

/// The POM file of the module `name` (already interpolated) of the POM in `dir`: the
/// folder's `pom.xml`, or the file itself when the name is a path to an `.xml` file.
pub(in crate::maven) fn module_pom(dir: &Path, name: &str) -> PathBuf {
    let mut pom = crate::gradle::normalize(&pom_path(dir, name));
    if pom.is_dir() || pom.extension().is_none_or(|e| e != "xml") {
        pom.push("pom.xml");
    }
    pom
}

/// The POM a module entry names: `<module>core</module>` is `core/pom.xml` beside the
/// POM, a path to an `.xml` file is that file itself, as for Maven's reactor.
fn module_target(module: &Element, path: &Path, text: &str, options: &PomNavigationOptions) -> Option<PomGoto> {
    let name = module.text.trim();
    if name.is_empty() {
        return None; // Not the POM itself.
    }
    let name = if name.contains("${") {
        let mut resolver = options.resolver();
        let chain = parent_chain(path, text, options.local_repo.clone());
        interpolate(name, &properties_at(&mut resolver, &chain, 0, None))
    } else {
        name.to_owned()
    };
    let pom = module_pom(path.parent().unwrap_or(Path::new("")), &name);
    let pom_text = xml::read_text(&pom)?;
    Some(pom_goto(pom, &pom_text, name))
}

/// The artifact's own POM for a dependency or plugin element `e`.
fn artifact_target(
    text: &str,
    path: &Path,
    e: &Element,
    options: &PomNavigationOptions,
    modules: &mut dyn FnMut() -> Vec<ModulePom>,
    use_managed_version: bool,
) -> Option<PomGoto> {
    let mut resolver = options.resolver();
    let chain = parent_chain(path, text, options.local_repo.clone());
    let props = properties_at(&mut resolver, &chain, 0, None);
    let (group, artifact) = coordinates(e, &props)?;
    let label = format!("{group}:{artifact}");
    let explicit = e.text_of("version").map(|v| interpolate(&v, &props));
    let managed =
        if explicit.is_none() && use_managed_version { managed_target(text, path, e, options, modules) } else { None };
    let version = explicit.clone().or_else(|| managed.as_ref().and_then(|m| m.version.clone()));
    if let Some(module) = modules().into_iter().find(|m| module_matches(m, &group, &artifact, version.as_deref()))
        && let Some(module_text) = xml::read_text(&module.pom)
    {
        return Some(pom_goto(module.pom, &module_text, label));
    }

    let version = version.or_else(|| managed.and_then(|m| m.version))?;
    let pom = resolver.repo_pom(&group, &artifact, &version)?;
    let pom_text = xml::read_text(&pom)?;
    Some(pom_goto(pom, &pom_text, label))
}

/// A versioned dependency resolves only to the workspace module with the same
/// version; unresolved/property versions fall back to coordinates alone.
fn module_matches(module: &ModulePom, group: &str, artifact: &str, version: Option<&str>) -> bool {
    module.group_id == group
        && module.artifact_id == artifact
        && version.is_none_or(|v| v.is_empty() || v.contains("${") || module.version == v)
}

/// The POM at `path` as a target, at its `<artifactId>`.
fn pom_goto(path: PathBuf, text: &str, label: String) -> PomGoto {
    let range = xml::parse(text)
        .filter(|e| e.name == "project")
        .and_then(|root| root.child("artifactId").map(|a| range_of(text, a)))
        .unwrap_or_default();
    PomGoto { path, range, kind: PomGotoKind::ArtifactPom, label }
}

/// The parent POMs of the POM in `text` at `path`, child-first (its `<parent>` refs,
/// via `relativePath` in the project or the local repository), with their texts.
fn parent_chain(path: &Path, text: &str, local_repo: Option<PathBuf>) -> Vec<(PathBuf, String)> {
    let mut resolver = Resolver::new(local_repo, ProfileActivation::default());
    let path = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut chain = vec![(path.clone(), text.to_owned())];
    let mut dir = path.parent().unwrap_or(Path::new("")).to_path_buf();
    let mut pom = parse_pom(text);
    for _ in 0..MAX_PARENT_DEPTH {
        let Some(parent) = pom.and_then(|p| p.parent) else { return chain };
        let Some(pp) = resolver.parent_path(&dir, &parent) else { return chain };
        let pp = dunce::canonicalize(&pp).unwrap_or(pp);
        let Some(next) = xml::read_text(&pp) else { return chain };
        pom = resolver.pom(&pp);
        dir = pp.parent().unwrap_or(Path::new("")).to_path_buf();
        chain.push((pp, next));
    }
    chain
}

/// The properties visible in the POM at `chain[i]`: inherited (its parents' and
/// ancestors' own entries) plus its own, and the `project.*` built-ins.
fn properties_at(
    resolver: &mut Resolver,
    chain: &[(PathBuf, String)],
    i: usize,
    packaging: Option<&str>,
) -> HashMap<String, String> {
    let (p, text) = &chain[i];
    let Some(pom) = parse_pom(text) else { return HashMap::new() };
    let dir = p.parent().unwrap_or(Path::new("")).to_path_buf();
    let project_dir = chain[0].0.parent().unwrap_or(Path::new(""));
    let ctx = resolver.context(p, project_dir, packaging.unwrap_or_else(|| pom.packaging()), 0);
    resolver.properties_for(&pom, &ctx, &dir)
}

/// Where the property `name` is declared: the `project.*` built-ins go to their
/// coordinate elements, the rest to the first `<properties>` entry along the parent
/// chain declaring it (a child's definition wins over a parent's; an active
/// profile's counts as the POM's own). The winner's path, element range and name.
fn property_target(text: &str, path: &Path, name: &str, options: &PomNavigationOptions) -> Option<PomGoto> {
    let name = name.strip_prefix("pom.").map(|n| format!("project.{n}")).unwrap_or_else(|| name.to_owned());
    let mut resolver = options.resolver();
    let chain = parent_chain(path, text, options.local_repo.clone());
    // `project.parent.*` (and the legacy `parent.*` spellings) are declared by the
    // clicked POM's own `<parent>` section.
    let parent_key = match name.as_str() {
        "project.parent.groupId"
        | "project.parent.artifactId"
        | "project.parent.version"
        | "parent.groupId"
        | "parent.version" => {
            let key = name.rsplit('.').next().unwrap();
            Some(&name[name.len() - key.len()..])
        }
        _ => None,
    };
    if let Some(key) = parent_key {
        if !matches!(key, "groupId" | "artifactId" | "version") {
            return None; // No other `project.parent.*` property has a declaration.
        }
        let root = xml::parse(&chain[0].1).filter(|e| e.name == "project")?;
        let e = root.child("parent")?.child(key)?;
        return Some(PomGoto {
            path: chain[0].0.clone(),
            range: value_range_of(&chain[0].1, e),
            kind: PomGotoKind::Property,
            label: name.clone(),
        });
    }
    // Built-in coordinates (`project.artifactId`, and the bare `@artifactId@`
    // shorthand resource filtering resolves the same way): the POM's own element,
    // else the first ancestor declaring one. Any other name under `project.` is a
    // custom property (`project.port`, `project.servlet.path`), which the
    // `<properties>` lookup below resolves.
    let built_in = match name.strip_prefix("project.") {
        Some(key) if matches!(key, "groupId" | "artifactId" | "version" | "packaging" | "name") => Some(key),
        // `project.basedir`, `project.build.directory`… have no element of their own.
        Some(_) => None,
        None if matches!(name.as_str(), "groupId" | "artifactId" | "version" | "packaging" | "name") => {
            // The bare shorthand of a built-in; a custom property of that name wins.
            if let Some(found) = properties_target(&chain, &name, &mut resolver) {
                return Some(found);
            }
            Some(name.as_str())
        }
        None => None,
    };
    if let Some(key) = built_in {
        for (p, text) in &chain {
            let Some(root) = xml::parse(text).filter(|e| e.name == "project") else { continue };
            let Some(e) = root.child(key).filter(|e| !e.text.trim().is_empty()) else { continue };
            return Some(PomGoto {
                path: p.clone(),
                range: value_range_of(text, e),
                kind: PomGotoKind::Property,
                label: name.clone(),
            });
        }
        return None;
    }
    properties_target(&chain, &name, &mut resolver)
}

/// A property of `<properties>`: the first POM of the chain (child-first) that
/// declares it, at project level or in an active profile.
fn properties_target(chain: &[(PathBuf, String)], name: &str, resolver: &mut Resolver) -> Option<PomGoto> {
    let project_dir = chain[0].0.parent().unwrap_or(Path::new("")).to_path_buf();
    let project = parse_pom(&chain[0].1)?;
    for (p, text) in chain {
        let Some(root) = xml::parse(text).filter(|e| e.name == "project") else { continue };
        let active: Vec<String> = resolver
            .active(&read_raw(&root), &project_dir, project.packaging())
            .into_iter()
            .map(|pr| pr.id.clone())
            .collect();
        // Project level first, then the first active profile declaring the property.
        let e = root.child("properties").and_then(|props| props.child(name)).or_else(|| {
            root.list("profiles", "profile")
                .into_iter()
                .find(|profile| {
                    active.contains(&profile.child("id").map(|id| id.text.trim().to_owned()).unwrap_or_default())
                        && profile.child("properties").and_then(|props| props.child(name)).is_some()
                })?
                .child("properties")?
                .child(name)
        });
        if let Some(e) = e {
            return Some(PomGoto {
                path: p.clone(),
                range: value_range_of(text, e),
                kind: PomGotoKind::Property,
                label: name.to_owned(),
            });
        }
    }
    None
}

/// The `<dependencyManagement>` / `<pluginManagement>` entry providing the version
/// of the dependency / plugin element `e`. Direct entries in the current POM win,
/// then its imported BOMs, then the same order in each parent (the nearest model
/// wins). Coordinates include type and classifier, matching Maven's management key.
fn managed_target(
    text: &str,
    path: &Path,
    e: &Element,
    options: &PomNavigationOptions,
    modules: &mut dyn FnMut() -> Vec<ModulePom>,
) -> Option<ManagedDeclaration> {
    managed_targets(text, path, &[e], options, modules).pop()?
}

/// [`managed_target`] of each of `elements`, in one walk over the parents and BOMs.
fn managed_targets(
    text: &str,
    path: &Path,
    elements: &[&Element],
    options: &PomNavigationOptions,
    modules: &mut dyn FnMut() -> Vec<ModulePom>,
) -> Vec<Option<ManagedDeclaration>> {
    let found = elements.iter().map(|_| None).collect();
    let mut search = ManagedSearch { options, elements, wanted: Vec::new(), found, modules, visited: HashSet::new() };
    if !elements.is_empty() {
        search.in_pom(path, text, 0);
    }
    search.found
}

/// Which section manages the version of the dependency or plugin element `e`.
fn managed_kind(e: &Element) -> PomGotoKind {
    if e.name == "plugin" { PomGotoKind::ManagedPlugin } else { PomGotoKind::ManagedDependency }
}

/// State shared by the recursive management lookup: visited BOMs prevent import
/// cycles, and the module loader stays lazy until a project BOM is encountered.
struct ManagedSearch<'a> {
    options: &'a PomNavigationOptions,
    elements: &'a [&'a Element],
    /// The elements not found yet, by index: the walk goes on only for these.
    wanted: Vec<(usize, PomGotoKind, DependencyKey)>,
    /// For each of `elements`, the first declaration in Maven's order.
    found: Vec<Option<ManagedDeclaration>>,
    modules: &'a mut dyn FnMut() -> Vec<ModulePom>,
    visited: HashSet<PathBuf>,
}

impl ManagedSearch<'_> {
    fn wants(&self, kind: PomGotoKind) -> bool {
        self.wanted.iter().any(|(_, wanted, _)| *wanted == kind)
    }

    fn in_pom(&mut self, path: &Path, text: &str, depth: usize) {
        if depth >= MAX_PARENT_DEPTH {
            return;
        }
        let canonical = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if !self.visited.insert(canonical) {
            return;
        }
        let chain = parent_chain(path, text, self.options.local_repo.clone());
        let mut resolver = self.options.resolver();
        let Some(project) = parse_pom(text) else { return };
        for (i, (p, t)) in chain.iter().enumerate() {
            let Some(root) = xml::parse(t).filter(|e| e.name == "project") else { continue };
            let pom = read_raw(&root);
            let props = properties_at(&mut resolver, &chain, i, Some(project.packaging()));
            if depth == 0 && i == 0 {
                let keys = self.elements.iter().enumerate();
                self.wanted =
                    keys.filter_map(|(n, e)| Some((n, managed_kind(e), dependency_key(e, &props)?))).collect();
            }
            let active = active_profile_ids(&pom, path, project.packaging(), self.options);
            let mut profiles = root.list("profiles", "profile");
            profiles.retain(|profile| profile.text_of("id").is_some_and(|id| active.contains(&id)));
            // Profile entries overlay the POM's base model; later active profiles win.
            let managed = |section: &str, item| {
                let mut entries = profiles.iter().flat_map(|profile| profile.list(section, item)).collect::<Vec<_>>();
                entries.reverse();
                entries.extend(root.list(section, item));
                entries
            };
            let imported = |entry: &Element| entry.text_of("scope").as_deref() == Some("import");
            let (imports, mut direct): (Vec<&Element>, Vec<&Element>) =
                managed("dependencyManagement/dependencies", "dependency").into_iter().partition(|e| imported(e));
            // An imported BOM manages dependencies only.
            if depth == 0 {
                direct.extend(managed("build/pluginManagement/plugins", "plugin").into_iter().filter(|e| !imported(e)));
            }
            for entry in direct {
                let kind = managed_kind(entry);
                if !self.wants(kind) {
                    continue;
                }
                let Some(key) = dependency_key(entry, &props) else { continue };
                for (n, ..) in self.wanted.extract_if(.., |(_, k, wanted)| *k == kind && *wanted == key) {
                    self.found[n] = Some(ManagedDeclaration {
                        target: PomGoto {
                            path: p.clone(),
                            range: range_of(t, entry.child("artifactId").unwrap_or(entry)),
                            kind,
                            label: key.label(),
                        },
                        version: entry.text_of("version").map(|v| interpolate(&v, &props)),
                    });
                }
            }
            // An imported BOM contributes management entries at the importing POM's
            // position, so direct entries above win; profile imports overlay the base.
            for import in imports {
                if !self.wants(PomGotoKind::ManagedDependency) {
                    break;
                }
                let Some((group, artifact)) = coordinates(import, &props) else { continue };
                // An import without a version can't be resolved; the remaining imports and parents still can.
                let Some(version) = import.text_of("version").map(|v| interpolate(&v, &props)) else { continue };
                // A source module is authoritative over an installed copy: the local
                // repository may be stale or may not contain current workspace edits.
                let bom = (self.modules)()
                    .into_iter()
                    .find(|m| module_matches(m, &group, &artifact, Some(&version)))
                    .map(|m| m.pom)
                    .or_else(|| resolver.repo_pom(&group, &artifact, &version));
                let Some(bom) = bom else { continue };
                let Some(bom_text) = xml::read_text(&bom) else { continue };
                self.in_pom(&bom, &bom_text, depth + 1);
            }
            if self.wanted.is_empty() || (depth > 0 && !self.wants(PomGotoKind::ManagedDependency)) {
                return;
            }
        }
    }
}

/// Maven's dependency-management key: group, artifact, type (default `jar`) and
/// classifier all have to match. Plugins are keyed by group and artifact.
fn dependency_key(e: &Element, props: &HashMap<String, String>) -> Option<DependencyKey> {
    let (group_id, artifact_id) = coordinates(e, props)?;
    let (kind, classifier) = if e.name == "plugin" {
        ("plugin".to_owned(), String::new())
    } else {
        (
            interpolate(e.text_of("type").as_deref().unwrap_or("jar"), props),
            e.text_of("classifier").map(|c| interpolate(&c, props)).unwrap_or_default(),
        )
    };
    Some(DependencyKey { group_id, artifact_id, kind, classifier })
}

/// The POM files in the parent chain of `path` (including `path` itself), following `relativePath`
/// and the local repository.
pub fn parent_pom_files(path: &Path, text: &str, local_repo: Option<PathBuf>) -> Vec<PathBuf> {
    parent_chain(path, text, local_repo).into_iter().map(|(path, _)| path).collect()
}
