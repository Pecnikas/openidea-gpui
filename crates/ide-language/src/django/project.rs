//! What templates refer to in their project, and the references of a template to it.

use super::library::{self, Library};
use super::template::{Element, Kind, Word, elements, is_closed};
use super::variables::{FORLOOP, Scopes, site};
use super::{TemplateProblem, arguments, tags};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

/// A place in a file: 0-based line, UTF-16 column.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Place {
    pub path: ide_core::IpcPath,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Named {
    pub name: String,
    pub place: Place,
}

/// A URL name with its namespaces, `shop:item`.
/// An argument a URL takes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UrlArgument {
    /// `None` when it is given by its place only.
    pub name: Option<String>,
    /// The regular expression of its values, when it is known.
    pub pattern: Option<String>,
    pub optional: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UrlArguments {
    pub taken: Vec<UrlArgument>,
    /// What the pattern itself gives the view; may be given too.
    pub defaults: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Url {
    pub name: String,
    pub place: Place,
    /// The path it stands for; `None` when it is not known.
    pub url: Option<String>,
    /// `None` when they are not known.
    pub arguments: Option<UrlArguments>,
}

/// What a scan of a Django (or Jinja) project found.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct DjangoProject {
    pub root: ide_core::IpcPath,
    /// The files of `templates` folders, by the name they load under.
    pub templates: Vec<Named>,
    /// Names that may load although no `templates` folder of the project has them: those of installed packages.
    pub other_templates: BTreeSet<String>,
    /// The installed packages were found: a template that is nowhere is missing.
    pub packages_known: bool,
    pub libraries: Vec<Library>,
    /// Modules of libraries the settings load in every template.
    pub builtins: Vec<String>,
    pub urls: Vec<Url>,
    /// Namespaces with names the scan could not read; `""` is outside any.
    pub open_urls: BTreeSet<String>,
    /// Files of `static` folders and `STATICFILES_DIRS`.
    pub statics: Vec<Named>,
    /// The constants of the settings modules.
    pub settings: Vec<Named>,
    /// The endpoints of a Flask app, by the name `url_for` takes.
    pub endpoints: Vec<Named>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum OptionKind {
    File,
    Folder,
    Name,
    Property,
    Variable,
    Tag,
    Filter,
    Block,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Completion {
    pub label: String,
    pub kind: OptionKind,
    /// The path of a URL name, the library of a tag.
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Completions {
    /// What a choice replaces, up to the caret.
    pub from: usize,
    pub options: Vec<Completion>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// In the same template.
    Here(Range<usize>),
    There(Place),
}

impl DjangoProject {
    /// The files `name` loads in the template `from`: the project's own `templates` folder first, then the one `from`
    /// is in, then the closest ones.
    pub fn template(&self, name: &str, from: &Path) -> Vec<&Named> {
        let found: Vec<&Named> = self.templates.iter().filter(|t| t.name == name).collect();
        let own = self.root.0.join("templates").join(name);
        let beside = from.ancestors().find(|p| p.file_name().is_some_and(|n| n == "templates")).map(|p| p.join(name));
        for path in [Some(own), beside].into_iter().flatten() {
            if let Some(only) = found.iter().find(|t| t.place.path.0 == path) {
                return vec![only];
            }
        }
        let shared = |t: &Named| t.place.path.0.components().zip(from.components()).take_while(|(a, b)| a == b).count();
        let best = found.iter().map(|t| shared(t)).max().unwrap_or(0);
        found.into_iter().filter(|t| shared(t) == best).collect()
    }

    /// Whether all patterns `name` may be are known.
    pub(super) fn url_is_closed(&self, name: &str) -> bool {
        let spaces = name.match_indices(':').map(|(i, _)| &name[..i]);
        std::iter::once("").chain(spaces).all(|space| !self.open_urls.contains(space))
    }

    /// Whether the URL name can be told missing: nothing the scan could not read may define it.
    fn url_is_missing(&self, name: &str) -> bool {
        if self.urls.is_empty() || self.open_urls.contains("") || self.urls.iter().any(|u| u.name == name) {
            return false;
        }
        let Some((space, own)) = name.rsplit_once(':') else { return true };
        let known = self.urls.iter().any(|u| u.name.strip_prefix(space).is_some_and(|rest| rest.starts_with(':')));
        let mut prefixes = space.match_indices(':').map(|(i, _)| &space[..i]).chain([space]);
        !own.is_empty() && !space.is_empty() && known && !prefixes.any(|p| self.open_urls.contains(p))
    }

    /// The project's libraries and Django's own; those of one name are one.
    fn all_libraries(&self) -> BTreeMap<String, Library> {
        let mut out: BTreeMap<String, Library> = BTreeMap::new();
        for library in self.libraries.iter().cloned().chain(library::bundled()) {
            let into = out.entry(library.name.clone()).or_default();
            into.name = library.name;
            into.tags.extend(library.tags);
            into.filters.extend(library.filters);
        }
        out
    }
}

/// A Django template file name: without the name of a partial after `#`.
fn file_of(name: &str) -> &str {
    name.split_once('#').map_or(name, |(file, _)| file)
}

fn is_relative_name(name: &str) -> bool {
    !(name.is_empty() || name.starts_with(['/', '.']) || name.contains(['\\', '\0', ':']))
        && name.split('/').all(|part| part != "..")
}

fn is_url_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || "_:.-".contains(c))
}

fn text_of<'t>(text: &'t str, word: &Word) -> &'t str {
    &text[word.bytes.clone()]
}

