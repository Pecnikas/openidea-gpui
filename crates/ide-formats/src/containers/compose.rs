//! Compose files beyond their schema: references between services, and the Dockerfiles, `.env` and other files they
//! name. The rules are those of `docker compose config`.

use crate::complete::escape;
use crate::value::{Data, Entry, Node, PlaceKind, Span, Step};
use crate::{Context, File, Format, Item, ItemKind, Problem, Severity, Target, target_in, yaml};
use ide_docker::dockerfile::{self, Dockerfile, Files, Project, closest, join, parent};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

/// Files read for one Compose file, included ones and their own includes.
const MAX_FILES: usize = 30;

const TOP: [&str; 8] = ["version", "name", "networks", "volumes", "configs", "secrets", "include", "models"];

/// Whether the file is a Compose file: by its name, or by its top-level keys.
pub fn applies(path: &Path, document: &Node) -> bool {
    if is_named(path) {
        return true;
    }
    let keys = document.entries();
    let known = |e: &Entry| e.key == "services" || TOP.contains(&e.key.as_str()) || e.key.starts_with("x-");
    document.get("services").is_some_and(|s| !s.entries().is_empty()) && keys.iter().all(known)
}

fn is_named(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(names_compose)
}

fn names_compose(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let stem = name.strip_suffix(".yml").or_else(|| name.strip_suffix(".yaml"));
    stem.is_some_and(|s| {
        ["compose", "docker-compose"]
            .iter()
            .any(|p| s == *p || s.strip_prefix(p).is_some_and(|r| r.starts_with(['.', '-'])))
    })
}

/// A piece of a string with its place: the whole node when the text is written otherwise (escapes, an alias).
#[derive(Clone)]
struct Text<'n> {
    value: &'n str,
    at: Span,
    exact: bool,
}

impl<'n> Text<'n> {
    fn of(text: &str, node: &'n Node) -> Option<Self> {
        let value = node.as_str()?;
        let raw = text.get(node.span.clone()).unwrap_or_default();
        let lead = usize::from(raw.starts_with(['"', '\'']));
        let exact = raw.get(lead..).is_some_and(|r| r.starts_with(value)) && !value.is_empty();
        let start = node.span.start + lead;
        Some(Self { value, at: if exact { start..start + value.len() } else { node.span.clone() }, exact })
    }

    fn part(&self, part: Span) -> Text<'n> {
        let at = if self.exact { self.at.start + part.start..self.at.start + part.end } else { self.at.clone() };
        Text { value: &self.value[part], at, exact: self.exact }
    }

    fn holds(&self, offset: usize) -> bool {
        self.at.start <= offset && offset <= self.at.end
    }
}

/// `$NAME` or `${NAME…}` in a value.
struct Var<'n> {
    name: Text<'n>,
    /// `:-`, `-`, `:+`, `+`, `:?`, `?`: a missing value is dealt with.
    handled: bool,
}

/// The variables of a value; an error for a `${` that Compose refuses.
fn variables<'n>(of: &Text<'n>) -> (Vec<Var<'n>>, Vec<(Span, &'static str)>) {
    let (mut found, mut errors) = (Vec::new(), Vec::new());
    let text = of.value;
    let mut at = 0;
    while let Some(i) = text[at..].find('$').map(|i| at + i) {
        let rest = &text[i + 1..];
        if rest.starts_with('$') {
            at = i + 2;
            continue;
        }
        let braced = rest.starts_with('{');
        let start = i + 1 + usize::from(braced);
        let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let len = text[start..].find(|c| !word(c)).unwrap_or(text.len() - start);
        let end = start + len;
        at = end.max(i + 1);
        let name_ok = len > 0 && !text[start..].starts_with(|c: char| c.is_ascii_digit());
        let after = &text[end..];
        let handled = [":-", ":+", ":?", "-", "+", "?"].iter().any(|op| after.starts_with(op));
        if !name_ok && !braced {
            // `$(date)`, `$1`: left as it is.
            continue;
        }
        if !name_ok {
            let message = "A variable name is expected after `${`; write `$${` for the text itself";
            errors.push((of.part(i..start).at, message));
            continue;
        }
        if braced && !(after.starts_with('}') || handled && after.contains('}')) {
            let closed = after.contains('}');
            let message = if closed { "Not supported inside `${…}`" } else { "Closing `}` is missing" };
            errors.push((of.part(i..end).at, message));
            continue;
        }
        found.push(Var { name: of.part(start..end), handled: braced && handled });
    }
    (found, errors)
}

/// Every string of a document that Compose puts variables into: the values, not the keys.
fn strings<'n>(text: &str, node: &'n Node, out: &mut Vec<Text<'n>>) {
    match &node.data {
        Data::String(_) => out.extend(Text::of(text, node)),
        Data::Array(items) => items.iter().for_each(|n| strings(text, n, out)),
        Data::Object(entries) => entries.iter().for_each(|e| strings(text, &e.value, out)),
        _ => {}
    }
}

