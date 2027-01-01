//! What is deployed: archives, exploded folders, and keeping them current.

use super::invalid;
use crate::RunConfig;
use ide_core::IdeResult;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The deployment fields of a Tomcat config; the first deployment keeps them as plain params.
const DEPLOYMENT_KEYS: [&str; 6] =
    ["deployment", "artifact", "artifactName", "deploymentPath", "contextPath", "contextDescriptor"];

/// One more deployment of a Tomcat config (IDEA's Deployment list), stored as JSON in
/// `extraDeployments`; the first one is the config's own params.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ExtraDeployment {
    deployment: Option<String>,
    artifact: Option<String>,
    artifact_name: Option<String>,
    deployment_path: Option<String>,
    context_path: Option<String>,
    context_descriptor: Option<String>,
    /// The artifact's module, as `cwd` is for the first deployment.
    module: Option<String>,
}

/// Every deployment of `config` as a config of its own: the first is `config`, each further one
/// carries its fields in place of the first's and `deploymentIndex` (from 1), which gives it its
/// own state directory (see [`state_dir`]).
pub fn deployment_configs(config: &RunConfig) -> IdeResult<Vec<RunConfig>> {
    let mut configs = vec![config.clone()];
    let Some(raw) = config.extras.params.get("extraDeployments").filter(|s| !s.trim().is_empty()) else {
        return Ok(configs);
    };
    let extras: Vec<ExtraDeployment> =
        serde_json::from_str(raw).map_err(|e| invalid(format!("Invalid Tomcat deployments: {e}")))?;
    for (i, extra) in extras.into_iter().enumerate() {
        let mut sub = config.clone();
        let p = &mut sub.extras.params;
        p.remove("extraDeployments");
        for key in DEPLOYMENT_KEYS {
            p.remove(key);
        }
        let fields = [
            ("deployment", extra.deployment),
            ("artifact", extra.artifact),
            ("artifactName", extra.artifact_name),
            ("deploymentPath", extra.deployment_path),
            ("contextPath", extra.context_path),
            ("contextDescriptor", extra.context_descriptor),
        ];
        for (key, value) in fields {
            if let Some(value) = value.filter(|v| !v.is_empty()) {
                p.insert(key.into(), value);
            }
        }
        p.insert("deploymentIndex".into(), (i + 1).to_string());
        sub.cwd = extra.module.filter(|m| !m.is_empty()).map(|m| PathBuf::from(m).into());
        configs.push(sub);
    }
    Ok(configs)
}

/// Where a deployment keeps its built-archive records and exploded copy: the runtime base for
/// the first deployment, `deployments/<n>` below it for the others.
pub fn state_dir(base: &Path, config: &RunConfig) -> PathBuf {
    match config.extras.params.get("deploymentIndex").and_then(|i| i.parse::<u32>().ok()).filter(|i| *i > 0) {
        Some(i) => base.join("deployments").join(i.to_string()),
        None => base.to_path_buf(),
    }
}

/// The archive records a build leaves in a deployment's state directory, kept across launches.
pub(super) const ARTIFACT_RECORDS: [&str; 4] =
    ["artifact-path.txt", "artifact-id.txt", "artifact-options.txt", "artifact-project.txt"];

pub(super) fn copy_tree(from: &Path, to: &Path) -> IdeResult<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Synchronize an archive into a private exploded deployment, preserving unchanged class timestamps.
pub fn explode(war: &Path, destination: &Path, resources_only: bool) -> IdeResult<()> {
    explode_files(war, destination, resources_only).map(drop)
}

