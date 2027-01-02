//! Stages, jobs and templates a GitLab CI pipeline names but does not have, and jobs that wait for or extend each
//! other, by the rules GitLab checks a configuration with.
//!
//! A file is checked as a part of its pipeline: the `.gitlab-ci.yml` at the root of the repository with the local files
//! it includes. What is included from elsewhere is not known, and so is every name it can bring.

use super::{Problem, documents, last, nearest, place, strings, visit, way};
use crate::value::{Data, Entry, Node};
use ide_docker::dockerfile::{self, Files};
use regex::Regex;
use std::collections::{HashMap, HashSet};

pub const UNDEFINED_STAGE: &str = "gitlab-ci-undefined-stage";
pub const UNDEFINED_JOB: &str = "gitlab-ci-undefined-job";
pub const UNDEFINED_REFERENCE: &str = "gitlab-ci-undefined-reference";
pub const CYCLIC: &str = "gitlab-ci-cyclic-jobs";

/// The pipeline of a repository.
pub const ROOT: &str = ".gitlab-ci.yml";

/// As many files as GitLab includes.
const MAX_FILES: usize = 150;
/// Names looked at for an `include` with a `*`.
const MAX_LISTED: usize = 20_000;

/// Top-level keys that are no jobs.
const KEYWORDS: [&str; 12] = [
    "after_script",
    "before_script",
    "cache",
    "default",
    "image",
    "include",
    "services",
    "spec",
    "stages",
    "types",
    "variables",
    "workflow",
];

const STAGES: [&str; 3] = ["build", "test", "deploy"];
/// In every pipeline.
const EDGES: [&str; 2] = [".pre", ".post"];

struct Source {
    path: String,
    text: String,
    documents: Vec<Node>,
}

impl Source {
    /// The top-level entries, but not the ones of a `spec:` header.
    fn entries(&self) -> impl Iterator<Item = &Entry> {
        let header = self.documents.len() > 1 && last(&self.documents[0], "spec").is_some();
        self.documents.iter().skip(usize::from(header)).flat_map(Node::entries)
    }
}

/// The files of a pipeline in the order GitLab merges them, the root last: a later file wins.
struct Sources<'f> {
    repository: &'f dyn Files,
    /// The file that is checked, as it is now.
    open: (&'f str, &'f str),
    files: Vec<Source>,
    seen: HashSet<String>,
    /// Some of what is included cannot be read here.
    unknown: bool,
}

/// What an `include` names: a path in the repository, or `None` for what comes from elsewhere.
fn includes(node: &Node, out: &mut Vec<Option<String>>) {
    match &node.data {
        Data::Null => {}
        Data::String(s) => out.push((!s.contains("://")).then(|| s.clone())),
        Data::Array(items) if !node.tagged => items.iter().for_each(|n| includes(n, out)),
        Data::Object(_) => out.push(last(node, "local").and_then(Node::as_str).map(str::to_owned)),
        _ => out.push(None),
    }
}

/// The files an `include` with a `*` matches, the way GitLab reads it: `**` also crosses folders. `None`: too many to
/// tell.
fn matching(files: &dyn Files, pattern: &str) -> Option<Vec<String>> {
    let expression = regex::escape(pattern).replace(r"\*\*", ".*?").replace(r"\*", "[^/]*");
    let expression = Regex::new(&format!("^{expression}$")).ok()?;
    let fixed = &pattern[..pattern.find('*')?];
    let start = fixed.rfind('/').map_or(".", |i| &fixed[..i]);
    let deep = pattern.contains("**");
    let depth = pattern.matches('/').count();
    let mut folders = vec![start.to_owned()];
    let (mut found, mut listed) = (Vec::new(), 0);
    while let Some(folder) = folders.pop() {
        for (name, entry) in files.list(&folder) {
            listed += 1;
            if listed > MAX_LISTED {
                return None;
            }
            let path = if folder == "." { name } else { format!("{folder}/{name}") };
            match entry {
                dockerfile::Entry::Folder if path != ".git" && (deep || path.matches('/').count() < depth) => {
                    folders.push(path)
                }
                dockerfile::Entry::File if expression.is_match(&path) => found.push(path),
                _ => {}
            }
        }
    }
    found.sort();
    Some(found)
}