/// A path to a file here, not a URL, a variable or a folder of the user's.
fn is_local(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['$', '\\'])
        && !path.contains("://")
        && !path.starts_with(['/', '~'])
        && !path.starts_with("git@")
        && !path.starts_with("github.com/")
        && path.as_bytes().get(1) != Some(&b':')
}

/// The names under a top-level section of this file and of the ones it includes.
#[derive(Default)]
struct Names {
    sections: BTreeMap<&'static str, BTreeSet<String>>,
}

const SECTIONS: [&str; 5] = ["services", "networks", "volumes", "configs", "secrets"];

impl Names {
    fn add(&mut self, document: &Node) {
        for section in SECTIONS {
            let keys = document.get(section).map(Node::entries).unwrap_or_default();
            self.sections.entry(section).or_default().extend(keys.iter().map(|e| e.key.clone()));
        }
    }

    fn has(&self, section: &str, name: &str) -> bool {
        self.sections.get(section).is_some_and(|s| s.contains(name))
    }

    fn near(&self, section: &str, name: &str) -> Option<&str> {
        closest(name, self.sections.get(section)?.iter().map(String::as_str))
    }
}

struct Compose<'a> {
    text: &'a str,
    document: &'a Node,
    /// The files around, and the folder of this one.
    files: Option<(&'a dyn Files, String)>,
    names: Names,
    /// An included file could not be read.
    unknown: bool,
    found: Vec<Problem>,
}

fn load(files: &dyn Files, path: &str) -> Option<(String, Vec<Node>)> {
    let text = files.read(path)?;
    let documents = crate::documents(Format::Yaml, &text).0;
    Some((text, documents))
}

/// The paths of an `include` entry or an `env_file`: a string, a list, or `path:` with either.
fn paths<'n>(text: &str, node: &'n Node) -> Vec<(Text<'n>, bool)> {
    match &node.data {
        Data::String(_) => Text::of(text, node).map(|t| (t, true)).into_iter().collect(),
        Data::Array(items) => items.iter().flat_map(|n| paths(text, n)).collect(),
        Data::Object(_) => {
            let required = !matches!(node.get("required").map(|r| &r.data), Some(Data::Bool(false)));
            let own = node.get("path").map(|p| paths(text, p)).unwrap_or_default();
            own.into_iter().map(|(t, r)| (t, r && required)).collect()
        }
        _ => Vec::new(),
    }
}

fn services(document: &Node) -> &[Entry] {
    document.get("services").map(Node::entries).unwrap_or_default()
}

/// The items of a list, or the keys of a mapping: both forms of `depends_on`, `networks`…
fn references<'n>(text: &str, node: &'n Node) -> Vec<(Text<'n>, Option<&'n Node>)> {
    match &node.data {
        Data::Array(items) => items.iter().filter_map(|n| Some((Text::of(text, n)?, None))).collect(),
        Data::Object(entries) => {
            let key = |e: &'n Entry| Text { value: &e.key, at: e.key_span.clone(), exact: false };
            entries.iter().map(|e| (key(e), Some(&e.value))).collect()
        }
        _ => Vec::new(),
    }
}

/// `build:` of a service, with its files found.
struct Build<'n> {
    context: Option<Text<'n>>,
    dockerfile: Option<Text<'n>>,
    target: Option<Text<'n>>,
    args: Vec<Text<'n>>,
    /// The folder, when it is here.
    folder: Option<String>,
    /// The Dockerfile, when its place can be told.
    file: Option<String>,
}

fn build<'n>(text: &str, service: &'n Node, folder: &str) -> Option<Build<'n>> {
    let node = service.get("build")?;
    let string = |key: &str| node.get(key).and_then(|n| Text::of(text, n));
    let context = Text::of(text, node).or_else(|| string("context"));
    let inline = node.get("dockerfile_inline").is_some();
    let dockerfile = string("dockerfile").filter(|_| !inline);
    let args = node.get("args").map(|a| references(text, a)).unwrap_or_default().into_iter().map(|(arg, _)| {
        let end = arg.value.find('=').unwrap_or(arg.value.len());
        arg.part(0..end)
    });
    let path = context.as_ref().map_or(".", |c| c.value);
    let place = (path == "." || is_local(path)).then(|| join(folder, path));
    let file = match (&place, &dockerfile) {
        _ if inline => None,
        (Some(place), Some(file)) => is_local(file.value).then(|| join(place, file.value)),
        (Some(place), None) => Some(join(place, "Dockerfile")),
        (None, _) => None,
    };
    Some(Build { target: string("target"), args: args.collect(), context, dockerfile, folder: place, file })
}

