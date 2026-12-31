//! pip's requirements files: mistakes in a requirement (PEP 508) or an option, packages listed twice, versions that
//! can't be met together with the files included by `-r` and `-c`, and the way to those files. Whether a package is
//! installed is not asked here.

mod lines;
#[cfg(test)]
mod tests;

use crate::suggest::closest;
use crate::support::{Support, Target};
use crate::{Context, File, Item, ItemKind, Problem, Span};
use lines::{Entry, Requirement, entries};
use pep440_rs::release_specifiers_to_ranges;
use pep508_rs::VersionOrUrl;
use std::path::{Component, Path, PathBuf};

/// The text of a file, an open document's included; `None` when there is no such file.
pub type Read<'a> = dyn Fn(&Path) -> Option<String> + 'a;

/// Whether pip reads the file: `requirements*.txt`, `dev-requirements.txt`, a `.txt` in a `requirements` folder, and the
/// constraints and pip-tools sources that are named alike.
pub fn is_requirements(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let Some(stem) = name.strip_suffix(".txt").or_else(|| name.strip_suffix(".in")) else { return false };
    in_name(stem) || path.parent().and_then(Path::file_name).is_some_and(|d| d == "requirements")
}

/// Whether the name of a file says that it is pip's, whatever folder it is in.
fn in_name(stem: &str) -> bool {
    ["requirements", "constraints"].iter().any(|word| {
        stem.match_indices(word).any(|(at, _)| {
            let after = &stem[at + word.len()..];
            (at == 0 || stem[..at].ends_with(['-', '_', '.'])) && !after.starts_with(char::is_alphanumeric)
        })
    })
}

/// Requirements and constraints files, which are plain text to the editor.
pub struct Requirements;

impl Support for Requirements {
    fn name(&self) -> &'static str {
        "pip"
    }

    fn applies(&self, path: &Path) -> bool {
        is_requirements(path)
    }

    fn check(&self, file: File<'_>, context: &Context<'_>) -> Vec<Problem> {
        check(file.path, file.text, context.read)
    }

    fn complete(&self, file: File<'_>, offset: usize, _: &Context<'_>) -> Vec<Item> {
        complete(file.text, offset)
    }

    fn triggers(&self) -> &'static [&'static str] {
        &["-", ";"]
    }

    fn hover(&self, file: File<'_>, offset: usize, _: &Context<'_>) -> Option<(Span, String)> {
        hover(file.text, offset)
    }

    fn definition(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Target> {
        let found = definition(file.path, file.text, offset, context.read);
        found.map(|(_, path)| Target { file: Some((path, String::new())), span: 0..0 }).into_iter().collect()
    }

    fn reads_others(&self) -> bool {
        true
    }

    fn changed(&self, path: &Path) -> bool {
        path.extension().is_some_and(|e| e == "txt" || e == "in")
    }
}

/// More included files are not read.
const MAX_FILES: usize = 50;

struct PipOption {
    names: &'static [&'static str],
    /// What it takes, if anything.
    value: Option<&'static str>,
    about: &'static str,
}

const fn option(names: &'static [&'static str], value: Option<&'static str>, about: &'static str) -> PipOption {
    PipOption { names, value, about }
}

/// The options a line can start with.
const OPTIONS: &[PipOption] = &[
    option(&["-r", "--requirement"], Some("file"), "Include the requirements of another file."),
    option(&["-c", "--constraint"], Some("file"), "Limit versions by another file, without installing what it lists."),
    option(&["-e", "--editable"], Some("path or URL"), "Install a project in development mode."),
    option(&["-i", "--index-url", "--pypi-url"], Some("URL"), "The package index, instead of pypi.org."),
    option(&["--extra-index-url"], Some("URL"), "One more package index."),
    option(&["--no-index"], None, "Don't use a package index, only `--find-links`."),
    option(&["-f", "--find-links"], Some("path or URL"), "Look for archives in a folder or on a page."),
    option(&["--no-binary"], Some("packages"), "Don't use wheels for these packages, `:all:` or `:none:`."),
    option(&["--only-binary"], Some("packages"), "Don't build these packages from source, `:all:` or `:none:`."),
    option(&["--prefer-binary"], None, "Prefer an older wheel to a newer source archive."),
    option(&["--require-hashes"], None, "Every requirement needs a `--hash`."),
    option(&["--pre"], None, "Also install pre-releases and development versions."),
    option(&["--trusted-host"], Some("host"), "Don't check the certificate of this host."),
    option(&["--use-feature"], Some("feature"), "Enable a new feature of pip."),
];

/// The options a requirement can end with.
const OWN_OPTIONS: &[&str] = &["--hash", "--config-settings", "--config-setting", "-C", "--global-option"];

/// The variables a marker can ask for.
const MARKERS: &[(&str, &str)] = &[
    ("python_version", "'3.12'"),
    ("python_full_version", "'3.12.1'"),
    ("sys_platform", "'linux', 'darwin', 'win32'"),
    ("platform_system", "'Linux', 'Darwin', 'Windows'"),
    ("platform_machine", "'x86_64', 'arm64'"),
    ("os_name", "'posix', 'nt'"),
    ("platform_python_implementation", "'CPython', 'PyPy'"),
    ("implementation_name", "'cpython', 'pypy'"),
    ("implementation_version", "'3.12.1'"),
    ("platform_release", "'6.8.0'"),
    ("platform_version", "'#1 SMP …'"),
    ("extra", "'test'"),
];

