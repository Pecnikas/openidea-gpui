//! What Go to Related Symbol finds for Go beyond the language server: the Go method that serves an `rpc` of a `.proto`
//! file and back, and the mock (gomock, mockery) of an interface and back. The generated code between them names both.

use crate::{Host, Project};
use ide_command::command;
use ide_core::{IdeResult, IpcPath, Location, Pos, Range};
use regex_lite::Regex;
use std::path::{Path, PathBuf};

const MAX_FILE: u64 = 2_000_000;

struct Source {
    path: PathBuf,
    text: String,
}

/// A name in a file.
#[derive(Debug, PartialEq, Eq)]
struct Named {
    line: usize,
    /// In bytes of the line.
    col: usize,
    len: usize,
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("built from identifiers")
}

/// The first place in `text`, from the line `from` to before `to`, where the group 1 of `pattern` is.
fn place(text: &str, pattern: &str, lines: std::ops::Range<usize>) -> Option<Named> {
    let pattern = regex(pattern);
    let all = text.lines().enumerate().skip(lines.start).take(lines.len());
    all.into_iter().find_map(|(line, own)| {
        let name = pattern.captures(own)?.get(1)?;
        Some(Named { line, col: name.start(), len: name.len() })
    })
}

/// The lines of the block that starts on `line`, up to its closing brace at the line's own indentation.
fn block(text: &str, line: usize) -> std::ops::Range<usize> {
    let indent = |l: &str| l.len() - l.trim_start().len();
    let mut lines = text.lines().enumerate().skip(line);
    let Some((_, first)) = lines.next() else { return line..line };
    if first.trim_end().ends_with('}') {
        return line..line + 1;
    }
    let end = lines.find(|(_, l)| l.trim_start().starts_with('}') && indent(l) <= indent(first)).map(|(at, _)| at + 1);
    line..end.unwrap_or(usize::MAX)
}

/// The block around `line` whose first line matches `pattern`, and its group 1.
fn around<'t>(text: &'t str, line: usize, pattern: &Regex) -> Option<(&'t str, std::ops::Range<usize>)> {
    let before: Vec<&str> = text.lines().take(line + 1).collect();
    let (at, name) =
        before.iter().enumerate().rev().find_map(|(at, l)| Some((at, pattern.captures(l)?.get(1)?.as_str())))?;
    let lines = block(text, at);
    lines.contains(&line).then_some((name, lines))
}

/// What the caret's line is about.
#[derive(Debug, PartialEq, Eq)]
enum Asked<'t> {
    /// A service of a `.proto` file, and one of its calls.
    Service(&'t str, Option<&'t str>),
    /// An interface, and one of its methods.
    Interface(&'t str, Option<&'t str>),
    /// A type, and one of its methods.
    Type(&'t str, Option<&'t str>),
}

fn asked<'t>(text: &'t str, line: usize, proto: bool) -> Option<Asked<'t>> {
    let own = text.lines().nth(line)?;
    let of = |pattern: &str| regex(pattern).captures(own).and_then(|c| c.get(1)).map(|m| m.as_str());
    if proto {
        let (service, _) = around(text, line, &regex(r"^\s*service\s+(\w+)"))?;
        let rpc = r"^\s*rpc\s+(\w+)";
        // The options of a call stand in a block of its own.
        let call = of(rpc).or_else(|| around(text, line, &regex(rpc)).map(|(name, _)| name));
        return Some(Asked::Service(service, call));
    }
    let method = regex(r"^func \(\w*\s*\*?(\w+)(?:\[[^\]]*\])?\) (\w+)\(");
    if let Some(c) = method.captures(own) {
        return Some(Asked::Type(c.get(1)?.as_str(), Some(c.get(2)?.as_str())));
    }
    if let Some((name, lines)) = around(text, line, &regex(r"^type (\w+)(?:\[.*\])? interface \{")) {
        let method = (line > lines.start).then(|| of(r"^\s+(\w+)\(")).flatten();
        return Some(Asked::Interface(name, method));
    }
    of(r"^type (\w+)(?:\[.*\])? struct\b").map(|name| Asked::Type(name, None))
}

