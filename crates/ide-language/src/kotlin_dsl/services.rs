//! The gRPC services that the classes of a Kotlin file serve.

use super::Reader;
use super::scan::{self, Kind};
use std::ops::Range;

/// A class that serves a gRPC service, with what it overrides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrpcService {
    /// The name of its class.
    pub class: Range<usize>,
    /// `Greeter` of `GreeterCoroutineImplBase`.
    pub service: String,
    /// The package of the generated code, when it is imported.
    pub package: Option<String>,
    pub methods: Vec<Range<usize>>,
}

pub fn grpc_services(text: &str) -> Vec<GrpcService> {
    if !text.contains("ImplBase") {
        return Vec::new();
    }
    let tokens = scan::tokens(text);
    let reader = Reader::new(text, &tokens, Default::default());
    (0..tokens.len()).filter(|at| reader.word(*at) == "class").filter_map(|at| reader.service(at)).collect()
}

/// The package that the name `of` is imported from, without the classes around it.
fn package_of(text: &str, of: &str) -> Option<String> {
    let mut paths = text.lines().filter_map(|l| l.trim().strip_prefix("import ")).map(str::trim);
    let path = paths.find(|p| p.strip_suffix(of).is_some_and(|rest| rest.ends_with('.')))?;
    let packages = path.split('.').take_while(|part| !part.starts_with(char::is_uppercase));
    Some(packages.collect::<Vec<_>>().join("."))
}

impl Reader<'_> {
    /// The service that the class whose keyword is at `at` serves.
    fn service(&self, at: usize) -> Option<GrpcService> {
        let class = Some(at + 1).filter(|name| !self.word(*name).is_empty())?;
        let mut next = class + 1;
        let mut base = None;
        // Up to its body, past the parameters of the class and the arguments of its parent.
        let open = loop {
            let token = self.tokens.get(next)?;
            match token.kind {
                Kind::Open(b'{') => break next,
                Kind::Open(_) => next = token.pair?,
                Kind::Close(_) => return None,
                Kind::Word if matches!(self.word(next), "class" | "interface" | "object" | "fun" | "val" | "var") => {
                    return None;
                }
                Kind::Word if base.is_none() => {
                    let name = self.word(next);
                    let outer = if self.is(next - 1, ".") { self.word(next - 2) } else { name };
                    // `GreeterGrpcKt.GreeterCoroutineImplBase`, and `GreeterGrpc.GreeterImplBase` of the Java stubs.
                    let own = name.strip_suffix("CoroutineImplBase").or_else(|| {
                        name.strip_suffix("ImplBase").filter(|own| outer.strip_suffix("Grpc") == Some(own))
                    });
                    base = own.filter(|own| !own.is_empty()).map(|own| (own, outer));
                }
                _ => {}
            }
            next += 1;
        };
        let (service, outer) = base?;
        let mut methods = Vec::new();
        let close = self.tokens[open].pair.unwrap_or(self.tokens.len());
        let mut next = open + 1;
        while next < close {
            let token = &self.tokens[next];
            if let (Kind::Open(_), Some(pair)) = (token.kind, token.pair) {
                next = pair;
            } else if self.word(next) == "fun" {
                let (receiver, name) = self.function(next);
                let overrides = (next.saturating_sub(4)..next).any(|n| self.word(n) == "override");
                if overrides && receiver.is_none() && !self.word(name).is_empty() {
                    methods.push(self.tokens[name].range.clone());
                }
            }
            next += 1;
        }
        Some(GrpcService {
            class: self.tokens[class].range.clone(),
            service: service.to_owned(),
            package: package_of(self.text, outer),
            methods,
        })
    }
}
