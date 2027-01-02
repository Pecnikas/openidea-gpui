//! Building the source sets a launch or a project needs, in order.

use super::{Built, IncrementalSet, JavaBuild, LaunchOutputs, Reactor, SetBuild, Target, model, module_reactor};
use crate::compile::{BuildEvent, BuildKind, BuildMessage, BuildSystem};
use crate::jbuild::javac::with_ide_options;
use crate::jbuild::model::{CompilerConfig, ProjectModel, ReactorModel, SourceSet};
use crate::jbuild::options::{explicit_encoding_arg, feature, javac_options, jdk_major, jvm_config, message_text};
use crate::jbuild::outputs::{leads_elsewhere, resource_classes};
use crate::jbuild::reactors::{Linked, Nesting, WorkspaceOffer, workspace_offer};
use crate::jbuild::sources::{java_sources, subdir};
use ide_core::{CancellationToken, IdeError, IdeResult, Severity};
use parking_lot::{Condvar, Mutex};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::time::Duration;

impl JavaBuild<'_> {
    /// Builds what the launch of `module` runs (its main or test classes and the reactor
    /// projects they depend on) and returns the classpath to run it with.
    pub fn build_launch(
        &self,
        module: &Path,
        test: bool,
        kind: BuildKind,
        cancel: &CancellationToken,
        on_event: &(dyn Fn(BuildEvent) + Sync),
    ) -> IdeResult<Built> {
        self.build(Target::Launch { module, test, include_provided: false }, kind, cancel, on_event)
    }

    /// The Maven reactor or Gradle build of the module holding `path`, and the module's folder.
    fn reactor_and_module(&self, path: &Path) -> Option<(Reactor<'_>, PathBuf)> {
        // The deepest project folder holding it, of either build tool.
        let maven = self.model.maven.iter().flat_map(|m| m.projects.iter().map(|p| subdir(self.root, &p.dir)));
        let gradle = self.model.gradle.iter().flat_map(|g| g.projects.iter().map(|p| subdir(self.root, &p.dir)));
        let dir = maven.chain(gradle).filter(|dir| path.starts_with(dir)).max_by_key(|dir| dir.components().count())?;
        Some((module_reactor(self.root, self.model, &dir)?, dir))
    }

    fn reactor_of(&self, module: &Path) -> Option<Reactor<'_>> {
        self.reactor_and_module(module).map(|(top, _)| top)
    }

    /// The classpath a launch of `module` runs with when it doesn't build (Before launch: no
    /// build): the outputs of the last build, `None` when the module was never built here.
    pub fn recorded_launch(&self, module: &Path, test: bool, include_provided: bool) -> Option<Vec<PathBuf>> {
        let top = self.reactor_of(module)?;
        let record = model::load_record(&model::reactor_dir(self.cache, &top.key()))?;
        let project = record.model.projects.iter().find(|p| p.dir == module)?;
        let paths = class_paths(project, test, include_provided);
        paths.first().is_some_and(|p| p.exists()).then_some(paths)
    }

    /// The source set of `module`'s main code (and of its tests) as the last build recorded them,
    /// `None` when it was never built here.
    pub fn recorded_source_sets(&self, module: &Path, test: bool) -> Option<Vec<SourceSet>> {
        let top = self.reactor_of(module)?;
        let record = model::load_record(&model::reactor_dir(self.cache, &top.key()))?;
        let project = record.model.projects.into_iter().find(|p| p.dir == module)?;
        Some(if test { vec![project.main, project.test] } else { vec![project.main] })
    }

    /// Builds `target`. A launch gets the classpath to run with; the others an empty one.
    pub fn build(
        &self,
        target: Target,
        kind: BuildKind,
        cancel: &CancellationToken,
        on_event: &(dyn Fn(BuildEvent) + Sync),
    ) -> IdeResult<Built> {
        // Recursive builds can take reactor locks in either order. Enter a linked workspace
        // once at the outer build so concurrent launches cannot hold opposing reactor locks.
        let workspace = self
            .model
            .maven
            .as_ref()
            .filter(|m| {
                let mut reactors = m.projects.iter().filter(|p| !p.aggregated);
                reactors.next().is_some() && (reactors.next().is_some() || !self.model.gradle.is_empty())
            })
            .map(|_| self.service.lock(self.cache));
        let _outputs = self
            .model
            .maven
            .as_ref()
            .map(|m| {
                let outside = m.projects.iter().map(|p| subdir(self.root, &p.dir));
                let outside = outside.filter(|dir| !dir.starts_with(self.root));
                crate::compile::claim_maven_outputs(self.root, outside, false, cancel, on_event)
            })
            .transpose()?;
        let _workspace = if let Some(workspace) = &workspace {
            Some(loop {
                if cancel.is_cancelled() {
                    return Err(IdeError::cancelled());
                }
                if let Some(guard) = workspace.try_lock_for(Duration::from_millis(10)) {
                    break guard;
                }
            })
        } else {
            None
        };
        self.build_in(target, kind, cancel, on_event, &mut Nesting::default())
    }

    /// [`Self::build`] from inside the builds of the reactors in `nest.building`, which wait for
    /// this one.
    fn build_in(
        &self,
        target: Target,
        kind: BuildKind,
        cancel: &CancellationToken,
        on_event: &(dyn Fn(BuildEvent) + Sync),
        nest: &mut Nesting,
    ) -> IdeResult<Built> {
        let rel = |path: &Path| path.strip_prefix(self.root).unwrap_or(path).to_string_lossy().replace('\\', "/");
        let (tops, title) = match target {
            Target::Project => {
                let maven = self.model.maven.iter().flat_map(|m| m.projects.iter().filter(|p| !p.aggregated));
                let tops: Vec<Reactor> =
                    maven.map(Reactor::Maven).chain(self.model.gradle.iter().map(Reactor::Gradle)).collect();
                let name = self.root.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                // A reactor rebuilt after one that uses it would make that one compile again.
                (self.order_maven_reactors_deps_first(tops, nest), format!("Build '{name}'"))
            }
            Target::Launch { module, .. } | Target::Module(module) | Target::File(module) => {
                let Some((top, dir)) = self.reactor_and_module(module) else {
                    return Ok(Built::Unsupported("the file belongs to no Maven or Gradle module".into()));
                };
                let name = match target {
                    Target::File(file) => file.file_name(),
                    _ => dir.file_name(),
                }
                .map_or_else(|| rel(&dir), |n| n.to_string_lossy().into_owned());
                (vec![top], format!("Build '{name}'"))
            }
        };
        if tops.is_empty() {
            return Ok(Built::Unsupported("no Maven or Gradle build".into()));
        }
        on_event(BuildEvent::Started { system: BuildSystem::Javac, title });
        // Nested Maven and Gradle runs report into the same build.
        let nested = |event: BuildEvent| {
            if !matches!(event, BuildEvent::Started { .. }) {
                on_event(event);
            }
        };
        let mut messages = Vec::new();
        let mut class_path = Vec::new();
        let mut upstream_failure = None;
        let info = |text: String| BuildMessage { severity: Severity::Info, text, path: None, range: None, code: None };
        let mut written_classes = Vec::new();
        for top in tops {
            // Only the other reactors `top` may depend on are prepared first: this one resolves
            // their linked projects from what their prepare runs gave (#9365), without touching
            // unrelated sibling reactors in the workspace.
            // The reactors whose prepare run failed, with why. The ones waiting for this build were
            // prepared before it, and are offered as they were.
            let mut skip: HashMap<String, String> = HashMap::new();
            let dir = model::reactor_dir(self.cache, &top.key());
            let lock = self.service.lock(&dir);
            let mut checked = false;
            let (reactor_model, linked, kept, _guard) = loop {
                if matches!(top, Reactor::Maven(_)) {
                    // A reactor prepared before a linked project it uses was offered is prepared
                    // again, until what this one is offered (and the discovered dependency graph)
                    // stops changing.
                    let mut offered: Option<Vec<WorkspaceOffer>> = None;
                    let mut passes = 0usize;
                    loop {
                        let others =
                            self.order_maven_reactors_deps_first(self.relevant_maven_reactors(top, nest), nest);
                        if others.is_empty() {
                            break;
                        }
                        let mut discovered_in_others = false;
                        for other in &others {
                            // One that failed is tried again: what it was offered changed.
                            if nest.building.contains(&other.key()) {
                                continue;
                            }
                            let (workspace, _) = self.linked_workspace(*other, &skip, nest);
                            let other_dir = model::reactor_dir(self.cache, &other.key());
                            let lock = self.service.lock(&other_dir);
                            let _guard = lock.lock();
                            let (prepared, fresh) = self.prepared_cached(
                                *other,
                                &other_dir,
                                BuildKind::Build,
                                cancel,
                                &nested,
                                &workspace,
                                None,
                                nest,
                            )?;
                            match prepared {
                                Some(prepared) => {
                                    skip.remove(&other.key());
                                    if fresh && self.discover_workspace_reactors(*other, &prepared, nest) {
                                        discovered_in_others = true;
                                    }
                                    nest.models.insert(other.key(), prepared);
                                }
                                None => {
                                    nest.models.remove(&other.key());
                                    skip.insert(other.key(), "the IDE could not prepare its build".to_owned());
                                }
                            }
                        }
                        let (now_linked, _) = self.linked_workspace(top, &skip, nest);
                        let now = workspace_offer(&now_linked, &nest.model_gen);
                        passes += 1;
                        if !discovered_in_others && (offered.as_ref() == Some(&now) || passes >= others.len() + 2) {
                            break;
                        }
                        offered = Some(now);
                    }
                }
                let (linked, kept) = self.linked_workspace(top, &skip, nest);
                let guard = lock.lock();
                let (Some(reactor_model), fresh) =
                    self.prepared_cached(top, &dir, kind, cancel, &nested, &linked, Some(target), nest)?
                else {
                    // The build tool's own build reports why (a build script error, a version the
                    // extension doesn't load in).
                    let error = nest.prepare_errors.get(&top.key()).map(|e| format!(": {e}")).unwrap_or_default();
                    return Ok(Built::Unsupported(format!("{} could not prepare the build{error}", top.name())));
                };
                // If `top` resolved an installed jar of another workspace reactor that was not
                // statically referenced (e.g. transitively through an external library), prepare
                // that reactor and re-prepare `top` with it offered.
                if fresh && self.discover_workspace_reactors(top, &reactor_model, nest) {
                    drop(guard);
                    continue;
                }
                // The folders may have changed since the prepare run found them fit to write.
                if let Ok((projects, _)) = select(target, &reactor_model)
                    && let Some((project, _)) = projects.iter().find(|(project, test)| {
                        let set = project.set(*test);
                        self.is_maven_output(top, set) && leads_elsewhere(&project.dir, &set.output)
                    })
                {
                    if checked {
                        return Ok(Built::Unsupported(format!(
                            "the output folder of {} is read-only or a symbolic link leads out of it",
                            project.artifact_id
                        )));
                    }
                    checked = true;
                    model::forget_record(&dir);
                    nest.prepared.remove(&top.key());
                    continue;
                }
                break (reactor_model, linked, kept, guard);
            };
            nest.models.insert(top.key(), reactor_model.clone());
            let mut force = BTreeSet::new();
            if let Target::File(file) = target {
                force.insert(file.to_path_buf());
            }
            let projects = match select(target, &reactor_model) {
                Ok((projects, launch)) => {
                    class_path = launch;
                    projects
                }
                Err(reason) => return Ok(Built::Unsupported(reason)),
            };
            for project in self.workspace_artifacts(top, &projects) {
                let module = subdir(self.root, &project.dir);
                let name = module.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                let reason = match top {
                    Reactor::Gradle(_) => Some("Gradle resolves it from the local repository".to_owned()),
                    Reactor::Maven(_) => kept.get(&module).cloned(),
                };
                if let Some(reason) = reason {
                    let message = info(format!("{name} runs from its installed jar: {reason}"));
                    on_event(BuildEvent::Output { text: message_text(&message), stderr: false });
                    on_event(BuildEvent::Message { message: message.clone() });
                    messages.push(message);
                }
            }
            // The linked projects the selection resolved to their outputs (on the classpaths or
            // the processor path) are built first.
            let mut wanted: Vec<(&Linked, bool)> = Vec::new();
            for (project, test) in &projects {
                let set = project.set(*test);
                let processors = set.compiler.iter().flat_map(|c| c.processor_path.iter().flatten());
                for entry in set.classpath.iter().chain(&set.runtime_classpath).chain(processors) {
                    for l in &linked {
                        for (output, tests) in [(Some(&l.main), false), (l.test.as_ref(), true)] {
                            if output == Some(entry) && !wanted.contains(&(l, tests)) {
                                wanted.push((l, tests));
                            }
                        }
                    }
                }
            }
            let mut upstream: Vec<(PathBuf, PathBuf)> = Vec::new();
            for (l, tests) in wanted {
                let name = l.module.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                // Build Project builds every reactor anyway: a rebuild cleans each one once.
                let kind = if matches!(target, Target::Project) { BuildKind::Build } else { kind };
                // Built once per operation: a chain of linked projects would build its tail again
                // from every project above it. Its failure was reported where it was built.
                if nest.building.contains(&l.reactor) {
                    // Its build waits for this one: the projects depend on each other. What is built
                    // now may have to be built again once that one is.
                    nest.cyclic = true;
                    let message = info(format!("{name} runs from its last build: its build depends on this one"));
                    on_event(BuildEvent::Output { text: message_text(&message), stderr: false });
                    on_event(BuildEvent::Message { message: message.clone() });
                    messages.push(message);
                } else if nest.done.insert((l.module.clone(), tests)) {
                    nest.building.push(top.key());
                    let built = self.build_in(
                        Target::Launch { module: &l.module, test: tests, include_provided: false },
                        kind,
                        cancel,
                        &nested,
                        nest,
                    );
                    nest.building.pop();
                    match built? {
                        Built::Done(outputs) => {
                            messages.extend(outputs.messages);
                            written_classes.extend(outputs.written_classes);
                            upstream_failure = joined_failure(upstream_failure, outputs.failure);
                        }
                        Built::Unsupported(reason) => {
                            let failure = format!("{name} could not be built: {reason}");
                            upstream_failure = joined_failure(upstream_failure, Some(failure));
                        }
                    }
                }
                let other_dir = model::reactor_dir(self.cache, &l.reactor);
                upstream.push((l.main.clone(), state_path_of(&other_dir, &l.key, false, "compile")));
                if let Some(test_output) = l.test.as_ref().filter(|_| tests) {
                    upstream.push((test_output.clone(), state_path_of(&other_dir, &l.key, true, "compile")));
                }
            }
            if let Some(reason) = unsupported(&projects, self.ignored_maven_compile_goals) {
                return Ok(Built::Unsupported(reason));
            }
            // The linked projects of one reactor share the projects they depend on.
            let mut projects = projects;
            projects.retain(|(project, test)| !nest.is_compiled(&top.key(), &reactor_model, &project.dir, *test, kind));
            if kind == BuildKind::Rebuild {
                for (project, test) in &projects {
                    self.clean(top, &dir, project, *test)?;
                }
            }
            // `maven.test.skip` leaves the tests out of ordinary builds, as in Maven, but not out
            // of running one or recompiling it.
            if !matches!(target, Target::Launch { test: true, .. } | Target::File(_)) {
                projects.retain(|(project, test)| !(*test && project.skips_tests()));
            }
            if let Some(mut failure) = self.resources(top, &dir, &projects, cancel, &nested)? {
                failure.class_paths = class_path;
                failure.failure = joined_failure(upstream_failure, failure.failure);
                return Ok(Built::Done(failure));
            }
            let outputs: HashMap<PathBuf, PathBuf> = reactor_model
                .projects
                .iter()
                .flat_map(|p| {
                    [false, true].map(|test| (p.set(test).output.clone(), state_path(&dir, p, test, "compile")))
                })
                .chain(upstream)
                .collect();
            // This reactor's own errors: those of the builds above are in `upstream_failure`.
            let own_messages = messages.len();
            if self.compile_projects(
                top,
                &dir,
                &projects,
                &outputs,
                &force,
                cancel,
                on_event,
                &mut messages,
                &mut written_classes,
            )? {
                let errors: Vec<String> = messages[own_messages..]
                    .iter()
                    .filter(|m| m.severity == Severity::Error)
                    .take(5)
                    .map(|m| message_text(m).trim_end().to_owned())
                    .collect();
                let failure = format!("Build failed:\n{}", errors.join("\n"));
                return Ok(Built::Done(LaunchOutputs {
                    class_paths: class_path,
                    failure: joined_failure(upstream_failure, Some(failure)),
                    messages,
                    written_classes,
                }));
            }
            if upstream_failure.is_none() {
                nest.record_compiled(top.key(), &reactor_model, &projects, kind);
            }
        }
        Ok(Built::Done(LaunchOutputs { class_paths: class_path, failure: upstream_failure, messages, written_classes }))
    }

    /// Compiles `projects` in dependency order, running independent source sets concurrently.
    #[allow(clippy::too_many_arguments)]
    fn compile_projects(
        &self,
        top: Reactor<'_>,
        dir: &Path,
        projects: &[(&ProjectModel, bool)],
        outputs: &HashMap<PathBuf, PathBuf>,
        force: &BTreeSet<PathBuf>,
        cancel: &CancellationToken,
        on_event: &(dyn Fn(BuildEvent) + Sync),
        messages: &mut Vec<BuildMessage>,
        written_classes: &mut Vec<PathBuf>,
    ) -> IdeResult<bool> {
        self.compile_projects_with_workers(
            top,
            dir,
            projects,
            outputs,
            force,
            compile_workers(projects.len()),
            cancel,
            on_event,
            messages,
            written_classes,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn compile_projects_with_workers(
        &self,
        top: Reactor<'_>,
        dir: &Path,
        projects: &[(&ProjectModel, bool)],
        outputs: &HashMap<PathBuf, PathBuf>,
        force: &BTreeSet<PathBuf>,
        workers: usize,
        cancel: &CancellationToken,
        on_event: &(dyn Fn(BuildEvent) + Sync),
        messages: &mut Vec<BuildMessage>,
        written_classes: &mut Vec<PathBuf>,
    ) -> IdeResult<bool> {
        let total = projects.len();
        let workers = workers.min(total);
        if workers <= 1 {
            for (i, (project, tests)) in projects.iter().enumerate() {
                let set = SetBuild { top, dir, project, test: *tests, outputs, force };
                let fraction = i as f32 / total.max(1) as f32;
                if self.compile_or_error(&set, fraction, cancel, on_event, messages, written_classes)? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }

        let (remaining_deps, dependents) = compile_dependencies(projects);
        let ready: VecDeque<usize> =
            remaining_deps.iter().enumerate().filter(|(_, d)| **d == 0).map(|(i, _)| i).collect();
        struct ScheduleState {
            ready: VecDeque<usize>,
            remaining_deps: Vec<usize>,
            in_flight: usize,
            completed: usize,
            failed: bool,
            error: Option<IdeError>,
            results: Vec<Option<(Vec<BuildMessage>, Vec<PathBuf>)>>,
        }
        let state = Mutex::new(ScheduleState {
            ready,
            remaining_deps,
            in_flight: 0,
            completed: 0,
            failed: false,
            error: None,
            results: (0..total).map(|_| None).collect(),
        });
        let cv = Condvar::new();

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    loop {
                        let (idx, fraction) = {
                            let mut s = state.lock();
                            while s.ready.is_empty()
                                && !s.failed
                                && s.error.is_none()
                                && !cancel.is_cancelled()
                                && s.in_flight > 0
                            {
                                cv.wait(&mut s);
                            }
                            if s.failed || s.error.is_some() || cancel.is_cancelled() {
                                break;
                            }
                            let Some(idx) = s.ready.pop_front() else {
                                break;
                            };
                            s.in_flight += 1;
                            (idx, s.completed as f32 / total.max(1) as f32)
                        };
                        let (project, tests) = projects[idx];
                        let set = SetBuild { top, dir, project, test: tests, outputs, force };
                        let mut local_messages = Vec::new();
                        let mut local_written = Vec::new();
                        let outcome = self.compile_or_error(
                            &set,
                            fraction,
                            cancel,
                            on_event,
                            &mut local_messages,
                            &mut local_written,
                        );
                        let mut s = state.lock();
                        s.in_flight -= 1;
                        match outcome {
                            Ok(failed) => {
                                s.results[idx] = Some((local_messages, local_written));
                                s.completed += 1;
                                if failed {
                                    s.failed = true;
                                } else {
                                    for &next in &dependents[idx] {
                                        s.remaining_deps[next] -= 1;
                                        if s.remaining_deps[next] == 0 {
                                            s.ready.push_back(next);
                                        }
                                    }
                                }
                            }
                            Err(err) => {
                                if s.error.is_none() {
                                    s.error = Some(err);
                                }
                            }
                        }
                        cv.notify_all();
                    }
                });
            }
        });

        let mut s = state.into_inner();
        if let Some(err) = s.error.take() {
            return Err(err);
        }
        if cancel.is_cancelled() && s.completed < total {
            return Err(IdeError::cancelled());
        }
        for result in s.results.into_iter().flatten() {
            messages.extend(result.0);
            written_classes.extend(result.1);
        }
        Ok(s.failed)
    }

    /// [`Self::compile_set`] with its progress. A panic becomes an error: the other workers wait as
    /// long as a set is being compiled, and after an error Maven or Gradle builds instead.
    fn compile_or_error(
        &self,
        set: &SetBuild,
        fraction: f32,
        cancel: &CancellationToken,
        on_event: &(dyn Fn(BuildEvent) + Sync),
        messages: &mut Vec<BuildMessage>,
        written_classes: &mut Vec<PathBuf>,
    ) -> IdeResult<bool> {
        let name = &set.project.artifact_id;
        catch_unwind(AssertUnwindSafe(|| {
            on_event(BuildEvent::Progress { message: format!("Compiling {name}"), fraction: Some(fraction) });
            self.compile_set(set, cancel, on_event, messages, written_classes)
        }))
        .unwrap_or_else(|panic| {
            let text = panic.downcast_ref::<String>().map(String::as_str);
            let text = text.or_else(|| panic.downcast_ref::<&str>().copied()).unwrap_or("no message");
            Err(IdeError::internal(format!("compiling {name} panicked: {text}")))
        })
    }

    /// Compiles what changed in one source set (see [`incremental`]). Returns whether it failed.
    fn compile_set(
        &self,
        build: &SetBuild,
        cancel: &CancellationToken,
        on_event: &(dyn Fn(BuildEvent) + Sync),
        messages: &mut Vec<BuildMessage>,
        written_classes: &mut Vec<PathBuf>,
    ) -> IdeResult<bool> {
        let SetBuild { top, dir, project, test, outputs, force } = *build;
        let set = project.set(test);
        if set.compiler.as_ref().is_none_or(|c| !test && c.skip == Some(true)) {
            return Ok(false);
        }
        let sources = java_sources(set, cancel)?;
        let config = set.compiler.clone().unwrap_or_default();
        let release = config.release.as_deref().or(config.source.as_deref()).and_then(feature);
        let java_home = self.java_home(top, &config, release)?;
        let generated_dir = generated_dir(dir, project, test);
        let classpath: Vec<PathBuf> = if test {
            std::iter::once(project.main.output.clone()).chain(set.classpath.iter().cloned()).collect()
        } else {
            set.classpath.clone()
        };
        let fallback_encoding = self.fallback_encoding(project, set);
        let options =
            javac_options(set, &classpath, &generated_dir, jdk_major(&java_home), fallback_encoding.as_deref());
        let encoding = explicit_encoding_arg(&options).map(str::to_owned);
        let upstream_states: Vec<(PathBuf, PathBuf)> = classpath
            .iter()
            .filter(|e| **e != set.output)
            .filter_map(|e| outputs.get(e).map(|state| (e.clone(), state.clone())))
            .collect();
        let libraries: Vec<PathBuf> =
            classpath.iter().filter(|e| **e != set.output && !outputs.contains_key(*e)).cloned().collect();
        let incremental_set = IncrementalSet {
            module_name: project.artifact_id.clone(),
            set_name: if test { "tests" } else { "main" },
            cwd: project.dir.clone(),
            sources,
            output: set.output.clone(),
            maven_build_dir: self
                .is_maven_output(top, set)
                .then(|| project.build_directory.clone().or_else(|| set.output.parent().map(Path::to_path_buf)))
                .flatten(),
            only_inside: matches!(top, Reactor::Maven(_)),
            resource_classes: resource_classes(dir, project, test),
            options,
            libraries,
            upstream_states,
            processor_states: processor_states(&config, &classpath, outputs),
            processor_path: config.processor_path.unwrap_or_default(),
            jvm_args: with_ide_options(
                jvm_config(top, &subdir(self.root, top.rel_dir())),
                self.javac_vm_options,
                self.javac_heap_mb,
            ),
            java_home,
            encoding: encoding.as_deref(),
            state_file: state_path(dir, project, test, "compile"),
            generated_dir,
            force,
            jar: self.jar,
            clean: false,
        };
        let outcome = self.service.compile_incremental(&incremental_set, cancel, on_event, messages)?;
        if outcome.compiled_files > 0 {
            self.release_overwritten_resources(dir, project, test)?;
        }
        written_classes.extend(outcome.written_classes);
        Ok(outcome.failed)
    }

    /// The JDK compiling a source set: the compiler plugin's forked `executable`, else Maven's
    /// `JAVA_HOME`, else one for the release.
    fn java_home(&self, top: Reactor, config: &CompilerConfig, release: Option<u32>) -> IdeResult<PathBuf> {
        if config.fork == Some(true)
            && let Some(home) = config.executable.as_deref().map(Path::new).and_then(|e| e.parent()?.parent())
            && home.join("bin").is_dir()
        {
            return Ok(home.to_path_buf());
        }
        if let Some(home) = top.env().get("JAVA_HOME").map(PathBuf::from).filter(|h| h.join("bin").is_dir()) {
            return Ok(home);
        }
        (self.jdk)(release).ok_or_else(|| {
            IdeError::unavailable(match release {
                Some(release) => format!("No JDK {release} or newer is installed to compile the module"),
                None => "No JDK is installed to compile the module".to_owned(),
            })
        })
    }

    fn fallback_encoding(&self, project: &ProjectModel, set: &SourceSet) -> Option<String> {
        let resolve = self.fallback_encoding?;
        let target = set.source_roots.first().unwrap_or(&project.dir);
        resolve(target).map(|e| e.trim().to_owned()).filter(|e| !e.is_empty())
    }
}