fn explode_files(
    war: &Path,
    destination: &Path,
    resources_only: bool,
) -> IdeResult<std::collections::HashSet<PathBuf>> {
    let mut zip = zip::ZipArchive::new(fs::File::open(war)?).map_err(invalid)?;
    fs::create_dir_all(destination)?;
    let mut expected = std::collections::HashSet::new();
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(invalid)?;
        let path = entry.enclosed_name().ok_or_else(|| invalid("WAR contains an invalid path"))?;
        expected.insert(path.clone());
        if entry.is_dir() {
            continue;
        }
        if resources_only && (path.extension().is_some_and(|e| e == "class") || path.starts_with("WEB-INF/lib")) {
            continue;
        }
        let target = destination.join(&path);
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes)?;
        if fs::read(&target).ok().as_deref() != Some(&bytes) {
            fs::create_dir_all(target.parent().unwrap_or(destination))?;
            fs::write(target, bytes)?;
        }
    }
    fn remove_stale(
        root: &Path,
        dir: &Path,
        expected: &std::collections::HashSet<PathBuf>,
        resources: bool,
    ) -> IdeResult<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                remove_stale(root, &path, expected, resources)?;
            } else {
                let rel = path.strip_prefix(root).map_err(invalid)?;
                if !expected.contains(rel)
                    && !(resources && (rel.extension().is_some_and(|e| e == "class") || rel.starts_with("WEB-INF/lib")))
                {
                    fs::remove_file(path)?;
                }
            }
        }
        Ok(())
    }
    remove_stale(destination, destination, &expected, resources_only)?;
    Ok(expected)
}

#[derive(Default, Serialize, Deserialize)]
struct SyncManifest {
    files: std::collections::BTreeSet<String>,
    dependencies: Option<std::collections::BTreeSet<PathBuf>>,
    resources_only: bool,
}

impl SyncManifest {
    fn save(&self, base: &Path) -> IdeResult<()> {
        fs::write(base.join("synced-files.json"), serde_json::to_vec(self).map_err(invalid)?)?;
        Ok(())
    }
}

// Only source-backed entries belong to the incremental copier. Generated files and
// overlays in the WAR must survive deletions from the module's source trees.
fn record_deployment(
    base: &Path,
    module: &Path,
    entries: std::collections::HashSet<PathBuf>,
    resources_only: bool,
) -> IdeResult<()> {
    let mut sources = web_sources(module);
    for path in ["target/classes", "src/main/resources", "build/classes/java/main", "build/resources/main"] {
        sources.push((module.join(path), PathBuf::from("WEB-INF/classes")));
    }
    sources.retain(|(source, _)| source.is_dir());
    let files = entries
        .into_iter()
        .filter(|entry| {
            sources
                .iter()
                .any(|(source, prefix)| entry.strip_prefix(prefix).is_ok_and(|rel| source.join(rel).is_file()))
        })
        .map(|entry| entry.to_string_lossy().replace('\\', "/"))
        .collect();
    SyncManifest { files, dependencies: None, resources_only }.save(base)
}

