//! The reactors of a workspace and what they offer each other.

use super::{JavaBuild, Reactor, Target, model, workspace_file};
use crate::compile::{BuildEvent, BuildKind, BuildPlan, maven_reactor_dir, reactor_projects_of};
use crate::jbuild::build::{CompiledSets, select, state_path, unsupported};
use crate::jbuild::model::{ProjectModel, ReactorModel};
use crate::jbuild::outputs::{
    MAVEN_TEST_RESOURCES, remove_unused_outputs, resource_stamp, tracked_file, tracked_folders,
};
use crate::jbuild::sources::subdir;
use crate::maven;
use ide_core::{CancellationToken, IdeResult};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

impl JavaBuild<'_> {
    /// The linked Maven projects of other reactors that `projects` still use as installed jars (the
    /// local repository's `<group>/<artifact>/<version>/<artifact>-<version>.jar`).
    pub(super) fn workspace_artifacts(
        &self,
        top: Reactor,
        projects: &[(&ProjectModel, bool)],
    ) -> Vec<&maven::MavenProject> {
        let Some(m) = &self.model.maven else { return Vec::new() };
        let own = top.key();
        // The linked projects of other reactors by the file name their jar has.
        let mut by_jar: HashMap<String, Vec<&maven::MavenProject>> = HashMap::new();
        for p in &m.projects {
            if p.packaging != "pom" && maven_reactor_dir(m, &p.dir).is_some_and(|other| other.dir != own) {
                by_jar.entry(format!("{}-{}.jar", p.artifact_id, p.version)).or_default().push(p);
            }
        }
        let mut out: Vec<&maven::MavenProject> = Vec::new();
        for (project, test) in projects {
            let set = project.set(*test);
            let processors = set.compiler.iter().flat_map(|c| c.processor_path.iter().flatten());
            for entry in set.classpath.iter().chain(&set.runtime_classpath).chain(processors) {
                let Some(candidates) = entry.file_name().and_then(|n| n.to_str()).and_then(|n| by_jar.get(n)) else {
                    continue;
                };
                let found = candidates.iter().find(|p| {
                    entry.parent().is_some_and(|dir| {
                        dir.ends_with(
                            p.group_id
                                .split('.')
                                .chain([p.artifact_id.as_str(), p.version.as_str()])
                                .collect::<PathBuf>(),
                        )
                    })
                });
                if let Some(p) = found
                    && !out.iter().any(|o| std::ptr::eq(*o, *p))
                {
                    out.push(p);
                }
            }
        }
        out
    }

    /// The reactor's model prepared in this outer build, else its on-disk record (cached once per
    /// outer build).
    fn recorded_model(&self, key: &str, nest: &mut Nesting) -> Option<Arc<ReactorModel>> {
        if let Some(model) = nest.models.get(key) {
            return Some(model.clone());
        }
        nest.disk_models
            .entry(key.to_owned())
            .or_insert_with(|| model::load_record(&model::reactor_dir(self.cache, key)).map(|r| Arc::new(r.model)))
            .clone()
    }

    /// Seeds `nest.extra_reactors` for `reactor` with any other workspace reactors whose outputs
    /// appear in its previously recorded model (or whose installed jar appears after a fallback
    /// prepare), so dynamically discovered reactors survive across launches without invalidating
    /// the prepare cache.
    fn seed_extra_reactors(&self, reactor: Reactor, nest: &mut Nesting) {
        let key = reactor.key();
        if !nest.seeded.insert(key.clone()) {
            return;
        }
        let Some(m) = &self.model.maven else { return };
        let Some(recorded) = self.recorded_model(&key, nest) else { return };
        let other_dirs: HashMap<PathBuf, &str> = m
            .projects
            .iter()
            .filter(|p| !p.aggregated && p.dir != key)
            .map(|p| (model::reactor_dir(self.cache, &p.dir), p.dir.as_str()))
            .collect();
        if other_dirs.is_empty() {
            return;
        }
        // The linked projects its last prepare run was offered: their outputs, by reactor.
        let offered =
            std::fs::read_to_string(workspace_file(&model::reactor_dir(self.cache, &key))).unwrap_or_default();
        let mut linked: HashMap<&Path, &str> = HashMap::new();
        for line in offered.lines() {
            let mut columns = line.split('\t').skip(1);
            let reactor = columns.next().and_then(|pom| other_dirs.get(Path::new(pom).parent()?.parent()?));
            if let Some(reactor) = reactor {
                linked.extend(columns.filter(|output| !output.is_empty()).map(|output| (Path::new(output), *reactor)));
            }
        }
        let mut found = HashSet::new();
        for p in &recorded.projects {
            for set in [&p.main, &p.test] {
                let processors = set.compiler.iter().flat_map(|c| c.processor_path.iter().flatten());
                for path in set.classpath.iter().chain(&set.runtime_classpath).chain(processors) {
                    if let Some(reactor) = linked.get(path.as_path()) {
                        found.insert((*reactor).to_owned());
                    }
                }
            }
        }
        if model::reactor_dir(self.cache, &key).join("fallback.txt").is_file() {
            let all_sets: Vec<(&ProjectModel, bool)> =
                recorded.projects.iter().flat_map(|p| [(p, false), (p, true)]).collect();
            for p in self.workspace_artifacts(reactor, &all_sets) {
                if let Some(r) = maven_reactor_dir(m, &p.dir)
                    && r.dir != key
                {
                    found.insert(r.dir.clone());
                }
            }
        }
        if !found.is_empty() {
            nest.extra_reactors.entry(key).or_default().extend(found);
        }
    }

    /// Records any workspace reactors whose installed jar `model` still resolved, returning `true`
    /// when a previously unknown dependency reactor was discovered for `reactor`.
    pub(super) fn discover_workspace_reactors(
        &self,
        reactor: Reactor,
        model: &ReactorModel,
        nest: &mut Nesting,
    ) -> bool {
        let Some(m) = &self.model.maven else { return false };
        if !matches!(reactor, Reactor::Maven(_)) {
            return false;
        }
        let own = reactor.key();
        let already: HashSet<String> =
            self.relevant_maven_reactors(reactor, nest).into_iter().map(|r| r.key()).collect();
        let all_sets: Vec<(&ProjectModel, bool)> =
            model.projects.iter().flat_map(|p| [(p, false), (p, true)]).collect();
        let mut discovered = false;
        for p in self.workspace_artifacts(reactor, &all_sets) {
            if let Some(r) = maven_reactor_dir(m, &p.dir)
                && r.dir != own
                && !already.contains(&r.dir)
                && !nest.building.contains(&r.dir)
                && nest.extra_reactors.entry(own.clone()).or_default().insert(r.dir.clone())
            {
                discovered = true;
            }
        }
        discovered
    }

    /// Direct static Maven reactor dependencies of `cur`, computed once per reactor and cached in
    /// `nest.static_deps`.
    fn direct_static_reactors(
        &self,
        m: &maven::MavenModel,
        cur: &maven::MavenProject,
        nest: &mut Nesting,
    ) -> Vec<String> {
        if let Some(cached) = nest.static_deps.get(&cur.dir) {
            return cached.clone();
        }
        let refs = reactor_coord_refs(self.root, m, cur);
        let mut deps = Vec::new();
        if !refs.is_empty() {
            for cand in m.projects.iter().filter(|p| !p.aggregated && p.dir != cur.dir) {
                let members = reactor_projects_of(m, cand);
                if members.iter().any(|p| refs.iter().any(|r| coord_matches(r, p))) {
                    deps.push(cand.dir.clone());
                }
            }
        }
        nest.static_deps.insert(cur.dir.clone(), deps.clone());
        deps
    }

    /// Other Maven reactors in the workspace that `top` may (transitively) depend on based on
    /// static POM references, previously recorded outputs, and any dynamically discovered reactors.
    pub(super) fn relevant_maven_reactors<'a>(&'a self, top: Reactor<'a>, nest: &mut Nesting) -> Vec<Reactor<'a>> {
        let Some(m) = &self.model.maven else { return Vec::new() };
        let Reactor::Maven(top_project) = top else { return Vec::new() };
        let all_tops: Vec<&maven::MavenProject> = m.projects.iter().filter(|p| !p.aggregated).collect();
        if all_tops.len() <= 1 {
            return Vec::new();
        }
        let by_dir: HashMap<&str, &maven::MavenProject> = all_tops.iter().map(|r| (r.dir.as_str(), *r)).collect();
        let mut visited: HashSet<String> = HashSet::from([top_project.dir.clone()]);
        let mut selected: HashSet<String> = HashSet::new();
        let mut queue: VecDeque<&maven::MavenProject> = VecDeque::from([top_project]);
        while let Some(cur) = queue.pop_front() {
            self.seed_extra_reactors(Reactor::Maven(cur), nest);
            let mut next_dirs = self.direct_static_reactors(m, cur, nest);
            if let Some(extras) = nest.extra_reactors.get(&cur.dir) {
                next_dirs.extend(extras.iter().cloned());
            }
            for dir in next_dirs {
                if let Some(cand) = by_dir.get(dir.as_str())
                    && visited.insert(dir.clone())
                {
                    selected.insert(dir);
                    queue.push_back(cand);
                }
            }
        }
        all_tops.into_iter().filter(|r| selected.contains(&r.dir)).map(Reactor::Maven).collect()
    }

    /// Orders `reactors` dependencies-first (preserving their input order among independent
    /// reactors and within cycles) so upstream reactors prepare before dependents in one pass.
    pub(super) fn order_maven_reactors_deps_first<'a>(
        &'a self,
        reactors: Vec<Reactor<'a>>,
        nest: &mut Nesting,
    ) -> Vec<Reactor<'a>> {
        if reactors.len() <= 1 {
            return reactors;
        }
        let Some(m) = &self.model.maven else { return reactors };
        let index_by_dir: HashMap<String, usize> = reactors.iter().enumerate().map(|(i, r)| (r.key(), i)).collect();
        let mut deps: Vec<Vec<usize>> = Vec::with_capacity(reactors.len());
        for reactor in &reactors {
            let Reactor::Maven(project) = reactor else {
                deps.push(Vec::new());
                continue;
            };
            let mut edges: Vec<usize> = self
                .direct_static_reactors(m, project, nest)
                .into_iter()
                .chain(nest.extra_reactors.get(&project.dir).into_iter().flatten().cloned())
                .filter_map(|dir| index_by_dir.get(&dir).copied())
                .collect();
            edges.sort_unstable();
            edges.dedup();
            deps.push(edges);
        }
        let mut state = vec![0u8; reactors.len()];
        let mut order = Vec::with_capacity(reactors.len());
        fn visit(idx: usize, deps: &[Vec<usize>], state: &mut [u8], order: &mut Vec<usize>) {
            if state[idx] != 0 {
                return;
            }
            state[idx] = 1;
            for &dep in &deps[idx] {
                visit(dep, deps, state, order);
            }
            state[idx] = 2;
            order.push(idx);
        }
        for i in 0..reactors.len() {
            visit(i, &deps, &mut state, &mut order);
        }
        order.into_iter().map(|i| reactors[i]).collect()
    }

    /// The linked Maven projects of other reactors that `top`'s prepare run resolves as Maven
    /// resolves the projects of one reactor: from the dependencies their own reactor's last
    /// prepare run gave them (its profiles and properties applied) and their outputs, in place
    /// of the installed artifacts (#9365). The others stay installed, by project folder with
    /// why: the reactors in `skip` (with the reason), and projects the IDE doesn't build.
    pub(super) fn linked_workspace(
        &self,
        top: Reactor,
        skip: &HashMap<String, String>,
        nest: &mut Nesting,
    ) -> (Vec<Linked>, HashMap<PathBuf, String>) {
        let mut linked = Vec::new();
        let mut kept = HashMap::new();
        let Some(m) = &self.model.maven else { return (linked, kept) };
        let own = self.recorded_model(&top.key(), nest);
        let own_outputs: HashSet<&Path> = own.iter().flat_map(|model| model.outputs()).collect();
        for other in self.relevant_maven_reactors(top, nest) {
            let Reactor::Maven(other_top) = other else { continue };
            let offer = match skip.get(&other.key()) {
                Some(reason) => Err(reason.clone()),
                None => self
                    .reactor_offer(&other.key(), nest)
                    .ok_or_else(|| "the IDE could not prepare its build".to_owned()),
            };
            // A reactor using this one's outputs depends on it: offered back, each would build
            // first. The projects stay installed here, so the cycle is cut the same way each time.
            let offer = offer.and_then(|offer| {
                if offer.folders.iter().any(|e| own_outputs.contains(e.as_path())) {
                    Err("its build depends on this one".to_owned())
                } else {
                    Ok(offer)
                }
            });
            match offer {
                Ok(offer) => {
                    linked.extend(offer.linked.iter().cloned());
                    kept.extend(offer.kept.iter().cloned());
                }
                Err(reason) => {
                    for p in reactor_projects_of(m, other_top) {
                        kept.insert(subdir(self.root, &p.dir), reason.clone());
                    }
                }
            }
        }
        (linked, kept)
    }

    /// What the reactor `key` offers the others, from its [`Self::recorded_model`]; read once per
    /// model in an outer build. `None` without a model.
    fn reactor_offer(&self, key: &str, nest: &mut Nesting) -> Option<Arc<ReactorOffer>> {
        let model = self.recorded_model(key, nest)?;
        if let Some((from, offer)) = nest.offers.get(key)
            && Arc::ptr_eq(from, &model)
        {
            return Some(offer.clone());
        }
        let dir = model::reactor_dir(self.cache, key);
        let mut linked = Vec::new();
        let mut kept = Vec::new();
        for p in model.projects.iter().filter(|p| p.packaging != "pom") {
            let pom = dir.join("poms").join(format!("{}.{}.pom", p.group_id, p.artifact_id));
            let reason = |test| match select(Target::Launch { module: &p.dir, test, include_provided: false }, &model) {
                Err(reason) => Some(format!("the IDE doesn't build it ({reason})")),
                Ok((projects, _)) => unsupported(&projects, self.ignored_maven_compile_goals)
                    .map(|reason| format!("the IDE doesn't build it ({reason})")),
            };
            // Its tests jar stays installed when the IDE builds its main classes only.
            let test = (reason(true).is_none() && !p.skips_tests()).then(|| p.test.output.clone());
            let main_skipped = p.main.compiler.as_ref().and_then(|c| c.skip) == Some(true);
            let reason = reason(false)
                .or_else(|| main_skipped.then(|| "its main compile is skipped".to_owned()))
                .or_else(|| (!pom.is_file()).then(|| "the IDE could not prepare its build".to_owned()));
            if let Some(reason) = reason {
                kept.push((p.dir.clone(), reason));
                continue;
            }
            linked.push(Linked {
                coordinates: format!("{}:{}:{}", p.group_id, p.artifact_id, p.version),
                pom,
                main: p.main.output.clone(),
                test,
                module: p.dir.clone(),
                key: format!("{}:{}", p.group_id, p.artifact_id),
                reactor: key.to_owned(),
            });
        }
        let folders = model
            .projects
            .iter()
            .flat_map(|p| [&p.main, &p.test])
            .flat_map(|set| {
                let processors = set.compiler.iter().flat_map(|c| c.processor_path.iter().flatten());
                set.classpath.iter().chain(&set.runtime_classpath).chain(processors)
            })
            .filter(|e| e.extension().is_none_or(|e| e != "jar"))
            .cloned()
            .collect();
        let offer = Arc::new(ReactorOffer { linked, kept, folders });
        nest.offers.insert(key.to_owned(), (model, offer.clone()));
        Some(offer)
    }

    /// Per-outer-build memoized wrapper around [`Self::prepared`]: skips re-hashing inputs when
    /// `top` was already checked with the exact same offered workspace in this outer build.
    /// Returns `(model, fresh)` where `fresh` is `false` on an in-memory hit.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepared_cached(
        &self,
        top: Reactor,
        dir: &Path,
        kind: BuildKind,
        cancel: &CancellationToken,
        on_event: &(dyn Fn(BuildEvent) + Sync),
        workspace: &[Linked],
        target: Option<Target>,
        nest: &mut Nesting,
    ) -> IdeResult<(Option<Arc<ReactorModel>>, bool)> {
        let key = top.key();
        let offer = workspace_offer(workspace, &nest.model_gen);
        if (kind != BuildKind::Rebuild || nest.rebuilt.contains(&key))
            && let Some((prev_offer, prev_model)) = nest.prepared.get(&key)
            && *prev_offer == offer
        {
            return Ok((prev_model.clone(), false));
        }
        let (model, ran) = match self.prepared(top, dir, kind, cancel, on_event, workspace, target)? {
            Ok((model, ran)) => (Some(Arc::new(model)), ran),
            Err(reason) => {
                nest.prepare_errors.insert(key.clone(), reason);
                (None, true)
            }
        };
        let status_changed = nest.prepared.get(&key).is_some_and(|(_, prev)| prev.is_some() != model.is_some());
        if ran || status_changed {
            *nest.model_gen.entry(key.clone()).or_default() += 1;
            nest.disk_models.remove(&key);
        }
        if kind == BuildKind::Rebuild {
            nest.rebuilt.insert(key.clone());
        }
        nest.prepared.insert(key, (offer, model.clone()));
        Ok((model, true))
    }

    /// The reactor's model, from the record when it is current, else from a prepare run, along
    /// with whether a prepare run actually executed. `Err` with the build tool's first error when
    /// the prepare run failed. Maven stops early when it can tell that `target` will be left to it.
    #[allow(clippy::too_many_arguments)]
    fn prepared(
        &self,
        top: Reactor,
        dir: &Path,
        kind: BuildKind,
        cancel: &CancellationToken,
        on_event: &(dyn Fn(BuildEvent) + Sync),
        workspace: &[Linked],
        target: Option<Target>,
    ) -> IdeResult<Result<(ReactorModel, bool), String>> {
        let out = model::output_root(self.cache, &top.key());
        let model_file = dir.join("model.json");
        // The Maven run without the linked projects, when it has some.
        let mut without_linked = None;
        let (mut step, fingerprint) = match top {
            Reactor::Maven(top) => {
                let m = self.model.maven.as_ref().expect("a Maven reactor");
                let reactor = reactor_projects_of(m, top);
                let mut args = vec![
                    "process-resources".to_owned(),
                    MAVEN_TEST_RESOURCES.to_owned(),
                    // Another build, or this one when it was killed, may have left other copies.
                    "-Dopenidea.build.overwrite=true".to_owned(),
                    format!("-Dopenidea.build.tracked={}", tracked_file(dir).display()),
                ];
                // What the linked projects of other reactors resolve to, read by the extension.
                let mut linked_inputs = Vec::new();
                if !workspace.is_empty() {
                    let file = workspace_file(dir);
                    let text: String = workspace
                        .iter()
                        .map(|l| {
                            let test = l.test.as_ref().map(|t| t.display().to_string()).unwrap_or_default();
                            format!("{}\t{}\t{}\t{test}\n", l.coordinates, l.pom.display(), l.main.display())
                        })
                        .collect();
                    if std::fs::read_to_string(&file).ok().as_deref() != Some(text.as_str()) {
                        std::fs::create_dir_all(dir)?;
                        std::fs::write(&file, text)?;
                    }
                    without_linked = Some(model::maven_step(self.root, top, self.jar, &out, Some(&model_file), &args));
                    args.push(format!("-Dopenidea.build.workspace={}", file.display()));
                    linked_inputs.push(file);
                    linked_inputs.extend(workspace.iter().map(|l| l.pom.clone()));
                }
                let step = model::maven_step(self.root, top, self.jar, &out, Some(&model_file), &args);
                let fingerprint = model::prepare_fingerprint(
                    self.root,
                    &reactor,
                    &step,
                    self.local_repo.clone(),
                    self.jar_version,
                    linked_inputs,
                    cancel,
                )?;
                (step, fingerprint)
            }
            Reactor::Gradle(g) => {
                let init = model::gradle_init_script(dir)?;
                let tasks = ["openideaBuildModel".to_owned()];
                let step = model::gradle_step(self.root, g, &init, &out, Some(&model_file), &tasks);
                let fingerprint = model::gradle_prepare_fingerprint(self.root, g, &step, self.jar_version, cancel)?;
                (step, Some(fingerprint))
            }
        };
        if kind != BuildKind::Rebuild
            && let (Some(current), Some(record)) = (&fingerprint, model::load_record(dir))
            && record.fingerprint == *current
            && model::generated_roots_exist(&record.model)
        {
            if let Ok(text) = std::fs::read_to_string(dir.join("fallback.txt")) {
                on_event(BuildEvent::Output { text, stderr: false });
            }
            return Ok(Ok((record.model, false)));
        }
        on_event(BuildEvent::Progress {
            message: format!("Generating sources and reading the {} build", top.name()),
            fraction: None,
        });
        let _ = std::fs::remove_file(&model_file);
        if let (Reactor::Maven(top), Some(m)) = (top, &self.model.maven) {
            let folders = tracked_folders(self.root, &reactor_projects_of(m, top), cancel)?;
            std::fs::create_dir_all(dir)?;
            std::fs::write(tracked_file(dir), folders.into_iter().collect::<Vec<_>>().join("\n"))?;
        }
        // After the fingerprint: the model of a run that succeeds is the same for every target.
        if let (Reactor::Maven(_), Some(target)) = (top, target) {
            let args = model::maven_target_args(target, self.ignored_maven_compile_goals);
            for step in std::iter::once(&mut step).chain(&mut without_linked) {
                step.args.extend(args.iter().cloned());
            }
        }
        let plan = BuildPlan { system: top.system(), title: String::new(), steps: vec![step] };
        let console = Mutex::new(String::new());
        let on_event = |event: BuildEvent| {
            if let BuildEvent::Output { text, .. } = &event {
                console.lock().unwrap().push_str(text);
            }
            on_event(event);
        };
        let mut result = crate::compile::run_sharing_outputs(self.root, &plan, cancel, &on_event)?;
        // Why the recorded model keeps the linked projects' installed jars, said again on reuse.
        let fallback = dir.join("fallback.txt");
        let _ = std::fs::remove_file(&fallback);
        // A goal that needs a linked project's jar as an archive (`dependency:unpack`) rejects
        // its classes folder: prepared again without the linked projects, they stay installed.
        if !result.success
            && let Some(step) = without_linked
        {
            let text = format!(
                "{} is prepared again with the linked projects' installed jars: the run with their outputs failed\n",
                top.name()
            );
            on_event(BuildEvent::Output { text: text.clone(), stderr: false });
            let plan = BuildPlan { system: top.system(), title: String::new(), steps: vec![step] };
            console.lock().unwrap().clear();
            result = crate::compile::run_sharing_outputs(self.root, &plan, cancel, &on_event)?;
            if result.success {
                std::fs::write(&fallback, text)?;
            }
        }
        if !result.success {
            return Ok(Err(crate::sync::error_headline(console.into_inner().unwrap())));
        }
        let reactor_model = model::read_model(&model_file)?;
        if let Some(fingerprint) = fingerprint {
            model::save_record(dir, &model::PrepareRecord { fingerprint, model: reactor_model.clone() })?;
        }
        if matches!(top, Reactor::Maven(_)) {
            remove_unused_outputs(&out, &reactor_model);
            for project in reactor_model.projects.iter().filter(|p| p.packaging != "pom") {
                if let Some(reason) = &project.separate {
                    let text = format!(
                        "{} is built into the IDE's cache, not into its Maven output folder: {reason}\n",
                        project.artifact_id
                    );
                    on_event(BuildEvent::Output { text, stderr: false });
                }
            }
        }
        // The prepare run processed every project's resources.
        for project in &reactor_model.projects {
            for test in [false, true] {
                let stamp = resource_stamp(project.set(test), project.build_directory.as_deref(), cancel)?;
                self.prune_resources(dir, project, test, cancel)?;
                let state = state_path(dir, project, test, "resources");
                if test && project.skips_tests() {
                    // Maven skipped the test resources: a test launch processes them.
                    let _ = std::fs::remove_file(state);
                } else {
                    model::write_json(&state, &stamp)?;
                }
            }
        }
        Ok(Ok((reactor_model, true)))
    }
}