/// Project folder and whether it is its tests → whether a rebuild compiled it.
pub(super) type CompiledSets = HashMap<(PathBuf, bool), bool>;

/// Why the IDE doesn't compile `projects`, if it doesn't.
pub(super) fn unsupported(
    projects: &[(&ProjectModel, bool)],
    ignored_maven_compile_goals: &[String],
) -> Option<String> {
    projects.iter().find_map(|(project, test)| {
        project.unsupported(*test, ignored_maven_compile_goals).or_else(|| {
            // A launch of a Java module runs it from the module path, which the language server reports.
            project
                .main
                .source_roots
                .iter()
                .any(|r| r.join("module-info.java").is_file())
                .then(|| format!("{} is a Java module", project.artifact_id))
        })
    })
}

/// The compile and resources states of the reactor outputs javac loads annotation processors
/// from, none when processing is off: the processor path, else the classpath entries that hold
/// a processor, or all of them when processors are named.
pub(super) fn processor_states(
    config: &CompilerConfig,
    classpath: &[PathBuf],
    outputs: &HashMap<PathBuf, PathBuf>,
) -> Vec<PathBuf> {
    let search: Vec<&PathBuf> = match &config.processor_path {
        _ if config.proc.as_deref() == Some("none") => Vec::new(),
        Some(path) if !path.is_empty() => path.iter().collect(),
        _ => {
            let named = config.annotation_processors.as_ref().is_some_and(|p| !p.is_empty());
            classpath
                .iter()
                .filter(|e| named || e.join("META-INF/services/javax.annotation.processing.Processor").is_file())
                .collect()
        }
    };
    search
        .into_iter()
        .filter_map(|e| outputs.get(e))
        .flat_map(|compile| {
            let name = compile.file_name().map(|n| n.to_string_lossy().replace("-compile.json", "-resources.json"));
            [Some(compile.clone()), name.map(|n| compile.with_file_name(n))]
        })
        .flatten()
        .collect()
}