/// Updates the exploded artifact deployment from the module's own class output directories and
/// its web resources ([`web_sources`]), file by file and only what changed, instead of
/// rebuilding and re-exploding the WAR. `module` and `class_paths` are absolute.
/// `Ok(false)`: not possible this way (not deployed from the artifact yet, the module's output
/// isn't on the classpath, or a module it depends on was compiled since the last update, whose
/// archive in `WEB-INF/lib` would be stale) — rebuild the WAR instead.
pub fn sync_outputs(
    base: &Path,
    module: &Path,
    class_paths: &[PathBuf],
    recorded_output: Option<&Path>,
    resources_only: bool,
) -> IdeResult<bool> {
    let dest = base.join("deployment");
    let manifest = base.join("synced-files.json");
    let since = [base.join("artifact-path.txt"), manifest.clone()]
        .iter()
        .filter_map(|p| fs::metadata(p).and_then(|m| m.modified()).ok())
        .max();
    let Some(since) = since else { return Ok(false) };
    if !dest.join("WEB-INF").is_dir() {
        return Ok(false);
    }
    // The IDE's Java build knows the module's output, which may be anywhere. Only that belongs in
    // WEB-INF/classes.
    let (own, others): (Vec<_>, Vec<_>) = class_paths
        .iter()
        .filter(|p| p.is_dir())
        .partition(|p| recorded_output.map_or_else(|| p.starts_with(module), |out| p.as_path() == out));
    if own.is_empty() {
        tracing::debug!("Tomcat update needs a WAR rebuild: no module output on the classpath");
        return Ok(false);
    }
    if others.iter().any(|d| modified_since(d, since)) {
        tracing::debug!("Tomcat update needs a WAR rebuild: a dependency changed");
        return Ok(false);
    }
    let previous = match fs::read(&manifest) {
        Ok(bytes) => match serde_json::from_slice::<SyncManifest>(&bytes) {
            Ok(state) => state,
            Err(_) => return Ok(false),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => SyncManifest::default(),
        Err(e) => return Err(e.into()),
    };
    // A resource-only extraction leaves WEB-INF/lib untouched. The next class update
    // must install the full archive, even if a subsequent build writes no new class.
    if previous.resources_only && !resources_only {
        return Ok(false);
    }
    let (sources, filtered) = web_layout(module);
    if filtered {
        return Ok(false);
    }
    let dependencies: std::collections::BTreeSet<_> =
        class_paths.iter().filter(|p| !own.contains(p)).cloned().collect();
    // The archive owns WEB-INF/lib. Detect additions and removals, including jars with
    // old timestamps, and build file edits before the first incremental update.
    let newer = |path: &Path| fs::metadata(path).and_then(|m| m.modified()).is_ok_and(|time| time > since);
    if previous.dependencies.as_ref().is_some_and(|old| old != &dependencies)
        || dependencies.iter().any(|p| p.is_file() && newer(p))
        || ["pom.xml", "build.gradle", "build.gradle.kts"].iter().any(|name| newer(&module.join(name)))
    {
        return Ok(false);
    }
    let mut current = std::collections::BTreeSet::new();
    let classes = dest.join("WEB-INF/classes");
    for dir in own {
        sync_tree(dir, dir, &classes, Path::new("WEB-INF/classes"), resources_only, &mut current)?;
    }
    for (dir, target) in sources {
        if dir.is_dir() {
            sync_tree(&dir, &dir, &dest.join(&target), &target, resources_only, &mut current)?;
        }
    }
    if resources_only {
        current.extend(previous.files.iter().filter(|p| p.ends_with(".class")).cloned());
    }
    for rel in previous.files.difference(&current) {
        let path = dest.join(rel);
        if path.is_file() {
            fs::remove_file(path)?;
        }
    }
    SyncManifest { files: current, dependencies: Some(dependencies), resources_only: previous.resources_only }
        .save(base)?;
    Ok(true)
}

/// The folders whose files the WAR puts at its root (or under the second path): the web app
/// folder (`src/main/webapp`, maven-war-plugin's `warSourceDirectory`, Gradle's
/// `webAppDirName` / `webAppDirectory`), then maven-war-plugin's `webResources`.
pub fn web_sources(module: &Path) -> Vec<(PathBuf, PathBuf)> {
    web_layout(module).0
}

fn web_layout(module: &Path) -> (Vec<(PathBuf, PathBuf)>, bool) {
    let rel = |dir: &str| {
        let dir = ["${project.basedir}/", "${basedir}/"].iter().find_map(|p| dir.strip_prefix(p)).unwrap_or(dir);
        module.join(dir.trim())
    };
    if let Ok(pom) = fs::read_to_string(module.join("pom.xml"))
        && let Some(war) = war_plugin(&pom)
    {
        let mut out = vec![(rel(tag(war, "warSourceDirectory").unwrap_or("src/main/webapp")), PathBuf::new())];
        let mut filtered = false;
        let mut rest = tag_block(war, "webResources").unwrap_or_default();
        while let Some(start) = rest.find("<resource>") {
            let end = rest[start..].find("</resource>").map_or(rest.len(), |e| start + e);
            let resource = &rest[start..end];
            filtered |= tag(resource, "filtering").is_some_and(|v| !v.eq_ignore_ascii_case("false"));
            if let Some(dir) = tag(resource, "directory") {
                out.push((rel(dir), PathBuf::from(tag(resource, "targetPath").unwrap_or_default())));
            }
            rest = &rest[end..];
        }
        return (out, filtered);
    }
    let gradle = ["build.gradle", "build.gradle.kts"].iter().find_map(|f| fs::read_to_string(module.join(f)).ok());
    let web_app_dir = gradle.as_deref().and_then(|text| {
        text.lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .find(|l| l.contains("webAppDirName") || l.contains("webAppDirectory"))
            .and_then(|l| l.split(['"', '\'']).nth(1).map(str::to_owned))
    });
    (vec![(rel(web_app_dir.as_deref().unwrap_or("src/main/webapp")), PathBuf::new())], false)
}

/// The `<plugin>` element of maven-war-plugin in `pom`, if it is configured there.
fn war_plugin(pom: &str) -> Option<&str> {
    let at = pom.find("<artifactId>maven-war-plugin</artifactId>")?;
    let start = pom[..at].rfind("<plugin>")?;
    let end = pom[at..].find("</plugin>").map_or(pom.len(), |e| at + e);
    Some(&pom[start..end])
}

/// The text of the first `<name>` element in `xml`.
pub(super) fn tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    tag_block(xml, name).map(str::trim).filter(|t| !t.is_empty())
}