/// The import path that `qualifier` stands for in a Go file.
fn import<'t>(text: &'t str, qualifier: &str) -> Option<&'t str> {
    let line = regex(r#"^(?:import)?\s*(?:(\w+)\s+)?"([^"]+)"$"#);
    let found = text.lines().take_while(|l| !l.starts_with("func ") && !l.starts_with("type ")).filter_map(|l| {
        let c = line.captures(l.trim())?;
        Some((c.get(1).map(|m| m.as_str()), c.get(2)?.as_str()))
    });
    let mut all: Vec<_> = found.collect();
    all.sort_by_key(|(name, _)| name.is_none());
    all.into_iter()
        .find(|(name, path)| name.map_or(path.rsplit('/').next() == Some(qualifier), |n| n == qualifier))
        .map(|(_, p)| p)
}

/// The types of a Go file that serve `service`, with the package its generated code is in.
fn servers<'t>(text: &'t str, service: &str) -> Vec<(&'t str, Option<&'t str>)> {
    let embedded = regex(&format!(r"^\s+(?:(\w+)\.)?(?:Unimplemented|Unsafe){service}Server\b"));
    let kind = regex(r"^type (\w+)(?:\[.*\])? struct \{");
    let lines: Vec<&str> = text.lines().collect();
    let found = lines.iter().enumerate().filter_map(|(at, l)| {
        let package = embedded.captures(l)?.get(1).map(|m| m.as_str());
        let (name, _) = around(text, at, &kind)?;
        Some((name, package.and_then(|p| import(text, p))))
    });
    found.collect()
}

/// The services that the type `name` of a Go file serves, with the packages of their generated code.
fn served<'t>(text: &'t str, name: &str) -> Vec<(&'t str, Option<&'t str>)> {
    let Some(at) = place(text, &format!(r"^type ({name})(?:\[.*\])? struct \{{"), 0..usize::MAX) else {
        return Vec::new();
    };
    let embedded = regex(r"^\s+(?:(\w+)\.)?(?:Unimplemented|Unsafe)(\w+)Server\b");
    let lines = block(text, at.line);
    let found = text.lines().skip(lines.start).take(lines.len()).filter_map(|l| {
        let c = embedded.captures(l)?;
        Some((c.get(2)?.as_str(), c.get(1).and_then(|p| import(text, p.as_str()))))
    });
    found.collect()
}

/// The `.proto` file a generated Go file was made from, as `protoc` was given it.
fn made_from(text: &str) -> Option<&str> {
    text.lines().take(12).find_map(|l| l.strip_prefix("// source: ")).map(str::trim)
}

/// The mock types of the interface `name` in a Go file.
fn mocks<'t>(text: &'t str, name: &str) -> Vec<&'t str> {
    let gomock = regex(&format!(r"^// (\w+) is a mock of {name} interface\b"));
    let mockery = regex(&format!(r"^// (\w+) is an autogenerated mock type for the {name} type\b"));
    text.lines()
        .filter_map(|l| gomock.captures(l).or_else(|| mockery.captures(l))?.get(1).map(|m| m.as_str()))
        .collect()
}

/// The interface that the type `mock` of a Go file is a mock of.
fn mocked<'t>(text: &'t str, mock: &str) -> Option<&'t str> {
    let gomock = regex(&format!(r"^// {mock} is a mock of (\w+) interface\b"));
    let mockery = regex(&format!(r"^// {mock} is an autogenerated mock type for the (\w+) type\b"));
    text.lines().find_map(|l| gomock.captures(l).or_else(|| mockery.captures(l))?.get(1).map(|m| m.as_str()))
}