/// The failures of the builds a launch needed first and of its own, both reported.
/// What one outer build shares with the builds of linked reactors inside it.
#[derive(Default)]
pub(super) struct Nesting {
    /// The reactors whose builds wait for the current one (their keys).
    pub(super) building: Vec<String>,
    /// The linked modules built so far, with whether their tests were.
    pub(super) done: HashSet<(PathBuf, bool)>,
    /// The reactors' models prepared so far, by key.
    pub(super) models: HashMap<String, Arc<ReactorModel>>,
    /// On-disk recorded models loaded on demand during this outer build, by key.
    disk_models: HashMap<String, Option<Arc<ReactorModel>>>,
    /// What each reactor offers the others, by key, with the model it was read from.
    offers: HashMap<String, (Arc<ReactorModel>, Arc<ReactorOffer>)>,
    /// Cached direct static reactor references (`reactor.dir -> other reactor dirs`), computed
    /// lazily once per reactor so POM XML is parsed at most once per outer build.
    static_deps: HashMap<String, Vec<String>>,
    /// Extra reactors discovered dynamically (from previous recorded models or post-prepare
    /// `workspace_artifacts`), by reactor key.
    extra_reactors: HashMap<String, HashSet<String>>,
    /// Reactors whose `extra_reactors` were already seeded from their recorded model.
    seeded: HashSet<String>,
    /// Cached `prepared()` results within this outer build: `reactor.key() -> (offer, model)`.
    pub(super) prepared: HashMap<String, (Vec<WorkspaceOffer>, Option<Arc<ReactorModel>>)>,
    /// The reactors a rebuild prepared from scratch.
    rebuilt: HashSet<String>,
    /// The source sets compiled so far, by reactor key, with the model they were compiled from.
    compiled: HashMap<String, (Arc<ReactorModel>, CompiledSets)>,
    /// A linked project ran from its last build because its build waits for the current one.
    pub(super) cyclic: bool,
    /// The build tool's first error of the last prepare run that failed, by reactor key.
    pub(super) prepare_errors: HashMap<String, String>,
    /// Monotonic generation per reactor, bumped whenever a prepare run executes or flips status.
    pub(super) model_gen: HashMap<String, u64>,
}