fn tag_block<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let start = xml.find(&open)? + open.len();
    let end = start + xml[start..].find(&format!("</{name}>"))?;
    Some(&xml[start..end])
}

fn modified_since(dir: &Path, since: std::time::SystemTime) -> bool {
    let Ok(entries) = fs::read_dir(dir) else { return false };
    entries.flatten().any(|e| match e.file_type() {
        Ok(t) if t.is_dir() => modified_since(&e.path(), since),
        Ok(t) if t.is_file() => e.metadata().and_then(|m| m.modified()).is_ok_and(|m| m > since),
        _ => false,
    })
}

/// Copies changed files of `from` (below `root`) to `to`; unchanged files keep their timestamps,
/// so Tomcat only reloads when a class really changed. Records each source file as `prefix/rel`.
fn sync_tree(
    root: &Path,
    from: &Path,
    to: &Path,
    prefix: &Path,
    resources_only: bool,
    seen: &mut std::collections::BTreeSet<String>,
) -> IdeResult<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            sync_tree(root, &path, to, prefix, resources_only, seen)?;
            continue;
        }
        if !kind.is_file() {
            continue;
        }
        let rel = path.strip_prefix(root).map_err(invalid)?;
        seen.insert(prefix.join(rel).to_string_lossy().replace('\\', "/"));
        if resources_only && rel.extension().is_some_and(|e| e == "class") {
            continue;
        }
        let target = to.join(rel);
        let bytes = fs::read(&path)?;
        if fs::read(&target).ok().as_deref() != Some(&bytes) {
            fs::create_dir_all(target.parent().unwrap_or(to))?;
            fs::write(target, bytes)?;
        }
    }
    Ok(())
}

/// A built `*.war` under a module's usual output directory (`target/`, `build/libs/`).
fn is_war(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("war"))
}

/// The module directory a config's `cwd` names (absolute, or relative to the project root).
fn module_dir(root: &Path, module: Option<&Path>) -> PathBuf {
    match module {
        Some(m) if m.is_absolute() => m.to_path_buf(),
        Some(m) => root.join(m),
        None => root.to_path_buf(),
    }
}

