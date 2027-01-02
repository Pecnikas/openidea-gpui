//! The files that make up one configuration: `application.conf`, its variants for an environment, `reference.conf`
//! next to them, or Ktor's `application.yaml`, and what they include. Every key and substitution in them, with its place.
//!
//! Nothing here picks an effective value: that depends on how the application loads its files.

use super::super::{ConfFiles, Location, MAX_CONF_BYTES, Span, TextIndex, normalized};
use super::parse::{
    Hocon, Include, IncludeKind, Member, Object, Part, Root, TextKind, Value, parse, parse_path, render_path,
};
use super::yaml;
use ide_core::{Pos, Range};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAX_FILES: usize = 64;

/// The file names an application's own configuration has, without the extension.
const APPLICATION: &str = "application";
/// Of HOCON, and of the YAML that Ktor reads where there is no such file. It does not look for `.yml`.
const CONF: &str = ".conf";
const YAML: &str = ".yaml";

/// Whether a file is a Ktor application's configuration in YAML: `application.yaml`, `application-dev.yaml`.
pub fn is_application_yaml(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(YAML))
        .is_some_and(|stem| stem == APPLICATION || environment_in(stem, APPLICATION).is_some())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Layer {
    /// `application.conf`.
    Main,
    /// `application.prod.conf`, `application-prod.conf`: the name of the environment.
    Environment(String),
    /// `reference.conf`: the defaults.
    Reference,
    /// Read because another file includes it.
    Included,
    /// Any other file, by itself.
    Other,
}

/// One reading of a file: the same file included at two places is there twice.
#[derive(Debug)]
pub struct LayerFile {
    pub path: PathBuf,
    pub text: Arc<str>,
    pub tree: Hocon,
    pub layer: Layer,
    /// The key of the object that includes it: its own paths start there.
    pub mount: Vec<String>,
    /// The file that is not included by another through which it was read.
    pub root: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueKind {
    /// Text, joined of several pieces too.
    String,
    Number,
    Bool,
    Null,
    List,
    Object,
    /// A single `${path}`.
    Substitution,
    /// Missing, which is an error.
    None,
}

/// An element of a list value.
#[derive(Clone, Debug)]
pub struct Element {
    pub span: Span,
    pub kind: ValueKind,
    /// The text without quotes, of a plain value.
    pub text: Option<String>,
}

/// One mention of a key. `a.b = 1` mentions `a`, an object, and `a.b`.
#[derive(Clone, Debug)]
pub struct Entry {
    /// From the root of the configuration.
    pub path: Vec<String>,
    /// Index into [`Layers::files`].
    pub file: usize,
    /// The last element of the path as written, with quotes.
    pub span: Span,
    pub value_span: Option<Span>,
    pub kind: ValueKind,
    /// The text without quotes, of a plain value.
    pub text: Option<String>,
    pub elements: Vec<Element>,
    /// Whether the value has a `${path}` on its top level, so what it holds is not all written here.
    pub open: bool,
}

/// One `${path}`.
#[derive(Clone, Debug)]
pub struct Reference {
    /// As written, from the root of its own file.
    pub path: Vec<String>,
    pub file: usize,
    /// The whole substitution.
    pub span: Span,
    pub path_span: Span,
    pub segments: Vec<Span>,
    pub optional: bool,
    pub list: bool,
    /// The key whose value it is a part of; of the list, inside of one.
    pub owner: Vec<String>,
    /// It is the value of the owner or a piece of it, not inside of a list.
    pub direct: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Index of the file it reads.
    File(usize),
    /// The file is one of those that led here.
    Cycle,
    /// No such file next to this one. It may still be on the classpath.
    Missing,
    /// A URL, a library's resource, a properties file: not read.
    External,
}

#[derive(Clone, Debug)]
pub struct IncludeUse {
    pub file: usize,
    pub include: Include,
    pub outcome: Outcome,
}

#[derive(Debug, Default)]
pub struct Layers {
    pub files: Vec<LayerFile>,
    pub entries: Vec<Entry>,
    pub references: Vec<Reference>,
    pub includes: Vec<IncludeUse>,
    /// Some file was left out: too many of them.
    pub partial: bool,
    /// These are the files of an application, not a part of a configuration put together elsewhere.
    pub application: bool,
    pub(super) by_path: HashMap<Vec<String>, Vec<usize>>,
}

/// A key's place for users outside this crate: 0-based lines and UTF-16 columns.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyPlace {
    pub path: PathBuf,
    pub layer: Layer,
    /// The last element of the key.
    pub range: Range,
    pub value: Option<Range>,
    pub kind: ValueKind,
    /// Text of a plain value, without quotes. It may be a secret: see [`super::secret::is_secret`].
    pub text: Option<String>,
    pub elements: Vec<ElementPlace>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ElementPlace {
    pub range: Range,
    pub kind: ValueKind,
    pub text: Option<String>,
}

/// What a position of a file is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// A key, by its full path up to the element under the caret.
    Key { path: Vec<String>, span: Span },
    /// `${path}`: index into [`Layers::references`] and the element of its path.
    Reference { index: usize, segment: usize },
    /// Index into [`Layers::includes`].
    Include(usize),
}