/// The filters of an element: names after `|`.
fn filters<'e>(text: &'e str, element: &'e Element) -> impl Iterator<Item = &'e Word> {
    let pairs = element.words.windows(2);
    pairs.filter(|p| text_of(text, &p[0]) == "|" && p[1].kind == Kind::Name).map(|p| &p[1])
}

/// What `{% load %}` made available so far.
#[derive(Default)]
struct Loaded {
    libraries: Vec<String>,
    names: BTreeSet<String>,
}

impl Loaded {
    fn add(&mut self, text: &str, element: &Element) {
        let tokens: Vec<&str> = text[element.content.clone()].split_whitespace().skip(1).collect();
        match tokens.iter().position(|t| *t == "from") {
            Some(from) => self.names.extend(tokens[..from].iter().map(|t| (*t).to_owned())),
            None => self.libraries.extend(tokens.iter().map(|t| (*t).to_owned())),
        }
    }

    fn has(&self, library: &str) -> bool {
        self.libraries.iter().any(|token| library::names_library(token, library))
    }
}

/// The references of a template that lead nowhere. `on` tells which inspections run.
pub fn problems(text: &str, path: &Path, project: &DjangoProject, on: impl Fn(&str) -> bool) -> Vec<TemplateProblem> {
    let elements = elements(text);
    let mut out = Vec::new();
    let mut report = |producer: &'static str, bytes: Range<usize>, message: String| {
        if on(producer) {
            out.push(TemplateProblem { producer, bytes, message });
        }
    };
    let partials = partials(text, &elements);
    let libraries = project.all_libraries();
    let mut loaded = Loaded { libraries: project.builtins.clone(), ..Loaded::default() };
    for element in elements.iter().filter(|e| e.closed) {
        let tag = element.tag.unwrap_or_default();
        if let Some((name, bytes)) = element.literal(text) {
            match tag {
                "extends" | "include" if is_relative_name(name) => {
                    let name = file_of(name);
                    let there = !project.template(name, path).is_empty() || project.other_templates.contains(name);
                    if !name.is_empty() && !project.templates.is_empty() && project.packages_known && !there {
                        report("django-missing-template", bytes, format!("Template '{name}' not found"));
                    }
                }
                "url" if is_url_name(name) && project.url_is_missing(name) => {
                    report("django-unresolved-url", bytes, format!("URL name '{name}' not found"));
                }
                "url" => {
                    for (bytes, message) in arguments::problems(text, element, name, project) {
                        report("django-url-arguments", bytes, message);
                    }
                }
                "static" if is_relative_name(name) && !name.ends_with('/') && static_is_missing(project, name) => {
                    report("django-unresolved-static-reference", bytes, format!("Static file '{name}' not found"));
                }
                _ => {}
            }
        }
        if tag == "partial"
            && let Some((name, bytes)) = partial_name(text, element)
            && partials.iter().all(|(defined, _)| *defined != name)
        {
            report("django-unresolved-partial", bytes, format!("Partial '{name}' not found"));
        }
        if tag == "load" {
            loaded.add(text, element);
            continue;
        }
        let own = element.words.first().filter(|_| !tag.is_empty() && !library::TAGS.contains(&tag));
        let own = own.map(|w| (true, w));
        let used = filters(text, element).filter(|w| !library::FILTERS.contains(&text_of(text, w)));
        for (is_tag, word) in own.into_iter().chain(used.map(|w| (false, w))) {
            let name = text_of(text, word);
            let mut having =
                libraries.values().filter(|l| if is_tag { &l.tags } else { &l.filters }.contains(name)).peekable();
            if having.peek().is_none() || loaded.names.contains(name) || having.any(|l| loaded.has(&l.name)) {
                continue;
            }
            if is_tag {
                report("django-unloaded-tag", word.bytes.clone(), format!("Unresolved tag '{name}'"));
            } else {
                report("django-unloaded-filter", word.bytes.clone(), format!("Unresolved filter '{name}'"));
            }
        }
    }
    out
}

