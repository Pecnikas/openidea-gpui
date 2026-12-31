//! What the editor offers in a file: problems across files, hints, navigation and completion.

use super::super::{
    ConfFiles, Location, NameUse, Problem, Span, Suggestion, SuggestionKind, TextIndex, nearest, normalized,
};
use super::layers::{Entry, Found, Layer, Layers, Outcome, Reference, ValueKind};
use super::lex::{Tok, Token, tokens};
use super::parse::{IncludeKind, Member, Object, Part, Root, Value, render_path, render_segment};
use super::{secret, units};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

/// First path elements that libraries define in a `reference.conf` of their own, which is not read.
const LIBRARIES: &[&str] =
    &["akka", "pekko", "play", "slick", "ktor", "spray", "kamon", "lagom", "cinnamon", "alpakka"];

/// First path elements of Java's system properties, which substitutions see too.
const SYSTEM_PROPERTIES: &[&str] = &["java", "user", "os", "file", "path", "line", "sun", "jdk", "native", "awt"];

const MAX_SUGGESTIONS: usize = 1000;

/// A variable of the environment that a file reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvironmentVariable {
    pub name: String,
    /// Every use of it is `${?NAME}`.
    pub optional: bool,
    pub list: bool,
    /// The keys it gives a value to.
    pub keys: Vec<String>,
    /// The substitutions, in the file asked for.
    pub uses: Vec<Span>,
}

/// A key of one file that other layers set as well.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Override {
    pub path: String,
    pub span: Span,
    /// The layer and place of every other value.
    pub others: Vec<(Layer, Location)>,
}

impl Layers {
    fn file(&self, path: &Path) -> Option<usize> {
        self.files.iter().position(|f| f.path == path)
    }

    /// Everything wrong in the file `path`, by place.
    pub fn problems(&self, path: &Path) -> Vec<Problem> {
        let Some(file) = self.file(path) else { return Vec::new() };
        let mut out = self.files[file].tree.problems.clone();
        self.include_problems(file, &mut out);
        self.substitution_problems(file, &mut out);
        self.keys_not_in_main(file, &mut out);
        out.sort_by_key(|p| (p.span.start, p.span.end));
        out
    }

    fn include_problems(&self, file: usize, out: &mut Vec<Problem>) {
        for i in self.includes.iter().filter(|i| i.file == file && !i.include.target.is_empty()) {
            let (target, span) = (&i.include.target, i.include.target_span);
            match i.outcome {
                Outcome::Cycle => {
                    let message = format!("`{target}` includes this file again");
                    out.push(Problem::error(span, "hocon-include-cycle", message));
                }
                Outcome::Missing if i.include.required => {
                    let message =
                        format!("`{target}` is not next to this file; loading fails unless it is on the classpath");
                    out.push(Problem::warning(span, "hocon-include-missing", message));
                }
                Outcome::Missing => {
                    let message = format!("`{target}` is not next to this file; without it the include does nothing");
                    out.push(Problem::hint(span, "hocon-include-missing", message));
                }
                _ => {}
            }
        }
    }

    fn substitution_problems(&self, file: usize, out: &mut Vec<Problem>) {
        let mut known: Vec<String> = Vec::new();
        // A name used many times is looked for once.
        let mut hints: HashMap<String, String> = HashMap::new();
        for reference in self.references.iter().filter(|r| r.file == file && !r.optional && !r.path.is_empty()) {
            let written = render_path(&reference.path);
            let target = self.resolved(reference, reference.path.len() - 1);
            let mut others = self.mentions(&target).filter(|e| !(e.file == file && self.holds(e, reference)));
            if reference.direct
                && target == reference.owner
                && others.next().is_none()
                && self.application
                && self.is_complete()
            {
                let message = format!("`{written}` refers to itself and has no earlier value");
                out.push(Problem::error(reference.path_span, "hocon-self-reference", message));
            } else if self.is_unknown(reference, &target) {
                let hint = hints.entry(written.clone()).or_insert_with(|| {
                    if known.is_empty() {
                        known = self.by_path.keys().map(|p| render_path(p)).collect();
                        known.sort();
                    }
                    let hint = nearest(&written, known.iter().map(String::as_str));
                    hint.map_or(String::new(), |k| format!("; did you mean `{k}`?"))
                });
                let message = format!("No key `{written}` in this configuration{hint}");
                out.push(Problem::warning(reference.path_span, "hocon-unknown-key", message));
            }
        }
    }

