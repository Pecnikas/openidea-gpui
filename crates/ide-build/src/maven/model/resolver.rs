//! Parents, BOMs, profiles and properties applied to a POM.

use crate::maven::model::activation::{Env, ProfileActivation};
use crate::maven::model::raw::{CompilerLevel, ParentRef, RawDep, RawPlugin, RawPom, RawProfile, parse_pom};
use crate::maven::pom::goto::pom_path;
use crate::xml;
use ide_core::maven_config::{MavenConfig, interpolate};
use std::collections::{HashMap, HashSet};

use std::path::{Path, PathBuf};

// ---------------------------------------------------------------- inheritance

/// Everything a POM inherits, with raw (uninterpolated) values: Maven interpolates
/// after inheritance, so `${project.version}` in a parent means the child's version.
#[derive(Clone, Debug, Default)]
pub(in crate::maven) struct Inherited {
    pub(in crate::maven) group_id: Option<String>,
    pub(in crate::maven) version: Option<String>,
    pub(in crate::maven) properties: HashMap<String, String>,
    pub(in crate::maven) deps: Vec<RawDep>,
    /// Copy-on-write so modules that add no `<dependencyManagement>` share their parent's table.
    pub(in crate::maven) managed: std::rc::Rc<Vec<RawDep>>,
    pub(in crate::maven) plugins: Vec<RawPlugin>,
    pub(in crate::maven) managed_plugins: Vec<RawPlugin>,
    /// A module usually inherits its compiler level from the parent's (managed) plugin
    /// configuration.
    pub(in crate::maven) compiler: CompilerLevel,
    pub(in crate::maven) managed_compiler: CompilerLevel,
    /// `<id>` and whether it is on unless the Maven tool window turns it off: profiles of the POM
    /// and its ancestors — Maven lets a child enable a parent's profiles with `-P`.
    pub(in crate::maven) profiles: Vec<(String, bool)>,
    /// A profile of the POM or an ancestor has a file condition, which looks at the folder of
    /// the project being built.
    pub(in crate::maven) per_project: bool,
    /// The POM or an ancestor names a parent that is neither in the project nor in the local
    /// repository, so what it sets is unknown.
    pub(in crate::maven) parent_missing: bool,
    /// The POM or an ancestor declares `<build><extensions>` or `<plugin><extensions>true</extensions>`.
    pub(in crate::maven) has_extensions: bool,
    /// A profile that is off declares a system-scope dependency.
    pub(in crate::maven) inactive_system_deps: bool,
}

fn merge_by<T: Clone>(base: &mut Vec<T>, own: &[T], key: impl Fn(&T) -> String) {
    if own.is_empty() {
        return;
    }
    let mut index: HashMap<String, usize> = base.iter().enumerate().map(|(i, b)| (key(b), i)).collect();
    for item in own {
        match index.get(&key(item)) {
            Some(&i) => base[i] = item.clone(),
            None => {
                index.insert(key(item), base.len());
                base.push(item.clone());
            }
        }
    }
}

fn merge_plugins(base: &mut Vec<RawPlugin>, own: &[RawPlugin]) {
    for p in own {
        match base.iter_mut().find(|b| b.key() == p.key()) {
            Some(b) => {
                if p.version.is_some() {
                    b.version = p.version.clone();
                }
                for g in &p.goals {
                    if !b.goals.contains(g) {
                        b.goals.push(g.clone());
                    }
                }
            }
            None => base.push(p.clone()),
        }
    }
}

pub(in crate::maven) const MAX_PARENT_DEPTH: usize = 10;

/// What scopes a cached [`Inherited`] context beyond its POM path and module packaging.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::maven) enum ContextScope {
    /// No `-P`/`-D` options from `.mvn/maven.config` and no file-activated profiles.
    Default,
    /// Shared across every module reading this `.mvn/maven.config`.
    Config(PathBuf),
    /// Depends on a specific project folder ([`Inherited::per_project`]).
    Project(PathBuf),
}