/// Only names under a folder the project's static files have are its own: `admin/…` comes with Django.
fn static_is_missing(project: &DjangoProject, name: &str) -> bool {
    let folder = name.split_once('/').map(|(folder, _)| folder);
    let known = |f: &str| project.statics.iter().any(|s| s.name.split_once('/').is_some_and(|(first, _)| first == f));
    !project.statics.is_empty() && folder.is_none_or(known) && project.statics.iter().all(|s| s.name != name)
}

/// The libraries whose `{% load %}` makes the tag or filter `name` known.
pub fn libraries_with(project: &DjangoProject, name: &str, tag: bool) -> Vec<String> {
    let all = project.all_libraries();
    all.into_values().filter(|l| if tag { &l.tags } else { &l.filters }.contains(name)).map(|l| l.name).collect()
}

/// Where `{% load library %}` goes: after `{% extends %}`, else at the top.
pub fn load_edit(text: &str, library: &str) -> (usize, String) {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let load = format!("{{% load {library} %}}");
    let Some(extends) = tags(text).into_iter().find(|t| t.name == "extends") else {
        return (if text.starts_with('\u{feff}') { 3 } else { 0 }, load + eol);
    };
    let end = extends.bytes.end;
    let line = text[end..].find('\n').map(|n| end + n);
    if !text[end..line.unwrap_or(text.len())].trim().is_empty() {
        return (end, load + eol);
    }
    match line {
        Some(line) => (line + 1, load + eol),
        None => (text.len(), format!("{eol}{load}")),
    }
}

/// The name of `{% partial name %}` or `{% partialdef name %}`: words and dashes.
fn partial_name<'t>(text: &'t str, element: &Element) -> Option<(&'t str, Range<usize>)> {
    let first = element.arguments().first()?.bytes.start;
    let rest = &text[first..element.content.end];
    let name = &rest[..rest.find(char::is_whitespace).unwrap_or(rest.len())];
    let valid = name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-');
    (valid && !name.is_empty()).then(|| (name, first..first + name.len()))
}

fn partials<'t>(text: &'t str, elements: &[Element]) -> Vec<(&'t str, Range<usize>)> {
    elements.iter().filter(|e| e.closed && e.is("partialdef")).filter_map(|e| partial_name(text, e)).collect()
}

/// The blocks of a template with where each is named.
pub fn blocks(text: &str) -> Vec<(String, Range<usize>)> {
    let tags = tags(text).into_iter().filter(|t| t.name == "block");
    tags.filter_map(|t| {
        let name = t.first(text)?;
        let from = t.arguments.start + text[t.arguments.clone()].find(name)?;
        Some((name.to_owned(), from..from + name.len()))
    })
    .collect()
}

/// The template a template extends, when it names one.
pub fn extended(text: &str) -> Option<String> {
    let elements = elements(text);
    let (name, _) = elements.iter().find(|e| e.is("extends"))?.literal(text)?;
    Some(file_of(name).to_owned())
}

