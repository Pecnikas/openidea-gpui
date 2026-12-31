//! What the GraphQL files of a schema define: types with their fields wherever they are written, directives, and the
//! fragments and operations of the documents.

use apollo_compiler::Name;
use apollo_compiler::ast::{
    self, Definition, DirectiveList, DirectiveLocation, EnumValueDefinition, FieldDefinition, InputValueDefinition,
    OperationType, Value,
};
use apollo_compiler::parser::SourceSpan;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use crate::Span;

/// Where something is defined.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub path: Arc<PathBuf>,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Scalar,
    Object,
    Interface,
    Union,
    Enum,
    Input,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Self::Scalar => "scalar",
            Self::Object => "type",
            Self::Interface => "interface",
            Self::Union => "union",
            Self::Enum => "enum",
            Self::Input => "input",
        }
    }

    /// Whether a variable or an argument can have the type.
    pub fn is_input(self) -> bool {
        matches!(self, Self::Scalar | Self::Enum | Self::Input)
    }

    pub fn is_output(self) -> bool {
        self != Self::Input
    }

    pub fn is_composite(self) -> bool {
        matches!(self, Self::Object | Self::Interface | Self::Union)
    }
}

/// An argument, or a field of an input type.
#[derive(Clone, Debug)]
pub struct Input {
    pub name: String,
    /// As written: `[ID!]!`.
    pub ty: String,
    /// The type inside of the lists.
    pub named: String,
    pub default: Option<String>,
    pub description: Option<String>,
    pub deprecated: Option<String>,
    pub place: Option<Place>,
}

impl Input {
    pub fn required(&self) -> bool {
        self.ty.ends_with('!') && self.default.is_none()
    }
}

#[derive(Clone, Debug)]
pub struct Field {
    pub name: String,
    pub arguments: Vec<Input>,
    pub ty: String,
    pub named: String,
    pub description: Option<String>,
    pub deprecated: Option<String>,
    pub place: Option<Place>,
}

#[derive(Clone, Debug)]
pub struct Variant {
    pub name: String,
    pub description: Option<String>,
    pub deprecated: Option<String>,
    pub place: Option<Place>,
}

#[derive(Clone, Debug)]
pub struct Type {
    pub name: String,
    pub kind: Kind,
    pub description: Option<String>,
    pub fields: Vec<Field>,
    pub inputs: Vec<Input>,
    pub variants: Vec<Variant>,
    pub members: Vec<String>,
    pub interfaces: Vec<String>,
    /// Its definition, then its extensions.
    pub places: Vec<Place>,
}

#[derive(Clone, Debug)]
pub struct Directive {
    pub name: String,
    pub arguments: Vec<Input>,
    pub locations: Vec<DirectiveLocation>,
    pub description: Option<String>,
    pub place: Option<Place>,
}

#[derive(Clone, Debug)]
pub struct Fragment {
    pub name: String,
    pub on: String,
    pub place: Place,
}

#[derive(Clone, Debug, Default)]
pub struct Index {
    pub types: BTreeMap<String, Type>,
    pub directives: BTreeMap<String, Directive>,
    pub fragments: Vec<Fragment>,
    /// The types operations start from, by kind of operation, when a `schema` names them.
    pub roots: Vec<(OperationType, String)>,
}

fn span(at: SourceSpan) -> Span {
    at.offset()..at.end_offset()
}

fn place(path: &Arc<PathBuf>, name: &Name) -> Option<Place> {
    name.location().map(|at| Place { path: path.clone(), span: span(at) })
}

fn text(description: &Option<apollo_compiler::Node<str>>) -> Option<String> {
    description.as_ref().map(|d| d.as_str().trim().to_owned()).filter(|d| !d.is_empty())
}

/// Why something is deprecated; `None` when it isn't.
fn deprecated(directives: &DirectiveList) -> Option<String> {
    let found = directives.0.iter().find(|d| d.name == "deprecated")?;
    let reason = found.arguments.iter().find(|a| a.name == "reason").map(|a| &*a.value);
    Some(match reason {
        Some(Value::String(reason)) => reason.clone(),
        _ => "No longer supported".to_owned(),
    })
}