fn joined_failure(upstream: Option<String>, own: Option<String>) -> Option<String> {
    match (upstream, own) {
        (Some(upstream), Some(own)) => Some(format!("{upstream}\n{own}")),
        (upstream, own) => upstream.or(own),
    }
}

/// Source sets of a reactor model, each a project and whether it is its tests.
type Sets<'m> = Vec<(&'m ProjectModel, bool)>;

/// The source sets `target` compiles in `model`, dependencies first, and for a launch the
/// classpath it runs with; why the service can't build it otherwise.
pub(super) fn select<'m>(target: Target, model: &'m ReactorModel) -> Result<(Sets<'m>, Vec<PathBuf>), String> {
    let project_at = |path: &Path| {
        model.projects.iter().filter(|p| path.starts_with(&p.dir)).max_by_key(|p| p.dir.components().count())
    };
    let merge = |all: &mut Sets<'m>, sets: Sets<'m>| {
        for set in sets {
            if !all.iter().any(|(p, t)| p.dir == set.0.dir && *t == set.1) {
                all.push(set);
            }
        }
    };
    match target {
        Target::Launch { module, test, include_provided } => {
            let Some(project) = model.projects.iter().find(|p| p.dir == module) else {
                return Err(format!("the build has no Java project at {}", module.display()));
            };
            Ok((launch_projects(model, project, test), class_paths(project, test, include_provided)))
        }
        Target::Module(path) => {
            let Some(project) = project_at(path) else {
                return Err(format!("no Java project holds {}", path.display()));
            };
            let mut all = Vec::new();
            for member in model.projects.iter().filter(|p| p.dir.starts_with(&project.dir)) {
                merge(&mut all, launch_projects(model, member, true));
            }
            Ok((all, Vec::new()))
        }
        Target::File(file) => {
            let Some(project) = project_at(file) else {
                return Err(format!("no Java project holds {}", file.display()));
            };
            let test = project.test.source_roots.iter().any(|r| file.starts_with(r));
            Ok((launch_projects(model, project, test), Vec::new()))
        }
        Target::Project => {
            let mut all = Vec::new();
            for project in &model.projects {
                merge(&mut all, launch_projects(model, project, true));
            }
            Ok((all, Vec::new()))
        }
    }
}