impl Layers {
    /// The configuration `path` belongs to: the application's when it is one of its files or included by them, else
    /// the file itself, its variants and includes.
    pub fn load(path: &Path, files: &dyn ConfFiles, cancelled: &dyn Fn() -> bool) -> Self {
        let path = normalized(path);
        let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
            return Self::default();
        };
        let mut names = files.list(dir);
        names.sort();
        if name.ends_with(YAML) {
            return if is_application_yaml(&path) {
                Self::of_family(dir, APPLICATION, YAML, &names, files, cancelled)
            } else {
                Self::default()
            };
        }
        let own = family_of(name, &names);
        if own != APPLICATION {
            let application = Self::of_family(dir, APPLICATION, CONF, &names, files, cancelled);
            if application.files.iter().any(|f| f.path == path) {
                return application;
            }
        }
        let mut layers = Self::of_family(dir, &own, CONF, &names, files, cancelled);
        if !layers.files.iter().any(|f| f.path == path) {
            layers.root(&path, Layer::Other, files, cancelled);
            layers.index();
        }
        layers
    }

    /// The application's configuration in the folder `dir`, a module's `src/main/resources`. Ktor reads the first of
    /// `application.conf` and `application.yaml`.
    pub fn of_application(dir: &Path, files: &dyn ConfFiles, cancelled: &dyn Fn() -> bool) -> Self {
        let dir = normalized(dir);
        let mut names = files.list(&dir);
        names.sort();
        let has = |extension: &str| names.iter().any(|n| n.strip_suffix(extension) == Some(APPLICATION));
        let extension = if !has(CONF) && has(YAML) { YAML } else { CONF };
        Self::of_family(&dir, APPLICATION, extension, &names, files, cancelled)
    }

    fn of_family(
        dir: &Path,
        family: &str,
        extension: &str,
        names: &[String],
        files: &dyn ConfFiles,
        cancelled: &dyn Fn() -> bool,
    ) -> Self {
        let mut layers = Self { application: family == APPLICATION, ..Self::default() };
        let is = |name: &&String, stem: &str| name.strip_suffix(extension) == Some(stem);
        if family == APPLICATION
            && let Some(name) = names.iter().find(|n| is(n, "reference"))
        {
            layers.root(&dir.join(name), Layer::Reference, files, cancelled);
        }
        if let Some(name) = names.iter().find(|n| is(n, family)) {
            layers.root(&dir.join(name), Layer::Main, files, cancelled);
        }
        for name in names {
            if let Some(environment) = name.strip_suffix(extension).and_then(|stem| environment_in(stem, family)) {
                layers.root(&dir.join(name), Layer::Environment(environment.to_owned()), files, cancelled);
            }
        }
        layers.index();
        layers
    }

    fn root(&mut self, path: &Path, layer: Layer, files: &dyn ConfFiles, cancelled: &dyn Fn() -> bool) {
        let root = self.files.len();
        let mut visit = Visit { files, cancelled, root, stack: Vec::new() };
        self.visit(path, Vec::new(), layer, &mut visit);
    }

    fn visit(&mut self, path: &Path, mount: Vec<String>, layer: Layer, visit: &mut Visit) -> Outcome {
        if visit.stack.iter().any(|p| p == path) {
            return Outcome::Cycle;
        }
        if let Some(known) = self.files.iter().position(|f| f.path == path && f.mount == mount) {
            return Outcome::File(known);
        }
        if (visit.cancelled)() || self.files.len() >= MAX_FILES || visit.stack.len() >= MAX_FILES / 2 {
            self.partial = true;
            return Outcome::External;
        }
        let Some(text) = visit.files.read(path) else { return Outcome::Missing };
        if text.len() > MAX_CONF_BYTES {
            self.partial = true;
            return Outcome::External;
        }
        let index = self.files.len();
        let is_yaml = path.extension().is_some_and(|e| e == "yaml");
        let tree = if is_yaml { yaml::parse(&text) } else { parse(&text) };
        let mut walk = Walk { file: index, layers: self, includes: Vec::new() };
        walk.root(&tree, &mount);
        let includes = walk.includes;
        self.files.push(LayerFile { path: path.to_owned(), text, tree, layer, mount, root: visit.root });
        visit.stack.push(path.to_owned());
        for (include, at) in includes {
            let outcome = self.include(&include, path, at, visit);
            self.includes.push(IncludeUse { file: index, include, outcome });
        }
        visit.stack.pop();
        Outcome::File(index)
    }

    fn include(&mut self, include: &Include, from: &Path, mount: Vec<String>, visit: &mut Visit) -> Outcome {
        let target = include.target.as_str();
        if target.is_empty() {
            return Outcome::Missing;
        }
        if include.kind == IncludeKind::Url || target.contains("://") {
            return Outcome::External;
        }
        let dir = from.parent().unwrap_or(Path::new(""));
        let resources = resources_root(from).unwrap_or(dir);
        let resource = resources.join(target.trim_start_matches('/'));
        let mut bases = match include.kind {
            IncludeKind::Classpath => vec![resource],
            // A relative `file("…")` starts at the folder the application runs in, which is not known.
            IncludeKind::File => vec![dir.join(target)],
            _ => vec![dir.join(target), resource],
        };
        bases.dedup();
        for base in bases {
            let base = normalized(&base);
            let extension = base.extension().and_then(|e| e.to_str()).unwrap_or_default();
            if extension == "properties" {
                return Outcome::External;
            }
            let mut spellings = vec![base.clone()];
            if !matches!(extension, "conf" | "json") {
                let name = base.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_owned();
                spellings.push(base.with_file_name(format!("{name}.conf")));
                spellings.push(base.with_file_name(format!("{name}.json")));
            }
            for path in spellings {
                match self.visit(&path, mount.clone(), Layer::Included, visit) {
                    Outcome::Missing => {}
                    outcome => return outcome,
                }
            }
        }
        match include.kind {
            IncludeKind::Any => Outcome::Missing,
            _ => Outcome::External,
        }
    }

    fn index(&mut self) {
        self.by_path.clear();
        for (i, entry) in self.entries.iter().enumerate() {
            self.by_path.entry(entry.path.clone()).or_default().push(i);
        }
    }

    /// Every mention of the key in every layer, in the order the files are read.
    pub fn mentions(&self, path: &[String]) -> impl Iterator<Item = &Entry> {
        self.by_path.get(path).into_iter().flatten().map(|i| &self.entries[*i])
    }

    /// The places that give the key a value: where an object is opened, not each `a.` of `a.b = 1`, when there is such.
    pub fn definitions(&self, path: &[String]) -> Vec<&Entry> {
        let all: Vec<&Entry> = self.mentions(path).collect();
        let valued: Vec<&Entry> = all.iter().copied().filter(|e| e.value_span.is_some()).collect();
        if valued.is_empty() { all } else { valued }
    }

    /// [`Self::definitions`] of a path as code writes it (`ktor.deployment.port`), for navigation from other languages.
    pub fn places(&self, path: &str) -> Vec<KeyPlace> {
        let Some(path) = parse_path(path) else { return Vec::new() };
        let mut out: Vec<KeyPlace> = Vec::new();
        for entry in self.definitions(&path) {
            let file = &self.files[entry.file];
            let index = TextIndex::new(&file.text);
            let element = |e: &Element| ElementPlace { range: index.range(e.span), kind: e.kind, text: e.text.clone() };
            let place = KeyPlace {
                path: file.path.clone(),
                layer: file.layer.clone(),
                range: index.range(entry.span),
                value: entry.value_span.map(|s| index.range(s)),
                kind: entry.kind,
                text: entry.text.clone(),
                elements: entry.elements.iter().map(element).collect(),
            };
            if !out.contains(&place) {
                out.push(place);
            }
        }
        out
    }

    /// The keys right under `prefix` (all top ones for an empty path) by name, with whether each holds more keys.
    pub fn children(&self, prefix: &[String]) -> Vec<(&str, bool)> {
        let mut out: Vec<(&str, bool)> = Vec::new();
        for entry in &self.entries {
            if entry.path.len() == prefix.len() + 1 && entry.path.starts_with(prefix) {
                let name = entry.path[prefix.len()].as_str();
                let nested = entry.kind == ValueKind::Object;
                match out.iter_mut().find(|(n, _)| *n == name) {
                    Some(found) => found.1 |= nested,
                    None => out.push((name, nested)),
                }
            }
        }
        out
    }

    /// The path of the key or substitution at a position of `path`, as it is written in a file.
    pub fn key_at(&self, path: &Path, pos: Pos) -> Option<String> {
        let file = self.files.iter().position(|f| f.path == path)?;
        let offset = TextIndex::new(&self.files[file].text).offset(pos);
        match self.found(path, offset)? {
            Found::Key { path, .. } => Some(render_path(&path)),
            Found::Reference { index, segment } => Some(render_path(&self.resolved(&self.references[index], segment))),
            Found::Include(_) => None,
        }
    }

    /// What the caret at `offset` of the file is on.
    pub fn found(&self, path: &Path, offset: usize) -> Option<Found> {
        let file = self.files.iter().position(|f| f.path == path)?;
        let reference = self.references.iter().enumerate().find(|(_, r)| r.file == file && r.span.touches(offset));
        if let Some((index, reference)) = reference {
            let at = |s: &Span| offset <= s.end;
            let segment = reference.segments.iter().position(at).unwrap_or(reference.segments.len().max(1) - 1);
            return (!reference.path.is_empty()).then_some(Found::Reference { index, segment });
        }
        let include = |i: &IncludeUse| i.file == file && i.include.target_span.touches(offset);
        if let Some(index) = self.includes.iter().position(include) {
            return Some(Found::Include(index));
        }
        let entry = self.entries.iter().find(|e| e.file == file && e.span.touches(offset))?;
        Some(Found::Key { path: entry.path.clone(), span: entry.span })
    }

    /// The key a substitution names, up to the element `segment` of its path. Inside of an included file a path starts
    /// at the object that includes it, and at the root of the configuration when there is no such key.
    pub fn resolved(&self, reference: &Reference, segment: usize) -> Vec<String> {
        let path = &reference.path[..reference.path.len().min(segment + 1)];
        let mount = &self.files[reference.file].mount;
        if !mount.is_empty() {
            let own: Vec<String> = mount.iter().chain(path).cloned().collect();
            if self.by_path.contains_key(&own) {
                return own;
            }
        }
        path.to_vec()
    }

    /// The variable of the environment a substitution reads: nothing sets a key of its name, and the name looks like one.
    pub fn environment_variable<'a>(&self, reference: &'a Reference) -> Option<&'a str> {
        let [name] = reference.path.as_slice() else { return None };
        let looks = |name: &str| {
            name.starts_with(|c: char| c.is_ascii_uppercase() || c == '_')
                && name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        };
        let known = self.by_path.contains_key(&self.resolved(reference, 0));
        ((looks(name) || reference.list) && !known).then_some(name)
    }

    /// The substitutions that name the key.
    pub fn uses(&self, path: &[String]) -> impl Iterator<Item = &Reference> {
        self.references.iter().filter(move |r| {
            r.path.len() <= path.len() && !r.path.is_empty() && self.resolved(r, r.path.len() - 1) == path
        })
    }

    pub fn location(&self, file: usize, span: Span) -> Location {
        Location { path: self.files[file].path.clone(), span }
    }

    /// Whether every file the configuration is made of was read.
    pub fn is_complete(&self) -> bool {
        !self.partial && self.includes.iter().all(|i| matches!(i.outcome, Outcome::File(_) | Outcome::Cycle))
    }
}

