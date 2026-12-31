//! Where the names of a GraphQL document lead, what can be written at a place, and what the schema says of a name.

use super::index::{Directive, Field, Index, Input, Kind, Place, Type};
use super::project::{Project, accepts};
use super::walk::{Expected, Named, Role, walk};
use crate::suggest::closest;
use crate::{Item, ItemKind, Problem, Span};
use apollo_compiler::ast::DirectiveLocation;
use std::path::Path;

/// Uses of what the schema calls deprecated.
pub(super) fn deprecated(text: &str, index: &Index) -> Vec<Problem> {
    let walked = walk(text, index);
    let found = walked.names.iter().filter_map(|named| {
        let name = &text[named.span.clone()];
        let (what, reason) = match &named.role {
            Role::Field { on } => {
                (format!("The field {on}.{name} is deprecated."), index.field(on, name)?.deprecated.as_ref()?)
            }
            Role::Argument { on, field } => {
                let argument = index.field(on, field)?.arguments.iter().find(|a| a.name == name)?;
                let what = format!("Field \"{on}.{field}\" argument \"{name}\" is deprecated.");
                (what, argument.deprecated.as_ref()?)
            }
            Role::InputField { on } => {
                let field = index.types.get(on)?.inputs.iter().find(|i| i.name == name)?;
                (format!("The input field {on}.{name} is deprecated."), field.deprecated.as_ref()?)
            }
            Role::Value { on } => {
                let value = index.types.get(on)?.variants.iter().find(|v| v.name == name)?;
                (format!("The enum value \"{on}.{name}\" is deprecated."), value.deprecated.as_ref()?)
            }
            _ => return None,
        };
        let problem = Problem::warning(named.span.clone(), format!("{what} {reason}"), "deprecated");
        Some(Problem { deprecated: true, ..problem })
    });
    found.collect()
}

/// Types a document names that neither the schema nor the document defines.
pub(super) fn unknown_types(text: &str, index: &Index) -> Vec<Problem> {
    let names = walk(text, index).names;
    let own = |name: &str| names.iter().any(|n| n.role == Role::TypeDefinition && &text[n.span.clone()] == name);
    let unknown = names.iter().filter(|n| n.role == Role::Type).filter_map(|n| {
        let name = &text[n.span.clone()];
        let known = index.types.contains_key(name) || own(name);
        (!known).then(|| Problem::error(n.span.clone(), format!("Unknown type \"{name}\"."), "unknown-type"))
    });
    unknown.collect()
}

/// Variables an operation uses without defining them. In a fragment they are those of the operations that spread it.
pub(super) fn undefined_variables(text: &str, index: &Index) -> Vec<Problem> {
    let names = walk(text, index).names;
    let same = |a: &Named, b: &Named| a.definition == b.definition;
    let undefined = names.iter().filter(|n| n.role == Role::Variable).filter_map(|n| {
        let name = &text[n.span.clone()];
        let defined = names.iter().any(|d| {
            same(d, n)
                && (d.role == Role::FragmentDefinition
                    || d.role == Role::VariableDefinition && &text[d.span.clone()] == name)
        });
        let message = || format!("Variable \"${name}\" is not defined.");
        (!defined).then(|| Problem::error(n.span.start - 1..n.span.end, message(), "unknown-variable"))
    });
    undefined.collect()
}

/// Adds to the names nobody defines what was probably meant.
pub(super) fn suggest(text: &str, index: &Index, problems: &mut [Problem]) {
    if !problems.iter().any(|p| p.code.starts_with("unknown-")) {
        return;
    }
    let names = walk(text, index).names;
    for problem in problems.iter_mut().filter(|p| p.code.starts_with("unknown-") || p.code == "validation") {
        let inside = |n: &&Named| problem.span.start <= n.span.start && n.span.end <= problem.span.end;
        let Some(named) = names.iter().find(inside) else { continue };
        let name = &text[named.span.clone()];
        let known: Vec<&str> = match &named.role {
            Role::Field { on } => {
                let has = |ty: &&&str| index.field(ty, name).is_some();
                let possible = index.possible(on);
                if let Some(ty) = possible.iter().find(has).filter(|ty| *ty != on) {
                    problem.message += &format!(" Did you mean to use an inline fragment on \"{ty}\"?");
                    continue;
                }
                index.types.get(on).map(|t| t.fields.iter().map(|f| f.name.as_str()).collect()).unwrap_or_default()
            }
            Role::Argument { on, field } => {
                let field = index.field(on, field);
                field.map(|f| f.arguments.iter().map(|a| a.name.as_str()).collect()).unwrap_or_default()
            }
            Role::InputField { on } => {
                index.types.get(on).map(|t| t.inputs.iter().map(|f| f.name.as_str()).collect()).unwrap_or_default()
            }
            Role::Value { on } => {
                index.types.get(on).map(|t| t.variants.iter().map(|f| f.name.as_str()).collect()).unwrap_or_default()
            }
            Role::Type => index.types.keys().map(String::as_str).collect(),
            Role::Directive => index.directives.keys().map(String::as_str).collect(),
            Role::Fragment => index.fragments.iter().map(|f| f.name.as_str()).collect(),
            _ => continue,
        };
        if let Some(best) = closest(name, known.into_iter()) {
            problem.message += &format!(" Did you mean \"{best}\"?");
        }
    }
}