/// The module directory a Tomcat config's WAR belongs to. Created configs carry it as `cwd`
/// (set from the selected artifact); when it is missing, the selected artifact id still names
/// the module — `maven:<pom>` its POM, `gradle:…` its build — instead of falling back to the
/// project root, whose own `src` rarely exists and would make every launch look current.
pub(super) fn artifact_module_dir(root: &Path, config: &RunConfig) -> PathBuf {
    if config.cwd.is_some() {
        return module_dir(root, config.cwd.as_ref().map(|c| c.0.as_path()));
    }
    let selected = config.extras.params.get("artifact").filter(|s| !s.is_empty());
    if let Some(id) = selected {
        if let Some(pom) = id.strip_prefix("maven:") {
            // `maven:pom.xml` is the root module itself.
            return match Path::new(pom).parent().filter(|p| !p.as_os_str().is_empty()) {
                Some(dir) => root.join(dir),
                None => root.to_path_buf(),
            };
        }
        if let Some(rest) = id.strip_prefix("gradle:") {
            // `gradle:<project path>` for the root build, else `gradle:["<build dir>", "<path>"]`.
            if let Ok((dir, path)) = serde_json::from_str::<(String, String)>(rest) {
                return root.join(gradle_module_dir(&dir, &path));
            }
            if !rest.trim_matches(':').is_empty() {
                return root.join(gradle_module_dir("", rest));
            }
        }
    }
    root.to_path_buf()
}

/// Maps a Gradle project path (`:` for the build itself, `:web` for a subproject) below its
/// build directory. Custom `projectDir` mappings are invisible here, so this is the
/// conventional layout; still closer than the project root.
fn gradle_module_dir(dir: &str, path: &str) -> PathBuf {
    let mut module = PathBuf::from(dir);
    let rel = path.trim_start_matches(':').replace(':', "/");
    if !rel.is_empty() {
        module.push(rel);
    }
    module
}

/// The newest modification time of `path` or, for a directory, anything below it.
fn newest_mtime_under(path: &Path) -> Option<std::time::SystemTime> {
    let meta = fs::metadata(path).ok()?;
    let mut newest = meta.modified().ok();
    if meta.is_dir() {
        for entry in fs::read_dir(path).ok()?.flatten() {
            if let Some(time) = newest_mtime_under(&entry.path())
                && newest.is_none_or(|cur| time > cur)
            {
                newest = Some(time);
            }
        }
    }
    newest
}

/// The newest `*.war` a build tool left in the module's output directories. Used when no
/// build ran this launch and nothing was recorded, so a project that was already built can
/// start directly (IDEA deploys the existing artifact instead of rebuilding it).
fn find_built_war(root: &Path, module: Option<&Path>) -> Option<PathBuf> {
    let module = module_dir(root, module);
    let mut newest: Option<(std::time::SystemTime, PathBuf)> = None;
    for dir in [module.join("target"), module.join("build/libs")] {
        let Ok(entries) = fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() && is_war(&path) {
                let modified = entry.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
                if newest.as_ref().is_none_or(|(at, _)| modified > *at) {
                    newest = Some((modified, path));
                }
            }
        }
    }
    newest.map(|(_, path)| path)
}

pub(super) fn recorded_artifact(base: &Path, config: &RunConfig) -> Option<PathBuf> {
    let id = fs::read_to_string(base.join("artifact-id.txt")).ok();
    let selected = config.extras.params.get("artifact").filter(|s| !s.is_empty());
    if selected.is_some_and(|s| id.as_deref().map(str::trim) != Some(s.as_str())) {
        return None;
    }
    let path = PathBuf::from(fs::read_to_string(base.join("artifact-path.txt")).ok()?.trim());
    // A later jar:jar goal can replace Maven's project.artifact.file (#12419). Only accept
    // the sibling WAR if it was produced since the WAR module probe, never a previous build.
    if id.is_some_and(|id| id.trim().starts_with("maven:"))
        && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("jar"))
        && !path.is_dir()
        && let Ok(probe) = fs::metadata(base.join("artifact-project.txt")).and_then(|m| m.modified())
    {
        let war = path.with_extension("war");
        if let Ok(meta) = fs::metadata(&war)
            && meta.is_file()
            && meta.modified().is_ok_and(|time| time >= probe)
        {
            return Some(war);
        }
    }
    Some(path)
}