impl<'a> Compose<'a> {
    fn new(text: &'a str, document: &'a Node, project: Option<&Project<'a>>) -> Self {
        let files = project.map(|p| (p.files, parent(p.path).to_owned()));
        let mut own = Self { text, document, files, names: Names::default(), unknown: false, found: Vec::new() };
        own.names.add(document);
        if let Some(project) = project {
            let folder = parent(project.path);
            let name = project.path.rsplit('/').next().unwrap_or_default();
            let others = project.files.list(folder).into_iter().filter(|(n, _)| n != name && names_compose(n));
            // `compose.override.yaml` and the like are merged with this file: a name may be in any of them.
            for (other, _) in others.take(MAX_FILES) {
                let path = join(folder, &other);
                if let Some((text, documents)) = load(project.files, &path) {
                    for document in &documents {
                        own.names.add(document);
                        own.include(project.files, folder, document, &text);
                    }
                }
            }
            own.include(project.files, folder, document, text);
        }
        own.unknown |= own.files.is_none() && document.get("include").is_some();
        own
    }

    /// Takes in the names of the included files, and of the ones they include.
    fn include(&mut self, files: &dyn Files, folder: &str, document: &Node, text: &str) {
        let list = |folder: &str, document: &Node, text: &str| -> Vec<Option<String>> {
            let all = document.get("include").map(|i| paths(text, i)).unwrap_or_default();
            all.iter().map(|(p, _)| is_local(p.value).then(|| join(folder, p.value))).collect()
        };
        let mut queue = list(folder, document, text);
        let mut seen = BTreeSet::new();
        while let Some(path) = queue.pop() {
            let Some(path) = path else {
                self.unknown = true;
                continue;
            };
            if seen.len() == MAX_FILES || !seen.insert(path.clone()) {
                continue;
            }
            let Some((text, documents)) = load(files, &path) else {
                self.unknown = true;
                continue;
            };
            for document in &documents {
                self.names.add(document);
                queue.extend(list(parent(&path), document, &text));
            }
        }
    }

    fn add(&mut self, span: Span, severity: Severity, code: &'static str, message: String) {
        self.found.push(Problem { severity, ..Problem::error(span, message, code) });
    }

    fn check(mut self) -> Vec<Problem> {
        for service in services(self.document) {
            self.service(service);
        }
        self.cycles();
        self.ports();
        self.files_named();
        self.interpolation();
        self.found
    }

    /// A reference to something no file declares.
    fn undeclared(&mut self, section: &str, name: &Text<'_>) {
        if name.value.contains('$') || self.names.has(section, name.value) || self.unknown {
            return;
        }
        let what = section.trim_end_matches('s');
        let mut message = format!("There is no {what} `{}`", name.value);
        if section != "services" {
            message += &format!(": declare it under `{section}:` at the end of the file");
        }
        if let Some(near) = self.names.near(section, name.value) {
            message = format!("There is no {what} `{}`. Did you mean `{near}`?", name.value);
        }
        self.add(name.at.clone(), Severity::Error, "undeclared-reference", message);
    }

    fn service(&mut self, entry: &'a Entry) {
        let (text, service) = (self.text, &entry.value);
        let list = |key: &str| service.get(key).map(|n| references(text, n)).unwrap_or_default();
        // With `required: false` too: it is only about a service that does not start.
        for (name, _) in list("depends_on") {
            self.undeclared("services", &name);
        }
        for (link, _) in list("links") {
            let end = link.value.find(':').unwrap_or(link.value.len());
            self.undeclared("services", &link.part(0..end));
        }
        for (from, _) in list("volumes_from").into_iter().filter(|(f, _)| !f.value.starts_with("container:")) {
            let end = from.value.find(':').unwrap_or(from.value.len());
            self.undeclared("services", &from.part(0..end));
        }
        for (network, _) in list("networks").into_iter().filter(|(n, _)| n.value != "default") {
            self.undeclared("networks", &network);
        }
        for section in ["configs", "secrets"] {
            for node in service.get(section).into_iter().flat_map(items) {
                if let Some(name) = Text::of(text, node).or_else(|| Text::of(text, node.get("source")?)) {
                    self.undeclared(section, &name);
                }
            }
        }
        for node in service.get("volumes").into_iter().flat_map(items) {
            self.volume(node);
        }
        for key in ["network_mode", "ipc", "pid"] {
            if let Some(mode) = service.get(key).and_then(|n| Text::of(text, n))
                && mode.value.starts_with("service:")
            {
                self.undeclared("services", &mode.part(8..mode.value.len()));
            }
        }
        self.extends(service);
        self.build(service);
    }

