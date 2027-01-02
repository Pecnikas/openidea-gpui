//! The GraphQL documents of the open projects, in memory from the first one that is shown until the last one is closed.

use super::project::{Project, concerns};
use crate::support::{Support, Target};
use crate::{Context, File, Item, Problem, Span};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

/// By the folder of the project.
static HELD: Mutex<BTreeMap<PathBuf, Project>> = Mutex::new(BTreeMap::new());
/// What changed since the documents of a project were read. There from before the reading starts, and never locked for
/// longer than a look, so that typing doesn't wait for a check.
static CHANGED: Mutex<BTreeMap<PathBuf, HashSet<PathBuf>>> = Mutex::new(BTreeMap::new());

/// The documents are to go, but a request was using them.
static UNWANTED: AtomicBool = AtomicBool::new(false);

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether the documents of the project in the folder are in memory.
pub fn is_held(root: &Path) -> bool {
    lock(&CHANGED).contains_key(root)
}

pub struct Graphql;

/// Asks the documents of the file's project, brought up to date. `None` when the request was given up meanwhile.
fn ask<T>(file: File<'_>, context: &Context<'_>, ask: impl FnOnce(&Project) -> T) -> Option<T> {
    let root = context.root.or(file.path.parent()).unwrap_or(file.path);
    let read = |p: &Path| if p == file.path { Some(file.text.to_owned()) } else { (context.read)(p) };
    let mut held = lock(&HELD);
    if !held.contains_key(root) {
        lock(&CHANGED).insert(root.to_owned(), HashSet::new());
        let files = (context.files)(&concerns);
        let files = files.into_iter().chain([file.path.to_owned()]);
        let project = Project::new(root, files, &read, context.schema_copy, context.cancelled);
        if (context.cancelled)() {
            lock(&CHANGED).remove(root);
            return None;
        }
        held.insert(root.to_owned(), project);
    }
    let project = held.get_mut(root)?;
    let changed = lock(&CHANGED).get_mut(root).map(std::mem::take).unwrap_or_default();
    for path in changed {
        project.set(&path, &read, context.schema_copy);
    }
    project.set(file.path, &read, context.schema_copy);
    let answer = ask(project);
    if UNWANTED.swap(false, Ordering::AcqRel) {
        forget(&mut held);
    }
    Some(answer)
}

fn forget(held: &mut BTreeMap<PathBuf, Project>) {
    held.clear();
    lock(&CHANGED).clear();
}

impl Support for Graphql {
    fn name(&self) -> &'static str {
        "GraphQL"
    }

    fn check(&self, file: File<'_>, context: &Context<'_>) -> Vec<Problem> {
        ask(file, context, |project| project.check(file.path)).unwrap_or_default()
    }

    fn complete(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Item> {
        ask(file, context, |project| project.complete(file.path, file.text, offset)).unwrap_or_default()
    }

    fn triggers(&self) -> &'static [&'static str] {
        &["{", "(", "$", "@", ".", ":", "&", "|"]
    }

    fn hover(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Option<(Span, String)> {
        ask(file, context, |project| project.hover(file.path, offset)).flatten()
    }

    fn definition(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Target> {
        let targets = |project: &Project| {
            let places = project.definitions(file.path, offset).map(|(_, places)| places).unwrap_or_default();
            let target = |place: super::Place| {
                let text = project.file(&place.path)?.text.as_str().into();
                Some(Target { file: Some((place.path.to_path_buf(), text)), span: place.span })
            };
            places.into_iter().filter_map(target).collect()
        };
        ask(file, context, targets).unwrap_or_default()
    }

    fn reads_others(&self) -> bool {
        true
    }

    fn changed(&self, path: &Path) -> bool {
        // An introspection result is JSON.
        if !concerns(path) && path.extension().is_none_or(|e| e != "json") {
            return false;
        }
        let mut matters = false;
        for (_, changed) in lock(&CHANGED).iter_mut().filter(|(root, _)| path.starts_with(root)) {
            changed.insert(path.to_owned());
            matters = true;
        }
        matters
    }

    fn release(&self) {
        // Another window that still shows one reads its project again. Not waited for: whoever calls this may hold what
        // a running check needs.
        match HELD.try_lock() {
            Ok(mut held) => forget(&mut held),
            Err(_) => UNWANTED.store(true, Ordering::Release),
        }
    }
}
