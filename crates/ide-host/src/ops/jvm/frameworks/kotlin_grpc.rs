//! gRPC in Kotlin: from the class that serves a service, and the methods it overrides, to the service and its calls in
//! the `.proto` file, and back. Only the code `protoc` writes names both sides; it need not be there. From a `.proto`
//! file also to the Go code that serves it (`go_related`).

use crate::Host;
use ide_command::command;
use ide_core::{IdeResult, IpcPath, Location, Pos, Range};
use ide_language::{GrpcService, grpc_services};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const MAX_FILE: u64 = 2_000_000;

/// A line of a Kotlin or `.proto` file and the other side of what it declares.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcLink {
    pub line: u32,
    pub places: Vec<Location>,
}

struct Proto {
    /// The packages its generated code can be in.
    packages: Vec<String>,
    services: Vec<(Name, Vec<Name>)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Name {
    text: String,
    range: Range,
}

/// The services of a `.proto` file and their calls, comments left out.
fn proto(text: &str) -> Proto {
    let mut found = Proto { packages: Vec::new(), services: Vec::new() };
    let mut comment = false;
    // How many braces are open: a call stands in one, its options in two.
    let mut depth = 0usize;
    let mut serving = false;
    for (row, line) in text.lines().enumerate() {
        let mut code = String::with_capacity(line.len());
        let mut chars = line.char_indices().peekable();
        let mut quoted = None;
        while let Some((at, c)) = chars.next() {
            let rest = &line[at..];
            if comment {
                if rest.starts_with("*/") {
                    comment = false;
                    chars.next();
                }
                continue;
            }
            if quoted.is_none() && rest.starts_with("//") {
                break;
            }
            if quoted.is_none() && rest.starts_with("/*") {
                comment = true;
                chars.next();
                continue;
            }
            if matches!(c, '"' | '\'') && (quoted.is_none() || quoted == Some(c)) {
                quoted = if quoted.is_some() { None } else { Some(c) };
            }
            // Braces in strings don't count.
            code.push(if quoted.is_some() && matches!(c, '{' | '}') { ' ' } else { c });
        }
        let trimmed = code.trim_start();
        let named = |keyword: &str| {
            let rest = trimmed.strip_prefix(keyword)?.strip_prefix([' ', '\t'])?.trim_start();
            let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
            let text = rest[..end].to_owned();
            // Comments before the name are rare; the line itself says where it is.
            let col = line[..line.find(text.as_str())?].encode_utf16().count() as u32;
            let start = Pos::new(row as u32, col);
            let range = Range::new(start, Pos::new(row as u32, col + text.len() as u32));
            (!text.is_empty()).then_some(Name { text, range })
        };
        if depth == 0 {
            if let Some(service) = named("service") {
                found.services.push((service, Vec::new()));
                serving = true;
            } else if let Some(package) = trimmed.strip_prefix("package ") {
                found.packages.push(package.trim().trim_end_matches(';').trim().to_owned());
            } else if let Some((option, value)) = trimmed.split_once('=')
                && option.split_whitespace().eq(["option", "java_package"])
            {
                found.packages.push(value.trim().trim_end_matches(';').trim().trim_matches('"').to_owned());
            }
        } else if depth == 1
            && serving
            && let Some(call) = named("rpc")
            && let Some((_, calls)) = found.services.last_mut()
        {
            calls.push(call);
        }
        for c in code.chars() {
            match c {
                '{' => depth += 1,
                '}' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        serving &= depth > 0 || !code.contains('}');
    }
    found
}

/// The name the generated code gives to a call: `SayHello` and `say_hello` are `sayHello`.
fn method_name(call: &str) -> String {
    let mut out = String::with_capacity(call.len());
    let mut upper = false;
    for c in call.chars() {
        match c {
            '_' => upper = true,
            c if out.is_empty() => out.extend(c.to_lowercase()),
            c if upper => {
                out.extend(c.to_uppercase());
                upper = false;
            }
            c => out.push(c),
        }
    }
    out
}

/// Whether the code of `proto` can be what the class uses. Only a package that is known on both sides and differs
/// says no.
fn fits(service: &GrpcService, proto: &Proto) -> bool {
    service.package.as_ref().is_none_or(|package| proto.packages.is_empty() || proto.packages.contains(package))
}

/// The lines of the Kotlin file `text` that serve calls of `protos`.
fn of_kotlin(text: &str, protos: &[(PathBuf, String)]) -> Vec<RpcLink> {
    let lines = ide_text::Document::new(text);
    let served = grpc_services(text);
    let protos: Vec<(&Path, Proto)> = protos.iter().map(|(path, text)| (path.as_path(), proto(text))).collect();
    let mut found = Vec::new();
    for class in &served {
        let same: Vec<_> = protos
            .iter()
            .flat_map(|(path, proto)| proto.services.iter().map(move |s| (*path, proto, s)))
            .filter(|(_, _, (name, _))| name.text == class.service)
            .collect();
        // A package the file does not say may be one that the build gives.
        let fitting: Vec<_> = same.iter().copied().filter(|(_, proto, _)| fits(class, proto)).collect();
        let same = if fitting.is_empty() { same } else { fitting };
        let mut link = |at: usize, places: Vec<Location>| {
            if !places.is_empty() {
                found.push(RpcLink { line: lines.byte_to_pos(at).line, places });
            }
        };
        let place = |path: &Path, name: &Name| Location::file(path.to_path_buf(), name.range);
        link(class.class.start, same.iter().map(|(path, _, (name, _))| place(path, name)).collect());
        for method in &class.methods {
            let own = &text[method.clone()];
            let calls = same.iter().flat_map(|(path, _, (_, calls))| {
                calls.iter().filter(|c| method_name(&c.text) == own).map(|c| place(path, c))
            });
            link(method.start, calls.collect());
        }
    }
    found
}

/// The lines of the `.proto` file `text` whose services and calls are served by the `sources`.
fn of_proto(text: &str, sources: &[(PathBuf, String)]) -> Vec<RpcLink> {
    let proto = proto(text);
    let served = sources.iter().flat_map(|(path, text)| {
        let lines = ide_text::Document::new(text);
        let of = move |class: GrpcService| {
            let place = |r: &std::ops::Range<usize>| {
                let range = Range::new(lines.byte_to_pos(r.start), lines.byte_to_pos(r.end));
                Location::file(path.clone(), range)
            };
            let methods: Vec<_> = class.methods.iter().map(|m| (text[m.clone()].to_owned(), place(m))).collect();
            (place(&class.class), methods, class)
        };
        grpc_services(text).into_iter().map(of)
    });
    let served: Vec<_> = served.collect();
    let mut found = Vec::new();
    for (service, calls) in &proto.services {
        let own: Vec<_> = served.iter().filter(|(.., c)| c.service == service.text && fits(c, &proto)).collect();
        let mut link = |name: &Name, places: Vec<Location>| {
            if !places.is_empty() {
                found.push(RpcLink { line: name.range.start.line, places });
            }
        };
        link(service, own.iter().map(|(class, ..)| class.clone()).collect());
        for call in calls {
            let wanted = method_name(&call.text);
            let methods = own.iter().flat_map(|(_, methods, _)| methods);
            link(call, methods.filter(|(name, _)| *name == wanted).map(|(_, place)| place.clone()).collect());
        }
    }
    found
}

/// Adds the Go code that serves the services and calls of the `.proto` file `text`; `servers` finds it.
fn with_go(
    mut links: Vec<RpcLink>,
    text: &str,
    servers: impl FnOnce(&[(&str, Option<&str>)]) -> Vec<Vec<Location>>,
) -> Vec<RpcLink> {
    let proto = proto(text);
    let named = proto.services.iter().flat_map(|(service, calls)| {
        let own = calls.iter().map(|c| (c.range.start.line, service.text.as_str(), Some(c.text.as_str())));
        std::iter::once((service.range.start.line, service.text.as_str(), None)).chain(own)
    });
    let named: Vec<(u32, &str, Option<&str>)> = named.collect();
    let calls: Vec<_> = named.iter().map(|(_, service, call)| (*service, *call)).collect();
    for ((line, ..), places) in named.iter().zip(servers(&calls)) {
        match links.iter_mut().find(|l| l.line == *line) {
            _ if places.is_empty() => {}
            Some(link) => link.places.extend(places),
            None => links.push(RpcLink { line: *line, places }),
        }
    }
    links.sort_by_key(|l| l.line);
    links
}

/// The other side of what a Kotlin or `.proto` file declares for gRPC, by its lines.
#[command(trust = trusted)]
pub async fn kotlin_grpc_links(host: &Host, window: &str, path: IpcPath, text: String) -> IdeResult<Vec<RpcLink>> {
    let extension = path.0.extension().and_then(|e| e.to_str()).unwrap_or_default().to_owned();
    // The names of the other side's files, and a word one must have.
    let (other, word) = match extension.as_str() {
        "kt" if text.contains("ImplBase") => ("proto", "service"),
        "proto" if text.contains("service") => ("kt", "ImplBase"),
        _ => return Ok(Vec::new()),
    };
    let project = host.project(window)?;
    host.blocking(move || {
        let files = project.index.files_where(|p| p.extension().is_some_and(|e| e == other), usize::MAX);
        let read = |path: PathBuf| {
            let text = project.documents.text_of(&path).or_else(|| {
                std::fs::metadata(&path).ok().filter(|m| m.len() <= MAX_FILE)?;
                std::fs::read_to_string(&path).ok()
            })?;
            text.contains(word).then_some((path, text))
        };
        let others: Vec<_> = files.into_iter().filter_map(read).collect();
        if other == "proto" {
            return Ok(of_kotlin(&text, &others));
        }
        let links = of_proto(&text, &others);
        Ok(with_go(links, &text, |calls| crate::ops::go_related::go_servers(&project, &path.0, calls)))
    })
    .await
}

ide_command::domain!(kotlin_grpc: kotlin_grpc_links);

#[cfg(test)]
mod tests {
    use super::*;

    const PROTO: &str = r#"syntax = "proto3";
package shop.v1;
option java_package = "com.example.shop";

/* service Old { rpc Gone(A) returns (A); } */
service Shop {
  // rpc Hidden(A) returns (A);
  rpc GetItem(Query) returns (Item) {
    option (google.api.http) = { get: "/v1/{id}" };
  }
  rpc list_items(Query) returns (stream Item);
  rpc Later(Query) returns (Item);
}
service Stock { rpc Count(Query) returns (Item); }
"#;
    const SERVICE: &str = "package com.example.server\n\nimport com.example.shop.ShopGrpcKt\n\n\
        class ShopService : ShopGrpcKt.ShopCoroutineImplBase() {\n    override suspend fun getItem(q: Query) = item { }\n\
        \n    override fun listItems(q: Query) = flow { }\n    override fun toString() = \"shop\"\n}\n";

    /// Each link as its line and `file:line:name` of its places.
    fn shown(links: &[RpcLink], texts: &[(PathBuf, String)]) -> Vec<String> {
        let place = |l: &Location| {
            let (path, text) = texts.iter().find(|(path, _)| *path == l.path.0).unwrap();
            let line = text.lines().nth(l.range.start.line as usize).unwrap();
            let name = &line[l.range.start.col as usize..l.range.end.col as usize];
            format!("{}:{}:{name}", path.display(), l.range.start.line)
        };
        links
            .iter()
            .map(|l| format!("{} {}", l.line, l.places.iter().map(place).collect::<Vec<_>>().join(" ")))
            .collect()
    }

    #[test]
    fn a_service_and_its_calls_lead_to_the_class_and_back() {
        let protos = [(PathBuf::from("shop.proto"), PROTO.to_owned())];
        let sources = [(PathBuf::from("Shop.kt"), SERVICE.to_owned())];
        assert_eq!(
            shown(&of_kotlin(SERVICE, &protos), &protos),
            ["4 shop.proto:5:Shop", "5 shop.proto:7:GetItem", "7 shop.proto:10:list_items"]
        );
        assert_eq!(
            shown(&of_proto(PROTO, &sources), &sources),
            ["5 Shop.kt:4:ShopService", "7 Shop.kt:5:getItem", "10 Shop.kt:7:listItems"]
        );
    }

    #[test]
    fn the_package_tells_two_services_of_a_name_apart() {
        let other = PROTO.replace("com.example.shop", "com.example.old").replace("shop.v1", "old");
        let protos = [(PathBuf::from("old.proto"), other.clone()), (PathBuf::from("shop.proto"), PROTO.to_owned())];
        let found = shown(&of_kotlin(SERVICE, &protos), &protos);
        assert!(found.iter().all(|l| !l.contains("old.proto")), "{found:?}");
        let sources = [(PathBuf::from("Shop.kt"), SERVICE.to_owned())];
        assert_eq!(of_proto(&other, &sources), []);
        // None fits: the build may have set the package.
        let found = shown(&of_kotlin(SERVICE, &protos[..1]), &protos[..1]);
        assert_eq!(found.len(), 3);
    }

    #[test]
    fn a_proto_file_leads_to_kotlin_and_go() {
        let sources = [(PathBuf::from("Shop.kt"), SERVICE.to_owned())];
        let at = |line| Location::file(PathBuf::from("server.go"), Range::new(Pos::new(line, 0), Pos::new(line, 1)));
        let links = with_go(of_proto(PROTO, &sources), PROTO, |calls| {
            let asked: Vec<_> = calls.iter().map(|(s, c)| format!("{s}.{}", c.unwrap_or_default())).collect();
            assert_eq!(asked, ["Shop.", "Shop.GetItem", "Shop.list_items", "Shop.Later", "Stock."]);
            vec![vec![at(1)], vec![], vec![], vec![at(2)], vec![at(3), at(4)]]
        });
        let shown: Vec<_> = links.iter().map(|l| (l.line, l.places.len())).collect();
        assert_eq!(shown, [(5, 2), (7, 1), (10, 1), (11, 1), (13, 2)]);
    }

    #[test]
    fn calls_have_the_names_protoc_gives_them() {
        for (call, name) in [("SayHello", "sayHello"), ("say_hello", "sayHello"), ("list", "list"), ("GetV2", "getV2")]
        {
            assert_eq!(method_name(call), name);
        }
    }
}
