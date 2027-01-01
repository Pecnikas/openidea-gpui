//! A Java project without a build tool, built from its Project Structure: `javac` compiles
//! the source roots to the module's output folder against the project libraries and the
//! Web facet's `WEB-INF/lib`, and the resources are copied next to the classes; tests the
//! same way into the test output, which also sees the production classes.
use super::single;
use super::*;
use crate::compile::output::normalize;
use crate::compile::output::parse::Format;
use crate::compile::plans::rel_str;
use crate::compile::single::find_javac;
use ide_core::jar_manifest::push_header;
use ide_core::settings::{
    ArtifactConfig, ArtifactKind, DependencyScope, ModuleStructureSettings, ProjectStructureSettings, jar_files,
    split_jar_glob,
};
use ide_core::{CancellationToken, IdeError, IdeResult, Severity};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;
use std::time::UNIX_EPOCH;

/// The roots of the project as the IDE resolved them (absolute folders).
#[derive(Clone, Debug, Default)]
pub struct StructureRoots {
    pub sources: Vec<PathBuf>,
    pub tests: Vec<PathBuf>,
    pub resources: Vec<PathBuf>,
    pub test_resources: Vec<PathBuf>,
    pub excluded: Vec<PathBuf>,
    /// Extra javac arguments (Compiler › Additional command line parameters), after the IDE's own.
    pub javac_options: Vec<String>,
    /// javac's `-encoding` for the sources: the project's file encoding (`None`: UTF-8).
    pub encoding: Option<String>,
}

impl StructureRoots {
    fn encoding(&self) -> &str {
        self.encoding.as_deref().map(str::trim).filter(|e| !e.is_empty()).unwrap_or("UTF-8")
    }
}

/// The JDK compiling the project.
#[derive(Clone, Debug)]
pub struct StructureJdk {
    pub home: PathBuf,
    pub major: u32,
}

/// Where the project's classes go: `<compiler output>/production/<module>` and
/// `<compiler output>/test/<module>` (`out` by default), unless the module names its own.
pub fn structure_outputs(root: &Path, ps: &ProjectStructureSettings) -> (PathBuf, PathBuf) {
    let module = root_module(root, ps);
    let name = module_name(root);
    let base = resolve_dir(root, &ps.compiler_output).unwrap_or_else(|| root.join("out"));
    let main = module
        .and_then(|m| resolve_dir(root, &m.compiler_output))
        .unwrap_or_else(|| base.join("production").join(&name));
    let test = module
        .and_then(|m| resolve_dir(root, &m.test_compiler_output))
        .unwrap_or_else(|| base.join("test").join(&name));
    (main, test)
}

/// Whether Rebuild may delete the output folder `dir`: never the project folder or one above
/// it, nor a folder that holds or lies inside a source, test or resource root.
fn deletable_output(dir: &Path, root: &Path, roots: &StructureRoots) -> bool {
    let dir = normalize(dir);
    let overlaps = |r: &PathBuf| {
        let r = normalize(r);
        r.starts_with(&dir) || dir.starts_with(&r)
    };
    !normalize(root).starts_with(&dir)
        && !roots.sources.iter().chain(&roots.tests).chain(&roots.resources).chain(&roots.test_resources).any(overlaps)
}

fn module_name(root: &Path) -> String {
    root.file_name().map_or_else(|| "project".to_owned(), |n| n.to_string_lossy().into_owned())
}

fn root_module<'a>(root: &Path, ps: &'a ProjectStructureSettings) -> Option<&'a ModuleStructureSettings> {
    ps.modules.get(".").or_else(|| ps.module_settings(root, root))
}

fn resolve_dir(root: &Path, value: &str) -> Option<PathBuf> {
    let value = value.trim();
    (!value.is_empty()).then(|| root.join(value))
}

/// `.java` files below `dir`, not inside an excluded folder or another root of `skip`.
fn java_files(dir: &Path, excluded: &[PathBuf], out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let path = e.path();
        match e.file_type() {
            Ok(t) if t.is_dir() && !excluded.iter().any(|x| path.starts_with(x)) => {
                java_files(&path, excluded, out);
            }
            Ok(t) if t.is_file() && path.extension().is_some_and(|x| x == "java") => out.push(path),
            _ => {}
        }
    }
}

/// Resolves library classpath items for `scope`, parameterized by how each library path
/// and Web facet `WEB-INF/lib` folder is expanded.
fn collect_libraries<T: PartialEq>(
    root: &Path,
    ps: &ProjectStructureSettings,
    test: bool,
    mut on_lib_path: impl FnMut(&str) -> Vec<T>,
    mut on_web_lib: impl FnMut(&Path) -> Vec<T>,
) -> Vec<T> {
    let wanted = |scope: DependencyScope| match scope {
        DependencyScope::Compile | DependencyScope::Provided => true,
        DependencyScope::Test => test,
        DependencyScope::Runtime => false,
    };
    let mut out: Vec<T> = Vec::new();
    let mut add = |entry: T| {
        if !out.contains(&entry) {
            out.push(entry);
        }
    };
    let module_deps = root_module(root, ps).map(|m| m.dependencies.as_slice()).unwrap_or_default();
    for lib in &ps.libraries {
        // A library a module dependency names takes that dependency's scope.
        let scope =
            module_deps.iter().find(|d| d.kind == "library" && d.target == lib.name).map_or(lib.scope, |d| d.scope);
        if wanted(scope) {
            for class in &lib.classes {
                for entry in on_lib_path(class) {
                    add(entry);
                }
            }
        }
    }
    for dep in module_deps.iter().filter(|d| d.kind == "library" && wanted(d.scope)) {
        if !ps.libraries.iter().any(|l| l.name == dep.target) && !dep.target.trim().is_empty() {
            for entry in on_lib_path(&dep.target) {
                add(entry);
            }
        }
    }
    for facet in ps.facets.iter().filter(|f| f.kind == "web") {
        let lib = web_root(root, facet).join("WEB-INF").join("lib");
        if lib.is_dir() {
            for entry in on_web_lib(&lib) {
                add(entry);
            }
        }
    }
    out
}

/// Folders and archives of the libraries a module compiles against, for `scope`.
fn library_entries(root: &Path, ps: &ProjectStructureSettings, test: bool) -> Vec<String> {
    collect_libraries(
        root,
        ps,
        test,
        |class| class_entries(root, class),
        |lib| vec![format!("{}{}*", lib.to_string_lossy(), std::path::MAIN_SEPARATOR)],
    )
}

/// Concrete JAR files and class folders a module compiles against, for `scope`.
fn library_paths(root: &Path, ps: &ProjectStructureSettings, test: bool) -> Vec<PathBuf> {
    collect_libraries(root, ps, test, |class| library_files(root, class), |lib| jar_files(lib, false))
}

/// The web resource folder of a Web facet: its own, else the folder holding `WEB-INF/web.xml`.
fn web_root(root: &Path, facet: &ide_core::settings::FacetConfig) -> PathBuf {
    root.join(facet.web_dir())
}

/// The folders under `dir` (itself included) that hold `.jar` files, in walk order.
fn jar_dirs(dir: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for jar in jar_files(dir, true) {
        if let Some(parent) = jar.parent().filter(|p| !dirs.iter().any(|d| d == p)) {
            dirs.push(parent.to_path_buf());
        }
    }
    dirs
}

/// The class archives and folders of a library path (`lib/*.jar`, `lib/**/*.jar`, or a folder
/// containing JARs expands to those JARs; a folder without JARs stays a class folder).
fn library_files(root: &Path, value: &str) -> Vec<PathBuf> {
    if let Some((base, recursive)) = split_jar_glob(value) {
        return jar_files(&root.join(base), recursive);
    }
    let path = root.join(value.trim());
    if path.is_dir() {
        let jars = jar_files(&path, true);
        if !jars.is_empty() {
            return jars;
        }
    }
    vec![path]
}