impl Nesting {
    /// Whether this outer build compiled the source set already, from scratch for a rebuild.
    pub(super) fn is_compiled(
        &self,
        reactor: &str,
        model: &Arc<ReactorModel>,
        dir: &Path,
        test: bool,
        kind: BuildKind,
    ) -> bool {
        !self.cyclic
            && self.compiled.get(reactor).is_some_and(|(from, sets)| {
                Arc::ptr_eq(from, model)
                    && sets
                        .get(&(dir.to_path_buf(), test))
                        .is_some_and(|rebuilt| *rebuilt || kind != BuildKind::Rebuild)
            })
    }

    pub(super) fn record_compiled(
        &mut self,
        reactor: String,
        model: &Arc<ReactorModel>,
        projects: &[(&ProjectModel, bool)],
        kind: BuildKind,
    ) {
        let (from, sets) = self.compiled.entry(reactor).or_insert_with(|| (model.clone(), HashMap::new()));
        if !Arc::ptr_eq(from, model) {
            *from = model.clone();
            sets.clear();
        }
        sets.extend(projects.iter().map(|(p, test)| ((p.dir.clone(), *test), kind == BuildKind::Rebuild)));
    }
}

/// What the build of one reactor offers the reactors that use its projects.
struct ReactorOffer {
    linked: Vec<Linked>,
    /// The projects that stay installed, with why.
    kept: Vec<(PathBuf, String)>,
    /// The classpath and processor path entries that aren't jars: outputs of this and other builds.
    folders: HashSet<PathBuf>,
}

