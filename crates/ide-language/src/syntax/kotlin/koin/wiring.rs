//! What tells whether all definitions of a Koin application are in sight: the modules it loads, and everything that may
//! add a definition this reader does not see. A request is only called unanswered where nothing of that is there.

use super::{
    BLOCKS, Call, Context, DEFINITIONS, DEFINITIONS_OF, KoinClass, KoinQualifier, Reader, child_of_kind, class_literal,
    dotted, operands,
};
use ide_core::Pos;
use tree_sitter::Node;

/// What a definition belongs to, and what answers a request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum KoinScope {
    Root,
    /// `scope<Session> { }`, `scope(named("session")) { }`
    Of(KoinQualifier),
    #[default]
    Unknown,
}

/// `::Impl` of `singleOf(::Impl)`, `<Impl>` of a `single<Impl>()` without a block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KoinWired {
    pub callee: String,
    pub start: Pos,
    pub end: Pos,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KoinWiring {
    /// The properties and functions that are a module.
    pub modules: Vec<String>,
    /// Those that are a list of modules, with the names in it.
    pub lists: Vec<(String, Vec<String>)>,
    /// The functions that extend a module.
    pub extensions: Vec<String>,
    /// The names of the modules that are loaded or included.
    pub loaded: Vec<String>,
    /// The functions called in a module that are not Koin's.
    pub called: Vec<String>,
    /// The qualifiers and scopes of definitions whose type is not written.
    pub unknown: Vec<(Option<KoinQualifier>, KoinScope)>,
    /// Requests give parameters, which the requests in definitions are answered by as well.
    pub parameters: bool,
    /// Scopes are linked: one sees the definitions of another.
    pub linked: bool,
    /// Something may bring definitions that are not in sight.
    pub open: bool,
}

/// What `startKoin { }` can have in it.
const START: &[&str] = &[
    "allowOverride",
    "androidContext",
    "androidFileProperties",
    "androidLogger",
    "createEagerInstances",
    "environmentProperties",
    "fileProperties",
    "fragmentFactory",
    "lazyModules",
    "logger",
    "modules",
    "printLogger",
    "properties",
    "slf4jLogger",
    "workManagerFactory",
];
/// What follows a definition.
const OPTIONS: &[&str] = &["bind", "binds", "named", "onClose", "onOptions", "withOptions", "createdAtStart"];
const LISTS: &[&str] = &["listOf", "arrayOf", "setOf", "mutableListOf"];

impl<'t> Reader<'t> {
    /// Whether the block of a call configures an application.
    pub(super) fn starts(&self, call: &Call<'t>, known: Option<&str>) -> bool {
        const STARTS: &[&str] =
            &["startKoin", "koinApplication", "koinConfiguration", "KoinApplication", "KoinMultiplatformApplication"];
        known.is_some_and(|name| STARTS.contains(&name))
            || call.name == "install" && call.arguments.first().is_some_and(|(_, n)| self.of(*n) == "Koin")
    }

    /// Keeps what a call says about the modules of the application.
    pub(super) fn wires(&mut self, call: &Call<'t>, context: &Context, known: Option<&str>, defines: bool) {
        let name = known.unwrap_or(call.name);
        match name {
            "parametersOf" | "parameterArrayOf" | "parameterSetOf" => self.unit.wiring.parameters = true,
            "linkTo" => self.unit.wiring.linked = true,
            "declare" => self.unit.wiring.open = true,
            "modules" | "lazyModules" | "loadModules" | "loadKoinModules" => self.loads(call),
            "includes" if context.module => self.loads(call),
            _ => {}
        }
        if self.starts(call, known) {
            // `startKoin<App>()` and `startKoin(configuration)` have their modules elsewhere.
            let given = call.arguments.iter().filter(|(_, n)| n.kind() != "lambda_literal" && self.of(*n) != "Koin");
            self.unit.wiring.open |= call.types.is_some() || given.count() > 0;
            let blocks = call.lambda.into_iter().chain(call.arguments.iter().map(|(_, n)| *n));
            self.unit.wiring.open |= blocks.into_iter().any(|n| n.has_error());
        }
        if !(context.module || context.start) || defines || !is_statement(call.node) {
            return;
        }
        // `register(this)`
        let passed = call.arguments.iter().any(|(_, n)| n.kind() == "this_expression");
        if passed && !(context.start && START.contains(&name)) {
            self.unit.wiring.open = true;
        }
        if call.receiver.is_some() {
            let hides = call.lambda.is_some() && !BLOCKS.contains(&name) && !OPTIONS.contains(&name);
            self.unit.wiring.open |= hides && context.module;
        } else if context.start {
            self.unit.wiring.open |= !START.contains(&name);
        } else if DEFINITIONS.contains(&name) || DEFINITIONS_OF.contains(&name) {
            // `single(named("a"), definition = make)`
            let qualifier = self.given_qualifier(call);
            self.unit.wiring.unknown.push((qualifier, context.within.clone()));
        } else if !BLOCKS.contains(&name) && !OPTIONS.contains(&name) && name != "includes" {
            self.unit.wiring.called.push(name.to_owned());
        }
    }

    fn loads(&mut self, call: &Call<'t>) {
        let mut names = Vec::new();
        for (_, argument) in &call.arguments {
            self.unit.wiring.open |= !self.modules_in(*argument, &mut names);
        }
        self.unit.wiring.open |= call.lambda.is_some();
        self.unit.wiring.loaded.extend(names);
    }