/// Whether a mock file can be of the interfaces in the file `path`: MockGen writes the file or the package it read.
fn mocks_file(text: &str, path: &Path) -> bool {
    let Some(source) = text.lines().take(6).find_map(|l| l.strip_prefix("// Source: ")) else { return true };
    let source = source.split(" (interfaces").next().unwrap_or(source).trim();
    let last = source.rsplit('/').next().unwrap_or(source);
    if last.ends_with(".go") {
        return path.file_name().is_some_and(|n| n == last);
    }
    let package = |p: &str| path.parent().and_then(|d| d.file_name()).is_some_and(|d| d == p);
    // The folder of `…/billing/v2` may be `billing`.
    package(last) || source.rsplit('/').nth(1).is_some_and(package)
}

/// How many folders two paths end in alike.
fn alike(a: &Path, b: &str) -> usize {
    let a = a.components().rev().map(|c| c.as_os_str().to_string_lossy().into_owned());
    a.zip(b.rsplit('/')).take_while(|(a, b)| a == b).count()
}

struct Files {
    go: Vec<Source>,
    proto: Vec<Source>,
}

impl Files {
    fn read(project: &Project) -> Self {
        let read = |extension: &str| {
            let files = project.index.files_where(|p| p.extension().is_some_and(|e| e == extension), usize::MAX);
            let vendored =
                |p: &PathBuf| p.components().any(|c| c.as_os_str() == "vendor" || c.as_os_str() == "node_modules");
            let own = files.into_iter().filter(|p| !vendored(p)).filter_map(|path| {
                let text = project.documents.text_of(&path).or_else(|| {
                    std::fs::metadata(&path).ok().filter(|m| m.len() <= MAX_FILE)?;
                    std::fs::read_to_string(&path).ok()
                })?;
                Some(Source { path, text })
            });
            own.collect()
        };
        Self { go: read("go"), proto: read("proto") }
    }

    /// The folders with the code generated for `service`, and the `.proto` files it was made from.
    fn generated(&self, service: &str) -> Vec<(&Path, &str)> {
        let interface = format!("type {service}Server interface");
        let own =
            self.go.iter().filter(|f| f.path.to_string_lossy().ends_with(".pb.go") && f.text.contains(&interface));
        own.filter_map(|f| Some((f.path.parent()?, made_from(&f.text)?))).collect()
    }

    /// Whether the code in the package `import` can be made from the file `proto`. What the project does not have the
    /// generated code of is told by its names alone.
    fn fits(&self, service: &str, import: Option<&str>, proto: &Path) -> bool {
        let generated = self.generated(service);
        let Some(import) = import else { return true };
        let near = generated.iter().map(|(dir, _)| alike(dir, import)).max().unwrap_or(0);
        if near == 0 {
            return true;
        }
        let mut own = generated.iter().filter(|(dir, _)| alike(dir, import) == near);
        own.any(|(_, source)| proto.ends_with(source) || alike(proto, source) > 1)
    }

    fn servers_of(&self, proto: &Path, service: &str, call: Option<&str>) -> Vec<(PathBuf, Named)> {
        let mut found = Vec::new();
        for file in self.go.iter().filter(|f| !f.path.to_string_lossy().ends_with(".pb.go")) {
            if !file.text.contains(&format!("{service}Server")) {
                continue;
            }
            for (name, import) in servers(&file.text, service) {
                if !self.fits(service, import, proto) {
                    continue;
                }
                let declared =
                    place(&file.text, &format!(r"^type ({name})\b"), 0..usize::MAX).map(|n| (file.path.clone(), n));
                match call {
                    None => found.extend(declared),
                    Some(call) => found.extend(self.method(file.path.parent(), name, call).or(declared)),
                }
            }
        }
        found
    }

    /// The method `method` of the type `name` in the package at `dir`.
    fn method(&self, dir: Option<&Path>, name: &str, method: &str) -> Option<(PathBuf, Named)> {
        let pattern = format!(r"^func \(\w*\s*\*?{name}(?:\[[^\]]*\])?\) ({method})\(");
        let own = self.go.iter().filter(|f| f.path.parent() == dir && f.text.contains(method));
        own.into_iter().find_map(|f| Some((f.path.clone(), place(&f.text, &pattern, 0..usize::MAX)?)))
    }

