//! What the editor offers in a file: problems, hints, navigation and completion.

use super::super::{
    ConfFiles, Location, NameUse, Problem, Span, Suggestion, SuggestionKind, TextIndex, nearest, normalized,
};
use super::is_table;
use super::parse::{Directive, Word};
use super::reference::{Entry, Family};
use super::site::{Context, Named, Site, SiteFile};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

/// A directive with the context it stands in.
struct Placed<'a> {
    directive: &'a Directive,
    context: Context,
    /// It is an entry of a table like `map`.
    entry: bool,
}

fn placed(file: &SiteFile) -> Vec<Placed<'_>> {
    fn walk<'a>(directives: &'a [Directive], context: &Context, entry: bool, out: &mut Vec<Placed<'a>>) {
        for directive in directives {
            out.push(Placed { directive, context: context.clone(), entry });
            if let Some(block) = &directive.block {
                let name = directive.name.value.as_str();
                walk(&block.children, &context.inside(name), entry || is_table(name), out);
            }
        }
    }
    let mut out = Vec::new();
    let table = file.context.name.as_deref().is_some_and(is_table);
    walk(&file.tree.directives, &file.context, table, &mut out);
    out
}

impl Site {
    /// Everything wrong in the file `path`, by place.
    pub fn problems(&self, path: &Path) -> Vec<Problem> {
        let indexes = self.indexes(path);
        let Some(&first) = indexes.first() else { return Vec::new() };
        let mut out = self.files[first].tree.problems.clone();
        // A file included in several contexts is wrong when no one of them fits.
        let mut found: Vec<Vec<Problem>> = indexes.iter().map(|i| self.directive_problems(&self.files[*i])).collect();
        let head = found.swap_remove(0);
        out.extend(head.into_iter().filter(|p| found.iter().all(|other| other.iter().any(|o| o.span == p.span))));
        self.name_problems(first, &mut out);
        out.sort_by_key(|p| (p.span.start, p.span.end));
        out
    }

    fn directive_problems(&self, file: &SiteFile) -> Vec<Problem> {
        let mut out = Vec::new();
        for Placed { directive, context, entry } in placed(file) {
            if entry {
                continue;
            }
            let name = directive.name.value.as_str();
            let span = directive.name.span;
            let known: Vec<&Entry> = self.reference.named(name).collect();
            if known.is_empty() {
                let near = |e: &&Entry| e.allowed(context.family, context.name.as_deref());
                let names = self.reference.directives.iter().filter(near).map(|e| e.name);
                // Modules that are not a part of nginx add directives of their own.
                if let Some(near) = nearest(name, names) {
                    let message = format!("Unknown directive `{name}`; did you mean `{near}`?");
                    out.push(Problem::warning(span, "nginx-unknown", message));
                }
                continue;
            }
            let fit: Vec<&&Entry> =
                known.iter().filter(|e| e.allowed(context.family, context.name.as_deref())).collect();
            if fit.is_empty() {
                let place = context.name.as_deref().unwrap_or_default();
                let mut contexts: Vec<&str> = Vec::new();
                let same = |e: &&&Entry| context.family.is_none() || e.family.is_none() || e.family == context.family;
                for c in known.iter().filter(same).flat_map(|e| e.contexts()) {
                    if !contexts.contains(&c) {
                        contexts.push(c);
                    }
                }
                let message = if contexts.is_empty() {
                    format!("`{name}` is not a directive of this part of the configuration")
                } else {
                    format!("`{name}` is not allowed in `{place}`, only in {}", listed(&contexts))
                };
                // The words of a block this version of the table does not know are left alone.
                // `status_zone` is documented once for all kinds of servers, and `proxy on;` of `mail` not at all.
                let undocumented = name == "status_zone" || name == "proxy" && context.family == Some(Family::Mail);
                if self.is_context(place) && !undocumented {
                    out.push(Problem::error(span, "nginx-context", message));
                }
                continue;
            }
            // One that has lost its `;` has a problem already.
            let ended = directive.block.is_some() || directive.span.of(&file.text).ends_with(';');
            if fit.iter().all(|e| e.block) && directive.block.is_none() && ended {
                out.push(Problem::error(span, "nginx-block", format!("`{name}` needs a block: `{{ … }}`")));
            } else if fit.iter().all(|e| !e.block) && directive.block.is_some() {
                out.push(Problem::error(span, "nginx-block", format!("`{name}` has no block; end it with `;`")));
            }
        }
        out
    }

