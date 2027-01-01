//! Resources and classes in the output folders, and removing what is stale.

use super::{
    FileStamp, IncrementalSet, JavaBuild, LaunchOutputs, Reactor, classfile, file_stamp, incremental,
    maven_project_selection, model,
};
use crate::compile::{BuildEvent, BuildPlan};
use crate::jbuild::build::{generated_dir, state_path};
use crate::jbuild::incremental::SetState;
use crate::jbuild::model::{ProjectModel, ReactorModel, SourceSet};
use crate::jbuild::sources::{ant_match, subdir, walk_files};
use crate::maven;
use ide_core::error::ErrorKind;
use ide_core::{CancellationToken, IdeResult};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

// A private mirror may cache the plugin without the group metadata needed for the
// `resources:` prefix. Let Maven use each project's own plugin version (#10825).
pub(super) const MAVEN_RESOURCES: &str = "org.apache.maven.plugins:maven-resources-plugin:resources";

pub(super) const MAVEN_TEST_RESOURCES: &str = "org.apache.maven.plugins:maven-resources-plugin:testResources";

impl JavaBuild<'_> {
    /// Processes the resources that changed since they were last processed, with the build
    /// tool (filtering, includes, target paths), into the IDE's outputs. `Some` on failure.
    pub(super) fn resources(
        &self,
        top: Reactor,
        dir: &Path,
        projects: &[(&ProjectModel, bool)],
        cancel: &CancellationToken,
        on_event: &(dyn Fn(BuildEvent) + Sync),
    ) -> IdeResult<Option<LaunchOutputs>> {
        let mut changed: Vec<(&ProjectModel, bool, BTreeMap<PathBuf, FileStamp>)> = Vec::new();
        for (project, test) in projects {
            let set = project.set(*test);
            let stamp = resource_stamp(set, project.build_directory.as_deref(), cancel)?;
            let recorded: Option<BTreeMap<PathBuf, FileStamp>> =
                std::fs::read(state_path(dir, project, *test, "resources"))
                    .ok()
                    .and_then(|b| serde_json::from_slice(&b).ok());
            let current = |(path, copy): (&PathBuf, &Option<FileStamp>)| {
                owns_resource(set, path) && (copy.is_none() || file_stamp(path) == *copy)
            };
            if recorded.as_ref() != Some(&stamp) || !recorded_resource_outputs(dir, project, *test).iter().all(current)
            {
                changed.push((project, *test, stamp));
            }
        }
        if changed.is_empty() {
            return Ok(None);
        }
        on_event(BuildEvent::Progress { message: "Processing resources".into(), fraction: None });
        let out = model::output_root(self.cache, &top.key());
        let step = match top {
            Reactor::Maven(top) => {
                let selection = maven_project_selection(changed.iter().map(|(p, _, _)| *p));
                // The resources plugin copies a file only when it is newer than the copy; content
                // replaced without moving the mtime (a sync tool, PowerShell `Copy-Item`) would stay
                // stale while its stamp is recorded as processed.
                let mut extra =
                    vec!["-q".to_owned(), "-pl".to_owned(), selection, "-Dmaven.resources.overwrite=true".to_owned()];
                let separate = dir.join("separate.txt");
                let names: Vec<String> =
                    changed.iter().filter(|(p, _, _)| p.separate.is_some()).map(|(p, _, _)| p.key()).collect();
                std::fs::write(&separate, names.join("\n"))?;
                extra.push(format!("-Dopenidea.build.separate={}", separate.display()));
                extra.push(MAVEN_RESOURCES.into());
                if changed.iter().any(|(_, test, _)| *test) {
                    extra.push(MAVEN_TEST_RESOURCES.into());
                }
                if changed.iter().any(|(project, test, _)| *test && project.skips_tests()) {
                    extra.push("-Dmaven.test.skip=false".into());
                }
                model::maven_step(self.root, top, self.jar, &out, None, &extra)
            }
            Reactor::Gradle(g) => {
                let mut tasks = vec!["-q".to_owned()];
                for (project, test, _) in &changed {
                    let path = project.gradle_path.as_deref().unwrap_or(":");
                    let prefix = if path == ":" { String::new() } else { format!("{path}:") };
                    tasks.push(format!("{prefix}{}", if *test { "processTestResources" } else { "processResources" }));
                }
                let init = model::gradle_init_script(dir)?;
                model::gradle_step(self.root, g, &init, &out, None, &tasks)
            }
        };
        let plan = BuildPlan { system: top.system(), title: String::new(), steps: vec![step] };
        let result = crate::compile::run_sharing_outputs(self.root, &plan, cancel, on_event)?;
        if !result.success {
            return Ok(Some(LaunchOutputs {
                class_paths: Vec::new(),
                failure: Some(format!("{} could not process the resources", top.name())),
                messages: result.messages,
                ..Default::default()
            }));
        }
        for (project, test, stamp) in changed {
            self.prune_resources(dir, project, test, cancel)?;
            model::write_json(&state_path(dir, project, test, "resources"), &stamp)?;
        }
        Ok(None)
    }

    /// Removes what the sources no longer have from a source set's output: the resources step
    /// copies and overwrites, it never deletes, so a file deleted from the sources would stay on
    /// the launch's classpath (a stale `META-INF/spring.factories` then fails the application).
    pub(super) fn prune_resources(
        &self,
        dir: &Path,
        project: &ProjectModel,
        test: bool,
        cancel: &CancellationToken,
    ) -> IdeResult<()> {
        let set = project.set(test);
        let expected = resource_outputs(set, cancel)?;
        let recorded = recorded_resource_outputs(dir, project, test);
        for stale in recorded.keys().filter(|path| !expected.contains(*path) && owns_resource(set, path)) {
            let _ = std::fs::remove_file(stale);
            // The folders a removed resource leaves empty are not part of the output either.
            let mut parent = stale.parent();
            while let Some(folder) = parent.filter(|d| d.starts_with(&set.output) && *d != set.output) {
                if std::fs::remove_dir(folder).is_err() {
                    break;
                }
                parent = folder.parent();
            }
        }
        let copies: ResourceOutputs = expected.into_iter().map(|path| (path.clone(), file_stamp(&path))).collect();
        model::write_json(&state_path(dir, project, test, "resource-outputs"), &copies)
    }

    /// Stops watching the copies an annotation processor wrote over: the two would otherwise
    /// replace each other's file in every build.
    pub(super) fn release_overwritten_resources(
        &self,
        dir: &Path,
        project: &ProjectModel,
        test: bool,
    ) -> IdeResult<()> {
        let mut copies = recorded_resource_outputs(dir, project, test);
        let mut released = false;
        for (path, copy) in &mut copies {
            if copy.is_some() && file_stamp(path).is_some_and(|now| Some(now) != *copy) {
                *copy = None;
                released = true;
            }
        }
        if released {
            model::write_json(&state_path(dir, project, test, "resource-outputs"), &copies)?;
        }
        Ok(())
    }

    /// Removes the classes of a source set and its record: the next build compiles it from scratch.
    pub(super) fn clean(&self, top: Reactor, dir: &Path, project: &ProjectModel, test: bool) -> IdeResult<()> {
        let set = project.set(test);
        let state = state_path(dir, project, test, "compile");
        if self.is_maven_output(top, set) {
            // The compilation from scratch removes the other classes of the set's sources.
            let classes = incremental::load_state(&state).unwrap_or_default().classes;
            for record in classes.values().filter(|record| record.file.starts_with(&set.output)) {
                let _ = std::fs::remove_file(&record.file);
            }
        } else {
            remove_classes(&set.output, &resource_classes(dir, project, test));
        }
        let _ = std::fs::remove_dir_all(generated_dir(dir, project, test));
        let _ = std::fs::remove_file(state);
        Ok(())
    }

    /// Whether the set compiles into Maven's own folder, not into the IDE's cache.
    pub(super) fn is_maven_output(&self, top: Reactor, set: &SourceSet) -> bool {
        matches!(top, Reactor::Maven(_)) && !set.output.starts_with(self.cache)
    }
}