/// Whether the WAR a Tomcat config deploys is newer than the module's sources, so its
/// "Before launch › Build" task can be skipped (IDEA's up-to-date check). Conservative:
/// a missing WAR or a newer source/build file means it is not current. Besides the WAR
/// module's sources, web resources and build files, the sources and build files of every
/// module in `modules` (project-relative build modules) are inspected: a mapper XML or
/// class in a module the WAR depends on is packaged into it as a JAR.
pub fn artifact_is_current(root: &Path, base: &Path, config: &RunConfig, modules: &[PathBuf]) -> bool {
    let p = &config.extras.params;
    if p.get("deployment").map(String::as_str).unwrap_or("artifact") != "artifact" {
        return true;
    }
    let module = artifact_module_dir(root, config);
    let war = match recorded_artifact(base, config) {
        Some(war) if (war.is_file() && is_war(&war)) || war.is_dir() => war,
        // Deployment uses the matching record. Rebuild it instead of checking an unrelated WAR.
        Some(_) => return false,
        None => match find_built_war(root, Some(&module)) {
            Some(war) => war,
            None => return false,
        },
    };
    let Some(war_time) = newest_mtime_under(&war) else { return false };
    let mut newest = newest_mtime_under(&module.join("src"));
    // Web content packaged from outside `src` (a custom `warSourceDirectory`, `webResources`
    // directories, a custom Gradle web app dir) also lands in the WAR — the running-session
    // sync copies it from these same folders — so a save there must rebuild too (#2685).
    for (dir, _) in web_sources(&module) {
        if let Some(time) = newest_mtime_under(&dir)
            && newest.is_none_or(|cur| time > cur)
        {
            newest = Some(time);
        }
    }
    let other_modules = modules.iter().map(|m| root.join(m));
    for dir in [module.clone(), root.to_path_buf()].into_iter().chain(other_modules) {
        if dir != module
            && let Some(time) = newest_mtime_under(&dir.join("src"))
            && newest.is_none_or(|cur| time > cur)
        {
            newest = Some(time);
        }
        for name in ["pom.xml", "build.gradle", "build.gradle.kts"] {
            if let Ok(time) = fs::metadata(dir.join(name)).and_then(|m| m.modified())
                && newest.is_none_or(|cur| time > cur)
            {
                newest = Some(time);
            }
        }
    }
    newest.is_none_or(|time| time <= war_time)
}

pub fn deployment(root: &Path, base: &Path, config: &RunConfig, resources_only: bool) -> IdeResult<PathBuf> {
    let p = &config.extras.params;
    match p.get("deployment").map(String::as_str).unwrap_or("artifact") {
        "artifact" => {
            // A build run this launch records its archive here. Without one (Before launch ›
            // Build removed, as IDEA allows), reuse the last build's archive, or an archive a
            // build tool already left in the module output, instead of rebuilding.
            let module = artifact_module_dir(root, config);
            let war = match recorded_artifact(base, config) {
                Some(path) if path.is_file() && is_war(&path) => path,
                Some(path) if path.is_dir() => return Ok(path),
                Some(path) => {
                    return Err(invalid(format!("The built WAR artifact does not exist: {}", path.display())));
                }
                None => find_built_war(root, Some(module.as_path())).ok_or_else(|| {
                    invalid("No built WAR artifact found - build the project first, or add 'Build' to Before launch")
                })?,
            };
            let dest = base.join("deployment");
            let entries = explode_files(&war, &dest, resources_only)?;
            record_deployment(base, &module, entries, resources_only)?;
            Ok(dest)
        }
        kind @ ("war" | "directory") => {
            let value = p
                .get("deploymentPath")
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| invalid("Choose a WAR file or exploded directory"))?;
            let path = root.join(value);
            let path = dunce::canonicalize(&path)
                .map_err(|e| invalid(format!("Invalid Tomcat deployment: {} ({e})", path.display())))?;
            if (kind == "war" && (!path.is_file() || !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("war"))))
                || (kind == "directory" && !path.is_dir())
            {
                return Err(invalid(format!("Invalid Tomcat deployment: {}", path.display())));
            }
            Ok(path)
        }
        _ => Err(invalid("Unknown Tomcat deployment type")),
    }
}