pub(in crate::maven) struct Resolver {
    pub(super) local_repo: Option<PathBuf>,
    pub(super) activation: ProfileActivation,
    /// The `.mvn/maven.config` of each project folder.
    pub(super) configs: HashMap<PathBuf, (PathBuf, std::rc::Rc<MavenConfig>)>,
    pub(in crate::maven) poms: HashMap<PathBuf, Option<RawPom>>,
    /// A parent's active profiles can differ by module packaging even with the same
    /// `maven.config` (or project folder when [`Inherited::per_project`]).
    pub(in crate::maven) contexts: HashMap<(PathBuf, ContextScope, String), Inherited>,
    /// Managed dependencies of an imported BOM, already interpolated with the BOM's own properties.
    pub(in crate::maven) resolved_boms: HashMap<PathBuf, std::rc::Rc<Vec<RawDep>>>,
    /// By POM, the parent Maven reads through `relativePath` ([`Resolver::maven_parent`]).
    maven_parents: HashMap<PathBuf, Option<PathBuf>>,
    /// Maven may import a BOM the resolver couldn't read or identify.
    pub(super) untracked_import: bool,
    /// The BOMs being read, to break import cycles.
    importing: Vec<PathBuf>,
    /// A BOM imports itself, so what was read of it isn't complete.
    pub(in crate::maven) incomplete: bool,
}

impl Resolver {
    pub(in crate::maven) fn new(local_repo: Option<PathBuf>, activation: ProfileActivation) -> Self {
        Self {
            local_repo,
            activation,
            configs: HashMap::new(),
            poms: HashMap::new(),
            contexts: HashMap::new(),
            resolved_boms: HashMap::new(),
            maven_parents: HashMap::new(),
            untracked_import: false,
            importing: Vec::new(),
            incomplete: false,
        }
    }

    /// The `maven.config` file of a Maven run in project folder `dir`, and what it sets.
    pub(in crate::maven) fn config(&mut self, dir: &Path) -> (PathBuf, std::rc::Rc<MavenConfig>) {
        self.configs
            .entry(dir.to_path_buf())
            .or_insert_with(|| {
                let file = MavenConfig::file(dir);
                let config = MavenConfig::read(&file);
                (file, std::rc::Rc::new(config))
            })
            .clone()
    }

    /// Which profiles of `pom` are on for the project in `project_dir`, and which of them are
    /// on unless the Maven tool window turns them off.
    pub(in crate::maven) fn selection(
        &mut self,
        pom: &RawPom,
        project_dir: &Path,
        packaging: &str,
    ) -> (Vec<bool>, Vec<bool>) {
        let (_, config) = self.config(project_dir);
        let env = Env { activation: &self.activation, config: &config, basedir: project_dir, packaging };
        let conditions = env.conditions(&pom.profiles, &pom.properties, &mut Vec::new());
        (env.select(&pom.profiles, &conditions, None), env.implicit(&pom.profiles, &conditions))
    }

