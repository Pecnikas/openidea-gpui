//! Reads a GraphQL document along the types of a schema, whatever is missing from it: what each name stands for, and
//! what can come where the text ends.

use super::index::{Field, Index, Input, Kind};
use crate::Span;
use apollo_compiler::ast::{DirectiveLocation, OperationType};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Token {
    Name,
    /// A punctuator; `.` for `...`.
    Mark(char),
    Number,
    Text,
    End,
}

/// What a name stands for, as far as the schema says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Role {
    Type,
    /// A type, field, argument, value or directive where it is defined.
    TypeDefinition,
    Field {
        on: String,
    },
    FieldDefinition {
        on: String,
    },
    Argument {
        on: String,
        field: String,
    },
    ArgumentDefinition {
        on: String,
        field: String,
    },
    InputField {
        on: String,
    },
    InputFieldDefinition {
        on: String,
    },
    Directive,
    DirectiveArgument {
        directive: String,
    },
    DirectiveDefinition,
    Value {
        on: String,
    },
    ValueDefinition {
        on: String,
    },
    Fragment,
    FragmentDefinition,
    Variable,
    VariableDefinition,
    Operation,
}

#[derive(Clone, Debug)]
pub struct Named {
    pub span: Span,
    pub role: Role,
    /// Which definition of the document it is in: variables belong to one.
    pub definition: usize,
}

/// What can be written where the text ends.
#[derive(Clone, Debug, PartialEq)]
pub enum Expected {
    Definition,
    /// After `extend`.
    Extension,
    /// A field, or `...`.
    Selection {
        on: Option<String>,
    },
    /// After `...`: a fragment's name or `on`.
    Spread {
        on: Option<String>,
    },
    /// After `on`: a type a fragment on this one can have.
    Condition {
        within: Option<String>,
    },
    Arguments {
        of: Vec<(String, String, bool)>,
        given: Vec<String>,
    },
    Value {
        ty: String,
        named: String,
        constant: bool,
    },
    InputField {
        on: String,
        given: Vec<String>,
    },
    InputType,
    OutputType,
    Interface,
    ObjectType,
    ExtendedType(Kind),
    Directive(DirectiveLocation),
    DirectiveLocation,
    Operation,
    Word(&'static str),
}

pub struct Walk<'a> {
    text: &'a str,
    index: &'a Index,
    tokens: Vec<(Token, Span)>,
    at: usize,
    depth: usize,
    definition: usize,
    pub names: Vec<Named>,
    pub expected: Vec<Expected>,
}

const MAX_DEPTH: usize = 200;

fn lex(text: &str) -> Vec<(Token, Span)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let from = at;
        let token = match bytes[at] {
            b'#' => {
                at = text[at..].find('\n').map_or(text.len(), |i| at + i);
                continue;
            }
            b'"' if text[at..].starts_with("\"\"\"") => {
                let mut end = at + 3;
                loop {
                    match text[end..].find("\"\"\"") {
                        Some(i) if text[..end + i].ends_with('\\') => end += i + 3,
                        Some(i) => break end += i + 3,
                        None => break end = text.len(),
                    }
                }
                at = end;
                Token::Text
            }
            b'"' => {
                at += 1;
                while at < bytes.len() && !matches!(bytes[at], b'"' | b'\n') {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                at = (at + 1).min(bytes.len());
                Token::Text
            }
            b if b.is_ascii_alphabetic() || b == b'_' => {
                while at < bytes.len() && (bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_') {
                    at += 1;
                }
                Token::Name
            }
            b if b.is_ascii_digit() || b == b'-' => {
                at += 1;
                while at < bytes.len() && (bytes[at].is_ascii_alphanumeric() || matches!(bytes[at], b'.' | b'+' | b'-'))
                {
                    at += 1;
                }
                Token::Number
            }
            b'.' if text[at..].starts_with("...") => {
                at += 3;
                Token::Mark('.')
            }
            b if b"!$&()[]{}:=@|".contains(&b) => {
                at += 1;
                Token::Mark(b as char)
            }
            _ => {
                at += 1;
                continue;
            }
        };
        // A string cut by an escape may end inside of a character.
        while !text.is_char_boundary(at) {
            at += 1;
        }
        out.push((token, from..at));
    }
    out.push((Token::End, text.len()..text.len()));
    out
}

