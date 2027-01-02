//! Resolve linked artifacts in delegated Maven launches, from compilation through the classpath probe.
use super::*;
use crate::compile::fingerprint::launch_fingerprint;
use crate::compile::launch::{
    EXTENSIONS, add_extension, launch_failure, launch_file, launch_reactor, merged_launch_plan, own_extensions,
};
use crate::compile::plans::maven::{
    has_reactor_test_jar, is_test_jar_dependency, maven_launch_projects, maven_reactor,
};
use crate::compile::plans::{rel_str, subdir};
use crate::compile::runner::{claim_maven_outputs, run_sharing_outputs};
use crate::{BuildModel, maven};
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::collections::BTreeSet;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

const ARTIFACTS: &str = "-Dopenidea.launch.artifacts=";
type Reactor<'a> = (usize, &'a str);
type Coordinates<'a> = (&'a str, &'a str, &'a str);

#[derive(Default)]
struct Upstream<'a> {
    selected: BTreeMap<Reactor<'a>, BTreeMap<PathBuf, bool>>,
    edges: BTreeMap<Reactor<'a>, BTreeSet<Reactor<'a>>>,
    ambiguous: HashSet<String>,
}

impl<'a> Upstream<'a> {
    fn select(scopes: &[(&Path, &'a BuildModel)], modules: &[PathBuf], test: bool) -> Self {
        let mut projects: HashMap<Coordinates, _> = HashMap::new();
        for (index, (_, model)) in scopes.iter().enumerate() {
            for p in model.maven.iter().flat_map(|m| &m.projects) {
                // An ambiguous coordinate remains Maven's to resolve.
                let key = (p.group_id.as_str(), p.artifact_id.as_str(), p.version.as_str());
                projects.entry(key).and_modify(|v| *v = None).or_insert(Some((index, p)));
            }
        }
        let mut graph = Self::default();
        let mut pending: Vec<_> = modules.iter().map(|m| (0, m.clone(), test)).collect();
        while let Some((i, module, tests)) = pending.pop() {
            let (root, model) = scopes[i];
            let Some(m) = &model.maven else { continue };
            let Some(top) = maven_reactor(m, &rel_str(root, &module)) else { continue };
            let key = (i, top.pom.as_str());
            let selected = graph.selected.entry(key).or_default();
            if let Some(previous) = selected.get(&module)
                && (*previous || !tests)
            {
                continue;
            }
            selected.insert(module.clone(), tests);
            for p in maven_launch_projects(root, m, &module, tests) {
                for dep in &p.dependencies {
                    if !dep.resolved() || dep.scope == "system" || (dep.scope == "test" && !tests) {
                        continue;
                    }
                    let Some(version) = dep.version.as_deref() else { continue };
                    let coords = (dep.group_id.as_str(), dep.artifact_id.as_str(), version);
                    let Some(&Some((j, other))) = projects.get(&coords) else { continue };
                    let (dir, linked) = scopes[j];
                    let Some(parent) = linked.maven.as_ref().and_then(|m| maven::reactor_for_pom(m, &other.pom)) else {
                        continue;
                    };
                    let target = (j, parent.pom.as_str());
                    if target != key {
                        graph.edges.entry(key).or_default().insert(target);
                        pending.push((j, subdir(dir, &other.dir), is_test_jar_dependency(dep)));
                    }
                }
            }
        }
        for ((g, a, v), p) in projects {
            if p.is_none() {
                graph.ambiguous.insert(format!("{g}:{a}:{v}"));
            }
        }
        graph
    }

    fn order(&mut self) -> IdeResult<Vec<Reactor<'a>>> {
        let mut order = Vec::new();
        while !self.edges.is_empty() {
            let ready: BTreeSet<_> =
                self.edges.values().flatten().copied().filter(|r| !self.edges.contains_key(r)).collect();
            if ready.is_empty() {
                return Err(IdeError::invalid("Cyclic dependency between linked Maven reactors"));
            }
            order.extend(ready.iter().copied());
            self.edges.retain(|_, deps| {
                deps.retain(|r| !ready.contains(r));
                !deps.is_empty()
            });
        }
        Ok(order)
    }
}

/// Build each dependency in its own reactor. Only the launch's private model receives the
/// workspace reader option, so the same artifacts reach the compile and runtime classpaths.
#[allow(clippy::too_many_arguments)]
pub fn prepare_linked_launch(
    root: &Path,
    model: &mut BuildModel,
    modules: &[PathBuf],
    test: bool,
    kind: BuildKind,
    others: &[(PathBuf, BuildModel)],
    cancel: &CancellationToken,
    on_event: &(dyn Fn(BuildEvent) + Sync),
) -> IdeResult<()> {
    let scopes: Vec<_> =
        std::iter::once((root, &*model)).chain(others.iter().map(|(dir, model)| (dir.as_path(), model))).collect();
    let mut graph = Upstream::select(&scopes, modules, test);
    let order = graph.order()?;
    if order.is_empty() {
        return Ok(());
    }
    let mut manifest = String::new();
    for key in order {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let (dir, build) = scopes[key.0];
        let selected: Vec<_> = graph.selected[&key].keys().cloned().collect();
        let mut plan = merged_launch_plan(dir, build, &selected, true, BuildKind::Artifacts, cancel)?;
        if plan.system != BuildSystem::Maven || plan.steps.len() != 1 {
            return Err(IdeError::invalid("Expected a linked Maven reactor"));
        }
        let tests = graph.selected[&key].values().any(|&include| include)
            || selected.iter().any(|p| has_reactor_test_jar(dir, build, p));
        if !tests {
            plan.steps[0].args.push("-Dmaven.test.skip=true".into());
        }
        let folders = plan.steps.iter().map(|step| step.cwd.clone());
        let _outputs = claim_maven_outputs(dir, folders, true, cancel, on_event)?;
        let step = &mut plan.steps[0];
        // `clean` deletes all of the module's build folder, so only when a source of the last build is gone.
        let mut lost = false;
        let mut records = Vec::new();
        for module in &selected {
            let Some(inputs) = launch_fingerprint(dir, build, module, tests, None, cancel)? else {
                continue;
            };
            let name = blake3::hash(module.to_string_lossy().as_bytes());
            let path = ide_core::private_temp::dir("maven-launch")?.join(format!("{name}-{tests}.json"));
            let files: BTreeSet<_> = inputs.input_files().map(Path::to_owned).collect();
            if let Ok(bytes) = std::fs::read(&path)
                && let Ok(old) = serde_json::from_slice::<BTreeSet<PathBuf>>(&bytes)
            {
                lost |= !old.is_subset(&files);
            }
            records.push((path, files));
        }
        let mut clean = kind == BuildKind::Rebuild;
        if lost && !clean {
            clean = may_clean(selected.iter().map(PathBuf::as_path), cancel, on_event)?;
        }
        if clean {
            step.args.insert(0, "clean".into());
        }
        let record = tempfile::NamedTempFile::new()?;
        step.args.push(format!("-Dopenidea.launch.record={}", record.path().display()));
        if !manifest.is_empty() {
            step.args.push(format!("{ARTIFACTS}{}", launch_file(manifest.as_bytes(), "tsv")?.display()));
        }
        enable_reader(step)?;
        if let Some(failure) = launch_failure(&run_sharing_outputs(dir, &plan, cancel, on_event)?) {
            return Err(IdeError::internal(failure));
        }
        let produced = std::fs::read_to_string(record.path())?;
        if produced.is_empty() {
            return Err(IdeError::internal("Maven did not report its linked artifacts"));
        }
        for line in produced.lines() {
            if let Some((gav, _)) = line.split_once('\t')
                && !graph.ambiguous.contains(gav)
            {
                manifest.push_str(line);
                manifest.push('\n');
            }
        }
        for (path, inputs) in records {
            if let Ok(bytes) = serde_json::to_vec(&inputs) {
                let _ = std::fs::write(path, bytes);
            }
        }
    }
    // Include artifact changes in the launch fingerprint even when their paths stay the same.
    let mut digest = blake3::Hasher::new();
    for line in manifest.lines() {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let (_, path) = line.rsplit_once('\t').ok_or_else(|| IdeError::invalid("Invalid artifact record"))?;
        digest.update_reader(std::fs::File::open(path)?)?;
    }
    manifest.push_str(&format!("#{}\n", digest.finalize()));
    let file = launch_file(manifest.as_bytes(), "tsv")?;
    let top = launch_reactor(root, model, &modules[0]).ok_or_else(|| IdeError::invalid("No launch reactor"))?;
    let p = model
        .maven
        .iter_mut()
        .flat_map(|m| &mut m.projects)
        .find(|p| p.dir == top)
        .ok_or_else(|| IdeError::invalid("No launch reactor"))?;
    p.options.push(format!("{ARTIFACTS}{}", file.display()));
    Ok(())
}

/// Whether a launch may add `clean` by itself to the build of `modules`: not when the target folder of one of them
/// holds what isn't the IDE's to delete. The build output then says that old classes may remain.
fn may_clean<'a>(
    modules: impl Iterator<Item = &'a Path>,
    cancel: &CancellationToken,
    on_event: &(dyn Fn(BuildEvent) + Sync),
) -> IdeResult<bool> {
    let mut clean = true;
    for module in modules {
        if crate::jbuild::keeps_users_files(module, cancel)? {
            let text = format!(
                "Classes of deleted sources may remain in {}: it holds files tracked by Git or a link, so it was not \
                 cleaned.\n",
                module.join("target").display()
            );
            on_event(BuildEvent::Output { text, stderr: true });
            clean = false;
        }
    }
    Ok(clean)
}

