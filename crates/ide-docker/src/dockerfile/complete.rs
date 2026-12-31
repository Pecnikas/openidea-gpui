//! Completion: instructions, flags and their values, stages, variables and paths of the build context.

use super::context::{self, Entry, Project};
use super::model::{Model, VarKind, mount_fields};
use super::parse::{Document, Instruction, Kind, Span, is_blank};
use super::spec::{self, FlagType};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Keyword,
    Flag,
    Value,
    Variable,
    Stage,
    File,
    Folder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    pub insert: String,
    pub detail: String,
    pub kind: ItemKind,
}

#[derive(Clone, Debug, Default)]
pub struct Completion {
    /// What the chosen item replaces, in the source.
    pub at: Span,
    pub items: Vec<Item>,
}

fn item(kind: ItemKind, label: impl Into<String>, detail: impl Into<String>) -> Item {
    let label = label.into();
    Item { insert: label.clone(), label, detail: detail.into(), kind }
}

/// The first sentence of a description.
fn short(help: &str) -> String {
    help.split_once(". ").map_or(help, |(first, _)| first).trim_end_matches('.').replace('`', "")
}

pub fn complete(doc: &Document, model: &Model, at: usize, project: Option<&Project>) -> Option<Completion> {
    let at = at.min(doc.source.len());
    let index =
        doc.instructions.iter().rposition(|i| i.span.start <= at).filter(|i| at <= doc.instructions[*i].span.end);
    let line_start = doc.source.get(..at)?.rfind('\n').map_or(0, |i| i + 1);
    let before_caret = &doc.source[line_start..at];
    let Some(index) = index else {
        if before_caret.trim_start().starts_with('#') {
            return directive(doc, before_caret, line_start, at);
        }
        let started = !model.stages.is_empty() && model.stages[0].instructions.start < doc.instructions.len();
        let first = !started || doc.instructions.iter().find(|i| i.is(Kind::From)).is_some_and(|f| at < f.span.start);
        return before_caret.trim().is_empty().then(|| keywords(at..at, first, false, false));
    };
    let outer = &doc.instructions[index];
    let ins = outer.trigger.as_deref().filter(|t| outer.code.locate(at) >= t.name.start).unwrap_or(outer);
    let in_body = ins.heredocs.iter().find(|h| h.body.start <= at && at <= h.body.end && !h.body.is_empty());
    if let Some(heredoc) = in_body {
        let body = &doc.source[heredoc.body.start..at];
        let reads = ins.is(Kind::Run) || heredoc.expand;
        let (start, braced) = variable(body).filter(|_| reads)?;
        let span = heredoc.body.start + start..name_end(&doc.source, at);
        return Some(Completion { items: variables(doc, model, index, braced, &doc.source[span.end..]), at: span });
    }
    if before_caret.trim_start().starts_with('#') {
        return None;
    }
    let text = &ins.code.text;
    let caret = ins.code.locate(at).max(ins.name.start);
    if caret <= ins.name.end {
        let global = model.stage_at(index).is_none() || (index == 0);
        let lower = !ins.name.is_empty() && ins.word(&(ins.name.start..caret)).starts_with(|c: char| c.is_lowercase());
        let more = text[ins.name.end..].starts_with(is_blank);
        let mut list = keywords(ins.at(&ins.name), global, lower, more);
        if !std::ptr::eq(ins, outer) {
            list.items
                .retain(|i| !matches!(Kind::of(i.label.trim()), Some(Kind::From | Kind::Onbuild | Kind::Maintainer)));
        }
        return Some(list);
    }
    let kind = ins.kind?;
    let before = &text[ins.name.end..caret];
    if let Some((start, braced)) = variable(before).filter(|_| !matches!(kind, Kind::Shell | Kind::Maintainer)) {
        let span = ins.name.end + start..name_end(text, caret);
        let items = variables(doc, model, index, braced, &text[span.end..]);
        return Some(Completion { at: source(ins, span, at), items });
    }
    let json = ins.word(&ins.rest).starts_with('[');
    let cut = |c: char| is_blank(c) || (json && matches!(c, '"' | '[' | ','));
    let start = before.rfind(cut).map_or(ins.name.end, |i| ins.name.end + i + 1);
    let end = text[caret..].find(|c| cut(c) || c == '"').map_or(text.len(), |i| caret + i);
    let typed = &text[start..caret];
    let place = Place { doc, model, ins, index, start, caret, end, at, project };
    if typed.starts_with('-') && ins.flags.iter().all(|f| f.at.start != start || f.at.end >= caret) {
        // A flag counts only before the other arguments.
        if !ins.rest.is_empty() && ins.rest.start < start {
            return None;
        }
        return match typed.split_once('=') {
            None => Some(place.flags(kind)),
            Some((name, _)) => place.flag_value(kind, name.trim_start_matches('-'), start + name.len() + 1),
        };
    }
    place.argument(kind)
}