fn input(path: &Arc<PathBuf>, input: &InputValueDefinition) -> Input {
    Input {
        name: input.name.to_string(),
        ty: input.ty.to_string(),
        named: input.ty.inner_named_type().to_string(),
        default: input.default_value.as_ref().map(|v| v.serialize().no_indent().to_string()),
        description: text(&input.description),
        deprecated: deprecated(&input.directives),
        place: place(path, &input.name),
    }
}

fn field(path: &Arc<PathBuf>, field: &FieldDefinition) -> Field {
    Field {
        name: field.name.to_string(),
        arguments: field.arguments.iter().map(|a| input(path, a)).collect(),
        ty: field.ty.to_string(),
        named: field.ty.inner_named_type().to_string(),
        description: text(&field.description),
        deprecated: deprecated(&field.directives),
        place: place(path, &field.name),
    }
}

fn variant(path: &Arc<PathBuf>, value: &EnumValueDefinition) -> Variant {
    Variant {
        name: value.value.to_string(),
        description: text(&value.description),
        deprecated: deprecated(&value.directives),
        place: place(path, &value.value),
    }
}

/// The parts of a type or of an extension of it.
#[derive(Default)]
struct Parts<'d> {
    description: Option<String>,
    fields: &'d [apollo_compiler::Node<FieldDefinition>],
    inputs: &'d [apollo_compiler::Node<InputValueDefinition>],
    variants: &'d [apollo_compiler::Node<EnumValueDefinition>],
    members: &'d [Name],
    interfaces: &'d [Name],
}

impl Index {
    /// Adds the schema a file defines. Definitions come before extensions, whichever file they are in.
    pub fn add_schema(&mut self, path: &Arc<PathBuf>, document: &ast::Document) {
        for definition in &document.definitions {
            let (kind, name, parts, first) = match definition {
                Definition::ScalarTypeDefinition(d) => {
                    (Kind::Scalar, &d.name, Parts { description: text(&d.description), ..Parts::default() }, true)
                }
                Definition::ObjectTypeDefinition(d) => {
                    let (fields, interfaces) = (d.fields.as_slice(), d.implements_interfaces.as_slice());
                    let parts = Parts { description: text(&d.description), fields, interfaces, ..Parts::default() };
                    (Kind::Object, &d.name, parts, true)
                }
                Definition::InterfaceTypeDefinition(d) => {
                    let (fields, interfaces) = (d.fields.as_slice(), d.implements_interfaces.as_slice());
                    let parts = Parts { description: text(&d.description), fields, interfaces, ..Parts::default() };
                    (Kind::Interface, &d.name, parts, true)
                }
                Definition::UnionTypeDefinition(d) => {
                    let parts = Parts { description: text(&d.description), members: &d.members, ..Parts::default() };
                    (Kind::Union, &d.name, parts, true)
                }
                Definition::EnumTypeDefinition(d) => {
                    let parts = Parts { description: text(&d.description), variants: &d.values, ..Parts::default() };
                    (Kind::Enum, &d.name, parts, true)
                }
                Definition::InputObjectTypeDefinition(d) => {
                    let parts = Parts { description: text(&d.description), inputs: &d.fields, ..Parts::default() };
                    (Kind::Input, &d.name, parts, true)
                }
                Definition::ScalarTypeExtension(d) => (Kind::Scalar, &d.name, Parts::default(), false),
                Definition::ObjectTypeExtension(d) => {
                    let (fields, interfaces) = (d.fields.as_slice(), d.implements_interfaces.as_slice());
                    (Kind::Object, &d.name, Parts { fields, interfaces, ..Parts::default() }, false)
                }
                Definition::InterfaceTypeExtension(d) => {
                    let (fields, interfaces) = (d.fields.as_slice(), d.implements_interfaces.as_slice());
                    (Kind::Interface, &d.name, Parts { fields, interfaces, ..Parts::default() }, false)
                }
                Definition::UnionTypeExtension(d) => {
                    (Kind::Union, &d.name, Parts { members: &d.members, ..Parts::default() }, false)
                }
                Definition::EnumTypeExtension(d) => {
                    (Kind::Enum, &d.name, Parts { variants: &d.values, ..Parts::default() }, false)
                }
                Definition::InputObjectTypeExtension(d) => {
                    (Kind::Input, &d.name, Parts { inputs: &d.fields, ..Parts::default() }, false)
                }
                Definition::DirectiveDefinition(d) => {
                    let directive = Directive {
                        name: d.name.to_string(),
                        arguments: d.arguments.iter().map(|a| input(path, a)).collect(),
                        locations: d.locations.clone(),
                        description: text(&d.description),
                        place: place(path, &d.name),
                    };
                    self.directives.insert(directive.name.clone(), directive);
                    continue;
                }
                Definition::SchemaDefinition(d) => {
                    self.roots.extend(d.root_operations.iter().map(|o| (o.0, o.1.to_string())));
                    continue;
                }
                Definition::SchemaExtension(d) => {
                    self.roots.extend(d.root_operations.iter().map(|o| (o.0, o.1.to_string())));
                    continue;
                }
                Definition::OperationDefinition(_) | Definition::FragmentDefinition(_) => continue,
            };
            self.add(path, kind, name, parts, first);
        }
    }