    fn is_context(&self, name: &str) -> bool {
        name.starts_with("if in ") || self.reference.directives.iter().any(|e| e.contexts().any(|c| c == name))
    }

    fn name_problems(&self, file: usize, out: &mut Vec<Problem>) {
        for include in self.includes.iter().filter(|i| i.file == file && i.files.is_empty() && !i.mask) {
            let message = format!("`{}` is not among the files here", include.target);
            out.push(Problem::hint(include.span, "nginx-include-missing", message));
        }
        self.same_servers(file, out);
        same_locations(&self.files[file].tree.directives, out);
        let upstreams: Vec<&str> = self.upstreams.iter().map(|u| u.named.name.as_str()).collect();
        for pass in self.passes.iter().filter(|p| p.file == file && !upstreams.contains(&p.name.as_str())) {
            if let Some(near) = nearest(&pass.name, upstreams.iter().copied()) {
                let message = format!("No upstream `{}`; did you mean `{near}`?", pass.name);
                out.push(Problem::warning(pass.span, "nginx-upstream", message));
            }
        }
        let known: HashSet<&str> = self.variables.iter().map(|v| v.name.as_str()).collect();
        for used in self.uses.iter().filter(|u| u.file == file) {
            if known.contains(used.name.as_str()) || self.reference.variable(&used.name).is_some() {
                continue;
            }
            let all = self.reference.variables.iter().filter(|v| !v.prefix).map(|v| v.name);
            if let Some(near) = nearest(&used.name, all.chain(known.iter().copied())) {
                let message = format!("Unknown variable `{}`; did you mean `{near}`?", used.name);
                out.push(Problem::warning(used.span, "nginx-variable", message));
            }
        }
    }

    /// nginx keeps the first of two servers with the same name and address, and ignores the name of the other.
    fn same_servers(&self, file: usize, out: &mut Vec<Problem>) {
        let mut seen: HashMap<(&str, &str), &Named> = HashMap::new();
        for server in &self.servers {
            for name in server.names.iter().filter(|n| !n.name.is_empty()) {
                let mut reported = false;
                for listen in &server.listens {
                    let Some(first) = seen.get(&(name.name.as_str(), listen.as_str())) else {
                        seen.insert((&name.name, listen), name);
                        continue;
                    };
                    // The same file, read once more in another context.
                    if self.location(first) == self.location(name) || server.file != file || reported {
                        continue;
                    }
                    reported = true;
                    let place = &self.files[first.file];
                    let line = TextIndex::new(&place.text).line_of(first.span.start) + 1;
                    let at = match place.path.file_name().and_then(|n| n.to_str()) {
                        Some(name) if first.file != file => format!("{name}:{line}"),
                        _ => format!("line {line}"),
                    };
                    let message =
                        format!("`{}` on {listen} is served by the server at {at}; this one is ignored", name.name);
                    out.push(Problem::warning(name.span, "nginx-server-name", message));
                }
            }
        }
    }

    /// The directive or argument at `offset`, with its context.
    fn at<'a>(&self, all: &'a [Placed<'a>], offset: usize) -> Option<(&'a Placed<'a>, Option<&'a Word>)> {
        let on = |w: &Word| w.span.touches(offset);
        let placed = all.iter().find(|p| on(&p.directive.name) || p.directive.args.iter().any(on))?;
        Some((placed, placed.directive.args.iter().find(|w| on(w)).filter(|_| !on(&placed.directive.name))))
    }

    /// Markdown for what is at `offset`, and its range.
    pub fn hover(&self, path: &Path, offset: usize) -> Option<(Span, String)> {
        let file = *self.indexes(path).first()?;
        let here = |n: &&Named| n.file == file && n.span.touches(offset);
        if let Some(used) = self.uses.iter().chain(&self.variables).find(here) {
            return Some((used.span, self.describe_variable(&used.name)?));
        }
        let names = self.passes.iter().chain(self.upstreams.iter().map(|u| &u.named));
        if let Some(name) = names.into_iter().find(here)
            && let Some(upstream) = self.upstreams.iter().find(|u| u.named.name == name.name)
        {
            let servers: Vec<String> = upstream.servers.iter().map(|s| format!("- `{s}`")).collect();
            return Some((name.span, format!("**upstream {}**\n\n{}", name.name, servers.join("\n"))));
        }
        let all = placed(&self.files[file]);
        let (found, argument) = self.at(&all, offset)?;
        if argument.is_some() || found.entry {
            return None;
        }
        let name = &found.directive.name;
        let mut forms: Vec<&Entry> = self.reference.named(&name.value).collect();
        let context = &found.context;
        if forms.iter().any(|e| e.allowed(context.family, context.name.as_deref())) {
            forms.retain(|e| e.allowed(context.family, context.name.as_deref()));
        }
        Some((name.span, documentation(forms.first()?)))
    }

