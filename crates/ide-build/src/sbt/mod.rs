//! sbt builds for the sbt tool window: each `build.sbt` build under the project root
//! with the projects its definition declares (`lazy val core = project`,
//! `(project in file("core"))`, `Project("core", file("core"))`), read statically —
//! sbt itself is not started.

use serde::{Deserialize, Serialize};
use specta::Type;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SbtBuild {
    /// Folder of `build.sbt`, relative to the project root (`""` for the root itself).
    pub dir: String,
    /// The launcher: a `sbt` / `sbtx` script in the build folder, else `sbt` on `PATH`.
    pub command: String,
    /// `sbt.version` of `project/build.properties`.
    pub version: Option<String>,
    /// The root project first, then the declared projects in source order.
    pub projects: Vec<SbtProject>,
    /// When sbt last evaluated this build (Unix ms); `None` before the first Reload.
    #[serde(default)]
    pub synced_at: Option<f64>,
    /// A build file changed since that evaluation.
    #[serde(default)]
    pub stale: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SbtProject {
    /// The project id tasks are scoped with (`core/compile`).
    pub id: String,
    /// Base folder relative to the build folder (`""` for the build's own).
    pub dir: String,
    /// The build's root project: its tasks run unscoped (and aggregate when sbt does).
    pub root: bool,
    /// The external libraries of the last sbt sync; empty until one ran with dependencies.
    #[serde(default)]
    pub dependencies: Vec<SbtDependency>,
}

/// The sbt builds under `root` (outermost `build.sbt` folders).
pub fn load(root: &Path) -> Vec<SbtBuild> {
    ide_core::project_roots::discover(root, &["build.sbt"])
        .into_iter()
        .filter_map(|dir| load_build(root, &dir))
        .collect()
}

/// The sbt builds of the linked folders: the saved links when there are any
/// (replacing discovery, like Gradle's), else the discovered ones.
pub fn load_linked(root: &Path, settings: &ide_core::settings::SbtSettings) -> Vec<SbtBuild> {
    let Some(dirs) = &settings.linked_projects else {
        return load(root);
    };
    let mut out: Vec<SbtBuild> = Vec::new();
    for dir in dirs {
        if let Some(build) = load_build(root, Path::new(dir))
            && !out.iter().any(|b| b.dir == build.dir)
        {
            out.push(build);
        }
    }
    out
}

fn load_build(root: &Path, dir: &Path) -> Option<SbtBuild> {
    // Linked builds are saved with forward slashes; rebuild the path so the launcher
    // and project folders use the platform's separators.
    let dir: PathBuf = root.join(dir).components().collect();
    let text = std::fs::read_to_string(dir.join("build.sbt")).ok()?;
    let rel = dir.strip_prefix(root).unwrap_or(&dir).to_string_lossy().replace('\\', "/");
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "root".to_owned());
    Some(SbtBuild {
        dir: rel,
        command: launcher(&dir),
        version: build_version(&dir),
        projects: projects(&text, &name),
        synced_at: None,
        stale: false,
    })
}

fn rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/")
}

/// Checks linked folders have a `build.sbt` and returns the form they are saved in:
/// project-relative with forward slashes inside the root, canonical absolute outside it.
pub fn normalize_linked_projects(root: &Path, dirs: &[String]) -> ide_core::IdeResult<Vec<String>> {
    let root = dunce::canonicalize(root)?;
    let mut out = Vec::new();
    for dir in dirs {
        let path = dunce::canonicalize(root.join(dir))?;
        if !path.is_dir() || !path.join("build.sbt").is_file() {
            return Err(ide_core::IdeError::invalid(format!("No sbt build in {}", path.display())));
        }
        let dir = rel(&root, &path);
        if !out.contains(&dir) {
            out.push(dir);
        }
    }
    Ok(out)
}

/// The form `normalize_linked_projects` saves `dir` in, also for a folder that no longer
/// exists, so a path the UI sends (`C:\…` on Windows) matches the saved entry.
pub fn linked_project_key(root: &Path, dir: &str) -> String {
    match (dunce::canonicalize(root), dunce::canonicalize(root.join(dir))) {
        (Ok(root), Ok(path)) => rel(&root, &path),
        _ => dir.replace('\\', "/"),
    }
}