/// Classpath entries for a library path: `lib/*.jar` stays `lib/*` for javac to expand; a
/// directory containing JARs expands to `<dir>/*` per folder holding JARs.
fn class_entries(root: &Path, value: &str) -> Vec<String> {
    let wildcard = |dir: &Path| format!("{}{}*", dir.to_string_lossy(), std::path::MAIN_SEPARATOR);
    if let Some((base, recursive)) = split_jar_glob(value) {
        let dir = root.join(base);
        let dirs = if recursive { jar_dirs(&dir) } else { Vec::new() };
        return if dirs.is_empty() { vec![wildcard(&dir)] } else { dirs.iter().map(|d| wildcard(d)).collect() };
    }
    let path = root.join(value.trim());
    if path.is_dir() {
        let dirs = jar_dirs(&path);
        if !dirs.is_empty() {
            return dirs.iter().map(|d| wildcard(d)).collect();
        }
    }
    vec![path.to_string_lossy().into_owned()]
}

fn classpath(entries: &[String]) -> String {
    entries.join(if cfg!(windows) { ";" } else { ":" })
}

/// `"17"`, `"1.8"`, `"JDK_17"` → the release number.
pub fn language_release(level: &str) -> Option<u32> {
    let digits = level.trim().trim_start_matches("JDK_").trim_start_matches("jdk").replace('_', ".");
    let digits = digits.strip_prefix("1.").unwrap_or(&digits);
    digits.split(['.', ' ']).next()?.parse().ok().filter(|n| *n > 0)
}

fn structure_language_level(root: &Path, ps: &ProjectStructureSettings, language_level: &str) -> Option<u32> {
    let module = root_module(root, ps);
    module
        .map(|m| m.language_level.as_str())
        .filter(|l| !l.trim().is_empty())
        .or(Some(language_level))
        .and_then(language_release)
}

fn structure_compiler(
    root: &Path,
    ps: &ProjectStructureSettings,
    jdk: Option<&StructureJdk>,
    language_level: &str,
) -> (Option<u32>, BTreeMap<String, String>, String) {
    let level = structure_language_level(root, ps, language_level);
    let env: BTreeMap<String, String> = jdk
        .map(|j| BTreeMap::from([("JAVA_HOME".to_owned(), j.home.to_string_lossy().into_owned())]))
        .unwrap_or_default();
    let javac = find_javac(&env);
    (level, env, javac)
}

/// The Build / Rebuild plan of a project without a build tool, or `None` when it has no
/// Java sources under its source roots. `language_level`: the project's, unless the module
/// overrides it. Writes the javac argument files below `cache`.
pub fn structure_plan(
    root: &Path,
    ps: &ProjectStructureSettings,
    roots: &StructureRoots,
    jdk: Option<&StructureJdk>,
    language_level: &str,
    kind: BuildKind,
    cache: &Path,
) -> IdeResult<Option<BuildPlan>> {
    let mut main_sources = Vec::new();
    for dir in &roots.sources {
        java_files(dir, &roots.excluded, &mut main_sources);
    }
    let mut test_sources = Vec::new();
    for dir in &roots.tests {
        java_files(dir, &roots.excluded, &mut test_sources);
    }
    if main_sources.is_empty() && test_sources.is_empty() {
        return Ok(None);
    }
    let (main_out, test_out) = structure_outputs(root, ps);
    let (level, env, javac) = structure_compiler(root, ps, jdk, language_level);
    let args_dir = cache.join("javac");
    fs::create_dir_all(&args_dir)
        .map_err(|e| IdeError::internal(format!("cannot create {} ({e})", args_dir.display())))?;

    let mut steps = Vec::new();
    if kind == BuildKind::Rebuild {
        let dirs: Vec<PathBuf> =
            [&main_out, &test_out].into_iter().filter(|d| deletable_output(d, root, roots)).cloned().collect();
        if !dirs.is_empty() {
            steps.push(BuildStep::action(Action::Clean(dirs), root));
        }
    }
    let main_cp = library_entries(root, ps, false);
    let compile = |name: &str, sources: &[PathBuf], out: &Path, cp: &[String]| -> IdeResult<BuildStep> {
        let args_file = args_dir.join(format!("{name}.args"));
        // One quoted path per line: the sources outgrow a command line quickly.
        let text: String = sources
            .iter()
            .map(|p| format!("\"{}\"\n", p.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"")))
            .collect();
        fs::write(&args_file, text)
            .map_err(|e| IdeError::internal(format!("cannot write {} ({e})", args_file.display())))?;
        let mut step = BuildStep::new(&javac, &[], root, Format::Gradle);
        step.args.extend(["-encoding".into(), roots.encoding().to_owned(), "-g".into()]);
        step.args.extend(["-d".into(), out.to_string_lossy().into_owned()]);
        if !cp.is_empty() {
            step.args.extend(["-cp".into(), classpath(cp)]);
        }
        step.args.extend(single::release_args(level, jdk.map(|j| j.major)));
        if jdk.is_some_and(|j| j.major >= 23) {
            step.args.push("-proc:full".into());
        }
        step.args.extend(roots.javac_options.iter().cloned());
        step.args.push(format!("@{}", args_file.to_string_lossy()));
        step.env = env.clone();
        step.mkdirs = vec![out.to_path_buf()];
        Ok(step)
    };
    if !main_sources.is_empty() {
        steps.push(compile("production", &main_sources, &main_out, &main_cp)?);
    }
    steps.push(BuildStep::action(
        Action::CopyResources {
            from: roots.sources.iter().chain(&roots.resources).cloned().collect(),
            to: main_out.clone(),
        },
        root,
    ));
    // Artifacts hold production classes only.
    if !test_sources.is_empty() && kind != BuildKind::Artifacts {
        let mut test_cp = vec![main_out.to_string_lossy().into_owned()];
        test_cp.extend(library_entries(root, ps, true));
        steps.push(compile("test", &test_sources, &test_out, &test_cp)?);
        steps.push(BuildStep::action(
            Action::CopyResources {
                from: roots.tests.iter().chain(&roots.test_resources).cloned().collect(),
                to: test_out.clone(),
            },
            root,
        ));
    }
    if kind == BuildKind::Artifacts {
        if ps.artifacts.is_empty() {
            return Err(IdeError::invalid("No artifacts are configured: add one in Project Structure › Artifacts"));
        }
        for artifact in &ps.artifacts {
            steps.extend(artifact_steps(root, ps, artifact, &main_out, None, cache));
        }
    }
    Ok(Some(BuildPlan { system: BuildSystem::Javac, title: module_name(root), steps }))
}