    fn describe_variable(&self, name: &str) -> Option<String> {
        if let Some(variable) = self.reference.variable(name) {
            return Some(format!("**{name}**\n\n{}", variable.description));
        }
        let set: Vec<String> = self
            .variables
            .iter()
            .filter(|v| v.name == name)
            .map(|v| {
                let file = &self.files[v.file];
                let line = TextIndex::new(&file.text).line_of(v.span.start) + 1;
                format!("- {}:{line}", file.path.file_name().and_then(|n| n.to_str()).unwrap_or_default())
            })
            .collect();
        (!set.is_empty()).then(|| format!("**{name}** is set in\n\n{}", set.join("\n")))
    }

    /// Where the include, upstream, variable or named location at `offset` leads.
    pub fn targets(&self, path: &Path, offset: usize) -> Vec<Location> {
        let Some(&file) = self.indexes(path).first() else { return Vec::new() };
        if let Some(include) = self.includes.iter().find(|i| i.file == file && i.span.touches(offset)) {
            let top = |i: &usize| Location { path: self.files[*i].path.clone(), span: Span::default() };
            return unique(include.files.iter().map(top));
        }
        let here = |n: &&Named| n.file == file && n.span.touches(offset);
        let to = |name: &str, all: &mut dyn Iterator<Item = &Named>| {
            unique(all.filter(|n| n.name == name).map(|n| self.location(n)))
        };
        let upstreams = || self.upstreams.iter().map(|u| &u.named);
        if let Some(name) = self.passes.iter().chain(upstreams()).find(here) {
            return to(&name.name, &mut upstreams());
        }
        if let Some(name) = self.uses.iter().chain(&self.variables).find(here) {
            return to(&name.name, &mut self.variables.iter());
        }
        if let Some(name) = self.jumps.iter().chain(&self.locations).find(here) {
            return to(&name.name, &mut self.locations.iter().filter(|l| l.file == file));
        }
        Vec::new()
    }

    /// Every mention of the upstream, variable or named location at `offset`.
    pub fn references_at(&self, path: &Path, offset: usize) -> Vec<Location> {
        let Some(&file) = self.indexes(path).first() else { return Vec::new() };
        let here = |n: &&Named| n.file == file && n.span.touches(offset);
        let upstreams: Vec<&Named> = self.upstreams.iter().map(|u| &u.named).chain(&self.passes).collect();
        let variables: Vec<&Named> = self.variables.iter().chain(&self.uses).collect();
        let locations: Vec<&Named> = self.locations.iter().chain(&self.jumps).filter(|l| l.file == file).collect();
        for group in [upstreams, variables, locations] {
            if let Some(name) = group.iter().copied().find(|n| here(n)) {
                return unique(group.iter().filter(|n| n.name == name.name).map(|n| self.location(n)));
            }
        }
        Vec::new()
    }

    /// The upstreams, variables and named locations of the file with their places in it.
    pub fn names(&self, path: &Path) -> Vec<NameUse> {
        let Some(&file) = self.indexes(path).first() else { return Vec::new() };
        // The kinds do not share their names: a variable has `$`, a location `@`.
        let mut out: BTreeMap<&str, NameUse> = BTreeMap::new();
        let set = self.upstreams.iter().map(|u| &u.named).chain(&self.variables).chain(&self.locations);
        for named in set.filter(|n| n.file == file) {
            out.entry(&named.name).or_default().set.push(named.span);
        }
        for named in self.passes.iter().chain(&self.uses).chain(&self.jumps).filter(|n| n.file == file) {
            out.entry(&named.name).or_default().used.push(named.span);
        }
        out.into_iter().map(|(name, names)| NameUse { name: name.to_owned(), ..names }).collect()
    }

