//! What stands at a place of a Dockerfile: its description, what declares it and where else it is used.

use super::context::{self, Project};
use super::model::{Decl, Model, VarKind, mount_fields};
use super::parse::{Document, Instruction, Span};
use super::spec;

/// A place to go to; `path` is from the project root, and `None` is the Dockerfile itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub path: Option<String>,
    pub at: Span,
}

/// Something with a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Symbol {
    Stage(usize),
    /// A declaration of the variable.
    Var(usize),
}

fn holds(span: &Span, at: usize) -> bool {
    span.start <= at && at <= span.end
}

/// The symbol at `at`, and the range of its name there.
fn symbol(doc: &Document, model: &Model, at: usize) -> Option<(Symbol, Span)> {
    for (i, stage) in model.stages.iter().enumerate() {
        if let Some(name) = stage.name_at.as_ref().filter(|n| holds(n, at)) {
            return Some((Symbol::Stage(i), name.clone()));
        }
    }
    if let Some(used) = model.stage_uses.iter().find(|u| holds(&u.at, at)) {
        return Some((Symbol::Stage(used.stage?), used.at.clone()));
    }
    if let Some(i) = model.decls.iter().position(|d| holds(&d.at, at)) {
        return Some((Symbol::Var(i), model.decls[i].at.clone()));
    }
    let used = model.uses.iter().find(|u| holds(&u.at, at) && !u.trigger)?;
    Some((Symbol::Var(model.find(doc, &used.name, used.instruction, used.pair)?), used.at.clone()))
}

fn instruction_at(doc: &Document, at: usize) -> Option<&Instruction> {
    let outer = doc.instructions.iter().find(|i| holds(&i.span, at))?;
    let inner = outer.trigger.as_deref().filter(|t| outer.at(&t.name).start <= at);
    Some(inner.unwrap_or(outer))
}

/// The `ARG` above the stages that a stage's `ARG name` repeats.
fn origin(model: &Model, decl: usize) -> Option<usize> {
    let d = &model.decls[decl];
    if d.kind != VarKind::Arg || d.stage.is_none() || d.value.is_some() {
        return None;
    }
    model.global(&d.name)
}

pub fn definition(doc: &Document, model: &Model, at: usize, project: Option<&Project>) -> Option<(Span, Vec<Target>)> {
    if let Some((symbol, name)) = symbol(doc, model, at) {
        let place = match symbol {
            Symbol::Stage(i) => {
                let stage = &model.stages[i];
                let from = &doc.instructions[stage.instructions.start];
                stage.name_at.clone().unwrap_or_else(|| from.at(&from.name))
            }
            Symbol::Var(i) if model.decls[i].at == name => model.decls[origin(model, i)?].at.clone(),
            Symbol::Var(i) => model.decls[i].at.clone(),
        };
        return (place != name).then(|| (name, vec![Target { path: None, at: place }]));
    }
    let project = project?;
    let sources = context::sources(doc, model);
    let source = sources.iter().find(|s| holds(&s.at, at))?;
    let context = project.context(&sources);
    let mut targets: Vec<Target> = project.target(&context, source).into_iter().collect();
    targets.extend(project.ignored_by(&context, source).map(|(file, rule)| Target { path: Some(file), at: rule }));
    (!targets.is_empty()).then(|| (source.at.clone(), targets))
}

/// Every place the name at `at` stands for the same thing, the declarations included.
pub fn occurrences(doc: &Document, model: &Model, at: usize) -> Option<(Span, Vec<Span>)> {
    let (symbol, name) = symbol(doc, model, at)?;
    let mut places: Vec<Span> = match symbol {
        Symbol::Stage(i) => {
            let named = |text: &str| !text.bytes().all(|c| c.is_ascii_digit());
            let uses = model.stage_uses.iter().filter(|u| u.stage == Some(i) && named(&u.text));
            uses.map(|u| u.at.clone()).chain(model.stages[i].name_at.clone()).collect()
        }
        Symbol::Var(i) => {
            let groups = groups(doc, model);
            let named = model.named(&model.decls[i].name).iter();
            let decls = named.filter(|d| groups[**d] == groups[i]).map(|d| model.decls[*d].at.clone());
            let uses = model.uses.iter().filter(|u| u.name == model.decls[i].name && !u.trigger);
            let uses = uses
                .filter(|u| model.find(doc, &u.name, u.instruction, u.pair).is_some_and(|d| groups[d] == groups[i]));
            decls.chain(uses.map(|u| u.at.clone())).collect()
        }
    };
    places.sort_by_key(|p| p.start);
    places.dedup();
    Some((name, places))
}

/// A stage or a variable, with all its places.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    pub name: String,
    pub kind: &'static str,
    pub declared: Vec<Span>,
    pub used: Vec<Span>,
}