/// Single-file `javac` plan for a Java project without a build tool (Project Structure).
pub fn structure_compile_file_plan(
    root: &Path,
    ps: &ProjectStructureSettings,
    roots: &StructureRoots,
    jdk: Option<&StructureJdk>,
    language_level: &str,
    file: &Path,
    encoding: &str,
) -> IdeResult<BuildPlan> {
    let name = single::is_java_file(file)?;
    let rel = rel_str(root, file);
    let test = if roots.tests.is_empty() {
        single::is_test_source(&rel)
    } else {
        let file_norm = normalize(file);
        roots.tests.iter().any(|t| file_norm.starts_with(normalize(t)))
    };
    let (main_out, test_out) = structure_outputs(root, ps);
    let out_dir = if test { &test_out } else { &main_out };
    let mut cp: Vec<String> = Vec::new();
    if test && test_out.is_dir() {
        cp.push(test_out.to_string_lossy().into_owned());
    }
    if main_out.is_dir() {
        cp.push(main_out.to_string_lossy().into_owned());
    }
    cp.extend(library_entries(root, ps, test));
    let cp = single::join_classpath(cp);

    let mut src_roots: Vec<PathBuf> = Vec::new();
    if test {
        src_roots.extend(roots.tests.iter().filter(|p| p.is_dir()).cloned());
    }
    src_roots.extend(roots.sources.iter().filter(|p| p.is_dir()).cloned());

    let (level, env, javac) = structure_compiler(root, ps, jdk, language_level);
    let release = single::release_args(level, jdk.map(|j| j.major));
    let step = single::build_javac_step(
        &javac,
        root,
        out_dir,
        &cp,
        encoding,
        &src_roots,
        release,
        jdk.map(|j| j.major).is_some_and(|m| m >= 23),
        &roots.javac_options,
        file,
        env,
    )?;
    Ok(BuildPlan { system: BuildSystem::Javac, title: format!("Compile {name}"), steps: vec![step] })
}

/// Where an artifact goes: its output folder, else `out/artifacts/<name>`.
pub fn artifact_output(root: &Path, artifact: &ArtifactConfig) -> PathBuf {
    resolve_dir(root, &artifact.output_directory)
        .unwrap_or_else(|| root.join("out").join("artifacts").join(file_name(&artifact.name)))
}

/// An artifact name as a file name (`shop:war exploded` → `shop_war_exploded`).
fn file_name(name: &str) -> String {
    name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect()
}

/// The archive a `jar` / `war` artifact writes (`<output>/<name>.war`), or its folder (exploded).
pub fn artifact_file(root: &Path, artifact: &ArtifactConfig) -> PathBuf {
    let out = artifact_output(root, artifact);
    let base = artifact.name.split(':').next().filter(|n| !n.trim().is_empty()).unwrap_or(&artifact.name);
    match artifact.kind {
        ArtifactKind::Jar => out.join(format!("{}.jar", file_name(base))),
        ArtifactKind::War => out.join(format!("{}.war", file_name(base))),
        ArtifactKind::WarExploded => out,
    }
}

/// The steps laying out one artifact from the module output `classes`; `war`: write a
/// WAR there instead of the artifact's own output (an application server's deployment).
fn artifact_steps(
    root: &Path,
    ps: &ProjectStructureSettings,
    artifact: &ArtifactConfig,
    classes: &Path,
    war: Option<&Path>,
    cache: &Path,
) -> Vec<BuildStep> {
    let libraries: Vec<PathBuf> = ps
        .libraries
        .iter()
        .filter(|l| artifact.include_libraries.contains(&l.name))
        .flat_map(|l| l.classes.iter().flat_map(|c| library_files(root, c)))
        .collect();
    let facet = ps
        .facets
        .iter()
        .filter(|f| f.kind == "web")
        .find(|f| f.module == artifact.module || f.module.is_empty() && artifact.module == ".")
        .or_else(|| ps.facets.iter().find(|f| f.kind == "web"));
    let staging = cache.join("artifacts").join("staging").join(file_name(&artifact.name));
    let staging_record = cache.join("artifacts").join(format!("{}.staging.files", file_name(&artifact.name)));
    // What the last build laid out in a folder the user chose, so the next one replaces only that.
    let record = cache.join("artifacts").join(format!("{}.files", file_name(&artifact.name)));
    let archive_stamp = cache.join("artifacts").join(format!("{}.archive.stamp", file_name(&artifact.name)));
    let mut steps = Vec::new();
    match (artifact.kind, war) {
        (ArtifactKind::Jar, None) => {
            let out = artifact_output(root, artifact);
            let mut manifest = String::from("Manifest-Version: 1.0\r\n");
            if !artifact.main_class.trim().is_empty() {
                push_header(&mut manifest, &format!("Main-Class: {}", artifact.main_class.trim()));
            }
            if !artifact.extract_libraries {
                let urls: Vec<_> = libraries.iter().filter_map(|path| library_url(path)).collect();
                if !urls.is_empty() {
                    push_header(&mut manifest, &format!("Class-Path: {}", urls.join(" ")));
                }
            }
            steps.push(BuildStep::action(
                Action::Layout {
                    into: staging.clone(),
                    entries: vec![(classes.to_path_buf(), PathBuf::new())],
                    record: Some(staging_record),
                },
                root,
            ));
            // Copy mode places libraries beside the JAR; extract mode clears any previously copied ones.
            let copied_entries = if artifact.extract_libraries {
                Vec::new()
            } else {
                libraries.iter().map(|l| (l.clone(), file_of(l))).collect()
            };
            steps.push(BuildStep::action(
                Action::Layout { into: out.clone(), entries: copied_entries, record: Some(record) },
                root,
            ));
            steps.push(BuildStep::action(
                Action::Archive {
                    from: staging,
                    to: artifact_file(root, artifact),
                    manifest: Some(manifest),
                    extract: if artifact.extract_libraries { libraries } else { Vec::new() },
                    stamp: Some(archive_stamp),
                },
                root,
            ));
        }
        (kind, war) => {
            let exploded = match (kind, war) {
                (ArtifactKind::WarExploded, None) => artifact_output(root, artifact),
                _ => staging.clone(),
            };
            let mut entries = Vec::new();
            if let Some(facet) = facet {
                entries.push((web_root(root, facet), PathBuf::new()));
            }
            entries.push((classes.to_path_buf(), PathBuf::from("WEB-INF/classes")));
            for lib in &libraries {
                entries.push((lib.clone(), Path::new("WEB-INF/lib").join(file_of(lib))));
            }
            // The exploded output may be a folder the user chose; the staging folder is the IDE's own.
            let record = Some(if exploded == staging { staging_record } else { record });
            steps.push(BuildStep::action(Action::Layout { into: exploded.clone(), entries, record }, root));
            let archive = war
                .map(Path::to_path_buf)
                .or_else(|| (kind != ArtifactKind::WarExploded).then(|| artifact_file(root, artifact)));
            if let Some(to) = archive {
                steps.push(BuildStep::action(
                    Action::Archive {
                        from: exploded,
                        to,
                        manifest: None,
                        extract: Vec::new(),
                        stamp: Some(archive_stamp),
                    },
                    root,
                ));
            }
        }
    }
    steps
}

/// Manifest Class-Path entries are space-separated URLs relative to the artifact.
fn library_url(path: &Path) -> Option<String> {
    use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
    const ESCAPE: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');
    let mut url = utf8_percent_encode(&path.file_name()?.to_string_lossy(), ESCAPE).to_string();
    if path.is_dir() {
        url.push('/');
    }
    Some(url)
}

fn file_of(path: &Path) -> PathBuf {
    path.file_name().map(PathBuf::from).unwrap_or_default()
}

/// The WAR artifacts of a project without a build tool: an application server deploys them.
pub fn structure_web_artifacts(ps: &ProjectStructureSettings) -> Vec<&ArtifactConfig> {
    ps.artifacts.iter().filter(|a| matches!(a.kind, ArtifactKind::War | ArtifactKind::WarExploded)).collect()
}