    fn holds(&self, entry: &Entry, reference: &Reference) -> bool {
        entry.value_span.is_some_and(|v| v.start <= reference.span.start && reference.span.end <= v.end)
    }

    /// No file read sets the key, and nothing that is not read could.
    fn is_unknown(&self, reference: &Reference, target: &[String]) -> bool {
        if !self.application || !self.is_complete() || reference.list {
            return false;
        }
        let first = reference.path[0].as_str();
        if self.environment_variable(reference).is_some()
            || LIBRARIES.contains(&first)
            || SYSTEM_PROPERTIES.contains(&first)
            || self.mentions(target).next().is_some()
        {
            return false;
        }
        // `b = ${a} { c = 1 }` has all keys of `a` too; `a.0` may be an element of a list.
        let open = |path: &[String]| self.mentions(path).any(|e| e.open || e.kind == ValueKind::List);
        if (1..target.len()).any(|n| open(&target[..n]))
            || (1..reference.path.len()).any(|n| open(&reference.path[..n]))
        {
            return false;
        }
        // A later plain value of the same key hides this one, which is then never looked up.
        !self.mentions(&reference.owner).any(|e| {
            e.file == reference.file
                && reference.direct
                && e.span.start > reference.span.end
                && !e.open
                && !matches!(e.kind, ValueKind::Object | ValueKind::None)
        })
    }

    /// Keys an environment sets that `application.conf` does not know: most often a typo or a forgotten default.
    fn keys_not_in_main(&self, file: usize, out: &mut Vec<Problem>) {
        if !self.application || !matches!(self.files[file].layer, Layer::Environment(_)) || !self.is_complete() {
            return;
        }
        let Some(main) = self.files.iter().position(|f| f.layer == Layer::Main) else { return };
        let base = |e: &&Entry| {
            let root = self.files[e.file].root;
            root == main || self.files[root].layer == Layer::Reference
        };
        let known: HashSet<&[String]> = self.entries.iter().filter(base).map(|e| e.path.as_slice()).collect();
        let open: HashSet<&[String]> =
            self.entries.iter().filter(base).filter(|e| e.open).map(|e| e.path.as_slice()).collect();
        let name = self.files[main].path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let mut seen: HashSet<&[String]> = HashSet::new();
        for entry in self.entries.iter().filter(|e| e.file == file) {
            let path = entry.path.as_slice();
            let parent = &path[..path.len() - 1];
            let parent_known = parent.is_empty() || known.contains(parent);
            let filled_elsewhere = (1..path.len()).any(|n| open.contains(&path[..n]));
            // Of a whole new object only its own name is marked.
            if parent_known && !known.contains(path) && !filled_elsewhere && seen.insert(path) {
                let message = format!("`{}` is not in {name}", render_path(path));
                out.push(Problem::hint(entry.span, "hocon-not-in-main", message));
            }
        }
    }

    /// The values of the file that other layers replace or that replace theirs.
    pub fn overrides(&self, path: &Path) -> Vec<Override> {
        let Some(file) = self.file(path) else { return Vec::new() };
        let plain = |e: &&Entry| e.value_span.is_some() && e.kind != ValueKind::Object;
        let mut out: Vec<Override> = Vec::new();
        for entry in self.entries.iter().filter(|e| e.file == file).filter(plain) {
            let others: Vec<_> = self
                .mentions(&entry.path)
                .filter(plain)
                .filter(|e| self.files[e.file].path != path)
                .map(|e| (self.files[e.file].layer.clone(), self.location(e.file, e.span)))
                .collect();
            if !others.is_empty() {
                out.push(Override { path: render_path(&entry.path), span: entry.span, others });
            }
        }
        out
    }

