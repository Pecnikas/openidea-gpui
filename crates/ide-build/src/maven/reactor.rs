//! Which POMs belong to one reactor, and the folders it covers.

use super::{MavenModel, MavenProject};
use crate::maven::linked::{linked_poms, normalized_pom, project_rel};
use crate::maven::model::activation::{Env, ProfileActivation};
use crate::maven::model::raw::{RawProfile, parse_pom};
use crate::maven::model::resolver::Resolver;
use crate::maven::pom::goto::module_pom;
use crate::xml;
use ide_core::maven_config::interpolate;
use std::collections::{HashMap, HashSet};

use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// All projects belonging to the Maven reactor rooted at `top`, traversed through `<modules>`.
pub(crate) fn reactor_projects<'a>(m: &'a MavenModel, top: &'a MavenProject) -> Vec<&'a MavenProject> {
    reactor_projects_among(|| m.projects.iter(), top)
}

fn reactor_projects_among<'a, I: Iterator<Item = &'a MavenProject>>(
    all: impl Fn() -> I,
    top: &'a MavenProject,
) -> Vec<&'a MavenProject> {
    let mut projects = Vec::new();
    let mut pending = vec![top];
    let mut seen = HashSet::new();
    while let Some(p) = pending.pop() {
        if !seen.insert(&p.pom) {
            continue;
        }
        projects.push(p);
        pending.extend(all().filter(|child| p.modules.contains(&child.pom)));
    }
    projects
}

fn reactor_for<'a>(m: &'a MavenModel, target: &'a MavenProject) -> &'a MavenProject {
    if !target.aggregated {
        return target;
    }
    let matches =
        m.projects.iter().filter(|top| !top.aggregated && reactor_projects(m, top).iter().any(|p| p.pom == target.pom));
    nearest_top(target, matches).unwrap_or(target)
}

/// Of the reactor roots `matches` listing `target`: the nearest one above it, else the first.
fn nearest_top<'a>(
    target: &MavenProject,
    mut matches: impl Iterator<Item = &'a MavenProject>,
) -> Option<&'a MavenProject> {
    let first = matches.next();
    let ancestor = first
        .into_iter()
        .chain(matches)
        .filter(|top| top.dir.is_empty() || target.dir == top.dir || target.dir.starts_with(&format!("{}/", top.dir)))
        .max_by_key(|top| top.dir.len());
    ancestor.or(first)
}

/// Where Maven runs for the POMs of `m`, the model of the window at `root`: the folder of the
/// reactor root owning each one, by the folder of the opened or attached project and the POM, as
/// the model spells it and its real path. Empty when every reactor is in its project's own folder.
pub fn reactor_dirs(m: &MavenModel, root: &Path) -> HashMap<(PathBuf, PathBuf), PathBuf> {
    let owner = |p: &MavenProject| p.project_root.as_ref().map_or_else(|| root.to_path_buf(), PathBuf::from);
    let tops: Vec<_> = m.projects.iter().filter(|p| !p.aggregated).collect();
    // The usual project has nothing to walk for.
    if tops.iter().all(|top| root.join(&top.dir) == owner(top)) {
        return HashMap::new();
    }
    let mut out = HashMap::new();
    let owners: HashSet<PathBuf> = tops.iter().map(|top| owner(top)).collect();
    for of in owners {
        // Attached projects can hold the same POM with other modules unlinked.
        let own: Vec<_> = m.projects.iter().filter(|p| owner(p) == of).collect();
        let mut listed: HashMap<&str, (&MavenProject, Vec<&MavenProject>)> = HashMap::new();
        for top in own.iter().copied().filter(|p| !p.aggregated) {
            for p in reactor_projects_among(|| own.iter().copied(), top) {
                listed.entry(&p.pom).or_insert_with(|| (p, Vec::new())).1.push(top);
            }
        }
        for (pom, (p, tops)) in listed {
            let Some(top) = nearest_top(p, tops.into_iter()) else { continue };
            // A linked POM keeps the spelling of the settings (`../tools/pom.xml`).
            let path = root.join(pom);
            for path in dunce::canonicalize(&path).ok().into_iter().chain([path]) {
                out.insert((of.clone(), path), root.join(&top.dir));
            }
        }
    }
    out
}

/// The linked reactor root owning the project at `pom` (project-relative).
pub(crate) fn reactor_for_pom<'a>(m: &'a MavenModel, pom: &str) -> Option<&'a MavenProject> {
    m.projects.iter().find(|p| p.pom == pom).map(|target| reactor_for(m, target))
}

/// The linked reactor root owning the project at `dir` (project-relative).
pub(crate) fn reactor_for_dir<'a>(m: &'a MavenModel, dir: &str) -> Option<&'a MavenProject> {
    m.projects.iter().find(|p| p.dir == dir).map(|target| reactor_for(m, target))
}