/// The files sbt reads to define `build` (`dir` absolute): what makes its last evaluation stale.
pub fn build_files(dir: &Path) -> Vec<PathBuf> {
    let listed = |d: &Path, keep: fn(&str) -> bool| -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(d)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.file_name().and_then(|n| n.to_str()).is_some_and(keep))
            .collect();
        files.sort();
        files
    };
    let mut out = listed(dir, |n| n.ends_with(".sbt"));
    out.extend(listed(&dir.join("project"), |n| {
        (n.ends_with(".sbt") || n.ends_with(".scala") || n == "build.properties") && n != "metals.sbt"
    }));
    out
}

/// The sbt script of the build in `dir`, else the `sbt` on the PATH.
pub fn launcher(dir: &Path) -> String {
    for script in ["sbt", "sbtx"] {
        if !cfg!(windows) && dir.join(script).is_file() {
            return format!("./{script}");
        }
    }
    if cfg!(windows) && dir.join("sbt.bat").is_file() {
        return "sbt.bat".to_owned();
    }
    "sbt".to_owned()
}

fn build_version(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("project/build.properties")).ok()?;
    text.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key.trim() == "sbt.version").then(|| value.trim().to_owned())
    })
}

/// `text` with comments and the contents of string literals blanked (quotes kept),
/// byte for byte, so offsets into it are offsets into `text`.
fn mask(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let blank = |out: &mut String, c: char| {
        if c == '\n' {
            out.push('\n');
        } else {
            out.extend(std::iter::repeat_n(' ', c.len_utf8()));
        }
    };
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                out.push('"');
                let mut ahead = chars.clone();
                if ahead.next() == Some('"') && ahead.next() == Some('"') {
                    // `"""…"""`: no escapes inside.
                    chars.next();
                    chars.next();
                    out.push_str("\"\"");
                    let mut quotes = 0;
                    for c in chars.by_ref() {
                        quotes = if c == '"' { quotes + 1 } else { 0 };
                        if quotes > 0 {
                            out.push('"')
                        } else {
                            blank(&mut out, c)
                        }
                        if quotes == 3 {
                            break;
                        }
                    }
                    continue;
                }
                while let Some(c) = chars.next() {
                    if c == '"' || c == '\n' {
                        out.push(c);
                        break;
                    }
                    blank(&mut out, c);
                    if c == '\\'
                        && let Some(n) = chars.next()
                    {
                        blank(&mut out, n);
                    }
                }
            }
            '/' if chars.peek() == Some(&'/') => {
                blank(&mut out, c);
                for c in chars.by_ref() {
                    blank(&mut out, c);
                    if c == '\n' {
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                blank(&mut out, c);
                let mut prev = ' ';
                for c in chars.by_ref() {
                    blank(&mut out, c);
                    if prev == '*' && c == '/' {
                        break;
                    }
                    prev = c;
                }
            }
            _ => out.push(c),
        }
    }
    out
}

fn identifier(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start();
    if let Some(rest) = s.strip_prefix('`') {
        let end = rest.find('`')?;
        return Some((&rest[..end], &rest[end + 1..]));
    }
    let end = s.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(s.len());
    (end > 0).then(|| (&s[..end], &s[end..]))
}

/// The string literal at the start of `s` (after spaces), and the rest.
fn string_literal(s: &str) -> Option<(&str, &str)> {
    let rest = s.trim_start().strip_prefix('"')?;
    let end = rest.find('"')?;
    Some((&rest[..end], &rest[end + 1..]))
}

/// The folder of a `file("x")` / `new File("x")` at the start of `s`.
fn file_arg(s: &str) -> Option<&str> {
    let s = s.trim_start();
    let s = s.strip_prefix("file").or_else(|| s.strip_prefix("new File"))?;
    let s = s.trim_start().strip_prefix('(')?;
    string_literal(s).map(|(dir, _)| dir)
}

fn normalize_dir(dir: &str) -> String {
    let dir = dir.trim_start_matches("./").trim_end_matches('/');
    if dir == "." { String::new() } else { dir.to_owned() }
}

