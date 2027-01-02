//! Markdown: links to files, headings and labels, `[[notes]]` in the projects that have them, and renaming a heading
//! with the links to it. Style, tables of contents and the export are the editor's.

mod complete;
mod hover;
mod page;
mod project;
mod rename;
#[cfg(test)]
mod tests;

use crate::names::Names;
use crate::suggest::only_closest;
use crate::support::{Change, Support, Target};
use crate::{Context, File, Fix, Item, Problem, Span};
use ide_docker::dockerfile::parent;
use page::{Link, LinkKind, Page, Place};
use project::{Around, Pages, Reached, encoded, fragment, from_folder, is_markdown, relative, stem, wanted};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

pub const MISSING_FILE: &str = "markdown-missing-file";
pub const MISSING_HEADING: &str = "markdown-missing-heading";
pub const UNDEFINED_LABEL: &str = "markdown-undefined-label";
pub const MISSING_NOTE: &str = "markdown-missing-note";

/// What changed since the pages of a project were read, and what its shown files look at. Never locked for longer than
/// a look, so that typing doesn't wait for a check.
#[derive(Default)]
struct Watch {
    changed: HashSet<String>,
    /// For each shown file, the paths its links lead to, there or not. In lower case, with and without extension.
    asked: HashMap<String, BTreeSet<PathBuf>>,
    /// The shown files whose `[[notes]]` can be anywhere.
    notes: HashSet<String>,
}

/// By the folder of the project.
static HELD: Mutex<BTreeMap<PathBuf, Pages>> = Mutex::new(BTreeMap::new());
static WATCHED: Mutex<BTreeMap<PathBuf, Watch>> = Mutex::new(BTreeMap::new());
/// The pages are to go, but a request was using them.
static UNWANTED: AtomicBool = AtomicBool::new(false);

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether something of the project in the folder is in memory.
pub fn is_held(root: &Path) -> bool {
    lock(&WATCHED).contains_key(root) || lock(&HELD).contains_key(root)
}

fn forget(held: &mut BTreeMap<PathBuf, Pages>) {
    held.clear();
    lock(&WATCHED).clear();
}