struct Visit<'a> {
    files: &'a dyn ConfFiles,
    cancelled: &'a dyn Fn() -> bool,
    root: usize,
    stack: Vec<PathBuf>,
}

/// `application` of `application.prod.conf` when there is an `application.conf`, else the name itself.
fn family_of(name: &str, names: &[String]) -> String {
    let stem = name.strip_suffix(".conf").unwrap_or(name);
    if stem == APPLICATION || stem == "reference" || environment_of(name, APPLICATION).is_some() {
        return if stem == "reference" { APPLICATION.to_owned() } else { stem_family(stem).to_owned() };
    }
    let mut end = stem.len();
    while let Some(cut) = stem[..end].rfind(['.', '-']) {
        if names.iter().any(|n| n.strip_suffix(".conf") == Some(&stem[..cut])) {
            return stem[..cut].to_owned();
        }
        end = cut;
    }
    stem.to_owned()
}

fn stem_family(stem: &str) -> &str {
    if stem.starts_with(APPLICATION) { APPLICATION } else { stem }
}

/// `prod` of `application.prod.conf` and `application-prod.conf`.
fn environment_of<'a>(name: &'a str, family: &str) -> Option<&'a str> {
    environment_in(name.strip_suffix(CONF)?, family)
}

/// [`environment_of`], of a name without its extension.
fn environment_in<'a>(stem: &'a str, family: &str) -> Option<&'a str> {
    let rest = stem.strip_prefix(family)?;
    rest.strip_prefix(['.', '-']).filter(|e| !e.is_empty())
}