/// What a `lazy val <id> = <rhs>` declares: a project and its base folder. `rhs` is
/// masked (see [`mask`]); `original` is the same text unmasked, for the folder names.
fn project_of(id: &str, rhs: &str, original: &str) -> Option<String> {
    let at = |s: &str| original.get(rhs.len() - s.len()..).unwrap_or_default();
    let rhs = rhs.trim_start().trim_start_matches('(').trim_start();
    if let Some(rest) = rhs.strip_prefix("Project") {
        // `Project("id", file("dir"))` / `Project(id = "x", base = file("dir"))`.
        let args = rest.trim_start().strip_prefix('(')?;
        let base = args.find("file(").or_else(|| args.find("new File("))?;
        return file_arg(at(&args[base..])).map(normalize_dir);
    }
    let rest = rhs.strip_prefix("project")?;
    if rest.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let rest = rest.trim_start();
    let located = rest
        .strip_prefix(".in")
        .and_then(|r| r.trim_start().strip_prefix('('))
        .or_else(|| rest.strip_prefix("in ").or_else(|| rest.strip_prefix("in\t")));
    Some(match located.and_then(|l| file_arg(at(l))) {
        Some(dir) => normalize_dir(dir),
        None => id.to_owned(),
    })
}

/// The projects a build definition declares; `name` is the build folder's name, the id
/// sbt gives an implicit root project.
pub fn projects(text: &str, name: &str) -> Vec<SbtProject> {
    let masked = mask(text);
    let mut out: Vec<SbtProject> = Vec::new();
    let mut from = 0;
    while let Some(found) = masked[from..].find("val ") {
        let at = from + found;
        from = at + 4;
        if masked[..at].chars().last().is_some_and(|c| c.is_alphanumeric() || c == '_') {
            continue;
        }
        let Some((id, tail)) = identifier(&masked[from..]) else { continue };
        let Some(rhs) = tail.trim_start().strip_prefix('=') else { continue };
        if rhs.starts_with('=') || rhs.starts_with('>') {
            continue;
        }
        let Some(dir) = project_of(id, rhs, &text[masked.len() - rhs.len()..]) else { continue };
        if !out.iter().any(|p| p.id == id) {
            out.push(SbtProject { id: id.to_owned(), root: dir.is_empty(), dir, dependencies: Vec::new() });
        }
    }
    match out.iter().position(|p| p.root) {
        Some(i) => {
            let root = out.remove(i);
            out.insert(0, root);
        }
        None => {
            out.insert(0, SbtProject { id: name.to_owned(), dir: String::new(), root: true, dependencies: Vec::new() })
        }
    }
    out
}

/// The report plugin's source, compiled into the build's definition for an import only.
const REPORT_PLUGIN: &str = include_str!("report.scala");

/// Writes the report plugin into `dir` (a temporary folder outside the build) and returns the
/// `.sbt` file to pass with `--addPluginSbtFile`: it adds the plugin source to the build's
/// `project/` sources, so the plugin needs no published artifact.
pub(crate) fn write_report_plugin(dir: &Path) -> std::io::Result<PathBuf> {
    let src = dir.join("src");
    std::fs::create_dir_all(&src)?;
    std::fs::write(src.join("OpenideaReport.scala"), REPORT_PLUGIN)?;
    let literal = src.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
    let sbt = dir.join("openidea.sbt");
    std::fs::write(&sbt, format!("Compile / unmanagedSourceDirectories += file(\"{literal}\")\n"))?;
    Ok(sbt)
}

/// Prefix of the line the plugin prints per evaluated project.
const REPORT_MARKER: &str = "@openidea-model\t";

/// Prefix of the line the plugin prints per project's resolved dependencies.
const DEPS_MARKER: &str = "@openidea-deps\t";

/// Whether the plugin printed `line`: data for the parser, not something to read.
pub(crate) fn is_report_line(line: &str) -> bool {
    line.starts_with(REPORT_MARKER) || line.starts_with(DEPS_MARKER)
}

/// A project as sbt evaluated it (the import's plugin file).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportedSbtProject {
    /// The project id sbt gave it.
    pub id: String,
    /// Its `organization`; sbt defaults it to the project id, which is what a `dependsOn`
    /// sibling reports as the dependency's group.
    #[serde(default)]
    pub org: String,
    /// Its `version`, as a `dependsOn` sibling reports it.
    #[serde(default)]
    pub version: String,
    /// Absolute, the project's base directory.
    pub base: String,
    /// Absolute `Compile / unmanagedSourceDirectories`.
    #[serde(default)]
    pub main_src: Vec<String>,
    /// Absolute `Test / unmanagedSourceDirectories`.
    #[serde(default)]
    pub test_src: Vec<String>,
    /// Absolute `Compile / unmanagedResourceDirectories`.
    #[serde(default)]
    pub main_res: Vec<String>,
    /// Absolute `Test / unmanagedResourceDirectories`.
    #[serde(default)]
    pub test_res: Vec<String>,
    /// Absolute build output folder.
    #[serde(default)]
    pub target: Option<String>,
}

