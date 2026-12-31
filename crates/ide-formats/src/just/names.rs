//! Where the names of a justfile lead, what can be written at a place, and what is known of a name.

use super::Read;
use super::builtins::{ATTRIBUTES, CONSTANTS, FUNCTIONS, LIST_FUNCTIONS, SETTINGS, Takes, builtin};
use super::lexer::{End, Kind, Token, identifier_continue};
use super::parser::{Attribute, Expr, Name, Parameter, Recipe, Reference, before, parse};
use super::scope::{Scope, Source, Sources, Target, beside};
use crate::{Item, ItemKind, Span};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// A place a name leads to: the file, its text and the name in it. For a whole file the span is empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Definition {
    pub path: PathBuf,
    pub text: String,
    pub span: Span,
}

/// What a name at some place stands for.
enum Use<'a> {
    Variable(&'a Name, &'a [Parameter], &'a [Name]),
    Function(&'a Name),
    /// A path of modules and the recipe, or module, it ends with.
    Recipe(&'a [Name]),
    File(&'a super::parser::Import),
    Module(&'a super::parser::Module),
    Setting(&'a Name),
    Attribute(&'a Name),
    /// The name in its own definition.
    Defined(&'a Recipe),
}

fn on(span: &Span, offset: usize) -> bool {
    span.start <= offset && offset <= span.end
}

/// The name of `path` at `offset`, with the modules before it.
fn part(path: &[Name], offset: usize) -> Option<&[Name]> {
    path.iter().position(|n| on(&n.span, offset)).map(|i| &path[..=i])
}

fn in_expression<'a>(
    expr: &'a Expr,
    offset: usize,
    parameters: &'a [Parameter],
    names: &'a [Name],
) -> Option<(Span, Use<'a>)> {
    expr.references.iter().find_map(|r| match r {
        Reference::Variable(name) if on(&name.span, offset) => {
            Some((name.span.clone(), Use::Variable(name, parameters, names)))
        }
        Reference::Call { name, .. } if on(&name.span, offset) => Some((name.span.clone(), Use::Function(name))),
        _ => None,
    })
}

fn in_attributes<'a>(all: &'a [Attribute], offset: usize, parameters: &'a [Parameter]) -> Option<(Span, Use<'a>)> {
    all.iter().find_map(|a| {
        if on(&a.name.span, offset) {
            return Some((a.name.span.clone(), Use::Attribute(&a.name)));
        }
        let values = a.values.iter().chain(a.keys.iter().filter_map(|(_, v)| v.as_ref()));
        values.into_iter().find_map(|v| in_expression(v, offset, parameters, &[]))
    })
}

fn used(source: &Source, offset: usize) -> Option<(Span, Use<'_>)> {
    let file = &source.file;
    let recipe = |r| recipe_at(r, offset);
    file.recipes
        .iter()
        .find_map(recipe)
        .or_else(|| file.assignments.iter().find_map(|a| in_expression(&a.value, offset, &[], &[])))
        .or_else(|| file.functions.iter().find_map(|f| in_expression(&f.body, offset, &[], &f.parameters)))
        .or_else(|| {
            let alias = file.aliases.iter().find_map(|a| part(&a.target, offset))?;
            Some((alias.last()?.span.clone(), Use::Recipe(alias)))
        })
        .or_else(|| file.imports.iter().find(|i| on(&i.span, offset)).map(|i| (i.span.clone(), Use::File(i))))
        .or_else(|| {
            file.modules.iter().find_map(|m| {
                let spans = std::iter::once(&m.name.span).chain(m.path.iter().map(|p| &p.0));
                let span = spans.into_iter().find(|s| on(s, offset))?;
                Some((span.clone(), Use::Module(m)))
            })
        })
        .or_else(|| {
            file.settings.iter().find_map(|s| {
                if on(&s.name.span, offset) {
                    return Some((s.name.span.clone(), Use::Setting(&s.name)));
                }
                s.values.iter().find_map(|v| in_expression(v, offset, &[], &[]))
            })
        })
        .or_else(|| {
            let preludes = file.assignments.iter().map(|a| &a.prelude).chain(file.aliases.iter().map(|a| &a.prelude));
            let mut preludes = preludes.chain(file.modules.iter().map(|m| &m.prelude));
            preludes.find_map(|p| in_attributes(&p.attributes, offset, &[]))
        })
}

fn recipe_at(recipe: &Recipe, offset: usize) -> Option<(Span, Use<'_>)> {
    if on(&recipe.name.span, offset) {
        return Some((recipe.name.span.clone(), Use::Defined(recipe)));
    }
    let parameters = recipe.parameters.as_slice();
    let named = recipe.dependencies.iter().find_map(|d| part(&d.path, offset));
    if let Some(named) = named {
        return Some((named.last()?.span.clone(), Use::Recipe(named)));
    }
    let defaults = recipe.parameters.iter().filter_map(|p| p.default.as_ref());
    let arguments = recipe.dependencies.iter().flat_map(|d| &d.arguments);
    let mut all = defaults.chain(arguments).chain(recipe.body.iter().flat_map(|l| &l.interpolations));
    all.find_map(|e| in_expression(e, offset, parameters, &[]))
        .or_else(|| in_attributes(&recipe.prelude.attributes, offset, parameters))
}

fn definition(source: &Source, name: &Name) -> Definition {
    Definition { path: source.path.clone(), text: source.text.clone(), span: name.span.clone() }
}

fn whole(source: &Source) -> Definition {
    Definition { path: source.path.clone(), text: source.text.clone(), span: 0..0 }
}

fn modules(scope: &Scope) -> impl Iterator<Item = (&Rc<Source>, &super::parser::Module)> {
    scope.files.iter().flat_map(|f| f.file.modules.iter().map(move |m| (f, m)))
}

/// What the name at `offset` leads to, and where it is.
pub fn definitions(
    path: &Path,
    text: &str,
    offset: usize,
    project: Option<&Path>,
    read: &Read<'_>,
) -> Option<(Span, Vec<Definition>)> {
    let (sources, source) = Sources::new(path, text, read);
    let (span, used) = used(&source, offset)?;
    let scope = sources.around(&source, project);
    let files = scope.files.iter();
    let found: Vec<Definition> = match used {
        Use::Variable(name, parameters, names) => {
            let own = parameters.iter().map(|p| &p.name).chain(names).find(|n| n.text == name.text);
            match own {
                Some(own) => vec![definition(&source, own)],
                None => {
                    let all = files.flat_map(|f| f.file.assignments.iter().map(move |a| (f, &a.name)));
                    all.filter(|(_, n)| n.text == name.text).map(|(f, n)| definition(f, n)).collect()
                }
            }
        }
        Use::Function(name) => {
            let all = files.flat_map(|f| f.file.functions.iter().map(move |a| (f, &a.name)));
            all.filter(|(_, n)| n.text == name.text).map(|(f, n)| definition(f, n)).collect()
        }
        Use::Recipe(names) => {
            let (last, before) = names.split_last()?;
            let scope = sources.inside(&scope, before).ok()??;
            let recipes = scope.files.iter().flat_map(|f| f.file.recipes.iter().map(move |r| (f, &r.name)));
            let mut found: Vec<_> =
                recipes.filter(|(_, n)| n.text == last.text).map(|(f, n)| definition(f, n)).collect();
            if found.is_empty() {
                // One of the modules on the way.
                let named = modules(&scope).filter(|(_, m)| m.name.text == last.text);
                found = named
                    .map(|(f, m)| match sources.module(f, m) {
                        Target::File(file) => whole(&file),
                        _ => definition(f, &m.name),
                    })
                    .collect();
            }
            found
        }
        Use::File(import) => {
            sources.get(&beside(&source.path, import.path.as_deref()?)).iter().map(|f| whole(f)).collect()
        }
        Use::Module(module) => match sources.module(&source, module) {
            Target::File(file) => vec![whole(&file)],
            _ => Vec::new(),
        },
        Use::Setting(_) | Use::Attribute(_) | Use::Defined(_) => Vec::new(),
    };
    (!found.is_empty()).then_some((span, found))
}

fn fenced(code: &str) -> String {
    format!("```just\n{code}\n```")
}

fn described(code: &str, about: Option<&str>) -> String {
    match about {
        Some(about) => format!("{}\n\n{about}", fenced(code)),
        None => fenced(code),
    }
}

/// Markdown about the name at `offset`.
pub fn hover(
    path: &Path,
    text: &str,
    offset: usize,
    project: Option<&Path>,
    read: &Read<'_>,
) -> Option<(Span, String)> {
    let (sources, source) = Sources::new(path, text, read);
    let (span, used) = used(&source, offset)?;
    let scope = sources.around(&source, project);
    let about = match used {
        Use::Defined(recipe) => described(&recipe.signature, recipe.prelude.doc().as_deref()),
        Use::Recipe(names) => {
            let (last, before) = names.split_last()?;
            let scope = sources.inside(&scope, before).ok()??;
            let recipe = scope.files.iter().flat_map(|f| &f.file.recipes).find(|r| r.name.text == last.text);
            match recipe {
                Some(recipe) => described(&recipe.signature, recipe.prelude.doc().as_deref()),
                None => {
                    let (_, module) = modules(&scope).find(|(_, m)| m.name.text == last.text)?;
                    described(&format!("mod {}", last.text), module.prelude.doc().as_deref())
                }
            }
        }
        Use::Variable(name, parameters, names) => {
            if parameters.iter().any(|p| p.name.text == name.text) || names.iter().any(|n| n.text == name.text) {
                format!("`{}`: parameter", name.text)
            } else {
                let all = scope.files.iter().flat_map(|f| f.file.assignments.iter().map(move |a| (f, a)));
                match { all }.find(|(_, a)| a.name.text == name.text) {
                    Some((file, a)) => {
                        let value = &file.text[a.value.span.clone()];
                        described(&format!("{} := {value}", name.text), a.prelude.doc().as_deref())
                    }
                    None => CONSTANTS.iter().find(|c| c.0 == name.text).map(|c| format!("`{}`: {}", c.0, c.1))?,
                }
            }
        }
        Use::Function(name) => {
            let own = scope.files.iter().flat_map(|f| &f.file.functions).find(|f| f.name.text == name.text);
            match own {
                Some(own) => {
                    let parameters: Vec<&str> = own.parameters.iter().map(|p| p.text.as_str()).collect();
                    described(&format!("{}({})", name.text, parameters.join(", ")), own.prelude.doc().as_deref())
                }
                None => {
                    let known = builtin(&name.text)?;
                    described(&format!("{}({})", known.name, known.parameters), Some(known.about))
                }
            }
        }
        Use::Setting(name) => {
            let known = SETTINGS.iter().find(|s| s.name == name.text)?;
            described(&format!("set {}", known.name), Some(known.about))
        }
        Use::Attribute(name) => {
            let known = ATTRIBUTES.iter().find(|a| a.name == name.text)?;
            described(&format!("[{}]", known.name), Some(known.about))
        }
        Use::File(_) | Use::Module(_) => return None,
    };
    Some((span, about))
}

/// What the tokens of an item before the cursor say can follow.
enum Wanted {
    Item,
    Setting,
    Bool,
    Attribute,
    /// The keys of an attribute, with expressions for the values of the others.
    Key(&'static [&'static str]),
    /// A recipe, inside of these modules.
    Recipe(Vec<Name>),
    /// A value; the parameters of the recipe it is in can be named.
    Expression,
}

fn wanted(text: &str, tokens: &[Token], end: End) -> Option<Wanted> {
    use Kind::*;
    match end {
        End::Interpolation => return Some(Wanted::Expression),
        End::Code => {}
        _ => return None,
    }
    // The word being typed doesn't say what is wanted.
    let typed = |t: &&Token| t.kind == Identifier && t.span.end == text.len();
    let tokens = &tokens[..tokens.len() - tokens.iter().rev().take_while(|t| t.kind == Eof).count()];
    let tokens = &tokens[..tokens.len() - usize::from(tokens.last().as_ref().is_some_and(typed))];
    let line = tokens.iter().rposition(|t| matches!(t.kind, Eol | Dedent | Indent)).map_or(0, |i| i + 1);
    let item = &tokens[line..];
    let word = |i: usize| item.get(i).filter(|t| t.kind == Identifier).map(|t| &text[t.span.clone()]);
    let kinds: Vec<Kind> = item.iter().map(|t| t.kind).collect();
    let depth = |open: Kind, close: Kind| {
        kinds.iter().filter(|k| **k == open).count().saturating_sub(kinds.iter().filter(|k| **k == close).count())
    };
    let last = kinds.last().copied();
    if kinds.is_empty() || kinds == [At] {
        return Some(Wanted::Item);
    }
    if kinds[0] == BracketL {
        if depth(BracketL, BracketR) == 0 {
            return None;
        }
        if depth(ParenL, ParenR) == 0 {
            return if matches!(last, Some(BracketL | Comma)) {
                Some(Wanted::Attribute)
            } else {
                Some(Wanted::Expression)
            };
        }
        let open = kinds.iter().rposition(|k| *k == ParenL)?;
        let name = open.checked_sub(1).and_then(word)?;
        let keys = ATTRIBUTES.iter().find(|a| a.name == name).map_or(&[][..], |a| a.keys);
        let starts = matches!(last, Some(ParenL | Comma)) && !keys.is_empty();
        return Some(if starts { Wanted::Key(keys) } else { Wanted::Expression });
    }
    // `a::b::` before the cursor.
    let modules = || {
        let mut names = Vec::new();
        let mut at = item.len();
        while at >= 2 && item[at - 1].kind == ColonColon && item[at - 2].kind == Identifier {
            let span = item[at - 2].span.clone();
            names.insert(0, Name { text: text[span.clone()].to_owned(), span });
            at -= 2;
        }
        names
    };
    let assigned = kinds.iter().position(|k| *k == ColonEquals);
    match (word(0), assigned) {
        (Some("set"), None) if kinds.len() == 1 => return Some(Wanted::Setting),
        (Some("set"), Some(2)) => {
            let takes = SETTINGS.iter().find(|s| Some(s.name) == word(1)).map(|s| s.takes)?;
            return match takes {
                Takes::Bool => (kinds.len() == 3).then_some(Wanted::Bool),
                Takes::Literal => None,
                Takes::Expression | Takes::Command => Some(Wanted::Expression),
            };
        }
        (Some("alias"), Some(2)) => return Some(Wanted::Recipe(modules())),
        (_, Some(_)) => return Some(Wanted::Expression),
        _ => {}
    }
    let Some(colon) = kinds.iter().position(|k| *k == Colon) else {
        // The default of a parameter.
        return matches!(last, Some(Equals | Plus | Slash | ParenL | Comma)).then_some(Wanted::Expression);
    };
    if depth(ParenL, ParenR) == 0 {
        return Some(Wanted::Recipe(modules()));
    }
    // `(recipe argument …)`: the first name is the recipe.
    let open = colon + kinds[colon..].iter().rposition(|k| *k == ParenL)?;
    let first = kinds[open + 1..].iter().all(|k| matches!(k, Identifier | ColonColon))
        && matches!(last, Some(ParenL | ColonColon));
    let call = open.checked_sub(1).is_some_and(|i| kinds[i] == Identifier) && depth(ParenL, ParenR) > 1;
    Some(if first && !call { Wanted::Recipe(modules()) } else { Wanted::Expression })
}

const KEYWORDS: &[(&str, &str, &str)] = &[
    ("alias", "alias ${1:name} := ${2:recipe}", "Another name for a recipe"),
    ("export", "export ${1:NAME} := ${2:value}", "A variable recipes see in their environment"),
    ("import", "import '${1:file.just}'", "Include the items of another justfile"),
    ("mod", "mod ${1:name}", "A justfile whose recipes run as `name::recipe`"),
    ("set", "set ", "Change a setting"),
    ("unexport", "unexport ${1:NAME}", "Remove an environment variable"),
];

/// What can be written at `offset`, for the word that is there.
pub fn complete(path_: &Path, text: &str, offset: usize, project: Option<&Path>, read: &Read<'_>) -> Vec<Item> {
    let (tokens, end) = before(&text[..offset]);
    let Some(wanted) = wanted(&text[..offset], &tokens, end) else { return Vec::new() };
    let left = text[..offset].chars().rev().take_while(|c| identifier_continue(*c)).count();
    let right = text[offset..].find(|c| !identifier_continue(c)).unwrap_or(text.len() - offset);
    let replace = offset - left..offset + right;
    let item = |label: &str, kind: ItemKind, detail: Option<&str>, about: Option<String>| Item {
        label: label.to_owned(),
        kind,
        detail: detail.map(str::to_owned),
        documentation: about,
        insert: label.to_owned(),
        replace: replace.clone(),
        deprecated: false,
        required: false,
    };
    let about = |s: &str| Some(s.to_owned());
    let mut out: Vec<Item> = Vec::new();
    match wanted {
        Wanted::Item => out.extend(KEYWORDS.iter().map(|(word, insert, note)| Item {
            insert: (*insert).to_owned(),
            ..item(word, ItemKind::Keyword, None, about(note))
        })),
        Wanted::Setting => out.extend(SETTINGS.iter().map(|s| Item {
            insert: match s.takes {
                Takes::Bool => s.name.to_owned(),
                Takes::Command => format!("{} := ['${{1:sh}}', '${{2:-cu}}']", s.name),
                Takes::Expression | Takes::Literal => format!("{} := '$1'", s.name),
            },
            ..item(s.name, ItemKind::Property, None, about(s.about))
        })),
        Wanted::Bool => out.extend(["true", "false"].map(|v| item(v, ItemKind::Value, None, None))),
        Wanted::Attribute => out.extend(ATTRIBUTES.iter().map(|a| Item {
            insert: if a.min > 0 && a.keys.is_empty() { format!("{}('$1')", a.name) } else { a.name.to_owned() },
            ..item(a.name, ItemKind::Property, None, about(a.about))
        })),
        Wanted::Key(keys) => out.extend(keys.iter().map(|k| item(k, ItemKind::Property, None, None))),
        Wanted::Recipe(before) => {
            let (sources, source) = Sources::new(path_, text, read);
            let scope = sources.around(&source, project);
            let Ok(Some(scope)) = sources.inside(&scope, &before) else { return out };
            for file in &scope.files {
                // A recipe can't depend on itself.
                let own = |r: &Recipe| file.path == source.path && header(text, offset) == Some(r.name.span.start);
                for recipe in file.file.recipes.iter().filter(|r| !own(r)) {
                    let parameters = recipe.signature.trim_start_matches('@').strip_prefix(&recipe.name.text);
                    let parameters = parameters.map(str::trim).filter(|p| !p.is_empty());
                    out.push(item(&recipe.name.text, ItemKind::Keyword, parameters, recipe.prelude.doc()));
                }
                for module in &file.file.modules {
                    out.push(Item {
                        insert: format!("{}::", module.name.text),
                        ..item(&module.name.text, ItemKind::Type, Some("module"), module.prelude.doc())
                    });
                }
            }
        }
        Wanted::Expression => {
            let (sources, source) = Sources::new(path_, text, read);
            let scope = sources.around(&source, project);
            // The recipe the cursor is in, or the function.
            let parameters = source.file.recipes.iter().rfind(|r| r.name.span.start < offset);
            if let Some(recipe) = parameters.filter(|r| holds(text, r.name.span.start, offset)) {
                let names = recipe.parameters.iter().map(|p| &p.name.text);
                out.extend(names.map(|n| item(n, ItemKind::Variable, Some("parameter"), None)));
            }
            for file in &scope.files {
                // A variable can't be a part of its own value.
                let own = |n: &Name| {
                    file.path == source.path
                        && text[..offset].rfind('\n').map_or(0, |i| i + 1) <= n.span.start
                        && n.span.end <= offset
                };
                for a in file.file.assignments.iter().filter(|a| !own(&a.name)) {
                    let value = file.text[a.value.span.clone()].lines().next().unwrap_or_default();
                    out.push(item(&a.name.text, ItemKind::Variable, Some(value), a.prelude.doc()));
                }
                for f in &file.file.functions {
                    let detail = f.parameters.iter().map(|p| p.text.as_str()).collect::<Vec<_>>().join(", ");
                    let known = item(&f.name.text, ItemKind::Value, Some(&format!("({detail})")), f.prelude.doc());
                    out.push(Item { insert: format!("{}($1)", f.name.text), ..known });
                }
            }
            let lists = scope.files.iter().any(|f| f.file.has("lists"));
            for f in FUNCTIONS.iter().filter(|f| lists || !LIST_FUNCTIONS.contains(&f.name)) {
                let insert = if f.max == Some(0) { format!("{}()", f.name) } else { format!("{}($1)", f.name) };
                let detail = format!("({})", f.parameters);
                out.push(Item { insert, ..item(f.name, ItemKind::Value, Some(&detail), about(f.about)) });
            }
            out.extend(["if", "assert"].map(|w| item(w, ItemKind::Keyword, None, None)));
            out.extend(CONSTANTS.iter().map(|(n, note)| item(n, ItemKind::Value, None, about(note))));
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|i| seen.insert(i.label.clone()));
    out
}

/// Where the name starts that the line of `offset` begins with.
fn header(text: &str, offset: usize) -> Option<usize> {
    let line = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let at = line + usize::from(text[line..].starts_with('@'));
    text[at..].starts_with(super::lexer::identifier_start).then_some(at)
}

/// Whether `offset` is in the item that starts at `from`: on its line, or in the indented lines below.
fn holds(text: &str, from: usize, offset: usize) -> bool {
    let between = &text[from..offset];
    between.lines().skip(1).all(|l| l.is_empty() || l.starts_with([' ', '\t'])) && !between.ends_with('\n')
        || between.lines().count() <= 1 && !between.contains('\n')
}

/// The justfile that the file `path` is imported by or a module of, and what its recipes' names start with there.
pub fn owner(path: &Path, read: &Read<'_>) -> Option<(PathBuf, String)> {
    let text = read(path).unwrap_or_default();
    let (sources, source) = Sources::new(path, &text, read);
    sources.owner(&source)
}

/// The recipes of a justfile that can be run: the row of each, its name and the parameters it can't run without.
pub fn recipes(text: &str) -> Vec<(u32, String, Vec<String>)> {
    let file = parse(text);
    let (mut row, mut at) = (0, 0);
    file.recipes
        .iter()
        .map(|r| {
            row += text[at..r.name.span.start].matches('\n').count() as u32;
            at = r.name.span.start;
            let needed = r.parameters.iter().filter(|p| p.required()).map(|p| p.name.text.clone());
            (row, r.name.text.clone(), needed.collect())
        })
        .collect()
}