    fn volume(&mut self, node: &'a Node) {
        let text = self.text;
        let (source, bind) = match Text::of(text, node) {
            Some(volume) => {
                // `C:\data:/data`, `data:/data:ro`, and `/data` alone, which has no name.
                let drive = usize::from(volume.value.as_bytes().get(1) == Some(&b':')) * 2;
                let Some(end) = volume.value[drive..].find(':').map(|i| i + drive) else { return };
                (volume.part(0..end), None)
            }
            None => {
                let kind = node.get("type").and_then(Node::as_str);
                let Some(source) = node.get("source").and_then(|s| Text::of(text, s)) else { return };
                (source, Some(kind == Some("bind")))
            }
        };
        let is_path =
            source.value.starts_with(['.', '/', '~', '$', '\\']) || source.value.as_bytes().get(1) == Some(&b':');
        match bind {
            None if !is_path => self.undeclared("volumes", &source),
            Some(false) if node.get("type").and_then(Node::as_str) == Some("volume") => {
                self.undeclared("volumes", &source)
            }
            _ if is_local(source.value) => {
                if self.entry(source.value) != Some(None) {
                    return;
                }
                let file = source.value.rsplit('/').next().is_some_and(|n| n.trim_start_matches('.').contains('.'));
                let (severity, message) = if bind == Some(true) {
                    (Severity::Warning, format!("There is no `{}`", source.value))
                } else if file {
                    (
                        Severity::Warning,
                        format!("There is no `{}`: Docker makes an empty folder with this name", source.value),
                    )
                } else {
                    (Severity::Hint, format!("There is no `{}` yet: Docker makes an empty folder", source.value))
                };
                self.add(source.at.clone(), severity, "missing-path", message);
            }
            _ => {}
        }
    }

    /// What is at `path` from this file: `None` when that cannot be told, or when a build makes it.
    fn entry(&self, path: &str) -> Option<Option<dockerfile::Entry>> {
        let (files, folder) = self.files.as_ref()?;
        let path = join(folder, path);
        // Above the project nothing is known.
        if path.starts_with("..") {
            return None;
        }
        let found = files.entry(&path);
        (found.is_some() || !files.generated(&path)).then_some(found)
    }

    fn missing(&mut self, path: &Text<'_>, severity: Severity) {
        if is_local(path.value) && self.entry(path.value) == Some(None) {
            let message = format!("There is no `{}`", path.value);
            self.add(path.at.clone(), severity, "missing-file", message);
        }
    }

    fn extends(&mut self, service: &'a Node) {
        let text = self.text;
        let Some(extends) = service.get("extends") else { return };
        let Some(name) = Text::of(text, extends).or_else(|| Text::of(text, extends.get("service")?)) else { return };
        let Some(file) = extends.get("file").and_then(|f| Text::of(text, f)) else {
            self.undeclared("services", &name);
            return;
        };
        self.missing(&file, Severity::Error);
        let Some((files, folder)) = self.files.as_ref().filter(|_| is_local(file.value)) else { return };
        let Some((_, documents)) = load(*files, &join(folder, file.value)) else { return };
        let known: Vec<String> = documents.iter().flat_map(services).map(|e| e.key.clone()).collect();
        if !name.value.contains('$') && !known.iter().any(|k| k == name.value) {
            self.undeclared_in(&name, &known, file.value);
        }
    }

    fn undeclared_in(&mut self, name: &Text<'_>, known: &[String], file: &str) {
        let mut message = format!("There is no service `{}` in `{file}`", name.value);
        if let Some(near) = closest(name.value, known.iter().map(String::as_str)) {
            message += &format!(". Did you mean `{near}`?");
        }
        self.add(name.at.clone(), Severity::Error, "undeclared-reference", message);
    }

    fn build(&mut self, service: &'a Node) {
        let Some((files, folder)) = self.files.clone() else { return };
        let Some(build) = build(self.text, service, &folder) else { return };
        if let (Some(context), Some(place)) = (&build.context, &build.folder)
            && !place.starts_with("..")
            && files.entry(place).is_none()
        {
            let message = format!("There is no folder `{}`", context.value);
            self.add(context.at.clone(), Severity::Error, "missing-context", message);
            return;
        }
        let Some(path) = build.file.as_ref().filter(|p| !p.starts_with("..")) else { return };
        let Some(text) = files.read(path) else {
            if files.entry(path).is_none() && !files.generated(path) {
                let (at, message) = match (&build.dockerfile, &build.context) {
                    (Some(file), _) => {
                        (file.at.clone(), format!("There is no `{path}`: the path starts from the build context"))
                    }
                    (None, Some(context)) => (context.at.clone(), format!("There is no `{path}`")),
                    (None, None) => return,
                };
                self.add(at, Severity::Error, "missing-dockerfile", message);
            }
            return;
        };
        let dockerfile = Dockerfile::new(&text);
        if let Some(target) = build.target.as_ref().filter(|t| !t.value.contains('$') && !t.value.is_empty()) {
            let number = target.value.parse::<usize>().is_ok_and(|n| n < dockerfile.stage_count());
            let stages: Vec<&str> = dockerfile.stages().map(|(n, _)| n).collect();
            if !number && !stages.iter().any(|s| s.eq_ignore_ascii_case(target.value)) {
                let mut message = format!("There is no stage `{}` in `{path}`", target.value);
                if let Some(near) = closest(target.value, stages) {
                    message += &format!(". Did you mean `{near}`?");
                }
                self.add(target.at.clone(), Severity::Error, "unknown-target", message);
            }
        }
        let args: Vec<&str> = dockerfile.args().map(|(n, _)| n).collect();
        for arg in build.args.iter().filter(|a| !a.value.is_empty() && !a.value.contains('$')) {
            if !args.contains(&arg.value) && !dockerfile::is_known_arg(arg.value) {
                let near = closest(arg.value, args.iter().copied());
                let near = near.map_or(String::new(), |n| format!(". Did you mean `{n}`?"));
                let message = format!("`{path}` has no `ARG {}`{near}", arg.value);
                self.add(arg.at.clone(), Severity::Warning, "unknown-arg", message);
            }
        }
    }