fn operation(word: &str) -> Option<OperationType> {
    match word {
        "query" => Some(OperationType::Query),
        "mutation" => Some(OperationType::Mutation),
        "subscription" => Some(OperationType::Subscription),
        _ => None,
    }
}

/// A type as written, and the name in it.
#[derive(Clone, Default)]
struct Written {
    ty: String,
    named: String,
}

/// Whose arguments are being read.
enum Owner<'i> {
    Field(&'i str, &'i Field),
    Directive(&'i str),
    Unknown,
}

pub fn walk<'a>(text: &'a str, index: &'a Index) -> Walk<'a> {
    let mut walk = Walk {
        text,
        index,
        tokens: lex(text),
        at: 0,
        depth: 0,
        definition: 0,
        names: Vec::new(),
        expected: Vec::new(),
    };
    while walk.token() != Token::End {
        let before = walk.at;
        walk.definition();
        walk.definition += 1;
        // Something no definition starts with.
        walk.at += usize::from(walk.at == before);
    }
    if walk.expected.is_empty() {
        walk.expected.push(Expected::Definition);
    }
    walk
}

impl<'a> Walk<'a> {
    /// The definition the text ends in.
    pub fn current(&self) -> usize {
        self.definition.saturating_sub(1)
    }

    fn token(&self) -> Token {
        self.tokens[self.at.min(self.tokens.len() - 1)].0
    }

    fn after(&self, by: usize) -> Token {
        self.tokens[(self.at + by).min(self.tokens.len() - 1)].0
    }