/// Snapshot of the linked workspace offered to a reactor's prepare run.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct WorkspaceOffer {
    coordinates: String,
    pom: PathBuf,
    main: PathBuf,
    test: Option<PathBuf>,
    reactor_gen: u64,
}

pub(super) fn workspace_offer(workspace: &[Linked], model_gen: &HashMap<String, u64>) -> Vec<WorkspaceOffer> {
    workspace
        .iter()
        .map(|l| WorkspaceOffer {
            coordinates: l.coordinates.clone(),
            pom: l.pom.clone(),
            main: l.main.clone(),
            test: l.test.clone(),
            reactor_gen: model_gen.get(&l.reactor).copied().unwrap_or(0),
        })
        .collect()
}

/// A linked Maven project of another reactor, resolved from the workspace.
#[derive(Clone)]
pub(super) struct Linked {
    /// `groupId:artifactId:version`.
    coordinates: String,
    /// Its dependencies as its own reactor's prepare run resolved its model.
    pom: PathBuf,
    pub(super) main: PathBuf,
    /// `None` when the IDE doesn't build its tests.
    pub(super) test: Option<PathBuf>,
    pub(super) module: PathBuf,
    /// `groupId:artifactId`.
    pub(super) key: String,
    pub(super) reactor: String,
}