/// Deletes the `.class` files under `dir`, keeping the resources next to them and those in `keep`.
pub(super) fn remove_classes(dir: &Path, keep: &BTreeSet<PathBuf>) {
    for_each_class(dir, |path| {
        if !keep.contains(&path) {
            let _ = std::fs::remove_file(path);
        }
    });
}

/// Deletes the classes in Maven's output folder that another build, or one of the IDE that was
/// killed, compiled and that aren't among `known`: of a source of the set, now or in its `previous`
/// state, or of one Maven last compiled that may be gone by now. Any other class was put there by
/// a plugin (`dependency:unpack`) and stays.
pub(super) fn remove_foreign_classes<'a>(
    set: &IncrementalSet,
    build_dir: &Path,
    previous: &SetState,
    known: impl Iterator<Item = &'a PathBuf>,
) {
    let known: HashSet<&std::ffi::OsStr> = known.map(|path| path.as_os_str()).collect();
    let mut foreign = Vec::new();
    for_each_class(&set.output, |path| {
        if !known.contains(path.as_os_str()) {
            foreign.push(path);
        }
    });
    if foreign.is_empty() {
        return;
    }
    // A file system may ignore case, and some normalize what isn't ASCII.
    let key = |path: &std::ffi::OsStr| path.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
    let known: HashSet<String> = known.into_iter().map(key).collect();
    foreign.retain(|path| {
        let key = key(path.as_os_str());
        key.is_ascii() && !known.contains(&key)
    });
    if foreign.is_empty() {
        return;
    }
    let mut compiled: HashMap<String, Vec<String>> = HashMap::new();
    let mut add = |source: &str| {
        let source = source.replace('\\', "/");
        if let Some(name) = source.rsplit('/').next() {
            compiled.entry(name.to_owned()).or_default().push(source);
        }
    };
    let sources = set.sources.iter().chain(previous.sources.keys()).chain(&previous.dirty);
    sources.for_each(|source| add(&source.to_string_lossy()));
    // Files the compiler plugin lists as the input of each of its executions.
    for goal in ["compile", "testCompile"] {
        let goal = build_dir.join("maven-status/maven-compiler-plugin").join(goal);
        for execution in std::fs::read_dir(goal).into_iter().flatten().flatten() {
            let list = std::fs::read(execution.path().join("inputFiles.lst")).unwrap_or_default();
            String::from_utf8_lossy(&list).lines().for_each(&mut add);
        }
    }
    let generated = [
        build_dir.join("generated-sources/annotations"),
        build_dir.join("generated-test-sources/test-annotations"),
        set.generated_dir.clone(),
    ];
    for class in foreign {
        let Some(source) = std::fs::read(&class).ok().and_then(|bytes| classfile::class_file_source(&bytes)) else {
            continue;
        };
        let suffix = format!("/{source}");
        let name = source.rsplit('/').next().unwrap_or(&source);
        if compiled.get(name).is_some_and(|paths| paths.iter().any(|path| path.ends_with(&suffix)))
            || generated.iter().any(|dir| dir.join(&source).is_file())
        {
            let _ = std::fs::remove_file(class);
        }
    }
}