    fn calls_of(&self, dir: Option<&Path>, name: &str, method: Option<&str>) -> Vec<(PathBuf, Named)> {
        let own = self.go.iter().filter(|f| f.path.parent() == dir);
        let services: Vec<_> = own.flat_map(|f| served(&f.text, name)).collect();
        let mut found = Vec::new();
        for (service, import) in services {
            for proto in self.proto.iter().filter(|p| self.fits(service, import, &p.path)) {
                let Some(at) = place(&proto.text, &format!(r"^\s*service\s+({service})\b"), 0..usize::MAX) else {
                    continue;
                };
                let lines = block(&proto.text, at.line);
                let own = match method {
                    Some(m) => place(&proto.text, &format!(r"^\s*rpc\s+({m})\b"), lines),
                    None => Some(at),
                };
                found.extend(own.map(|n| (proto.path.clone(), n)));
            }
        }
        found
    }

    fn mocks_of(&self, path: &Path, name: &str, method: Option<&str>) -> Vec<(PathBuf, Named)> {
        let mut found = Vec::new();
        for file in self.go.iter().filter(|f| mocks_file(&f.text, path)) {
            for mock in mocks(&file.text, name) {
                let own = method.and_then(|m| self.method(file.path.parent(), mock, m));
                let declared =
                    || Some((file.path.clone(), place(&file.text, &format!(r"^type ({mock})\b"), 0..usize::MAX)?));
                found.extend(own.or_else(declared));
            }
        }
        found
    }

    fn interfaces_of(&self, mock: &Source, name: &str, method: Option<&str>) -> Vec<(PathBuf, Named)> {
        let Some(interface) = mocked(&mock.text, name) else { return Vec::new() };
        let declared = format!(r"^type ({interface})(?:\[.*\])? interface \{{");
        let files = self.go.iter().filter(|f| f.path != mock.path && mocks_file(&mock.text, &f.path));
        let found = files.filter_map(|f| {
            let at = place(&f.text, &declared, 0..usize::MAX)?;
            let own = method.and_then(|m| place(&f.text, &format!(r"^\s+({m})\("), block(&f.text, at.line)));
            Some((f.path.clone(), own.unwrap_or(at)))
        });
        found.collect()
    }

    fn line(&self, path: &Path, line: usize) -> &str {
        let source = self.go.iter().chain(&self.proto).find(|f| f.path == path);
        source.and_then(|f| f.text.lines().nth(line)).unwrap_or_default()
    }

    fn located(&self, path: PathBuf, at: &Named) -> Location {
        // Names are ASCII, what stands before them need not be.
        let before = self.line(&path, at.line).get(..at.col).unwrap_or_default();
        let col = before.encode_utf16().count() as u32;
        let start = Pos { line: at.line as u32, col };
        let end = Pos { col: col + at.len as u32, ..start };
        Location { path: path.into(), range: Range { start, end }, uri: None }
    }

    fn servers(&self, proto: &Path, calls: &[(&str, Option<&str>)]) -> Vec<Vec<Location>> {
        let of = |(service, call): &(&str, Option<&str>)| {
            let mut found = self.servers_of(proto, service, *call);
            if let Some(call) = call {
                found.retain(|(path, at)| self.line(path, at.line).get(at.col..at.col + at.len) == Some(call));
            }
            found.sort_by(|a, b| (&a.0, a.1.line).cmp(&(&b.0, b.1.line)));
            found.into_iter().map(|(path, at)| self.located(path, &at)).collect()
        };
        calls.iter().map(of).collect()
    }