impl PartialEq for Linked {
    fn eq(&self, other: &Self) -> bool {
        self.module == other.module
    }
}

/// A coordinate reference from a Maven model or POM file, used to find other workspace reactors
/// a reactor may depend on before preparing them.
struct CoordRef {
    group_id: Option<String>,
    artifact_id: String,
    version: Option<String>,
}

fn coord_matches(r: &CoordRef, p: &maven::MavenProject) -> bool {
    if r.artifact_id != p.artifact_id {
        return false;
    }
    if let Some(g) = &r.group_id
        && !g.contains("${")
        && !p.group_id.is_empty()
        && !p.group_id.contains("${")
        && g != &p.group_id
    {
        return false;
    }
    if let Some(v) = &r.version
        && !v.contains("${")
        && !v.starts_with(['[', '('])
        && !p.version.is_empty()
        && !p.version.contains("${")
        && v != &p.version
    {
        return false;
    }
    true
}

fn collect_dep_refs(deps: &[maven::MavenDependency], out: &mut Vec<CoordRef>) {
    for d in deps {
        if !d.artifact_id.is_empty() {
            out.push(CoordRef {
                group_id: (!d.group_id.is_empty()).then(|| d.group_id.clone()),
                artifact_id: d.artifact_id.clone(),
                version: d.version.clone(),
            });
        }
        collect_dep_refs(&d.children, out);
    }
}