fn clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// The file an option names; `None` for a URL or a path with an environment variable.
fn beside(file: &Path, name: &str) -> Option<PathBuf> {
    let known = !name.contains("://") && !name.contains("${");
    known.then(|| clean(&file.parent().unwrap_or(Path::new("")).join(name)))
}

/// A requirement and the file it is in.
struct Listed {
    path: PathBuf,
    line: usize,
    /// In a file included by `-c`: it limits a version and installs nothing.
    limits: bool,
    requirement: Box<Requirement>,
}

pub fn check(path: &Path, text: &str, read: &Read<'_>) -> Vec<Problem> {
    let path = clean(path);
    let (own, mut problems) = entries(text);
    // A `requirements` folder can also hold what a project has to do, in words.
    let known = path.file_stem().and_then(|s| s.to_str()).is_some_and(in_name);
    if !known && problems.len() > own.len() {
        return Vec::new();
    }
    let line = |at: usize| text[..at].matches('\n').count() + 1;
    let mut listed = Vec::new();
    for entry in &own {
        match entry {
            Entry::Requirement(requirement) => listed.push(Listed {
                path: path.clone(),
                line: line(requirement.span.start),
                limits: false,
                requirement: requirement.clone(),
            }),
            Entry::Include { name, span, limits } => {
                let Some(target) = beside(&path, name) else { continue };
                let mut way = vec![path.clone()];
                if target == path {
                    problems.push(Problem::error(span.clone(), "This file includes itself.", "circular-include"));
                } else if !include(&target, *limits, read, &mut way, &mut listed) {
                    let message = format!("Could not find {name}.");
                    problems.push(Problem::error(span.clone(), message, "missing-file"));
                } else if way.contains(&PathBuf::new()) {
                    let message = format!("{name} includes this file again.");
                    problems.push(Problem::error(span.clone(), message, "circular-include"));
                }
            }
        }
    }
    let includes = own.iter().filter(|e| matches!(e, Entry::Include { .. })).count();
    if includes > 0 {
        // What is included first is met first: an entry of this file is compared with all of them.
        listed.sort_by_key(|l| l.path != path);
    }
    let (own_listed, others): (Vec<Listed>, Vec<Listed>) = listed.into_iter().partition(|l| l.path == path);
    for (i, one) in own_listed.iter().enumerate() {
        problems.extend(against(one, own_listed[..i].iter().rev().chain(&others)));
    }
    problems.extend(hashes(&own_listed));
    problems.sort_by_key(|p| (p.span.start, p.span.end));
    problems
}

/// Adds the requirements of `path` and of what it includes; whether there is such a file. A file that leads back to the
/// first of `way` leaves an empty path there.
fn include(path: &Path, limits: bool, read: &Read<'_>, way: &mut Vec<PathBuf>, out: &mut Vec<Listed>) -> bool {
    if way.iter().any(|p| p == path) || way.len() > MAX_FILES {
        if way[0] == path {
            way.push(PathBuf::new());
        }
        return true;
    }
    let Some(text) = read(path) else { return false };
    way.push(path.to_owned());
    let line = |at: usize| text[..at].matches('\n').count() + 1;
    for entry in entries(&text).0 {
        match entry {
            Entry::Requirement(requirement) => {
                out.push(Listed { path: path.to_owned(), line: line(requirement.span.start), limits, requirement });
            }
            Entry::Include { name, limits: more, .. } => {
                if let Some(target) = beside(path, &name) {
                    include(&target, limits || more, read, way, out);
                }
            }
        }
    }
    true
}

/// What is wrong with a requirement beside others of the same package: versions no release has, or nothing new.
fn against<'l>(one: &Listed, others: impl Iterator<Item = &'l Listed>) -> Option<Problem> {
    let own = &one.requirement.parsed;
    let mut again = None;
    for other in others.filter(|o| o.requirement.parsed.name == own.name) {
        let parsed = &other.requirement.parsed;
        // On another platform or version of Python it is another requirement.
        if own.marker.is_disjoint(&parsed.marker) {
            continue;
        }
        let place = if other.path == one.path {
            format!("on line {}", other.line)
        } else {
            format!("in {}", other.path.file_name().unwrap_or_default().to_string_lossy())
        };
        let written = &other.requirement.text;
        let (a, b) = (own.version_or_url.as_ref(), parsed.version_or_url.as_ref());
        let clash = match (a, b) {
            (Some(VersionOrUrl::VersionSpecifier(a)), Some(VersionOrUrl::VersionSpecifier(b))) => {
                let (a, b) = (release_specifiers_to_ranges(a.clone()), release_specifiers_to_ranges(b.clone()));
                a.intersection(&b).is_empty()
            }
            (Some(VersionOrUrl::Url(a)), Some(VersionOrUrl::Url(b))) => a != b && !other.limits,
            _ => false,
        };
        if clash {
            let what = if other.limits { "the constraint " } else { "" };
            let message = format!("No version of {} fits both this and {what}{written} {place}.", own.name);
            return Some(Problem::error(one.requirement.span.clone(), message, "version-conflict"));
        }
        // Extras can be asked for apart from the package.
        if !other.limits && own.extras == parsed.extras && again.is_none() && other.path == one.path {
            let message = format!("{} is already listed {place}: {written}.", own.name);
            again = Some(Problem::warning(one.requirement.span.clone(), message, "duplicate-package"));
        }
    }
    again
}