    /// What can stand at `offset`.
    pub fn suggestions(&self, path: &Path, offset: usize, files: &dyn ConfFiles) -> Vec<Suggestion> {
        let Some(&file) = self.indexes(path).first() else { return Vec::new() };
        let source = &self.files[file];
        let text = &source.text;
        if source.tree.comments.iter().any(|c| c.start < offset && offset <= c.end) {
            return Vec::new();
        }
        let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let from = text[..offset].rfind(|c| !is_word(c)).map_or(0, |i| i + 1);
        let from = if text.is_char_boundary(from) { from } else { offset };
        let to = offset + text[offset..].find(|c| !is_word(c)).unwrap_or(text.len() - offset);
        let before = &text[..from];
        if before.ends_with('$') || before.ends_with("${") {
            return self.variable_suggestions(Span::new(from, to), source);
        }
        let all = placed(source);
        let Some((statement, context, entry)) = statement_at(source, &all, offset) else { return Vec::new() };
        let written: Vec<&str> = statement.of(text).split_ascii_whitespace().collect();
        let [name, args @ ..] = written.as_slice() else {
            return if entry { Vec::new() } else { self.directive_suggestions(&context, Span::new(from, to)) };
        };
        if *name == "include" {
            return self.file_suggestions(source, Span::new(statement.end, offset), files);
        }
        if entry {
            return Vec::new();
        }
        if name.ends_with("_pass") {
            let word = &text[text[..offset].rfind([' ', '\t']).map_or(0, |i| i + 1)..offset];
            if word.rsplit("://").next().is_some_and(|host| !host.contains(['/', ':', '$'])) {
                let mut seen = HashSet::new();
                return self
                    .upstreams
                    .iter()
                    .filter(|u| seen.insert(u.named.name.as_str()))
                    .map(|u| {
                        let detail = Some(u.servers.join(", ")).filter(|s| !s.is_empty());
                        suggestion(&u.named.name, Span::new(from, to), SuggestionKind::Value, detail)
                    })
                    .collect();
            }
            return Vec::new();
        }
        let mut seen = HashSet::new();
        self.reference
            .named(name)
            .filter(|e| e.allowed(context.family, context.name.as_deref()))
            .flat_map(|e| values(e.syntax))
            .filter(|v| !args.contains(v) && seen.insert(*v))
            .map(|v| suggestion(v, Span::new(from, to), SuggestionKind::Value, None))
            .collect()
    }

    fn directive_suggestions(&self, context: &Context, replace: Span) -> Vec<Suggestion> {
        let mut seen = HashSet::new();
        self.reference
            .directives
            .iter()
            .filter(|e| e.allowed(context.family, context.name.as_deref()) && seen.insert(e.name))
            .map(|e| Suggestion {
                documentation: Some(documentation(e)),
                ..suggestion(e.name, replace, SuggestionKind::Key, Some(e.syntax.to_owned()).filter(|s| !s.is_empty()))
            })
            .collect()
    }

    fn variable_suggestions(&self, replace: Span, file: &SiteFile) -> Vec<Suggestion> {
        let own = self.variables.iter().map(|v| (v.name.as_str(), None));
        let stream = file.context.family == Some(Family::Stream);
        let fits = |f: Option<Family>| f.is_none() || (f == Some(Family::Stream)) == stream;
        let known = self.reference.variables.iter().filter(|v| fits(v.family)).map(|v| (v.name, Some(v.description)));
        let mut seen = HashSet::new();
        own.chain(known)
            .filter(|(name, _)| seen.insert(*name))
            .map(|(name, detail)| {
                let insert = name.trim_start_matches('$').to_owned();
                let detail = detail.map(str::to_owned);
                Suggestion { insert, ..suggestion(name, replace, SuggestionKind::Variable, detail) }
            })
            .collect()
    }

    fn file_suggestions(&self, source: &SiteFile, typed: Span, files: &dyn ConfFiles) -> Vec<Suggestion> {
        let written = typed.of(&source.text);
        let trimmed = written.trim_start().trim_start_matches(['"', '\'']);
        let start = typed.end - trimmed.len();
        let (folder, from) = trimmed.rfind('/').map_or(("", start), |i| (&trimmed[..=i], start + i + 1));
        // Relative names start at the folder of `nginx.conf`.
        let main = if self.whole { &self.files[0] } else { source };
        let dir = normalized(&main.path.parent().unwrap_or(Path::new("")).join(folder));
        let mut names = files.list(&dir);
        names.sort();
        names
            .iter()
            .filter(|n| !n.starts_with('.') && dir.join(n) != source.path)
            .map(|n| suggestion(n, Span::new(from, typed.end), SuggestionKind::File, None))
            .collect()
    }
}

