//! The build context of a Dockerfile: which folder it is, whether the sources of `COPY` and `ADD` are there, and whether
//! `.dockerignore` lets them in.

use super::check::{Checker, Severity};
use super::model::Model;
use super::navigate::Target;
use super::parse::{Document, Kind, Span};
use super::spec;
use crate::dockerignore::{self, Glob, Ignore};

/// Entries of a folder looked at for a pattern; a bigger folder counts as having a match.
const MAX_ENTRIES: usize = 5_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    File,
    Folder,
}

/// The project's files. Paths are from its root, with `/`; the root is `.`.
pub trait Files {
    fn entry(&self, path: &str) -> Option<Entry>;
    /// The names in a folder.
    fn list(&self, folder: &str) -> Vec<(String, Entry)>;
    fn read(&self, path: &str) -> Option<String>;
    /// Whether Git ignores `path`: a missing one is made by a build.
    fn generated(&self, path: &str) -> bool;
}

/// Where a Dockerfile lives.
#[derive(Clone, Copy)]
pub struct Project<'a> {
    pub files: &'a dyn Files,
    /// The Dockerfile.
    pub path: &'a str,
    /// The build contexts Compose files and run configurations give it; when empty, the likeliest folder is taken.
    pub contexts: &'a [String],
}

/// A path of the build context in `COPY` or `ADD`.
#[derive(Clone, Debug)]
pub struct Source {
    /// In the source.
    pub at: Span,
    /// From the context's root, clean.
    pub path: String,
    /// Starts above the context: `../x`.
    pub outside: bool,
    /// Holds `*`, `?` or `[`.
    pub pattern: bool,
    pub instruction: usize,
}

/// A URL or a Git repository, which `ADD` downloads.
pub fn is_remote(source: &str) -> bool {
    let source = source.trim_start_matches(['"', '\'']);
    ["http://", "https://", "git://", "ssh://", "git@"].iter().any(|p| source.starts_with(p))
}

/// The local sources of `COPY` and `ADD` whose paths can be told.
pub fn sources(doc: &Document, model: &Model) -> Vec<Source> {
    let mut found = Vec::new();
    for (i, ins) in doc.instructions.iter().enumerate() {
        if !(ins.is(Kind::Copy) && ins.flag("from").is_none() || ins.is(Kind::Add)) || ins.words.len() < 2 {
            continue;
        }
        // `--form=build` may have been meant to say that the files come from elsewhere.
        if ins.flags.iter().any(|f| ins.kind.is_some_and(|k| spec::flags(k).iter().all(|s| s.name != f.name))) {
            continue;
        }
        for word in &ins.words[..ins.words.len() - 1] {
            if ins.heredocs.iter().any(|h| h.at == word.at) || is_remote(&word.text) {
                continue;
            }
            // A value from `ARG` can be another one in a real build.
            let Some((text, true)) = model.resolve(doc, &word.text, i) else { continue };
            if is_remote(&text) || text.is_empty() {
                continue;
            }
            let text = if doc.escape == '`' { text.replace('\\', "/") } else { text };
            let relative = dockerignore::clean(text.trim_start_matches('/'));
            let path = dockerignore::clean(&format!("/{relative}"));
            found.push(Source {
                at: ins.at(&word.at),
                pattern: path.contains(['*', '?', '[']),
                outside: relative.starts_with(".."),
                path: if path == "/" { ".".into() } else { path[1..].to_owned() },
                instruction: i,
            });
        }
    }
    found
}

pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or(".", |(folder, _)| folder)
}

pub fn join(folder: &str, path: &str) -> String {
    dockerignore::clean(&format!("{folder}/{path}"))
}