/// The source sets a launch of `target` needs, dependencies first: its main classes (and
/// its test classes for a test launch) and the reactor projects on their classpath or their
/// annotation processor path.
pub(super) fn launch_projects<'a>(
    model: &'a ReactorModel,
    target: &'a ProjectModel,
    test: bool,
) -> Vec<(&'a ProjectModel, bool)> {
    let by_output: HashMap<&Path, &ProjectModel> =
        model.projects.iter().map(|p| (p.main.output.as_path(), p)).collect();
    let by_test_output: HashMap<&Path, &ProjectModel> =
        model.projects.iter().map(|p| (p.test.output.as_path(), p)).collect();
    fn visit<'a>(
        project: &'a ProjectModel,
        test: bool,
        by_output: &HashMap<&Path, &'a ProjectModel>,
        by_test_output: &HashMap<&Path, &'a ProjectModel>,
        seen: &mut HashSet<(PathBuf, bool)>,
        out: &mut Vec<(&'a ProjectModel, bool)>,
    ) {
        if !seen.insert((project.dir.clone(), test)) {
            return;
        }
        if test {
            visit(project, false, by_output, by_test_output, seen, out);
        }
        for entry in project.set(test).classpath.iter().chain(&project.set(test).runtime_classpath) {
            if let Some(upstream) = by_output.get(entry.as_path()).filter(|p| p.dir != project.dir) {
                visit(upstream, false, by_output, by_test_output, seen, out);
            } else if let Some(upstream) = by_test_output.get(entry.as_path()).filter(|p| p.dir != project.dir) {
                visit(upstream, true, by_output, by_test_output, seen, out);
            }
        }
        // javac loads the processors from `-processorpath`, whose reactor modules the classpath
        // need not name at all: their classes have to exist before this project compiles, or javac
        // reads the processor's `META-INF/services` from an output folder no compile has filled yet.
        for entry in project.set(test).compiler.iter().flat_map(|c| c.processor_path.iter().flatten()) {
            if let Some(upstream) = by_output.get(entry.as_path()).filter(|p| p.dir != project.dir) {
                visit(upstream, false, by_output, by_test_output, seen, out);
            }
        }
        out.push((project, test));
    }
    let mut out = Vec::new();
    visit(target, test, &by_output, &by_test_output, &mut HashSet::new(), &mut out);
    out
}