/// The templates `path` extends, closest first, with their texts from `read`.
fn parents<'p>(
    text: &str,
    path: &Path,
    project: &'p DjangoProject,
    read: &dyn Fn(&Path) -> Option<String>,
) -> Vec<(&'p Named, String)> {
    let mut out: Vec<(&Named, String)> = Vec::new();
    let mut name = extended(text);
    let mut from = path.to_path_buf();
    while let Some(parent) = name.and_then(|n| project.template(&n, &from).into_iter().next()) {
        let file: PathBuf = parent.place.path.0.clone();
        if file == path || out.iter().any(|(seen, _)| seen.place == parent.place) {
            break;
        }
        let Some(text) = read(&file) else { break };
        name = extended(&text);
        out.push((parent, text));
        from = file;
    }
    out
}

/// The string the caret is in, with its place inside the quotes; it may be unclosed.
fn string_at<'e>(text: &str, element: &'e Element, at: usize) -> Option<(usize, &'e Word, Range<usize>)> {
    let (i, word) = element.arguments().iter().enumerate().find(|(_, w)| {
        let end = w.bytes.end - usize::from(is_closed(text, w));
        w.kind == Kind::Text && w.bytes.start < at && at <= end
    })?;
    let end = word.bytes.end - usize::from(is_closed(text, word));
    Some((i, word, word.bytes.start + 1..end))
}

pub fn complete(
    text: &str,
    path: &Path,
    at: usize,
    project: &DjangoProject,
    read: &dyn Fn(&Path) -> Option<String>,
) -> Option<Completions> {
    let elements = elements(text);
    let element = elements.iter().find(|e| e.content.start <= at && at <= e.content.end)?;
    let tag = element.tag.unwrap_or_default();
    if let Some((i, _, inside)) = string_at(text, element, at) {
        let typed = &text[inside.start..at];
        let named = |list: &[Named], kind| -> Vec<Completion> {
            let labels: BTreeSet<&str> = list.iter().map(|n| n.name.as_str()).collect();
            labels.into_iter().map(|l| Completion { label: l.into(), kind, detail: String::new() }).collect()
        };
        let options = match tag {
            _ if i > 0 => return None,
            "extends" | "include" => named(&project.templates, OptionKind::File),
            "static" => return Some(static_options(project, typed, inside.start)),
            "url" => {
                let mut seen = BTreeSet::new();
                let urls = project.urls.iter().filter(|u| seen.insert((&u.name, &u.url)));
                let option = |u: &Url| Completion {
                    label: u.name.clone(),
                    kind: OptionKind::Name,
                    detail: u.url.clone().unwrap_or_default(),
                };
                urls.map(option).collect()
            }
            _ => return None,
        };
        return (!options.is_empty()).then_some(Completions { from: inside.start, options });
    }
    // The word being typed, dashes and dots included where names have them.
    let typed_from = |keep: fn(char) -> bool| {
        let before = &text[element.content.start..at];
        element.content.start
            + before.rfind(|c| !keep(c)).map_or(0, |i| i + before[i..].chars().next().map_or(1, char::len_utf8))
    };
    let word = typed_from(super::template::is_name_char);
    let before = text[element.content.start..word].trim();
    let options = |from, options: Vec<Completion>| (!options.is_empty()).then_some(Completions { from, options });
    let plain = |label: &str, kind| Completion { label: label.to_owned(), kind, detail: String::new() };
    if element.tag.is_some() && before.is_empty() {
        return options(word, tag_options(text, &elements, element, project));
    }
    if before.ends_with('|') {
        return options(word, filter_options(text, &elements, element, project));
    }
    let first = before == tag && !tag.is_empty();
    match tag {
        "load" => {
            let from = typed_from(|c| super::template::is_name_char(c) || c == '.');
            let all = project.all_libraries();
            let used: Vec<&str> = text[element.content.clone()].split_whitespace().skip(1).collect();
            let own = &text[from..at];
            let free = all.keys().filter(|l| l.as_str() == own || !used.contains(&l.as_str()));
            return options(from, free.map(|l| plain(l, OptionKind::Name)).collect());
        }
        "partial" => {
            let from = typed_from(|c| super::template::is_name_char(c) || c == '-');
            let names: BTreeSet<&str> = partials(text, &elements).into_iter().map(|(name, _)| name).collect();
            let only = text[element.content.start..from].trim() == "partial";
            return options(from, names.into_iter().filter(|_| only).map(|n| plain(n, OptionKind::Property)).collect());
        }
        "block" if first => {
            let here: Vec<String> =
                blocks(text).into_iter().filter(|(_, b)| !(b.start <= at && at <= b.end)).map(|b| b.0).collect();
            let mut names = BTreeMap::new();
            for (parent, text) in parents(text, path, project, read) {
                for (name, _) in blocks(&text).into_iter().filter(|(name, _)| !here.contains(name)) {
                    names.entry(name).or_insert_with(|| parent.name.clone());
                }
            }
            let option = |(label, detail)| Completion { label, kind: OptionKind::Block, detail };
            return options(word, names.into_iter().map(option).collect());
        }
        "endblock" if first => {
            let mut open: Vec<&str> = Vec::new();
            let found = tags(text);
            for tag in found.iter().filter(|t| t.bytes.end <= element.bytes.start) {
                match tag.name {
                    "block" => open.push(tag.first(text).unwrap_or_default()),
                    "endblock" => drop(open.pop()),
                    _ => {}
                }
            }
            let name = open.pop().filter(|n| !n.is_empty());
            return options(word, name.map(|n| plain(n, OptionKind::Block)).into_iter().collect());
        }
        _ => {}
    }
    if tag == "url" && !first && !before.ends_with(['=', '.']) {
        let named = arguments::names(text, element, word, project);
        let expected = named.into_iter().map(|n| plain(&format!("{n}="), OptionKind::Property)).collect::<Vec<_>>();
        if !expected.is_empty() {
            let scopes = Scopes::read(text, &elements);
            let own = scopes.visible(at).into_iter().map(|v| plain(v.name, OptionKind::Variable));
            return options(word, expected.into_iter().chain(own).collect());
        }
    }
    let site = site(text, element, at)?;
    let scopes = Scopes::read(text, &elements);
    let mut found: Vec<Completion> = match site.loops {
        Some(up) if scopes.loops(at) < up => return None,
        Some(_) => FORLOOP.iter().map(|p| plain(p, OptionKind::Property)).collect(),
        None => {
            let own = scopes.visible(at).into_iter().map(|v| plain(v.name, OptionKind::Variable));
            own.chain((scopes.loops(at) > 0).then(|| plain("forloop", OptionKind::Variable))).collect()
        }
    };
    found.sort_by(|a, b| a.label.cmp(&b.label));
    options(site.from, found)
}

