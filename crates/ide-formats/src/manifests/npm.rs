//! `package.json`: its dependencies, and the scripts that run one another.

pub use super::shell::{Call, Calls};

use super::scan::{self, At, Kind};
use super::shell::{self, Source};
use super::{Paints, Role, versions};
use crate::complete::escape;
use crate::names::Names;
use crate::suggest::closest;
use crate::support::Target;
use crate::value::Span;
use crate::{Context, File, Fix, Format, Item, ItemKind, Problem};
use std::path::Path;

pub(crate) fn applies(file: File<'_>) -> bool {
    file.format == Format::Json && file.path.file_name().is_some_and(|name| name == "package.json")
}

const DEPENDENCIES: &[&str] =
    &["dependencies", "devDependencies", "peerDependencies", "optionalDependencies", "resolutions"];

pub(super) fn paint(text: &str, out: &mut Paints) {
    scan::json(text, &mut |at| value(text, &at, out));
}

fn value(text: &str, at: &At<'_>, out: &mut Paints) {
    let (value, start) = (&text[at.span.clone()], at.span.start);
    let dependency = DEPENDENCIES.iter().any(|table| at.is(&[table, "*"]));
    if at.kind == Kind::Key && dependency {
        return out.push((start..start + versions::scope(value), Role::Group));
    }
    if at.kind != Kind::String {
        return;
    }
    if at.is(&["scripts", "*"]) {
        return shell::read(&Source::json(value, start), out, &mut Vec::new());
    }
    // An escape in a version is none, and would be coloured as a part of it.
    if value.contains('\\') {
        return;
    }
    if dependency
        || at.within(&["overrides", "*"])
        || at.is(&["pnpm", "overrides", "*"])
        || at.is(&["catalog", "*"])
        || at.is(&["workspaces", "catalog", "*"])
    {
        versions::npm(value, start, out);
    } else if at.is(&["version"])
        || at.is(&["engines", "*"])
        || at.is(&["volta", "*"])
        || at.is(&["devEngines", "*", "version"])
    {
        versions::range(value, start, out);
    } else if at.is(&["packageManager"]) {
        // `pnpm@9.1.0+sha512.…`
        let hash = value.find("+sha").unwrap_or(value.len());
        versions::package(&value[..hash], start, out);
        out.push((start + hash..at.span.end, Role::Muted));
    } else if at.is(&["workspaces", "[]"]) || at.is(&["workspaces", "packages", "[]"]) {
        out.push((at.span.clone(), Role::Source));
    }
}

/// A script with the scripts that its command runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Script {
    pub name: String,
    pub name_span: Span,
    pub command: String,
    pub calls: Vec<Call>,
}

pub fn scripts(text: &str) -> Vec<Script> {
    let mut out: Vec<Script> = Vec::new();
    scan::json(text, &mut |at| {
        if !at.is(&["scripts", "*"]) {
            return;
        }
        let value = &text[at.span.clone()];
        match at.kind {
            Kind::Key => out.push(Script {
                name: value.to_owned(),
                name_span: at.span.clone(),
                command: String::new(),
                calls: Vec::new(),
            }),
            Kind::String => {
                if let Some(script) = out.last_mut() {
                    let source = Source::json(value, at.span.start);
                    shell::read(&source, &mut Vec::new(), &mut script.calls);
                    script.command = source.text;
                }
            }
            Kind::Word => {}
        }
    });
    out
}

/// The script that `name` runs before or after, by its name: `build` for `prebuild`.
fn hooked<'s>(name: &str, all: &'s [Script]) -> Option<(&'static str, &'s Script)> {
    ["pre", "post"].into_iter().find_map(|when| {
        let main = name.strip_prefix(when)?;
        Some((when, all.iter().find(|script| script.name == main)?))
    })
}

/// The programs that the dependencies bring, when they are installed.
fn programs(path: &Path, context: &Context<'_>) -> Option<Vec<String>> {
    let folders = path.ancestors().skip(1).take_while(|dir| context.root.is_none_or(|root| dir.starts_with(root)));
    let found: Vec<String> = folders.flat_map(|dir| (context.list)(&dir.join("node_modules/.bin"))).collect();
    (!found.is_empty()).then_some(found)
}

pub(crate) fn check(file: File<'_>, context: &Context<'_>) -> Vec<Problem> {
    let all = scripts(file.text);
    let mut installed = None;
    let mut problems = Vec::new();
    for call in all.iter().flat_map(|script| &script.calls) {
        if call.calls == Calls::Maybe || all.iter().any(|script| call.runs(&script.name)) {
            continue;
        }
        if call.calls == Calls::ScriptOrProgram {
            let installed = installed.get_or_insert_with(|| programs(file.path, context));
            let Some(programs) = installed else { continue };
            if programs.iter().any(|p| p.strip_suffix(".cmd").unwrap_or(p) == call.name) {
                continue;
            }
        }
        let meant = closest(&call.name, all.iter().map(|script| script.name.as_str()));
        let message = match meant {
            _ if call.is_pattern() => format!("No script matches {}.", call.name),
            Some(meant) => format!("There is no script {}. Did you mean {meant}?", call.name),
            None => format!("There is no script {}.", call.name),
        };
        problems.push(Problem::warning(call.span.clone(), message, "unresolved-script"));
    }
    problems
}

