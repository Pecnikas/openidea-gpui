//! Running a plan: one build of a project at a time, with its events.

use super::{BuildEvent, BuildMessage, BuildPlan, BuildResult, BuildSystem};
use crate::compile::output::folders::{Folders, Placed};
use crate::compile::output::parse::{Format, OutputParser, RawMessage};
use crate::compile::output::{Lines, PathMap, parse, progress_of, resolve};
use crate::process;
use crate::process::Stream;
use ide_core::{CancellationToken, IdeError, IdeResult, Range, Severity};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// One build at a time per project root. Two overlapping starts of the same
/// project (e.g. duplicate analyzer generations of one server, #10362) each
/// spawn a compile against the same `target/classes`, and the two processes
/// clear and overwrite each other's output. The later build waits here for its
/// turn instead of racing the one already running.
static BUILD_SLOTS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();

fn build_slot(root: &Path) -> Arc<Mutex<()>> {
    let map = BUILD_SLOTS.get_or_init(|| Mutex::new(HashMap::new()));
    let key = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    Arc::clone(map.lock().unwrap().entry(key).or_default())
}

/// The builds that write Maven's output folders now: the IDE's Java build and Maven's own.
static MAVEN_OUTPUTS: Mutex<Vec<OutputsClaim>> = Mutex::new(Vec::new());

pub(crate) const WAITING: &str = "Waiting for the running build of this project";

#[derive(Clone)]
struct OutputsClaim {
    id: u64,
    /// The opened folder the build runs in, first, and the folders of its projects outside it.
    dirs: Vec<PathBuf>,
    maven: bool,
}

impl OutputsClaim {
    /// Builds of folders apart from each other never meet. A Maven build has its folders for
    /// itself; the IDE's builds of one opened folder share them, as locks of their own keep them
    /// apart, but those of two windows on overlapping folders have only this one.
    fn excludes(&self, other: &Self) -> bool {
        (self.maven || other.maven || self.dirs[0] != other.dirs[0])
            && self.dirs.iter().any(|a| other.dirs.iter().any(|b| a.starts_with(b) || b.starts_with(a)))
    }
}

/// A build's hold on Maven's output folders.
pub(crate) struct MavenOutputs(u64);

impl Drop for MavenOutputs {
    fn drop(&mut self) {
        MAVEN_OUTPUTS.lock().unwrap().retain(|claim| claim.id != self.0);
    }
}

/// Waits until no other build writes the output folders below `root` and `outside`.
pub(crate) fn claim_maven_outputs(
    root: &Path,
    outside: impl Iterator<Item = PathBuf>,
    maven: bool,
    cancel: &CancellationToken,
    on_event: &(dyn Fn(BuildEvent) + Sync),
) -> IdeResult<MavenOutputs> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dirs = std::iter::once(root.to_path_buf())
        .chain(outside)
        .map(|dir| dunce::canonicalize(&dir).unwrap_or(dir))
        .collect();
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let claim = OutputsClaim { id, dirs, maven };
    acquire_turn(
        || {
            let mut claims = MAVEN_OUTPUTS.lock().unwrap();
            if claims.iter().any(|other| claim.excludes(other)) {
                return Err(std::sync::TryLockError::WouldBlock);
            }
            claims.push(claim.clone());
            Ok(MavenOutputs(id))
        },
        cancel,
        || on_event(BuildEvent::Progress { message: WAITING.into(), fraction: None }),
    )
}

/// Waits for the project root's build turn. A cancelled build gives the turn
/// up without taking it; a poisoned slot (a build panicked mid-step) still
/// hands out the lock so later builds are not wedged forever.
fn acquire_build_turn<'a>(
    slot: &'a Mutex<()>,
    cancel: &CancellationToken,
    on_wait: impl FnOnce(),
) -> IdeResult<std::sync::MutexGuard<'a, ()>> {
    acquire_turn(|| slot.try_lock(), cancel, on_wait)
}