fn at(names: &[Named], offset: usize) -> Option<&Named> {
    names.iter().find(|n| n.span.start <= offset && offset <= n.span.end)
}

fn fenced(code: &str, about: Option<&str>) -> String {
    match about {
        Some(about) => format!("```graphql\n{code}\n```\n\n{about}"),
        None => format!("```graphql\n{code}\n```"),
    }
}

fn arguments(list: &[Input]) -> String {
    if list.is_empty() {
        return String::new();
    }
    let one = |a: &Input| match &a.default {
        Some(default) => format!("{}: {} = {default}", a.name, a.ty),
        None => format!("{}: {}", a.name, a.ty),
    };
    let all: Vec<String> = list.iter().map(one).collect();
    let line = all.join(", ");
    if line.len() > 80 { format!("(\n  {}\n)", all.join("\n  ")) } else { format!("({line})") }
}

fn signature(on: &str, field: &Field) -> String {
    format!("{on}.{}{}: {}", field.name, arguments(&field.arguments), field.ty)
}

fn with_reason(about: Option<&String>, reason: Option<&String>) -> Option<String> {
    match (about, reason) {
        (about, None) => about.cloned(),
        (None, Some(reason)) => Some(format!("**Deprecated:** {reason}")),
        (Some(about), Some(reason)) => Some(format!("{about}\n\n**Deprecated:** {reason}")),
    }
}

fn type_card(ty: &Type) -> String {
    const SHOWN: usize = 12;
    let head = format!("{} {}", ty.kind.word(), ty.name);
    let mut lines: Vec<String> = match ty.kind {
        Kind::Scalar => return head,
        Kind::Union => return format!("{head} = {}", ty.members.join(" | ")),
        Kind::Enum => ty.variants.iter().map(|v| v.name.clone()).collect(),
        Kind::Input => ty.inputs.iter().map(|f| format!("{}: {}", f.name, f.ty)).collect(),
        Kind::Object | Kind::Interface => ty.fields.iter().map(|f| format!("{}: {}", f.name, f.ty)).collect(),
    };
    if lines.len() > SHOWN {
        lines.truncate(SHOWN);
        lines.push("…".to_owned());
    }
    let interfaces =
        if ty.interfaces.is_empty() { String::new() } else { format!(" implements {}", ty.interfaces.join(" & ")) };
    format!("{head}{interfaces} {{\n  {}\n}}", lines.join("\n  "))
}

fn directive_card(directive: &Directive) -> String {
    format!("directive @{}{}", directive.name, arguments(&directive.arguments))
}