/// pip refuses a file in which only some requirements have a hash, and one without a version to check it with.
fn hashes(listed: &[Listed]) -> Vec<Problem> {
    if !listed.iter().any(|l| l.requirement.hashed) {
        return Vec::new();
    }
    let missing = listed.iter().filter_map(|l| {
        let requirement = &l.requirement;
        let pinned = match &requirement.parsed.version_or_url {
            Some(VersionOrUrl::VersionSpecifier(s)) => {
                s.len() == 1
                    && s.iter()
                        .all(|s| matches!(s.operator(), pep440_rs::Operator::Equal | pep440_rs::Operator::ExactEqual))
            }
            Some(VersionOrUrl::Url(_)) => true,
            None => false,
        };
        let message = if !requirement.hashed {
            "Other requirements have a --hash, so pip needs one here too."
        } else if !pinned {
            "With a --hash the version has to be pinned with ==."
        } else {
            return None;
        };
        Some(Problem::error(requirement.span.clone(), message, "hash"))
    });
    missing.collect()
}

/// The file that the `-r` or `-c` at `offset` names, and where it is written.
pub fn definition(path: &Path, text: &str, offset: usize, read: &Read<'_>) -> Option<(Span, PathBuf)> {
    entries(text).0.into_iter().find_map(|entry| match entry {
        Entry::Include { name, span, .. } if span.start <= offset && offset <= span.end => {
            let target = beside(&clean(path), &name)?;
            read(&target).map(|_| (span, target))
        }
        _ => None,
    })
}

/// Options at the start of a line and variables in a marker. Names of packages come from the interpreter.
pub fn complete(text: &str, offset: usize) -> Vec<Item> {
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let before = &text[start..offset];
    if before.trim_start().starts_with('#') || before.contains(" #") {
        return Vec::new();
    }
    let word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    let left = before.chars().rev().take_while(|c| word(*c)).count();
    let right = text[offset..].find(|c| !word(c)).unwrap_or(text.len() - offset);
    let replace = offset - left..offset + right;
    let item = |label: &str, detail: Option<&str>, insert: String, kind: ItemKind| Item {
        label: label.to_owned(),
        kind,
        detail: detail.map(str::to_owned),
        documentation: None,
        insert,
        replace: replace.clone(),
        deprecated: false,
        required: false,
    };
    let (typed, rest) = (&before[before.len() - left..], before[..before.len() - left].trim());
    if rest.is_empty() {
        if !typed.starts_with('-') {
            return Vec::new();
        }
        return OPTIONS
            .iter()
            .filter_map(|o| {
                let name = *o.names.iter().find(|n| n.starts_with("--"))?;
                let insert = if o.value.is_some() { format!("{name} ") } else { name.to_owned() };
                Some(Item { documentation: Some(o.about.to_owned()), ..item(name, o.value, insert, ItemKind::Keyword) })
            })
            .collect();
    }
    let marker = before.split_once(';').map(|(_, marker)| marker[..marker.len() - left].trim_end());
    match marker {
        Some(marker)
            if marker.is_empty() || marker.ends_with(" and") || marker.ends_with(" or") || marker.ends_with('(') =>
        {
            MARKERS
                .iter()
                .map(|(name, values)| item(name, Some(values), format!("{name} "), ItemKind::Variable))
                .collect()
        }
        _ => Vec::new(),
    }
}

/// What an option at `offset` does.
pub fn hover(text: &str, offset: usize) -> Option<(Span, String)> {
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let line = text[start..].lines().next()?;
    let from = start + (line.len() - line.trim_start().len());
    let name = line.trim_start().split([' ', '=', '\t']).next()?;
    let known = OPTIONS.iter().find(|o| o.names.contains(&name))?;
    let span = from..from + name.len();
    let value = known.value.map(|v| format!(" <{v}>")).unwrap_or_default();
    (span.start <= offset && offset <= span.end)
        .then(|| (span, format!("```\n{}{value}\n```\n\n{}", known.names.join(", "), known.about)))
}

/// Whether an option is one a line can start with, and if it takes a value; else what was probably meant.
fn known_option(name: &str) -> Result<bool, Option<&'static str>> {
    match OPTIONS.iter().find(|o| o.names.contains(&name)) {
        Some(option) => Ok(option.value.is_some()),
        None => Err(closest(name, OPTIONS.iter().flat_map(|o| o.names.iter().copied()).filter(|n| n.len() > 2))),
    }
}