impl Sources<'_> {
    fn load(&mut self, path: &str, text: String) {
        if !self.seen.insert(path.to_owned()) {
            return;
        }
        if self.seen.len() > MAX_FILES {
            self.unknown = true;
            return;
        }
        let Some(documents) = documents(&text) else {
            self.unknown = true;
            return;
        };
        let source = Source { path: path.to_owned(), text, documents };
        let mut included = Vec::new();
        source.entries().filter(|e| e.key == "include").for_each(|e| includes(&e.value, &mut included));
        for path in included {
            self.include(path.as_deref());
        }
        self.files.push(source);
    }

    fn include(&mut self, path: Option<&str>) {
        let path = path.map(|p| p.trim_start_matches('/')).filter(|p| !p.contains(['$', '\\']) && !p.contains(".."));
        let paths = match path {
            Some(pattern) if pattern.contains('*') => matching(self.repository, pattern),
            Some(path) => Some(vec![path.to_owned()]),
            None => None,
        };
        self.unknown |= paths.is_none();
        for path in paths.unwrap_or_default() {
            let text = if path == self.open.0 { Some(self.open.1.to_owned()) } else { self.repository.read(&path) };
            match text {
                Some(text) => self.load(&path, text),
                None => self.unknown = true,
            }
        }
    }
}

/// The files of the pipeline `path` belongs to; `None` when that cannot be told.
fn sources<'f>(repository: &'f dyn Files, path: &'f str, text: &'f str) -> Option<Sources<'f>> {
    let open = (path, text);
    let load = |from: &str, text: String| {
        let mut sources = Sources { repository, open, files: Vec::new(), seen: HashSet::new(), unknown: false };
        sources.load(from, text);
        sources.files.iter().any(|f| f.path == path).then_some(sources)
    };
    match repository.read(ROOT).filter(|_| path != ROOT) {
        Some(root) => load(ROOT, root),
        // A repository hosted elsewhere, with a sample or a template project in it.
        None => (file_name(path) == ROOT).then(|| load(path, text.to_owned())).flatten(),
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

enum Found<'a> {
    Here(&'a Node),
    Nowhere,
    Unknown,
}

enum Answer {
    Yes,
    No,
    Unknown,
}

struct Pipeline<'a> {
    files: &'a [Source],
    unknown: bool,
    /// Every top-level key with its values, a later one over an earlier one.
    top: HashMap<&'a str, Vec<(usize, &'a Node)>>,
    /// The stages; `None` when they are not known.
    stages: Option<Vec<&'a str>>,
}

/// A name that is put together when the pipeline is made.
fn is_dynamic(name: &str) -> bool {
    name.contains('$')
}

fn is_hidden(name: &str) -> bool {
    name.starts_with('.')
}

/// The jobs of this pipeline a `needs` list names, and whether each may be missing.
fn needed(node: &Node) -> Vec<(&Node, bool)> {
    let Data::Array(items) = &node.data else { return strings(node).into_iter().map(|n| (n, false)).collect() };
    if node.tagged {
        return Vec::new();
    }
    items.iter().filter_map(need).collect()
}

fn need(item: &Node) -> Option<(&Node, bool)> {
    if item.as_str().is_some() {
        return Some((item, false));
    }
    if ["project", "pipeline"].iter().any(|k| last(item, k).is_some()) {
        return None;
    }
    let optional = last(item, "optional").is_some_and(|o| !matches!(o.data, Data::Bool(false)));
    last(item, "job").filter(|j| j.as_str().is_some()).map(|job| (job, optional))
}

