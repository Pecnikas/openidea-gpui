//! Code intelligence for Dockerfiles, without a language server: problems, completion, descriptions and navigation.
//! Pure functions of the text; the build context is read through [`Files`].

mod advice;
mod check;
mod complete;
mod context;
mod disk;
mod expand;
mod model;
mod navigate;
mod parse;
mod skip;
mod spec;

pub use check::{Fix, Problem, Severity};
pub use complete::{Completion, Item, ItemKind};
pub use context::{Entry, Files, Project, join, parent};
pub use disk::DiskFiles;
pub use navigate::{Name, Target};
pub use parse::{Kind, Span};
pub use spec::closest;

/// Whether the build takes the argument without an `ARG`.
pub fn is_known_arg(name: &str) -> bool {
    spec::is_proxy_arg(name)
        || spec::platform_arg(name).is_some()
        || name.starts_with("BUILDKIT_")
        || name == "SOURCE_DATE_EPOCH"
}

/// A parsed Dockerfile.
pub struct Dockerfile {
    doc: parse::Document,
    model: model::Model,
}

impl Dockerfile {
    pub fn new(text: &str) -> Self {
        let doc = parse::parse(text);
        let model = model::Model::of(&doc);
        Self { doc, model }
    }

    pub fn problems(&self, project: Option<&Project>) -> Vec<Problem> {
        let mut found = check::check(&self.doc, &self.model, project);
        skip::apply(&self.doc, &mut found, false);
        found
    }

    /// Advice on what builds, but could be better.
    pub fn advice(&self) -> Vec<Problem> {
        let mut found = advice::advise(&self.doc, &self.model);
        skip::apply(&self.doc, &mut found, true);
        found
    }

    /// What can be written at byte `at`.
    pub fn complete(&self, at: usize, project: Option<&Project>) -> Option<Completion> {
        complete::complete(&self.doc, &self.model, at, project)
    }

    /// The description of what is at byte `at`, in Markdown, and its range.
    pub fn describe(&self, at: usize) -> Option<(Span, String)> {
        navigate::describe(&self.doc, &self.model, at)
    }

    /// Where what is at byte `at` is declared, and its range.
    pub fn definition(&self, at: usize, project: Option<&Project>) -> Option<(Span, Vec<Target>)> {
        navigate::definition(&self.doc, &self.model, at, project)
    }

    /// The range of the name at byte `at`, and every place it stands for the same thing.
    pub fn occurrences(&self, at: usize) -> Option<(Span, Vec<Span>)> {
        navigate::occurrences(&self.doc, &self.model, at)
    }

    /// Every stage and variable the file names.
    pub fn names(&self) -> Vec<Name> {
        navigate::names(&self.doc, &self.model)
    }

    /// Whether the stage or variable at byte `at` can be called `name`.
    pub fn can_rename(&self, at: usize, name: &str) -> bool {
        navigate::can_rename(&self.doc, &self.model, at, name)
    }

    pub fn stage_count(&self) -> usize {
        self.model.stages.len()
    }

    /// The names of the stages, with their places.
    pub fn stages(&self) -> impl Iterator<Item = (&str, &Span)> {
        self.model.stages.iter().filter_map(|s| Some((s.name.as_deref()?, s.name_at.as_ref()?)))
    }

    /// The arguments a build can set, with their places.
    pub fn args(&self) -> impl Iterator<Item = (&str, &Span)> {
        let args = self.model.decls.iter().filter(|d| d.kind == model::VarKind::Arg);
        args.map(|d| (d.name.as_str(), &d.at))
    }
}
