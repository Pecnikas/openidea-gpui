//! Dockerfiles and `.dockerignore`: what [`ide_docker`] finds, in the terms of this crate.

use crate::complete::escape;
use crate::names::Names;
use crate::value::Span;
use crate::{Context, File, Fix, Item, ItemKind, Problem, Severity, Target, target_in};
use ide_docker::dockerfile::{self, Dockerfile, Files, Project, parent};
use ide_docker::dockerignore;

pub(crate) fn problem(of: dockerfile::Problem) -> Problem {
    let severity = match of.severity {
        dockerfile::Severity::Error => Severity::Error,
        dockerfile::Severity::Warning => Severity::Warning,
        dockerfile::Severity::Weak => Severity::Hint,
    };
    Problem {
        span: of.at,
        severity,
        message: of.message,
        code: of.code,
        deprecated: of.code == "deprecated-maintainer",
    }
}

pub(crate) fn fix(of: dockerfile::Problem) -> Option<Fix> {
    let fix = of.fix?;
    Some(Fix { title: fix.title, problem: of.at, code: of.code, span: fix.at, text: fix.text })
}

pub fn check(text: &str, context: &Context<'_>) -> Vec<Problem> {
    Dockerfile::new(text).problems(context.project.as_ref()).into_iter().map(problem).collect()
}

pub fn advice(text: &str) -> Vec<Problem> {
    Dockerfile::new(text).advice().into_iter().map(problem).collect()
}

pub fn fixes(text: &str, context: &Context<'_>) -> Vec<Fix> {
    let file = Dockerfile::new(text);
    file.problems(context.project.as_ref()).into_iter().chain(file.advice()).filter_map(fix).collect()
}

pub fn complete(text: &str, offset: usize, context: &Context<'_>) -> Vec<Item> {
    let Some(found) = Dockerfile::new(text).complete(offset, context.project.as_ref()) else { return Vec::new() };
    let item = |i: dockerfile::Item| Item {
        label: i.label,
        kind: match i.kind {
            dockerfile::ItemKind::Keyword => ItemKind::Keyword,
            dockerfile::ItemKind::Flag => ItemKind::Property,
            dockerfile::ItemKind::Value | dockerfile::ItemKind::Stage => ItemKind::Value,
            dockerfile::ItemKind::Variable => ItemKind::Variable,
            dockerfile::ItemKind::File | dockerfile::ItemKind::Folder => ItemKind::File,
        },
        detail: Some(i.detail).filter(|d| !d.is_empty()),
        documentation: None,
        insert: escape(&i.insert),
        replace: found.at.clone(),
        deprecated: false,
        required: false,
    };
    found.items.into_iter().map(item).collect()
}

pub fn hover(text: &str, offset: usize) -> Option<(Span, String)> {
    Dockerfile::new(text).describe(offset)
}

pub fn definition(file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Target> {
    let found = Dockerfile::new(file.text).definition(offset, context.project.as_ref());
    let targets = found.into_iter().flat_map(|(_, targets)| targets);
    let target = |t: dockerfile::Target| match (t.path, &context.project) {
        (Some(path), Some(project)) => target_in(file, project, &path, t.at),
        _ => Target { file: None, span: t.at },
    };
    targets.map(target).collect()
}

pub fn names(text: &str) -> Vec<Names> {
    let names = Dockerfile::new(text).names().into_iter();
    names.map(|n| Names { name: n.name, kind: n.kind, declared: n.declared, used: n.used }).collect()
}

/// The files and the folder an ignore file is for.
fn context_of<'a>(project: &Project<'a>) -> (&'a dyn Files, &'a str) {
    (project.files, parent(project.path))
}

fn ignore_found(text: &str, context: &Context<'_>) -> Vec<dockerfile::Problem> {
    // `web.Dockerfile.dockerignore` may be for a context somewhere above.
    let common = |p: &&Project<'_>| p.path.rsplit('/').next() == Some(".dockerignore");
    dockerignore::check(text, context.project.as_ref().filter(common).map(context_of))
}

pub fn check_ignore(text: &str, context: &Context<'_>) -> Vec<Problem> {
    ignore_found(text, context).into_iter().map(problem).collect()
}

pub fn ignore_fixes(text: &str, context: &Context<'_>) -> Vec<Fix> {
    ignore_found(text, context).into_iter().filter_map(fix).collect()
}