fn unique(all: impl Iterator<Item = Location>) -> Vec<Location> {
    let mut out: Vec<Location> = Vec::new();
    for location in all {
        if !out.contains(&location) {
            out.push(location);
        }
    }
    out
}

fn suggestion(label: &str, replace: Span, kind: SuggestionKind, detail: Option<String>) -> Suggestion {
    Suggestion { label: label.to_owned(), insert: label.to_owned(), replace, kind, detail, documentation: None }
}

/// The statement before `offset` without the word being typed, the context it is in, and whether that is a table.
fn statement_at(file: &SiteFile, all: &[Placed<'_>], offset: usize) -> Option<(Span, Context, bool)> {
    let text = &file.text;
    let (mut inside, mut context, mut entry) = (0, file.context.clone(), false);
    let mut start = 0;
    for Placed { directive, context: outer, entry: in_table } in all {
        if let Some(block) = &directive.block {
            let open = block.span.start < offset && (offset < block.span.end || !block.span.of(text).ends_with('}'));
            if open && block.span.start >= inside {
                if block.raw {
                    return None;
                }
                let name = directive.name.value.as_str();
                (inside, context, entry) = (block.span.start + 1, outer.inside(name), *in_table || is_table(name));
            }
            if block.span.end <= offset {
                start = start.max(block.span.end);
            }
        } else if directive.span.end <= offset && directive.span.of(text).ends_with(';') {
            start = start.max(directive.span.end);
        }
    }
    start = start.max(inside);
    for comment in file.tree.comments.iter().filter(|c| c.end <= offset) {
        // A comment in the middle of a statement is rare; one before it is not.
        if start <= comment.start && text[start..comment.start].trim().is_empty() {
            start = start.max(comment.end);
        }
    }
    let typed = &text[start..offset];
    let word = typed.rfind(|c: char| c.is_ascii_whitespace()).map_or(start, |i| start + i + 1);
    let mut from = start;
    // The statement was not ended: a new line starts the next one when the word there is the first.
    if let Some(line) = text[start..word].rfind('\n')
        && text[start + line..word].trim().is_empty()
    {
        from = word;
    }
    Some((Span::new(from, word), context, entry))
}

/// The words of a syntax that are written as they are: `on` and `off`, `ssl`, `default_server`.
fn values(syntax: &'static str) -> impl Iterator<Item = &'static str> {
    let plain = |w: &&str| w.len() > 1 && w.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    let mut depth = 0i32;
    // `‹…›` is a placeholder, which may have spaces.
    let words = syntax.split(move |c: char| {
        depth += i32::from(c == '‹') - i32::from(c == '›');
        depth == 0 && matches!(c, ' ' | '|' | '[' | ']' | '/')
    });
    words.filter(plain)
}

fn listed(names: &[&str]) -> String {
    let names: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => names.concat(),
    }
}

/// Markdown about a directive.
fn documentation(entry: &Entry) -> String {
    let mut out = String::from("```nginx\n");
    for form in entry.syntax.split(" / ") {
        let space = if form.is_empty() { "" } else { " " };
        let end = if entry.block { " { … }" } else { ";" };
        out.push_str(&format!("{}{space}{form}{end}\n", entry.name));
    }
    out.push_str(&format!("```\n\n{}\n\n", entry.description));
    if !entry.default.is_empty() {
        out.push_str(&format!("Default: `{}`\n\n", entry.default));
    }
    let contexts: Vec<&str> = entry.contexts().collect();
    if !contexts.is_empty() {
        out.push_str(&format!("Context: {}\n\n", contexts.join(", ")));
    }
    out.push_str(&format!("[{}]({})", entry.module, entry.link()));
    out
}

/// Two locations of a server with the same path: nginx refuses to start.
fn same_locations(directives: &[Directive], out: &mut Vec<Problem>) {
    let mut seen: HashSet<Vec<&str>> = HashSet::new();
    for directive in directives {
        if directive.is("location") {
            let key: Vec<&str> = directive.args.iter().map(|a| a.value.as_str()).collect();
            if let (Some(first), Some(last)) = (directive.args.first(), directive.args.last())
                && !seen.insert(key.clone())
            {
                let message = format!("A location `{}` is there already", key.join(" "));
                out.push(Problem::error(first.span.to(last.span), "nginx-location", message));
            }
        }
        if let Some(block) = directive.block.as_ref().filter(|b| !b.raw) {
            same_locations(&block.children, out);
        }
    }
}
