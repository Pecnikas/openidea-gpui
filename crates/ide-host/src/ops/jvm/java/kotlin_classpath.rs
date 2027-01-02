//! What Kotlin sources compile against, as far as the IDE knows it: from a Java language server that has imported the
//! project. Nothing is started, built or resolved for it.

use crate::Host;
use crate::ops::build::{load, workspace};
use ide_build::BuildModel;
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// After its import the server answers at once, unless its build is running.
const ANSWER: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KotlinClasspath {
    /// Existing jars and class folders, each once.
    pub entries: Vec<PathBuf>,
    pub jdk_home: Option<PathBuf>,
    pub jdk_major: Option<u32>,
}

/// The classpath of every module with Kotlin sources under the folder `path`, or of the module of the file `path`.
/// `None` when it isn't known for one of them, and for a file when the rest of its module or a module it uses has not
/// been compiled: names that don't resolve make findings that are wrong.
pub async fn kotlin_classpath(
    host: &Host,
    window: &str,
    path: PathBuf,
    cancel: &CancellationToken,
) -> IdeResult<Option<KotlinClasspath>> {
    host.require_trust(window)?;
    let project = host.project(window)?;
    let (owner, token) = (project.clone(), cancel.clone());
    let (alone, modules, jdk) = crate::ops::blocking(move || {
        let scope = workspace::scope_for(&owner, &path)?;
        let model = load(&scope.root, &scope.cache, &scope.settings);
        let alone = path.is_file();
        let modules = if alone {
            module_of(&scope.root, &model, &path).into_iter().collect()
        } else {
            kotlin_modules(&scope.root, &model, &token)?
        };
        let jdk = match modules.first().filter(|_| alone) {
            Some(module) => ide_sdk::apply::module_jdk(&scope.root, module, &scope.settings),
            None => ide_sdk::apply::project_jdk(&scope.root, &scope.settings),
        };
        Ok((alone, modules, jdk))
    })
    .await?;
    if modules.is_empty() {
        return Ok(None);
    }
    let asked = project.lsp.imported_java_libraries(modules.clone(), cancel);
    let answers = tokio::time::timeout(ANSWER, asked).await.unwrap_or_default();
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let mut all = Vec::with_capacity(modules.len());
    for module in modules {
        let Some(found) = answers.get(&module) else { return Ok(None) };
        all.push((module, found.clone()));
    }
    let entries = crate::ops::blocking(move || Ok(usable(all, alone))).await?;
    let (jdk_home, jdk_major) = jdk.map_or((None, None), |j| (Some(j.home), Some(j.major)));
    Ok(entries.map(|entries| KotlinClasspath { entries, jdk_home, jdk_major }))
}

fn projects<'a>(root: &'a Path, model: &'a BuildModel) -> impl Iterator<Item = PathBuf> + 'a {
    let maven = model.maven.iter().flat_map(|m| &m.projects).map(|p| p.dir.as_str());
    // buildSrc and included builds only build the project.
    let gradle = model.gradle.iter().flat_map(|g| &g.projects).filter(|p| p.build.is_none()).map(|p| p.dir.as_str());
    maven.chain(gradle).map(|dir| if dir.is_empty() { root.to_path_buf() } else { root.join(dir) })
}

fn module_of(root: &Path, model: &BuildModel, file: &Path) -> Option<PathBuf> {
    projects(root, model).filter(|dir| file.starts_with(dir)).max_by_key(|dir| dir.components().count())
}

fn kotlin_modules(root: &Path, model: &BuildModel, cancel: &CancellationToken) -> IdeResult<Vec<PathBuf>> {
    let mut all: Vec<PathBuf> = projects(root, model).collect();
    all.sort();
    all.dedup();
    let mut found = Vec::new();
    for module in &all {
        if has_kotlin(module, &all, cancel)? {
            found.push(module.clone());
        }
    }
    Ok(found)
}

/// Whether `dir` has a `.kt` file outside the folders of the other `modules`, build output and hidden folders.
fn has_kotlin(dir: &Path, modules: &[PathBuf], cancel: &CancellationToken) -> IdeResult<bool> {
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let (path, name) = (entry.path(), entry.file_name());
            let name = name.to_string_lossy();
            // Links are not followed: they can lead back up.
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_file() && name.ends_with(".kt") {
                return Ok(true);
            }
            let searched = name != "buildSrc" && ide_core::folders::is_searched_dir(dir, &path);
            if kind.is_dir() && searched && modules.binary_search(&path).is_err() {
                folders.push(path);
            }
        }
    }
    Ok(false)
}