/// One folder's files and folders under what is typed.
fn static_options(project: &DjangoProject, typed: &str, from: usize) -> Completions {
    let folder = typed.rfind('/').map_or("", |i| &typed[..=i]);
    let mut found = BTreeSet::new();
    for file in &project.statics {
        let Some(rest) = file.name.strip_prefix(folder) else { continue };
        let (next, is_file) = rest.split_once('/').map_or((rest, true), |(dir, _)| (dir, false));
        found.insert((is_file, format!("{folder}{next}{}", if is_file { "" } else { "/" })));
    }
    let option = |(file, label)| Completion {
        label,
        kind: if file { OptionKind::File } else { OptionKind::Folder },
        detail: String::new(),
    };
    Completions { from, options: found.into_iter().map(option).collect() }
}

fn loaded_before(text: &str, elements: &[Element], at: &Element, project: &DjangoProject) -> Loaded {
    let mut loaded = Loaded { libraries: project.builtins.clone(), ..Loaded::default() };
    let before = elements.iter().filter(|e| e.closed && e.is("load") && e.bytes.start < at.bytes.start);
    before.for_each(|e| loaded.add(text, e));
    loaded
}

fn known(
    all: &BTreeMap<String, Library>,
    loaded: &Loaded,
    kind: OptionKind,
    names: fn(&Library) -> &BTreeSet<String>,
) -> Vec<Completion> {
    let mut out: BTreeMap<&str, &str> = BTreeMap::new();
    for library in all.values() {
        let whole = loaded.has(&library.name);
        for name in names(library).iter().filter(|n| whole || loaded.names.contains(*n)) {
            out.insert(name, &library.name);
        }
    }
    let option = |(name, library): (&str, &str)| Completion { label: name.into(), kind, detail: library.into() };
    out.into_iter().map(option).collect()
}