    fn related(&self, path: &Path, text: &str, line: usize) -> Vec<(PathBuf, Named)> {
        let proto = path.extension().is_some_and(|e| e == "proto");
        match asked(text, line, proto) {
            Some(Asked::Service(service, call)) => self.servers_of(path, service, call),
            Some(Asked::Interface(name, method)) => self.mocks_of(path, name, method),
            Some(Asked::Type(name, method)) => {
                let own = Source { path: path.into(), text: text.into() };
                let mut found = self.interfaces_of(&own, name, method);
                found.extend(self.calls_of(path.parent(), name, method));
                found
            }
            None => Vec::new(),
        }
    }
}

/// The Go code that serves each of `calls`, a service of the `.proto` file `path` and one of its calls or none for the
/// type itself. A call that the type leaves unimplemented has none.
pub(crate) fn go_servers(project: &Project, path: &Path, calls: &[(&str, Option<&str>)]) -> Vec<Vec<Location>> {
    let mut files = Files::read(project);
    files.proto.clear();
    files.servers(path, calls)
}

/// What is related to the line of a Go or `.proto` file.
#[command(trust = trusted)]
pub async fn go_related(host: &Host, window: &str, path: IpcPath, text: String, line: u32) -> IdeResult<Vec<Location>> {
    let project = host.project(window)?;
    host.blocking(move || {
        let files = Files::read(&project);
        let mut found = files.related(&path, &text, line as usize);
        found.sort_by(|a, b| (&a.0, a.1.line).cmp(&(&b.0, b.1.line)));
        found.dedup();
        Ok(found.into_iter().map(|(path, at)| files.located(path, &at)).collect())
    })
    .await
}

ide_command::domain!(go_related: go_related);

#[cfg(test)]
mod tests {
    use super::*;

    const PROTO: &str = r#"syntax = "proto3";

service Library {
  // Reads one book.
  rpc GetBook(GetBookRequest) returns (Book) {
    option (google.api.http) = {
      get: "/v1/books/{id}"
    };
  }
  rpc ListBooks(ListBooksRequest) returns (stream Book);
}

service Other {
  rpc GetBook(GetBookRequest) returns (Book);
}
"#;
    const GENERATED: &str = "// Code generated by protoc-gen-go-grpc. DO NOT EDIT.\n// source: library/v1/library.proto\n\n\
                             package libraryv1\n\ntype LibraryServer interface {\n\tGetBook()\n}\n";
    const SERVER: &str = "package server\n\nimport (\n\t\"context\"\n\n\tpb \"example.com/a/gen/library/v1\"\n)\n\n\
                          type Server struct {\n\tpb.UnimplementedLibraryServer\n\tstore Store\n}\n\n\
                          // Store keeps the books.\ntype Store interface {\n\tBook(ctx context.Context) error\n\tClose() error\n}\n";
    const METHODS: &str = "package server\n\nfunc (s *Server) GetBook(ctx context.Context) error {\n\treturn nil\n}\n";
    const MOCK: &str = "// Code generated by MockGen. DO NOT EDIT.\n// Source: server.go\n\npackage mocks\n\n\
                        // MockStore is a mock of Store interface.\ntype MockStore struct {\n}\n\n\
                        // Book mocks base method.\nfunc (m *MockStore) Book(ctx context.Context) error {\n\treturn nil\n}\n";

    fn files() -> Files {
        let source = |(path, text): &(&str, &str)| Source { path: path.into(), text: (*text).to_owned() };
        Files {
            go: [
                ("/p/gen/library/v1/library_grpc.pb.go", GENERATED),
                ("/p/server/server.go", SERVER),
                ("/p/server/methods.go", METHODS),
                ("/p/mocks/server.go", MOCK),
            ]
            .iter()
            .map(source)
            .collect(),
            proto: [("/p/api/library/v1/library.proto", PROTO), ("/p/api/library/v2/library.proto", PROTO)]
                .iter()
                .map(source)
                .collect(),
        }
    }