    /// The names of the modules in an expression; `false` when it has something else.
    fn modules_in(&self, node: Node<'t>, names: &mut Vec<String>) -> bool {
        if let Some(name) = dotted(node, self.text) {
            names.push(name.rsplit('.').next().unwrap_or(&name).to_owned());
            return true;
        }
        match node.kind() {
            "call_expression" => match self.call(node) {
                Some(call) if call.receiver.is_some() => false,
                Some(call) if LISTS.contains(&call.name) => {
                    call.arguments.iter().all(|(_, n)| self.modules_in(*n, names))
                }
                // A module written in place.
                Some(call) if matches!(self.imported(call.name), Some("module" | "lazyModule")) => true,
                Some(call) => {
                    names.push(call.name.to_owned());
                    true
                }
                None => false,
            },
            "binary_expression" => {
                let plus = node.child_by_field_name("operator").is_some_and(|o| self.of(o) == "+");
                plus && operands(node).into_iter().all(|n| self.modules_in(n, names))
            }
            "parenthesized_expression" | "spread_expression" => {
                operands(node).into_iter().all(|n| self.modules_in(n, names))
            }
            _ => false,
        }
    }

    /// Keeps the property or function when it is a module, a list of them or extends one.
    pub(super) fn declares(&mut self, name: &str, node: Node<'t>, extends: bool) {
        let name = name.trim_matches('`').to_owned();
        if name.is_empty() {
            return;
        }
        if extends {
            self.unit.wiring.extensions.push(name);
            return;
        }
        let parts = operands(node);
        let body = parts.iter().find(|n| matches!(n.kind(), "function_body" | "getter"));
        let value = match body {
            Some(body) if body.kind() == "getter" => {
                child_of_kind(*body, "function_body").and_then(|b| operands(b).first().copied())
            }
            Some(body) => operands(*body).first().copied(),
            None => parts.last().copied(),
        };
        let Some(value) = value else { return };
        let called = self.call(value).filter(|c| c.receiver.is_none()).map(|c| c.name);
        if called.is_some_and(|n| matches!(self.imported(n), Some("module" | "lazyModule"))) {
            self.unit.wiring.modules.push(name);
        } else if called.is_some_and(|n| LISTS.contains(&n)) || value.kind() == "binary_expression" {
            let mut names = Vec::new();
            if self.modules_in(value, &mut names) {
                self.unit.wiring.lists.push((name, names));
            }
        }
    }

    /// The scope of `scope<Session> { }` and `scope(named("session")) { }`.
    pub(super) fn scope_named(&self, call: &Call<'t>) -> KoinScope {
        let named = call.first_type().map(|t| KoinQualifier::Type(t.name)).or_else(|| self.given_qualifier(call));
        match named {
            Some(KoinQualifier::Unknown) | None => KoinScope::Unknown,
            Some(qualifier) => KoinScope::Of(qualifier),
        }
    }

    /// Where the `inject()` of a class looks: a `KoinComponent` that is nothing else asks the root, and any other
    /// supertype or a subclass may bring a scope.
    pub(super) fn scope_of_class(&self, node: Node<'t>, class: &KoinClass) -> KoinScope {
        let words = child_of_kind(node, "modifiers").map(|n| self.of(n)).unwrap_or_default();
        let fixed = !class.interface && !words.split_whitespace().any(|w| matches!(w, "open" | "abstract" | "sealed"));
        let plain = |name: &str| {
            name == "org.koin.core.component.KoinComponent" || self.imported(name) == Some("KoinComponent")
        };
        match class.supertypes.as_slice() {
            [(only, _)] if fixed && plain(only) => KoinScope::Root,
            _ => KoinScope::Unknown,
        }
    }

    /// The constructor that `singleOf(::Impl)` and `single<Impl>()` call by themselves.
    pub(super) fn wired(&self, call: &Call<'t>, of: bool) -> Option<KoinWired> {
        let (callee, span) = if of {
            let reference = call.arguments.first()?.1;
            (self.reference(reference)?, reference.byte_range())
        } else {
            if call.lambda.is_some() || call.arguments.iter().any(|(_, n)| n.kind() == "lambda_literal") {
                return None;
            }
            (call.first_type()?.name, call.word.byte_range())
        };
        let at = |byte| self.lines.byte_to_pos(byte);
        Some(KoinWired { callee, start: at(span.start), end: at(span.end) })
    }

    /// Whether all of the classes in `binds(…)` are written there.
    pub(super) fn names_classes(&self, node: Node<'t>) -> bool {
        let items: Vec<Node> = match self.call(node) {
            Some(call) if LISTS.contains(&call.name) => call.arguments.iter().map(|(_, n)| *n).collect(),
            Some(_) => return false,
            None if node.kind() == "collection_literal" => operands(node),
            None => return false,
        };
        items.into_iter().all(|n| class_literal(n, self.text).is_some())
    }
}

/// Whether a call stands by itself in its block, not as a part of an argument or a value.
fn is_statement(node: Node) -> bool {
    let mut at = node.parent();
    while let Some(node) = at {
        match node.kind() {
            "lambda_literal" | "function_body" => return true,
            "value_arguments" | "property_declaration" | "assignment" => return false,
            _ => at = node.parent(),
        }
    }
    false
}

#[cfg(test)]
#[path = "wiring_tests.rs"]
mod tests;