impl Project {
    /// What the name at `offset` leads to, and where it is.
    pub fn definitions(&self, path: &Path, offset: usize) -> Option<(Span, Vec<Place>)> {
        let file = self.file(path)?;
        let scope = self.scope(path);
        let index = &scope.index;
        let walked = walk(&file.text, index);
        let named = at(&walked.names, offset)?;
        let name = &file.text[named.span.clone()];
        let input = |list: &[Input]| list.iter().find(|i| i.name == name).and_then(|i| i.place.clone());
        let found: Vec<Place> = match &named.role {
            Role::Type | Role::TypeDefinition => index.types.get(name).map(|t| t.places.clone()).unwrap_or_default(),
            Role::Field { on } => index.field(on, name).and_then(|f| f.place.clone()).into_iter().collect(),
            Role::Argument { on, field } => {
                index.field(on, field).and_then(|f| input(&f.arguments)).into_iter().collect()
            }
            Role::InputField { on } => index.types.get(on).and_then(|t| input(&t.inputs)).into_iter().collect(),
            Role::Directive => index.directives.get(name).and_then(|d| d.place.clone()).into_iter().collect(),
            Role::DirectiveArgument { directive } => {
                index.directives.get(directive).and_then(|d| input(&d.arguments)).into_iter().collect()
            }
            Role::Value { on } => {
                let value = index.types.get(on).and_then(|t| t.variants.iter().find(|v| v.name == name));
                value.and_then(|v| v.place.clone()).into_iter().collect()
            }
            Role::Fragment => index.fragments.iter().filter(|f| f.name == name).map(|f| f.place.clone()).collect(),
            Role::Variable => {
                let own = |n: &&Named| {
                    n.role == Role::VariableDefinition
                        && file.text[n.span.clone()] == *name
                        && n.definition == named.definition
                };
                // In a fragment the variable is that of the operations that use it.
                let definition = walked.names.iter().find(own);
                let place = |n: &Named| Place { path: file.path.clone(), span: n.span.clone() };
                definition.map(place).into_iter().collect()
            }
            _ => Vec::new(),
        };
        // Files written by a tool as JSON have no places to go to.
        let found: Vec<Place> = found.into_iter().filter(|p| p.path.extension().is_none_or(|e| e != "json")).collect();
        (!found.is_empty()).then(|| (named.span.clone(), found))
    }

    /// Markdown about the name at `offset`.
    pub fn hover(&self, path: &Path, offset: usize) -> Option<(Span, String)> {
        let file = self.file(path)?;
        let scope = self.scope(path);
        let index = &scope.index;
        let walked = walk(&file.text, index);
        let named = at(&walked.names, offset)?;
        let name = &file.text[named.span.clone()];
        let input = |on: &str, list: &[Input]| {
            let found = list.iter().find(|i| i.name == name)?;
            let about = with_reason(found.description.as_ref(), found.deprecated.as_ref());
            let default = found.default.as_ref().map(|d| format!(" = {d}")).unwrap_or_default();
            Some(fenced(&format!("{on}{name}: {}{default}", found.ty), about.as_deref()))
        };
        let about = match &named.role {
            Role::Type | Role::TypeDefinition => {
                let ty = index.types.get(name)?;
                fenced(&type_card(ty), ty.description.as_deref())
            }
            Role::Field { on } | Role::FieldDefinition { on } => {
                let field = index.field(on, name)?;
                let about = with_reason(field.description.as_ref(), field.deprecated.as_ref());
                fenced(&signature(on, field), about.as_deref())
            }
            Role::Argument { on, field } => input("", &index.field(on, field)?.arguments)?,
            Role::InputField { on } | Role::InputFieldDefinition { on } => {
                input(&format!("{on}."), &index.types.get(on)?.inputs)?
            }
            Role::Directive => {
                let directive = index.directives.get(name)?;
                fenced(&directive_card(directive), directive.description.as_deref())
            }
            Role::DirectiveArgument { directive } => input("", &index.directives.get(directive)?.arguments)?,
            Role::Value { on } | Role::ValueDefinition { on } => {
                let value = index.types.get(on)?.variants.iter().find(|v| v.name == name)?;
                let about = with_reason(value.description.as_ref(), value.deprecated.as_ref());
                fenced(&format!("{on}.{name}"), about.as_deref())
            }
            Role::Fragment => {
                let fragment = index.fragments.iter().find(|f| f.name == name)?;
                fenced(&format!("fragment {name} on {}", fragment.on), None)
            }
            _ => return None,
        };
        Some((named.span.clone(), about))
    }