/// Where the name after `$` or `${` starts, when `before` ends in one.
fn variable(before: &str) -> Option<(usize, bool)> {
    let start = before.trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '_').len();
    let (head, braced) = match before[..start].strip_suffix("${") {
        Some(head) => (head, true),
        None => (before[..start].strip_suffix('$')?, false),
    };
    let escaped = head.len() - head.trim_end_matches('\\').len();
    (escaped % 2 == 0 && !head.ends_with('$')).then_some((start, braced))
}

fn name_end(text: &str, at: usize) -> usize {
    let rest = &text[at..];
    at + rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(rest.len())
}

/// The source range of `span`; the caret when it is empty.
fn source(ins: &Instruction, span: Span, at: usize) -> Span {
    if span.is_empty() { at..at } else { ins.at(&span) }
}

fn keywords(at: Span, global: bool, lower: bool, more: bool) -> Completion {
    let kinds = Kind::ALL.into_iter().filter(|k| *k != Kind::Maintainer);
    let items = kinds.filter(|k| !global || matches!(k, Kind::From | Kind::Arg)).map(|k| {
        let name = if lower { k.name().to_lowercase() } else { k.name().to_owned() };
        let insert = if more { name.clone() } else { format!("{name} ") };
        Item { label: name, insert, detail: short(spec::help(k).1), kind: ItemKind::Keyword }
    });
    Completion { at, items: items.collect() }
}

fn directive(doc: &Document, before: &str, line: usize, at: usize) -> Option<Completion> {
    if line > doc.directives_end || doc.instructions.iter().any(|i| i.span.start < line) {
        return None;
    }
    let body = before.trim_start().strip_prefix('#')?.trim_start();
    let line_end = doc.source[at..].find(['\r', '\n']).map_or(doc.source.len(), |i| at + i);
    if let Some((name, value)) = body.split_once('=') {
        let options: &[(&str, &str)] = match name.trim().to_lowercase().as_str() {
            "syntax" => &[("docker/dockerfile:1", "Latest version of the Dockerfile language")],
            "escape" => &[("`", "For Windows paths"), ("\\", "Default")],
            "check" => &[("skip=all", "Turns off build checks"), ("error=true", "Build checks fail the build")],
            _ => return None,
        };
        let from = at - value.trim_start().len();
        let items = options.iter().map(|(v, help)| item(ItemKind::Value, *v, *help)).collect();
        return Some(Completion { at: from..line_end, items });
    }
    if !body.bytes().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let options = [
        ("syntax", "Version of the Dockerfile language"),
        ("escape", "Escape character: \\ or `"),
        ("check", "Settings of the build checks"),
    ];
    let items = options.map(|(name, help)| Item { insert: format!("{name}="), ..item(ItemKind::Keyword, name, help) });
    Some(Completion { at: at - body.len()..at, items: items.into() })
}

fn variables(doc: &Document, model: &Model, index: usize, braced: bool, after: &str) -> Vec<Item> {
    let ins = &doc.instructions[index];
    let global = ins.is(Kind::From) || model.stage_at(index).is_none();
    let mut found: Vec<Item> = Vec::new();
    for (i, decl) in model.visible(doc, index, None) {
        if found.iter().any(|f| f.label == decl.name) {
            continue;
        }
        let kind = if decl.kind == VarKind::Arg { "ARG" } else { "ENV" };
        let detail = model.value(doc, i, 0).map_or(kind.to_owned(), |v| format!("{kind} = {v}"));
        found.push(item(ItemKind::Variable, decl.name.clone(), detail));
    }
    if global {
        found.extend(spec::PLATFORM_ARGS.iter().map(|(name, help)| item(ItemKind::Variable, *name, short(help))));
    }
    if braced && !after.starts_with(['}', ':', '-', '+', '?', '#', '%', '/']) {
        found.iter_mut().for_each(|i| i.insert.push('}'));
    }
    found
}