/// The `needs` in the `rules` of a job.
fn needed_in_rules(rules: &Node) -> Vec<(&Node, bool)> {
    match &rules.data {
        Data::Array(items) if !rules.tagged => {
            items.iter().filter_map(|rule| last(rule, "needs")).flat_map(needed).collect()
        }
        _ => Vec::new(),
    }
}

impl<'a> Pipeline<'a> {
    fn new(sources: &'a Sources<'_>) -> Self {
        let files = sources.files.as_slice();
        let mut top: HashMap<&str, Vec<(usize, &Node)>> = HashMap::new();
        for (i, file) in files.iter().enumerate() {
            for entry in file.entries() {
                top.entry(&entry.key).or_default().push((i, &entry.value));
            }
        }
        // `$[[ inputs.name ]]-build:` can be any job.
        let unknown = sources.unknown || top.keys().any(|k| is_dynamic(k));
        let stages = Self::stages(&top, files.len() - 1, unknown);
        Self { files, unknown, top, stages }
    }

    fn stages(top: &HashMap<&'a str, Vec<(usize, &'a Node)>>, root: usize, unknown: bool) -> Option<Vec<&'a str>> {
        if top.contains_key("types") {
            return None;
        }
        let all = top.get("stages").map_or(&[][..], Vec::as_slice);
        let own: Vec<_> = all.iter().filter(|(file, _)| *file == root).collect();
        // The root's own list replaces the included ones, whatever they are.
        let lists = if own.is_empty() { all.iter().collect() } else { own };
        if lists.is_empty() {
            return (!unknown).then(|| STAGES.into_iter().chain(EDGES).collect());
        }
        if unknown && lists.iter().any(|(file, _)| *file != root) {
            return None;
        }
        let mut stages = EDGES.to_vec();
        for (_, list) in lists {
            let Data::Array(items) = &list.data else { return None };
            if list.tagged || items.is_empty() {
                return None;
            }
            for item in items {
                match &item.data {
                    Data::String(s) if !is_dynamic(s) => stages.push(s),
                    Data::Number(_) | Data::Bool(_) => {}
                    _ => return None,
                }
            }
        }
        Some(stages)
    }

    fn own(&self, name: &str, key: &str) -> Option<(usize, &'a Node)> {
        let values = self.top.get(name)?.iter().rev();
        values.copied().find_map(|(file, value)| Some((file, last(value, key)?)))
    }

    fn parents(&self, name: &str) -> Vec<&'a str> {
        let extends = self.own(name, "extends").map(|(_, n)| strings(n)).unwrap_or_default();
        extends.into_iter().filter_map(Node::as_str).collect()
    }

    /// The value of `key` a job ends up with, its own or of what it extends.
    fn effective(&self, name: &'a str, key: &str, from: &mut Vec<&'a str>) -> Found<'a> {
        if let Some((_, node)) = self.own(name, key) {
            return Found::Here(node);
        }
        from.push(name);
        for parent in self.parents(name).into_iter().rev() {
            if from.contains(&parent) || !self.top.contains_key(parent) {
                return Found::Unknown;
            }
            match self.effective(parent, key, from) {
                Found::Nowhere => {}
                found => return found,
            }
        }
        Found::Nowhere
    }

    /// The value of `key` a job certainly ends up with.
    fn of_job(&self, name: &'a str, key: &str) -> Option<&'a Node> {
        if self.unknown {
            // A file that is not known can say more about any job; only the root has the last word.
            return self.own(name, key).filter(|(file, _)| *file == self.files.len() - 1).map(|(_, node)| node);
        }
        match self.effective(name, key, &mut Vec::new()) {
            Found::Here(node) => Some(node),
            _ => None,
        }
    }

    /// The jobs that run: what GitLab checks the stages and needs of. Templates may hold anything until one extends them.
    fn jobs(&self) -> impl Iterator<Item = &'a str> {
        let job = |(name, values): (&&'a str, &Vec<(usize, &'a Node)>)| {
            let runs = !is_hidden(name) && !KEYWORDS.contains(name);
            (runs && values.iter().any(|(_, v)| !v.entries().is_empty())).then_some(*name)
        };
        self.top.iter().filter_map(job)
    }

    fn has_job(&self, name: &str) -> bool {
        // `test 1/3` and `test: [linux, 1.2]` are jobs `parallel` makes.
        let made = |rest: &str| {
            let numbered = rest.strip_prefix(' ').and_then(|r| r.split_once('/'));
            rest.starts_with(": [")
                || numbered.is_some_and(|(n, of)| n.parse::<u32>().is_ok() && of.parse::<u32>().is_ok())
        };
        is_dynamic(name)
            || self.top.contains_key(name)
            || self.top.keys().any(|job| name.strip_prefix(job).is_some_and(made))
    }

    /// Whether the steps of a `!reference` after the job lead to a value.
    fn has_path(&self, name: &'a str, path: &[&str], from: &mut Vec<&'a str>) -> Answer {
        let mut unknown = false;
        for (_, value) in self.top.get(name).into_iter().flatten() {
            let mut node = *value;
            let mut found = Answer::Yes;
            for step in path {
                found = match &node.data {
                    Data::Object(_) => match last(node, step) {
                        Some(next) => {
                            node = next;
                            continue;
                        }
                        None if last(node, "<<").is_some() => Answer::Unknown,
                        None => Answer::No,
                    },
                    _ => Answer::Unknown,
                };
                break;
            }
            match found {
                Answer::Yes => return Answer::Yes,
                Answer::Unknown => unknown = true,
                Answer::No => {}
            }
        }
        from.push(name);
        for parent in self.parents(name) {
            if from.contains(&parent) {
                continue;
            }
            if !self.top.contains_key(parent) {
                unknown = true;
                continue;
            }
            match self.has_path(parent, path, from) {
                Answer::Yes => return Answer::Yes,
                Answer::Unknown => unknown = true,
                Answer::No => {}
            }
        }
        if unknown { Answer::Unknown } else { Answer::No }
    }

    /// The keys of a job and of what it extends.
    fn keys(&self, name: &'a str, from: &mut Vec<&'a str>) -> Vec<&'a str> {
        from.push(name);
        let values = self.top.get(name).into_iter().flatten();
        let mut keys: Vec<&str> = values.flat_map(|(_, v)| v.entries()).map(|e| e.key.as_str()).collect();
        for parent in self.parents(name) {
            if !from.contains(&parent) {
                keys.extend(self.keys(parent, from));
            }
        }
        keys
    }

    fn check(&self, file: usize) -> Vec<Problem> {
        let mut out = Vec::new();
        self.undefined_stages(file, &mut out);
        if !self.unknown {
            self.undefined_needs(file, &mut out);
            self.undefined_parents(file, &mut out);
            self.undefined_references(file, &mut out);
        }
        self.cyclic_parents(file, &mut out);
        self.cyclic_needs(file, &mut out);
        out.sort_by_key(|p| (p.span.start, p.span.end));
        out
    }

    /// The jobs and templates of a file.
    fn entries(&self, file: usize) -> impl Iterator<Item = &'a Entry> {
        self.files[file].entries().filter(|e| !KEYWORDS.contains(&e.key.as_str()))
    }

    /// Whether what `node` holds under `key` of `entry` counts: in a job when nothing overrides it, in a template when a
    /// job took such a value from somewhere.
    fn counts(&self, entry: &'a Entry, key: &str, node: &Node) -> bool {
        is_hidden(&entry.key) || self.of_job(&entry.key, key).is_some_and(|n| std::ptr::eq(n, node))
    }

    fn undefined_stages(&self, file: usize, out: &mut Vec<Problem>) {
        let Some(stages) = &self.stages else { return };
        let used = self.jobs().filter_map(|job| self.of_job(job, "stage")?.as_str());
        let missing: HashSet<&str> = used.filter(|s| !is_dynamic(s) && !stages.contains(s)).collect();
        for entry in self.entries(file) {
            let Some(node) = last(&entry.value, "stage") else { continue };
            let Some(name) = node.as_str().filter(|n| missing.contains(n)) else { continue };
            if self.counts(entry, "stage", node) {
                let message = "The pipeline has no stage '{name}'";
                self.report(file, node, UNDEFINED_STAGE, message, &[("name", name)], stages.iter().copied(), out);
            }
        }
    }

    fn undefined_needs(&self, file: usize, out: &mut Vec<Problem>) {
        type Read = for<'n> fn(&'n Node) -> Vec<(&'n Node, bool)>;
        let keys: [(&str, Read); 3] = [
            ("needs", needed),
            ("rules", needed_in_rules),
            ("dependencies", |n| strings(n).into_iter().map(|n| (n, false)).collect()),
        ];
        for (key, read) in keys {
            let undefined = |node: &'a Node| {
                let names = read(node).into_iter().filter(|(_, optional)| !optional);
                names.filter(|(n, _)| n.as_str().is_some_and(|n| !self.has_job(n))).map(|(n, _)| n).collect::<Vec<_>>()
            };
            let used = self.jobs().filter_map(|job| self.of_job(job, key)).flat_map(undefined);
            let missing: HashSet<&str> = used.filter_map(Node::as_str).collect();
            for entry in self.entries(file) {
                let Some(list) = last(&entry.value, key).filter(|list| self.counts(entry, key, list)) else { continue };
                for node in undefined(list) {
                    let Some(name) = node.as_str().filter(|n| missing.contains(n)) else { continue };
                    let jobs = self.jobs().filter(|j| *j != entry.key);
                    let message = "The pipeline has no job '{name}'";
                    self.report(file, node, UNDEFINED_JOB, message, &[("name", name)], jobs, out);
                }
            }
        }
    }

    /// Everything one may extend or refer to.
    fn templates(&self, but: &str) -> impl Iterator<Item = &'a str> {
        let name = move |name: &&'a str| !KEYWORDS.contains(name) && *name != but;
        self.top.keys().copied().filter(name).collect::<Vec<_>>().into_iter()
    }

    fn undefined_parents(&self, file: usize, out: &mut Vec<Problem>) {
        for entry in self.entries(file) {
            for node in last(&entry.value, "extends").map(strings).unwrap_or_default() {
                let Some(name) = node.as_str().filter(|n| !is_dynamic(n) && !self.top.contains_key(n)) else {
                    continue;
                };
                let message = "The pipeline has no job '{name}'";
                self.report(file, node, UNDEFINED_JOB, message, &[("name", name)], self.templates(&entry.key), out);
            }
        }
    }

    fn undefined_references(&self, file: usize, out: &mut Vec<Problem>) {
        let mut lists = Vec::new();
        for entry in self.files[file].entries() {
            visit(&entry.value, &mut |node| {
                if let (true, Data::Array(items)) = (node.tagged, &node.data) {
                    lists.push(items.as_slice());
                }
            });
        }
        for items in lists {
            let path: Option<Vec<&str>> = items.iter().map(|n| n.as_str().filter(|s| !is_dynamic(s))).collect();
            let Some((name, path)) = path.as_deref().and_then(<[&str]>::split_first) else { continue };
            let Some((name, _)) = self.top.get_key_value(name) else {
                let message = "The pipeline has no job '{name}'";
                self.report(file, &items[0], UNDEFINED_REFERENCE, message, &[("name", name)], self.templates(""), out);
                continue;
            };
            let missing = (1..=path.len())
                .find(|n| !matches!(self.has_path(name, &path[..*n], &mut Vec::new()), Answer::Yes))
                .filter(|n| matches!(self.has_path(name, &path[..*n], &mut Vec::new()), Answer::No));
            let Some(missing) = missing else { continue };
            let keys = if missing == 1 { self.keys(name, &mut Vec::new()) } else { Vec::new() };
            let object =
                std::iter::once(*name).chain(path[..missing - 1].iter().copied()).collect::<Vec<_>>().join(".");
            let values = [("object", object.as_str()), ("name", path[missing - 1])];
            let message = "'{object}' has no key '{name}'";
            self.report(file, &items[missing], UNDEFINED_REFERENCE, message, &values, keys, out);
        }
    }

    fn cyclic_parents(&self, file: usize, out: &mut Vec<Problem>) {
        let mut parents: HashMap<&str, Vec<&str>> = HashMap::new();
        for &name in self.top.keys() {
            let own = self.own(name, "extends");
            if own.is_some_and(|(at, _)| !self.unknown || at == self.files.len() - 1) {
                parents.insert(name, self.parents(name));
            }
        }
        for entry in self.entries(file).filter(|e| parents.contains_key(e.key.as_str())) {
            for node in last(&entry.value, "extends").map(strings).unwrap_or_default() {
                self.report_cycle(file, entry, node, &parents, "Cyclic 'extends': {cycle}", out);
            }
        }
    }

    fn cyclic_needs(&self, file: usize, out: &mut Vec<Problem>) {
        let mut needs: HashMap<&str, Vec<&str>> = HashMap::new();
        for job in self.jobs() {
            let names =
                self.of_job(job, "needs").map(needed).unwrap_or_default().into_iter().filter_map(|(n, _)| n.as_str());
            needs.insert(job, names.collect());
        }
        for entry in self.entries(file).filter(|e| !is_hidden(&e.key)) {
            let Some(list) = last(&entry.value, "needs").filter(|n| self.counts(entry, "needs", n)) else { continue };
            for (node, _) in needed(list) {
                self.report_cycle(file, entry, node, &needs, "Cyclic job dependency: {cycle}", out);
            }
        }
    }

    fn report_cycle(
        &self,
        file: usize,
        entry: &'a Entry,
        node: &'a Node,
        edges: &HashMap<&'a str, Vec<&'a str>>,
        message: &'static str,
        out: &mut Vec<Problem>,
    ) {
        let Some(name) = node.as_str() else { return };
        // The edge itself must count: a later file may have replaced it.
        if !edges.get(entry.key.as_str()).is_some_and(|to| to.contains(&name)) {
            return;
        }
        let Some(back) = way(edges, name, &entry.key) else { return };
        let cycle = std::iter::once(entry.key.as_str()).chain(back).collect::<Vec<_>>().join(" → ");
        self.report(file, node, CYCLIC, message, &[("cycle", &cycle)], [], out);
    }

    #[allow(clippy::too_many_arguments)]
    fn report<'n>(
        &self,
        file: usize,
        node: &Node,
        inspection: &'static str,
        message: &'static str,
        values: &[(&'static str, &str)],
        names: impl IntoIterator<Item = &'n str>,
        out: &mut Vec<Problem>,
    ) {
        let text = &self.files[file].text;
        let Some(span) = place(text, node) else { return };
        let mut names: Vec<&str> = names.into_iter().collect();
        names.sort_unstable();
        out.push(Problem {
            inspection,
            span,
            message,
            values: values.iter().map(|(k, v)| (*k, (*v).to_owned())).collect(),
            fix: nearest(text, node, names),
        });
    }
}

/// The problems of the file `path` of a repository, whose text is `text`; `None` when it belongs to no pipeline that is
/// known. `files`: the repository's.
pub fn check(text: &str, path: &str, files: &dyn Files) -> Option<Vec<Problem>> {
    let sources = sources(files, path, text)?;
    let file = sources.files.iter().position(|f| f.path == path)?;
    Some(Pipeline::new(&sources).check(file))
}