/// A build of `artifact` for Tomcat's deployment, compiling production classes first.
/// When `war` is `Some`, packs a WAR archive at that path; when `None`, writes to the
/// artifact's own output (`artifact_file`: a `.war` archive for `War`, or the exploded
/// directory for `WarExploded`).
#[allow(clippy::too_many_arguments)]
pub fn structure_war_plan(
    root: &Path,
    ps: &ProjectStructureSettings,
    roots: &StructureRoots,
    jdk: Option<&StructureJdk>,
    language_level: &str,
    artifact: &ArtifactConfig,
    war: Option<&Path>,
    cache: &Path,
) -> IdeResult<BuildPlan> {
    let mut plan = structure_plan(root, ps, roots, jdk, language_level, BuildKind::Build, cache)?
        .unwrap_or_else(|| BuildPlan { system: BuildSystem::Javac, title: module_name(root), steps: Vec::new() });
    let (main_out, _) = structure_outputs(root, ps);
    // Tests are not part of a deployment.
    plan.steps.retain(|s| !s.args.iter().any(|a| a.ends_with("test.args")));
    plan.steps
        .retain(|s| !matches!(&s.action, Some((Action::CopyResources { to, .. }, _)) if !to.starts_with(&main_out)));
    plan.steps.extend(artifact_steps(root, ps, artifact, &main_out, war, cache));
    plan.title = artifact.name.clone();
    Ok(plan)
}

/// Work a build does in the IDE itself rather than through a tool.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Action {
    /// Deletes these output folders (Rebuild).
    Clean(Vec<PathBuf>),
    /// Copies the files of these folders that are not Java sources into `to`, keeping their
    /// relative paths; files that are already up to date are left alone.
    CopyResources { from: Vec<PathBuf>, to: PathBuf },
    /// Lays out an artifact in `into`: each folder's content or file goes to its relative
    /// place (`""` = the top). What is no longer laid out is removed: without `record`, `into`
    /// is the IDE's own folder and is laid out afresh; with it, `into` is a folder the user chose
    /// and only the files the previous layout recorded there are removed, never anything else.
    Layout { into: PathBuf, entries: Vec<(PathBuf, PathBuf)>, record: Option<PathBuf> },
    /// Zips the folder `from` into the archive `to`, with this manifest first. Any JARs or class
    /// folders in `extract` are unpacked into the archive after `from` (`from` wins on duplicates).
    Archive { from: PathBuf, to: PathBuf, manifest: Option<String>, extract: Vec<PathBuf>, stamp: Option<PathBuf> },
}

impl Action {
    pub(crate) fn display(&self, root: &Path) -> String {
        let rel = |p: &Path| p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/");
        match self {
            Action::Clean(dirs) => format!("Clean {}", dirs.iter().map(|d| rel(d)).collect::<Vec<_>>().join(", ")),
            Action::CopyResources { to, .. } => format!("Copy resources to {}", rel(to)),
            Action::Layout { into, .. } => format!("Lay out {}", rel(into)),
            Action::Archive { to, .. } => format!("Pack {}", rel(to)),
        }
    }

    /// Runs the action; the text is a summary for the console.
    pub(crate) fn run(&self, cancel: &CancellationToken) -> IdeResult<String> {
        match self {
            Action::Clean(dirs) => {
                for dir in dirs.iter().filter(|d| d.exists()) {
                    fs::remove_dir_all(dir)
                        .map_err(|e| IdeError::internal(format!("cannot delete {} ({e})", dir.display())))?;
                }
                Ok(String::new())
            }
            Action::CopyResources { from, to } => {
                let mut copied = 0;
                for dir in from {
                    copied += copy_resources(dir, dir, to, cancel)?;
                }
                Ok(format!("{copied} resource file(s) copied"))
            }
            Action::Layout { into, entries, record } => {
                if entries.iter().any(|(from, _)| from.starts_with(into)) {
                    return Err(IdeError::invalid(format!(
                        "The artifact output folder {} holds files the artifact is made of",
                        into.display()
                    )));
                }
                if record.is_none() && into.exists() {
                    fs::remove_dir_all(into)
                        .map_err(|e| IdeError::internal(format!("cannot delete {} ({e})", into.display())))?;
                }
                let mut planned = BTreeMap::new();
                for (from, to) in entries {
                    let target = into.join(to);
                    // The folders of the output it goes into (and a folder entry's own) are
                    // never links; a file in a link's place replaces the link.
                    let mut at = into.to_path_buf();
                    let folders = to.components().count().saturating_sub(usize::from(!from.is_dir()));
                    for c in to.components().take(folders) {
                        at.push(c);
                        refuse_link(&at)?;
                    }
                    if from.is_dir() {
                        collect_tree(from, &target, &mut planned, cancel)?;
                    } else if from.is_file() {
                        planned.insert(target, from.clone());
                    }
                }
                let mut copied = 0usize;
                for (target, source) in &planned {
                    if cancel.is_cancelled() {
                        return Err(IdeError::cancelled());
                    }
                    if copy_file_if_changed(source, target)? {
                        copied += 1;
                    }
                }
                let written: Vec<PathBuf> = planned.into_keys().collect();
                let removed = if let Some(record) = record { replace_recorded(into, record, &written)? } else { 0 };
                if copied == 0 && removed == 0 {
                    Ok("Up to date".into())
                } else if removed == 0 {
                    Ok(format!("{copied} file(s) updated"))
                } else {
                    Ok(format!("{copied} file(s) updated, {removed} removed"))
                }
            }
            Action::Archive { from, to, manifest, extract, stamp } => {
                if let Some(stamp_path) = stamp {
                    let fp = archive_fingerprint(from, to, manifest.as_deref(), extract, cancel)?;
                    if let Ok(saved) = fs::read_to_string(stamp_path)
                        && let Some(expected) = saved.strip_prefix(&fp).and_then(|s| s.strip_prefix('\n'))
                        && fs::symlink_metadata(to).is_ok_and(|m| m.file_type().is_file())
                        && file_digest(to)? == expected
                    {
                        return Ok(format!("{} is up to date", to.display()));
                    }
                    archive(from, to, manifest.as_deref(), extract, cancel)?;
                    if let Some(parent) = stamp_path.parent() {
                        fs::create_dir_all(parent)
                            .map_err(|e| IdeError::internal(format!("cannot create {} ({e})", parent.display())))?;
                    }
                    fs::write(stamp_path, format!("{fp}\n{}", file_digest(to)?))
                        .map_err(|e| IdeError::internal(format!("cannot write {} ({e})", stamp_path.display())))?;
                } else {
                    archive(from, to, manifest.as_deref(), extract, cancel)?;
                }
                Ok(format!("Wrote {}", to.display()))
            }
        }
    }
}

fn file_stamp(path: &Path) -> Option<(u64, u128)> {
    let meta = fs::symlink_metadata(path).ok().filter(|m| m.file_type().is_file())?;
    let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    Some((meta.len(), mtime))
}

fn file_digest(path: &Path) -> IdeResult<String> {
    Ok(blake3::Hasher::new().update_reader(fs::File::open(path)?)?.finalize().to_hex().to_string())
}

fn copy_file_if_changed(from: &Path, to: &Path) -> IdeResult<bool> {
    // A link in the artifact's place is replaced, not written through.
    match fs::symlink_metadata(to) {
        Ok(m) if m.file_type().is_symlink() => {
            fs::remove_file(to).map_err(|e| IdeError::internal(format!("cannot replace {} ({e})", to.display())))?;
        }
        Ok(m) if m.file_type().is_file() => {
            if let Some(src_stamp) = file_stamp(from)
                && Some(src_stamp) == file_stamp(to)
                && file_digest(from)? == file_digest(to)?
            {
                return Ok(false);
            }
        }
        _ => {}
    }
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| IdeError::internal(format!("cannot create {} ({e})", parent.display())))?;
    }
    if let Err(err) = fs::copy(from, to) {
        if err.kind() == std::io::ErrorKind::PermissionDenied && to.exists() {
            let _ = fs::remove_file(to);
            fs::copy(from, to).map_err(|e| IdeError::internal(format!("cannot copy {} ({e})", from.display())))?;
        } else {
            return Err(IdeError::internal(format!("cannot copy {} ({err})", from.display())));
        }
    }
    if let Ok(mtime) = fs::metadata(from).and_then(|m| m.modified())
        && let Ok(file) = fs::OpenOptions::new().write(true).open(to)
    {
        let _ = file.set_modified(mtime);
    }
    Ok(true)
}

