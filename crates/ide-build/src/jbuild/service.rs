//! Compiling the saved files of a running project at once.

use super::{
    FileStamp, IncrementalOutcome, IncrementalSet, JavaBuildService, classfile, file_stamp, incremental, javac, model,
    now_generation, old_jdk,
};
use crate::compile::{BuildEvent, BuildMessage};
use crate::jbuild::incremental::{ClassRecord, SetStamp, SetState, Written};
use crate::jbuild::javac::{Reply, ServerKey};
use crate::jbuild::options::{
    compile_source, diagnostic, merges_previous_output, message_text, name_users, resolve_generated,
};
use crate::jbuild::outputs::{remove_classes, remove_foreign_classes};
use crate::jbuild::sources::content_stamps;
use ide_core::error::ErrorKind;
use ide_core::{CancellationToken, IdeError, IdeResult, Severity};
use parking_lot::Mutex;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A source set that takes longer is logged with what it spent the time on.
const SLOW_SET: Duration = Duration::from_secs(3);

/// One attempt at compiling a source set; a tracked output whose origin changes restarts from scratch.
enum CompileAttempt {
    Done(IncrementalOutcome),
    Conflict,
}

impl JavaBuildService {
    pub fn new(installed_jdks: fn() -> Vec<PathBuf>) -> Self {
        Self { installed_jdks: Some(installed_jdks), ..Self::default() }
    }

    pub(crate) fn lock(&self, dir: &Path) -> Arc<Mutex<()>> {
        self.locks.lock().entry(dir.to_path_buf()).or_default().clone()
    }

    /// Compiles what changed in one source set (see [`incremental`]).
    pub fn compile_incremental(
        &self,
        set: &IncrementalSet<'_>,
        cancel: &CancellationToken,
        on_event: &(dyn Fn(BuildEvent) + Sync),
        messages: &mut Vec<BuildMessage>,
    ) -> IdeResult<IncrementalOutcome> {
        let reported = messages.len();
        match self.compile_incremental_attempt(set, cancel, on_event, messages, false)? {
            CompileAttempt::Done(outcome) => Ok(outcome),
            CompileAttempt::Conflict => {
                // The sources of the abandoned attempt are compiled, and reported, again.
                messages.truncate(reported);
                match self.compile_incremental_attempt(set, cancel, on_event, messages, true)? {
                    CompileAttempt::Done(outcome) => Ok(outcome),
                    // A from-scratch attempt compiles every source in one batch; it reports no conflict.
                    CompileAttempt::Conflict => unreachable!("from-scratch compile conflicted"),
                }
            }
        }
    }