/// The folder classpath resources of the file start at: the nearest `resources` above, Play's `conf` too.
fn resources_root(path: &Path) -> Option<&Path> {
    path.ancestors().skip(1).find(|d| d.file_name().is_some_and(|n| n == "resources"))
}

struct Walk<'a> {
    file: usize,
    layers: &'a mut Layers,
    includes: Vec<(Include, Vec<String>)>,
}

impl Walk<'_> {
    fn root(&mut self, tree: &Hocon, mount: &[String]) {
        let mut path = mount.to_vec();
        match &tree.root {
            Root::Object(object) => self.object(object, &mut path, true),
            Root::Array(array) => array.items.iter().for_each(|v| self.value(v, &mut path, false, false)),
        }
    }

    /// `addressed`: a path leads here, so there is no list around.
    fn object(&mut self, object: &Object, path: &mut Vec<String>, addressed: bool) {
        for member in &object.members {
            let field = match member {
                Member::Field(field) => field,
                Member::Include(include) => {
                    if addressed {
                        self.includes.push((include.clone(), path.clone()));
                    }
                    continue;
                }
            };
            let depth = path.len();
            for (i, segment) in field.key.iter().enumerate() {
                path.push(segment.name.clone());
                if !addressed {
                    continue;
                }
                let last = i + 1 == field.key.len();
                let mut entry = Entry {
                    path: path.clone(),
                    file: self.file,
                    span: segment.span,
                    value_span: None,
                    kind: ValueKind::Object,
                    text: None,
                    elements: Vec::new(),
                    open: false,
                };
                if last {
                    entry.value_span = field.value.as_ref().map(|v| v.span);
                    (entry.kind, entry.text) = field.value.as_ref().map_or((ValueKind::None, None), kind_of);
                    entry.elements = field.value.iter().flat_map(elements).collect();
                    let is_open = |p: &Part| matches!(p, Part::Substitution(_));
                    entry.open = field.append || field.value.iter().any(|v| v.parts.iter().any(is_open));
                }
                self.layers.entries.push(entry);
            }
            if let Some(value) = &field.value {
                self.value(value, path, addressed, true);
            }
            path.truncate(depth);
        }
    }

    fn value(&mut self, value: &Value, path: &mut Vec<String>, addressed: bool, direct: bool) {
        for part in &value.parts {
            match part {
                Part::Object(object) => self.object(object, path, addressed && direct),
                Part::Array(array) => array.items.iter().for_each(|v| self.value(v, path, false, false)),
                Part::Substitution(s) => self.layers.references.push(Reference {
                    path: s.path.iter().map(|s| s.name.clone()).collect(),
                    file: self.file,
                    span: s.span,
                    path_span: s.path_span,
                    segments: s.path.iter().map(|s| s.span).collect(),
                    optional: s.optional,
                    list: s.list,
                    owner: path.clone(),
                    direct,
                }),
                Part::Text(_) => {}
            }
        }
    }
}