struct Place<'a> {
    doc: &'a Document,
    model: &'a Model,
    ins: &'a Instruction,
    index: usize,
    /// The word at the caret, in the instruction's text.
    start: usize,
    caret: usize,
    end: usize,
    /// The caret in the source.
    at: usize,
    project: Option<&'a Project<'a>>,
}

impl Place<'_> {
    fn from(&self, start: usize, items: Vec<Item>) -> Option<Completion> {
        let end = self.end.max(self.caret);
        (!items.is_empty()).then(|| Completion { at: source(self.ins, start..end, self.at), items })
    }

    fn flags(&self, kind: Kind) -> Completion {
        let text = &self.ins.code.text;
        let end = text[self.caret..self.end].find('=').map_or(self.end, |i| self.caret + i);
        let has_value = text[end..].starts_with('=');
        let used = |f: &spec::FlagSpec| {
            f.kind != FlagType::List && self.ins.flags.iter().any(|u| u.name == f.name && u.at.start != self.start)
        };
        let items = spec::flags(kind).iter().filter(|f| !used(f)).map(|f| {
            let label = format!("--{}", f.name);
            let insert = if f.kind == FlagType::Bool || has_value { label.clone() } else { format!("{label}=") };
            Item { label, insert, detail: short(f.help), kind: ItemKind::Flag }
        });
        Completion { items: items.collect(), at: source(self.ins, self.start..end, self.at) }
    }

    fn values(&self, start: usize, options: &[&str]) -> Option<Completion> {
        self.from(start, options.iter().map(|o| item(ItemKind::Value, *o, "")).collect())
    }

    fn flag_value(&self, kind: Kind, name: &str, start: usize) -> Option<Completion> {
        let spec = spec::flags(kind).iter().find(|f| f.name == name)?;
        match name {
            "from" => self.from(start, self.stages()),
            "platform" => self.values(start, &spec::PLATFORMS),
            "network" => self.values(start, &spec::NETWORKS),
            "security" => self.values(start, &spec::SECURITY),
            "mount" => self.mount(start),
            _ if spec.kind == FlagType::Bool => self.values(start, &["true", "false"]),
            _ => None,
        }
    }

    fn mount(&self, start: usize) -> Option<Completion> {
        let text = &self.ins.code.text;
        let field = text[start..self.caret].rfind(',').map_or(start, |i| start + i + 1);
        let end = text[self.caret..self.end].find(',').map_or(self.end, |i| self.caret + i);
        let here = Place { start: field, end, ..*self };
        let flag = self.ins.flags.iter().find(|f| f.at.start == self.start)?;
        let fields = mount_fields(self.ins, flag);
        let given = |key: &str| fields.iter().find_map(|(f, _)| f.split_once('=').filter(|(k, _)| *k == key));
        let kind = given("type").map_or("bind", |(_, v)| v);
        if let Some((key, _)) = text[field..self.caret].split_once('=') {
            let value = field + key.len() + 1;
            return match key {
                "type" => {
                    let types = spec::MOUNT_TYPES.iter().map(|(n, help)| item(ItemKind::Value, *n, short(help)));
                    here.from(value, types.collect())
                }
                "sharing" => here.values(value, &spec::SHARING),
                "from" => here.from(value, here.stages()),
                "required" | "ro" | "readonly" | "rw" | "readwrite" => here.values(value, &["true", "false"]),
                "source" | "src" if kind == "bind" && given("from").is_none() => here.paths(value),
                _ => None,
            };
        }
        let keys = spec::MOUNT_KEYS.iter().filter(|(key, only, help)| {
            let used = fields.iter().any(|(f, at)| at.start != field && f.split('=').next() == Some(key));
            !help.is_empty() && !used && (only.is_empty() || only.contains(&kind))
        });
        let items = keys.map(|(key, _, help)| {
            let alone = matches!(*key, "readonly" | "rw" | "required") || text[end..].starts_with('=');
            let insert = if alone { (*key).to_owned() } else { format!("{key}=") };
            Item { insert, ..item(ItemKind::Flag, *key, short(help)) }
        });
        here.from(field, items.collect())
    }

    /// The stages above this one.
    fn stages(&self) -> Vec<Item> {
        let own = self.model.stage_at(self.index).unwrap_or(0);
        let stages = self.model.stages[..own].iter().enumerate().rev();
        let mut items: Vec<Item> = Vec::new();
        for (i, stage) in stages {
            let label = stage.name.clone().unwrap_or_else(|| i.to_string());
            if !items.iter().any(|i| i.label == label) {
                items.push(item(ItemKind::Stage, label, format!("FROM {}", stage.base_text)));
            }
        }
        items
    }

    fn argument(&self, kind: Kind) -> Option<Completion> {
        // The number of whole words before the one at the caret.
        let before = self.ins.words.iter().filter(|w| w.at.end < self.start.max(1)).count();
        match kind {
            Kind::From if before == 0 => {
                let mut items = self.stages();
                items.retain(|i| !i.label.starts_with(|c: char| c.is_ascii_digit()));
                items.push(item(ItemKind::Value, "scratch", "Nothing"));
                self.from(self.start, items)
            }
            Kind::From if before == 1 => {
                let lower = self.ins.word(&self.ins.name).starts_with(|c: char| c.is_lowercase());
                self.values(self.start, if lower { &["as"] } else { &["AS"] })
            }
            Kind::Copy if self.ins.flag("from").is_some() => None,
            Kind::Copy | Kind::Add => self.paths(self.start),
            Kind::Arg => {
                self.model.stage_at(self.index)?;
                let taken = |name: &str| {
                    self.model.visible(self.doc, self.index, None).any(|(_, d)| d.name == name)
                        || self.ins.pairs.iter().any(|p| p.key.text == name && p.key.at.start != self.start)
                };
                let globals = self.model.decls.iter().enumerate().filter(|(_, d)| d.stage.is_none());
                let globals = globals.map(|(i, d)| {
                    let value = self.model.value(self.doc, i, 0);
                    item(ItemKind::Variable, d.name.clone(), value.map_or(String::new(), |v| format!("= {v}")))
                });
                let platform = spec::PLATFORM_ARGS.iter().map(|(n, help)| item(ItemKind::Variable, *n, short(help)));
                self.from(self.start, globals.chain(platform).filter(|i| !taken(&i.label)).collect())
            }
            Kind::Healthcheck if before == 0 => self.values(self.start, &["CMD", "NONE"]),
            Kind::Stopsignal => self.values(self.start, &spec::SIGNALS),
            Kind::Expose => {
                let word = &self.ins.code.text[self.start..self.caret];
                let (port, _) = word.split_once('/')?;
                self.values(self.start + port.len() + 1, &["tcp", "udp", "sctp"])
            }
            Kind::Onbuild => Some(keywords(self.at..self.at, false, false, false)),
            _ => None,
        }
    }

    fn paths(&self, start: usize) -> Option<Completion> {
        let project = self.project?;
        let typed = &self.ins.code.text[start..self.caret];
        if context::is_remote(typed) || typed.contains('$') {
            return None;
        }
        let (folder, name) = typed.rsplit_once('/').map_or(("", typed), |(f, n)| (f, n));
        let context = project.context(&context::sources(self.doc, self.model));
        let quoted = self.ins.word(&self.ins.rest).starts_with('[');
        let from = self.caret - name.len();
        let end = self.ins.code.text[self.caret..self.end].find('/').map_or(self.end, |i| self.caret + i);
        let slash = self.ins.code.text[end..].starts_with('/');
        let folder = if folder.is_empty() { "." } else { folder.trim_start_matches('/') };
        let mut found = project.list(&context, folder);
        found.retain(|(n, ..)| n != ".git" && (quoted || !n.contains(char::is_whitespace)));
        found.sort_by(|a, b| (a.2, a.1 == Entry::File, &a.0).cmp(&(b.2, b.1 == Entry::File, &b.0)));
        let items = found.into_iter().map(|(name, entry, ignored)| {
            let folder = entry == Entry::Folder;
            let insert = if folder && !slash { format!("{name}/") } else { name.clone() };
            let detail = if ignored { "Kept out by .dockerignore" } else { "" };
            let kind = if folder { ItemKind::Folder } else { ItemKind::File };
            Item { insert, ..item(kind, name, detail) }
        });
        Place { end, ..*self }.from(from, items.collect())
    }
}