fn refuse_link(folder: &Path) -> IdeResult<()> {
    if fs::symlink_metadata(folder).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(IdeError::invalid(format!(
            "{} links to another folder; the artifact is not laid out through it",
            folder.display()
        )));
    }
    Ok(())
}

fn collect_tree(
    from: &Path,
    to: &Path,
    planned: &mut BTreeMap<PathBuf, PathBuf>,
    cancel: &CancellationToken,
) -> IdeResult<()> {
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let Ok(entries) = fs::read_dir(from) else { return Ok(()) };
    for e in entries.flatten() {
        let Ok(t) = e.file_type() else { continue };
        let target = to.join(e.file_name());
        if t.is_dir() {
            refuse_link(&target)?;
            collect_tree(&e.path(), &target, planned, cancel)?;
        } else if t.is_file() {
            planned.insert(target, e.path());
        }
    }
    Ok(())
}

/// Removes the files the previous layout recorded in `into` that this one didn't write
/// (and the folders that leaves empty), then records `written` for the next layout.
fn replace_recorded(into: &Path, record: &Path, written: &[PathBuf]) -> IdeResult<usize> {
    let now: std::collections::HashSet<PathBuf> =
        written.iter().filter_map(|p| p.strip_prefix(into).ok().map(Path::to_path_buf)).collect();
    let before = fs::read_to_string(record).unwrap_or_default();
    let mut lines = before.lines();
    // The record names its folder first: one made for another output folder removes nothing.
    let same = lines.next().is_some_and(|dir| Path::new(dir) == into);
    let mut removed = 0usize;
    for rel in lines.filter(|_| same).map(PathBuf::from) {
        // Only plain relative paths inside `into`: a damaged record must not reach elsewhere.
        if rel.as_os_str().is_empty()
            || now.contains(&rel)
            || rel.components().any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            continue;
        }
        let file = into.join(&rel);
        // Never through a link: a folder of the output that now links elsewhere (or a file that
        // is a link) leads out of what the layout wrote.
        let mut at = into.to_path_buf();
        let linked = rel.components().any(|c| {
            at.push(c);
            fs::symlink_metadata(&at).is_ok_and(|m| m.file_type().is_symlink())
        });
        if !linked && file.is_file() {
            match fs::remove_file(&file) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            }
            removed += 1;
            let mut dir = file.parent();
            while let Some(d) = dir.filter(|d| *d != into && d.starts_with(into)) {
                if fs::remove_dir(d).is_err() {
                    break;
                }
                dir = d.parent();
            }
        }
    }
    let mut list: Vec<String> = now.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    list.sort();
    list.insert(0, into.to_string_lossy().into_owned());
    if let Some(parent) = record.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| IdeError::internal(format!("cannot create {} ({e})", parent.display())))?;
    }
    fs::write(record, list.join("\n"))
        .map_err(|e| IdeError::internal(format!("cannot write {} ({e})", record.display())))?;
    Ok(removed)
}

fn archive_fingerprint(
    from: &Path,
    to: &Path,
    manifest: Option<&str>,
    extract: &[PathBuf],
    cancel: &CancellationToken,
) -> IdeResult<String> {
    let mut entries = Vec::new();
    let mut stack = vec![from.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let Ok(read) = fs::read_dir(&dir) else { continue };
        for e in read.flatten() {
            let path = e.path();
            let name = path.strip_prefix(from).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            if manifest.is_some() && name.eq_ignore_ascii_case("META-INF/MANIFEST.MF") {
                continue;
            }
            match e.file_type() {
                Ok(t) if t.is_dir() => {
                    entries.push((name, None));
                    stack.push(path);
                }
                Ok(t) if t.is_file() => entries.push((name, Some(file_digest(&path)?))),
                _ => {}
            }
        }
    }
    entries.sort();
    // Preserve library order in the fingerprint: duplicate entries follow classpath (first-wins) order.
    let mut extracted = Vec::new();
    for lib in extract {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        if lib.is_file() {
            extracted.push((lib.to_string_lossy().into_owned(), vec![(String::new(), Some(file_digest(lib)?))]));
        } else if lib.is_dir() {
            let mut dir_entries = Vec::new();
            let mut dir_stack = vec![lib.clone()];
            while let Some(dir) = dir_stack.pop() {
                if cancel.is_cancelled() {
                    return Err(IdeError::cancelled());
                }
                let Ok(read) = fs::read_dir(&dir) else { continue };
                for e in read.flatten() {
                    let path = e.path();
                    let name = path.strip_prefix(lib).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                    match e.file_type() {
                        Ok(t) if t.is_dir() => {
                            dir_entries.push((name, None));
                            dir_stack.push(path);
                        }
                        Ok(t) if t.is_file() => dir_entries.push((name, Some(file_digest(&path)?))),
                        _ => {}
                    }
                }
            }
            dir_entries.sort();
            extracted.push((lib.to_string_lossy().into_owned(), dir_entries));
        }
    }
    let payload = serde_json::to_vec(&(to.to_string_lossy(), manifest, entries, extracted))
        .map_err(|e| IdeError::internal(e.to_string()))?;
    Ok(blake3::hash(&payload).to_hex().to_string())
}

/// Top-level `META-INF/` entries from dependency JARs that must not be copied into a fat JAR:
/// manifests, JAR indexes, and cryptographic signature files (which break `java -jar` verification).
fn skip_extracted_entry(name: &str) -> bool {
    let Some(rest) = name.get(..9).filter(|prefix| prefix.eq_ignore_ascii_case("META-INF/")).map(|_| &name[9..]) else {
        return false;
    };
    if rest.contains('/') {
        return false;
    }
    let upper = rest.to_ascii_uppercase();
    upper == "MANIFEST.MF"
        || upper == "INDEX.LIST"
        || upper.starts_with("SIG-")
        || upper.ends_with(".SF")
        || upper.ends_with(".DSA")
        || upper.ends_with(".RSA")
        || upper.ends_with(".EC")
}

/// Direct `META-INF/services/<interface>` provider files, merged across extracted libraries.
fn is_service_entry(name: &str) -> bool {
    const PREFIX: &str = "META-INF/services/";
    name.starts_with(PREFIX) && name.len() > PREFIX.len() && !name[PREFIX.len()..].contains('/')
}

fn append_service(services: &mut BTreeMap<String, Vec<u8>>, name: String, bytes: &[u8]) {
    let buf = services.entry(name).or_default();
    if !buf.is_empty() && !buf.ends_with(b"\n") {
        buf.push(b'\n');
    }
    buf.extend_from_slice(bytes);
}

fn ensure_parent_dirs<W: std::io::Write + std::io::Seek>(
    zip: &mut zip::ZipWriter<W>,
    options: zip::write::SimpleFileOptions,
    name: &str,
    seen_dirs: &mut std::collections::HashSet<String>,
    seen_files: &std::collections::HashSet<String>,
    err: &dyn Fn(&dyn std::fmt::Display) -> IdeError,
) -> IdeResult<()> {
    let mut prefix = String::new();
    let mut parts = name.split('/').peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_none() || part.is_empty() {
            break;
        }
        prefix.push_str(part);
        if !seen_files.contains(&prefix) {
            let dir = format!("{prefix}/");
            if seen_dirs.insert(dir.clone()) {
                zip.add_directory(dir, options).map_err(|e| err(&e))?;
            }
        }
        prefix.push('/');
    }
    Ok(())
}