/// The script that a misspelled name means.
pub(crate) fn fixes(file: File<'_>, context: &Context<'_>) -> Vec<Fix> {
    let all = scripts(file.text);
    let fix = |problem: Problem| {
        let meant = closest(&file.text[problem.span.clone()], all.iter().map(|script| script.name.as_str()))?;
        // A name with an escape is rare, and not worth writing one.
        let plain = !meant.contains(['\\', '"']);
        plain.then(|| Fix {
            title: format!("Change to {meant}"),
            problem: problem.span.clone(),
            code: problem.code,
            span: problem.span,
            text: meant.to_owned(),
        })
    };
    check(file, context).into_iter().filter_map(fix).collect()
}

/// The scripts with every call of them. `prebuild` names `build` too: it runs before it.
pub(crate) fn names(text: &str) -> Vec<Names> {
    let all = scripts(text);
    let calls = || all.iter().flat_map(|script| &script.calls);
    let mut out: Vec<Names> = all
        .iter()
        .map(|script| {
            let called = calls().filter(|call| call.name == script.name).map(|call| call.span.clone());
            let hooks = all.iter().filter_map(|other| {
                let (when, main) = hooked(&other.name, &all)?;
                (main.name == script.name).then(|| other.name_span.start + when.len()..other.name_span.end)
            });
            Names {
                name: script.name.clone(),
                kind: "script",
                declared: vec![script.name_span.clone()],
                used: called.chain(hooks).collect(),
            }
        })
        .collect();
    // On `build` in `prebuild`, `build` is meant.
    out.sort_by_key(|names| hooked(&names.name, &all).is_some());
    out
}

/// The scripts that a pattern runs; [`names`] know the rest.
pub(crate) fn definition(text: &str, offset: usize) -> Vec<Target> {
    let all = scripts(text);
    let mut calls = all.iter().flat_map(|script| &script.calls);
    let Some(call) = calls.find(|call| call.is_pattern() && on(&call.span, offset)) else { return Vec::new() };
    let run = all.iter().filter(|script| call.runs(&script.name));
    run.map(|script| Target { file: None, span: script.name_span.clone() }).collect()
}

fn on(span: &Span, offset: usize) -> bool {
    span.start <= offset && offset <= span.end
}

/// What a script runs, with the ones npm runs before and after it.
pub(crate) fn hover(text: &str, offset: usize) -> Option<(Span, String)> {
    let all = scripts(text);
    let call = all.iter().flat_map(|script| &script.calls).find(|call| on(&call.span, offset));
    let (span, run): (Span, Vec<&Script>) = match call {
        Some(call) => (call.span.clone(), all.iter().filter(|script| call.runs(&script.name)).collect()),
        None => {
            let script = all.iter().find(|script| on(&script.name_span, offset))?;
            (script.name_span.clone(), vec![script])
        }
    };
    let parts: Vec<String> = run
        .into_iter()
        .map(|script| {
            let mut text = format!("**{}**\n\n```sh\n{}\n```", script.name, script.command);
            let other = |when: &str| all.iter().find(|other| other.name == format!("{when}{}", script.name));
            let hooks = [("Before it", other("pre")), ("After it", other("post"))];
            for (when, hook) in hooks.into_iter().filter_map(|(when, hook)| Some((when, hook?))) {
                text += &format!("\n\n{when}: `{}`", hook.name);
            }
            if let Some((when, main)) = hooked(&script.name, &all) {
                let when = if when == "pre" { "before" } else { "after" };
                text += &format!("\n\nRuns {when} `{}`", main.name);
            }
            text
        })
        .collect();
    (!parts.is_empty()).then(|| (span, parts.join("\n\n---\n\n")))
}

/// The names of the scripts after `npm run `.
pub(crate) fn complete(text: &str, offset: usize) -> Vec<Item> {
    let mut found = None;
    scan::json(text, &mut |at| {
        if at.kind == Kind::String && at.is(&["scripts", "*"]) && on(&at.span, offset) {
            found = Some((at.path[1].clone(), at.span));
        }
    });
    let Some((own, span)) = found else { return Vec::new() };
    // With a letter more, a name that is not there yet is one.
    let typed = Source::json(&text[span.clone()], span.start).before(offset);
    if typed.text.is_empty() {
        return Vec::new();
    }
    let mut calls = Vec::new();
    shell::read(&typed.with_letter(), &mut Vec::new(), &mut calls);
    let Some(call) = calls.into_iter().find(|call| call.span.end == offset) else { return Vec::new() };
    let start = call.span.start;
    let end = offset
        + text[offset..span.end]
            .find(|c: char| !c.is_alphanumeric() && !"-_:.".contains(c))
            .unwrap_or(span.end - offset);
    let others = scripts(text).into_iter().filter(|script| script.name != own);
    others
        .map(|script| Item {
            label: script.name.clone(),
            detail: Some(script.command),
            insert: escape(&script.name),
            replace: start..end,
            kind: ItemKind::Value,
            documentation: None,
            deprecated: false,
            required: false,
        })
        .collect()
}