    pub(in crate::maven) fn active<'a>(
        &mut self,
        pom: &'a RawPom,
        project_dir: &Path,
        packaging: &str,
    ) -> Vec<&'a RawProfile> {
        let (on, _) = self.selection(pom, project_dir, packaging);
        pom.profiles.iter().zip(on).filter_map(|(p, on)| on.then_some(p)).collect()
    }

    pub(in crate::maven) fn pom(&mut self, path: &Path) -> Option<RawPom> {
        self.pom_ref(path).cloned()
    }

    pub(in crate::maven) fn pom_ref(&mut self, path: &Path) -> Option<&RawPom> {
        self.poms
            .entry(path.to_path_buf())
            .or_insert_with(|| xml::read_text(path).as_deref().and_then(parse_pom))
            .as_ref()
    }

    pub(in crate::maven) fn repo_pom(&self, group: &str, artifact: &str, version: &str) -> Option<PathBuf> {
        if version.is_empty() || version.contains("${") {
            return None;
        }
        let mut p = self.local_repo.clone()?;
        p.extend(group.split('.'));
        p.push(artifact);
        p.push(version);
        p.push(format!("{artifact}-{version}.pom"));
        p.is_file().then_some(p)
    }

    /// The parent POM file of the POM in `dir`: in the project via `relativePath`
    /// (default `../pom.xml`) when its coordinates match, else in the local repository.
    pub(in crate::maven) fn parent_path(&mut self, dir: &Path, parent: &ParentRef) -> Option<PathBuf> {
        let rel = parent.relative_path.clone().unwrap_or_else(|| "../pom.xml".into());
        if !rel.is_empty() {
            let mut candidate = pom_path(dir, &rel);
            if candidate.is_dir() {
                candidate.push("pom.xml");
            }
            if self.pom_ref(&candidate).is_some_and(|p| p.is(parent, false)) {
                return Some(candidate);
            }
        }
        self.repo_pom(&parent.group_id, &parent.artifact_id, &parent.version)
    }

    /// The parent POM Maven itself reads through `relativePath`: the file must exist as the
    /// OS resolves the path and is then read with `..` resolved lexically (a module reached
    /// through a symlink takes the parent next to the link), and it must be the declared
    /// version. Otherwise Maven takes the parent from the local repository.
    pub(in crate::maven) fn maven_parent(&mut self, dir: &Path, parent: &ParentRef) -> Option<PathBuf> {
        let rel = parent.relative_path.clone().unwrap_or_else(|| "../pom.xml".into());
        if rel.is_empty() {
            return None;
        }
        let mut raw = pom_path(dir, &rel);
        // A POM the model already read at this path is a file there.
        if !matches!(self.poms.get(&raw), Some(Some(_))) {
            let meta = std::fs::metadata(&raw).ok()?;
            if meta.is_dir() {
                raw.push("pom.xml");
                if !raw.is_file() {
                    return None;
                }
            } else if !meta.is_file() {
                return None;
            }
        }
        let lexical = crate::gradle::normalize(&raw);
        // Maven reads the lexical path, which need not be the file checked above.
        if !self.poms.contains_key(&lexical) && !lexical.is_file() {
            return None;
        }
        self.pom_ref(&lexical).is_some_and(|p| p.is(parent, true)).then_some(lexical)
    }

    /// The parent POMs Maven reads through `relativePath` above `pom`, up to the first one
    /// it takes from the local repository. Unlike the model, this is not cut at
    /// `MAX_PARENT_DEPTH`: the cached Maven output it guards reads the whole chain.
    pub(super) fn maven_parents(&mut self, pom: &Path) -> Vec<PathBuf> {
        // Only guards against a directory symlink that keeps lengthening a cyclic path.
        const MAX_CHAIN: usize = 64;
        let mut chain = Vec::new();
        let mut path = pom.to_path_buf();
        while chain.len() < MAX_CHAIN {
            let next = match self.maven_parents.get(&path) {
                Some(next) => next.clone(),
                None => {
                    let parent = self.pom_ref(&path).and_then(|p| p.parent.clone());
                    let dir = path.parent().unwrap_or(Path::new(""));
                    let next = parent.and_then(|parent| self.maven_parent(dir, &parent));
                    self.maven_parents.insert(path.clone(), next.clone());
                    next
                }
            };
            let Some(next) = next else { break };
            // Chains are short, so a scan is cheaper than a set per project.
            if next == pom || chain.contains(&next) {
                break;
            }
            chain.push(next.clone());
            path = next;
        }
        chain
    }

    /// What the POM at `path` hands down to its children (its parents' plus its own) when the
    /// project in `project_dir` is built.
    pub(in crate::maven) fn context(
        &mut self,
        path: &Path,
        project_dir: &Path,
        packaging: &str,
        depth: usize,
    ) -> Inherited {
        let (config, options) = self.config(project_dir);
        // Modules with no `-P`/`-D` options in `.mvn/maven.config` (including reactors without a
        // `.mvn` directory) share one scope instead of keying on each module's own nonexistent path.
        let shared = if options.profiles.is_empty() && options.properties.is_empty() {
            ContextScope::Default
        } else {
            ContextScope::Config(config)
        };
        let per_project = ContextScope::Project(project_dir.to_path_buf());
        // Each module spells its parent from its own folder (`mod-a/../pom.xml`).
        let real = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        for scope in [&shared, &per_project] {
            if let Some(c) = self.contexts.get(&(real.clone(), scope.clone(), packaging.to_owned())) {
                return c.clone();
            }
        }
        let Some(pom) = self.pom(path) else { return Inherited::default() };
        let dir = path.parent().unwrap_or(Path::new("")).to_path_buf();
        let mut ctx = match &pom.parent {
            Some(parent) if depth < MAX_PARENT_DEPTH => match self.parent_path(&dir, parent) {
                Some(pp) => self.context(&pp, project_dir, packaging, depth + 1),
                None => Inherited { parent_missing: true, ..Inherited::default() },
            },
            _ => {
                let parent_missing = pom.parent.is_some();
                Inherited { parent_missing, ..Inherited::default() }
            }
        };
        let parent_ref = pom.parent.clone().unwrap_or_default();
        ctx.group_id = pom.group_id.clone().or(ctx.group_id).or(Some(parent_ref.group_id.clone()));
        ctx.version = pom.version.clone().or(ctx.version).or(Some(parent_ref.version.clone()));
        ctx.properties.extend(pom.properties.iter().cloned());
        merge_by(&mut ctx.deps, &pom.deps, RawDep::key);
        merge_plugins(&mut ctx.plugins, &pom.plugins);
        merge_plugins(&mut ctx.managed_plugins, &pom.managed_plugins);
        ctx.compiler.merge(&pom.compiler);
        ctx.managed_compiler.merge(&pom.managed_compiler);
        ctx.has_extensions |= pom.has_extensions;
        let (on, implicit) = self.selection(&pom, project_dir, packaging);
        let active: Vec<&RawProfile> = pom.profiles.iter().zip(on).filter_map(|(p, on)| on.then_some(p)).collect();
        for p in &active {
            ctx.properties.extend(p.properties.iter().cloned());
            merge_by(&mut ctx.deps, &p.deps, RawDep::key);
            merge_plugins(&mut ctx.plugins, &p.plugins);
            merge_plugins(&mut ctx.managed_plugins, &p.managed_plugins);
            ctx.compiler.merge(&p.compiler);
            ctx.managed_compiler.merge(&p.managed_compiler);
            ctx.has_extensions |= p.has_extensions;
        }
        // User properties take precedence over the POM and its active profiles during interpolation.
        options.apply_properties(&mut ctx.properties);
        // A parent and a child declaring the same id are two profiles; `-Pid` turns on both.
        for (p, on) in pom.profiles.iter().zip(implicit) {
            match ctx.profiles.iter_mut().find(|(id, _)| *id == p.id) {
                Some((_, known)) => *known |= on,
                None => ctx.profiles.push((p.id.clone(), on)),
            }
        }
        ctx.per_project |= pom.profiles.iter().any(|p| p.activation.checks_files());
        ctx.inactive_system_deps |= pom
            .profiles
            .iter()
            .filter(|p| !active.iter().any(|on| std::ptr::eq(*on, *p)))
            .any(|p| p.deps.iter().any(|d| d.scope.as_deref() == Some("system")));
        // Managed dependencies: own entries win; imported BOMs fill the gaps.
        let props = self.properties_for(&pom, &ctx, &dir);
        let mut local_managed = pom.managed.clone();
        for p in &active {
            merge_by(&mut local_managed, &p.managed, RawDep::key);
        }
        let mut imported: Vec<RawDep> = Vec::new();
        for m in &local_managed {
            if m.scope.as_deref() == Some("import") && depth < MAX_PARENT_DEPTH {
                let (g, a) = (interpolate(&m.group_id, &props), interpolate(&m.artifact_id, &props));
                let v = interpolate(m.version.as_deref().unwrap_or_default(), &props);
                if let Some(bom) = self.repo_pom(&g, &a, &v) {
                    if self.importing.contains(&bom) {
                        // Maven rejects a BOM that imports itself.
                        self.incomplete = true;
                    } else {
                        self.importing.push(bom.clone());
                        imported.extend(self.resolved_managed(&bom, depth + 1).iter().cloned());
                        self.importing.pop();
                    }
                } else {
                    self.untracked_import = true;
                }
            } else if m.scope.as_deref().is_some_and(|scope| scope.contains("${")) {
                // Maven can interpolate this to "import" using properties outside the hashed POMs.
                self.untracked_import = true;
            }
        }
        let own: Vec<RawDep> = local_managed.iter().filter(|m| m.scope.as_deref() != Some("import")).cloned().collect();
        if !own.is_empty() {
            merge_by(std::rc::Rc::make_mut(&mut ctx.managed), &own, RawDep::key);
        }
        if !imported.is_empty() {
            let managed = std::rc::Rc::make_mut(&mut ctx.managed);
            let mut known: HashSet<String> = managed.iter().map(|d| d.resolved_key(&props)).collect();
            for d in imported {
                if known.insert(d.key()) {
                    managed.push(d);
                }
            }
        }
        // Only parent or `pom`-packaging contexts can be inherited; skip caching leaf modules so
        // large reactors do not retain a full managed-dependency table per module.
        if depth > 0 || pom.packaging() == "pom" {
            let scope = if ctx.per_project { per_project } else { shared };
            self.contexts.insert((real, scope, packaging.to_owned()), ctx.clone());
        }
        ctx
    }

    /// Managed dependencies of a BOM, interpolated with the BOM's own properties.
    fn resolved_managed(&mut self, bom: &Path, depth: usize) -> std::rc::Rc<Vec<RawDep>> {
        if let Some(cached) = self.resolved_boms.get(bom) {
            return cached.clone();
        }
        let dir = bom.parent().unwrap_or(Path::new("")).to_path_buf();
        let Some(pom) = self.pom(bom) else { return std::rc::Rc::new(Vec::new()) };
        let prev_incomplete = std::mem::replace(&mut self.incomplete, false);
        let ctx = self.context(bom, &dir, pom.packaging(), depth);
        let bom_incomplete = self.incomplete;
        self.incomplete |= prev_incomplete;
        let props = self.properties_for(&pom, &ctx, &dir);
        let managed: Vec<RawDep> = ctx
            .managed
            .iter()
            .map(|d| RawDep {
                group_id: interpolate(&d.group_id, &props),
                artifact_id: interpolate(&d.artifact_id, &props),
                kind: d.kind.as_deref().map(|v| interpolate(v, &props)),
                classifier: d.classifier.as_deref().map(|v| interpolate(v, &props)),
                version: d.version.as_deref().map(|v| interpolate(v, &props)),
                scope: d.scope.as_deref().map(|v| interpolate(v, &props)),
                ..d.clone()
            })
            .collect();
        let managed = std::rc::Rc::new(managed);
        if !bom_incomplete {
            self.resolved_boms.insert(bom.to_path_buf(), managed.clone());
        }
        managed
    }

    /// Inherited groupId, version and `<properties>` (including active profiles and
    /// `.mvn/maven.config`), without resolving imported BOMs (BOM imports never contribute
    /// `<properties>` in Maven).
    pub(in crate::maven) fn inherited_properties(
        &mut self,
        path: &Path,
        project_dir: &Path,
        packaging: &str,
        depth: usize,
    ) -> (Option<String>, Option<String>, HashMap<String, String>) {
        let Some(pom) = self.pom(path) else {
            return (None, None, HashMap::new());
        };
        let dir = path.parent().unwrap_or(Path::new("")).to_path_buf();
        let (mut group_id, mut version, mut props) = match &pom.parent {
            Some(parent) if depth < MAX_PARENT_DEPTH => match self.parent_path(&dir, parent) {
                Some(pp) => self.inherited_properties(&pp, project_dir, packaging, depth + 1),
                None => (None, None, HashMap::new()),
            },
            _ => (None, None, HashMap::new()),
        };
        group_id = pom.group_id.clone().or(group_id).or_else(|| pom.parent.as_ref().map(|p| p.group_id.clone()));
        version = pom.version.clone().or(version).or_else(|| pom.parent.as_ref().map(|p| p.version.clone()));
        props.extend(pom.properties.iter().cloned());
        let (on, _) = self.selection(&pom, project_dir, packaging);
        for (profile, active) in pom.profiles.iter().zip(on) {
            if active {
                props.extend(profile.properties.iter().cloned());
            }
        }
        let (_, options) = self.config(project_dir);
        options.apply_properties(&mut props);
        (group_id, version, props)
    }

    /// Properties visible in `pom`: inherited and own `<properties>` plus `project.*` built-ins.
    pub(in crate::maven) fn properties_for(
        &self,
        pom: &RawPom,
        ctx: &Inherited,
        dir: &Path,
    ) -> HashMap<String, String> {
        let mut props = ctx.properties.clone();
        let group = pom.group_id.clone().or(ctx.group_id.clone()).unwrap_or_default();
        let version = pom.version.clone().or(ctx.version.clone()).unwrap_or_default();
        let basedir = dir.to_string_lossy().into_owned();
        let mut set = |k: &str, v: &str| {
            props.insert(k.to_owned(), v.to_owned());
        };
        set("project.groupId", &group);
        set("project.artifactId", &pom.artifact_id);
        set("project.version", &version);
        set("project.packaging", pom.packaging());
        set("project.basedir", &basedir);
        set("basedir", &basedir);
        set("project.build.directory", &format!("{basedir}/target"));
        if let Some(name) = &pom.name {
            set("project.name", name);
        }
        if let Some(p) = &pom.parent {
            set("project.parent.groupId", &p.group_id);
            set("project.parent.artifactId", &p.artifact_id);
            set("project.parent.version", &p.version);
            set("parent.version", &p.version);
        }
        props
    }
}