fn archive(
    from: &Path,
    to: &Path,
    manifest: Option<&str>,
    extract: &[PathBuf],
    cancel: &CancellationToken,
) -> IdeResult<()> {
    use std::io::{Read, Write};
    let err = |e: &dyn std::fmt::Display| IdeError::internal(format!("cannot write {} ({e})", to.display()));
    let parent = to.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| err(&e))?;
    let temp = tempfile::Builder::new();
    #[cfg(unix)]
    let temp = {
        use std::os::unix::fs::PermissionsExt;
        let mut temp = temp;
        temp.permissions(fs::metadata(to).map_or_else(|_| fs::Permissions::from_mode(0o666), |m| m.permissions()));
        temp
    };
    let mut file = temp.tempfile_in(parent).map_err(|e| err(&e))?;
    let mut zip = zip::ZipWriter::new(file.as_file_mut());
    let options = zip::write::SimpleFileOptions::default();
    let mut seen_dirs = std::collections::HashSet::new();
    let mut seen_files = std::collections::HashSet::new();
    let merge_services = !extract.is_empty();
    let mut services: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    if let Some(manifest) = manifest {
        seen_dirs.insert("META-INF/".to_owned());
        seen_files.insert("META-INF/MANIFEST.MF".to_owned());
        zip.add_directory("META-INF/", options).map_err(|e| err(&e))?;
        zip.start_file("META-INF/MANIFEST.MF", options).map_err(|e| err(&e))?;
        zip.write_all(manifest.as_bytes()).map_err(|e| err(&e))?;
    }
    let mut stack = vec![from.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let path = e.path();
            let name = path.strip_prefix(from).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            if manifest.is_some() && name.eq_ignore_ascii_case("META-INF/MANIFEST.MF") {
                continue;
            }
            match e.file_type() {
                Ok(t) if t.is_dir() => {
                    let dir_name = format!("{name}/");
                    if seen_dirs.insert(dir_name.clone()) {
                        zip.add_directory(dir_name, options).map_err(|e| err(&e))?;
                    }
                    stack.push(path);
                }
                Ok(t) if t.is_file() => {
                    if merge_services && is_service_entry(&name) {
                        let bytes = fs::read(&path).map_err(|e| err(&e))?;
                        append_service(&mut services, name, &bytes);
                    } else if seen_files.insert(name.clone()) {
                        zip.start_file(name, options).map_err(|e| err(&e))?;
                        let mut file = fs::File::open(&path).map_err(|e| err(&e))?;
                        std::io::copy(&mut file, &mut zip).map_err(|e| err(&e))?;
                    }
                }
                _ => {}
            }
        }
    }
    // Extract libraries after module classes so project classes win on duplicates, and earlier
    // libraries win over later ones (matching classpath order).
    for lib in extract {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        if lib.is_dir() {
            let mut dir_stack = vec![lib.clone()];
            while let Some(dir) = dir_stack.pop() {
                if cancel.is_cancelled() {
                    return Err(IdeError::cancelled());
                }
                let Ok(entries) = fs::read_dir(&dir) else { continue };
                let mut entries: Vec<_> = entries.flatten().collect();
                entries.sort_by_key(|e| e.file_name());
                for e in entries {
                    let path = e.path();
                    let name = path.strip_prefix(lib).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                    match e.file_type() {
                        Ok(t) if t.is_dir() => {
                            if !seen_files.contains(&name) {
                                let dir_name = format!("{name}/");
                                if seen_dirs.insert(dir_name.clone()) {
                                    zip.add_directory(dir_name, options).map_err(|e| err(&e))?;
                                }
                            }
                            dir_stack.push(path);
                        }
                        Ok(t) if t.is_file() => {
                            if skip_extracted_entry(&name) {
                                continue;
                            }
                            if is_service_entry(&name) {
                                let bytes = fs::read(&path).map_err(|e| err(&e))?;
                                append_service(&mut services, name, &bytes);
                            } else if seen_files.insert(name.clone()) {
                                ensure_parent_dirs(&mut zip, options, &name, &mut seen_dirs, &seen_files, &err)?;
                                zip.start_file(name, options).map_err(|e| err(&e))?;
                                let mut src = fs::File::open(&path).map_err(|e| err(&e))?;
                                std::io::copy(&mut src, &mut zip).map_err(|e| err(&e))?;
                            }
                        }
                        _ => {}
                    }
                }
            }
        } else if lib.is_file() {
            let read_err = |e: &dyn std::fmt::Display| {
                IdeError::internal(format!("cannot read library archive {} ({e})", lib.display()))
            };
            let lib_file = fs::File::open(lib).map_err(|e| read_err(&e))?;
            let mut archive = zip::ZipArchive::new(lib_file).map_err(|e| read_err(&e))?;
            for i in 0..archive.len() {
                if cancel.is_cancelled() {
                    return Err(IdeError::cancelled());
                }
                let mut entry = archive.by_index(i).map_err(|e| read_err(&e))?;
                // Skip symlinks and unsafe paths (`..`, absolute, drive prefixes).
                if entry.unix_mode().is_some_and(|m| (m & 0o170000) == 0o120000) {
                    continue;
                }
                let Some(rel) = entry.enclosed_name() else { continue };
                let name = rel.to_string_lossy().replace('\\', "/");
                if name.is_empty() {
                    continue;
                }
                if entry.is_dir() {
                    let trimmed = name.trim_end_matches('/');
                    if !trimmed.is_empty() && !seen_files.contains(trimmed) {
                        let dir_name = format!("{trimmed}/");
                        if seen_dirs.insert(dir_name.clone()) {
                            zip.add_directory(dir_name, options).map_err(|e| err(&e))?;
                        }
                    }
                    continue;
                }
                if skip_extracted_entry(&name) {
                    continue;
                }
                if is_service_entry(&name) {
                    let mut bytes = Vec::new();
                    entry.read_to_end(&mut bytes).map_err(|e| read_err(&e))?;
                    append_service(&mut services, name, &bytes);
                } else if seen_files.insert(name.clone()) {
                    ensure_parent_dirs(&mut zip, options, &name, &mut seen_dirs, &seen_files, &err)?;
                    zip.start_file(name, options).map_err(|e| err(&e))?;
                    std::io::copy(&mut entry, &mut zip).map_err(|e| err(&e))?;
                }
            }
        }
    }
    for (name, bytes) in services {
        ensure_parent_dirs(&mut zip, options, &name, &mut seen_dirs, &seen_files, &err)?;
        zip.start_file(name, options).map_err(|e| err(&e))?;
        zip.write_all(&bytes).map_err(|e| err(&e))?;
    }
    zip.finish().map_err(|e| err(&e))?;
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    ide_core::replace::persist(file, to).map_err(|e| err(&e))?;
    Ok(())
}

fn copy_resources(base: &Path, dir: &Path, to: &Path, cancel: &CancellationToken) -> IdeResult<usize> {
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let Ok(entries) = fs::read_dir(dir) else { return Ok(0) };
    let mut copied = 0;
    for e in entries.flatten() {
        let path = e.path();
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() {
            // The output folder can sit inside a source root (`src` holding `classes`).
            if path != to && !path.starts_with(to) {
                copied += copy_resources(base, &path, to, cancel)?;
            }
            continue;
        }
        if !t.is_file() || path.extension().is_some_and(|x| x == "java") {
            continue;
        }
        let target = to.join(path.strip_prefix(base).unwrap_or(&path));
        if copy_file_if_changed(&path, &target)? {
            copied += 1;
        }
    }
    Ok(copied)
}