    /// Services that wait for each other.
    fn cycles(&mut self) {
        let all = services(self.document);
        let index: HashMap<&str, usize> = all.iter().enumerate().map(|(i, e)| (e.key.as_str(), i)).collect();
        let edges: Vec<Vec<(usize, Span)>> = all
            .iter()
            .map(|e| {
                let lists = ["depends_on", "links", "volumes_from"].iter().filter_map(|k| e.value.get(k));
                let lists = lists.flat_map(|n| references(self.text, n)).map(|(t, _)| t);
                let modes = ["network_mode", "ipc", "pid"].iter().filter_map(|k| Text::of(self.text, e.value.get(k)?));
                let modes = modes.filter(|m| m.value.starts_with("service:")).map(|m| m.part(8..m.value.len()));
                let needs = lists.chain(modes);
                needs.filter_map(|t| Some((*index.get(t.value.split(':').next()?)?, t.at))).collect()
            })
            .collect();
        // 1: on the way, 2: done.
        let mut state = vec![0u8; all.len()];
        for start in 0..all.len() {
            let mut way = vec![(start, 0)];
            if state[start] != 0 {
                continue;
            }
            state[start] = 1;
            while let Some((at, next)) = way.last_mut() {
                let Some((to, span)) = edges[*at].get(*next).cloned() else {
                    state[*at] = 2;
                    way.pop();
                    continue;
                };
                *next += 1;
                match state[to] {
                    0 => {
                        state[to] = 1;
                        way.push((to, 0));
                    }
                    1 => {
                        let from = way.iter().position(|(s, _)| *s == to).unwrap_or(0);
                        let names: Vec<&str> =
                            way[from..].iter().map(|(s, _)| *s).chain([to]).map(|s| all[s].key.as_str()).collect();
                        let message = if names.len() == 2 {
                            "A service cannot depend on itself".to_owned()
                        } else {
                            format!("These services wait for each other: {}", names.join(" → "))
                        };
                        self.add(span, Severity::Error, "dependency-cycle", message);
                    }
                    _ => {}
                }
            }
        }
    }

    /// Host ports two services publish.
    fn ports(&mut self) {
        let mut taken: Vec<(Port, &str, BTreeSet<&str>)> = Vec::new();
        for entry in services(self.document) {
            let profiles: BTreeSet<&str> =
                entry.value.get("profiles").into_iter().flat_map(items).filter_map(Node::as_str).collect();
            for node in entry.value.get("ports").into_iter().flat_map(items) {
                let Some(port) = Port::of(self.text, node) else { continue };
                let together = |p: &BTreeSet<&str>| p.is_empty() || profiles.is_empty() || !p.is_disjoint(&profiles);
                let other = taken.iter().find(|(p, _, with)| p.clashes(&port) && together(with));
                if let Some((_, other, _)) = other {
                    let what = if port.first == port.last {
                        format!("Port {}", port.first)
                    } else {
                        format!("A port of {}-{}", port.first, port.last)
                    };
                    let message = match *other == entry.key {
                        true => format!("{what} of the host is published twice"),
                        false => format!("{what} of the host is already taken by `{other}`"),
                    };
                    self.add(node.span.clone(), Severity::Warning, "port-taken", message);
                }
                taken.push((port, &entry.key, profiles.clone()));
            }
        }
    }

    /// `include`, `env_file`, and the files of `configs` and `secrets`.
    fn files_named(&mut self) {
        let text = self.text;
        let mut named = self.document.get("include").map(|i| paths(text, i)).unwrap_or_default();
        for service in services(self.document) {
            named.extend(service.value.get("env_file").map(|e| paths(text, e)).unwrap_or_default());
        }
        for (path, _) in named.into_iter().filter(|(_, required)| *required) {
            self.missing(&path, Severity::Error);
        }
        for section in ["configs", "secrets"] {
            for entry in self.document.get(section).map(Node::entries).unwrap_or_default() {
                if let Some(file) = entry.value.get("file").and_then(|f| Text::of(text, f)) {
                    self.missing(&file, Severity::Warning);
                }
            }
        }
    }

