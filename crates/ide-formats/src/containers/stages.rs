//! The stages of a Dockerfile with the `target`s of the Compose files that build it: one name in several files.

use super::docker;
use crate::{Change, Context, File, Format, Project, Target, absolute, compose, in_compose, names};
use crate::{Span, names::Names};
use ide_docker::dockerfile::Dockerfile;
use std::path::Path;
use std::sync::Arc;

/// A stage that is asked about.
struct Stage<'a> {
    project: Project<'a>,
    /// Of the name, where it is asked about.
    here: Span,
    /// The Dockerfile, from the project's root.
    path: String,
    text: String,
    names: Names,
}

/// The stage that `target: name` builds: the last one of the name.
fn built(text: &str, name: &str) -> Option<Names> {
    docker::names(text).into_iter().rfind(|n| n.kind == "stage" && n.name.eq_ignore_ascii_case(name))
}

fn at<'a>(file: File<'_>, offset: usize, context: &Context<'a>) -> Option<Stage<'a>> {
    let project = context.project?;
    if file.format == Format::Dockerfile {
        let (names, here) = names::at(docker::names(file.text), offset).filter(|(n, _)| n.kind == "stage")?;
        return Some(Stage { project, here, path: project.path.to_owned(), text: file.text.to_owned(), names });
    }
    let found = in_compose(file, |d| compose::targets(file.text, d, project.path)).unwrap_or_default();
    let target = found.into_iter().find(|t| t.at.start <= offset && offset <= t.at.end)?;
    let text = project.files.read(&target.dockerfile)?;
    let names = built(&text, &target.name)?;
    Some(Stage { project, here: target.at, path: target.dockerfile, text, names })
}

impl Stage<'_> {
    /// Its places in the Dockerfile and in the Compose files of the project.
    fn places(&self, file: File<'_>, context: &Context<'_>, declaration: bool) -> Vec<Target> {
        // The text the spans are of, and not the file read once more.
        let places = |path: &str, text: &str, spans: Vec<Span>| {
            let other = (path != self.project.path && !spans.is_empty())
                .then(|| (absolute(file, &self.project, path), Arc::<str>::from(text)));
            spans.into_iter().map(move |span| Target { file: other.clone(), span })
        };
        let own = if declaration { self.names.places() } else { self.names.used.clone() };
        let mut all: Vec<Target> = places(&self.path, &self.text, own).collect();
        // An earlier stage of the same name is never a target.
        if built(&self.text, &self.names.name).as_ref() != Some(&self.names) {
            return all;
        }
        for path in self.compose_files(file, context) {
            if (context.cancelled)() {
                break;
            }
            let asked = path == self.project.path;
            let Some(text) = (if asked { Some(file.text.to_owned()) } else { self.project.files.read(&path) }) else {
                continue;
            };
            let yaml = File { format: Format::Yaml, path: Path::new(&path), text: &text };
            let targets = in_compose(yaml, |d| compose::targets(&text, d, &path)).unwrap_or_default();
            let of_this = targets
                .into_iter()
                .filter(|t| t.dockerfile == self.path && t.name.eq_ignore_ascii_case(&self.names.name));
            all.extend(places(&path, &text, of_this.map(|t| t.at).collect()));
        }
        all
    }

    fn compose_files(&self, file: File<'_>, context: &Context<'_>) -> Vec<String> {
        let depth = Path::new(self.project.path).components().count();
        let root = file.path.ancestors().nth(depth).unwrap_or(Path::new(""));
        let named = |p: &Path| p.file_name().and_then(|n| n.to_str()).is_some_and(compose::is_compose_name);
        let relative = |p: &Path| {
            let parts = p.strip_prefix(root).ok()?.components().map(|c| c.as_os_str().to_str());
            Some(parts.collect::<Option<Vec<_>>>()?.join("/"))
        };
        let mut paths: Vec<String> = (context.files)(&named).iter().filter_map(|p| relative(p)).collect();
        if file.format == Format::Yaml {
            paths.push(self.project.path.to_owned());
        }
        paths.sort();
        paths.dedup();
        paths
    }
}

/// The places of the stage at `offset`, those that declare it only when `declaration`.
pub fn references(file: File<'_>, offset: usize, context: &Context<'_>, declaration: bool) -> Vec<Target> {
    at(file, offset, context).map(|s| s.places(file, context, declaration)).unwrap_or_default()
}

pub fn renamable(file: File<'_>, offset: usize, context: &Context<'_>) -> Option<Span> {
    at(file, offset, context).map(|s| s.here)
}

pub fn renamed(file: File<'_>, offset: usize, name: &str, context: &Context<'_>) -> Vec<Change> {
    let Some(stage) = at(file, offset, context) else { return Vec::new() };
    let declared = stage.names.declared.first().map_or(0, |d| d.start);
    if stage.names.name == name || !Dockerfile::new(&stage.text).can_rename(declared, name) {
        return Vec::new();
    }
    let places = stage.places(file, context, true).into_iter();
    places.map(|target| Change { target, text: name.to_owned() }).collect()
}