    /// `path:line:word` of what is related to the line with `word` in the file at `path`.
    fn related(path: &str, word: &str) -> Vec<String> {
        let files = files();
        let text = |p: &Path| files.go.iter().chain(&files.proto).find(|f| f.path == p).unwrap().text.clone();
        let own = text(Path::new(path));
        let line = own.lines().position(|l| l.contains(word)).unwrap();
        let found = files.related(Path::new(path), &own, line);
        let shown = found.iter().map(|(p, n)| {
            let line = text(p).lines().nth(n.line).unwrap().to_owned();
            format!("{}:{}:{}", p.strip_prefix("/p").unwrap().display(), n.line + 1, &line[n.col..n.col + n.len])
        });
        shown.collect()
    }

    #[test]
    fn a_call_leads_to_the_method_that_serves_it() {
        let proto = "/p/api/library/v1/library.proto";
        for word in ["rpc GetBook", "get: \"/v1"] {
            assert_eq!(related(proto, word), ["server/methods.go:3:GetBook"], "{word}");
        }
        assert_eq!(related(proto, "service Library"), ["server/server.go:9:Server"]);
        // Not written yet: the type it belongs to.
        assert_eq!(related(proto, "rpc ListBooks"), ["server/server.go:9:Server"]);
        // Another version of the service, whose generated code the server does not import.
        assert_eq!(related("/p/api/library/v2/library.proto", "rpc GetBook"), [""; 0]);
        assert_eq!(related(proto, "syntax"), [""; 0]);
        assert_eq!(related(proto, "service Other"), [""; 0]);
    }

    #[test]
    fn a_proto_file_has_only_the_calls_that_are_written() {
        let found = files().servers(
            Path::new("/p/api/library/v1/library.proto"),
            &[("Library", None), ("Library", Some("GetBook")), ("Library", Some("ListBooks")), ("Other", None)],
        );
        let shown = |l: &Location| format!("{}:{}", l.path.0.display(), l.range.start.line + 1);
        let shown: Vec<Vec<String>> = found.iter().map(|l| l.iter().map(shown).collect()).collect();
        assert_eq!(
            shown,
            [vec!["/p/server/server.go:9".to_owned()], vec!["/p/server/methods.go:3".into()], vec![], vec![]]
        );
    }

    #[test]
    fn a_method_leads_back_to_its_call() {
        assert_eq!(related("/p/server/methods.go", "GetBook"), ["api/library/v1/library.proto:5:GetBook"]);
        assert_eq!(related("/p/server/server.go", "type Server"), ["api/library/v1/library.proto:3:Library"]);
    }

    #[test]
    fn an_interface_and_its_mock_lead_to_each_other() {
        assert_eq!(related("/p/server/server.go", "type Store"), ["mocks/server.go:7:MockStore"]);
        assert_eq!(related("/p/server/server.go", "\tBook("), ["mocks/server.go:11:Book"]);
        // The mock is older than the method.
        assert_eq!(related("/p/server/server.go", "\tClose("), ["mocks/server.go:7:MockStore"]);
        assert_eq!(related("/p/mocks/server.go", "type MockStore"), ["server/server.go:15:Store"]);
        assert_eq!(related("/p/mocks/server.go", ") Book("), ["server/server.go:16:Book"]);
    }

    #[test]
    fn a_mock_names_the_file_or_package_it_was_read_from() {
        let path = Path::new("/p/billing/store.go");
        assert!(mocks_file("// Source: internal/store.go\n", path));
        assert!(!mocks_file("// Source: other.go\n", path));
        assert!(mocks_file("// Source: example.com/a/billing (interfaces: Store)\n", path));
        assert!(mocks_file("// Source: example.com/a/billing/v2 (interfaces: Store)\n", path));
        assert!(!mocks_file("// Source: example.com/a/users (interfaces: Store)\n", path));
        assert_eq!(
            mocks("// Store is an autogenerated mock type for the Store type\ntype Store struct {\n", "Store"),
            ["Store"]
        );
    }
}