impl Project<'_> {
    /// The folders the build can run in, likeliest first.
    fn candidates(&self) -> Vec<String> {
        if !self.contexts.is_empty() {
            return self.contexts.to_vec();
        }
        let mut folder = parent(self.path);
        let mut all = vec![folder.to_owned()];
        while folder != "." {
            folder = parent(folder);
            all.push(folder.to_owned());
        }
        all
    }

    /// The context that has the most of the Dockerfile's sources.
    pub fn context(&self, sources: &[Source]) -> String {
        let mut best = (0, String::new());
        for (i, folder) in self.candidates().into_iter().enumerate() {
            let score = sources.iter().filter(|s| s.path != "." && !self.matching(&folder, s).is_empty()).count();
            if i == 0 || score > best.0 {
                best = (score, folder);
            }
        }
        best.1
    }

    /// What a source takes from `context`: paths from the context's root.
    fn matching(&self, context: &str, source: &Source) -> Vec<(String, Entry)> {
        if !source.pattern {
            let entry = self.files.entry(&join(context, &source.path));
            return entry.map(|e| (source.path.clone(), e)).into_iter().collect();
        }
        let mut found = vec![(".".to_owned(), Entry::Folder)];
        for part in source.path.split('/') {
            let literal = !part.contains(['*', '?', '[']);
            let glob = Glob::new(&part.replace("**", "*"));
            let mut next = Vec::new();
            for (folder, _) in found.iter().filter(|(_, e)| *e == Entry::Folder) {
                if literal {
                    let path = join(folder, part);
                    next.extend(self.files.entry(&join(context, &path)).map(|e| (path, e)));
                    continue;
                }
                let names = self.files.list(&join(context, folder));
                let hits = names.into_iter().filter(|(n, _)| glob.as_ref().is_none_or(|g| g.matches(n)));
                next.extend(hits.map(|(n, e)| (join(folder, &n), e)));
                if next.len() > MAX_ENTRIES {
                    return next;
                }
            }
            found = next;
        }
        found
    }

    /// The ignore file the build uses, with its path: the one named after the Dockerfile wins over the context's.
    pub fn ignore(&self, context: &str) -> Option<(String, Ignore)> {
        let podman = self.path.rsplit('/').next().is_some_and(|n| n.starts_with("Containerfile"));
        let mut names = vec![format!("{}.dockerignore", self.path)];
        names.extend(podman.then(|| join(context, ".containerignore")));
        names.push(join(context, ".dockerignore"));
        names.into_iter().find_map(|name| Some((name.clone(), dockerignore::parse(&self.files.read(&name)?))))
    }

    /// The names in `folder` of the context, for completion; `true` for those the ignore file keeps out.
    pub fn list(&self, context: &str, folder: &str) -> Vec<(String, Entry, bool)> {
        let ignore = self.ignore(context);
        let excluded = |name: &str, entry: Entry| {
            let path = join(folder, name);
            ignore.as_ref().is_some_and(|(_, i)| i.excluded(&path, entry == Entry::Folder).is_some())
        };
        let names = self.files.list(&join(context, folder));
        names.into_iter().map(|(name, entry)| (name.clone(), entry, excluded(&name, entry))).collect()
    }

    /// The file a source names; a folder cannot be opened.
    pub fn target(&self, context: &str, source: &Source) -> Option<Target> {
        let (path, _) = self.matching(context, source).into_iter().find(|(_, e)| *e == Entry::File)?;
        Some(Target { path: Some(join(context, &path)), at: 0..0 })
    }

    /// The rule that keeps all of a source out of the build: its file and place.
    pub fn ignored_by(&self, context: &str, source: &Source) -> Option<(String, Span)> {
        let (file, ignore) = self.ignore(context)?;
        let found = self.matching(context, source);
        let rules: Option<Vec<_>> = found.iter().map(|(p, e)| ignore.excluded(p, *e == Entry::Folder)).collect();
        Some((file, rules?.first()?.at.clone()))
    }
}

pub(super) fn check(checker: &mut Checker, project: &Project) {
    let sources = sources(checker.doc, checker.model);
    if sources.is_empty() {
        return;
    }
    let context = project.context(&sources);
    let ignore = project.ignore(&context);
    let candidates = project.candidates();
    let place = if context == "." { "the project folder".to_owned() } else { format!("`{context}`") };
    for source in &sources {
        let at = source.at.clone();
        if source.outside {
            let message = format!("`..` cannot leave the build context, so Docker looks for `{}` in it", source.path);
            checker.add(at, Severity::Warning, "outside-context", message);
            continue;
        }
        let found = project.matching(&context, source);
        if found.is_empty() {
            let elsewhere = candidates.iter().any(|c| *c != context && !project.matching(c, source).is_empty());
            let generated = project.files.generated(&join(&context, &source.path));
            if elsewhere || generated {
                continue;
            }
            if source.pattern {
                let message = format!("Nothing in {place} matches `{}`", source.path);
                checker.add(at, Severity::Weak, "missing-source", message);
            } else {
                let message = format!("There is no `{}` in the build context, {place}", source.path);
                checker.add(at, Severity::Warning, "missing-source", message);
            }
            continue;
        }
        let Some((file, ignore)) = &ignore else { continue };
        let rules: Option<Vec<_>> = found.iter().map(|(p, e)| ignore.excluded(p, *e == Entry::Folder)).collect();
        if let Some(rule) = rules.as_ref().and_then(|r| r.first()) {
            let name = file.rsplit('/').next().unwrap_or(file);
            let message = format!("`{}` is kept out of the build by `{}` in `{name}`", source.path, rule.pattern);
            checker.add(at, Severity::Warning, "ignored-source", message).cause = Some((file.clone(), rule.at.clone()));
        }
    }
}