    fn interpolation(&mut self) {
        let mut values = Vec::new();
        strings(self.text, self.document, &mut values);
        let env = self.files.as_ref().and_then(|(files, folder)| dotenv(*files, folder));
        for value in values.iter().filter(|v| v.value.contains('$')) {
            let (vars, errors) = variables(value);
            for (at, message) in errors {
                self.add(at, Severity::Error, "interpolation", message.to_owned());
            }
            let Some((path, _, known)) = &env else { continue };
            for var in vars.iter().filter(|v| !v.handled) {
                let name = var.name.value;
                let elsewhere = name.starts_with("COMPOSE_")
                    || ["HOME", "USER", "PWD", "PATH", "UID", "GID", "HOSTNAME"].contains(&name);
                if !elsewhere && !known.iter().any(|k| k.name == name) {
                    let message = format!("`{path}` does not set `{name}`: without it in the shell the value is empty");
                    self.add(var.name.at.clone(), Severity::Hint, "unset-variable", message);
                }
            }
        }
    }
}

/// `.env` next to the Compose file: its path, text and variables.
fn dotenv(files: &dyn Files, folder: &str) -> Option<(String, String, Vec<crate::names::Names>)> {
    let path = join(folder, ".env");
    let text = files.read(&path)?;
    let names = crate::names(File { format: Format::Dotenv, path: Path::new(".env"), text: &text });
    Some((path, text, names))
}

fn items(node: &Node) -> &[Node] {
    match &node.data {
        Data::Array(items) => items,
        _ => &[],
    }
}

struct Port {
    /// Empty: every address.
    address: String,
    first: u16,
    last: u16,
    udp: bool,
}

impl Port {
    fn of(text: &str, node: &Node) -> Option<Self> {
        if let Data::Object(_) = node.data {
            let value = |key: &str| node.get(key).map(|n| n.to_json().to_string().trim_matches('"').to_owned());
            let (first, last) = range(&value("published")?)?;
            let udp = value("protocol").as_deref() == Some("udp");
            return Some(Self { address: any(&value("host_ip").unwrap_or_default()), first, last, udp });
        }
        let written = match node.as_str() {
            Some(value) => value,
            None => text.get(node.span.clone())?,
        };
        let (ports, protocol) = written.split_once('/').unwrap_or((written, "tcp"));
        let (host, _) = ports.rsplit_once(':')?;
        let (address, published) = host.rsplit_once(':').unwrap_or(("", host));
        let (first, last) = range(published)?;
        Some(Self { address: any(address), first, last, udp: protocol == "udp" })
    }

    fn clashes(&self, other: &Self) -> bool {
        self.udp == other.udp
            // One port out of a range is free to be another.
            && ((self.first == self.last && other.first == other.last && self.first == other.first)
                || (self.first, self.last) == (other.first, other.last))
            && (self.address.is_empty() || other.address.is_empty() || self.address == other.address)
    }
}

fn any(address: &str) -> String {
    let address = address.trim_matches(['[', ']']);
    if matches!(address, "0.0.0.0" | "::") { String::new() } else { address.to_owned() }
}

fn range(ports: &str) -> Option<(u16, u16)> {
    let (first, last) = ports.split_once('-').unwrap_or((ports, ports));
    Some((first.parse().ok()?, last.parse().ok()?)).filter(|(a, _)| *a != 0)
}

pub fn check(text: &str, document: &Node, context: &Context<'_>) -> Vec<Problem> {
    Compose::new(text, document, context.project.as_ref()).check()
}

/// What the scalar at the caret is.
enum Spot<'n> {
    /// A variable: `${NAME}`.
    Var(Text<'n>),
    /// A file or folder, from the folder of the Compose file.
    Path(Text<'n>),
    /// The Dockerfile, from the context.
    Dockerfile(Text<'n>, Build<'n>),
    Target(Text<'n>, Build<'n>),
    Arg(Text<'n>, Build<'n>),
    /// A service of another file.
    Extends(Text<'n>, String),
}

fn spot<'n>(text: &str, document: &'n Node, offset: usize, folder: &str) -> Option<Spot<'n>> {
    let place = document.locate(offset)?;
    let keys: Vec<&str> = place
        .path
        .iter()
        .filter_map(|s| match s {
            Step::Key(k) => Some(k.as_str()),
            Step::Index(_) => None,
        })
        .collect();
    let service = || document.get("services")?.get(keys.get(1)?);
    let node = match place.kind {
        PlaceKind::Value(node) => node,
        PlaceKind::Key(entry) => {
            let name = Text { value: &entry.key, at: entry.key_span.clone(), exact: false };
            return matches!(keys[..], ["services", _, "build", "args"])
                .then(|| Some(Spot::Arg(name, build(text, service()?, folder)?)))
                .flatten();
        }
    };
    let value = match Text::of(text, node) {
        Some(value) => value,
        // Nothing written yet.
        None if matches!(node.data, Data::Null | Data::Missing) => Text { value: "", at: offset..offset, exact: true },
        None => return None,
    };
    if let Some(var) = variables(&value).0.into_iter().find(|v| v.name.holds(offset)) {
        return Some(Spot::Var(var.name));
    }
    let build = || build(text, service()?, folder);
    match keys[..] {
        ["services", _, "build"] | ["services", _, "build", "context"] => Some(Spot::Path(value)),
        ["services", _, "build", "dockerfile"] => Some(Spot::Dockerfile(value, build()?)),
        ["services", _, "build", "target"] => Some(Spot::Target(value, build()?)),
        ["services", _, "build", "args"] => {
            let end = value.value.find('=').unwrap_or(value.value.len());
            if offset > value.at.start + end {
                return None;
            }
            Some(Spot::Arg(value.part(0..end), build()?))
        }
        ["services", _, "env_file"]
        | ["services", _, "env_file", "path"]
        | ["services", _, "extends", "file"]
        | ["include"]
        | ["include", "path"]
        | ["configs" | "secrets", _, "file"] => Some(Spot::Path(value)),
        ["services", _, "volumes"] | ["services", _, "volumes", "source"] => {
            let end = value.value.find(':').unwrap_or(value.value.len());
            (value.value.starts_with('.') && offset <= value.at.start + end).then(|| Spot::Path(value.part(0..end)))
        }
        ["services", _, "extends", "service"] => {
            let file = service()?.get("extends")?.get("file")?.as_str().filter(|f| is_local(f))?;
            Some(Spot::Extends(value, join(folder, file)))
        }
        _ => None,
    }
}