fn kind_of(value: &Value) -> (ValueKind, Option<String>) {
    let text = |kind: TextKind| match kind {
        TextKind::String => ValueKind::String,
        TextKind::Number => ValueKind::Number,
        TextKind::Bool => ValueKind::Bool,
        TextKind::Null => ValueKind::Null,
    };
    match value.parts.as_slice() {
        [Part::Text(t)] => (text(t.kind), Some(t.value.clone())),
        [Part::Substitution(_)] => (ValueKind::Substitution, None),
        parts if parts.iter().any(|p| matches!(p, Part::Object(_))) => (ValueKind::Object, None),
        parts if parts.iter().any(|p| matches!(p, Part::Array(_))) => (ValueKind::List, None),
        parts => {
            // The spaces between the pieces are a part of the text.
            let mut out = String::new();
            let mut end = None;
            for part in parts {
                let Part::Text(t) = part else { return (ValueKind::String, None) };
                if let Some(end) = end {
                    out.extend(std::iter::repeat_n(' ', t.span.start - end));
                }
                out.push_str(&t.value);
                end = Some(t.span.end);
            }
            (ValueKind::String, Some(out))
        }
    }
}

fn elements(value: &Value) -> impl Iterator<Item = Element> {
    value.parts.iter().flat_map(|part| match part {
        Part::Array(array) => array
            .items
            .iter()
            .map(|v| {
                let (kind, text) = kind_of(v);
                Element { span: v.span, kind, text }
            })
            .collect(),
        _ => Vec::new(),
    })
}