    fn compile_incremental_attempt(
        &self,
        set: &IncrementalSet<'_>,
        cancel: &CancellationToken,
        on_event: &(dyn Fn(BuildEvent) + Sync),
        messages: &mut Vec<BuildMessage>,
        force_from_scratch: bool,
    ) -> IdeResult<CompileAttempt> {
        let started = Instant::now();
        let (mut javac_time, mut rounds) = (Duration::ZERO, 0);
        if set.clean {
            remove_classes(&set.output, &set.resource_classes);
            let _ = std::fs::remove_dir_all(&set.generated_dir);
            let _ = std::fs::remove_file(&set.state_file);
        }
        let borrowed = old_jdk::compiler_for(&set.java_home, &set.options, || {
            self.installed_jdks.map(|installed| installed()).unwrap_or_default()
        })?;
        let (java_home, options) =
            borrowed.as_ref().map_or((&set.java_home, &set.options), |c| (&c.java_home, &c.options));
        let source_stamps: BTreeMap<PathBuf, FileStamp> =
            set.sources.iter().filter_map(|s| Some((s.clone(), file_stamp(s)?))).collect();
        let previous = incremental::load_state(&set.state_file);
        let reactor: Vec<PathBuf> = set.upstream_states.iter().map(|(o, _)| o.clone()).collect();
        let split = incremental::split_class_path(options);
        let traceable = split.is_some();
        let (stamp_options, class_path) = split.unwrap_or_else(|| (options.clone(), String::new()));
        let old_stamp = previous.as_ref().map(|p| &p.stamp);
        // As they are on disk: the stamps of `content_stamps` can be older ones of the same bytes.
        let libraries_on_disk: Vec<_> = set.libraries.iter().map(|library| file_stamp(library)).collect();
        let (libraries, library_contents) =
            content_stamps(&set.libraries, old_stamp.map(|s| (s.libraries.as_slice(), &s.library_contents)));
        let (processor_path, processor_contents) = content_stamps(
            set.processor_path.iter().chain(&set.processor_states),
            old_stamp.map(|s| (s.processor_path.as_slice(), &s.processor_contents)),
        );
        let stamp = SetStamp {
            format: incremental::STATE_FORMAT,
            options: stamp_options,
            jvm_args: javac::semantic_jvm_args(&set.jvm_args),
            class_path,
            libraries,
            library_contents,
            reactor,
            processor_path,
            processor_contents,
            java_home: java_home.clone(),
        };

        // What the upstream outputs it compiles against changed since it last compiled.
        let mut upstream = BTreeMap::new();
        let mut upstream_changed = BTreeSet::new();
        let mut upstream_names = BTreeSet::new();
        let mut upstream_all = false;
        for (entry, up_state_file) in &set.upstream_states {
            let state = incremental::ApiLog::load(up_state_file);
            let generation = state.as_ref().map_or(0, |s| s.generation);
            upstream.insert(entry.clone(), generation);
            let recorded = previous.as_ref().and_then(|p| p.upstream.get(entry)).copied();
            if recorded == Some(generation) {
                continue;
            }
            match (recorded, state.and_then(|s| s.changes_since(recorded?))) {
                (Some(_), Some(changed)) => {
                    upstream_changed.extend(changed.classes);
                    upstream_names.extend(changed.names);
                }
                _ => upstream_all = true,
            }
        }

        let had_state = previous.is_some();
        let mut previous = previous.unwrap_or_default();
        let force_canonical: HashSet<PathBuf> = set.force.iter().filter_map(|p| dunce::canonicalize(p).ok()).collect();
        let mut changed: BTreeSet<PathBuf> = source_stamps
            .iter()
            .filter(|(path, stamp)| {
                previous.sources.get(*path) != Some(*stamp)
                    || previous.dirty.contains(*path)
                    || set.force.contains(*path)
                    || (!force_canonical.is_empty()
                        && dunce::canonicalize(path).ok().is_some_and(|c| force_canonical.contains(&c)))
            })
            .map(|(path, _)| path.clone())
            .collect();
        let removed: BTreeSet<PathBuf> =
            previous.sources.keys().filter(|p| !source_stamps.contains_key(*p)).cloned().collect();
        let mut server: Option<Arc<javac::JavacServer>> = None;
        let start_server = || {
            let key = ServerKey { java_home: java_home.clone(), jvm_args: set.jvm_args.clone() };
            self.servers.server(set.jar, &key)
        };
        let stamp_changed = previous.stamp != stamp;
        let mut from_scratch = force_from_scratch
            || !had_state
            || upstream_all
            || !set.output.is_dir()
            || (!previous.success && previous.dirty.is_empty());
        if stamp_changed && !from_scratch {
            // Another library, or another version of one: javac's result is the same when every
            // package it asked the class path for still holds the same classes.
            let recorded = previous.lookups.as_ref().filter(|_| stamp.same_but_libraries(&previous.stamp));
            let unchanged = match recorded {
                Some(recorded) => {
                    let running = start_server()?;
                    let packages: Vec<String> = recorded.keys().cloned().collect();
                    let now = running.inspect(options, &packages, &set.libraries, cancel);
                    server = Some(running);
                    match now {
                        Ok(now) => now == *recorded,
                        Err(e) if e.kind == ErrorKind::Cancelled => return Err(e),
                        Err(_) => false,
                    }
                }
                None => false,
            };
            from_scratch = !unchanged;
        }
        let mut restamped = false;
        if had_state && !from_scratch {
            if let Some(build_dir) = &set.maven_build_dir {
                let known = previous.classes.values().map(|r| &r.file).chain(&previous.unowned);
                let known = known.chain(previous.tracked_outputs.keys());
                remove_foreign_classes(set, build_dir, &previous, known.chain(&set.resource_classes));
            }
            from_scratch =
                previous.unowned_written.iter_mut().any(|(path, written)| !written.is_current(path, &mut restamped));
            let generated_origins = &previous.generated_origins;
            for (path, output) in previous.tracked_outputs.iter_mut() {
                if output.written.is_current(path, &mut restamped) {
                    continue;
                }
                match &output.source {
                    source if source_stamps.contains_key(source) => {
                        changed.insert(source.clone());
                    }
                    source if removed.contains(source) => {}
                    source => match generated_origins.get(source) {
                        Some(origin) if source_stamps.contains_key(origin) => {
                            changed.insert(origin.clone());
                        }
                        _ => {
                            from_scratch = true;
                            break;
                        }
                    },
                }
            }
            for record in previous.classes.values_mut() {
                let current = match &mut record.written {
                    Some(written) => written.is_current(&record.file, &mut restamped),
                    None => record.file.is_file(),
                };
                if !current {
                    match &record.source {
                        Some(src) if source_stamps.contains_key(src) => {
                            changed.insert(src.clone());
                        }
                        Some(src) if removed.contains(src) => {}
                        Some(src) => match previous.generated_origins.get(src) {
                            Some(origin) if source_stamps.contains_key(origin) => {
                                changed.insert(origin.clone());
                            }
                            _ => {
                                from_scratch = true;
                                break;
                            }
                        },
                        None => {
                            from_scratch = true;
                            break;
                        }
                    }
                }
            }
        }
        let has_changes =
            !changed.is_empty() || !removed.is_empty() || !upstream_changed.is_empty() || !upstream_names.is_empty();
        if !from_scratch && !has_changes {
            if stamp_changed || restamped || previous.upstream != upstream {
                model::write_json(&set.state_file, &SetState { stamp, upstream, ..previous })?;
            }
            return Ok(CompileAttempt::Done(IncrementalOutcome {
                failed: false,
                compiled_files: 0,
                outputs_changed: false,
                ..Default::default()
            }));
        }
        // Aggregating processors: any file they wrote without an origin (a generated source, a
        // class, or a resource such as `META-INF/services` or configuration metadata, which they
        // rewrite from the sources of the compilation alone) can't be followed class by class,
        // unless the processor merges its previous output itself.
        let unattributed = previous
            .generated
            .iter()
            .any(|g| !previous.generated_origins.contains_key(g) && !merges_previous_output(g))
            || previous.unowned.iter().any(|path| !merges_previous_output(path));
        let from_scratch = from_scratch || (unattributed && has_changes);
        // The owner each tracked output had before this build, to notice a processor writing the
        // same path from another source, or a source outside the batch.
        let previous_outputs: BTreeMap<PathBuf, PathBuf> =
            previous.tracked_outputs.iter().map(|(path, output)| (path.clone(), output.source.clone())).collect();

        let mut state = SetState {
            stamp,
            sources: source_stamps.clone(),
            generation: previous.generation,
            upstream,
            classes: std::mem::take(&mut previous.classes),
            changes: std::mem::take(&mut previous.changes),
            generated: previous.generated.clone(),
            generated_origins: previous.generated_origins.clone(),
            unowned: previous.unowned.clone(),
            unowned_written: previous.unowned_written.clone(),
            tracked_outputs: previous.tracked_outputs.clone(),
            ..Default::default()
        };
        let mut api_changed = BTreeSet::new();
        let mut names_changed = upstream_names;
        // What javac asked the class path for, on top of what is recorded.
        let mut lookups = previous.lookups.take().filter(|_| !from_scratch);
        let mut listed: BTreeSet<String> = BTreeSet::new();
        let mut opaque = !traceable || (!from_scratch && lookups.is_none());
        // A removed source takes the generated sources it produced with it.
        let mut removed_sources = removed.clone();
        for (generated, origin) in &state.generated_origins {
            if removed.contains(origin) {
                removed_sources.insert(generated.clone());
            }
        }
        if !removed_sources.is_empty() {
            let removed_generated: Vec<PathBuf> = state
                .generated_origins
                .iter()
                .filter(|(_, origin)| removed.contains(*origin))
                .map(|(generated, _)| generated.clone())
                .collect();
            for file in &removed_generated {
                set.remove(file);
                state.generated_origins.remove(file);
            }
            state.generated.retain(|g| !removed_generated.contains(g));
            let removed_outputs: Vec<PathBuf> = state
                .tracked_outputs
                .iter()
                .filter(|(_, output)| removed_sources.contains(&output.source))
                .map(|(path, _)| path.clone())
                .collect();
            for file in &removed_outputs {
                set.remove(file);
                state.tracked_outputs.remove(file);
            }
        }
        // Classes of removed sources go first, and count as changed.
        let gone: Vec<String> = state
            .classes
            .iter()
            .filter(|(_, r)| r.source.as_ref().is_some_and(|s| removed_sources.contains(s)))
            .map(|(n, _)| n.clone())
            .collect();
        let gone_empty = gone.is_empty();
        for name in gone {
            let record = state.classes.remove(&name).expect("listed");
            set.remove(&record.file);
            names_changed.extend(record.source_names(&name));
            api_changed.insert(name);
        }
        let mut to_compile: BTreeSet<PathBuf> = if from_scratch {
            if let Some(build_dir) = &set.maven_build_dir {
                for record in state.classes.values() {
                    set.remove(&record.file);
                }
                remove_foreign_classes(set, build_dir, &previous, set.resource_classes.iter());
            } else {
                remove_classes(&set.output, &set.resource_classes);
            }
            for file in previous.generated.iter().chain(&previous.unowned).chain(previous.tracked_outputs.keys()) {
                set.remove(file);
            }
            let _ = std::fs::remove_dir_all(&set.generated_dir);
            state.generated.clear();
            state.generated_origins.clear();
            state.unowned.clear();
            state.tracked_outputs.clear();
            state.classes.retain(|_, r| r.source.as_ref().is_some_and(|s| source_stamps.contains_key(s)));
            source_stamps.keys().cloned().collect()
        } else {
            let affected =
                incremental::with_subclasses(&state.classes, &upstream_changed.union(&api_changed).cloned().collect());
            let dependents = incremental::dependent_sources(&state.classes, &affected);
            changed
                .iter()
                .cloned()
                .chain(name_users(&names_changed, &state.generated_origins, &source_stamps))
                .chain(
                    dependents
                        .into_iter()
                        .filter_map(|source| compile_source(source, &state.generated_origins, &source_stamps)),
                )
                .collect()
        };
        if set.maven_build_dir.is_some() && !to_compile.is_empty() {
            // Said before the first class is written: one of a new source would otherwise be
            // nobody's when this build is killed and the source deleted.
            let mut started = incremental::load_state(&set.state_file).unwrap_or_default();
            started.dirty.extend(to_compile.iter().cloned());
            started.success = false;
            model::write_json(&set.state_file, &started)?;
        }
        std::fs::create_dir_all(&set.output)?;
        std::fs::create_dir_all(&set.generated_dir)?;

        let total = source_stamps.len();
        let mut compiled: BTreeSet<PathBuf> = BTreeSet::new();
        let mut written_classes: Vec<PathBuf> = Vec::new();
        loop {
            if cancel.is_cancelled() {
                return Err(IdeError::cancelled());
            }
            let batch: BTreeSet<PathBuf> = to_compile
                .iter()
                .filter(|s| !compiled.contains(*s) && source_stamps.contains_key(*s))
                .cloned()
                .collect();
            if batch.is_empty() {
                break;
            }
            // The classes the batch replaces: their files go first, so nothing stale is left.
            // A generated source's classes go with the source that regenerates it.
            let generated_of_batch: Vec<PathBuf> = state
                .generated_origins
                .iter()
                .filter(|(_, origin)| batch.contains(*origin))
                .map(|(generated, _)| generated.clone())
                .collect();
            let replaced: BTreeMap<String, ClassRecord> = state
                .classes
                .iter()
                .filter(|(_, r)| r.source.as_ref().is_some_and(|s| batch.contains(s) || generated_of_batch.contains(s)))
                .map(|(n, r)| (n.clone(), r.clone()))
                .collect();
            for (name, record) in &replaced {
                set.remove(&record.file);
                state.classes.remove(name);
            }
            for generated in &generated_of_batch {
                set.remove(generated);
                state.generated_origins.remove(generated);
            }
            state.generated.retain(|g| !generated_of_batch.contains(g));
            let replaced_outputs: Vec<PathBuf> = state
                .tracked_outputs
                .iter()
                .filter(|(_, output)| batch.contains(&output.source) || generated_of_batch.contains(&output.source))
                .map(|(path, _)| path.clone())
                .collect();
            for path in &replaced_outputs {
                set.remove(path);
                state.tracked_outputs.remove(path);
            }
            let files: Vec<PathBuf> = batch.iter().cloned().collect();
            let noun = if total == 1 { "file" } else { "files" };
            let count = if files.len() == total {
                format!("{total} {noun}")
            } else {
                format!("{} of {total} {noun}", files.len())
            };
            on_event(BuildEvent::Step {
                command: format!("javac {} ({}, {count})", set.module_name, set.set_name),
                cwd: set.cwd.clone().into(),
            });
            if server.is_none() {
                server = Some(start_server()?);
            }
            let mut written: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
            let mut generated_now: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
            let mut imports: HashMap<PathBuf, Vec<String>> = HashMap::new();
            let asked = Instant::now();
            let result =
                server.as_ref().expect("started").compile(options, &files, set.encoding, cancel, |reply| match reply {
                    Reply::Output { path, source } => written.push((path.clone(), source.clone())),
                    Reply::Generated { path, source } => generated_now.push((path.clone(), source.clone())),
                    Reply::Imports { path, names } => {
                        imports.insert(path.clone(), names.clone());
                    }
                    Reply::Lookups { packages, opaque: unknown } => {
                        listed.extend(packages.iter().cloned());
                        opaque |= *unknown;
                    }
                    Reply::Libraries { .. } => {}
                    Reply::OutputText { text } => on_event(BuildEvent::Output { text: text.clone(), stderr: false }),
                    Reply::Diagnostic { .. } => {
                        if let Some(m) = diagnostic(reply) {
                            on_event(BuildEvent::Output {
                                text: message_text(&m),
                                stderr: m.severity == Severity::Error,
                            });
                            on_event(BuildEvent::Message { message: m.clone() });
                            messages.push(m);
                        }
                    }
                    Reply::Done { .. } => {}
                });
            javac_time += asked.elapsed();
            rounds += 1;
            if !matches!(result, Ok(true)) {
                for (path, _) in &written {
                    set.remove(path);
                }
                // The next build starts from the state this one started from, with whatever this
                // one had to compile still to compile. Its earlier rounds' classes are not the
                // baseline: compared with them, the API and constant changes those rounds found
                // would never reach this set's dependents or the sets compiled against it.
                let mut retry = incremental::load_state(&set.state_file).unwrap_or_default();
                retry.dirty.extend(to_compile.union(&compiled).filter(|s| source_stamps.contains_key(*s)).cloned());
                retry.success = false;
                let _ = model::write_json(&set.state_file, &retry);
                return result.map(|_| {
                    CompileAttempt::Done(IncrementalOutcome {
                        failed: true,
                        compiled_files: compiled.len(),
                        outputs_changed: false,
                        ..Default::default()
                    })
                });
            }
            written_classes.extend(
                written
                    .iter()
                    .filter(|(path, _)| path.extension().is_some_and(|e| e == "class"))
                    .map(|(path, _)| path.clone()),
            );
            // javac names sources as they were passed; other spellings are matched canonically,
            // and classes of sources outside the set (processors' output) are unowned.
            let canonical: HashMap<PathBuf, &PathBuf> =
                batch.iter().filter_map(|s| Some((dunce::canonicalize(s).ok()?, s))).collect();
            let own_real = |source: &Path| -> Option<PathBuf> {
                if source_stamps.contains_key(source) {
                    return Some(source.to_path_buf());
                }
                canonical.get(&dunce::canonicalize(source).ok()?).map(|s| (*s).clone())
            };
            // Generated sources javac names an originating source for (JDK 18+) are tracked as
            // their own source, so a change to their API reaches the sources that use them; the
            // origin source regenerates them when it compiles.
            let mut origins = std::mem::take(&mut state.generated_origins);
            for (generated, source) in &generated_now {
                state.generated.push(generated.clone());
                if let Some(source) = source {
                    origins.insert(generated.clone(), source.clone());
                }
            }
            for (generated, _) in &generated_now {
                if let Some(origin) = resolve_generated(generated, &origins, &own_real) {
                    origins.insert(generated.clone(), origin);
                } else {
                    origins.remove(generated);
                }
            }
            state.generated_origins = origins;
            // javac may name a generated source it compiles in another spelling than the one the
            // processor created it under (on Windows, a short 8.3 or differently cased path).
            let generated_canonical: HashMap<PathBuf, &PathBuf> =
                state.generated_origins.keys().filter_map(|g| Some((dunce::canonicalize(g).ok()?, g))).collect();
            let own = |source: PathBuf| -> Option<PathBuf> {
                if let Some(real) = own_real(&source) {
                    return Some(real);
                }
                // A generated source whose origin javac named.
                if state.generated_origins.contains_key(&source) {
                    return Some(source);
                }
                generated_canonical.get(&dunce::canonicalize(&source).ok()?).map(|g| (*g).clone())
            };
            let mut fresh = BTreeMap::new();
            for (path, source) in written {
                let imported = source.as_ref().and_then(|s| imports.get(s));
                let source = source.and_then(own);
                let is_class = path.extension().is_some_and(|e| e == "class");
                if !is_class && !from_scratch {
                    let owned_by_batch = |owner: &PathBuf| batch.contains(owner) || generated_of_batch.contains(owner);
                    let changed_owner = previous_outputs
                        .get(&path)
                        .is_some_and(|owner| !owned_by_batch(owner) || source.as_ref() != Some(owner))
                        || state.tracked_outputs.get(&path).is_some_and(|output| {
                            !owned_by_batch(&output.source) || source.as_ref() != Some(&output.source)
                        });
                    if changed_owner {
                        return Ok(CompileAttempt::Conflict);
                    }
                }
                let bytes = is_class.then(|| std::fs::read(&path).ok()).flatten();
                let written_file = bytes.as_ref().and_then(|bytes| Written::of(&path, bytes));
                match (bytes.as_ref().and_then(|bytes| classfile::parse(bytes)), source) {
                    (Some(class), Some(source)) => {
                        let (name, mut record) = ClassRecord::new(class, path.clone(), Some(source));
                        record.written = written_file;
                        record.refs.extend(imported.into_iter().flatten().flat_map(|i| incremental::import_refs(i)));
                        record.refs.sort();
                        record.refs.dedup();
                        fresh.insert(name, record);
                        state.tracked_outputs.remove(&path);
                    }
                    (_, Some(source)) if !is_class => match Written::new(&path) {
                        Some(written) => {
                            state.tracked_outputs.insert(path.clone(), incremental::TrackedOutput { source, written });
                            state.unowned.retain(|unowned| unowned != &path);
                        }
                        None => {
                            state.unowned.push(path.clone());
                            state.tracked_outputs.remove(&path);
                        }
                    },
                    _ => {
                        state.unowned.push(path.clone());
                        state.tracked_outputs.remove(&path);
                    }
                }
            }
            let round = incremental::diff(&replaced, &fresh);
            api_changed.extend(round.api.iter().cloned());
            state.classes.extend(fresh);
            // A source an earlier round compiled has the old value of a constant this one changed.
            // One round of every source saw all of them.
            if batch.len() < total {
                let users = name_users(&round.names, &state.generated_origins, &source_stamps);
                compiled.retain(|source| !users.contains(source));
                to_compile.extend(users);
            }
            names_changed.extend(round.names);
            compiled.extend(batch);
            let affected =
                incremental::with_subclasses(&state.classes, &round.api.union(&upstream_changed).cloned().collect());
            let dependents = incremental::dependent_sources(&state.classes, &affected);
            to_compile.extend(
                dependents
                    .into_iter()
                    .filter_map(|source| compile_source(source, &state.generated_origins, &source_stamps)),
            );
        }
        state.generated.sort();
        state.generated.dedup();
        state.unowned.sort();
        state.unowned.dedup();
        // A class javac now attributes to a generated source is tracked in `classes`, not as an
        // unowned output, even when an earlier build recorded it as one.
        let class_files: BTreeSet<PathBuf> = state.classes.values().map(|r| r.file.clone()).collect();
        let tracked_conflicts: Vec<PathBuf> = state
            .tracked_outputs
            .keys()
            .filter(|path| {
                class_files.contains(*path) || state.unowned.contains(path) || state.generated.contains(path)
            })
            .cloned()
            .collect();
        for path in tracked_conflicts {
            state.tracked_outputs.remove(&path);
        }
        state.unowned.retain(|path| !class_files.contains(path) && !state.tracked_outputs.contains_key(path));
        state.unowned_written =
            state.unowned.iter().filter_map(|path| Some((path.clone(), Written::new(path)?))).collect();
        state.success = true;
        if !compiled.is_empty() || !api_changed.is_empty() || !names_changed.is_empty() {
            let classes =
                incremental::with_subclasses(&state.classes, &api_changed.union(&upstream_changed).cloned().collect());
            state.log(now_generation(), incremental::Changes { classes, names: names_changed }, !had_state);
        }
        if opaque || (listed.is_empty() && !compiled.is_empty()) {
            lookups = None;
        } else if let Some(server) = server.filter(|_| !listed.is_empty()) {
            let known = lookups.get_or_insert_default();
            listed.retain(|package| !known.contains_key(package));
            let packages: Vec<String> = listed.into_iter().collect();
            if !packages.is_empty() {
                match server.inspect(options, &packages, &set.libraries, cancel) {
                    Ok(found) if found.len() == packages.len() => known.extend(found),
                    _ => lookups = None,
                }
            }
            // A library replaced meanwhile: the fingerprints may not be of what javac read.
            if set.libraries.iter().map(|library| file_stamp(library)).ne(libraries_on_disk) {
                lookups = None;
            }
        }
        state.lookups = lookups;
        model::write_json(&set.state_file, &state)?;
        written_classes.sort();
        written_classes.dedup();
        written_classes.retain(|path| path.is_file());
        let took = started.elapsed();
        if took >= SLOW_SET {
            tracing::info!(
                module = set.module_name,
                set = set.set_name,
                files = compiled.len(),
                rounds,
                upstream = set.upstream_states.len(),
                libraries = set.libraries.len(),
                javac_ms = javac_time.as_millis(),
                total_ms = took.as_millis(),
                "java build: slow source set"
            );
        }
        Ok(CompileAttempt::Done(IncrementalOutcome {
            failed: false,
            compiled_files: compiled.len(),
            outputs_changed: !compiled.is_empty() || !gone_empty,
            written_classes,
        }))
    }
}