    /// The variables of the environment the file reads, by name.
    pub fn environment(&self, path: &Path) -> Vec<EnvironmentVariable> {
        let Some(file) = self.file(path) else { return Vec::new() };
        let mut out: Vec<EnvironmentVariable> = Vec::new();
        for reference in self.references.iter().filter(|r| r.file == file) {
            let Some(name) = self.environment_variable(reference) else { continue };
            let i = out.iter().position(|v| v.name == name).unwrap_or_else(|| {
                let name = name.to_owned();
                out.push(EnvironmentVariable { name, optional: true, list: false, keys: vec![], uses: vec![] });
                out.len() - 1
            });
            let variable = &mut out[i];
            variable.optional &= reference.optional;
            variable.list |= reference.list;
            variable.uses.push(reference.span);
            let owner = render_path(&reference.owner);
            if !owner.is_empty() && !variable.keys.contains(&owner) {
                variable.keys.push(owner);
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// Markdown for the key, substitution or include at `offset`, and its range.
    pub fn hover(&self, path: &Path, offset: usize) -> Option<(Span, String)> {
        match self.found(path, offset)? {
            Found::Key { path: key, span } => Some((span, self.describe(&key))),
            Found::Reference { index, segment } => {
                let reference = &self.references[index];
                if let Some(name) = self.environment_variable(reference) {
                    return Some((reference.span, self.describe_variable(name, reference)));
                }
                let target = self.resolved(reference, segment);
                Some((reference.span, self.describe(&target)))
            }
            Found::Include(index) => {
                let i = &self.includes[index];
                let text = match i.outcome {
                    Outcome::File(file) => format!("`{}`", self.files[file].path.display()),
                    Outcome::Cycle => "Includes this file again".to_owned(),
                    Outcome::Missing => "No such file next to this one".to_owned(),
                    Outcome::External => "Not read: it is outside of this folder".to_owned(),
                };
                Some((i.include.target_span, text))
            }
        }
    }

    fn describe(&self, key: &[String]) -> String {
        let mut out = format!("**{}**", render_path(key).replace('*', "\\*"));
        let mut rows = Vec::new();
        for entry in self.definitions(key) {
            let file = &self.files[entry.file];
            let name = file.path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let line = TextIndex::new(&file.text).line_of(entry.span.start) + 1;
            let what = match entry.kind {
                ValueKind::Object => "object".to_owned(),
                ValueKind::List => match entry.elements.len() {
                    1 => "list of 1 element".to_owned(),
                    n => format!("list of {n} elements"),
                },
                ValueKind::None => "no value".to_owned(),
                _ => match self.shown(entry) {
                    Some(value) => {
                        let unit = entry.text.as_deref().and_then(units::describe);
                        let fence = if value.contains('`') { "``" } else { "`" };
                        format!("{fence}{value}{fence}{}", unit.map_or(String::new(), |u| format!(" ({u})")))
                    }
                    None => "value hidden".to_owned(),
                },
            };
            let row = format!("- {name}:{line}: {what}");
            if !rows.contains(&row) {
                rows.push(row);
            }
        }
        if rows.is_empty() {
            rows.push("Not set in the files here".to_owned());
        }
        out.push_str("\n\n");
        out.push_str(&rows.join("\n"));
        out
    }

    /// The value for a hint, unless it is a secret.
    fn shown(&self, entry: &Entry) -> Option<String> {
        let text = &self.files[entry.file].text;
        let value = self.value_at(entry)?;
        secret::shown(&entry.path, value, text)
    }

    fn value_at(&self, entry: &Entry) -> Option<&Value> {
        fn find(object: &Object, span: Span) -> Option<&Value> {
            object.members.iter().find_map(|m| {
                let Member::Field(field) = m else { return None };
                let value = field.value.as_ref()?;
                if value.span == span {
                    return Some(value);
                }
                if value.span.start > span.start || value.span.end < span.end {
                    return None;
                }
                value.parts.iter().find_map(|p| match p {
                    Part::Object(object) => find(object, span),
                    _ => None,
                })
            })
        }
        match &self.files[entry.file].tree.root {
            Root::Object(object) => find(object, entry.value_span?),
            Root::Array(_) => None,
        }
    }

    fn describe_variable(&self, name: &str, reference: &Reference) -> String {
        let owner = render_path(&reference.owner);
        let missing = match (reference.optional, reference.list) {
            (false, _) => "Loading fails when it is not set.".to_owned(),
            (true, _) if !reference.direct => "Left out of the list when it is not set.".to_owned(),
            (true, _) => {
                let earlier = self
                    .mentions(&reference.owner)
                    .filter(|e| e.value_span.is_some() && !self.holds(e, reference))
                    .filter(|e| e.file != reference.file || e.span.start < reference.span.start)
                    .last();
                match earlier {
                    Some(entry) => match self.shown(entry) {
                        Some(value) if !value.contains('`') => {
                            format!("When it is not set, `{owner}` keeps `{value}`.")
                        }
                        _ => format!("When it is not set, `{owner}` keeps its earlier value."),
                    },
                    None => format!("When it is not set, `{owner}` has no value from here."),
                }
            }
        };
        let list = if reference.list { format!(" A list: `{name}_0`, `{name}_1`…") } else { String::new() };
        format!("**{name}** – environment variable.{list}\n\n{missing}")
    }

    /// Where the key, substitution or include at `offset` leads: to every layer that sets the key.
    pub fn targets(&self, path: &Path, offset: usize) -> Vec<Location> {
        let Some(found) = self.found(path, offset) else { return Vec::new() };
        let key = match found {
            Found::Include(index) => {
                return match self.includes[index].outcome {
                    Outcome::File(file) => vec![self.location(file, Span::default())],
                    _ => Vec::new(),
                };
            }
            Found::Key { path, .. } => path,
            Found::Reference { index, segment } => self.resolved(&self.references[index], segment),
        };
        self.unique(self.definitions(&key).into_iter().map(|e| self.location(e.file, e.span)))
    }

    /// Every mention of the key at `offset`, substitutions included.
    pub fn references_at(&self, path: &Path, offset: usize) -> Vec<Location> {
        let key = match self.found(path, offset) {
            Some(Found::Key { path, .. }) => path,
            Some(Found::Reference { index, segment }) => {
                if let Some(name) = self.environment_variable(&self.references[index]) {
                    let same = |r: &&Reference| self.environment_variable(r) == Some(name);
                    let uses = self.references.iter().filter(same).map(|r| self.location(r.file, r.path_span));
                    return self.unique(uses);
                }
                self.resolved(&self.references[index], segment)
            }
            _ => return Vec::new(),
        };
        let set = self.mentions(&key).map(|e| self.location(e.file, e.span));
        self.unique(set.chain(self.uses(&key).map(|r| self.location(r.file, r.path_span))))
    }

    /// The keys of the file with their places in it.
    pub fn names(&self, path: &Path) -> Vec<NameUse> {
        let Some(file) = self.file(path) else { return Vec::new() };
        let mut out: BTreeMap<Vec<String>, NameUse> = BTreeMap::new();
        for entry in self.entries.iter().filter(|e| e.file == file) {
            out.entry(entry.path.clone()).or_default().set.push(entry.span);
        }
        for reference in self.references.iter().filter(|r| r.file == file && !r.path.is_empty()) {
            let key = self.resolved(reference, reference.path.len() - 1);
            out.entry(key).or_default().used.push(reference.path_span);
        }
        out.into_iter().map(|(path, names)| NameUse { name: render_path(&path), ..names }).collect()
    }

    fn unique(&self, all: impl Iterator<Item = Location>) -> Vec<Location> {
        let mut out: Vec<Location> = Vec::new();
        for location in all {
            if !out.contains(&location) {
                out.push(location);
            }
        }
        out
    }

    /// What can stand at `offset`: keys and variables in a substitution, files in an include, and the keys other
    /// layers have where a key is typed.
    pub fn suggestions(&self, path: &Path, offset: usize, files: &dyn ConfFiles) -> Vec<Suggestion> {
        let Some(file) = self.file(path) else { return Vec::new() };
        let text = &self.files[file].text;
        let mut out = if let Some(i) = self
            .includes
            .iter()
            .find(|i| i.file == file && i.include.target_span.touches(offset) && i.include.kind != IncludeKind::Url)
        {
            include_names(path, i.include.target_span, offset, text, files)
        } else {
            match context(text, offset) {
                Some(Context::Substitution(replace)) => self.path_suggestions(file, replace),
                Some(Context::Key { typed, replace, end }) => self.key_suggestions(file, &typed, replace, end),
                None => Vec::new(),
            }
        };
        out.truncate(MAX_SUGGESTIONS);
        out
    }

    fn path_suggestions(&self, file: usize, replace: Span) -> Vec<Suggestion> {
        let mount = &self.files[file].mount;
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for entry in self.entries.iter().filter(|e| e.kind != ValueKind::None) {
            // A key being typed in the value it is a part of is not one to refer to.
            if entry.file == file
                && entry.value_span.is_some_and(|v| v.touches(replace.start))
                && entry.kind != ValueKind::Object
            {
                continue;
            }
            let own = entry.path.strip_prefix(mount.as_slice()).filter(|p| !p.is_empty()).unwrap_or(&entry.path);
            let label = render_path(own);
            if !seen.insert(label.clone()) {
                continue;
            }
            let detail = match entry.kind {
                ValueKind::Object => Some("object".to_owned()),
                ValueKind::List => Some("list".to_owned()),
                _ => self.shown(entry),
            };
            out.push(suggestion(label, replace, SuggestionKind::Key, detail));
        }
        for reference in &self.references {
            if let Some(name) = self.environment_variable(reference)
                && !(reference.file == file && reference.span.touches(replace.start))
                && seen.insert(name.to_owned())
            {
                let detail = Some("environment variable".to_owned());
                out.push(suggestion(name.to_owned(), replace, SuggestionKind::Variable, detail));
            }
        }
        out
    }

    fn key_suggestions(&self, file: usize, typed: &[String], replace: Span, offset: usize) -> Vec<Suggestion> {
        let Root::Object(root) = &self.files[file].tree.root else { return Vec::new() };
        let mut prefix = self.files[file].mount.clone();
        if !object_path(root, offset, &mut prefix) {
            return Vec::new();
        }
        prefix.extend(typed.iter().cloned());
        let here: HashSet<&str> = self
            .entries
            .iter()
            .filter(|e| e.file == file && e.path.len() == prefix.len() + 1 && !e.span.touches(replace.end))
            .filter(|e| e.path.starts_with(&prefix))
            .map(|e| e.path[prefix.len()].as_str())
            .collect();
        let mut out = Vec::new();
        for (name, nested) in self.children(&prefix) {
            // The name being typed is not known from anywhere else.
            let mut key = prefix.clone();
            key.push(name.to_owned());
            let elsewhere = self.mentions(&key).any(|e| !(e.file == file && e.span.touches(replace.end)));
            if elsewhere && (nested || !here.contains(name)) {
                let detail = if nested { Some("object".to_owned()) } else { self.layers_of(&key, file) };
                out.push(suggestion(render_segment(name), replace, SuggestionKind::Key, detail));
            }
        }
        out
    }

    /// The names of the files that set the key.
    fn layers_of(&self, key: &[String], but: usize) -> Option<String> {
        let mut names: Vec<&str> = Vec::new();
        for entry in self.mentions(key).filter(|e| e.file != but) {
            let name = self.files[entry.file].path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            if !names.contains(&name) {
                names.push(name);
            }
        }
        (!names.is_empty()).then(|| names.join(", "))
    }
}

fn suggestion(label: String, replace: Span, kind: SuggestionKind, detail: Option<String>) -> Suggestion {
    Suggestion { insert: label.clone(), label, replace, kind, detail, documentation: None }
}

enum Context {
    /// In `${…}`: the path to replace.
    Substitution(Span),
    /// Where a key may stand: the elements before the last dot, and the last one to replace. `end`: an offset inside of
    /// the object around.
    Key { typed: Vec<String>, replace: Span, end: usize },
}

fn context(text: &str, offset: usize) -> Option<Context> {
    let tokens = tokens(text).0;
    let at = tokens.partition_point(|t| t.span.end < offset);
    if let Some(token) = tokens.get(at)
        && token.span.start < offset
    {
        let raw = token.span.of(text);
        match token.tok {
            Tok::Substitution => {
                let start = token.span.start + if raw.starts_with("${?") { 3 } else { 2 };
                let closed = raw.ends_with('}');
                let end = if closed { token.span.end - 1 } else { token.span.end };
                let inside = start <= offset && offset <= end;
                return inside.then(|| {
                    // `${a` in the middle of a line may have taken in what follows.
                    let end = if closed { end } else { offset };
                    Context::Substitution(Span::new(start, end))
                });
            }
            Tok::Comment | Tok::Triple => return None,
            Tok::Quoted if offset < token.span.end => return None,
            _ => {}
        }
    }
    // The text of the key before the caret.
    let before = &tokens[..tokens.partition_point(|t| t.span.end <= offset)];
    let split = tokens.get(before.len()).filter(|t| t.span.start < offset && t.tok.is_simple());
    let word = before.iter().rev().take_while(|t| t.tok.is_simple()).count();
    let (rest, word) = before.split_at(before.len() - word);
    let start = word.first().or(split).map_or(offset, |t| t.span.start);
    let previous = rest.iter().rev().find(|t| t.tok != Tok::Space).map(|t| t.tok);
    if !matches!(previous, None | Some(Tok::Newline | Tok::OpenCurly | Tok::Comma)) || !in_object(rest) {
        return None;
    }
    let typed = &text[start..offset];
    // Right after the brace Enter is the next key, which must not take a suggestion.
    if typed.is_empty() && text[..offset].ends_with('{') {
        return None;
    }
    let cut = last_dot(typed);
    let elements = match cut {
        Some(cut) => super::parse::parse_path(&typed[..cut])?,
        None => Vec::new(),
    };
    let from = start + cut.map_or(0, |c| c + 1);
    // The rest of the element after the caret.
    let after = &text[offset..];
    let len = after.find(|c: char| !(c.is_alphanumeric() || matches!(c, '-' | '_'))).unwrap_or(after.len());
    Some(Context::Key { typed: elements, replace: Span::new(from, offset + len), end: start })
}

/// The last dot outside quotes.
fn last_dot(typed: &str) -> Option<usize> {
    let (mut quoted, mut found) = (false, None);
    for (i, b) in typed.bytes().enumerate() {
        match b {
            b'"' => quoted = !quoted,
            b'.' if !quoted => found = Some(i),
            _ => {}
        }
    }
    found
}

/// Whether the innermost open bracket of `tokens` is a brace, or none is open.
fn in_object(tokens: &[Token]) -> bool {
    let mut open = Vec::new();
    for token in tokens {
        match token.tok {
            Tok::OpenCurly | Tok::OpenSquare => open.push(token.tok),
            Tok::CloseCurly | Tok::CloseSquare => {
                open.pop();
            }
            _ => {}
        }
    }
    open.last().is_none_or(|t| *t == Tok::OpenCurly)
}

/// Adds the path of the innermost object around `offset` to `path`; `false` inside of a list, which has no path.
fn object_path(object: &Object, offset: usize, path: &mut Vec<String>) -> bool {
    for member in &object.members {
        let Member::Field(field) = member else { continue };
        for part in field.value.iter().flat_map(|v| &v.parts) {
            let span = part.span();
            if !(span.start < offset && offset < span.end) {
                continue;
            }
            match part {
                Part::Object(inner) => {
                    path.extend(field.key.iter().map(|s| s.name.clone()));
                    return object_path(inner, offset, path);
                }
                Part::Array(_) => return false,
                _ => {}
            }
        }
    }
    true
}

/// The configuration files in the folder typed so far.
fn include_names(path: &Path, target: Span, offset: usize, text: &str, files: &dyn ConfFiles) -> Vec<Suggestion> {
    let typed = Span::new(target.start, offset).of(text);
    let (folder, from) = match typed.rfind('/') {
        Some(slash) => (&typed[..=slash], target.start + slash + 1),
        None => ("", target.start),
    };
    let dir = normalized(&path.parent().unwrap_or(Path::new("")).join(folder));
    let mut names = files.list(&dir);
    names.sort();
    names
        .into_iter()
        .filter(|n| [".conf", ".json", ".properties"].iter().any(|e| n.ends_with(e)) && dir.join(n) != path)
        .map(|n| suggestion(n, Span::new(from, target.end), SuggestionKind::File, None))
        .collect()
}