    /// What can be written at `offset` of `path`, whose text is `text`.
    pub fn complete(&self, path: &Path, text: &str, offset: usize) -> Vec<Item> {
        let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let left = text[..offset].chars().rev().take_while(|c| word(*c)).count();
        let right = text[offset..].find(|c| !word(c)).unwrap_or(text.len() - offset);
        let replace = offset - left..offset + right;
        let before = &text[..replace.start];
        if in_text(before) {
            return Vec::new();
        }
        let scope = self.scope(path);
        let index = &scope.index;
        let walked = walk(before, index);
        let mut out = List { items: Vec::new(), replace };
        for expected in &walked.expected {
            out.expected(expected, index);
        }
        let constant = |e: &Expected| matches!(e, Expected::Value { constant: false, .. });
        if let Some(Expected::Value { named, .. }) = walked.expected.iter().find(|e| constant(e)) {
            // The variables of the operation, the ones of a fitting type first.
            let whole = walk(text, index);
            let own =
                whole.names.iter().filter(|n| n.role == Role::VariableDefinition && n.definition == walked.current());
            let dollar = if before.ends_with('$') { "" } else { "$" };
            let mut found: Vec<(bool, Item)> = Vec::new();
            for variable in own {
                let name = &text[variable.span.clone()];
                let ty = text[variable.span.end..].trim_start_matches([':', ' ']).lines().next().unwrap_or_default();
                let ty = ty.split([',', ')', '=', '@', '$', ' ']).next().unwrap_or_default();
                let fits = ty.trim_matches(['[', ']', '!']) == named;
                found.push((!fits, out.item(&format!("{dollar}{name}"), ItemKind::Variable, Some(ty), None)));
            }
            found.sort_by_key(|f| f.0);
            if !dollar.is_empty() {
                out.items.splice(0..0, found.into_iter().map(|f| f.1));
            } else {
                out.items = found.into_iter().map(|f| f.1).collect();
            }
        }
        let mut seen = std::collections::HashSet::new();
        out.items.retain(|i| seen.insert(i.label.clone()));
        out.items
    }
}

/// Whether text ends inside of a comment or a string.
fn in_text(before: &str) -> bool {
    let line = before.rsplit('\n').next().unwrap_or_default();
    if before.matches("\"\"\"").count() % 2 == 1 {
        return true;
    }
    let mut quoted = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' if quoted => {
                chars.next();
            }
            '"' => quoted = !quoted,
            '#' if !quoted => return true,
            _ => {}
        }
    }
    quoted
}

struct List {
    items: Vec<Item>,
    replace: Span,
}

impl List {
    fn item(&self, label: &str, kind: ItemKind, detail: Option<&str>, about: Option<String>) -> Item {
        Item {
            label: label.to_owned(),
            kind,
            detail: detail.map(str::to_owned),
            documentation: about,
            // `$` starts a tab stop in what is inserted.
            insert: label.replace('$', "\\$"),
            replace: self.replace.clone(),
            deprecated: false,
            required: false,
        }
    }

    fn words(&mut self, words: &[&str]) {
        for word in words {
            self.items.push(self.item(word, ItemKind::Keyword, None, None));
        }
    }

    fn inputs(&mut self, list: &[Input], given: &[String]) {
        for input in list.iter().filter(|i| !given.contains(&i.name)) {
            let about = with_reason(input.description.as_ref(), input.deprecated.as_ref());
            self.items.push(Item {
                insert: format!("{}: ", input.name),
                deprecated: input.deprecated.is_some(),
                required: input.required(),
                ..self.item(&input.name, ItemKind::Property, Some(&input.ty), about)
            });
        }
    }

    fn types(&mut self, index: &Index, fits: impl Fn(&Type) -> bool) {
        for ty in index.types.values().filter(|t| fits(t)) {
            self.items.push(self.item(&ty.name, ItemKind::Type, Some(ty.kind.word()), ty.description.clone()));
        }
    }