/// Asks about the file with what is known of its project, brought up to date.
fn ask<T>(file: File<'_>, context: &Context<'_>, ask: impl FnOnce(&mut Around<'_>) -> T) -> Option<T> {
    let place = context.project.as_ref()?;
    let root = file.path.ancestors().nth(Path::new(place.path).components().count())?;
    let mut held = lock(&HELD);
    let changed = std::mem::take(&mut lock(&WATCHED).entry(root.to_owned()).or_default().changed);
    let pages = held.entry(root.to_owned()).or_default();
    changed.iter().for_each(|path| pages.forget(path));
    let answer = Around::new(file, context, pages).map(|mut around| ask(&mut around));
    if UNWANTED.swap(false, Ordering::AcqRel) {
        forget(&mut held);
    }
    answer
}

fn key(path: &str) -> PathBuf {
    PathBuf::from(path.to_lowercase())
}

/// A file is asked for with another extension or none.
fn bare(path: &str) -> &str {
    let from = path.rfind('/').map_or(0, |i| i + 1);
    path[from..].rfind('.').filter(|i| *i > 0).map_or(path, |i| &path[..from + i])
}

/// Notes what the file's links lead to, before any of it is looked at.
fn watch(around: &Around<'_>) {
    let paths = around.own.links.iter().filter(|l| l.kind != LinkKind::Wiki).filter_map(|l| wanted(around.path, l));
    let paths = paths.filter(|p| p != around.path && p != ".").flat_map(|p| [key(&p), key(bare(&p))]).collect();
    let notes = around.own.links.iter().any(|l| l.kind == LinkKind::Wiki);
    let mut watched = lock(&WATCHED);
    let watch = watched.entry(around.root.clone()).or_default();
    watch.asked.insert(around.path.to_owned(), paths);
    if notes {
        watch.notes.insert(around.path.to_owned());
    } else {
        watch.notes.remove(around.path);
    }
}

/// Lines of a file, and the top of a page, are places without a name.
fn is_known_place(fragment: &str) -> bool {
    let mut line = fragment.strip_prefix(['L', 'l']).unwrap_or_default().chars();
    line.next().is_some_and(|c| c.is_ascii_digit()) || fragment.eq_ignore_ascii_case("top")
}

fn found_problems(around: &mut Around<'_>) -> Vec<(Link, Problem, Reached)> {
    let own = around.own.clone();
    let mut out = Vec::new();
    for link in &own.links {
        if (around.context.cancelled)() {
            return Vec::new();
        }
        let reached = around.reach(link);
        let problem = match &reached {
            Reached::Missing(_) => {
                let what = if link.path.ends_with('/') { "Folder" } else { "File" };
                let message = format!("{what} \"{}\" does not exist", link.path);
                Problem::warning(link.path_span.clone(), message, MISSING_FILE)
            }
            Reached::NoNote => {
                Problem::warning(link.path_span.clone(), format!("There is no note \"{}\"", link.path), MISSING_NOTE)
            }
            Reached::Page(path) => {
                let Some(name) = fragment(link).filter(|f| !is_known_place(f)) else { continue };
                // The headings of an MDX file can come from its components.
                let Some(page) = around.page(path).filter(|_| !path.to_ascii_lowercase().ends_with(".mdx")) else {
                    continue;
                };
                if page.place(name).is_some() {
                    continue;
                }
                let span = link.fragment.as_ref().map_or(link.span.clone(), |f| f.span.clone());
                let message = match path == around.path {
                    true => format!("There is no heading \"{name}\""),
                    false => format!("There is no heading \"{name}\" in \"{}\"", link.path),
                };
                Problem::warning(span, message, MISSING_HEADING)
            }
            _ => continue,
        };
        out.push((link.clone(), problem, reached));
    }
    // An installed package leaves out what its README shows.
    if out.iter().any(|(_, p, _)| p.code == MISSING_FILE) && around.files.generated(around.path) {
        out.retain(|(_, p, _)| p.code != MISSING_FILE);
    }
    out
}

fn undefined(around: &Around<'_>) -> Vec<Problem> {
    let problem = |u: &page::LabelUse| {
        let message = format!("Link label \"{}\" is not defined", &around.file.text[u.span.clone()]);
        Problem::warning(u.span.clone(), message, UNDEFINED_LABEL)
    };
    around.own.unknown.iter().map(problem).collect()
}

/// What a link with a problem was probably meant to be: the span to replace and its text.
fn repaired(around: &mut Around<'_>, link: &Link, problem: &Problem, reached: &Reached) -> Option<(Span, String)> {
    let text = around.file.text;
    let angle = text[..link.span.start].ends_with('<');
    match reached {
        Reached::Page(path) => {
            let page = around.page(path)?;
            let name = fragment(link)?;
            if link.kind == LinkKind::Wiki {
                let known = page.headings.iter().map(|h| h.text.as_str());
                return Some((problem.span.clone(), only_closest(name, known)?.to_owned()));
            }
            let anchors = page.headings.iter().map(|h| h.anchor.as_str());
            let anchor = only_closest(&name.to_lowercase(), anchors)?;
            Some((problem.span.clone(), encoded(anchor, angle)))
        }
        Reached::Missing(path) => {
            let folder = link.path.ends_with('/');
            let near = around.other_case(path).or_else(|| {
                let names = around.files.list(parent(path));
                let of_kind = |e: &crate::Entry| !folder || *e == crate::Entry::Folder;
                let names = names.iter().filter(|(_, e)| of_kind(e)).map(|(n, _)| n.as_str());
                let name = only_closest(path.rsplit('/').next()?, names)?;
                project::join(parent(path), name)
            });
            let found = near.or_else(|| {
                // It was moved.
                let name = path.rsplit('/').next()?;
                let mut same = around.names()?.iter().filter(|p| p.rsplit('/').next() == Some(name));
                same.next().filter(|_| same.next().is_none() && !folder).cloned()
            })?;
            let mut written = if link.path.starts_with('/') {
                format!("/{found}")
            } else {
                let relative = from_folder(around.path, &found);
                if link.path.starts_with("./") && !relative.starts_with("../") {
                    format!("./{relative}")
                } else {
                    relative
                }
            };
            if folder {
                written.push('/');
            }
            Some((link.path_span.clone(), encoded(&written, angle)))
        }
        Reached::NoNote => {
            let names: BTreeSet<&str> = around.names()?.iter().filter(|p| is_markdown(p)).map(|p| stem(p)).collect();
            Some((link.path_span.clone(), only_closest(&link.path, names.into_iter())?.to_owned()))
        }
        _ => None,
    }
}

/// Where a link leads, in a Markdown file.
fn leads_to(around: &mut Around<'_>, link: &Link) -> Option<Target> {
    let Reached::Page(path) = around.reach(link) else { return None };
    around.bring_up_to_date(&path);
    let page = around.page(&path)?;
    let at = match fragment(link).map(|f| page.place(f)) {
        Some(Some(Place::Heading(heading))) => heading.span.clone(),
        Some(Some(Place::Element(at))) => at..at,
        // The file is still what was meant.
        _ => 0..0,
    };
    target(around, &path, at)
}

fn target(around: &mut Around<'_>, path: &str, span: Span) -> Option<Target> {
    let file = if path == around.path { None } else { Some((around.absolute(path), around.snapshot(path)?)) };
    Some(Target { file, span })
}

/// Bytes of the address, or of what is shown for it: a link in the text of another is its own.
fn link_or_label(own: &Page, offset: usize) -> (Option<&Link>, Option<(&page::Label, &page::LabelUse)>) {
    match (own.link_at(offset), own.label_use_at(offset)) {
        (Some(link), Some((_, used))) if link.whole.len() < used.whole.len() => (Some(link), None),
        (_, Some(label)) => (None, Some(label)),
        (link, None) => (link, None),
    }
}

pub struct Markdown;

impl Support for Markdown {
    fn name(&self) -> &'static str {
        "Markdown"
    }

    fn inspections(&self) -> &'static [&'static str] {
        &[MISSING_FILE, MISSING_HEADING, UNDEFINED_LABEL, MISSING_NOTE]
    }

    fn check(&self, file: File<'_>, context: &Context<'_>) -> Vec<Problem> {
        let check = |around: &mut Around<'_>| {
            watch(around);
            let mut out: Vec<Problem> = found_problems(around).into_iter().map(|(_, p, _)| p).collect();
            out.extend(undefined(around));
            out.sort_by_key(|p| (p.span.start, p.span.end));
            out
        };
        ask(file, context, check).unwrap_or_default()
    }

    fn fixes(&self, file: File<'_>, context: &Context<'_>) -> Vec<Fix> {
        let fixes = |around: &mut Around<'_>| {
            let mut out = Vec::new();
            let mut fix = |problem: Problem, (span, text): (Span, String)| {
                let title = format!("Change to \"{text}\"");
                out.push(Fix { title, problem: problem.span, code: problem.code, span, text });
            };
            for (link, problem, reached) in found_problems(around) {
                if let Some(found) = repaired(around, &link, &problem, &reached) {
                    fix(problem, found);
                }
            }
            for problem in undefined(around) {
                let known = around.own.labels.values().map(|l| l.name.as_str());
                if let Some(name) = only_closest(&file.text[problem.span.clone()], known) {
                    let span = problem.span.clone();
                    fix(problem, (span, name.to_owned()));
                }
            }
            out
        };
        ask(file, context, fixes).unwrap_or_default()
    }

    fn complete(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Item> {
        ask(file, context, |around| complete::complete(around, offset)).unwrap_or_default()
    }

    fn triggers(&self) -> &'static [&'static str] {
        &["(", "#", "/", "["]
    }

    fn hover(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Option<(Span, String)> {
        ask(file, context, |around| hover::hover(around, offset)).flatten()
    }

    fn definition(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Target> {
        let definition = |around: &mut Around<'_>| {
            let own = around.own.clone();
            let here = |span: &Span| Some(Target { file: None, span: span.clone() });
            // On a definition its address is a link, and its label the declaration.
            if let Some((label, _)) = own.label_named_at(offset) {
                return here(label.defined.first()?);
            }
            match link_or_label(&own, offset) {
                (_, Some((label, _))) => here(label.defined.first()?),
                (Some(link), _) => leads_to(around, link),
                _ => here(&own.headings[own.heading_at(offset)?].span),
            }
        };
        ask(file, context, definition).flatten().into_iter().collect()
    }

    /// The links to a heading or a file. Those to a label are the file's own [`Support::names`].
    fn references(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Target> {
        ask(file, context, |around| rename::usages(around, offset)).flatten().unwrap_or_default()
    }

    fn names(&self, file: File<'_>) -> Vec<Names> {
        let page = page::read(file.text, false);
        let names = page.labels.into_values().map(|label| Names {
            name: label.name,
            kind: "label",
            declared: label.defined,
            used: label.used.into_iter().map(|u| u.span).collect(),
        });
        let mut names: Vec<Names> = names.collect();
        names.sort_by_key(|n| n.declared.first().map_or(0, |d| d.start));
        names
    }

    fn renamable(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Option<Span> {
        ask(file, context, |around| rename::renamable(around, offset)).flatten()
    }

    fn renamed(&self, file: File<'_>, offset: usize, name: &str, context: &Context<'_>) -> Vec<Change> {
        ask(file, context, |around| rename::renamed(around, offset, name)).flatten().unwrap_or_default()
    }

    /// Whether a shown file has a link there.
    fn changed(&self, path: &Path) -> bool {
        let mut matters = false;
        for (root, watch) in lock(&WATCHED).iter_mut() {
            let Some(path) = relative(root, path) else { continue };
            if is_markdown(&path) {
                watch.changed.insert(path.clone());
            }
            let at = key(&path);
            let (whole, stem) = (at.as_path(), key(bare(&path)));
            let about = |asked: &BTreeSet<PathBuf>| {
                // The file, or a folder above a file that is asked for.
                asked.contains(whole)
                    || asked.contains(&stem)
                    || asked.range(at.clone()..).next().is_some_and(|p| p.starts_with(whole))
            };
            matters |= !watch.notes.is_empty() && is_markdown(&path)
                || project::is_vault_mark(&path)
                || watch.asked.values().any(about);
        }
        matters
    }

    fn release(&self) {
        // Not waited for: whoever calls this may hold what a running check needs. Another window reads its files again.
        match HELD.try_lock() {
            Ok(mut held) => forget(&mut held),
            Err(_) => UNWANTED.store(true, Ordering::Release),
        }
    }
}