fn collect_resource_files(
    base: &Path,
    dir: &Path,
    to: &Path,
    excluded: &[PathBuf],
    planned: &mut BTreeMap<PathBuf, PathBuf>,
    cancel: &CancellationToken,
) -> IdeResult<()> {
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let Ok(entries) = fs::read_dir(dir) else { return Ok(()) };
    for e in entries.flatten() {
        let path = e.path();
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() {
            if path != to && !path.starts_with(to) && !excluded.iter().any(|x| path.starts_with(x)) {
                collect_resource_files(base, &path, to, excluded, planned, cancel)?;
            }
            continue;
        }
        if !t.is_file() || path.extension().is_some_and(|x| x == "java") {
            continue;
        }
        let target = to.join(path.strip_prefix(base).unwrap_or(&path));
        planned.insert(target, path);
    }
    Ok(())
}

/// Incrementally syncs non-`.java` resources into `to` and removes deleted resources recorded in `record`
/// without disturbing `.class` files in `to`.
fn sync_resources_recorded(
    from: &[PathBuf],
    to: &Path,
    excluded: &[PathBuf],
    record: &Path,
    cancel: &CancellationToken,
) -> IdeResult<(usize, usize)> {
    let mut planned = BTreeMap::new();
    for dir in from {
        collect_resource_files(dir, dir, to, excluded, &mut planned, cancel)?;
    }
    let mut copied = 0usize;
    for (target, source) in &planned {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        if copy_file_if_changed(source, target)? {
            copied += 1;
        }
    }
    let written: Vec<PathBuf> = planned.into_keys().collect();
    let removed = replace_recorded(to, record, &written)?;
    Ok((copied, removed))
}

/// Inputs for an incremental Project Structure Java build.
pub struct StructureBuildContext<'a> {
    pub root: &'a Path,
    pub ps: &'a ProjectStructureSettings,
    pub roots: &'a StructureRoots,
    pub jdk: &'a StructureJdk,
    pub language_level: &'a str,
    pub javac_heap_mb: Option<u32>,
    pub javac_vm_options: &'a [String],
    pub cache: &'a Path,
    pub jar: &'a Path,
    pub service: &'a crate::jbuild::JavaBuildService,
}

fn structure_javac_options(
    out: &Path,
    cp: &[PathBuf],
    generated: &Path,
    level: Option<u32>,
    jdk_major: u32,
    encoding: &str,
    extra: &[String],
) -> Vec<String> {
    let separator = if cfg!(windows) { ";" } else { ":" };
    let classpath = std::iter::once(out.to_string_lossy().into_owned())
        .chain(cp.iter().filter(|p| *p != out).map(|p| p.to_string_lossy().into_owned()))
        .collect::<Vec<_>>()
        .join(separator);
    let mut args = vec![
        "-d".into(),
        out.to_string_lossy().into_owned(),
        "-classpath".into(),
        classpath,
        "-sourcepath".into(),
        String::new(),
        "-s".into(),
        generated.to_string_lossy().into_owned(),
        "-encoding".into(),
        encoding.into(),
        "-g".into(),
    ];
    args.extend(single::release_args(level, Some(jdk_major)));
    // JDK 23+ disables implicit annotation processing, so Lombok on the classpath stops
    // generating members during javac builds (#13939). `extra` comes after, so a user's
    // own `-proc:none` still wins.
    if jdk_major >= 23 {
        args.push("-proc:full".into());
    }
    args.extend(extra.iter().cloned());
    args
}

fn collect_structure_sources(dirs: &[PathBuf], excluded: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for dir in dirs {
        java_files(dir, excluded, &mut out);
    }
    out.sort();
    out.dedup();
    out
}