fn acquire_turn<G>(
    try_lock: impl Fn() -> std::sync::TryLockResult<G>,
    cancel: &CancellationToken,
    on_wait: impl FnOnce(),
) -> IdeResult<G> {
    let mut on_wait = Some(on_wait);
    loop {
        match try_lock() {
            Ok(guard) => return Ok(guard),
            Err(std::sync::TryLockError::WouldBlock) => {
                if cancel.is_cancelled() {
                    return Err(IdeError::cancelled());
                }
                if let Some(said) = on_wait.take() {
                    said();
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(std::sync::TryLockError::Poisoned(p)) => return Ok(p.into_inner()),
        }
    }
}

/// Runs `f` inside the project root's unified build queue so Gradle Sync, Build Project,
/// Android App Run, and Android Preview compile/extract tasks never race each other.
pub fn with_build_slot<T>(
    root: &Path,
    cancel: &CancellationToken,
    on_wait: impl FnOnce(),
    f: impl FnOnce() -> IdeResult<T>,
) -> IdeResult<T> {
    let slot = build_slot(root);
    let _turn = acquire_build_turn(&slot, cancel, on_wait)?;
    f()
}

/// Runs `plan`, streaming console output, messages and progress to `on_event`.
/// Returns `cancelled` when `cancel` fires (the processes are killed).
pub fn run(
    root: &Path,
    plan: &BuildPlan,
    cancel: &CancellationToken,
    on_event: &(dyn Fn(BuildEvent) + Sync),
) -> IdeResult<BuildResult> {
    // Taken before the build slot, as the IDE's Java build does.
    let _outputs = (plan.system == BuildSystem::Maven)
        .then(|| claim_maven_outputs(root, plan.steps.iter().map(|step| step.cwd.clone()), true, cancel, on_event))
        .transpose()?;
    run_sharing_outputs(root, plan, cancel, on_event)
}

/// [`run`] from inside the IDE's Java build, which holds the outputs already.
pub(crate) fn run_sharing_outputs(
    root: &Path,
    plan: &BuildPlan,
    cancel: &CancellationToken,
    on_event: &(dyn Fn(BuildEvent) + Sync),
) -> IdeResult<BuildResult> {
    let slot = build_slot(root);
    let _turn = acquire_build_turn(&slot, cancel, || {
        on_event(BuildEvent::Progress { message: WAITING.into(), fraction: None })
    })?;
    let started = Instant::now();
    on_event(BuildEvent::Started { system: plan.system, title: plan.title.clone() });
    let paths = PathMap::new(root);
    let mut lines = Lines::default();
    let mut messages: Vec<BuildMessage> = Vec::new();
    let mut seen: HashSet<(Option<PathBuf>, Option<Range>, String)> = HashSet::new();
    let mut success = true;
    let mut last_error_line = String::new();
    for step in &plan.steps {
        let command = step.display();
        let step_command = match step.cwd.strip_prefix(root).ok().filter(|r| !r.as_os_str().is_empty()) {
            Some(rel) => format!("{command}  (in {})", rel.to_string_lossy().replace('\\', "/")),
            None => command.clone(),
        };
        on_event(BuildEvent::Step { command: step_command, cwd: step.cwd.clone().into() });
        on_event(BuildEvent::Progress { message: step.progress_message(), fraction: None });
        if let Some((action, _)) = &step.action {
            match action.run(cancel) {
                Ok(text) => {
                    if !text.is_empty() {
                        on_event(BuildEvent::Output { text: format!("{text}\n"), stderr: false });
                    }
                    continue;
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
                    success = false;
                    break;
                }
            }
        }
        for dir in &step.mkdirs {
            if let Err(e) = std::fs::create_dir_all(dir) {
                tracing::debug!(dir = %dir.display(), %e, "cannot create the build output folder");
            }
        }
        // One for each stream of an Android build, whose tools use both, and of a C or C++ build, where
        // make's lines may come between a message and its source line.
        let mut parsers = [OutputParser::new(step.format), OutputParser::new(step.format)];
        let per_stream = step.android.is_some() || step.format == Format::Gcc;
        // The folders make (`-w`) and ninja say they work in: their compilers' relative paths start there.
        let mut folders = Folders::new(&step.cwd);
        let place = |raws: Vec<RawMessage>, folders: &mut Folders, lines: &mut Lines| {
            raws.into_iter()
                .filter_map(|raw| match step.format {
                    Format::Gcc => folders.place(raw, lines),
                    _ => Some((raw, folders.current().to_path_buf())),
                })
                .collect::<Vec<_>>()
        };
        let mut emit = |placed: Vec<Placed>, messages: &mut Vec<BuildMessage>, lines: &mut Lines| {
            for (mut raw, cwd) in placed {
                if let Some(android) = &step.android {
                    android.place(&mut raw);
                }
                let m = resolve(raw, &cwd, &paths, lines);
                let text = step.android.as_ref().map_or_else(|| m.text.clone(), |a| a.without_variants(&m.text));
                if seen.insert((m.path.clone().map(Into::into), m.range, text)) {
                    on_event(BuildEvent::Message { message: m.clone() });
                    messages.push(m);
                }
            }
        };
        let out = process::run_bounded(&step.program, &step.args, &step.cwd, &step.env, cancel, |stream, line| {
            let parsed = parsers[usize::from(stream == Stream::Stderr && per_stream)].feed(line);
            match parsed.console {
                Some(text) if text.is_empty() => {}
                Some(text) => on_event(BuildEvent::Output { text, stderr: stream == Stream::Stderr }),
                None => {
                    on_event(BuildEvent::Output { text: format!("{line}\n"), stderr: stream == Stream::Stderr });
                    if let Some((message, fraction)) = progress_of(line) {
                        on_event(BuildEvent::Progress { message, fraction });
                    }
                }
            }
            let stripped = parse::strip_ansi(line);
            emit(place(parsed.messages, &mut folders, &mut lines), &mut messages, &mut lines);
            emit(folders.follow(&stripped, &mut lines), &mut messages, &mut lines);
            if !stripped.trim().is_empty() && !stripped.starts_with('{') {
                last_error_line = stripped;
            }
        });
        for parser in &mut parsers {
            emit(place(parser.finish(), &mut folders, &mut lines), &mut messages, &mut lines);
        }
        emit(folders.finish(), &mut messages, &mut lines);
        let out = match out {
            Ok(out) => out,
            Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {
                // The killed launcher left what it started running: a container, not a child.
                // A token of its own: this one is cancelled, so it would stop the cleanup too.
                if let Some(cleanup) = &step.cleanup {
                    let _ = process::run_bounded(
                        &cleanup.program,
                        &cleanup.args,
                        &step.cwd,
                        &cleanup.env,
                        &CancellationToken::new(),
                        |_, _| {},
                    );
                }
                return Err(e);
            }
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
                success = false;
                break;
            }
        };
        let code = if out.success { "0" } else { "non-zero" };
        on_event(BuildEvent::Output { text: format!("\nProcess finished with exit code {code}\n"), stderr: false });
        if !out.success {
            success = false;
            if !messages.iter().any(|m| m.severity == Severity::Error) {
                let summary = crate::sync::error_summary(&out);
                let text = if summary.is_empty() { last_error_line.clone() } else { summary };
                let m = BuildMessage { severity: Severity::Error, text, path: None, range: None, code: None };
                on_event(BuildEvent::Message { message: m.clone() });
                messages.push(m);
            }
            break;
        }
    }
    let count = |s: Severity| messages.iter().filter(|m| m.severity == s).count() as u32;
    Ok(BuildResult {
        system: plan.system,
        title: plan.title.clone(),
        success,
        errors: count(Severity::Error),
        warnings: count(Severity::Warning),
        duration_ms: started.elapsed().as_secs_f64() * 1000.0,
        messages,
    })
}