/// `/`-separated relative path from `from` to `to`, supporting sibling (`../app`) and parent (`..`)
/// module layouts. Returns `None` when the paths do not share a root/drive.
pub(crate) fn relative_module_path(from: &Path, to: &Path) -> Option<String> {
    use std::path::Component;
    let from = crate::gradle::normalize(from);
    let to = crate::gradle::normalize(to);
    let from_comps: Vec<_> = from.components().collect();
    let to_comps: Vec<_> = to.components().collect();
    let common = from_comps.iter().zip(&to_comps).take_while(|(a, b)| a == b).count();
    let mut parts = Vec::new();
    for comp in &from_comps[common..] {
        match comp {
            Component::Normal(_) => parts.push("..".into()),
            Component::CurDir => {}
            Component::ParentDir | Component::Prefix(_) | Component::RootDir => return None,
        }
    }
    for comp in &to_comps[common..] {
        match comp {
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::ParentDir => parts.push("..".into()),
            Component::CurDir => {}
            Component::Prefix(_) | Component::RootDir => return None,
        }
    }
    Some(parts.join("/"))
}

/// Maven `-pl` selector for `module` when invoked from reactor `top` (`None` when `module` is `top`).
pub(crate) fn module_selector(root: &Path, top: &MavenProject, module: &MavenProject) -> Option<String> {
    if top.pom == module.pom {
        return None;
    }
    let base = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let resolve_dir = |dir: &str| {
        let raw = if dir.is_empty() { base.clone() } else { base.join(dir) };
        dunce::canonicalize(&raw).unwrap_or(raw)
    };
    let from = resolve_dir(&top.dir);
    let to = resolve_dir(&module.dir);
    if let Some(rel) = relative_module_path(&from, &to)
        && !rel.is_empty()
    {
        return Some(rel);
    }
    if !module.group_id.is_empty() && !module.artifact_id.is_empty() {
        Some(format!("{}:{}", module.group_id, module.artifact_id))
    } else if !module.artifact_id.is_empty() {
        Some(format!(":{}", module.artifact_id))
    } else {
        None
    }
}

// ---------------------------------------------------------------- loading

pub(super) const MAX_PROJECTS: usize = 1000;

/// The POMs that are not modules of another one: the root `pom.xml`, else the
/// shallowest `pom.xml` of each branch (a folder holding several builds). An
/// aggregate POM directly inside `src/` counts too (issue #1001: `src/pom.xml`
/// with its modules beside it, `src/app/pom.xml` and so on).
pub(super) fn top_level_poms(root: &Path, skip_dir: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    ide_core::project_roots::discover_jvm(root, &["pom.xml"], skip_dir)
        .into_iter()
        .map(|dir| dir.join("pom.xml"))
        .collect()
}

/// Whether `root` holds a Maven build (cheap: the same search as [`load`] without parsing).
pub fn is_maven_project(root: &Path) -> bool {
    !top_level_poms(root, |_| false).is_empty()
}

/// The `mvnw` nearest to `dir`. Inside `root` the walk stops at `root`. Outside it,
/// the walk stops before entering `root` or any ancestor of `root`: a sibling project
/// keeps its own wrapper, and the search does not continue to the filesystem root.
pub(super) fn wrapper(root: &Path, dir: &Path) -> String {
    let name = if cfg!(windows) { "mvnw.cmd" } else { "mvnw" };
    let root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let dir = dunce::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let external = !dir.starts_with(&root);
    let mut cur = Some(dir.as_path());
    while let Some(d) = cur {
        if d.join(name).is_file() {
            return d.join(name).to_string_lossy().into_owned();
        }
        if !external && d == root {
            break;
        }
        let Some(parent) = d.parent() else { break };
        // `parent` inside the opened project, or an ancestor of it (the common parent,
        // then the filesystem root). Stop before inspecting those.
        if external && (parent.starts_with(&root) || root.starts_with(parent)) {
            break;
        }
        cur = Some(parent);
    }
    if cfg!(windows) { "mvn.cmd".into() } else { "mvn".into() }
}

pub(super) fn is_pom_file(path: &Path) -> bool {
    path.is_file()
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| if cfg!(windows) { name.eq_ignore_ascii_case("pom.xml") } else { name == "pom.xml" })
}

type FileStamp = Option<(Option<std::time::SystemTime>, u64)>;

fn file_stamp(path: &Path) -> FileStamp {
    std::fs::metadata(path).ok().map(|m| (m.modified().ok(), m.len()))
}

/// The files a reactor walk read or looked for (POMs, `maven.config`, files of profile
/// conditions), the module folders it found outside the root, and the folders and POMs of every
/// project in the reactor (canonical, the first POM's first).
#[derive(Clone)]
pub(super) struct ReactorScan {
    stamps: Vec<(PathBuf, FileStamp)>,
    dirs: Vec<PathBuf>,
    members: Vec<PathBuf>,
    pub(super) poms: Vec<PathBuf>,
}

/// Folders of the modules that the reactor of `root/pom.xml` lists outside `root`
/// (`<module>../service-a</module>`), with their own modules in turn, including those of
/// the active profiles. An `unlinked` POM leaves out its modules too. A folder that
/// holds `root` (`<module>..</module>`) is not a module beside the project and is skipped.
/// Callers keep the outermost directory only. Memoized on the modification times and sizes of
/// the files it read: content roots are read on hot paths (every references search, Find in Files).
pub fn reactor_external_dirs(root: &Path, activation: &ProfileActivation, unlinked: &[String]) -> Vec<PathBuf> {
    reactor(root, &root.join("pom.xml"), activation, unlinked).dirs
}