    fn add(&mut self, path: &Arc<PathBuf>, kind: Kind, name: &Name, parts: Parts<'_>, first: bool) {
        let ty = self.types.entry(name.to_string()).or_insert_with(|| Type {
            name: name.to_string(),
            kind,
            description: None,
            fields: Vec::new(),
            inputs: Vec::new(),
            variants: Vec::new(),
            members: Vec::new(),
            interfaces: Vec::new(),
            places: Vec::new(),
        });
        if let Some(place) = place(path, name) {
            let at = if first { 0 } else { ty.places.len() };
            ty.places.insert(at, place);
        }
        if first {
            ty.kind = kind;
            ty.description = parts.description;
        }
        ty.fields.extend(parts.fields.iter().map(|f| field(path, f)));
        ty.inputs.extend(parts.inputs.iter().map(|f| input(path, f)));
        ty.variants.extend(parts.variants.iter().map(|v| variant(path, v)));
        ty.members.extend(parts.members.iter().map(ToString::to_string));
        ty.interfaces.extend(parts.interfaces.iter().map(ToString::to_string));
    }

    pub fn add_fragments(&mut self, path: &Arc<PathBuf>, document: &ast::Document) {
        for definition in &document.definitions {
            if let Definition::FragmentDefinition(d) = definition
                && let Some(place) = place(path, &d.name)
            {
                self.fragments.push(Fragment { name: d.name.to_string(), on: d.type_condition.to_string(), place });
            }
        }
    }

    pub fn root(&self, operation: OperationType) -> Option<&Type> {
        let named = self.roots.iter().find(|(o, _)| *o == operation).map(|(_, name)| name.as_str());
        match named {
            Some(name) => self.types.get(name),
            None if self.roots.is_empty() => self.types.get(operation.default_type_name().as_str()),
            None => None,
        }
    }

    pub fn field(&self, on: &str, name: &str) -> Option<&Field> {
        self.types.get(on)?.fields.iter().find(|f| f.name == name)
    }

    /// The object types a value of the type `name` can have.
    pub fn possible(&self, name: &str) -> Vec<&str> {
        match self.types.get(name) {
            Some(ty) if ty.kind == Kind::Union => ty.members.iter().map(String::as_str).collect(),
            Some(ty) if ty.kind == Kind::Interface => {
                let implements = |t: &&Type| t.kind == Kind::Object && t.interfaces.iter().any(|i| i == name);
                self.types.values().filter(implements).map(|t| t.name.as_str()).collect()
            }
            Some(ty) => vec![ty.name.as_str()],
            None => Vec::new(),
        }
    }

    /// Whether some value can have both types.
    pub fn overlap(&self, a: &str, b: &str) -> bool {
        let of_a = self.possible(a);
        a == b || self.possible(b).iter().any(|t| of_a.contains(t))
    }
}