/// Worker count for parallel source-set compilation: 75% of logical cores, capped at 8.
fn compile_workers(projects_len: usize) -> usize {
    if projects_len <= 1 {
        return 1;
    }
    let cores = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    ((cores * 3) / 4).clamp(1, 8).min(projects_len)
}

/// Intra-reactor DAG among `projects` (already topologically ordered by [`select`]):
/// returns `(remaining_deps, dependents)` indexed by position in `projects`.
pub(super) fn compile_dependencies(projects: &[(&ProjectModel, bool)]) -> (Vec<usize>, Vec<Vec<usize>>) {
    let mut by_output: HashMap<&Path, usize> = HashMap::with_capacity(projects.len());
    let mut by_dir_main: HashMap<&Path, usize> = HashMap::new();
    let mut remaining_deps = vec![0usize; projects.len()];
    let mut dependents = vec![Vec::new(); projects.len()];
    for (idx, (project, test)) in projects.iter().enumerate() {
        let mut deps = BTreeSet::new();
        if *test && let Some(&main_idx) = by_dir_main.get(project.dir.as_path()) {
            deps.insert(main_idx);
        }
        let set = project.set(*test);
        if let Some(&prev_idx) = by_output.get(set.output.as_path()) {
            deps.insert(prev_idx);
        }
        let processors = set.compiler.iter().flat_map(|c| c.processor_path.iter().flatten());
        for entry in set.classpath.iter().chain(&set.runtime_classpath).chain(processors) {
            if let Some(&dep_idx) = by_output.get(entry.as_path()) {
                deps.insert(dep_idx);
            }
        }
        remaining_deps[idx] = deps.len();
        for dep in deps {
            dependents[dep].push(idx);
        }
        by_output.insert(set.output.as_path(), idx);
        if !*test {
            by_dir_main.insert(project.dir.as_path(), idx);
        }
    }
    (remaining_deps, dependents)
}