fn finish_structure_result(title: String, success: bool, started: Instant, messages: Vec<BuildMessage>) -> BuildResult {
    let errors = messages.iter().filter(|m| m.severity == Severity::Error).count() as u32;
    let warnings = messages.iter().filter(|m| m.severity == Severity::Warning).count() as u32;
    BuildResult {
        system: BuildSystem::Javac,
        title,
        success,
        errors,
        warnings,
        duration_ms: started.elapsed().as_secs_f64() * 1000.0,
        messages,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_structure_set(
    ctx: &StructureBuildContext<'_>,
    set_name: &'static str,
    sources: Vec<PathBuf>,
    out: &Path,
    cp: &[PathBuf],
    upstream_states: Vec<(PathBuf, PathBuf)>,
    level: Option<u32>,
    state_file: &Path,
    generated_dir: &Path,
    res_dirs: &[PathBuf],
    res_record: &Path,
    clean: bool,
    cancel: &CancellationToken,
    on_event: &(dyn Fn(BuildEvent) + Sync),
    messages: &mut Vec<BuildMessage>,
    any_work: &mut bool,
) -> IdeResult<bool> {
    if !sources.is_empty() || state_file.is_file() {
        let options = structure_javac_options(
            out,
            cp,
            generated_dir,
            level,
            ctx.jdk.major,
            ctx.roots.encoding(),
            &ctx.roots.javac_options,
        );
        let libraries: Vec<PathBuf> =
            cp.iter().filter(|e| *e != out && !upstream_states.iter().any(|(u, _)| u == *e)).cloned().collect();
        let force = BTreeSet::new();
        let set = crate::jbuild::IncrementalSet {
            module_name: module_name(ctx.root),
            set_name,
            cwd: ctx.root.to_path_buf(),
            sources,
            output: out.to_path_buf(),
            maven_build_dir: None,
            only_inside: false,
            resource_classes: BTreeSet::new(),
            options,
            libraries,
            upstream_states,
            processor_path: Vec::new(),
            processor_states: Vec::new(),
            java_home: ctx.jdk.home.clone(),
            jvm_args: crate::jbuild::with_ide_options(Vec::new(), ctx.javac_vm_options, ctx.javac_heap_mb),
            encoding: Some(ctx.roots.encoding()),
            state_file: state_file.to_path_buf(),
            generated_dir: generated_dir.to_path_buf(),
            force: &force,
            jar: ctx.jar,
            clean,
        };
        let outcome = ctx.service.compile_incremental(&set, cancel, on_event, messages)?;
        if outcome.compiled_files > 0 || outcome.outputs_changed {
            *any_work = true;
        }
        if outcome.failed {
            return Ok(false);
        }
    }
    let (copied, removed) = sync_resources_recorded(res_dirs, out, &ctx.roots.excluded, res_record, cancel)?;
    if copied > 0 || removed > 0 {
        *any_work = true;
        let action = Action::CopyResources { from: res_dirs.to_vec(), to: out.to_path_buf() };
        on_event(BuildEvent::Step { command: action.display(ctx.root), cwd: ctx.root.to_path_buf().into() });
        let text = match (copied, removed) {
            (c, 0) => format!("{c} resource file(s) copied\n"),
            (0, r) => format!("{r} resource file(s) removed\n"),
            (c, r) => format!("{c} resource file(s) copied, {r} removed\n"),
        };
        on_event(BuildEvent::Output { text, stderr: false });
    }
    Ok(true)
}

fn run_action_steps(
    steps: &[BuildStep],
    cancel: &CancellationToken,
    on_event: &(dyn Fn(BuildEvent) + Sync),
    messages: &mut Vec<BuildMessage>,
    any_work: &mut bool,
) -> IdeResult<bool> {
    for step in steps {
        let Some((action, command)) = &step.action else { continue };
        on_event(BuildEvent::Step { command: command.clone(), cwd: step.cwd.clone().into() });
        on_event(BuildEvent::Progress { message: command.clone(), fraction: None });
        match action.run(cancel) {
            Ok(text) => {
                if text != "Up to date" && !text.ends_with(" is up to date") {
                    *any_work = true;
                }
                if !text.is_empty() {
                    on_event(BuildEvent::Output { text: format!("{text}\n"), stderr: false });
                }
            }
            Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => return Err(e),
            Err(e) => {
                let m = BuildMessage {
                    severity: Severity::Error,
                    text: e.message.clone(),
                    path: None,
                    range: None,
                    code: None,
                };
                on_event(BuildEvent::Output { text: format!("{}\n", e.message), stderr: true });
                on_event(BuildEvent::Message { message: m.clone() });
                messages.push(m);
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Incremental Build / Rebuild / Build Artifacts of a Project Structure project using the
/// resident `javac` server and incremental artifact layout. Returns `None` when there are
/// no Java sources and no prior incremental compilation state.
pub fn structure_build(
    ctx: &StructureBuildContext<'_>,
    kind: BuildKind,
    cancel: &CancellationToken,
    on_event: &(dyn Fn(BuildEvent) + Sync),
) -> IdeResult<Option<BuildResult>> {
    let started = Instant::now();
    let state_root = ctx.cache.join("structure-build");
    let main_state = state_root.join("state/main-compile.json");
    let test_state = state_root.join("state/test-compile.json");
    let main_sources = collect_structure_sources(&ctx.roots.sources, &ctx.roots.excluded);
    let test_sources = collect_structure_sources(&ctx.roots.tests, &ctx.roots.excluded);
    if main_sources.is_empty() && test_sources.is_empty() && !main_state.is_file() && !test_state.is_file() {
        return Ok(None);
    }
    if kind == BuildKind::Artifacts && ctx.ps.artifacts.is_empty() {
        return Err(IdeError::invalid("No artifacts are configured: add one in Project Structure › Artifacts"));
    }

    let lock = ctx.service.lock(&state_root);
    let _guard = lock.lock().unwrap();
    let title = module_name(ctx.root);
    on_event(BuildEvent::Started { system: BuildSystem::Javac, title: title.clone() });

    let (main_out, test_out) = structure_outputs(ctx.root, ctx.ps);
    let main_gen = state_root.join("generated/main");
    let test_gen = state_root.join("generated/test");
    let main_res = state_root.join("state/main-resources.files");
    let test_res = state_root.join("state/test-resources.files");
    let mut messages = Vec::new();
    let mut any_work = false;
    let clean = kind == BuildKind::Rebuild;

    if clean {
        let dirs: Vec<PathBuf> =
            [&main_out, &test_out].into_iter().filter(|d| deletable_output(d, ctx.root, ctx.roots)).cloned().collect();
        if !dirs.is_empty() {
            let clean_step = BuildStep::action(Action::Clean(dirs), ctx.root);
            if !run_action_steps(&[clean_step], cancel, on_event, &mut messages, &mut any_work)? {
                return Ok(Some(finish_structure_result(title, false, started, messages)));
            }
        }
        for path in [&main_state, &test_state, &main_res, &test_res] {
            let _ = fs::remove_file(path);
        }
        for dir in [&main_gen, &test_gen] {
            let _ = fs::remove_dir_all(dir);
        }
        any_work = true;
    }

    let level = structure_language_level(ctx.root, ctx.ps, ctx.language_level);
    let main_libs = library_paths(ctx.root, ctx.ps, false);
    let main_res_dirs: Vec<PathBuf> = ctx.roots.sources.iter().chain(&ctx.roots.resources).cloned().collect();
    if !build_structure_set(
        ctx,
        "main",
        main_sources,
        &main_out,
        &main_libs,
        Vec::new(),
        level,
        &main_state,
        &main_gen,
        &main_res_dirs,
        &main_res,
        clean,
        cancel,
        on_event,
        &mut messages,
        &mut any_work,
    )? {
        return Ok(Some(finish_structure_result(title, false, started, messages)));
    }

    if kind != BuildKind::Artifacts && (!test_sources.is_empty() || test_state.is_file()) {
        let mut test_cp = vec![main_out.clone()];
        for entry in library_paths(ctx.root, ctx.ps, true) {
            if !test_cp.contains(&entry) {
                test_cp.push(entry);
            }
        }
        let test_res_dirs: Vec<PathBuf> = ctx.roots.tests.iter().chain(&ctx.roots.test_resources).cloned().collect();
        if !build_structure_set(
            ctx,
            "tests",
            test_sources,
            &test_out,
            &test_cp,
            vec![(main_out.clone(), main_state.clone())],
            level,
            &test_state,
            &test_gen,
            &test_res_dirs,
            &test_res,
            clean,
            cancel,
            on_event,
            &mut messages,
            &mut any_work,
        )? {
            return Ok(Some(finish_structure_result(title, false, started, messages)));
        }
    }

    if kind == BuildKind::Artifacts {
        let mut steps = Vec::new();
        for artifact in &ctx.ps.artifacts {
            steps.extend(artifact_steps(ctx.root, ctx.ps, artifact, &main_out, None, ctx.cache));
        }
        if !run_action_steps(&steps, cancel, on_event, &mut messages, &mut any_work)? {
            return Ok(Some(finish_structure_result(title, false, started, messages)));
        }
    }

    if !any_work {
        on_event(BuildEvent::Output { text: "Up to date: no changes.\n".into(), stderr: false });
    }
    Ok(Some(finish_structure_result(title, true, started, messages)))
}

/// Incremental build of one Project Structure WAR artifact for Tomcat deployment.
pub fn structure_build_war(
    ctx: &StructureBuildContext<'_>,
    artifact: &ArtifactConfig,
    war: Option<&Path>,
    cancel: &CancellationToken,
    on_event: &(dyn Fn(BuildEvent) + Sync),
) -> IdeResult<BuildResult> {
    let started = Instant::now();
    let state_root = ctx.cache.join("structure-build");
    let lock = ctx.service.lock(&state_root);
    let _guard = lock.lock().unwrap();

    let title = artifact.name.clone();
    on_event(BuildEvent::Started { system: BuildSystem::Javac, title: title.clone() });

    let (main_out, _) = structure_outputs(ctx.root, ctx.ps);
    let main_state = state_root.join("state/main-compile.json");
    let main_gen = state_root.join("generated/main");
    let main_res = state_root.join("state/main-resources.files");
    let main_sources = collect_structure_sources(&ctx.roots.sources, &ctx.roots.excluded);
    let level = structure_language_level(ctx.root, ctx.ps, ctx.language_level);
    let main_libs = library_paths(ctx.root, ctx.ps, false);
    let main_res_dirs: Vec<PathBuf> = ctx.roots.sources.iter().chain(&ctx.roots.resources).cloned().collect();
    let mut messages = Vec::new();
    let mut any_work = false;

    if !build_structure_set(
        ctx,
        "main",
        main_sources,
        &main_out,
        &main_libs,
        Vec::new(),
        level,
        &main_state,
        &main_gen,
        &main_res_dirs,
        &main_res,
        false,
        cancel,
        on_event,
        &mut messages,
        &mut any_work,
    )? {
        return Ok(finish_structure_result(title, false, started, messages));
    }

    let steps = artifact_steps(ctx.root, ctx.ps, artifact, &main_out, war, ctx.cache);
    let ok = run_action_steps(&steps, cancel, on_event, &mut messages, &mut any_work)?;
    Ok(finish_structure_result(title, ok, started, messages))
}

#[cfg(test)]
mod tests;