/// A build's sync cache is local to it, like Gradle's: nested builds cannot collide.
pub fn cache_dir(cache: &Path, build_dir: &str) -> PathBuf {
    let dir = cache.join("sbt");
    if build_dir.is_empty() {
        return dir;
    }
    dir.join(crate::gradle::dir_key(build_dir))
}

/// The projects printed by the plugin file; malformed lines are skipped.
pub fn parse_reported_projects(output: &str) -> Vec<ReportedSbtProject> {
    output.lines().filter_map(|l| serde_json::from_str(l.trim_end().strip_prefix(REPORT_MARKER)?).ok()).collect()
}

/// A module of a project's compile or test classpath, as sbt resolved it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SbtDependency {
    /// The Maven group / Ivy organisation.
    pub group: String,
    /// The artifact name, with the Scala version suffix when cross-versioned (`core_2.13`).
    pub name: String,
    /// The resolved version.
    pub version: String,
}

/// The dependency line the plugin printed for one project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportedSbtDependencies {
    /// The project id sbt gave it.
    pub id: String,
    #[serde(default)]
    pub dependencies: Vec<SbtDependency>,
}

/// The dependencies printed by the plugin file; malformed lines are skipped.
pub fn parse_reported_sbt_dependencies(output: &str) -> Vec<ReportedSbtDependencies> {
    output.lines().filter_map(|l| serde_json::from_str(l.trim_end().strip_prefix(DEPS_MARKER)?).ok()).collect()
}

/// The reported dependencies without the build's own modules: a `dependsOn` sibling is in the
/// update report as a module with the project's org, id and version, and the tool window lists
/// it as a project, not as a library.
pub fn external_dependencies(
    deps: &[ReportedSbtDependencies],
    projects: &[ReportedSbtProject],
) -> Vec<ReportedSbtDependencies> {
    let own = |p: &ReportedSbtProject, d: &SbtDependency| {
        strip_scala_suffix(&d.name) == p.id && d.group == p.org && d.version == p.version
    };
    deps.iter()
        .map(|d| ReportedSbtDependencies {
            id: d.id.clone(),
            dependencies: d.dependencies.iter().filter(|dep| !projects.iter().any(|p| own(p, dep))).cloned().collect(),
        })
        .collect()
}

/// `core_2.12` gives `core`; a name without a numeric suffix is unchanged.
fn strip_scala_suffix(name: &str) -> &str {
    match name.rfind('_') {
        Some(i) if !name[i + 1..].is_empty() && name[i + 1..].bytes().all(|b| b.is_ascii_digit() || b == b'.') => {
            &name[..i]
        }
        _ => name,
    }
}

/// Source roots of the reported projects: `(absolute folder, role, absolute folder of its
/// project)`; a folder shared by two roles keeps the first one, as for Gradle.
pub fn reported_source_roots(reported: &[ReportedSbtProject]) -> Vec<(PathBuf, crate::gradle::ReportedRoot, PathBuf)> {
    let mut out: Vec<(PathBuf, crate::gradle::ReportedRoot, PathBuf)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for p in reported {
        let base = PathBuf::from(&p.base);
        let mut add = |dir: &str, kind: crate::gradle::ReportedRoot| {
            let dir = PathBuf::from(dir);
            if seen.insert(dir.clone()) {
                out.push((dir, kind, base.clone()));
            }
        };
        for dir in &p.main_src {
            add(dir, crate::gradle::ReportedRoot::Source);
        }
        for dir in &p.test_src {
            add(dir, crate::gradle::ReportedRoot::Test);
        }
        for dir in &p.main_res {
            add(dir, crate::gradle::ReportedRoot::Resources);
        }
        for dir in &p.test_res {
            add(dir, crate::gradle::ReportedRoot::TestResources);
        }
        // The build folder of every project is excluded, as for Gradle.
        if let Some(target) = &p.target {
            add(target, crate::gradle::ReportedRoot::Excluded);
        }
    }
    out
}

#[cfg(test)]
mod tests;