pub fn definition(of: File<'_>, document: &Node, offset: usize, context: &Context<'_>) -> Vec<Target> {
    let text = of.text;
    let Some(project) = context.project else { return Vec::new() };
    let folder = parent(project.path);
    let file = |path: String| -> Option<(String, Span)> {
        let entry = project.files.entry(&path)?;
        let path = if entry == dockerfile::Entry::Folder { join(&path, "Dockerfile") } else { path };
        (project.files.entry(&path) == Some(dockerfile::Entry::File)).then_some((path, 0..0))
    };
    let within = |build: Build<'_>, place: &dyn Fn(&Dockerfile) -> Option<Span>| -> Option<(String, Span)> {
        let path = build.file?;
        let span = place(&Dockerfile::new(&project.files.read(&path)?))?;
        Some((path, span))
    };
    let target = spot(text, document, offset, folder).and_then(|spot| match spot {
        Spot::Var(name) => {
            let (path, _, names) = dotenv(project.files, folder)?;
            let span = names.into_iter().find(|n| n.name == name.value)?.declared.pop()?;
            Some((path, span))
        }
        Spot::Path(path) => file(join(folder, path.value)).filter(|_| path.value == "." || is_local(path.value)),
        Spot::Dockerfile(_, build) => file(build.file?),
        Spot::Target(name, build) => within(build, &|d| {
            d.stages().filter(|(n, _)| n.eq_ignore_ascii_case(name.value)).last().map(|(_, at)| at.clone())
        }),
        Spot::Arg(name, build) => {
            within(build, &|d| d.args().find(|(n, _)| *n == name.value).map(|(_, at)| at.clone()))
        }
        Spot::Extends(name, path) => {
            let (_, documents) = load(project.files, &path)?;
            let entry = documents.iter().flat_map(services).find(|e| e.key == name.value)?;
            Some((path, entry.key_span.clone()))
        }
    });
    target.into_iter().map(|(path, span)| target_in(of, &project, &path, span)).collect()
}

/// The value of the variable at `offset`, from `.env`.
pub fn hover(text: &str, document: &Node, offset: usize, context: &Context<'_>) -> Option<(Span, String)> {
    let project = context.project?;
    let folder = parent(project.path);
    let Spot::Var(name) = spot(text, document, offset, folder)? else { return None };
    let (path, env, names) = dotenv(project.files, folder)?;
    let span = names.into_iter().find(|n| n.name == name.value)?.declared.pop()?;
    let line = env[span.start..].lines().next().unwrap_or_default();
    Some((name.at, format!("```dotenv\n{line}\n```\n\n`{path}`")))
}

