//! Files with one path pattern per line: `.gitignore`, `.dockerignore` and `CODEOWNERS`. Their problems, paths to
//! complete, and the files a rule takes.

use crate::complete::escape;
use crate::path_rules::{self, Host, Kind, Rules};
use crate::value::Span;
use crate::{Context, Entry, File, Fix, Format, Item, ItemKind, Problem, Severity, Target, target_in};
use ide_docker::dockerfile::{join, parent};
use ide_docker::dockerignore;
use std::path::Path;

/// Entries of the project looked at for one rule.
const MAX_LOOKED_AT: usize = 20_000;
/// Files Go to Declaration offers.
const MAX_TARGETS: usize = 100;
/// Files a description names.
const MAX_SHOWN: usize = 8;

/// Which rules an ignore file follows; `None` for the few with rules of their own.
pub fn format(path: &Path) -> Option<Format> {
    let name = path.file_name()?.to_str()?;
    if name.ends_with(".dockerignore") || name.ends_with(".containerignore") {
        return Some(Format::Dockerignore);
    }
    let own = [".hgignore", ".helmignore", ".bzrignore", ".vscodeignore", ".slugignore"];
    (!own.contains(&name)).then_some(Format::Ignore)
}

fn kind(format: Format, text: &str, context: &Context<'_>) -> Kind {
    if format != Format::CodeOwners {
        return Kind::Ignore;
    }
    let Some(project) = &context.project else { return Kind::Owners(path_rules::host(text)) };
    // Each reads its own folder only.
    Kind::Owners(match parent(project.path).rsplit('/').next() {
        Some(".github") => Host::GitHub,
        Some(".gitlab") => Host::GitLab,
        _ if project.files.entry(&join(base(format, project.path), ".gitlab-ci.yml")) == Some(Entry::File) => {
            Host::GitLab
        }
        _ => path_rules::host(text),
    })
}

/// The folder the patterns start from.
fn base(format: Format, path: &str) -> &str {
    let folder = parent(path);
    match folder.rsplit('/').next() {
        Some(".github" | ".gitlab" | "docs") if format == Format::CodeOwners => parent(folder),
        _ => folder,
    }
}

/// The indexed files below `base`, from there.
fn indexed(format: Format, context: &Context<'_>) -> Option<Vec<String>> {
    let base = base(format, context.project?.path);
    let files = (context.indexed)()?;
    if base == "." {
        return Some(files);
    }
    let below = files.iter().filter_map(|f| f.strip_prefix(base)?.strip_prefix('/'));
    Some(below.map(str::to_owned).collect())
}

/// Rules that take no file: the owners of a path that moved. An ignore file has rules for files yet to come.
fn unmatched(rules: &Rules, context: &Context<'_>) -> Vec<Problem> {
    let (Some(files), Some(project)) = (indexed(Format::CodeOwners, context), context.project) else {
        return Vec::new();
    };
    if files.is_empty() {
        return Vec::new();
    }
    let base = base(Format::CodeOwners, project.path);
    let unmatched = rules.unmatched(&files, context.cancelled).into_iter().filter(|r| {
        // The index leaves out some folders.
        r.literal().is_none_or(|p| project.files.entry(&join(base, p)).is_none())
    });
    unmatched.map(|r| Problem::warning(r.at.clone(), "No file matches this path", "unmatched-rule")).collect()
}

fn convert(of: &path_rules::Problem) -> Problem {
    let severity = match of.severity {
        path_rules::Severity::Error => Severity::Error,
        path_rules::Severity::Warning => Severity::Warning,
        path_rules::Severity::Weak => Severity::Hint,
    };
    Problem { span: of.at.clone(), severity, message: of.message.clone(), code: of.code, deprecated: false }
}

pub fn check(format: Format, text: &str, context: &Context<'_>) -> Vec<Problem> {
    let rules = path_rules::parse(kind(format, text, context), text);
    let mut found: Vec<Problem> = rules.problems().iter().map(convert).collect();
    if format == Format::CodeOwners {
        let more = unmatched(&rules, context).into_iter().filter(|p| found.iter().all(|f| f.span != p.span));
        let more: Vec<Problem> = more.collect();
        found.extend(more);
        found.sort_by_key(|p| p.span.start);
    }
    found
}

pub fn fixes(format: Format, text: &str, context: &Context<'_>) -> Vec<Fix> {
    let problems = path_rules::parse(kind(format, text, context), text).problems().into_iter();
    let fix = |p: path_rules::Problem| {
        let (title, new) = p.fix?;
        let mut span = p.at.clone();
        if p.code == "useless-rule" {
            // The line goes with its rule.
            span.start = text[..span.start].rfind('\n').map_or(0, |i| i + 1);
            span.end = text[span.end..].find('\n').map_or(text.len(), |i| span.end + i + 1);
        }
        Some(Fix { title, problem: p.at, code: p.code, span, text: new })
    };
    problems.filter_map(fix).collect()
}