/// The class folders of a module's own Kotlin code, main first, in Gradle's and Maven's usual places.
fn outputs(module: &Path) -> [PathBuf; 4] {
    ["build/classes/kotlin/main", "target/classes", "build/classes/kotlin/test", "target/test-classes"]
        .map(|dir| module.join(dir))
}

fn usable(modules: Vec<(PathBuf, Vec<PathBuf>)>, alone: bool) -> Option<Vec<PathBuf>> {
    let mut entries: Vec<PathBuf> = Vec::new();
    for (module, found) in modules {
        let kotlin = |p: &PathBuf| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            name.starts_with("kotlin-stdlib") && name.ends_with(".jar") && p.is_file()
        };
        // Without it the server did not resolve the module: a multiplatform or Android one, or a failed import.
        if !found.iter().any(kotlin) {
            return None;
        }
        if alone {
            let [gradle, maven, ..] = outputs(&module);
            let compiled = gradle.is_dir() || maven.is_dir();
            let unbuilt = found.iter().any(|p| p.ends_with("build/classes/kotlin/main") && !p.is_dir());
            if !compiled || unbuilt {
                return None;
            }
            entries.extend(outputs(&module));
        }
        entries.extend(found);
    }
    let mut seen = std::collections::HashSet::new();
    entries.retain(|p| seen.insert(p.clone()) && p.exists());
    Some(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: PathBuf) -> PathBuf {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "").unwrap();
        path
    }

    fn model(dirs: &[(&str, Option<&str>)]) -> BuildModel {
        let project = |(dir, build): &(&str, Option<&str>)| ide_build::GradleProject {
            dir: (*dir).into(),
            build: build.map(Into::into),
            ..Default::default()
        };
        let gradle = ide_build::GradleModel { projects: dirs.iter().map(project).collect(), ..Default::default() };
        BuildModel { gradle: vec![gradle], ..Default::default() }
    }

    #[test]
    fn kotlin_only_in_a_package_named_like_output_counts() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path().join("build.gradle"));
        write(dir.path().join("build/generated/B.kt"));
        let cancel = CancellationToken::new();
        assert!(!has_kotlin(dir.path(), &[], &cancel).unwrap());
        write(dir.path().join("src/main/kotlin/com/acme/build/A.kt"));
        assert!(has_kotlin(dir.path(), &[], &cancel).unwrap());
    }

    #[test]
    fn modules_with_kotlin_of_their_own_are_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root.join("app/src/main/kotlin/A.kt"));
        write(root.join("java/src/main/java/A.java"));
        write(root.join("java/build/generated/B.kt"));
        write(root.join("java/build.gradle.kts"));
        write(root.join("buildSrc/src/main/kotlin/C.kt"));
        let model = model(&[("", None), ("app", None), ("java", None), ("buildSrc", Some(":buildSrc"))]);
        let cancel = CancellationToken::new();
        let found = kotlin_modules(root, &model, &cancel).unwrap();
        assert_eq!(found, [root.join("app")]);
        assert_eq!(module_of(root, &model, &root.join("app/src/main/kotlin/A.kt")), Some(root.join("app")));
        cancel.cancel();
        assert!(kotlin_modules(root, &model, &cancel).is_err());
    }

    #[test]
    fn a_classpath_without_the_standard_library_is_not_known() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (stdlib, other) = (write(root.join("kotlin-stdlib-2.2.0.jar")), write(root.join("x.jar")));
        let both = vec![other.clone(), stdlib.clone(), stdlib.clone(), root.join("gone.jar")];
        assert_eq!(usable(vec![(root.into(), both.clone())], false), Some(vec![other.clone(), stdlib]));
        assert_eq!(usable(vec![(root.into(), both), (root.join("web"), vec![other])], false), None);
        assert_eq!(usable(vec![(root.into(), vec![root.join("kotlin-stdlib-gone.jar")])], false), None);
    }

    #[test]
    fn a_file_alone_needs_the_classes_of_its_module_and_of_the_ones_it_uses() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (app, lib) = (root.join("app"), root.join("lib/build/classes/kotlin/main"));
        let stdlib = write(root.join("kotlin-stdlib.jar"));
        let found = vec![stdlib.clone(), lib.clone()];
        let ask = || usable(vec![(app.clone(), found.clone())], true);
        assert_eq!(ask(), None, "nothing is compiled");
        let own = app.join("build/classes/kotlin/main");
        std::fs::create_dir_all(&own).unwrap();
        assert_eq!(ask(), None, "the used module is not compiled");
        std::fs::create_dir_all(&lib).unwrap();
        assert_eq!(ask(), Some(vec![own, stdlib, lib]));
    }
}