fn for_each_class(dir: &Path, mut f: impl FnMut(PathBuf)) {
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                pending.push(path);
            } else if path.extension().is_some_and(|e| e == "class") {
                f(path);
            }
        }
    }
}

/// Removes the outputs in the IDE's cache that no project of the build has any more: earlier
/// versions kept all of them there.
pub(super) fn remove_unused_outputs(out: &Path, model: &ReactorModel) {
    for entry in std::fs::read_dir(out).into_iter().flatten().flatten() {
        if !model.outputs().any(|output| output.starts_with(entry.path())) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Whether a symbolic link (or a junction) on the way from the project at `dir` to `output`, or in
/// it, leads a build that writes and deletes files there somewhere else. A folder the user made
/// read-only isn't the IDE's to change either.
pub(super) fn leads_elsewhere(dir: &Path, output: &Path) -> bool {
    let is_link = |path: &Path| std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink());
    if output.ancestors().take_while(|at| !dir.starts_with(at)).any(is_link) {
        return true;
    }
    let mut pending = vec![output.to_path_buf()];
    while let Some(folder) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        // Windows sets the attribute on ordinary folders.
        if cfg!(unix) && std::fs::metadata(&folder).is_ok_and(|m| m.permissions().readonly()) {
            return true;
        }
        for entry in entries.flatten() {
            match entry.file_type() {
                Ok(kind) if kind.is_symlink() => return true,
                Ok(kind) if kind.is_dir() => pending.push(entry.path()),
                _ => {}
            }
        }
    }
    false
}

/// Whether the `target` folder of a Maven module isn't the IDE's to empty: Git tracks files in it, or it leads
/// somewhere else.
pub(crate) fn keeps_users_files(module: &Path, cancel: &CancellationToken) -> IdeResult<bool> {
    if leads_elsewhere(module, &module.join("target")) {
        return Ok(true);
    }
    let args = ["-c", "core.fsmonitor=false", "-c", "safe.directory=*", "ls-files", "-z", "--", "target"];
    match crate::process::run("git", &args.map(str::to_owned), module, &BTreeMap::new(), cancel, |_, _| {}) {
        Ok(listed) => Ok(listed.success && !listed.text.trim().is_empty()),
        Err(e) if e.kind == ErrorKind::Cancelled => Err(e),
        Err(_) => Ok(false),
    }
}