fn collect_xml_refs(el: &crate::xml::Element, is_root: bool, in_dep_mgmt: bool, out: &mut Vec<CoordRef>) {
    if matches!(el.name.as_str(), "exclusion" | "relocation") {
        return;
    }
    let in_dep_mgmt = in_dep_mgmt || el.name == "dependencyManagement";
    // `<dependencyManagement>` only pins versions for downstream consumers; only BOM imports
    // (`<scope>import</scope>`) are resolved when preparing this reactor.
    if in_dep_mgmt && el.name == "dependency" && el.text_of("scope").as_deref() != Some("import") {
        return;
    }
    if !is_root && let Some(artifact_id) = el.text_of("artifactId") {
        out.push(CoordRef { group_id: el.text_of("groupId"), artifact_id, version: el.text_of("version") });
    }
    for child in &el.children {
        collect_xml_refs(child, false, in_dep_mgmt, out);
    }
}

fn reactor_coord_refs(root: &Path, m: &maven::MavenModel, top: &maven::MavenProject) -> Vec<CoordRef> {
    let mut refs = Vec::new();
    for q in reactor_projects_of(m, top) {
        collect_dep_refs(&q.dependencies, &mut refs);
        if let Some(parent) = &q.parent {
            let mut parts = parent.split(':');
            if let (Some(g), Some(a)) = (parts.next(), parts.next())
                && !a.is_empty()
            {
                refs.push(CoordRef {
                    group_id: (!g.is_empty()).then(|| g.to_owned()),
                    artifact_id: a.to_owned(),
                    version: parts.next().filter(|v| !v.is_empty()).map(str::to_owned),
                });
            }
        }
        if let Some(text) = crate::xml::read_text(&subdir(root, &q.pom))
            && let Some(doc) = crate::xml::parse(&text)
        {
            collect_xml_refs(&doc, true, false, &mut refs);
        }
    }
    refs
}