fn tag_options(text: &str, elements: &[Element], at: &Element, project: &DjangoProject) -> Vec<Completion> {
    let all = project.all_libraries();
    let loaded = loaded_before(text, elements, at, project);
    let plain = |label: String| Completion { label, kind: OptionKind::Tag, detail: String::new() };
    let mut open: Vec<&str> = Vec::new();
    for tag in tags(text).iter().filter(|t| t.bytes.end <= at.bytes.start) {
        if super::middle_tags(tag.name).is_some() {
            open.push(tag.name);
        } else if let Some(i) = tag.name.strip_prefix("end").and_then(|n| open.iter().rposition(|o| *o == n)) {
            open.truncate(i);
        }
    }
    let mut out = Vec::new();
    // The tags that go on with or end the block the caret is in come first.
    if let Some(block) = open.last() {
        out.push(plain(format!("end{block}")));
        out.extend(super::middle_tags(block).into_iter().flatten().map(|m| plain((*m).to_owned())));
    }
    out.extend(library::TAGS.iter().map(|t| plain((*t).to_owned())));
    out.extend(known(&all, &loaded, OptionKind::Tag, |l| &l.tags));
    out
}

fn filter_options(text: &str, elements: &[Element], at: &Element, project: &DjangoProject) -> Vec<Completion> {
    let all = project.all_libraries();
    let loaded = loaded_before(text, elements, at, project);
    let own = library::FILTERS.iter();
    let own = own.map(|f| Completion { label: (*f).into(), kind: OptionKind::Filter, detail: String::new() });
    own.chain(known(&all, &loaded, OptionKind::Filter, |l| &l.filters)).collect()
}

/// What the name at `at` stands for: its range and where it is declared.
pub fn declaration(
    text: &str,
    path: &Path,
    at: usize,
    project: &DjangoProject,
    read: &dyn Fn(&Path) -> Option<String>,
) -> Option<(Range<usize>, Vec<Target>)> {
    let elements = elements(text);
    let element = elements.iter().find(|e| e.bytes.start <= at && at <= e.bytes.end)?;
    let tag = element.tag.unwrap_or_default();
    let there = |named: Vec<&Named>| named.into_iter().map(|n| Target::There(n.place.clone())).collect::<Vec<_>>();
    if let Some((0, _, inside)) = string_at(text, element, at) {
        let name = &text[inside.clone()];
        let targets = match tag {
            "extends" | "include" => there(project.template(file_of(name), path)),
            "static" => {
                let name = name.trim_start_matches('/');
                there(project.statics.iter().filter(|s| s.name == name).collect())
            }
            "url" => {
                let mut places: Vec<Target> = Vec::new();
                for url in project.urls.iter().filter(|u| u.name == name) {
                    let target = Target::There(url.place.clone());
                    if !places.contains(&target) {
                        places.push(target);
                    }
                }
                places
            }
            _ => Vec::new(),
        };
        return (!targets.is_empty()).then_some((inside, targets));
    }
    if matches!(tag, "partial" | "partialdef")
        && let Some((name, bytes)) = partial_name(text, element)
        && (tag == "partial" && at < element.bytes.end || bytes.contains(&at))
    {
        let (_, defined) = partials(text, &elements).into_iter().find(|(defined, _)| *defined == name)?;
        return (tag == "partial").then_some((bytes, vec![Target::Here(defined)]));
    }
    if tag == "block" {
        let (name, bytes) = blocks(text).into_iter().find(|(_, b)| b.start <= at && at <= b.end)?;
        for (parent, text) in parents(text, path, project, read) {
            if let Some((_, there)) = blocks(&text).into_iter().find(|(n, _)| *n == name) {
                let place = line_col(&text, there.start);
                let path = parent.place.path.clone();
                return Some((bytes, vec![Target::There(Place { path, line: place.0, col: place.1 })]));
            }
        }
        return None;
    }
    let word = site(text, element, at).filter(|s| s.loops.is_none())?.word?;
    let variable = Scopes::read(text, &elements).visible(at).into_iter().find(|v| *v.name == text[word.clone()])?;
    Some((word, vec![Target::Here(variable.bytes)]))
}

/// The 0-based line and UTF-16 column of byte `at`.
pub fn line_col(text: &str, at: usize) -> (u32, u32) {
    let line = text[..at].rfind('\n').map_or(0, |n| n + 1);
    (text[..at].matches('\n').count() as u32, text[line..at].encode_utf16().count() as u32)
}
