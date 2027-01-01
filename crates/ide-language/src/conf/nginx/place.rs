//! Where a file that nothing includes belongs: a Docker project keeps the one `server { … }` that goes to
//! `/etc/nginx/conf.d/default.conf` under any name, `nginx.conf` too.

use super::super::{ConfFiles, nearest, normalized};
use super::is_table;
use super::parse::Directive;
use super::reference::{Entry, Family, Reference};
use super::site::{Context, PREFIXES};
use std::path::{Path, PathBuf};

/// Folders above the file that are looked at for a Dockerfile or a Compose file.
const ABOVE: usize = 4;
/// Bigger ones are not worth reading for a hint.
const MAX_BYTES: usize = 256 * 1024;

/// A misplaced block says more about the context than any number of plain directives.
const BLOCK: usize = 1000;
const DIRECTIVE: usize = 10;
/// A misspelled one: a guess about a guess.
const MISSPELLED: usize = 1;

/// The folders of an installed nginx whose files the `http` block of its `nginx.conf` includes.
const HTTP_FOLDERS: &[&str] = &["conf.d", "http.d", "sites-available", "sites-enabled", "templates"];

/// What is known of a file from its place alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Installed {
    /// It is the `nginx.conf` of the image.
    Main,
    /// Included by that one on the top level of `http`, or of `stream`.
    Top,
}

/// Where the Dockerfiles and Compose files around `path` put it. `None` when none does, or they disagree.
pub(super) fn installed(path: &Path, files: &dyn ConfFiles) -> Option<Installed> {
    let mut found: Option<Installed> = None;
    for dir in path.ancestors().skip(1).take(ABOVE) {
        let names = files.list(dir);
        let about = |n: &&String| n.contains("ockerfile") || n.contains("ontainerfile") || is_compose(n);
        for name in names.iter().filter(about).take(20) {
            let Some(text) = files.read(&dir.join(name)).filter(|t| t.len() <= MAX_BYTES && t.contains("nginx")) else {
                continue;
            };
            for target in targets(&text, is_compose(name), dir, path) {
                match (place(&target), found) {
                    (None, _) => {}
                    (place, None) => found = place,
                    (Some(place), Some(known)) if place == known => {}
                    _ => return None,
                }
            }
        }
        if found.is_some() || names.iter().any(|n| n == ".git") {
            break;
        }
    }
    found
}

fn is_compose(name: &str) -> bool {
    name.contains("compose") && (name.ends_with(".yml") || name.ends_with(".yaml"))
}

/// The paths in the image that `path` is copied or mounted to.
fn targets(text: &str, compose: bool, dir: &Path, path: &Path) -> Vec<String> {
    let quotes = ['"', '\'', '[', ']', ','];
    let mut out = Vec::new();
    for line in text.lines().map(str::trim) {
        if compose {
            // `- ./nginx.conf:/etc/nginx/nginx.conf:ro`
            let Some(mount) = line.strip_prefix("- ") else { continue };
            let mut parts = mount.trim().trim_matches(quotes).split(':');
            if let (Some(from), Some(to)) = (parts.next(), parts.next()) {
                out.extend(target(from, to, dir, path));
            }
            continue;
        }
        let mut words = line.split_whitespace().map(|w| w.trim_matches(quotes)).filter(|w| !w.is_empty());
        if !words.next().is_some_and(|w| w.eq_ignore_ascii_case("copy") || w.eq_ignore_ascii_case("add")) {
            continue;
        }
        let words: Vec<&str> = words.collect();
        // Files of another stage or image are not those of the project.
        if words.iter().any(|w| w.starts_with("--from")) {
            continue;
        }
        let words: Vec<&str> = words.into_iter().filter(|w| !w.starts_with("--")).collect();
        if let Some((to, sources)) = words.split_last() {
            out.extend(sources.iter().filter_map(|from| target(from, to, dir, path)));
        }
    }
    out
}

/// Where `path` ends up when `from` is put to `to`. `from` is relative to the folder of the Dockerfile or, as a build
/// context can be any, to one above it.
fn target(from: &str, to: &str, dir: &Path, path: &Path) -> Option<String> {
    let from = from.trim_start_matches('/');
    if from.is_empty() || from.contains('$') {
        return None;
    }
    let (folder, mask) = from.rsplit_once('/').unwrap_or((".", from));
    let name = path.file_name()?.to_str()?;
    for base in dir.ancestors().take(ABOVE) {
        let source = normalized(&base.join(from));
        if source == path {
            // `COPY nginx.conf /etc/nginx/conf.d/`
            let folder = to.ends_with('/') || HTTP_FOLDERS.iter().any(|f| to.ends_with(&format!("/{f}")));
            return Some(if folder { format!("{}/{name}", to.trim_end_matches('/')) } else { to.to_owned() });
        }
        if let Ok(rest) = path.strip_prefix(&source) {
            return Some(format!("{}/{}", to.trim_end_matches('/'), rest.to_str()?.replace('\\', "/")));
        }
        let all = normalized(&base.join(folder)) == path.parent().unwrap_or(Path::new(""));
        if mask.contains('*') && all && crate::registry::wildcard_match(mask, name) {
            return Some(format!("{}/{name}", to.trim_end_matches('/')));
        }
    }
    None
}