    fn word(&self) -> &'a str {
        let (token, span) = &self.tokens[self.at.min(self.tokens.len() - 1)];
        if *token == Token::Name { &self.text[span.clone()] } else { "" }
    }

    fn mark(&mut self, mark: char) -> bool {
        let found = self.token() == Token::Mark(mark);
        self.at += usize::from(found);
        found
    }

    /// Notes what can come next when the text ends here. What encloses this place doesn't count any more.
    fn expect(&mut self, what: impl FnOnce() -> Expected) {
        if self.token() == Token::End && self.expected.is_empty() {
            self.expected.push(what());
        }
    }

    fn name(&mut self, role: Role) -> Option<&'a str> {
        if self.token() != Token::Name {
            return None;
        }
        let word = self.word();
        let span = self.tokens[self.at].1.clone();
        self.names.push(Named { span, role, definition: self.definition });
        self.at += 1;
        Some(word)
    }

    /// Whether the next token starts another definition rather than going on with this one.
    fn starts(&self) -> bool {
        matches!(
            self.word(),
            "query"
                | "mutation"
                | "subscription"
                | "fragment"
                | "type"
                | "interface"
                | "union"
                | "enum"
                | "input"
                | "scalar"
                | "schema"
                | "extend"
                | "directive"
        )
    }

    fn definition(&mut self) {
        if self.token() == Token::Text {
            self.at += 1;
        }
        if self.token() == Token::Mark('{') {
            let on = self.root(OperationType::Query);
            return self.selections(on.as_deref());
        }
        let word = self.word();
        if let Some(kind) = operation(word) {
            self.at += 1;
            return self.operation(kind);
        }
        self.at += usize::from(!word.is_empty());
        match word {
            "fragment" => self.fragment(),
            "schema" => self.schema(),
            "directive" => self.directive_definition(),
            "extend" => {
                self.expect(|| Expected::Extension);
                let word = self.word();
                if word == "schema" {
                    self.at += 1;
                    self.schema();
                } else if self.type_kind(word).is_some() {
                    self.at += 1;
                    self.type_definition(word, true);
                }
            }
            _ if self.type_kind(word).is_some() => self.type_definition(word, false),
            _ => {}
        }
    }

    fn type_kind(&self, word: &str) -> Option<Kind> {
        [Kind::Scalar, Kind::Object, Kind::Interface, Kind::Union, Kind::Enum, Kind::Input]
            .into_iter()
            .find(|k| k.word() == word)
    }

    fn root(&self, kind: OperationType) -> Option<String> {
        self.index.root(kind).map(|t| t.name.clone())
    }

    fn operation(&mut self, kind: OperationType) {
        self.name(Role::Operation);
        if self.mark('(') {
            while self.mark('$') {
                self.name(Role::VariableDefinition);
                self.mark(':');
                self.expect(|| Expected::InputType);
                let ty = self.type_reference(|| Expected::InputType);
                if self.mark('=') {
                    self.value(&ty, true);
                }
                self.directives(DirectiveLocation::VariableDefinition);
            }
            self.mark(')');
        }
        let location = match kind {
            OperationType::Query => DirectiveLocation::Query,
            OperationType::Mutation => DirectiveLocation::Mutation,
            OperationType::Subscription => DirectiveLocation::Subscription,
        };
        self.directives(location);
        let on = self.root(kind);
        self.selections(on.as_deref());
    }

    fn fragment(&mut self) {
        if self.word() != "on" {
            self.name(Role::FragmentDefinition);
        }
        self.expect(|| Expected::Word("on"));
        let mut on = None;
        if self.word() == "on" {
            self.at += 1;
            self.expect(|| Expected::Condition { within: None });
            on = self.name(Role::Type);
        }
        self.directives(DirectiveLocation::FragmentDefinition);
        self.selections(on);
    }

    fn selections(&mut self, on: Option<&str>) {
        if self.depth >= MAX_DEPTH || !self.mark('{') {
            return;
        }
        self.depth += 1;
        let owned = || on.map(str::to_owned);
        loop {
            self.expect(|| Expected::Selection { on: owned() });
            if self.mark('.') {
                self.expect(|| Expected::Spread { on: owned() });
                if self.word() == "on" {
                    self.at += 1;
                    self.expect(|| Expected::Condition { within: owned() });
                    let condition = self.name(Role::Type);
                    self.directives(DirectiveLocation::InlineFragment);
                    self.selections(condition);
                } else if self.name(Role::Fragment).is_some() {
                    self.directives(DirectiveLocation::FragmentSpread);
                } else {
                    self.directives(DirectiveLocation::InlineFragment);
                    self.selections(on);
                }
            } else if self.token() == Token::Name {
                self.field(on);
            } else {
                break;
            }
        }
        self.mark('}');
        self.depth -= 1;
    }

    fn field(&mut self, on: Option<&str>) {
        // `alias: name`
        if self.after(1) == Token::Mark(':') {
            self.at += 2;
            self.expect(|| Expected::Selection { on: on.map(str::to_owned) });
        }
        let index = self.index;
        let role = on.map_or(Role::Operation, |on| Role::Field { on: on.to_owned() });
        let Some(name) = self.name(role) else { return };
        let ty = on.and_then(|on| index.types.get(on));
        let known = ty.and_then(|t| Some((t.name.as_str(), t.fields.iter().find(|f| f.name == name)?)));
        let owner = known.map_or(Owner::Unknown, |(on, field)| Owner::Field(on, field));
        self.arguments(&owner, false);
        self.directives(DirectiveLocation::Field);
        let next = known.map(|(_, f)| f.named.as_str()).or(match name {
            "__schema" => Some("__Schema"),
            "__type" => Some("__Type"),
            _ => None,
        });
        self.selections(next);
    }

    fn arguments(&mut self, owner: &Owner<'_>, constant: bool) {
        if !self.mark('(') {
            return;
        }
        let index = self.index;
        let known: &[Input] = match owner {
            Owner::Field(_, field) => &field.arguments,
            Owner::Directive(name) => index.directives.get(*name).map_or(&[], |d| &d.arguments),
            Owner::Unknown => &[],
        };
        let mut given = Vec::new();
        loop {
            self.expect(|| Expected::Arguments {
                of: known.iter().map(|a| (a.name.clone(), a.ty.clone(), a.required())).collect(),
                given: given.clone(),
            });
            let role = match owner {
                Owner::Field(on, field) => Role::Argument { on: (*on).to_owned(), field: field.name.clone() },
                Owner::Directive(name) => Role::DirectiveArgument { directive: (*name).to_owned() },
                Owner::Unknown => Role::Operation,
            };
            let Some(name) = self.name(role) else { break };
            given.push(name.to_owned());
            if self.mark(':') {
                let argument = known.iter().find(|a| a.name == name);
                let ty = argument.map(|a| Written { ty: a.ty.clone(), named: a.named.clone() }).unwrap_or_default();
                self.value(&ty, constant);
            }
        }
        self.mark(')');
    }

    fn value(&mut self, ty: &Written, constant: bool) {
        let expected = Expected::Value { ty: ty.ty.clone(), named: ty.named.clone(), constant };
        self.expect(|| expected.clone());
        if self.depth >= MAX_DEPTH {
            return;
        }
        self.depth += 1;
        match self.token() {
            Token::Mark('$') => {
                self.at += 1;
                self.expect(|| expected);
                self.name(Role::Variable);
            }
            Token::Mark('[') => {
                self.at += 1;
                // `[ID!]!` holds `ID!`.
                let inner = ty.ty.strip_suffix('!').unwrap_or(&ty.ty);
                let inner = inner.strip_prefix('[').and_then(|t| t.strip_suffix(']')).unwrap_or(inner);
                let inner = Written { ty: inner.to_owned(), named: ty.named.clone() };
                while !matches!(self.token(), Token::End | Token::Mark(']' | ')' | '}' | ':')) {
                    let before = self.at;
                    self.value(&inner, constant);
                    self.at += usize::from(self.at == before);
                }
                self.expect(|| Expected::Value { ty: inner.ty.clone(), named: inner.named.clone(), constant });
                self.mark(']');
            }
            Token::Mark('{') => {
                self.at += 1;
                self.object(&ty.named, constant);
            }
            Token::Name if matches!(self.word(), "true" | "false" | "null") => self.at += 1,
            Token::Name => {
                self.name(Role::Value { on: ty.named.clone() });
            }
            Token::Number | Token::Text => self.at += 1,
            _ => {}
        }
        self.depth -= 1;
    }

    fn object(&mut self, on: &str, constant: bool) {
        let index = self.index;
        let mut given = Vec::new();
        loop {
            self.expect(|| Expected::InputField { on: on.to_owned(), given: given.clone() });
            let Some(name) = self.name(Role::InputField { on: on.to_owned() }) else { break };
            given.push(name.to_owned());
            if self.mark(':') {
                let known = index.types.get(on).and_then(|t| t.inputs.iter().find(|i| i.name == name));
                let ty = known.map(|a| Written { ty: a.ty.clone(), named: a.named.clone() }).unwrap_or_default();
                self.value(&ty, constant);
            }
        }
        self.mark('}');
    }

    fn directives(&mut self, location: DirectiveLocation) {
        while self.mark('@') {
            self.expect(|| Expected::Directive(location));
            let index = self.index;
            let Some(name) = self.name(Role::Directive) else { break };
            let owner = index.directives.get(name).map_or(Owner::Unknown, |d| Owner::Directive(&d.name));
            self.arguments(
                &owner,
                !matches!(
                    location,
                    DirectiveLocation::Field
                        | DirectiveLocation::FragmentSpread
                        | DirectiveLocation::InlineFragment
                        | DirectiveLocation::Query
                        | DirectiveLocation::Mutation
                        | DirectiveLocation::Subscription
                        | DirectiveLocation::FragmentDefinition
                ),
            );
        }
    }

    fn type_reference(&mut self, expected: impl Fn() -> Expected) -> Written {
        let from = self.tokens[self.at.min(self.tokens.len() - 1)].1.start;
        while self.mark('[') {
            self.expect(&expected);
        }
        let Some(named) = self.name(Role::Type) else { return Written::default() };
        while matches!(self.token(), Token::Mark(']' | '!')) {
            self.at += 1;
        }
        let to = self.tokens[self.at - 1].1.end;
        Written { ty: self.text[from..to].to_owned(), named: named.to_owned() }
    }

    fn schema(&mut self) {
        self.directives(DirectiveLocation::Schema);
        if !self.mark('{') {
            return;
        }
        loop {
            self.expect(|| Expected::Operation);
            if self.token() != Token::Name {
                break;
            }
            self.at += 1;
            if self.mark(':') {
                self.expect(|| Expected::ObjectType);
                self.name(Role::Type);
            }
        }
        self.mark('}');
    }

    fn directive_definition(&mut self) {
        if !self.mark('@') {
            return;
        }
        let name = self.name(Role::DirectiveDefinition).unwrap_or_default();
        self.input_values('(', ')', &|_| Role::ArgumentDefinition { on: String::new(), field: format!("@{name}") });
        if self.token() == Token::End && self.expected.is_empty() {
            self.expected.extend(["repeatable", "on"].map(Expected::Word));
        }
        if self.word() == "repeatable" {
            self.at += 1;
            self.expect(|| Expected::Word("on"));
        }
        if self.word() != "on" {
            return;
        }
        self.at += 1;
        self.mark('|');
        loop {
            self.expect(|| Expected::DirectiveLocation);
            if self.token() != Token::Name || self.starts() {
                break;
            }
            self.at += 1;
            if !self.mark('|') {
                break;
            }
        }
    }

    /// Arguments of a field or a directive, or the fields of an input type.
    fn input_values(&mut self, open: char, close: char, role: &dyn Fn(&str) -> Role) {
        if !self.mark(open) {
            return;
        }
        let location =
            if open == '(' { DirectiveLocation::ArgumentDefinition } else { DirectiveLocation::InputFieldDefinition };
        loop {
            if self.token() == Token::Text {
                self.at += 1;
            }
            let word = self.word();
            if self.name(role(word)).is_none() {
                break;
            }
            if self.mark(':') {
                self.expect(|| Expected::InputType);
                let ty = self.type_reference(|| Expected::InputType);
                if self.mark('=') {
                    self.value(&ty, true);
                }
            }
            self.directives(location);
        }
        self.mark(close);
    }

    fn type_definition(&mut self, word: &str, extends: bool) {
        let Some(kind) = self.type_kind(word) else { return };
        if extends {
            self.expect(|| Expected::ExtendedType(kind));
        }
        let role = if extends { Role::Type } else { Role::TypeDefinition };
        let Some(name) = self.name(role) else { return };
        let on = || name.to_owned();
        if matches!(kind, Kind::Object | Kind::Interface) {
            self.expect(|| Expected::Word("implements"));
            if self.word() == "implements" {
                self.at += 1;
                self.mark('&');
                loop {
                    self.expect(|| Expected::Interface);
                    if self.token() != Token::Name || self.starts() || self.name(Role::Type).is_none() {
                        break;
                    }
                    self.mark('&');
                }
            }
        }
        let location = match kind {
            Kind::Scalar => DirectiveLocation::Scalar,
            Kind::Object => DirectiveLocation::Object,
            Kind::Interface => DirectiveLocation::Interface,
            Kind::Union => DirectiveLocation::Union,
            Kind::Enum => DirectiveLocation::Enum,
            Kind::Input => DirectiveLocation::InputObject,
        };
        self.directives(location);
        match kind {
            Kind::Scalar => {}
            Kind::Union => {
                if !self.mark('=') {
                    return;
                }
                self.mark('|');
                loop {
                    self.expect(|| Expected::ObjectType);
                    if self.name(Role::Type).is_none() || !self.mark('|') {
                        break;
                    }
                }
            }
            Kind::Enum => {
                if !self.mark('{') {
                    return;
                }
                loop {
                    if self.token() == Token::Text {
                        self.at += 1;
                    }
                    if self.name(Role::ValueDefinition { on: on() }).is_none() {
                        break;
                    }
                    self.directives(DirectiveLocation::EnumValue);
                }
                self.mark('}');
            }
            Kind::Input => self.input_values('{', '}', &|_| Role::InputFieldDefinition { on: on() }),
            Kind::Object | Kind::Interface => {
                if !self.mark('{') {
                    return;
                }
                loop {
                    if self.token() == Token::Text {
                        self.at += 1;
                    }
                    let Some(field) = self.name(Role::FieldDefinition { on: on() }) else { break };
                    self.input_values('(', ')', &|_| Role::ArgumentDefinition { on: on(), field: field.to_owned() });
                    if self.mark(':') {
                        self.expect(|| Expected::OutputType);
                        self.type_reference(|| Expected::OutputType);
                    }
                    self.directives(DirectiveLocation::FieldDefinition);
                }
                self.mark('}');
            }
        }
    }
}