/// The launch classpath: the target's class folders, then its runtime classpath.
pub(super) fn class_paths(target: &ProjectModel, test: bool, include_provided: bool) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |p: &PathBuf| {
        if !out.contains(p) {
            out.push(p.clone());
        }
    };
    if target.packaging != "pom" {
        if test {
            push(&target.test.output);
        }
        push(&target.main.output);
    }
    if include_provided && !test && target.gradle_path.is_none() {
        // Maven records the entire graph in dependency order on the test classpath.
        // Keep the main compile and runtime entries, including provided, in that order.
        let main: HashSet<_> = target.main.classpath.iter().chain(&target.main.runtime_classpath).collect();
        for entry in &target.test.runtime_classpath {
            if main.contains(entry) {
                push(entry);
            }
        }
    } else {
        for entry in &target.set(test).runtime_classpath {
            push(entry);
        }
    }
    out
}

pub(super) fn state_path(dir: &Path, project: &ProjectModel, test: bool, what: &str) -> PathBuf {
    state_path_of(dir, &project.key(), test, what)
}

pub(super) fn state_path_of(dir: &Path, key: &str, test: bool, what: &str) -> PathBuf {
    dir.join("state").join(key.replace(':', ".")).join(format!("{}-{what}.json", if test { "test" } else { "main" }))
}

pub(super) fn generated_dir(dir: &Path, project: &ProjectModel, test: bool) -> PathBuf {
    dir.join("generated").join(project.key().replace(':', ".")).join(if test {
        "test-annotations"
    } else {
        "annotations"
    })
}