pub fn complete(text: &str, document: &Node, offset: usize, context: &Context<'_>) -> Vec<Item> {
    let Some(project) = context.project else { return Vec::new() };
    let folder = parent(project.path);
    let item = |label: &str, insert: String, kind, detail: Option<String>, replace: Span| Item {
        label: label.to_owned(),
        kind,
        detail,
        documentation: None,
        insert,
        replace,
        deprecated: false,
        required: false,
    };
    if let Some((start, braced)) = open_variable(text, offset) {
        let Some((_, env, names)) = dotenv(project.files, folder) else { return Vec::new() };
        let end = offset
            + text[offset..].find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(text.len() - offset);
        let close = if braced && !text[end..].starts_with(['}', ':', '-', '?', '+']) { "\\}" } else { "" };
        let items = names.iter().map(|n| {
            let line = n.declared.last().and_then(|s| env[s.end..].lines().next()).unwrap_or_default();
            let value = line.trim_start().strip_prefix('=').map(|v| format!("= {}", v.trim()));
            item(&n.name, format!("{}{close}", n.name), ItemKind::Variable, value, start..end)
        });
        return items.collect();
    }
    let Some(spot) = spot(text, document, offset, folder) else { return Vec::new() };
    let inside = |build: Build<'_>, at: Span, names: &dyn Fn(&Dockerfile) -> Vec<String>| -> Vec<Item> {
        let text = build.file.and_then(|f| project.files.read(&f));
        let names = text.map(|t| names(&Dockerfile::new(&t))).unwrap_or_default();
        names.iter().map(|n| item(n, escape(n), ItemKind::Value, None, at.clone())).collect()
    };
    match spot {
        Spot::Target(name, build) => inside(build, name.at, &|d| d.stages().map(|(n, _)| n.to_owned()).collect()),
        Spot::Arg(name, build) => {
            let given: Vec<String> =
                build.args.iter().filter(|a| a.at != name.at).map(|a| a.value.to_owned()).collect();
            inside(build, name.at, &|d| {
                let mut names: Vec<String> = d.args().map(|(n, _)| n.to_owned()).collect();
                names.sort();
                names.dedup();
                names.retain(|n| !given.contains(n));
                names
            })
        }
        Spot::Extends(name, path) => {
            let documents = load(project.files, &path).map(|(_, d)| d).unwrap_or_default();
            let names = documents.iter().flat_map(services);
            names.map(|e| item(&e.key, escape(&e.key), ItemKind::Value, None, name.at.clone())).collect()
        }
        Spot::Path(path) => list(project.files, folder, &path, offset, &item),
        Spot::Dockerfile(path, build) => match build.folder {
            Some(folder) => list(project.files, &folder, &path, offset, &item),
            None => Vec::new(),
        },
        Spot::Var(_) => Vec::new(),
    }
}

type MakeItem<'a> = &'a dyn Fn(&str, String, ItemKind, Option<String>, Span) -> Item;

/// The files that can go on with `path`.
fn list(files: &dyn Files, base: &str, path: &Text<'_>, offset: usize, item: MakeItem<'_>) -> Vec<Item> {
    let typed = path.value.get(..offset.saturating_sub(path.at.start)).unwrap_or(path.value);
    if typed.starts_with(['/', '~', '$']) || !path.exact {
        return Vec::new();
    }
    let (folder, name) = typed.rsplit_once('/').unwrap_or((".", typed));
    let rest = &path.value[typed.len()..];
    let end = offset + rest.find('/').unwrap_or(rest.len());
    let mut names = files.list(&join(base, folder));
    names.retain(|(n, _)| n != ".git");
    names.sort_by(|a, b| (a.1 == dockerfile::Entry::File, &a.0).cmp(&(b.1 == dockerfile::Entry::File, &b.0)));
    let slash = rest.contains('/');
    let items = names.into_iter().map(|(n, e)| {
        let open = if e == dockerfile::Entry::Folder && !slash { "/" } else { "" };
        item(&n, format!("{}{open}", escape(&n)), ItemKind::File, None, offset - name.len()..end)
    });
    items.collect()
}

/// Where the variable being written at `offset` starts.
fn open_variable(text: &str, offset: usize) -> Option<(usize, bool)> {
    let before = text.get(..offset)?;
    let start = before.trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '_').len();
    let (head, braced) = match before[..start].strip_suffix("${") {
        Some(head) => (head, true),
        None => (before[..start].strip_suffix('$')?, false),
    };
    let line = head.rsplit('\n').next().unwrap_or_default();
    (!head.ends_with('$') && !line.trim_start().starts_with('#') && !line.contains(" #")).then_some((start, braced))
}

/// The build contexts a Compose file gives to the Dockerfile at `dockerfile`; both paths are from the project's root.
pub fn contexts(text: &str, path: &str, dockerfile: &str) -> Vec<String> {
    let documents = yaml::parse(text).0;
    let builds = documents.iter().flat_map(services).filter_map(|s| build(text, &s.value, parent(path)));
    builds.filter(|b| b.file.as_deref() == Some(dockerfile)).filter_map(|b| b.folder).collect()
}

/// A `target` with the Dockerfile it is a stage of, from the project's root.
pub struct StageTarget {
    pub name: String,
    pub at: Span,
    pub dockerfile: String,
}

/// The targets written out in the Compose file `path`.
pub fn targets(text: &str, document: &Node, path: &str) -> Vec<StageTarget> {
    let builds = services(document).iter().filter_map(|s| build(text, &s.value, parent(path)));
    let target = |b: Build<'_>| {
        let of = b.target.filter(|t| t.exact)?;
        Some(StageTarget { name: of.value.to_owned(), at: of.at, dockerfile: b.file? })
    };
    let mut found: Vec<StageTarget> = builds.filter_map(target).collect();
    // Services can share a `build` by an alias.
    found.sort_by_key(|t| t.at.start);
    found.dedup_by(|a, b| a.at == b.at);
    found
}

/// Whether a file called `name` can give a Dockerfile its context.
pub fn is_compose_name(name: &str) -> bool {
    names_compose(name)
}