/// [`may_clean`] for the launch of `module`, whose build takes the modules it depends on along.
pub fn launch_may_clean(
    root: &Path,
    model: &BuildModel,
    module: &Path,
    test: bool,
    cancel: &CancellationToken,
    on_event: &(dyn Fn(BuildEvent) + Sync),
) -> IdeResult<bool> {
    let projects = model.maven.iter().flat_map(|m| maven_launch_projects(root, m, module, test));
    let modules: Vec<_> = projects.map(|p| subdir(root, &p.dir)).collect();
    may_clean(modules.iter().map(PathBuf::as_path), cancel, on_event)
}

/// A language server fallback can still name the installed SNAPSHOT.
pub fn uses_linked_artifacts(model: &BuildModel) -> bool {
    model.maven.iter().flat_map(|m| &m.projects).any(|p| p.options.iter().any(|o| o.starts_with(ARTIFACTS)))
}

fn enable_reader(step: &mut BuildStep) -> IdeResult<()> {
    if !step.args.iter().any(|arg| arg.starts_with(EXTENSIONS)) {
        step.args.extend(own_extensions(step).map(|paths| format!("{EXTENSIONS}{paths}")));
    }
    add_extension(step)
}

pub(super) fn enable_if_linked(step: &mut BuildStep) -> IdeResult<()> {
    if step.args.iter().any(|a| a.starts_with(ARTIFACTS)) {
        enable_reader(step)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BuildModel;
    use crate::compile::launch::build_for_launch;
    use crate::compile::single::module_classpath;
    use ide_core::CancellationToken;

    use std::fs;
    use std::path::{Path, PathBuf};

    fn member(root: &Path, name: &str, deps: &str) -> (PathBuf, BuildModel) {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        let deps = deps.split_whitespace().map(|d| format!(
            "<dependency><groupId>ide.test</groupId><artifactId>{d}</artifactId><version>1-SNAPSHOT</version></dependency>"
        )).collect::<String>();
        let pom = format!(
            "<project><modelVersion>4.0.0</modelVersion><groupId>ide.test</groupId>
            <artifactId>{name}</artifactId><version>1-SNAPSHOT</version>
            <properties><maven.compiler.release>8</maven.compiler.release></properties>
            <dependencies>{deps}</dependencies></project>"
        );
        fs::write(dir.join("pom.xml"), pom).unwrap();
        let build = crate::load(&dir, &dir.join("cache"), None);
        (dir, build)
    }

    #[test]
    fn orders_only_unambiguous_linked_dependencies_and_rejects_cycles() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let app = member(root, "app", "lib extra");
        let lib = member(root, "lib", "base");
        let base = member(root, "base", "");
        let extra = member(root, "extra", "");
        let scopes =
            [(&*app.0, &app.1), (&*lib.0, &lib.1), (&*base.0, &base.1), (&*extra.0, &extra.1), (&*extra.0, &extra.1)];
        let mut graph = Upstream::select(&scopes, std::slice::from_ref(&app.0), false);
        assert_eq!(graph.order().unwrap(), [(2, "pom.xml"), (1, "pom.xml")]);
        assert!(graph.ambiguous.contains("ide.test:extra:1-SNAPSHOT"));
        let mut cycle = member(root, "base", "app");
        let scopes = [(&*app.0, &app.1), (&*lib.0, &lib.1), (&*cycle.0, &cycle.1)];
        assert!(Upstream::select(&scopes, std::slice::from_ref(&app.0), false).order().is_err());
        cycle.1.maven.as_mut().unwrap().projects[0].dependencies[0].scope = "test".into();
        let scopes = [(&*app.0, &app.1), (&*lib.0, &lib.1), (&*cycle.0, &cycle.1)];
        assert_eq!(Upstream::select(&scopes, std::slice::from_ref(&app.0), false).order().unwrap().len(), 2);
    }

    #[test]
    fn a_launch_does_not_clean_folders_that_hold_the_users_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let pom = |body: &str| {
            format!(
                "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><version>1</version>{body}</project>"
            )
        };
        let modules = "<artifactId>top</artifactId><packaging>pom</packaging><modules><module>lib</module><module>app</module></modules>";
        let needs = "<artifactId>app</artifactId><dependencies><dependency><groupId>g</groupId><artifactId>lib</artifactId><version>1</version></dependency></dependencies>";
        for (dir, body) in [("", modules), ("lib", "<artifactId>lib</artifactId>"), ("app", needs)] {
            fs::create_dir_all(root.join(dir)).unwrap();
            fs::write(root.join(dir).join("pom.xml"), pom(body)).unwrap();
        }
        let model = crate::load(&root, &root.join("cache"), Some(root.join("m2")));
        let git = |args: &[&str]| {
            assert!(std::process::Command::new("git").args(args).current_dir(&root).status().unwrap().success());
        };
        let said = std::sync::Mutex::new(String::new());
        let may_clean = |module: &str| {
            let listen = |e| {
                if let BuildEvent::Output { text, .. } = e {
                    said.lock().unwrap().push_str(&text);
                }
            };
            launch_may_clean(&root, &model, &root.join(module), false, &CancellationToken::new(), &listen).unwrap()
        };
        for module in ["lib", "app"] {
            fs::create_dir_all(root.join(module).join("target/classes")).unwrap();
            fs::write(root.join(module).join("target/classes/A.class"), "").unwrap();
        }
        assert!(may_clean("app"), "no repository");
        git(&["init", "-q"]);
        assert!(may_clean("app"), "nothing is tracked");
        git(&["add", "-f", "lib/target/classes/A.class"]);
        assert!(!may_clean("lib"));
        assert!(!may_clean("app"), "its build takes lib along");
        assert!(said.lock().unwrap().contains(&root.join("lib").join("target").display().to_string()));
        git(&["rm", "-q", "--cached", "lib/target/classes/A.class"]);
        assert!(may_clean("app"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("app"), root.join("lib/target/link")).unwrap();
            assert!(!may_clean("app"), "a link in the folder");
        }
    }

    #[test]
    #[ignore = "requires Maven and a JDK"]
    fn delegated_launch_compiles_and_runs_with_a_linked_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let (app, mut model) = member(&root, "app", "lib");
        let fresh = model.clone();
        let lib = member(&root, "lib", "");
        let source = |dir: &Path, name: &str, body: &str| {
            let src = dir.join("src/main/java/demo");
            fs::create_dir_all(&src).unwrap();
            fs::write(src.join(format!("{name}.java")), format!("package demo; public class {name} {{ {body} }}"))
                .unwrap();
        };
        source(&lib.0, "Lib", "public static String added(){ return \"fresh\"; }");
        source(&app, "App", "public static void main(String[] args){ System.out.println(Lib.added()); }");
        let cancel = CancellationToken::new();
        let event = |e| eprintln!("{e:?}");
        let jar = lib.0.join("target/lib-1-SNAPSHOT.jar");
        let resources = lib.0.join("src/main/resources");
        fs::create_dir_all(&resources).unwrap();
        // What something else put there before the first delegated launch stays.
        let stale = lib.0.join("target/classes/old-branch.xml");
        fs::create_dir_all(stale.parent().unwrap()).unwrap();
        fs::write(&stale, "<stale/>").unwrap();
        fs::write(resources.join("deleted.xml"), "<old/>").unwrap();
        prepare_linked_launch(
            &app,
            &mut model.clone(),
            std::slice::from_ref(&app),
            false,
            BuildKind::Build,
            std::slice::from_ref(&lib),
            &cancel,
            &event,
        )
        .unwrap();
        assert!(lib.0.join("target/classes/deleted.xml").exists());
        assert!(stale.exists());
        fs::remove_file(resources.join("deleted.xml")).unwrap();
        prepare_linked_launch(
            &app,
            &mut model,
            std::slice::from_ref(&app),
            false,
            BuildKind::Build,
            std::slice::from_ref(&lib),
            &cancel,
            &event,
        )
        .unwrap();
        assert!(!jar.parent().unwrap().join("classes/deleted.xml").exists());
        assert!(uses_linked_artifacts(&model));

        // Files Git tracks there are the user's: the folder isn't emptied for a source that is gone.
        let committed = lib.0.join("target/classes/committed.xml");
        fs::write(&committed, "<committed/>").unwrap();
        for args in [&["init", "-q"][..], &["add", "-f", "target/classes/committed.xml"]] {
            assert!(std::process::Command::new("git").args(args).current_dir(&lib.0).status().unwrap().success());
        }
        let said = std::sync::Mutex::new(String::new());
        let listen = |e: BuildEvent| {
            if let BuildEvent::Output { text, .. } = &e {
                said.lock().unwrap().push_str(text);
            }
        };
        let launch = || {
            let others = std::slice::from_ref(&lib);
            let modules = std::slice::from_ref(&app);
            let mut model = fresh.clone();
            prepare_linked_launch(&app, &mut model, modules, false, BuildKind::Build, others, &cancel, &listen)
                .unwrap();
        };
        fs::write(resources.join("deleted.xml"), "<old/>").unwrap();
        launch();
        fs::remove_file(resources.join("deleted.xml")).unwrap();
        launch();
        assert_eq!(fs::read_to_string(&committed).unwrap(), "<committed/>");
        assert!(said.lock().unwrap().contains("was not cleaned"));
        let result = build_for_launch(&app, &model, &app, false, BuildKind::Build, &cancel, &event).unwrap();
        assert_eq!(result.failure, None);
        let cp = module_classpath(&app, &model, &app, false, false, None, &root.join("cache"), &cancel).unwrap();
        assert!(std::env::split_paths(&cp).any(|p| p == jar), "{cp}");
        let out = std::process::Command::new("java").args(["-cp", &cp, "demo.App"]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "fresh", "{out:?}");
    }
}
