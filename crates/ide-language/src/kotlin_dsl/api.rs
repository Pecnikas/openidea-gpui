//! The functions and properties of Ktor, Koin, coroutines, kotlinx.html and kotlinx-rpc, as `data/kotlin_dsl` has them.

use super::KtorVersion;
use std::collections::HashMap;
use std::sync::LazyLock;

pub(super) struct Function {
    pub package: &'static str,
    /// The class of a member.
    pub owner: &'static str,
    /// IDEA's DSL style, 0 for none.
    pub style: u8,
    pub suspends: bool,
    pub extension: bool,
    /// The receiver of its block.
    pub block: &'static str,
    /// Its own, for an extension.
    pub receiver: &'static str,
}

pub(super) struct Property {
    pub package: &'static str,
    pub owner: &'static str,
    pub mutable: bool,
    /// What the block of `install` configures, for a plugin.
    pub configures: &'static str,
}

#[derive(Default)]
pub(super) struct Api {
    functions: HashMap<&'static str, Vec<Function>>,
    properties: HashMap<&'static str, Vec<Property>>,
    /// The style and the supertypes of a class.
    classes: HashMap<&'static str, (u8, Vec<&'static str>)>,
}

const OTHERS: &str = include_str!("../../data/kotlin_dsl/others.tsv");

static KTOR_2: LazyLock<Api> = LazyLock::new(|| Api::read(include_str!("../../data/kotlin_dsl/ktor2.tsv")));
static KTOR_3: LazyLock<Api> = LazyLock::new(|| Api::read(include_str!("../../data/kotlin_dsl/ktor3.tsv")));
static KTOR_3_3_2: LazyLock<Api> = LazyLock::new(|| Api::read(include_str!("../../data/kotlin_dsl/ktor3.3.2.tsv")));

impl Api {
    pub fn of(version: KtorVersion) -> &'static Api {
        match version {
            KtorVersion(..3, _, _) => &KTOR_2,
            KtorVersion(3, ..3, _) | KtorVersion(3, 3, ..2) => &KTOR_3,
            _ => &KTOR_3_3_2,
        }
    }

    fn read(ktor: &'static str) -> Self {
        let mut api = Api::default();
        for line in ktor.lines().chain(OTHERS.lines()) {
            let mut part = line.split('\t');
            let mut next = || part.next().unwrap_or_default();
            match next() {
                "F" => {
                    let (package, owner, name) = (next(), next(), next());
                    let (style, flags) = (next().parse().unwrap_or(0), next());
                    let (block, receiver) = (next(), next());
                    let (suspends, extension) = (flags.contains('s'), flags.contains('e'));
                    let function = Function { package, owner, style, suspends, extension, block, receiver };
                    api.functions.entry(name).or_default().push(function);
                }
                "P" => {
                    let (package, owner, name, flags, configures) = (next(), next(), next(), next(), next());
                    let property = Property { package, owner, mutable: flags.contains('v'), configures };
                    api.properties.entry(name).or_default().push(property);
                }
                "C" => {
                    let (name, style) = (next(), next().parse().unwrap_or(0));
                    api.classes.entry(name).or_insert_with(|| (style, next().split(' ').collect()));
                }
                _ => {}
            }
        }
        api
    }

    pub fn functions(&self, name: &str) -> &[Function] {
        self.functions.get(name).map_or(&[], Vec::as_slice)
    }

    pub fn properties(&self, name: &str) -> &[Property] {
        self.properties.get(name).map_or(&[], Vec::as_slice)
    }

    /// The style a class gives to what takes it as its receiver.
    pub fn style(&self, class: &str) -> u8 {
        self.classes.get(class).map_or(0, |(style, _)| *style)
    }

    /// The name of a class of the libraries, as it lives in them.
    pub fn class(&self, name: &str) -> Option<&'static str> {
        self.classes.get_key_value(name).map(|(name, _)| *name)
    }

    /// Whether `class` is `owner` or extends it.
    pub fn is_a(&self, class: &str, owner: &str) -> bool {
        let mut stack = vec![class];
        // Supertypes do not go round, but the tables join classes of one name.
        for _ in 0..64 {
            let Some(name) = stack.pop() else { return false };
            if name == owner {
                return true;
            }
            stack.extend(self.classes.get(name).into_iter().flat_map(|(_, supers)| supers.iter().copied()));
        }
        false
    }
}