pub(super) fn tracked_file(dir: &Path) -> PathBuf {
    dir.join("tracked.txt")
}

/// The folders holding files Git tracks in the projects of a reactor: classes the project keeps in
/// its repository are not the IDE's to rewrite. None without Git or a repository.
pub(super) fn tracked_folders(
    root: &Path,
    projects: &[&maven::MavenProject],
    cancel: &CancellationToken,
) -> IdeResult<BTreeSet<String>> {
    let mut dirs: Vec<PathBuf> = projects.iter().map(|p| subdir(root, &p.dir)).collect();
    dirs.sort();
    // A folder sorts before those inside it.
    dirs.dedup_by(|dir, outer| dir.starts_with(outer));
    let mut folders = BTreeSet::new();
    for dir in dirs {
        // The project is trusted, also when its folder belongs to another user.
        let args = ["-c", "core.fsmonitor=false", "-c", "safe.directory=*", "ls-files", "-z", "--recurse-submodules"]
            .map(str::to_owned);
        let listed = match crate::process::run("git", &args, &dir, &BTreeMap::new(), cancel, |_, _| {}) {
            Ok(listed) if listed.success => listed.text,
            Err(e) if e.kind == ErrorKind::Cancelled => return Err(e),
            _ => continue,
        };
        for file in listed.split('\0').map(|file| file.trim_start_matches(['\r', '\n'])) {
            if let Some((folder, _)) = file.rsplit_once('/') {
                folders.insert(dir.join(folder).display().to_string());
            }
        }
    }
    Ok(folders)
}

/// `(length, mtime)` of every file in a source set's resource folders, except what builds write
/// into `build_dir` when it lies in one of them (`LICENSE` taken from the project's own folder).
pub(super) fn resource_stamp(
    set: &SourceSet,
    build_dir: Option<&Path>,
    cancel: &CancellationToken,
) -> IdeResult<BTreeMap<PathBuf, FileStamp>> {
    let mut out = BTreeMap::new();
    for root in &set.resources {
        let build_dir = build_dir.filter(|dir| !root.directory.starts_with(dir));
        walk_files(&root.directory, cancel, &mut |path, _, _| {
            if build_dir.is_some_and(|dir| path.starts_with(dir)) {
                return;
            }
            if let Some(stamp) = file_stamp(&path) {
                out.insert(path, stamp);
            }
        })?;
    }
    Ok(out)
}

/// The copies of a source set's resources, as the build tool left them. `None` for one that
/// isn't watched: the build tool leaves the file out, or an annotation processor writes it too.
pub(super) type ResourceOutputs = BTreeMap<PathBuf, Option<FileStamp>>;

fn recorded_resource_outputs(dir: &Path, project: &ProjectModel, test: bool) -> ResourceOutputs {
    let Ok(bytes) = std::fs::read(state_path(dir, project, test, "resource-outputs")) else {
        return Default::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        // Older versions recorded the paths alone.
        let paths: BTreeSet<PathBuf> = serde_json::from_slice(&bytes).unwrap_or_default();
        paths.into_iter().map(|path| (path, None)).collect()
    })
}

pub(super) fn resource_classes(dir: &Path, project: &ProjectModel, test: bool) -> BTreeSet<PathBuf> {
    let copies = recorded_resource_outputs(dir, project, test);
    copies.into_keys().filter(|path| path.extension().is_some_and(|e| e == "class")).collect()
}

fn owns_resource(set: &SourceSet, path: &Path) -> bool {
    path.strip_prefix(&set.output).is_ok_and(|rel| {
        !rel.as_os_str().is_empty() && rel.components().all(|c| matches!(c, std::path::Component::Normal(_)))
    })
}

/// Where `process-resources` puts each file of a source set's resource folders: the output folder,
/// the root's target path, then the path under the root, filtered by its includes and excludes.
pub(super) fn resource_outputs(set: &SourceSet, cancel: &CancellationToken) -> IdeResult<BTreeSet<PathBuf>> {
    let mut out = BTreeSet::new();
    for root in &set.resources {
        let target = set.output.join(root.target_path.as_deref().unwrap_or("").replace('\\', "/"));
        walk_files(&root.directory, cancel, &mut |path, _, _| {
            let rel = path.strip_prefix(&root.directory).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            let included = root.includes.is_empty() || root.includes.iter().any(|p| ant_match(p, &rel));
            if !included || root.excludes.iter().any(|p| ant_match(p, &rel)) {
                return;
            }
            let path = target.join(&rel);
            if owns_resource(set, &path) {
                out.insert(path);
            }
        })?;
    }
    Ok(out)
}