/// Folders of every project in the reactor of `root/pom.xml` (canonical): `root` itself and its
/// modules, theirs in turn, including those of the active profiles. A POM elsewhere below `root`
/// that no `<module>` reaches is a separate build.
pub fn reactor_member_dirs(root: &Path, activation: &ProfileActivation) -> Vec<PathBuf> {
    reactor(root, &root.join("pom.xml"), activation, &[]).members
}

/// The reactor of the POM `first` in the project `root`.
pub(super) fn reactor(root: &Path, first: &Path, activation: &ProfileActivation, unlinked: &[String]) -> ReactorScan {
    type Memo = HashMap<(PathBuf, PathBuf, ProfileActivation, Vec<String>), ReactorScan>;
    static MEMO: std::sync::LazyLock<Mutex<Memo>> = std::sync::LazyLock::new(Default::default);
    let key = (root.to_path_buf(), first.to_path_buf(), activation.clone(), unlinked.to_vec());
    if let Some(scan) = MEMO.lock().unwrap_or_else(|e| e.into_inner()).get(&key)
        && scan.stamps.iter().all(|(path, stamp)| file_stamp(path) == *stamp)
    {
        return scan.clone();
    }
    let scan = scan_reactor(root, first, activation, unlinked);
    MEMO.lock().unwrap_or_else(|e| e.into_inner()).insert(key, scan.clone());
    scan
}

/// Reads only the POMs the reactor lists (no parent resolution and no directory walk).
fn scan_reactor(root: &Path, first: &Path, activation: &ProfileActivation, unlinked: &[String]) -> ReactorScan {
    let canonical_root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut resolver = Resolver::new(None, activation.clone());
    let unlinked: HashSet<String> = unlinked.iter().map(|p| normalized_pom(p.trim())).collect();
    let mut scan = ReactorScan {
        stamps: vec![(first.to_path_buf(), file_stamp(first))],
        dirs: Vec::new(),
        members: Vec::new(),
        poms: Vec::new(),
    };
    let mut stamped: HashSet<PathBuf> = HashSet::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut pending = vec![first.to_path_buf()];
    while let Some(path) = pending.pop() {
        if seen.len() >= MAX_PROJECTS {
            break;
        }
        let canonical = dunce::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !seen.insert(canonical.clone()) || unlinked.contains(&project_rel(&canonical_root, &canonical)) {
            continue;
        }
        let Some(pom) = xml::read_text(&path).as_deref().and_then(parse_pom) else { continue };
        let dir = path.parent().unwrap_or(root).to_path_buf();
        let dir_canon = dunce::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        scan.members.push(dir_canon.clone());
        scan.poms.push(canonical);
        if !dir_canon.starts_with(&canonical_root) {
            if canonical_root.starts_with(&dir_canon) {
                continue;
            }
            scan.dirs.push(dir_canon);
        }
        let (config_file, config) = resolver.config(&dir);
        let env = Env { activation, config: &config, basedir: &dir, packaging: pom.packaging() };
        let mut files = vec![config_file];
        let conditions = env.conditions(&pom.profiles, &pom.properties, &mut files);
        let on = env.select(&pom.profiles, &conditions, None);
        for file in files {
            if stamped.insert(file.clone()) {
                let stamp = file_stamp(&file);
                scan.stamps.push((file, stamp));
            }
        }
        let active: Vec<&RawProfile> = pom.profiles.iter().zip(on).filter_map(|(p, on)| on.then_some(p)).collect();
        let mut props: HashMap<String, String> =
            pom.properties.iter().chain(active.iter().flat_map(|p| &p.properties)).cloned().collect();
        config.apply_properties(&mut props);
        for module in pom.modules.iter().chain(active.iter().flat_map(|p| &p.modules)) {
            let module = interpolate(module, &props);
            if module.contains("${") {
                continue;
            }
            let mp = module_pom(&dir, &module);
            scan.stamps.push((mp.clone(), file_stamp(&mp)));
            if mp.is_file() {
                pending.push(mp);
            }
        }
    }
    scan
}

/// Whether `root` holds a Maven build or the settings link one inside it.
pub fn has_projects(root: &Path, settings: &ide_core::settings::MavenSettings) -> bool {
    has_projects_skipping(root, settings, |_| false)
}

/// Check for Maven projects without parsing POMs in the project model.
pub fn has_projects_skipping(
    root: &Path,
    settings: &ide_core::settings::MavenSettings,
    skip_dir: impl Fn(&Path) -> bool,
) -> bool {
    !top_level_poms(root, skip_dir).is_empty() || !linked_poms(root, &settings.linked_projects).is_empty()
}

/// Exclusions apply only to the walk. Explicit links and declared modules are read by path.
pub(crate) fn project_poms(root: &Path, linked: &[String], skip_dir: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut tops = top_level_poms(root, skip_dir);
    for pom in linked_poms(root, linked) {
        if !tops.contains(&pom) {
            tops.push(pom);
        }
    }
    tops
}