    fn expected(&mut self, expected: &Expected, index: &Index) {
        match expected {
            Expected::Definition => self.words(&[
                "query",
                "mutation",
                "subscription",
                "fragment",
                "type",
                "interface",
                "union",
                "enum",
                "input",
                "scalar",
                "schema",
                "extend",
                "directive",
            ]),
            Expected::Extension => {
                self.words(&["type", "interface", "union", "enum", "input", "scalar", "schema"]);
            }
            Expected::Selection { on } => {
                let ty = on.as_deref().and_then(|on| index.types.get(on));
                for field in ty.iter().flat_map(|t| &t.fields) {
                    let about = with_reason(field.description.as_ref(), field.deprecated.as_ref());
                    let composite = index.types.get(&field.named).is_some_and(|t| t.kind.is_composite());
                    let required: Vec<&str> =
                        field.arguments.iter().filter(|a| a.required()).map(|a| a.name.as_str()).collect();
                    let mut insert = field.name.clone();
                    if !required.is_empty() {
                        let all = required.iter().enumerate().map(|(i, name)| format!("{name}: ${}", i + 1));
                        insert += &format!("({})", all.collect::<Vec<_>>().join(", "));
                    }
                    if composite {
                        insert += " {\n  $0\n}";
                    }
                    self.items.push(Item {
                        insert,
                        deprecated: field.deprecated.is_some(),
                        ..self.item(&field.name, ItemKind::Property, Some(&field.ty), about)
                    });
                }
                if ty.is_some() {
                    self.items.push(self.item("__typename", ItemKind::Property, Some("String!"), None));
                }
            }
            Expected::Spread { on } => {
                self.words(&["on"]);
                let fits = |f: &&super::index::Fragment| on.as_deref().is_none_or(|on| index.overlap(on, &f.on));
                for fragment in index.fragments.iter().filter(fits) {
                    let detail = format!("on {}", fragment.on);
                    self.items.push(self.item(&fragment.name, ItemKind::Value, Some(&detail), None));
                }
            }
            Expected::Condition { within } => self.types(index, |t| {
                accepts(t.kind, expected) && within.as_deref().is_none_or(|on| index.overlap(on, &t.name))
            }),
            Expected::Arguments { of, given } => {
                for (name, ty, required) in of.iter().filter(|(name, ..)| !given.contains(name)) {
                    let item = self.item(name, ItemKind::Property, Some(ty), None);
                    self.items.push(Item { insert: format!("{name}: "), required: *required, ..item });
                }
            }
            Expected::Value { ty, named, .. } => {
                if named == "Boolean" {
                    self.words(&["true", "false"]);
                }
                let known = index.types.get(named);
                for value in known.iter().flat_map(|t| &t.variants) {
                    let about = with_reason(value.description.as_ref(), value.deprecated.as_ref());
                    let item = self.item(&value.name, ItemKind::Value, Some(named), about);
                    self.items.push(Item { deprecated: value.deprecated.is_some(), ..item });
                }
                if known.is_some_and(|t| t.kind == Kind::Input) && !ty.starts_with('[') {
                    let item = self.item("{ }", ItemKind::Value, Some(ty), None);
                    self.items.push(Item { insert: "{ $1 }".to_owned(), ..item });
                }
                if !ty.is_empty() && !ty.ends_with('!') {
                    self.words(&["null"]);
                }
            }
            Expected::InputField { on, given } => {
                let known = index.types.get(on).map(|t| t.inputs.clone()).unwrap_or_default();
                self.inputs(&known, given);
            }
            Expected::InputType
            | Expected::OutputType
            | Expected::Interface
            | Expected::ObjectType
            | Expected::ExtendedType(_) => self.types(index, |t| accepts(t.kind, expected)),
            Expected::Directive(location) => {
                for directive in index.directives.values().filter(|d| d.locations.contains(location)) {
                    let insert = match directive.arguments.iter().find(|a| a.required()) {
                        Some(argument) => format!("{}({}: $1)", directive.name, argument.name),
                        None => directive.name.clone(),
                    };
                    let detail = arguments(&directive.arguments);
                    let about = directive.description.clone();
                    self.items
                        .push(Item { insert, ..self.item(&directive.name, ItemKind::Keyword, Some(&detail), about) });
                }
            }
            Expected::DirectiveLocation => self.words(&LOCATIONS.map(DirectiveLocation::name)),
            Expected::Operation => self.words(&["query", "mutation", "subscription"]),
            Expected::Word(word) => self.words(&[word]),
        }
    }
}

const LOCATIONS: [DirectiveLocation; 19] = [
    DirectiveLocation::Query,
    DirectiveLocation::Mutation,
    DirectiveLocation::Subscription,
    DirectiveLocation::Field,
    DirectiveLocation::FragmentDefinition,
    DirectiveLocation::FragmentSpread,
    DirectiveLocation::InlineFragment,
    DirectiveLocation::VariableDefinition,
    DirectiveLocation::Schema,
    DirectiveLocation::Scalar,
    DirectiveLocation::Object,
    DirectiveLocation::FieldDefinition,
    DirectiveLocation::ArgumentDefinition,
    DirectiveLocation::Interface,
    DirectiveLocation::Union,
    DirectiveLocation::Enum,
    DirectiveLocation::EnumValue,
    DirectiveLocation::InputObject,
    DirectiveLocation::InputFieldDefinition,
];
