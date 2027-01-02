//! The address that `embeddedServer` gives the server of a module.

use super::super::RouteSource;
use super::super::matching::has_hole;
use super::client::{Declared, Reader};
use super::source::{Call, Found, Index, Place, children, read};
use super::{is_kotlin, on_deep_stack};
use tree_sitter::Node;

const ENGINE: &[&str] = &["io.ktor.server.engine"];
pub(in super::super) const EMBEDDED: &str = "embeddedServer";
/// The port of `embeddedServer(Netty) { … }`.
const DEFAULT_PORT: u16 = 80;
/// How far a value and the functions of a configuration are followed.
const MAX_DEPTH: usize = 6;

/// Where a server listens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Listens {
    pub https: bool,
    pub port: u16,
}

/// Where the server that the sources of `module` start listens: of several connectors the first without TLS. None when
/// it is only known at run time, or when they start several at different ports.
pub(in super::super) fn embedded(sources: &[RouteSource], module: &str) -> Option<Listens> {
    if !sources.iter().any(|s| s.text.contains(EMBEDDED)) {
        return None;
    }
    on_deep_stack(|| {
        let files = read(sources.iter().filter(is_kotlin));
        let index = Index::new(&files);
        let server = Server { reader: Reader { index: &index } };
        let mut found: Vec<Listens> = Vec::new();
        for (i, file) in files.iter().enumerate() {
            if file.tests || file.module != module || file.imported(EMBEDDED, ENGINE).is_none() {
                continue;
            }
            let mut nodes = vec![file.root()];
            while let Some(node) = nodes.pop() {
                if let Some(call) = file.call(node).filter(|c| c.name.is_some_and(|n| file.text(n) == EMBEDDED)) {
                    let place = Place { file: i, owner: file.owner(node) };
                    found.extend(server.listens(&place, &call));
                }
                nodes.extend(children(node));
            }
        }
        found.dedup();
        match found[..] {
            [one] => Some(one),
            _ => None,
        }
    })
}

struct Server<'a> {
    reader: Reader<'a>,
}

impl<'a> Server<'a> {
    fn listens(&self, place: &Place<'a>, call: &Call<'a>) -> Option<Listens> {
        // The application itself opens no connector.
        let own = |name: Option<&str>| name != Some("module");
        let mut connectors = Vec::new();
        for arg in call.args.iter().filter(|a| own(a.name)) {
            self.connectors(place, arg.value, 0, &mut connectors);
        }
        if let Some((https, port)) = connectors.iter().find(|(https, _)| !https).or(connectors.first()) {
            return Some(Listens { https: *https, port: (*port)? });
        }
        let named = |name: &str| call.args.iter().find(|a| a.name == Some(name));
        if ["environment", "rootConfig", "connectors"].iter().any(|n| named(n).is_some()) {
            return None;
        }
        let second = call.args.get(1).filter(|a| a.name.is_none() && a.value.kind() != "lambda_literal");
        let port = match named("port").or(second) {
            Some(port) => self.number(place, port.value, 0)?,
            None => DEFAULT_PORT,
        };
        (port != 0).then_some(Listens { https: false, port })
    }

    /// The `connector { port = 8080 }` and `sslConnector(…) { port = 8443 }` in a node and in the functions it calls.
    fn connectors(&self, place: &Place<'a>, node: Node<'a>, depth: usize, out: &mut Vec<(bool, Option<u16>)>) {
        if depth > MAX_DEPTH {
            return;
        }
        let file = self.reader.file(place);
        let mut nodes = vec![node];
        while let Some(node) = nodes.pop() {
            if let Some(call) = file.call(node)
                && let Some(name) = call.name.map(|n| file.text(n))
            {
                if let ("connector" | "sslConnector", Some(block)) = (name, call.lambda) {
                    out.push((name == "sslConnector", self.assigned(place, block, "port")));
                    continue;
                }
                let index = self.reader.index;
                if call.receiver.is_none()
                    && let Found::One(id) = index.function(place, name, None, false, &|_| true)
                    && let Some(body) = index.functions[id].body
                {
                    self.connectors(&index.functions[id].place, body, depth + 1, out);
                }
            }
            nodes.extend(children(node).into_iter().rev());
        }
    }

    fn assigned(&self, place: &Place<'a>, block: Node<'a>, name: &str) -> Option<u16> {
        let file = self.reader.file(place);
        let mut set = children(block).into_iter().filter(|n| n.kind() == "assignment").filter(|n| {
            let left = n.child_by_field_name("left").map(|n| file.text(n)).unwrap_or_default();
            left.strip_prefix("this.").unwrap_or(left) == name
        });
        self.number(place, set.next_back()?.child_by_field_name("right")?, 0).filter(|port| *port != 0)
    }

    /// A port: a number, a constant, or what stands after `?:` where the value before it comes from the environment.
    fn number(&self, place: &Place<'a>, node: Node<'a>, depth: usize) -> Option<u16> {
        if depth > MAX_DEPTH {
            return None;
        }
        let file = self.reader.file(place);
        let text = self.reader.text(place, node);
        if !has_hole(&text) {
            return text.replace('_', "").trim().parse().ok();
        }
        match node.kind() {
            "parenthesized_expression" => self.number(place, *children(node).first()?, depth + 1),
            "binary_expression" if node.child_by_field_name("operator").is_some_and(|o| o.kind() == "?:") => {
                let side = |name| self.number(place, node.child_by_field_name(name)?, depth + 1);
                side("left").or_else(|| side("right"))
            }
            "identifier" => {
                let name = file.text(node);
                match self.reader.declared(place, node, name) {
                    Some(Declared::Variable(_, value)) => self.number(place, value?, depth + 1),
                    Some(Declared::Lambda(_)) => None,
                    None => {
                        let property = self.reader.index.property(place, name)?;
                        self.number(&property.place, property.value?, depth + 1)
                    }
                }
            }
            "call_expression" => {
                let call = file.call(node)?;
                match file.text(call.name?) {
                    "toInt" | "toIntOrNull" => self.number(place, call.receiver?, depth + 1),
                    // `System.getenv().getOrDefault("PORT", "8080")`
                    "getOrDefault" => self.number(place, call.args.get(1)?.value, depth + 1),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