pub fn complete(format: Format, text: &str, offset: usize, context: &Context<'_>) -> Vec<Item> {
    let item = |label: String, insert: &str, kind, replace: &Span| Item {
        label,
        kind,
        detail: None,
        documentation: None,
        insert: escape(insert),
        replace: replace.clone(),
        deprecated: false,
        required: false,
    };
    if format == Format::CodeOwners
        && let Some(at) = path_rules::owner_at(text, offset)
    {
        let own = &text[at.clone()];
        let rules = path_rules::parse(kind(format, text, context), text);
        let owners = rules.owners().into_iter().filter(|o| *o != own || text.matches(own).count() > 1);
        return owners.map(|o| item(o.to_owned(), o, ItemKind::Value, &at)).collect();
    }
    let kind = kind(format, text, context);
    let (Some(project), Some((folder, at))) = (context.project, path_rules::path_at(kind, text, offset)) else {
        return Vec::new();
    };
    let mut names = project.files.list(&join(base(format, project.path), &folder));
    names.retain(|(name, _)| name != ".git");
    names.sort_by(|a, b| (a.1 == Entry::File, &a.0).cmp(&(b.1 == Entry::File, &b.0)));
    let slash = text[at.end..].starts_with('/');
    let items = names.into_iter().map(|(name, entry)| {
        let quoted = name.replace(' ', "\\ ");
        let insert = if entry == Entry::Folder && !slash { format!("{quoted}/") } else { quoted };
        item(name, &insert, ItemKind::File, &at)
    });
    items.collect()
}

/// What a rule takes: files and folders from the project's root, and whether everything was looked at.
struct Taken {
    entries: Vec<(String, Entry)>,
    all: bool,
    /// Whether `!` rules can have left files out.
    exclusions: bool,
}

/// The rule at `offset`: its place, and what it takes.
fn taken(format: Format, text: &str, offset: usize, context: &Context<'_>, limit: usize) -> Option<(Span, Taken)> {
    let project = context.project?;
    let base = base(format, project.path);
    if format == Format::Dockerignore {
        let ignore = dockerignore::parse(text);
        let rule = ignore.rules.iter().find(|r| r.at.start <= offset && offset <= r.at.end)?;
        return Some((rule.at.clone(), walk(context, base, limit, &|path, _| rule.matches(path))));
    }
    let rules = path_rules::parse(kind(format, text, context), text);
    let rule = rules.rule_at(offset)?;
    let exclusions = rules.has_exclusions(rule);
    let found = match indexed(format, context).filter(|_| format == Format::CodeOwners) {
        Some(files) => {
            let mut found = files.iter().filter(|f| rules.takes(rule, f)).map(|f| (join(base, f), Entry::File));
            let entries = found.by_ref().take(limit).collect();
            Taken { entries, all: found.next().is_none(), exclusions }
        }
        // A folder can be excluded in part: its files are looked at one by one.
        None if exclusions => {
            let found = walk(context, base, limit, &|path, folder| !folder && rules.takes(rule, path));
            Taken { exclusions, ..found }
        }
        None => walk(context, base, limit, &|path, folder| rule.is_match(path, folder)),
    };
    Some((rule.at.clone(), found))
}

/// The entries below `base` that match; what is in a matching folder goes with it.
fn walk(context: &Context<'_>, base: &str, limit: usize, matches: &dyn Fn(&str, bool) -> bool) -> Taken {
    let mut taken = Taken { entries: Vec::new(), all: true, exclusions: false };
    let Some(project) = context.project else { return taken };
    let mut folders = std::collections::VecDeque::from([String::new()]);
    let mut seen = 0;
    while let Some(folder) = folders.pop_front() {
        if (context.cancelled)() {
            break;
        }
        let mut names = project.files.list(&join(base, &folder));
        names.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, entry) in names.into_iter().filter(|(n, _)| n != ".git") {
            seen += 1;
            if seen > MAX_LOOKED_AT || taken.entries.len() == limit {
                taken.all = false;
                return taken;
            }
            let path = if folder.is_empty() { name } else { format!("{folder}/{name}") };
            if matches(&path, entry == Entry::Folder) {
                taken.entries.push((join(base, &path), entry));
            } else if entry == Entry::Folder {
                folders.push_back(path);
            }
        }
    }
    taken
}

/// What the rule at `offset` takes.
pub fn hover(format: Format, text: &str, offset: usize, context: &Context<'_>) -> Option<(Span, String)> {
    let (at, found) = taken(format, text, offset, context, 1000)?;
    if found.entries.is_empty() {
        let message = match (found.all, found.exclusions) {
            (true, false) => "Nothing in the project matches",
            (true, true) => "Nothing in the project matches, apart from files that `!` excludes",
            (false, _) => "Nothing found among the first files",
        };
        return Some((at, message.into()));
    }
    let count = found.entries.len();
    let more = if found.all { "" } else { " or more" };
    let what = match count {
        1 if found.all => "Matches 1 path:".to_owned(),
        _ => format!("Matches {count}{more} paths:"),
    };
    let shown = found.entries.iter().take(MAX_SHOWN);
    let shown = shown.map(|(p, e)| format!("- `{p}{}`", if *e == Entry::Folder { "/" } else { "" }));
    let rest = if count > MAX_SHOWN { "\n- …" } else { "" };
    Some((at, format!("{what}\n\n{}{rest}", shown.collect::<Vec<_>>().join("\n"))))
}

/// The files the rule at `offset` takes.
pub fn definition(file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Target> {
    let Some(project) = &context.project else { return Vec::new() };
    let Some((_, found)) = taken(file.format, file.text, offset, context, MAX_TARGETS) else { return Vec::new() };
    let files = found.entries.into_iter().filter(|(_, e)| *e == Entry::File);
    files.map(|(path, _)| target_in(file, project, &path, 0..0)).collect()
}