pub fn names(doc: &Document, model: &Model) -> Vec<Name> {
    let mut found: Vec<Name> = Vec::new();
    for (i, stage) in model.stages.iter().enumerate() {
        let Some(at) = &stage.name_at else { continue };
        let named = |u: &&super::model::StageUse| u.stage == Some(i) && !u.text.bytes().all(|c| c.is_ascii_digit());
        let used = model.stage_uses.iter().filter(named).map(|u| u.at.clone()).collect();
        found.push(Name { name: doc.source[at.clone()].to_owned(), kind: "stage", declared: vec![at.clone()], used });
    }
    let groups = groups(doc, model);
    let mut place: Vec<Option<usize>> = vec![None; model.decls.len()];
    for (i, decl) in model.decls.iter().enumerate() {
        let n = *place[groups[i]].get_or_insert_with(|| {
            found.push(Name { name: decl.name.clone(), kind: "variable", declared: Vec::new(), used: Vec::new() });
            found.len() - 1
        });
        found[n].declared.push(decl.at.clone());
    }
    for used in model.uses.iter().filter(|u| !u.trigger) {
        if let Some(n) = model.find(doc, &used.name, used.instruction, used.pair).and_then(|d| place[groups[d]]) {
            found[n].used.push(used.at.clone());
        }
    }
    found
}

/// For each declaration, the first one of its variable: `ENV A` after `ARG A`, `ARG A` after the one above `FROM`.
fn groups(doc: &Document, model: &Model) -> Vec<usize> {
    let mut groups = Vec::with_capacity(model.decls.len());
    for (i, d) in model.decls.iter().enumerate() {
        let global = || model.global(&d.name).filter(|_| d.stage.is_some() && d.kind == VarKind::Arg);
        let earlier = model.find(doc, &d.name, d.instruction, None).or_else(global).filter(|e| *e < i);
        groups.push(earlier.map_or(i, |e| groups[e]));
    }
    groups
}

/// The description of what is at `at`, in Markdown.
pub fn describe(doc: &Document, model: &Model, at: usize) -> Option<(Span, String)> {
    if let Some((symbol, name)) = symbol(doc, model, at) {
        let text = match symbol {
            Symbol::Stage(i) => {
                let from = &doc.instructions[model.stages[i].instructions.start];
                described(&code(from.line()), &from.comments)
            }
            Symbol::Var(i) => variable(doc, model, i),
        };
        return Some((name, text));
    }
    if let Some(used) = model.uses.iter().find(|u| holds(&u.at, at)) {
        let help = spec::platform_arg(&used.name)?;
        return Some((used.at.clone(), format!("**{}**\n\n{help}", used.name)));
    }
    let ins = instruction_at(doc, at)?;
    let kind = ins.kind?;
    let name = ins.at(&ins.name);
    if holds(&name, at) {
        let (usage, help) = spec::help(kind);
        return Some((name, format!("{}\n\n{help}", code(usage))));
    }
    let flag = ins.flags.iter().find(|f| holds(&ins.at(&f.at), at))?;
    let name = ins.at(&flag.name_at);
    if holds(&name, at) {
        let help = spec::flags(kind).iter().find(|s| s.name == flag.name)?.help;
        return Some((name, format!("**--{}**\n\n{help}", flag.name)));
    }
    if flag.name == "mount" {
        let (field, field_at) = mount_fields(ins, flag).into_iter().find(|(_, a)| holds(&ins.at(a), at))?;
        let (key, value) = field.split_once('=').unwrap_or((field, ""));
        let key_at = ins.at(&(field_at.start..field_at.start + key.len()));
        if holds(&key_at, at) {
            let help = spec::MOUNT_KEYS.iter().find(|(k, _, help)| *k == key && !help.is_empty())?.2;
            return Some((key_at, format!("**{key}**\n\n{help}")));
        }
        let help = spec::MOUNT_TYPES.iter().find(|(n, _)| key == "type" && *n == value)?.1;
        let value_at = ins.at(&(field_at.end - value.len()..field_at.end));
        return Some((value_at, format!("**{value}**\n\n{help}")));
    }
    None
}

fn code(text: &str) -> String {
    format!("```dockerfile\n{text}\n```")
}

fn described(text: &str, comments: &[String]) -> String {
    if comments.is_empty() { text.to_owned() } else { format!("{text}\n\n{}", comments.join("\n")) }
}

fn variable(doc: &Document, model: &Model, i: usize) -> String {
    let shown = origin(model, i).unwrap_or(i);
    let d: &Decl = &model.decls[shown];
    let keyword = if d.kind == VarKind::Arg { "ARG" } else { "ENV" };
    let head = match &d.value {
        Some(value) => code(&format!("{keyword} {}={value}", d.name)),
        None => code(&format!("{keyword} {}", d.name)),
    };
    let mut text = described(&head, &doc.instructions[d.instruction].comments);
    let value = model.value(doc, shown, 0);
    if let Some(value) = value.filter(|v| d.value.as_deref().is_some_and(|raw| raw.trim_matches(['"', '\'']) != v)) {
        text += &format!("\n\nValue: `{value}`");
    }
    if let Some(help) = spec::platform_arg(&d.name).filter(|_| d.value.is_none()) {
        text += &format!("\n\n{help}");
    } else if d.kind == VarKind::Arg && d.value.is_none() {
        text += "\n\nNo default value: set it with `--build-arg`.";
    }
    text
}

/// Whether the symbol at `at` can be called `name`.
pub fn can_rename(doc: &Document, model: &Model, at: usize, name: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    match symbol(doc, model, at) {
        Some((Symbol::Stage(_), _)) => {
            name.starts_with(|c: char| c.is_ascii_alphabetic())
                && name.chars().all(|c| word(c) || matches!(c, '-' | '.'))
        }
        Some((Symbol::Var(_), _)) => {
            !name.is_empty() && !name.starts_with(|c: char| c.is_ascii_digit()) && name.chars().all(word)
        }
        None => false,
    }
}