fn place(target: &str) -> Option<Installed> {
    let inside = PREFIXES.iter().find_map(|p| target.strip_prefix(p))?;
    match inside.split_once('/') {
        None => (inside == "nginx.conf").then_some(Installed::Main),
        Some((folder, file)) => (HTTP_FOLDERS.contains(&folder) && !file.contains('/')).then_some(Installed::Top),
    }
}

/// The context whose directives the top level of a file has. `likely`: what its folder says, `main` for `nginx.conf`.
pub(super) fn infer(
    directives: &[Directive],
    likely: Context,
    installed: Option<Installed>,
    reference: &Reference,
) -> Context {
    let main = Context::named(None, "main");
    if installed == Some(Installed::Main) {
        return main;
    }
    let known = directives.iter().filter(|d| reference.named(&d.name.value).next().is_some()).count();
    // A list of MIME types or the inside of a `map`; a block alone may be misspelled.
    if known * 2 < directives.len() && !directives.iter().any(|d| d.block.is_some()) {
        return likely;
    }
    let mut candidates = contexts(reference);
    if installed == Some(Installed::Top) {
        candidates.retain(|c| matches!(c.name.as_deref(), Some("http" | "stream" | "mail")));
    }
    let costs: Vec<(usize, usize)> = candidates.iter().map(|c| cost(directives, c, reference)).collect();
    let Some(&least) = costs.iter().min() else { return likely };
    let best: Vec<&Context> = candidates.iter().zip(&costs).filter(|(_, c)| **c == least).map(|(c, _)| c).collect();
    if best.contains(&&likely) {
        return likely;
    }
    let level = |c: &Context| match c.name.as_deref() {
        Some("http" | "stream" | "mail") => "top".to_owned(),
        name => name.unwrap_or_default().to_owned(),
    };
    let family = |c: &&&Context| likely.family.is_none() || c.family == likely.family;
    if best.iter().all(|c| level(c) == level(best[0])) {
        return (*best.iter().find(family).unwrap_or(&best[0])).clone();
    }
    // `gzip on;` stands in many places: nothing is said about it then.
    let one = best.iter().all(|c| c.family == best[0].family);
    Context { family: if one { best[0].family } else { likely.family }, name: None }
}

/// Every context the documentation names, likelier ones first. Those inside of a `location` take what it takes.
fn contexts(reference: &Reference) -> Vec<Context> {
    let mut out: Vec<Context> = [Family::Http, Family::Stream, Family::Mail]
        .into_iter()
        .flat_map(|f| {
            let top = match f {
                Family::Http => "http",
                Family::Stream => "stream",
                _ => "mail",
            };
            [(f, top), (f, "server")]
        })
        .map(|(f, name)| Context::named(Some(f), name))
        .collect();
    out.push(Context::named(None, "main"));
    for entry in &reference.directives {
        for name in entry.contexts().filter(|c| !c.starts_with("if") && *c != "limit_except" && *c != "main") {
            let context = Context::named(Family::of(name).or(entry.family), name);
            if !out.contains(&context) {
                out.push(context);
            }
        }
    }
    out
}

/// How much is out of place when `directives` stand in `context`: of them, and then inside of their blocks. A mistake
/// in a block does not make the block another one's.
fn cost(directives: &[Directive], context: &Context, reference: &Reference) -> (usize, usize) {
    let (mut total, mut inner) = (0, 0);
    for directive in directives {
        let written = directive.name.value.as_str();
        let known = reference.named(written).next().is_some();
        let name = match known {
            true => written,
            // Only a block is worth the search: `sever { … }` holds most of its file.
            false if directive.block.is_some() => {
                match nearest(written, reference.directives.iter().filter(|e| e.block).map(|e| e.name)) {
                    Some(name) => name,
                    None => continue,
                }
            }
            false => continue,
        };
        let fits = |e: &Entry| e.allowed(context.family, context.name.as_deref());
        let block = directive.block.is_some();
        // `server` is a block in `http` and a line in `upstream`.
        if !reference.named(name).any(|e| fits(e) && e.block == block) {
            total += match (known, block) {
                (false, _) => MISSPELLED,
                (_, true) => BLOCK,
                (_, false) if reference.named(name).any(fits) => MISSPELLED,
                _ => DIRECTIVE,
            };
        } else if let Some(block) = directive.block.as_ref().filter(|b| !b.raw && !is_table(name)) {
            let (here, below) = cost(&block.children, &context.inside(name), reference);
            inner += here + below;
        }
    }
    (total, inner)
}

/// What the name and the folder of a file say about its context.
pub(super) fn by_name(path: &Path) -> Context {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let folder = path.parent().and_then(|d| d.file_name()).and_then(|n| n.to_str()).unwrap_or_default();
    if name == "nginx.conf" {
        return Context::named(None, "main");
    }
    if folder.starts_with("stream") || folder.starts_with("tcp") || name.starts_with("stream") {
        return Context { family: Some(Family::Stream), name: None };
    }
    match folder {
        "conf.d" | "sites-available" | "sites-enabled" | "vhosts" | "http.d" => {
            Context::named(Some(Family::Http), "http")
        }
        _ => Context::default(),
    }
}

/// Whether the files next to one in this folder are read by the same nginx.
pub(super) fn has_neighbours(path: &Path) -> bool {
    let folder = PathBuf::from(path.parent().unwrap_or(Path::new(""))).join("x.conf");
    by_name(&folder).name.is_some()
}
