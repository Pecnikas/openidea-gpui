//! Run targets of a file for the gutter play icons, found with line patterns as the web version does (`features/run/targets.ts`).

use ide_run::RunConfig;
use regex::Regex;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Main,
    Test,
    Suite,
    /// A request of an `.http` file: the HTTP client sends it.
    Http,
    /// Rust: a `#[bench]` function or a criterion benchmark (`path` its filter), or a whole bench target (no path).
    Bench,
    /// Rust: a code block of a `///` comment; `path` holds its name in rustdoc's output.
    Doctest,
    /// Go: a `//go:generate` directive; its name is the directive's source line.
    Generate,
    /// A `package.json` script, run with the package manager.
    Script,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub row: u32,
    pub kind: Kind,
    pub name: String,
    /// Rust: the module path of the test.
    pub path: Vec<String>,
}

/// Files above this size are not scanned (generated or minified).
pub const MAX_SCAN: usize = 400_000;

/// Strips strings and line comments, roughly, so braces inside them do not count.
fn code_only(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let (mut quoted, mut escaped) = (false, false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => quoted = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => quoted = true,
            '/' if chars.peek() == Some(&'/') => break,
            c => out.push(c),
        }
    }
    out
}

fn ident(rest: &str) -> Option<&str> {
    let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

fn strip<'a>(line: &'a str, words: &[&str]) -> &'a str {
    let mut line = line;
    loop {
        let before = line;
        for w in words {
            if let Some(rest) = line.strip_prefix(w) {
                line = rest.trim_start();
            }
        }
        if line == before {
            return line;
        }
    }
}

/// The name rustdoc gives a doctest after `(line N)`, when the info string of a doc comment's code fence makes it a
/// doctest that runs: rustdoc's rule, a block is Rust unless it only has tags rustdoc does not know (`text`, `toml`).
fn doctest_fence(info: &str) -> Option<&'static str> {
    let (mut rust, mut other, mut suffix) = (false, false, "");
    for tag in info.split(|c: char| c == ',' || c.is_whitespace()).filter(|t| !t.is_empty()) {
        match tag {
            "ignore" => return None,
            t if t.starts_with("ignore-") => return None,
            "no_run" => {
                rust = true;
                if suffix.is_empty() {
                    suffix = " - compile";
                }
            }
            "compile_fail" => {
                rust = true;
                suffix = " - compile fail";
            }
            "rust" | "should_panic" | "test_harness" | "standalone_crate" => rust = true,
            t if t.starts_with("edition") => rust = true,
            _ => other = true,
        }
    }
    (rust || !other).then_some(suffix)
}

/// The self type of an `impl` header (`impl<T: Clone> Wrap<T>`, `impl Speak for Inv`), as rustdoc names its items.
fn impl_type(body: &str) -> Option<String> {
    let mut rest = body.strip_prefix("impl")?;
    if rest.starts_with('<') {
        let mut depth = 0;
        let end = rest.char_indices().find_map(|(i, c)| {
            match c {
                '<' => depth += 1,
                '>' => depth -= 1,
                _ => {}
            }
            (depth == 0).then_some(i)
        })?;
        rest = &rest[end + 1..];
    } else if !rest.starts_with(' ') {
        return None;
    }
    let head = rest.split('{').next()?;
    let head = head.split(" where ").next()?.trim();
    let ty = head.rsplit_once(" for ").map_or(head, |(_, t)| t);
    let ty = ty.split_whitespace().collect::<Vec<_>>().join(" ");
    (!ty.is_empty()).then_some(ty)
}

/// The bench target a file under `benches/` is (`benches/fib.rs`, `benches/fib/main.rs`).
fn bench_target(rel: &str) -> Option<String> {
    let rest = rel.strip_prefix("benches/").or_else(|| rel.split_once("/benches/").map(|(_, r)| r))?;
    let rest = rest.strip_suffix(".rs")?;
    Some(rest.strip_suffix("/main").unwrap_or(rest).to_owned()).filter(|r| !r.contains('/'))
}

static GROUP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(\w+)\s*=\s*\w+\s*\.\s*benchmark_group\(\s*"([^"]*)""#).unwrap());
static BENCH_FUNCTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?:(\w+)\s*)?\.\s*bench_function\(\s*"([^"]*)""#).unwrap());

fn rust(text: &str, rel: &str) -> Vec<Target> {
    let mut out = Vec::new();
    let binary = rel.ends_with("src/main.rs")
        || rel.contains("src/bin/")
        || rel.starts_with("examples/")
        || rel.contains("/examples/");
    let prefix: Vec<String> = rel
        .strip_prefix("src/")
        .or_else(|| rel.split_once("/src/").map(|(_, r)| r))
        .and_then(|r| r.strip_suffix(".rs"))
        .map(|r| r.split('/').map(str::to_owned).collect::<Vec<_>>())
        .filter(|p| !(p.len() == 1 && (p[0] == "lib" || p[0] == "main")) && p[0] != "bin")
        .map(|mut p| {
            if p.last().is_some_and(|l| l == "mod") {
                p.pop();
            }
            p
        })
        .unwrap_or_default();
    // Doctests are the library's: its files are under `src/`, outside the binaries.
    let library = !binary && (rel.starts_with("src/") || rel.contains("/src/"));
    let mut mods: Vec<(String, i32)> = Vec::new();
    // `impl` and `trait` blocks, which name the doctests of their items.
    let mut containers: Vec<(String, i32)> = Vec::new();
    let mut opening: Option<String> = None;
    // The doctest fences of the doc comment above the next item: (row, suffix of the name).
    let mut doc_fences: Vec<(u32, &'static str)> = Vec::new();
    let mut fence: Option<char> = None;
    let mut groups: Vec<(String, String)> = Vec::new();
    let (mut depth, mut attr, mut cfg_test) = (0i32, None::<Kind>, false);
    for (row, raw) in text.lines().enumerate() {
        if let Some(doc) = raw.trim_start().strip_prefix("///").filter(|d| !d.starts_with('/')) {
            let d = doc.trim();
            match fence {
                Some(c) if d.starts_with(&c.to_string().repeat(3)) => fence = None,
                Some(_) => {}
                None => {
                    if let Some(c) = ['`', '~'].into_iter().find(|c| d.starts_with(&c.to_string().repeat(3))) {
                        fence = Some(c);
                        let suffix = doctest_fence(d.trim_start_matches(c));
                        if let Some(suffix) = suffix.filter(|_| library) {
                            doc_fences.push((row as u32, suffix));
                        }
                    }
                }
            }
            continue;
        }
        fence = None;
        let line = code_only(raw);
        let t = line.trim();
        if t.starts_with("#[test]")
            || t.starts_with("#[tokio::test")
            || t.starts_with("#[rstest")
            || t.starts_with("#[test_case")
            || t.starts_with("#[async_std::test")
        {
            attr = Some(Kind::Test);
        }
        if t.starts_with("#[bench]") {
            attr = Some(Kind::Bench);
        }
        if t.starts_with("#[cfg(test)]") {
            cfg_test = true;
        }
        if t.starts_with("criterion_main!") {
            let stem = bench_target(rel).unwrap_or_else(|| {
                Path::new(rel).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
            });
            out.push(Target { row: row as u32, kind: Kind::Bench, name: stem, path: Vec::new() });
        }
        if let Some(m) = GROUP.captures(raw) {
            groups.retain(|g| g.0 != m[1]);
            groups.push((m[1].to_owned(), m[2].to_owned()));
        }
        if let Some(m) = BENCH_FUNCTION.captures(raw) {
            let group = m.get(1).and_then(|v| groups.iter().find(|g| g.0 == v.as_str()));
            let id = group.map_or_else(|| m[2].to_owned(), |g| format!("{}/{}", g.1, &m[2]));
            out.push(Target { row: row as u32, kind: Kind::Bench, name: id.clone(), path: vec![id] });
        }
        let body = strip(t, &["pub", "async", "unsafe", "extern"]);
        let body =
            if body.starts_with('(') { body.split_once(')').map_or(body, |(_, r)| r.trim_start()) } else { body };
        let body = strip(body, &["async", "unsafe", "extern"]);
        let body = body.strip_prefix("const ").map(str::trim_start).filter(|b| b.starts_with("fn ")).unwrap_or(body);
        let body = strip(body, &["async", "unsafe", "extern"]);
        if !doc_fences.is_empty() && !t.is_empty() && !t.starts_with("#[") && !t.starts_with("//") {
            const ITEMS: [&str; 10] =
                ["fn ", "struct ", "enum ", "union ", "trait ", "type ", "const ", "static ", "mod ", "macro_rules! "];
            let item = ITEMS
                .iter()
                .find_map(|k| body.strip_prefix(k))
                .map(|r| r.trim_start())
                .map(|r| r.strip_prefix("mut ").unwrap_or(r))
                .and_then(ident);
            if let Some(item) = item {
                let mut path = prefix.clone();
                path.extend(mods.iter().map(|m| m.0.clone()));
                path.extend(containers.iter().map(|c| c.0.clone()));
                path.push(item.into());
                let item = path.join("::");
                for (row, suffix) in doc_fences.drain(..) {
                    let name = format!("{item} (line {})", row + 1);
                    let full = format!("{name}{suffix}");
                    out.push(Target { row, kind: Kind::Doctest, name, path: vec![full] });
                }
            }
            doc_fences.clear();
        }
        if let Some(name) = body.strip_prefix("fn ").and_then(ident) {
            let mut path = prefix.clone();
            path.extend(mods.iter().map(|m| m.0.clone()));
            if let Some(kind) = attr {
                path.push(name.into());
                out.push(Target { row: row as u32, kind, name: name.into(), path });
            } else if name == "main" && depth == 0 && binary {
                out.push(Target { row: row as u32, kind: Kind::Main, name: "main".into(), path: Vec::new() });
            }
            attr = None;
            cfg_test = false;
        } else if let Some(name) = body.strip_prefix("mod ").and_then(ident).filter(|_| body.contains('{')) {
            let mut path = prefix.clone();
            path.extend(mods.iter().map(|m| m.0.clone()));
            path.push(name.into());
            if cfg_test || name == "tests" {
                out.push(Target { row: row as u32, kind: Kind::Suite, name: name.into(), path });
            }
            mods.push((name.into(), depth));
            attr = None;
            cfg_test = false;
        } else if let Some(ty) = impl_type(body).or_else(|| body.strip_prefix("trait ").and_then(ident).map(Into::into))
        {
            opening = Some(ty);
            attr = None;
            cfg_test = false;
        } else if !t.is_empty() && !t.starts_with("#[") && !t.starts_with("//") {
            attr = None;
            cfg_test = false;
        }
        for c in line.chars() {
            match c {
                '{' => {
                    if let Some(ty) = opening.take() {
                        containers.push((ty, depth));
                    }
                    depth += 1;
                }
                '}' => {
                    depth -= 1;
                    while mods.last().is_some_and(|m| m.1 >= depth) {
                        mods.pop();
                    }
                    while containers.last().is_some_and(|m| m.1 >= depth) {
                        containers.pop();
                    }
                }
                ';' => opening = None,
                _ => {}
            }
        }
    }
    out
}

/// Go: tests, benchmarks, fuzz targets, examples and their subtests in `_test.go` files, `main`, and
/// `//go:generate` directives.
fn go(text: &str, rel: &str) -> Vec<Target> {
    let test_file = rel.ends_with("_test.go");
    crate::gotargets::targets(text).into_iter().filter(|t| t.kind != Kind::Test || test_file).collect()
}

fn indent_of(line: &str) -> usize {
    line.chars().take_while(|c| c.is_whitespace()).map(|c| if c == '\t' { 4 } else { 1 }).sum()
}

fn js_is_test_file(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let stem = ["test", "spec", "cy"].iter().any(|k| {
        name.split('.').rev().nth(1) == Some(*k)
            && matches!(name.rsplit('.').next(), Some("js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts"))
    });
    stem || rel.starts_with("__tests__/") || rel.contains("/__tests__/")
}

/// A file in a `test/` or `spec/` folder: where `node --test` and Mocha (`test/`) and Jasmine (`spec/`) look for tests
/// whatever a file's name. Files there without test calls have no targets.
fn in_test_folder(rel: &str) -> bool {
    let mut folders = rel.split('/').rev().skip(1);
    folders.any(|f| matches!(f, "test" | "spec"))
}

/// `describe('name'`, `it.only("name"`, `test.each([..])('name'` and the rest of web's `JS_RE`: (suite?, name).
fn js_call(t: &str) -> Option<(bool, String)> {
    let end = t.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.' || c == '$')).unwrap_or(t.len());
    let (word, mut rest) = t.split_at(end);
    let mut parts = word.split('.');
    let head = parts.next()?;
    let (head, suite) = if head == "test" && word.starts_with("test.describe") {
        parts.next();
        ("test.describe", true)
    } else {
        let base = head.strip_prefix(['f', 'x']).filter(|b| matches!(*b, "describe" | "it")).unwrap_or(head);
        if !matches!(base, "describe" | "suite" | "context" | "test" | "it" | "specify") {
            return None;
        }
        (head, matches!(base, "describe" | "suite" | "context"))
    };
    let _ = head;
    for m in parts {
        if m == "each" {
            let r = rest.trim_start();
            let r = r.strip_prefix('(').map(|r| (r, ')')).or_else(|| r.strip_prefix('`').map(|r| (r, '`')))?;
            rest = &r.0[r.0.find(r.1)? + 1..];
            rest = rest.trim_start();
            continue;
        }
        if !matches!(
            m,
            "only"
                | "skip"
                | "todo"
                | "concurrent"
                | "failing"
                | "sequential"
                | "fixme"
                | "fail"
                | "serial"
                | "parallel"
        ) {
            return None;
        }
    }
    let rest = rest.trim_start().strip_prefix('(')?.trim_start();
    let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"' | '`'))?;
    let mut name = String::new();
    let mut chars = rest[1..].chars();
    loop {
        match chars.next()? {
            '\\' => name.push(chars.next()?),
            c if c == quote => break,
            c => name.push(c),
        }
    }
    Some((suite, name))
}

fn js(text: &str) -> Vec<Target> {
    let mut out = Vec::new();
    let mut stack: Vec<(usize, String)> = Vec::new();
    for (row, line) in text.lines().enumerate() {
        let Some((suite, name)) = js_call(line.trim_start()) else { continue };
        let indent = indent_of(line);
        while stack.last().is_some_and(|s| s.0 >= indent) {
            stack.pop();
        }
        let mut path: Vec<String> = stack.iter().map(|s| s.1.clone()).collect();
        path.push(name.clone());
        let kind = if suite { Kind::Suite } else { Kind::Test };
        out.push(Target { row: row as u32, kind, name: path.join(" > "), path });
        if suite {
            stack.push((indent, name));
        }
    }
    out
}

fn php(text: &str) -> Vec<Target> {
    let (mut out, mut class, mut marked) = (Vec::new(), None::<String>, false);
    for (row, line) in text.lines().enumerate() {
        let row = row as u32;
        let t = strip(line.trim(), &["final", "abstract", "readonly"]);
        if let Some(name) = t.strip_prefix("class ").and_then(ident) {
            let parent = t.split_once(" extends ").and_then(|(_, p)| ident(p.trim_start_matches('\\')));
            let test =
                name.ends_with("Test") || name.ends_with("TestCase") || parent.is_some_and(|p| p.ends_with("TestCase"));
            class = (test && !line.trim_start().starts_with("abstract")).then(|| name.to_owned());
            if let Some(c) = &class {
                out.push(Target { row, kind: Kind::Suite, name: c.clone(), path: vec![c.clone()] });
            }
            marked = false;
            continue;
        }
        let Some(c) = &class else { continue };
        if line.contains("#[Test") || line.contains("#[PHPUnit\\Framework\\Attributes\\Test") || line.contains("@test")
        {
            marked = true;
            continue;
        }
        let method = line
            .trim_start()
            .strip_prefix("public ")
            .map(|r| r.trim_start().strip_prefix("static ").unwrap_or(r.trim_start()));
        let name = method.and_then(|m| m.strip_prefix("function ")).and_then(ident);
        if let Some(n) = name.filter(|n| marked || n.starts_with("test")) {
            out.push(Target { row, kind: Kind::Test, name: format!("{c}::{n}"), path: vec![c.clone(), n.into()] });
        }
        if name.is_some() || ["public", "private", "protected"].iter().any(|w| line.trim_start().starts_with(w)) {
            marked = false;
        }
    }
    out
}

/// The value of a Ruby string literal or the name of a constant, the way RSpec turns a `describe` argument into a
/// description; `None` for anything else (a hash, a variable, an interpolation).
fn rspec_arg(arg: &str) -> Option<String> {
    let arg = arg.trim();
    if let Some(q) = arg.chars().next().filter(|c| *c == '"' || *c == '\'') {
        let body = arg[1..].strip_suffix(q)?;
        if q == '"' && body.contains("#{") {
            return None;
        }
        let mut out = String::new();
        let mut chars = body.chars();
        while let Some(c) = chars.next() {
            match (c, q) {
                ('\\', _) => out.extend(chars.next()),
                _ => out.push(c),
            }
        }
        return Some(out);
    }
    let constant = arg.starts_with(|c: char| c.is_ascii_uppercase())
        && arg.chars().all(|c| c.is_alphanumeric() || c == '_' || c == ':');
    constant.then(|| arg.to_owned())
}

/// The arguments of a call up to its block (`do` or `{`), split at the commas outside strings and brackets.
fn call_args(rest: &str) -> Vec<String> {
    let (mut args, mut current, mut depth, mut quote) = (Vec::new(), String::new(), 0i32, None::<char>);
    let mut chars = rest.trim_start().strip_prefix('(').map_or(rest.trim_start(), |r| r).chars().peekable();
    let mut escaped = false;
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            current.push(c);
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, c) if c == q => quote = None,
                _ => {}
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                current.push(c);
            }
            '(' | '[' => {
                depth += 1;
                current.push(c);
            }
            ')' | ']' if depth == 0 => break,
            ')' | ']' => {
                depth -= 1;
                current.push(c);
            }
            '{' if depth == 0 => break,
            ',' if depth == 0 => args.push(std::mem::take(&mut current)),
            '#' if depth == 0 => break,
            c => current.push(c),
        }
        if depth == 0
            && (current.ends_with(" do") || current == "do")
            && chars.peek().is_none_or(|c| c.is_whitespace() || *c == '|')
        {
            current.truncate(current.len() - 2);
            break;
        }
    }
    args.push(current);
    args.into_iter().map(|a| a.trim().to_owned()).filter(|a| !a.is_empty()).collect()
}

/// RSpec example groups (`describe`, `context`, `feature`) and examples (`it`, `specify`, `example`, `scenario`, and
/// their `x`/`f` forms), named as RSpec names them in its results.
fn rspec(text: &str) -> Vec<Target> {
    const GROUPS: [&str; 10] = [
        "describe",
        "context",
        "feature",
        "example_group",
        "xdescribe",
        "xcontext",
        "xfeature",
        "fdescribe",
        "fcontext",
        "ffeature",
    ];
    const EXAMPLES: [&str; 11] = [
        "it",
        "specify",
        "example",
        "scenario",
        "xit",
        "xspecify",
        "xexample",
        "xscenario",
        "fit",
        "fspecify",
        "fexample",
    ];
    let mut groups: Vec<(usize, String)> = Vec::new();
    let mut out = Vec::new();
    for (row, line) in text.lines().enumerate() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let indent = indent_of(line);
        while groups.last().is_some_and(|g| g.0 >= indent) {
            groups.pop();
        }
        let t = t.strip_prefix("RSpec.").or_else(|| t.strip_prefix("::RSpec.")).unwrap_or(t);
        let word: String = t.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        let rest = &t[word.len()..];
        if !(rest.is_empty() || rest.starts_with([' ', '(', '{'])) {
            continue;
        }
        let block = rest.contains(" do") || rest.trim_end().ends_with("do") || rest.contains('{');
        if GROUPS.contains(&word.as_str()) && block {
            let parts: Vec<String> = call_args(rest).iter().map_while(|a| rspec_arg(a)).collect();
            if groups.is_empty() && parts.is_empty() {
                continue;
            }
            groups.push((indent, parts.join(" ")));
            let path: Vec<String> = groups.iter().map(|g| g.1.clone()).collect();
            out.push(Target {
                row: row as u32,
                kind: Kind::Suite,
                name: crate::testtree::rspec_description(&path),
                path,
            });
        } else if EXAMPLES.contains(&word.as_str()) && block && !groups.is_empty() {
            let description = call_args(rest).first().and_then(|a| rspec_arg(a));
            let mut path: Vec<String> = groups.iter().map(|g| g.1.clone()).collect();
            // An example without a description is named by RSpec after it has run: the line identifies it.
            path.push(description.unwrap_or_else(|| format!("example at line {}", row + 1)));
            out.push(Target {
                row: row as u32,
                kind: Kind::Test,
                name: crate::testtree::rspec_description(&path),
                path,
            });
        }
    }
    out
}

/// A Rakefile or `.rake` file.
fn is_rake_file(rel: &str) -> bool {
    let name = Path::new(rel).file_name().and_then(|n| n.to_str()).unwrap_or("");
    matches!(name, "Rakefile" | "rakefile" | "Rakefile.rb") || name.ends_with(".rake")
}

/// The tasks a Rakefile or `.rake` file declares, qualified by their `namespace` blocks (as `ide-run`'s
/// detection names them): `task :name`, `task name: deps`, `task "name"`, and the tasks of `Rake::TestTask`
/// and `RSpec::Core::RakeTask`. The path is `["rake", task]`.
fn rake(text: &str) -> Vec<Target> {
    fn name_of(rest: &str) -> Option<String> {
        let rest = rest.trim_start().trim_start_matches('(').trim_start();
        let name: String = if let Some(r) = rest.strip_prefix(':') {
            r.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect()
        } else if let Some(r) = rest.strip_prefix(['"', '\'']) {
            r.split(['"', '\'']).next()?.to_owned()
        } else {
            let n: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            if !rest[n.len()..].starts_with(':') {
                return None;
            }
            n
        };
        (!name.is_empty()).then_some(name)
    }
    let mut namespaces: Vec<(usize, String)> = Vec::new();
    let mut out: Vec<Target> = Vec::new();
    for (row, line) in text.lines().enumerate() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let indent = indent_of(line);
        while namespaces.last().is_some_and(|(i, _)| *i >= indent) {
            namespaces.pop();
        }
        if let Some(ns) = t.strip_prefix("namespace").and_then(name_of) {
            namespaces.push((indent, ns));
            continue;
        }
        let task = if let Some(rest) = t.strip_prefix("task ").or_else(|| t.strip_prefix("task(")) {
            name_of(rest)
        } else if let Some((_, rest)) =
            t.split_once("Rake::TestTask.new").or_else(|| t.split_once("RSpec::Core::RakeTask.new"))
        {
            Some(name_of(rest).unwrap_or_else(|| if t.contains("RSpec") { "spec".into() } else { "test".into() }))
        } else {
            None
        };
        let Some(task) = task else { continue };
        let full = namespaces.iter().map(|(_, n)| n.as_str()).chain([task.as_str()]).collect::<Vec<_>>().join(":");
        if !out.iter().any(|t| t.name == full) {
            out.push(Target { row: row as u32, kind: Kind::Main, name: full.clone(), path: vec!["rake".into(), full] });
        }
    }
    out
}

fn is_rake_target(t: &Target) -> bool {
    t.kind == Kind::Main && t.path.first().is_some_and(|p| p == "rake")
}

/// `#!/usr/bin/env ruby`, `#!/usr/bin/ruby -w` on the first line.
fn ruby_shebang(text: &str) -> bool {
    text.lines().next().is_some_and(|l| {
        l.starts_with("#!")
            && l.split(|c: char| c.is_whitespace() || c == '/').any(|w| w == "ruby" || w.starts_with("ruby3"))
    })
}

/// How a Ruby target runs (web `targetConfig` with the detected `rake test` or Minitest configuration): through the
/// project's `rake test` when its Rakefile has a test task, else `ruby -Ilib -Itest`, both through Bundler with a
/// Gemfile. Minitest's `--name=` names one test exactly, a class or a module by a pattern.
fn ruby_config(target: &Target, file: &Path, rel: &str) -> Option<(&'static str, String, Vec<String>, bool, PathBuf)> {
    let root = if Path::new(rel).is_absolute() {
        let marked =
            |d: &&Path| ["Gemfile", "Rakefile", "gems.rb", ".ruby-version"].iter().any(|m| d.join(m).is_file());
        file.parent()?.ancestors().find(marked).or(file.parent())?
    } else {
        file.ancestors().nth(Path::new(rel).components().count())?
    };
    let rel = file.strip_prefix(root).ok()?.to_string_lossy().into_owned();
    let bundle = root.join("Gemfile").is_file() || root.join("gems.rb").is_file();
    let tool = |name: &str, args: Vec<String>| -> (String, Vec<String>) {
        if bundle {
            ("bundle".into(), ["exec".to_owned(), name.to_owned()].into_iter().chain(args).collect())
        } else {
            (name.into(), args)
        }
    };
    if is_rake_target(target) {
        let task = target.path.get(1)?.clone();
        let test = ["test", "spec"].iter().any(|t| task == *t || task.ends_with(&format!(":{t}")));
        let (command, args) = tool("rake", vec![task]);
        return Some(("rake", command, args, test, root.to_path_buf()));
    }
    if target.kind == Kind::Main {
        let (command, args) = tool("ruby", vec![rel]);
        return Some(("ruby", command, args, false, root.to_path_buf()));
    }
    if rel.ends_with("_spec.rb") {
        let (command, args) = tool("rspec", vec![format!("{rel}:{}", target.row + 1)]);
        return Some(("rspec", command, args, true, root.to_path_buf()));
    }
    let full = target.path.first()?;
    let module = || {
        let last = full.rsplit("::").next().unwrap_or(full);
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let declares = |word: &str| {
            text.lines().any(|l| {
                l.trim_start()
                    .strip_prefix(word)
                    .and_then(|r| {
                        r.trim_start().strip_prefix(full.as_str()).or_else(|| r.trim_start().strip_prefix(last))
                    })
                    .is_some_and(|r| !r.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
            })
        };
        declares("module ") && !declares("class ")
    };
    let pattern = match target.kind {
        Kind::Test => format!("{full}#{}", target.path.get(1)?),
        _ if module() => format!("/^{full}::/"),
        _ => format!("/^{full}#/"),
    };
    let rake_test = ["Rakefile", "rakefile", "Rakefile.rb"].iter().any(|r| {
        std::fs::read_to_string(root.join(r)).is_ok_and(|t| {
            t.lines().any(|l| {
                let l = l.trim();
                l.starts_with("Rake::TestTask.new")
                    && (!l.contains(':') || l.contains("(:test)") || l.contains(":test)") || l.contains("(:test,"))
            })
        })
    });
    let under_test = rel.starts_with("test/") || rel.starts_with("test\\");
    let (kind, (command, args)) = if rake_test && under_test {
        ("rake", tool("rake", vec!["test".into(), format!("TEST={rel}"), format!("TESTOPTS=--name={pattern}")]))
    } else {
        let mut args: Vec<String> =
            ["lib", "test"].iter().filter(|d| root.join(d).is_dir()).map(|d| format!("-I{d}")).collect();
        args.extend([rel, format!("--name={pattern}")]);
        ("ruby", tool("ruby", args))
    };
    Some((kind, command, args, true, root.to_path_buf()))
}

fn ruby(text: &str) -> Vec<Target> {
    struct Frame {
        indent: usize,
        name: String,
        test: bool,
        at: usize,
        has: bool,
    }
    let (mut frames, mut out): (Vec<Frame>, Vec<(Target, Option<usize>)>) = (Vec::new(), Vec::new());
    for (row, line) in text.lines().enumerate() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let indent = indent_of(line);
        while frames.last().is_some_and(|f| f.indent >= indent) {
            frames.pop();
        }
        let decl =
            t.strip_prefix("class ").map(|r| (true, r)).or_else(|| t.strip_prefix("module ").map(|r| (false, r)));
        if let Some((is_class, rest)) = decl.filter(|(_, r)| r.starts_with(|c: char| c.is_ascii_uppercase())) {
            let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_' || *c == ':').collect();
            let sup = rest.split_once('<').map(|(_, s)| s.trim().trim_end_matches(';').to_owned()).unwrap_or_default();
            let last = name.rsplit("::").next().unwrap_or(&name);
            let test = is_class
                && (sup.ends_with("Test")
                    || sup.ends_with("TestCase")
                    || sup.ends_with("Spec")
                    || last.ends_with("Test")
                    || last.ends_with("Tests")
                    || last.ends_with("TestCase"));
            frames.push(Frame { indent, name, test, at: row, has: false });
            let full = frames.iter().map(|f| f.name.clone()).collect::<Vec<_>>().join("::");
            out.push((
                Target { row: row as u32, kind: Kind::Suite, name: full.clone(), path: vec![full] },
                Some(frames.len() - 1),
            ));
            continue;
        }
        if !frames.last().is_some_and(|f| f.test) {
            continue;
        }
        let method = t.strip_prefix("def test_").map(|r| {
            format!(
                "test_{}",
                r.chars().take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '?' | '!')).collect::<String>()
            )
        });
        if let Some(m) = method {
            frames.iter_mut().for_each(|f| f.has = true);
            let full = frames.iter().map(|f| f.name.clone()).collect::<Vec<_>>().join("::");
            out.push((
                Target { row: row as u32, kind: Kind::Test, name: format!("{full}#{m}"), path: vec![full, m] },
                None,
            ));
        }
    }
    let _ = frames.iter().map(|f| f.at).count();
    let has: Vec<bool> = {
        let mut flags = vec![false; out.len()];
        for (i, (t, _)) in out.iter().enumerate() {
            if t.kind == Kind::Suite {
                flags[i] = out[i + 1..].iter().any(|(n, _)| n.kind == Kind::Test && n.path[0].starts_with(&t.name));
            }
        }
        flags
    };
    out.into_iter().zip(has).filter(|((t, _), h)| t.kind != Kind::Suite || *h).map(|((t, _), _)| t).collect()
}

/// Java and Kotlin: `@Test` methods, `main`, and their class as the suite; the class name carries the package.
fn jvm(text: &str, kotlin: bool) -> Vec<Target> {
    let package =
        text.lines().find_map(|l| l.trim().strip_prefix("package ")).map(|p| p.trim_end_matches(';').trim().to_owned());
    let qualify = |c: &str| package.as_ref().map_or_else(|| c.to_owned(), |p| format!("{p}.{c}"));
    let (mut out, mut class, mut pending) = (Vec::new(), None::<(String, u32)>, false);
    let mut suite_at = None;
    for (row, raw) in text.lines().enumerate() {
        let line = code_only(raw);
        let t = line.trim();
        let row = row as u32;
        if ["@Test", "@ParameterizedTest", "@RepeatedTest", "@TestFactory", "@org.junit.Test"]
            .iter()
            .any(|a| t.starts_with(a))
        {
            pending = true;
            if !(t.contains("void ") || t.contains("fun ")) {
                continue;
            }
        }
        let decl = strip(
            t,
            &["public", "private", "protected", "internal", "abstract", "final", "open", "static", "data", "sealed"],
        );
        if let Some(name) = decl.strip_prefix("class ").or_else(|| decl.strip_prefix("object ")).and_then(ident) {
            if class.is_none() {
                class = Some((qualify(name), row));
            }
            continue;
        }
        let method = if kotlin {
            t.split_once("fun ").and_then(|(_, r)| ident(r.trim_start_matches('`')))
        } else {
            t.split_once("void ").and_then(|(_, r)| ident(r))
        };
        if let Some(m) = method {
            if pending {
                let (c, at) = class.clone().unwrap_or_default();
                suite_at.get_or_insert((c.clone(), at));
                let simple = c.rsplit('.').next().unwrap_or(&c).to_owned();
                out.push(Target { row, kind: Kind::Test, name: format!("{simple}.{m}"), path: vec![c, m.into()] });
            } else if m == "main" && (kotlin && t.starts_with("fun main") || t.contains("static void main")) {
                let c = class.clone().map_or_else(String::new, |c| c.0);
                // A Kotlin `main` outside a class belongs to the file's `<File>Kt` class.
                let top_level = kotlin && !raw.starts_with([' ', '\t']);
                let path =
                    if top_level { vec![package.clone().unwrap_or_default(), "top-level".into()] } else { vec![c] };
                out.push(Target { row, kind: Kind::Main, name: "main".into(), path });
            }
            pending = false;
        } else if !t.is_empty() && !t.starts_with('@') && !t.starts_with("//") {
            pending = false;
        }
    }
    if let Some((c, at)) = suite_at {
        let simple = c.rsplit('.').next().unwrap_or(&c).to_owned();
        out.insert(0, Target { row: at, kind: Kind::Suite, name: simple, path: vec![c] });
        out.sort_by_key(|t| t.row);
    }
    out
}

const KOTEST_STYLES: [&str; 4] = ["FunSpec", "StringSpec", "DescribeSpec", "BehaviorSpec"];

/// The builder calls that name a test or a container in a Kotest spec style.
fn kotest_calls(style: &str) -> &'static [&'static str] {
    match style {
        "FunSpec" => &["test", "context"],
        "DescribeSpec" => &["describe", "context", "it"],
        "BehaviorSpec" => &["Given", "given", "When", "`when`", "Then", "then", "And", "and", "Context", "context"],
        _ => &[],
    }
}

/// The first string literal of `s` when it is plain text (no template); `s` starts at its quote.
fn literal(s: &str) -> Option<(String, &str)> {
    let mut out = String::new();
    let mut chars = s.strip_prefix('"')?.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Some((out, &s[i + 2..])),
            '$' => return None,
            '\\' => out.push(match chars.next()?.1 {
                'n' => '\n',
                't' => '\t',
                c => c,
            }),
            c => out.push(c),
        }
    }
    None
}

/// The test a line of a Kotest spec names: `test("x")`, `describe("x")`, `Given("x")`, a StringSpec `"x" {`.
fn kotest_name(t: &str, style: &str) -> Option<String> {
    if style == "StringSpec" {
        let (name, rest) = literal(t)?;
        let rest = rest.trim_start();
        return (rest.starts_with('{') || rest.starts_with(".config(")).then_some(name);
    }
    let call =
        kotest_calls(style).iter().find(|c| t.strip_prefix(**c).is_some_and(|r| r.trim_start().starts_with('(')))?;
    let (name, _) = literal(t[call.len()..].trim_start()[1..].trim_start())?;
    Some(name)
}

/// The row a line of a `withData(…)` call names: a string, or the key of a `"key" to value` pair.
fn data_row(t: &str) -> Option<String> {
    let (name, rest) = literal(t)?;
    let rest = rest.trim_start();
    (rest.is_empty() || rest.starts_with(',') || rest.starts_with(')') || rest.starts_with("to ")).then_some(name)
}

/// Kotest specs (FunSpec, StringSpec, DescribeSpec, BehaviorSpec): the spec as the suite, then its containers and
/// tests by name, nested ones under their containers (`[spec, outer, …, test]`), and the literal rows of
/// `withData`.
fn kotest(text: &str) -> Vec<Target> {
    static SPEC: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"^\s*(?:(?:public|internal|private|open|abstract)\s+)*class\s+(\w+)\s*(?:\([^)]*\))?\s*:\s*(?:io\.kotest\.core\.spec\.style\.)?(\w+)\b",
        )
        .unwrap()
    });
    let package =
        text.lines().find_map(|l| l.trim().strip_prefix("package ")).map(|p| p.trim_end_matches(';').trim().to_owned());
    let mut out: Vec<Target> = Vec::new();
    // The spec: its class, style and the depth its body closes at; the open containers: (depth, name, target).
    let mut spec: Option<(String, &str, i32)> = None;
    let mut open: Vec<(i32, String, usize)> = Vec::new();
    let (mut depth, mut rows) = (0i32, None::<i32>);
    for (row, raw) in text.lines().enumerate() {
        let row = row as u32;
        let code = code_only(raw);
        let t = raw.trim();
        let before = depth;
        let parens = code.matches('(').count() as i32 - code.matches(')').count() as i32;
        depth += code.matches('{').count() as i32 - code.matches('}').count() as i32;
        open.retain(|o| o.0 <= before);
        if spec.as_ref().is_some_and(|s| before <= s.2) {
            spec = None;
        }
        if let Some(m) = SPEC.captures(raw).filter(|m| KOTEST_STYLES.contains(&&m[2])) {
            let class = package.as_ref().map_or_else(|| m[1].to_owned(), |p| format!("{p}.{}", &m[1]));
            out.push(Target { row, kind: Kind::Suite, name: m[1].to_owned(), path: vec![class.clone()] });
            let style = KOTEST_STYLES.iter().copied().find(|s| *s == &m[2]).unwrap_or_default();
            spec = Some((class, style, before));
            open.clear();
            continue;
        }
        let Some((class, style, _)) = spec.clone() else { continue };
        if let Some(inside) = rows.as_mut() {
            *inside += parens;
            if *inside <= 0 {
                rows = None;
            }
            if let Some(name) = data_row(t) {
                out.push(target_under(&class, &open, name, row));
            }
            continue;
        }
        if t.starts_with("withData(") && parens > 0 {
            rows = Some(parens);
            continue;
        }
        let Some(name) = kotest_name(t, style) else { continue };
        if let Some(parent) = open.last() {
            out[parent.2].kind = Kind::Suite;
        }
        out.push(target_under(&class, &open, name.clone(), row));
        if depth > before {
            open.push((depth, name, out.len() - 1));
        }
    }
    out
}

fn target_under(class: &str, open: &[(i32, String, usize)], name: String, row: u32) -> Target {
    let simple = class.rsplit('.').next().unwrap_or(class);
    let names: Vec<String> = open.iter().map(|o| o.1.clone()).chain([name]).collect();
    Target {
        row,
        kind: Kind::Test,
        name: format!("{simple} > {}", names.join(" > ")),
        path: std::iter::once(class.to_owned()).chain(names).collect(),
    }
}

/// The `kotest_filter_tests` pattern that runs the test at `names` (outer containers first) and everything in it.
/// Kotest matches the whole test path (`outer -- inner`) and every container on the way, and reads `*` as any text
/// and `,` as a separator.
pub fn kotest_filter(names: &[String]) -> String {
    let escape = |n: &str| {
        n.chars()
            .map(|c| match c {
                '*' | ',' => ".".to_owned(),
                c if "\\.+?^$(){}[]|".contains(c) => format!("\\{c}"),
                c => c.to_string(),
            })
            .collect::<String>()
    };
    let mut names = names.iter().rev();
    let Some(last) = names.next() else { return String::new() };
    names.fold(format!("{}( -- *)?", escape(last)), |inner, n| format!("{}( -- {inner})?", escape(n)))
}

fn csharp(text: &str) -> Vec<Target> {
    let ns = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("namespace "))
        .map(|n| n.trim_end_matches([';', '{', ' ']).to_owned());
    let (mut out, mut class, mut test) = (Vec::new(), None::<String>, false);
    for (row, raw) in text.lines().enumerate() {
        let line = code_only(raw);
        let t = line.trim();
        let row = row as u32;
        let words =
            strip(t, &["public", "internal", "private", "protected", "static", "sealed", "abstract", "partial"]);
        if let Some(name) = ["class ", "record ", "struct "].iter().find_map(|k| words.strip_prefix(k)).and_then(ident)
        {
            class = Some(ns.iter().cloned().chain([name.to_owned()]).collect::<Vec<_>>().join("."));
            test = false;
            continue;
        }
        if t.starts_with('[') {
            test |= ["Fact", "Theory", "Test", "TestCase", "TestCaseSource", "TestMethod", "DataTestMethod"]
                .iter()
                .any(|a| t.trim_start_matches('[').starts_with(a));
            continue;
        }
        let Some(c) = &class else { continue };
        if let Some(m) =
            words.find('(').and_then(|i| words[..i].split_whitespace().last()).filter(|_| test && !t.is_empty())
        {
            if !out.iter().any(|x: &Target| x.kind == Kind::Suite && x.path[0] == *c) {
                out.push(Target {
                    row,
                    kind: Kind::Suite,
                    name: c.rsplit('.').next().unwrap_or(c).into(),
                    path: vec![c.clone()],
                });
            }
            out.push(Target { row, kind: Kind::Test, name: m.into(), path: vec![c.clone(), m.into()] });
            test = false;
        } else if !t.is_empty() {
            test = false;
        }
    }
    out
}

fn cpp(text: &str) -> Vec<Target> {
    let mut out: Vec<Target> = text
        .lines()
        .enumerate()
        .filter(|(_, l)| is_c_main(l))
        .map(|(row, _)| Target { row: row as u32, kind: Kind::Main, name: "main".into(), path: Vec::new() })
        .collect();
    out.extend(crate::cpptests::declarations(text).into_iter().map(|t| Target {
        row: t.line,
        kind: Kind::Test,
        name: t.path.join("."),
        path: t.path,
    }));
    out.sort_by_key(|t| t.row);
    out
}

/// `int main(` / `void main(` at the start of a line (web: `standaloneTargets`).
fn is_c_main(line: &str) -> bool {
    let t = line.trim_start();
    let Some(after) = t.strip_prefix("int").or_else(|| t.strip_prefix("void")) else { return false };
    let rest = after.trim_start();
    rest.len() < after.len() && rest.strip_prefix("main").is_some_and(|r| r.trim_start().starts_with('('))
}

/// A C or C++ source file, whose targets run through the CMake target that builds it.
pub fn is_native(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()), Some("c" | "cc" | "cpp" | "cxx" | "c++"))
}

/// Whether a CMake target's `cmakeSources` (canonical absolute paths, one per line) list `file`.
fn builds(config: &RunConfig, file: &Path, canonical: &Option<std::path::PathBuf>) -> bool {
    let Some(sources) = config.extras.params.get("cmakeSources") else { return false };
    let file = file.to_string_lossy().replace('\\', "/");
    let canonical = canonical.as_ref().map(|c| c.to_string_lossy().replace('\\', "/"));
    sources.lines().any(|s| s == file || canonical.as_deref() == Some(s))
}

/// The CMake target that runs a C / C++ `kind` of `file` (web: `cmakeTargets`, `cppTestExecutable`): for a test, the
/// GoogleTest, Catch2 or doctest executable built from it; for `main`, its application.
pub fn native_owner<'a>(kind: Kind, file: &Path, configs: &'a [RunConfig]) -> Option<&'a RunConfig> {
    let canonical = file.canonicalize().ok().filter(|c| c != file);
    let mut owners = configs.iter().filter(|c| builds(c, file, &canonical));
    match kind {
        Kind::Test => owners.find(|c| {
            c.extras
                .test_runner
                .as_deref()
                .and_then(crate::cpptests::CppFramework::from_runner)
                .is_some_and(|f| f != crate::cpptests::CppFramework::Ctest)
        }),
        _ => {
            let owners: Vec<&RunConfig> = owners.collect();
            owners.iter().find(|c| !c.is_test).or(owners.first()).copied()
        }
    }
}

/// The configuration that runs a C / C++ target (web: `cppTestProduction`): the CMake target, for a test with its
/// framework's filter for the declaration on `line`.
pub fn native_config(target: &Target, file: &Path, rel: &str, line: &str, configs: &[RunConfig]) -> Option<RunConfig> {
    let owner = native_owner(target.kind, file, configs)?;
    if target.kind != Kind::Test {
        return Some(owner.clone());
    }
    let framework = crate::cpptests::CppFramework::from_runner(owner.extras.test_runner.as_deref()?)?;
    let test = crate::cpptests::declarations(line).into_iter().next()?;
    let mut config = owner.clone();
    config.id = format!("context:target:{}:{rel}:{}", owner.id, test.path.join("/"));
    config.name = target.name.clone();
    config.args.extend(crate::cpptests::filter(framework, &test));
    config.detected = true;
    Some(config)
}

/// The configuration that runs the `main` of a C or C++ file no CMake target builds (web: `compiled`): the file is
/// compiled on its own into the run cache by a before launch step, so Debug launches the same binary.
pub fn single_file_config(file: &Path, rel: &str) -> Option<RunConfig> {
    let c = file.extension().and_then(|e| e.to_str()) == Some("c");
    let tools: &[&str] = if c { &["clang", "gcc", "cc"] } else { &["clang++", "g++", "c++"] };
    let search = ide_core::tool_path::search_path();
    let compiler =
        tools.iter().copied().find(|t| ide_core::process::find_executable(t, &search).is_some()).unwrap_or(tools[2]);
    let params = [
        ("file", file.to_string_lossy().into_owned()),
        ("compiler", compiler.to_owned()),
        ("flags", if c { "" } else { "-std=c++17" }.to_owned()),
    ];
    let config = RunConfig {
        id: format!("context:file:{rel}"),
        name: file.file_name()?.to_string_lossy().into_owned(),
        kind: "cc".into(),
        command: String::new(),
        args: Vec::new(),
        cwd: Some(file.parent()?.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: Some("lldb-dap".into()),
        allow_parallel: false,
        extras: Default::default(),
    };
    let ty = crate::runtypes::type_for("cc")?;
    Some(ty.apply(config, params.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect()))
}

fn is_package_json(rel: &str) -> bool {
    rel.rsplit(['/', '\\']).next() == Some("package.json")
}

/// The scripts of a `package.json`: (row of the key, script name), read from the text so the rows are the editor's.
pub fn package_scripts(text: &str) -> Vec<(u32, String)> {
    enum Open {
        Object { key_next: bool, scripts: bool },
        Array,
    }
    let mut out = Vec::new();
    let mut stack: Vec<Open> = Vec::new();
    let (mut row, mut key, mut scripts_next) = (0u32, None::<(u32, String)>, false);
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\n' => row += 1,
            '"' => {
                let (start, mut s) = (row, String::new());
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => s.extend(chars.next()),
                        '"' => break,
                        '\n' => row += 1,
                        c => s.push(c),
                    }
                }
                if let Some(Open::Object { key_next: true, .. }) = stack.last() {
                    key = Some((start, s));
                }
            }
            ':' => {
                if let (Some((at, name)), Some(Open::Object { key_next, scripts })) = (key.take(), stack.last_mut()) {
                    *key_next = false;
                    if *scripts {
                        out.push((at, name.clone()));
                    }
                    scripts_next = stack.len() == 1 && name == "scripts";
                }
            }
            '{' => stack.push(Open::Object { key_next: true, scripts: std::mem::take(&mut scripts_next) }),
            '[' => {
                scripts_next = false;
                stack.push(Open::Array);
            }
            '}' | ']' => {
                stack.pop();
            }
            ',' => {
                scripts_next = false;
                if let Some(Open::Object { key_next, .. }) = stack.last_mut() {
                    *key_next = true;
                }
            }
            _ => {}
        }
    }
    out
}

/// Whether run icons are looked for in files like `path`; also scripts without an extension in `bin/` or `exe/`
/// (a Ruby shebang gives them a Run icon).
pub fn has_language(path: &Path) -> bool {
    let name = path.to_string_lossy();
    if is_rake_file(&name) || is_package_json(&name) || is_native(path) {
        return true;
    }
    if path.extension().is_none() {
        return path.parent().and_then(|d| d.file_name()).is_some_and(|d| d == "bin" || d == "exe");
    }
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some(
            "rs" | "go"
                | "py"
                | "js"
                | "jsx"
                | "ts"
                | "tsx"
                | "mjs"
                | "cjs"
                | "mts"
                | "cts"
                | "php"
                | "rb"
                | "java"
                | "kt"
                | "kts"
                | "cs"
                | "http"
                | "rest"
                | "swift"
        )
    )
}

/// One play icon per request of an `.http` file, on its request line.
fn http(text: &str) -> Vec<Target> {
    ide_http::parse::requests(text)
        .into_iter()
        .map(|r| Target {
            row: r.line,
            kind: Kind::Http,
            name: r.name.unwrap_or_else(|| format!("{} {}", r.method, r.url)),
            path: Vec::new(),
        })
        .collect()
}

/// The targets of `text`, a file at `rel` (relative to the project); empty for languages without any.
pub fn find(rel: &str, text: &str) -> Vec<Target> {
    if text.len() > MAX_SCAN {
        return Vec::new();
    }
    if is_rake_file(rel) {
        return rake(text);
    }
    if is_package_json(rel) {
        return package_scripts(text)
            .into_iter()
            .map(|(row, name)| Target { row, kind: Kind::Script, name, path: Vec::new() })
            .collect();
    }
    match Path::new(rel).extension().and_then(|e| e.to_str()) {
        Some("rs") => rust(text, rel),
        Some("go") => go(text, rel),
        Some("py") => crate::python::targets(text),
        Some("js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts") if js_is_test_file(rel) || in_test_folder(rel) => {
            js(text)
        }
        Some("php") if rel.ends_with("Test.php") || rel.starts_with("test") || rel.contains("/test") => php(text),
        Some("rb") if rel.ends_with("_spec.rb") => rspec(text),
        Some("rb")
            if rel.ends_with("_test.rb")
                || rel.contains("test_")
                || rel.starts_with("test")
                || rel.contains("/test") =>
        {
            ruby(text)
        }
        Some("rb") | None if ruby_shebang(text) => {
            vec![Target { row: 0, kind: Kind::Main, name: "main".into(), path: Vec::new() }]
        }
        Some("java") => jvm(text, false),
        Some("kt") if text.contains("io.kotest") => {
            let mut found = kotest(text);
            let rows: Vec<u32> = found.iter().map(|t| t.row).collect();
            found.extend(jvm(text, true).into_iter().filter(|t| !rows.contains(&t.row)));
            found.sort_by_key(|t| t.row);
            found
        }
        Some("kt" | "kts") => jvm(text, true),
        Some("cs") => csharp(text),
        Some("http" | "rest") => http(text),
        Some("swift") => crate::swift::targets(text, rel),
        Some("c" | "cc" | "cpp" | "cxx" | "c++") => cpp(text),
        _ => Vec::new(),
    }
}

pub fn label(t: &Target) -> String {
    match t.kind {
        Kind::Main if is_script(t) || is_rake_target(t) || t.name != "main" => t.name.clone(),
        Kind::Main => "main".into(),
        Kind::Generate => "go generate".into(),
        _ => t.name.clone(),
    }
}

pub fn title(t: &Target) -> String {
    if is_rake_target(t) {
        return format!("Run 'rake {}'", t.name);
    }
    match t.kind {
        Kind::Main if is_script(t) || t.name != "main" => format!("Run '{}'", t.name),
        Kind::Main => "Run 'main'".into(),
        Kind::Generate => "Run 'go generate'".into(),
        Kind::Suite => format!("Run tests of '{}'", t.name),
        Kind::Test | Kind::Http | Kind::Script => format!("Run '{}'", t.name),
        Kind::Bench if t.path.is_empty() => format!("Run benchmarks of '{}'", t.name),
        Kind::Bench => format!("Run benchmark '{}'", t.name),
        Kind::Doctest => format!("Run doctest '{}'", t.name),
    }
}

/// A JavaScript or TypeScript file that is not a test or a declaration file runs as a script (`Run 'index.ts'`,
/// `Run 'main.js'`).
pub fn script(rel: &str) -> Option<Target> {
    let name = Path::new(rel).file_name()?.to_str()?;
    let ext = Path::new(rel).extension()?.to_str()?;
    let declaration = [".d.ts", ".d.mts", ".d.cts"].iter().any(|d| name.ends_with(d));
    let runs = matches!(ext, "ts" | "mts" | "cts" | "js" | "mjs" | "cjs");
    (runs && !declaration && !js_is_test_file(rel)).then(|| Target {
        row: 0,
        kind: Kind::Main,
        name: name.to_owned(),
        path: Vec::new(),
    })
}

fn is_script(t: &Target) -> bool {
    t.kind == Kind::Main && t.path.is_empty() && script(&t.name).is_some()
}

fn is_js(rel: &str) -> bool {
    matches!(Path::new(rel).extension().and_then(|e| e.to_str()), Some("js" | "mjs" | "cjs"))
}

/// What Run Context Configuration runs in a file: its `main`, else its first suite, else a whole bench target,
/// else the file itself as a script.
pub fn context_target(rel: &str, found: &[Target]) -> Option<Target> {
    found
        .iter()
        .find(|t| t.kind == Kind::Main)
        .or_else(|| found.iter().find(|t| t.kind == Kind::Suite))
        .or_else(|| found.iter().find(|t| t.kind == Kind::Bench && t.path.is_empty()))
        .cloned()
        .or_else(|| script(rel))
}

/// How a TypeScript file runs, as the web version picks it (`jsRuntime` of `features/run/producers.ts`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TsRuntime {
    /// Node.js strips the types itself (23.6+, 22.18+).
    Node,
    /// Node.js 22.6-22.17 and 23.0-23.5: `--experimental-strip-types`.
    NodeFlag,
    /// The project's (or the PATH's) tsx or ts-node.
    Runner(std::path::PathBuf),
    /// Nothing that runs TypeScript was found: `npx tsx`.
    Npx,
}

/// `node`'s `--version` (`v22.23.5`), whether it strips types: natively, behind the flag, or not at all.
pub fn node_type_stripping(version: &str) -> Option<TsRuntime> {
    let mut parts = version.trim().trim_start_matches('v').split('.').map(|p| p.parse::<u32>().ok());
    let (major, minor) = (parts.next()??, parts.next()??);
    if major > 23 || (major == 23 && minor >= 6) || (major == 22 && minor >= 18) {
        Some(TsRuntime::Node)
    } else if (major == 22 && minor >= 6) || major == 23 {
        Some(TsRuntime::NodeFlag)
    } else {
        None
    }
}

/// Node.js with type stripping first, then tsx and ts-node, then `npx tsx`; a Node version that is unknown counts as one
/// that cannot strip types.
pub fn ts_runtime(
    node: Option<&str>,
    tsx: Option<std::path::PathBuf>,
    ts_node: Option<std::path::PathBuf>,
) -> TsRuntime {
    if let Some(strip) = node.and_then(node_type_stripping) {
        return strip;
    }
    match tsx.or(ts_node) {
        Some(runner) => TsRuntime::Runner(runner),
        None => TsRuntime::Npx,
    }
}

static NODE_VERSION: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

/// `node --version`, asked once.
fn node_version() -> Option<&'static str> {
    NODE_VERSION
        .get_or_init(|| {
            let out = std::process::Command::new("node").arg("--version").output().ok()?;
            out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        })
        .as_deref()
}

/// Asks `node --version` on a thread of its own, so that [`script_config`] finds the answer.
pub fn warm_node_version() {
    if NODE_VERSION.get().is_none() {
        std::thread::spawn(|| {
            node_version();
        });
    }
}

/// Runs a JavaScript file with `node` and a TypeScript file with the runtime of [`ts_runtime`], from the folder of its
/// nearest `package.json` (web `jsRuntime`); it never waits for `node --version`, which [`warm_node_version`] asks for.
pub fn script_config(target: &Target, file: &Path, rel: &str) -> Option<RunConfig> {
    let dir = file.parent()?;
    let depth = Path::new(rel).components().count();
    let inside = |d: &&Path| file.ancestors().position(|a| a == *d).is_some_and(|i| i <= depth);
    let package = file.ancestors().skip(1).take(depth).find(|d| d.join("package.json").is_file()).unwrap_or(dir);
    let arg = file.strip_prefix(package).ok()?.to_string_lossy().into_owned();
    let bin = |name: &str| {
        package.ancestors().take_while(inside).map(|d| d.join("node_modules/.bin").join(name)).find(|p| p.is_file())
    };
    let runtime = if is_js(rel) {
        TsRuntime::Node
    } else {
        ts_runtime(NODE_VERSION.get().and_then(|v| v.as_deref()), bin("tsx"), bin("ts-node"))
    };
    let (command, args) = match runtime {
        TsRuntime::Node => ("node".to_owned(), vec![arg]),
        TsRuntime::NodeFlag => ("node".to_owned(), vec!["--experimental-strip-types".to_owned(), arg]),
        TsRuntime::Runner(path) => (path.to_string_lossy().into_owned(), vec![arg]),
        TsRuntime::Npx => ("npx".to_owned(), vec!["tsx".to_owned(), arg]),
    };
    Some(RunConfig {
        id: format!("gutter:{rel}:{}", target.name),
        name: target.name.clone(),
        kind: "node".into(),
        command,
        args,
        cwd: Some(package.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: Some("js-debug".into()),
        allow_parallel: false,
        extras: Default::default(),
    })
}

/// The test runner of a JavaScript test file: its own `node:test` import, else its package's `test` script, test
/// dependencies and config files (web `testConfigFor`, from the detected configurations).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsRunner {
    NodeTest,
    Mocha,
    Jasmine,
    Jest,
    Vitest,
}

fn script_runner(script: &str) -> Option<JsRunner> {
    let tokens: Vec<&str> = script.split(|c: char| c.is_whitespace() || matches!(c, '&' | '|' | ';')).collect();
    for (i, t) in tokens.iter().enumerate() {
        match t.rsplit('/').next().unwrap_or(t) {
            "vitest" => return Some(JsRunner::Vitest),
            "jest" => return Some(JsRunner::Jest),
            "mocha" | "_mocha" => return Some(JsRunner::Mocha),
            "jasmine" => return Some(JsRunner::Jasmine),
            "node" | "tsx" if tokens[i + 1..].iter().take_while(|o| o.starts_with('-')).any(|o| *o == "--test") => {
                return Some(JsRunner::NodeTest);
            }
            _ => {}
        }
    }
    None
}

/// The runner a package names: its `test` script, else its test dependencies, else its runner config files.
fn package_runner(dir: &Path) -> Option<JsRunner> {
    let json: serde_json::Value =
        std::fs::read_to_string(dir.join("package.json")).ok().and_then(|t| serde_json::from_str(&t).ok())?;
    if let Some(runner) = json["scripts"]["test"].as_str().and_then(script_runner) {
        return Some(runner);
    }
    let runners =
        [("vitest", JsRunner::Vitest), ("jest", JsRunner::Jest), ("mocha", JsRunner::Mocha), ("jasmine", JsRunner::Jasmine)];
    let depends = |name: &str| ["dependencies", "devDependencies"].iter().any(|d| json[d].get(name).is_some());
    if let Some((_, runner)) = runners.iter().find(|(name, _)| depends(name)) {
        return Some(*runner);
    }
    let names: Vec<String> = std::fs::read_dir(dir)
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    let config = |prefix: &str| names.iter().find(|n| n.starts_with(prefix));
    // A Vite configuration configures Vitest when it has a `test` section.
    let vite_test = config("vite.config.").is_some_and(|n| {
        std::fs::read_to_string(dir.join(n)).is_ok_and(|t| t.lines().any(|l| l.trim_start().starts_with("test:")))
    });
    if config("vitest.config.").is_some() || vite_test {
        Some(JsRunner::Vitest)
    } else if config("jest.config.").is_some() {
        Some(JsRunner::Jest)
    } else if config(".mocharc").is_some() {
        Some(JsRunner::Mocha)
    } else if dir.join("spec/support/jasmine.json").is_file() {
        Some(JsRunner::Jasmine)
    } else {
        None
    }
}

/// The package that runs a JavaScript test file and its runner: the file's own `node:test` import runs it from its
/// package; otherwise the nearest package inside the project that names a runner (a workspace member without test
/// dependencies of its own uses its workspace's).
pub fn js_test_package(file: &Path, rel: &str) -> Option<(PathBuf, JsRunner)> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    if text.contains("'node:test'") || text.contains("\"node:test\"") {
        return Some((package_dir(file)?.to_path_buf(), JsRunner::NodeTest));
    }
    let depth = if Path::new(rel).is_absolute() { usize::MAX } else { Path::new(rel).components().count() };
    file.ancestors()
        .skip(1)
        .take(depth)
        .filter(|d| d.join("package.json").is_file())
        .find_map(|d| Some((d.to_path_buf(), package_runner(d)?)))
}

pub fn js_runner(file: &Path) -> Option<JsRunner> {
    js_test_package(file, &file.to_string_lossy()).map(|(_, runner)| runner)
}

/// The name filter of a test or suite for the JS runners: its full name (describe chain and name, space separated)
/// as a regular expression, `test.each` placeholders matching anything (web `jsNamePattern`).
pub fn js_name_pattern(target: &Target) -> String {
    static PLACEHOLDER: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"%[sdifjo#p]|\\\$\\\{[^}]*\\\}|\\\$\w+").unwrap());
    let pattern = crate::testtree::escape_regex(&target.path.join(" "));
    let pattern = PLACEHOLDER.replace_all(&pattern, ".*");
    if target.kind == Kind::Suite { format!("^{pattern}") } else { format!("^{pattern}$") }
}

/// The package's own binary of a tool (`node_modules/.bin`, also hoisted to a workspace's root), else the package
/// manager's exec (`npx`, `pnpm exec`, `yarn`, `bunx`).
fn local_tool(dir: &Path, tool: &str) -> (String, Vec<String>) {
    if let Some(bin) = dir.ancestors().map(|d| d.join("node_modules/.bin").join(tool)).find(|b| b.is_file()) {
        return (bin.to_string_lossy().into_owned(), Vec::new());
    }
    match ide_core::project_roots::package_manager(dir) {
        "pnpm" => ("pnpm".into(), vec!["exec".into(), tool.to_owned()]),
        "yarn" => ("yarn".into(), vec![tool.to_owned()]),
        "bun" => ("bunx".into(), vec![tool.to_owned()]),
        _ => ("npx".into(), vec![tool.to_owned()]),
    }
}

/// A JavaScript test or suite: its package's runner on the file, from the package folder with the path relative to
/// it, selected with that runner's own name filter. node:test, Mocha and Jasmine report through the IDE's reporter
/// (`jsrecords`); Jest and Vitest are read from their console output.
fn js_test_config(target: &Target, file: &Path, rel: &str) -> Option<RunConfig> {
    let (dir, runner) = js_test_package(file, rel)?;
    let dir = dir.as_path();
    let script = file.strip_prefix(dir).ok()?.to_string_lossy().into_owned();
    let pattern = js_name_pattern(target);
    let mut env = BTreeMap::new();
    let (command, args, name) = match runner {
        JsRunner::NodeTest => {
            crate::jsrecords::with_name_pattern(&mut env, &pattern);
            ("node".to_owned(), vec!["--test".to_owned(), script], "node-test")
        }
        JsRunner::Mocha => {
            let (command, mut args) = local_tool(dir, "mocha");
            args.extend([script, "--grep".to_owned(), pattern]);
            (command, args, "mocha")
        }
        JsRunner::Jasmine => {
            let (command, mut args) = local_tool(dir, "jasmine");
            args.extend([script, format!("--filter={pattern}")]);
            (command, args, "jasmine")
        }
        JsRunner::Jest => {
            let (command, mut args) = local_tool(dir, "jest");
            args.extend([script, "-t".to_owned(), pattern]);
            (command, args, "jest")
        }
        JsRunner::Vitest => {
            let (command, mut args) = local_tool(dir, "vitest");
            args.extend(["run".to_owned(), script, "-t".to_owned(), pattern]);
            (command, args, "vitest")
        }
    };
    let extras = ide_run::RunExtras { test_runner: Some(name.to_owned()), ..Default::default() };
    Some(RunConfig {
        id: format!("gutter:{rel}:{}", target.name),
        name: format!("Test {}", target.name),
        kind: "node".into(),
        command,
        args,
        cwd: Some(dir.to_path_buf().into()),
        env,
        detected: false,
        is_test: true,
        debug_adapter: Some("js-debug".into()),
        allow_parallel: false,
        extras,
    })
}

/// A `package.json` script the way run detection names it (`ide-run` `push_scripts`): `npm:<script>` at the
/// project root, `npm:<folder>:<script>` below it, `npm:<member>:<script>` in a workspace member, so a detected
/// configuration and its gutter run are the same configuration. `rel` is the file's path inside the project.
fn npm_script_config(target: &Target, file: &Path, rel: &str) -> Option<RunConfig> {
    let dir = file.parent()?;
    let depth = Path::new(rel).components().count();
    let root = if Path::new(rel).is_absolute() { dir } else { file.ancestors().nth(depth)? };
    let folder = dir.strip_prefix(root).ok()?;
    let pm = ide_core::project_roots::package_manager(dir);
    let prefix = if folder.as_os_str().is_empty() {
        None
    } else {
        let label = ide_core::ipc_path::to_ipc(folder);
        // A workspace member is named after its package, prefixed by its workspace's folder below the root.
        let workspace = dir
            .ancestors()
            .skip(1)
            .take_while(|d| d.starts_with(root))
            .find(|d| ide_core::project_roots::node_workspace_members(d).iter().any(|m| m == dir));
        Some(match workspace {
            Some(ws) => {
                let name = std::fs::read(file)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                    .and_then(|v| v.get("name")?.as_str().map(str::to_owned))
                    .unwrap_or(label);
                match ws.strip_prefix(root).ok().filter(|w| !w.as_os_str().is_empty()) {
                    Some(w) => format!("{}:{name}", ide_core::ipc_path::to_ipc(w)),
                    None => name,
                }
            }
            None => label,
        })
    };
    let script = &target.name;
    let (id, name) = match &prefix {
        Some(p) => (format!("npm:{p}:{script}"), format!("{p}: {pm} run {script}")),
        None => (format!("npm:{script}"), format!("{pm} run {script}")),
    };
    let cwd = (!folder.as_os_str().is_empty()).then(|| folder.to_path_buf());
    let mut extras = ide_run::RunExtras::default();
    extras.module = cwd.as_deref().map(ide_core::ipc_path::to_ipc);
    Some(RunConfig {
        id,
        name,
        kind: "npm".into(),
        command: pm.into(),
        args: vec!["run".into(), script.clone()],
        cwd: cwd.map(Into::into),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: Some("js-debug".into()),
        allow_parallel: false,
        extras,
    })
}

/// The folder a Node.js program runs from: the nearest one above it with a `package.json`, else its own.
fn package_dir(file: &Path) -> Option<&Path> {
    let dir = file.parent()?;
    Some(dir.ancestors().find(|d| d.join("package.json").is_file()).unwrap_or(dir))
}

/// Whether the target can be debugged: rustdoc builds and runs a doctest itself, and `go generate` runs commands, without
/// an executable to debug.
pub fn debuggable(t: &Target) -> bool {
    !matches!(t.kind, Kind::Doctest | Kind::Generate)
}

/// Whether the gutter offers Debug: the target has an executable and `config` names a debugger or runs on the JVM agent.
pub fn can_debug(t: &Target, config: &RunConfig) -> bool {
    debuggable(t)
        && (config.debug_adapter.is_some()
            || crate::jvmagent::debuggable(config)
            || crate::javarun::needs_resolve(config))
}

/// The project's wrapper script when it has one, as the detected build configurations do (`ide-run` `wrapper`).
fn wrapper(root: &Path, file: &str, wrapped: &'static str, plain: &'static str) -> &'static str {
    if !cfg!(windows) && root.join(file).is_file() { wrapped } else { plain }
}

/// An Application configuration for the class of a `main`: the module's classpath is resolved at launch.
fn main_config(target: &Target, file: &Path, project: &Path, module_dir: &Path) -> Option<RunConfig> {
    let top_level = target.path.len() > 1;
    let class = if top_level {
        let stem = file.file_stem()?.to_string_lossy();
        let stem: String =
            stem.chars().enumerate().map(|(i, c)| if i == 0 { c.to_ascii_uppercase() } else { c }).collect();
        match target.path[0].as_str() {
            "" => format!("{stem}Kt"),
            package => format!("{package}.{stem}Kt"),
        }
    } else {
        target.path.first().filter(|c| !c.is_empty())?.clone()
    };
    let module = module_dir.strip_prefix(project).ok()?.to_string_lossy().into_owned();
    let name = class.rsplit('.').next().unwrap_or(&class).to_owned();
    let mut extras = ide_run::RunExtras::default();
    extras.module = Some(module.clone());
    Some(RunConfig {
        id: format!("application:{module}:{class}"),
        name,
        kind: "application".into(),
        command: "java".into(),
        args: vec!["-cp".into(), crate::runtypes::CLASSPATH.into(), class],
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras,
    })
}

/// `cargo test …` as `cargo nextest run …`, for a project whose Rust tests run with nextest. Doctests stay with
/// `cargo test`, which nextest cannot run.
pub fn with_rust_test_runner(mut config: RunConfig, nextest: bool) -> RunConfig {
    if !nextest || config.kind != "cargo" || config.args.iter().any(|a| a == "--doc") {
        return config;
    }
    let at = usize::from(config.args.first().is_some_and(|a| a.starts_with('+')));
    if config.args.get(at).is_some_and(|a| a == "test") {
        config.args.splice(at..=at, ["nextest".to_owned(), "run".to_owned()]);
    }
    config
}

/// Whether `config` is one the IDE made (gutter, detected, Cargo tool window) rather than one the user wrote: the
/// features and profile chosen in the Cargo tool window apply to these only.
pub fn takes_cargo_options(config: &RunConfig) -> bool {
    config.kind == "cargo"
        && (config.detected || config.id.starts_with("gutter:") || config.id.starts_with(crate::cargo::TARGET_ID))
}

/// `config` with the Cargo tool window's choices: the chosen `package/feature`s of the packages it selects added to
/// its `--features` (unless it has `--all-features`), and `--release` for the release profile when it names no
/// profile. `root_package` is the package a command without `-p` selects; `None` for a virtual workspace.
pub fn with_cargo_options(
    mut config: RunConfig,
    features: &[String],
    profile: &str,
    root_package: Option<&str>,
) -> RunConfig {
    let at = usize::from(config.args.first().is_some_and(|a| a.starts_with('+')));
    let Some(sub) = config.args.get(at).cloned() else { return config };
    let mut insert = at + 1;
    if sub == "nextest" {
        if config.args.get(insert).is_none_or(|a| a != "run") {
            return config;
        }
        insert += 1;
    } else if !matches!(sub.as_str(), "run" | "build" | "test" | "bench" | "check" | "clippy" | "doc") {
        return config;
    }
    let end = config.args.iter().position(|a| a == "--").unwrap_or(config.args.len());
    let own = &config.args[..end];
    let flag_value = |names: &[&str]| {
        own.iter().enumerate().find_map(|(i, a)| {
            names.iter().find_map(|n| {
                if a == n {
                    own.get(i + 1).map(|v| (i + 1, v.clone()))
                } else {
                    a.strip_prefix(&format!("{n}=")).map(|v| (i, v.to_owned()))
                }
            })
        })
    };
    let mut packages: Vec<&str> = own
        .iter()
        .enumerate()
        .filter_map(|(i, a)| match a.as_str() {
            "-p" | "--package" => own.get(i + 1).map(String::as_str),
            _ => a.strip_prefix("--package="),
        })
        .collect();
    let workspace = own.iter().any(|a| a == "--workspace" || a == "--all");
    if packages.is_empty() && !workspace {
        packages.extend(root_package);
    }
    // Nothing named but `--workspace`, or a virtual workspace: every member is selected.
    let mut chosen: Vec<String> = if packages.is_empty() {
        ide_sdk::cargo::features_for(features, None)
    } else {
        packages.iter().flat_map(|p| ide_sdk::cargo::features_for(features, Some(p))).collect()
    };
    chosen.dedup();
    let excluded: Vec<&str> = own
        .iter()
        .enumerate()
        .filter_map(|(i, a)| match a.as_str() {
            "--exclude" => own.get(i + 1).map(String::as_str),
            _ => a.strip_prefix("--exclude="),
        })
        .collect();
    chosen.retain(|f| f.split_once('/').is_none_or(|(owner, _)| !excluded.contains(&owner)));
    if !chosen.is_empty() && !own.iter().any(|a| a == "--all-features") {
        match flag_value(&["--features", "-F"]) {
            Some((i, given)) => {
                let mut all: Vec<String> =
                    given.split([',', ' ']).filter(|f| !f.is_empty()).map(str::to_owned).collect();
                let missing: Vec<String> = chosen
                    .into_iter()
                    .filter(|f| {
                        let bare = f.split_once('/').map_or(f.as_str(), |(_, n)| n);
                        !all.iter().any(|g| g == f || g == bare)
                    })
                    .collect();
                all.extend(missing);
                let joined = all.join(",");
                let arg = &mut config.args[i];
                *arg = match arg.split_once('=') {
                    Some((flag, _)) if flag.starts_with('-') => format!("{flag}={joined}"),
                    _ => joined,
                };
            }
            None => {
                config.args.splice(insert..insert, ["--features".to_owned(), chosen.join(",")]);
            }
        }
    }
    let own = &config.args[..config.args.iter().position(|a| a == "--").unwrap_or(config.args.len())];
    let named = own.iter().any(|a| a == "--release" || a == "--profile" || a.starts_with("--profile="));
    if profile == "release" && sub != "bench" && !named {
        config.args.insert(insert, "--release".into());
    }
    config
}

/// [`with_cargo_options`] with the project's Rust settings, for a configuration the IDE made.
pub fn with_project_cargo_options(config: RunConfig, host: &ide_host::Host, window: &str) -> RunConfig {
    if !takes_cargo_options(&config) {
        return config;
    }
    let rust = ide_host::ops::project::settings_get(host, window).languages.rust;
    let root = host.project(window).ok().map(|p| p.root.clone());
    let package = root.as_deref().and_then(root_package);
    with_cargo_options(config, &rust.features, &rust.profile, package.as_deref())
}

/// The package of the project's root `Cargo.toml`, `None` for a virtual manifest (or no Cargo project).
pub fn root_package(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join("Cargo.toml")).ok()?;
    let manifest: toml::Value = toml::from_str(&text).ok()?;
    Some(manifest.get("package")?.get("name")?.as_str()?.to_owned())
}

/// Whether the project's Rust tests run with `cargo nextest run` (Rust settings, Test runner).
pub fn nextest(host: &ide_host::Host, window: &str) -> bool {
    ide_host::ops::project::settings_get(host, window).languages.rust.test_runner == "nextest"
}

/// The configuration that runs `target`; `file` is the absolute path, `rel` the one inside the project.
pub fn config(target: &Target, file: &Path, rel: &str) -> Option<RunConfig> {
    config_in(target, file, rel, None)
}

/// [`config`] where a Python file's classification reads `text` (the open buffer) instead of the saved file.
pub fn config_in(target: &Target, file: &Path, rel: &str, text: Option<&str>) -> Option<RunConfig> {
    match target.kind {
        Kind::Generate => return crate::golang::generate(file, crate::golang::Scope::File, Some(&target.name)),
        Kind::Script => return npm_script_config(target, file, rel),
        _ => {}
    }
    let dir = file.parent()?;
    if rel.ends_with(".swift") {
        return crate::swift::config(target, file, rel);
    }
    let mut command_override = None::<String>;
    let mut env = std::collections::BTreeMap::new();
    let mut ruby_root = None::<PathBuf>;
    let (kind, command, args, test, cwd): (&str, &str, Vec<String>, bool, Option<&Path>) =
        match Path::new(rel).extension().map_or(Some(""), |e| e.to_str())? {
            "rs" => match target.kind {
                Kind::Main => {
                    let mut args = vec!["run".to_owned()];
                    let stem = file.file_stem()?.to_string_lossy().into_owned();
                    if rel.contains("examples/") {
                        args.extend(["--example".into(), stem]);
                    } else if rel.contains("src/bin/") {
                        args.extend(["--bin".into(), stem]);
                    }
                    ("cargo", "cargo", args, false, None)
                }
                Kind::Suite => {
                    ("cargo", "cargo", vec!["test".into(), "--".into(), target.path.join("::") + "::"], true, None)
                }
                Kind::Test | Kind::Generate => (
                    "cargo",
                    "cargo",
                    vec!["test".into(), "--".into(), target.path.join("::"), "--exact".into()],
                    true,
                    None,
                ),
                Kind::Http | Kind::Script => return None,
                Kind::Bench => {
                    let mut args = vec!["bench".to_owned()];
                    if let Some(bench) = bench_target(rel) {
                        args.extend(["--bench".into(), bench]);
                    }
                    if !target.path.is_empty() {
                        args.extend(["--".into(), target.path.join("::"), "--exact".into()]);
                    }
                    ("cargo", "cargo", args, true, None)
                }
                // rustdoc's name without the file, which is relative to the workspace: `price (line 5)`.
                Kind::Doctest => {
                    let args = vec!["test".into(), "--doc".into(), "--".into(), target.name.clone()];
                    ("cargo", "cargo", args, true, None)
                }
            },
            "go" => match target.kind {
                Kind::Main => ("go", "go", vec!["run".into(), ".".into()], false, Some(dir)),
                _ => {
                    let args = [vec!["test".to_owned()], crate::gotargets::selection(target)].concat();
                    ("go", "go", args, true, Some(dir))
                }
            },
            "py" => {
                let text = text.map_or_else(|| std::fs::read_to_string(file).unwrap_or_default(), str::to_owned);
                return crate::python::target_config(target, file, rel, &text);
            }
            "ts" | "mts" | "cts" | "js" | "mjs" | "cjs" if is_script(target) => return script_config(target, file, rel),
            "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts" => {
                if let Some(config) = js_test_config(target, file, rel) {
                    return Some(config);
                }
                let vitest = file.ancestors().any(|d| d.join("node_modules/.bin/vitest").exists());
                let mut args = vec![if vitest { "vitest" } else { "jest" }.to_owned()];
                args.extend(vitest.then(|| "run".to_owned()));
                args.push(rel.to_owned());
                if target.kind == Kind::Test {
                    args.extend(["-t".into(), target.path.join(" ")]);
                }
                ("node", "npx", args, true, None)
            }
            "php" => {
                let mut args = vec!["vendor/bin/phpunit".to_owned(), rel.to_owned()];
                if target.kind == Kind::Test {
                    args.extend(["--filter".into(), format!("::{}$", target.path[1])]);
                }
                ("php", "php", args, true, None)
            }
            "rb" | "" | "rake" => {
                let (kind, command, args, test, root) = ruby_config(target, file, rel)?;
                ruby_root = Some(root);
                command_override = Some(command);
                (kind, "ruby", args, test, None)
            }
            "java" | "kt" | "kts" => {
                let root = file.ancestors().find(|d| {
                    d.join("pom.xml").exists() || d.join("build.gradle").exists() || d.join("build.gradle.kts").exists()
                })?;
                let class = target.path.first()?;
                // A Kotest spec runs as a class; Kotest itself picks the tests from `kotest_filter_*`.
                let source = rel.ends_with(".kt").then(|| std::fs::read_to_string(file).ok()).flatten();
                let spec = source.is_some_and(|t| t.contains("io.kotest") && !kotest(&t).is_empty());
                if spec {
                    env.insert("kotest_filter_specs".to_owned(), class.clone());
                    if target.path.len() > 1 {
                        env.insert("kotest_filter_tests".to_owned(), kotest_filter(&target.path[1..]));
                    }
                }
                let selector = match target.kind {
                    Kind::Test if !spec => format!("{class}#{}", target.path[1]),
                    _ => class.clone(),
                };
                let project = if Path::new(rel).is_absolute() {
                    // The caller knows no project folder: the top of the build is the best guess.
                    let top = |d: &&Path| d.join("settings.gradle").exists() || d.join("settings.gradle.kts").exists();
                    file.ancestors().filter(top).last().unwrap_or(root)
                } else {
                    file.ancestors().nth(Path::new(rel).components().count()).unwrap_or(root)
                };
                if target.kind == Kind::Main {
                    return main_config(target, file, project, root);
                }
                if root.join("pom.xml").exists() {
                    (
                        "maven",
                        wrapper(root, "mvnw", "./mvnw", "mvn"),
                        vec!["test".into(), format!("-Dtest={selector}")],
                        true,
                        Some(root),
                    )
                } else {
                    // The build is the nearest settings.gradle* above the file, the wrapper the nearest
                    // gradlew at or above it inside the project; the module's own task runs from the build.
                    let build = file
                        .ancestors()
                        .take_while(|d| d.starts_with(project))
                        .find(|d| d.join("settings.gradle").exists() || d.join("settings.gradle.kts").exists())
                        .unwrap_or(root);
                    let gradlew = file
                        .ancestors()
                        .take_while(|d| d.starts_with(project))
                        .map(|d| d.join("gradlew"))
                        .find(|g| g.is_file())
                        .filter(|_| !cfg!(windows));
                    if let Some(g) = gradlew.as_ref().filter(|g| g.parent() != Some(build)) {
                        command_override = Some(g.to_string_lossy().into_owned());
                    }
                    let module: String = root
                        .strip_prefix(build)
                        .map(|m| m.components().map(|c| format!(":{}", c.as_os_str().to_string_lossy())).collect())
                        .unwrap_or_default();
                    let task = if module.is_empty() { "test".to_owned() } else { format!("{module}:test") };
                    (
                        "gradle",
                        if gradlew.is_some() { "./gradlew" } else { "gradle" },
                        vec![task, "--tests".into(), selector.replace('#', ".")],
                        true,
                        Some(build),
                    )
                }
            }
            "cs" => {
                let class = target.path.first()?;
                let filter = match target.kind {
                    Kind::Test => format!("FullyQualifiedName={class}.{}", target.path[1]),
                    _ => format!("FullyQualifiedName~{class}"),
                };
                ("dotnet", "dotnet", vec!["test".into(), "--filter".into(), filter], true, Some(dir))
            }
            _ => return None,
        };
    let mut args = args;
    if kind == "cargo"
        && let Some(package) = file.ancestors().skip(1).take(Path::new(rel).components().count()).find_map(root_package)
    {
        args.splice(1..1, ["-p".to_owned(), package]);
    }
    Some(RunConfig {
        id: format!("gutter:{rel}:{}", target.name),
        name: format!("{} {}", if test { "Test" } else { "Run" }, target.name),
        kind: kind.into(),
        command: command_override.unwrap_or_else(|| command.into()),
        args,
        cwd: ruby_root.or_else(|| cwd.map(Path::to_path_buf)).map(Into::into),
        env,
        detected: false,
        is_test: test,
        debug_adapter: match kind {
            "go" => Some("delve".to_owned()),
            "cargo" => Some("codelldb".to_owned()),
            "ruby" | "rake" | "rspec" => Some("rdbg".to_owned()),
            _ => None,
        },
        allow_parallel: false,
        extras: Default::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typescript_file_that_is_no_test_runs_as_a_script() {
        let t = script("src/index.ts").unwrap();
        assert_eq!((t.kind, t.name.as_str(), title(&t).as_str()), (Kind::Main, "index.ts", "Run 'index.ts'"));
        assert!(script("src/a.mts").is_some() && script("src/a.cts").is_some());
        assert!(["src/a.js", "src/a.mjs", "src/a.cjs"].iter().all(|f| script(f).is_some()), "JavaScript runs with node");
        for no in ["src/a.d.ts", "src/a.test.ts", "src/__tests__/a.ts", "src/a.tsx", "src/a.test.js", "src/a.rs"] {
            assert!(script(no).is_none(), "{no}");
        }
        let main = Target { row: 1, kind: Kind::Main, name: "main".into(), path: Vec::new() };
        assert_eq!((title(&main).as_str(), label(&main).as_str()), ("Run 'main'", "main"));
    }

    #[test]
    fn the_typescript_runtime_follows_the_node_version_then_the_project_runners() {
        use std::path::PathBuf;
        assert_eq!(node_type_stripping("v22.23.5"), Some(TsRuntime::Node));
        assert_eq!(node_type_stripping("v23.6.0"), Some(TsRuntime::Node));
        assert_eq!(node_type_stripping("v24.1.0"), Some(TsRuntime::Node));
        assert_eq!(node_type_stripping("v22.6.0"), Some(TsRuntime::NodeFlag));
        assert_eq!(node_type_stripping("v23.5.1"), Some(TsRuntime::NodeFlag));
        assert_eq!(node_type_stripping("v20.11.0"), None);
        assert_eq!(node_type_stripping("garbage"), None);
        let tsx = PathBuf::from("/p/node_modules/.bin/tsx");
        assert_eq!(ts_runtime(Some("v22.18.0"), Some(tsx.clone()), None), TsRuntime::Node);
        assert_eq!(ts_runtime(Some("v20.0.0"), Some(tsx.clone()), None), TsRuntime::Runner(tsx.clone()));
        let ts_node = PathBuf::from("/p/node_modules/.bin/ts-node");
        assert_eq!(ts_runtime(Some("v20.0.0"), None, Some(ts_node.clone())), TsRuntime::Runner(ts_node));
        assert_eq!(ts_runtime(Some("v20.0.0"), None, None), TsRuntime::Npx);
        assert_eq!(ts_runtime(None, Some(tsx.clone()), None), TsRuntime::Runner(tsx));
        assert_eq!(ts_runtime(None, None, None), TsRuntime::Npx);
    }

    #[test]
    fn a_script_runner_is_looked_up_inside_the_project_only() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("proj");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::create_dir_all(dir.path().join("node_modules/.bin")).unwrap();
        std::fs::write(dir.path().join("node_modules/.bin/tsx"), "").unwrap();
        std::fs::write(dir.path().join("package.json"), "{}").unwrap();
        let file = project.join("src/a.ts");
        std::fs::write(&file, "").unwrap();
        let c = script_config(&script("src/a.ts").unwrap(), &file, "src/a.ts").unwrap();
        assert_eq!(c.cwd.as_ref().map(|p| p.to_path_buf()), Some(project.join("src")));
        assert!(!c.command.starts_with(dir.path().to_str().unwrap()), "{}", c.command);
        let local = project.join("node_modules/.bin/tsx");
        std::fs::create_dir_all(local.parent().unwrap()).unwrap();
        std::fs::write(&local, "").unwrap();
        let c = script_config(&script("src/a.ts").unwrap(), &file, "src/a.ts").unwrap();
        assert_eq!(c.command, local.to_string_lossy());
    }

    #[test]
    fn a_script_with_an_unknown_node_version_runs_through_npx_without_asking_node() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        let file = dir.path().join("src/a.ts");
        std::fs::write(&file, "").unwrap();
        assert!(NODE_VERSION.get().is_none());
        let c = script_config(&script("src/a.ts").unwrap(), &file, "src/a.ts").unwrap();
        assert_eq!((c.command.as_str(), c.args.first().map(String::as_str)), ("npx", Some("tsx")));
        assert!(NODE_VERSION.get().is_none());
    }

    #[test]
    fn a_script_runs_from_its_package_folder() {
        let dir = tempfile::tempdir().unwrap();
        let pkg = dir.path().join("packages/app");
        std::fs::create_dir_all(pkg.join("src")).unwrap();
        std::fs::write(pkg.join("package.json"), "{}").unwrap();
        let file = pkg.join("src/main.ts");
        std::fs::write(&file, "console.log(1)\n").unwrap();
        let target = script("packages/app/src/main.ts").unwrap();
        let c = config(&target, &file, "packages/app/src/main.ts").unwrap();
        assert_eq!(c.cwd.as_ref().map(|p| p.to_path_buf()), Some(pkg.clone()));
        assert_eq!(c.args.last().map(String::as_str), Some("src/main.ts"));
        assert_eq!((c.kind.as_str(), c.debug_adapter.as_deref(), c.is_test), ("node", Some("js-debug"), false));
    }

    fn summary(t: &[Target]) -> Vec<(u32, Kind, String)> {
        t.iter().map(|t| (t.row, t.kind, t.path.join("::"))).collect()
    }

    #[test]
    fn rust_finds_main_tests_and_the_test_module() {
        let text = "fn helper() {}\n\nfn main() {\n    let s = \"{\";\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() {}\n\n    fn not_a_test() {}\n}\n";
        let found = find("src/main.rs", text);
        assert_eq!(
            summary(&found),
            [(2, Kind::Main, "".into()), (7, Kind::Suite, "tests".into()), (9, Kind::Test, "tests::adds".into())]
        );
        assert_eq!(summary(&find("src/util/mod.rs", "#[test]\nfn a() {}\n")), [(1, Kind::Test, "util::a".into())]);
        assert!(find("src/lib.rs", "fn main() {}\n").is_empty());
    }

    /// A crate whose doctest names were taken from `cargo test --doc` (rustc 1.100).
    const DOCTESTS: &str = r#"pub mod parser;

/// Formats.
///
/// ```
/// assert_eq!(probe::price(1), 1);
/// ```
pub fn price(c: u64) -> u64 { c }

pub struct Inv;

impl Inv {
    /// New.
    ///
    /// ```rust,no_run
    /// let _ = probe::Inv::new();
    /// ```
    pub fn new() -> Self { Inv }
}

pub struct Wrap<T>(pub T);

impl<T: Clone> Wrap<T> {
    /// ```
    /// assert_eq!(probe::Wrap(1).get(), 1);
    /// ```
    pub fn get(&self) -> T { self.0.clone() }
}

pub trait Speak {
    /// ```
    /// assert!(true);
    /// ```
    fn speak(&self) {}
}

impl Speak for Inv {
    /// ```
    /// assert!(false, "fails");
    /// ```
    fn speak(&self) {}
}

pub mod inner {
    /// ```text
    /// not rust
    /// ```
    ///
    /// ```ignore
    /// nope
    /// ```
    ///
    /// ~~~
    /// assert!(true);
    /// ~~~
    pub const X: u8 = 1;
}
"#;

    #[test]
    fn rust_doc_comment_examples_are_doctests_named_as_rustdoc_names_them() {
        let found = find("src/lib.rs", DOCTESTS);
        let names: Vec<(u32, Kind, &str, &str)> =
            found.iter().map(|t| (t.row, t.kind, t.name.as_str(), t.path[0].as_str())).collect();
        assert_eq!(
            names,
            [
                (4, Kind::Doctest, "price (line 5)", "price (line 5)"),
                (14, Kind::Doctest, "Inv::new (line 15)", "Inv::new (line 15) - compile"),
                (23, Kind::Doctest, "Wrap<T>::get (line 24)", "Wrap<T>::get (line 24)"),
                (30, Kind::Doctest, "Speak::speak (line 31)", "Speak::speak (line 31)"),
                (37, Kind::Doctest, "Inv::speak (line 38)", "Inv::speak (line 38)"),
                (52, Kind::Doctest, "inner::X (line 53)", "inner::X (line 53)"),
            ]
        );
        let parser = find("src/parser.rs", "/// ```\n/// assert_eq!(1, 1);\n/// ```\npub fn parse() {}\n");
        assert_eq!(parser.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["parser::parse (line 1)"]);
        assert!(find("src/main.rs", "/// ```\n/// x\n/// ```\nfn f() {}\n").is_empty());
        let file = Path::new("/p/src/lib.rs");
        let config = config(&found[1], file, "src/lib.rs").unwrap();
        assert_eq!(config.args, ["test", "--doc", "--", "Inv::new (line 15)"]);
        assert!(config.is_test && !debuggable(&found[1]));
        let target = |kind| Target { kind, ..found[1].clone() };
        assert!(!debuggable(&target(Kind::Generate)) && debuggable(&target(Kind::Main)));
        assert_eq!(title(&found[0]), "Run doctest 'price (line 5)'");
    }

    #[test]
    fn rust_benches_run_with_cargo_bench() {
        let libtest =
            "#![feature(test)]\n#[cfg(test)]\nmod benches {\n    #[bench]\n    fn adds(b: &mut Bencher) {}\n}\n";
        let found = find("src/lib.rs", libtest);
        assert_eq!(summary(&found)[1], (4, Kind::Bench, "benches::adds".into()));
        let file = Path::new("/p/src/lib.rs");
        assert_eq!(config(&found[1], file, "src/lib.rs").unwrap().args, ["bench", "--", "benches::adds", "--exact"]);

        let criterion = r#"use criterion::{criterion_group, criterion_main, Criterion};
use std::hint::black_box;

fn plain(c: &mut Criterion) {
    c.bench_function("fib 10", |b| b.iter(|| critprobe::fib(black_box(10))));
}

fn grouped(c: &mut Criterion) {
    let mut group = c.benchmark_group("small");
    group.bench_function("fib 5", |b| b.iter(|| critprobe::fib(black_box(5))));
    group.finish();
}

criterion_group!(benches, plain, grouped);
criterion_main!(benches);
"#;
        let found = find("benches/fib.rs", criterion);
        assert_eq!(
            found.iter().map(|t| (t.row, t.name.as_str(), t.path.len())).collect::<Vec<_>>(),
            [(4, "fib 10", 1), (9, "small/fib 5", 1), (14, "fib", 0)]
        );
        let file = Path::new("/p/benches/fib.rs");
        let args = |t: &Target| config(t, file, "benches/fib.rs").unwrap().args;
        assert_eq!(args(&found[1]), ["bench", "--bench", "fib", "--", "small/fib 5", "--exact"]);
        assert_eq!(args(&found[2]), ["bench", "--bench", "fib"]);
        assert_eq!(title(&found[2]), "Run benchmarks of 'fib'");
        assert!(config(&found[2], file, "benches/fib.rs").unwrap().is_test && debuggable(&found[2]));
    }

    #[test]
    fn cargo_window_features_and_profile_reach_the_ide_s_own_runs() {
        let cargo = |args: &[&str]| RunConfig {
            id: "gutter:src/main.rs:main".into(),
            name: "main".into(),
            kind: "cargo".into(),
            command: "cargo".into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let chosen = ["app/tls".to_owned(), "core/simd".to_owned()];
        let with = |args: &[&str], profile, root| with_cargo_options(cargo(args), &chosen, profile, root).args;
        assert_eq!(with(&["run"], "dev", Some("app")), ["run", "--features", "app/tls"]);
        assert_eq!(with(&["run", "-p", "core"], "dev", Some("app")), ["run", "--features", "core/simd", "-p", "core"]);
        assert_eq!(
            with(&["test", "--", "tests::a", "--exact"], "release", None),
            ["test", "--release", "--features", "app/tls,core/simd", "--", "tests::a", "--exact"]
        );
        assert_eq!(
            with(&["+nightly", "nextest", "run", "--features=x", "--release"], "release", Some("app")),
            ["+nightly", "nextest", "run", "--features=x,app/tls", "--release"]
        );
        assert_eq!(with(&["test", "--features", "tls"], "dev", Some("app")), ["test", "--features", "tls"]);
        assert_eq!(with(&["test", "--all-features"], "dev", Some("app")), ["test", "--all-features"]);
        assert_eq!(with(&["bench", "--bench", "b"], "release", Some("app")), ["bench", "--features", "app/tls", "--bench", "b"]);
        assert_eq!(with(&["fmt"], "release", Some("app")), ["fmt"]);
        assert_eq!(
            with(&["test", "--workspace"], "dev", Some("app")),
            ["test", "--features", "app/tls,core/simd", "--workspace"]
        );
        assert_eq!(
            with(&["test", "-p", "app", "-p", "core"], "dev", None),
            ["test", "--features", "app/tls,core/simd", "-p", "app", "-p", "core"]
        );
        assert_eq!(
            with(&["test", "--workspace", "--exclude", "app"], "dev", None),
            ["test", "--features", "core/simd", "--workspace", "--exclude", "app"]
        );
        assert_eq!(
            with(&["test", "--workspace", "--exclude=core"], "dev", None),
            ["test", "--features", "app/tls", "--workspace", "--exclude=core"]
        );
        assert!(takes_cargo_options(&cargo(&["run"])));
        let mut own = cargo(&["run"]);
        own.id = "cargo:run:mine".into();
        assert!(!takes_cargo_options(&own));
    }

    #[test]
    fn a_gutter_run_selects_the_package_that_owns_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let member = dir.path().join("worker");
        std::fs::create_dir_all(member.join("src")).unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"root\"\n[workspace]\nmembers = [\"worker\"]\n").unwrap();
        std::fs::write(member.join("Cargo.toml"), "[package]\nname = \"worker\"\n").unwrap();
        let rel = "worker/src/lib.rs";
        let doc = find(rel, "/// ```\n/// f();\n/// ```\npub fn f() {}\n");
        let c = config(&doc[0], &dir.path().join(rel), rel).unwrap();
        assert_eq!(c.args, ["test", "-p", "worker", "--doc", "--", "f (line 1)"]);
    }

    #[test]
    fn go_and_python_targets() {
        let go = find("a_test.go", "package main\n\nfunc TestAdd(t *testing.T) {\n}\nfunc main() {\n}\n");
        assert_eq!(summary(&go), [(2, Kind::Test, "TestAdd".into()), (4, Kind::Main, "".into())]);
        assert!(find("a.go", "package a\n\nfunc TestAdd(t *testing.T) {\n}\n").is_empty(), "only test files");
        let generate = find("tools/gen.go", "package tools\n//go:generate go run gen.go -out=$GOFILE\nfunc helper() {}\n// go:generate ignored\n//go:generate   \n\t//go:generate indented\n");
        assert_eq!(generate.iter().map(|t| (t.row, t.kind, t.name.as_str())).collect::<Vec<_>>(), [(1, Kind::Generate, "//go:generate go run gen.go -out=$GOFILE")]);
        let c = config(&generate[0], Path::new("/p/tools/gen.go"), "tools/gen.go").unwrap();
        assert_eq!(c.args, ["generate", "-run", r"^//go:generate go run gen\.go -out=\$GOFILE$", "gen.go"]);
        assert_eq!(c.cwd.unwrap().0, Path::new("/p/tools"));
        let py = find(
            "t.py",
            "class TestX:\n    def test_a(self):\n        pass\n\nif __name__ == \"__main__\":\n    pass\n",
        );
        assert_eq!(
            summary(&py),
            [(0, Kind::Suite, "TestX".into()), (1, Kind::Test, "TestX::test_a".into()), (4, Kind::Main, "".into())]
        );
        assert!(find("a.txt", "fn main() {}").is_empty());
    }

    #[test]
    fn an_unsaved_python_test_is_classified_from_the_buffer() {
        let text = "import unittest\n\nclass TestNew(unittest.TestCase):\n    def test_a(self):\n        pass\n";
        let test = find("t.py", text).into_iter().find(|t| t.kind == Kind::Test).unwrap();
        let file = Path::new("/nonexistent/t.py");
        assert_eq!(config_in(&test, file, "t.py", Some(text)).unwrap().kind, "unittest");
        assert_eq!(config_in(&test, file, "t.py", None).unwrap().kind, "pytest");
    }

    #[test]
    fn other_languages_find_their_tests_the_way_web_does() {
        let js = find(
            "src/a.test.ts",
            "describe('math', () => {\n  it.only(\"adds\", () => {});\n  test.each([1])('x %d', () => {});\n});\nconst it = 1;\n",
        );
        assert_eq!(
            js.iter().map(|t| (t.row, t.kind, t.name.as_str())).collect::<Vec<_>>(),
            [(0, Kind::Suite, "math"), (1, Kind::Test, "math > adds"), (2, Kind::Test, "math > x %d")]
        );
        assert!(find("src/a.ts", "it('a', f)").is_empty());
        let php = find(
            "tests/FooTest.php",
            "<?php\nclass FooTest extends TestCase {\n    public function testA() {}\n    #[Test]\n    public function other() {}\n    public function helper() {}\n}\n",
        );
        assert_eq!(
            summary(&php),
            [
                (1, Kind::Suite, "FooTest".into()),
                (2, Kind::Test, "FooTest::testA".into()),
                (4, Kind::Test, "FooTest::other".into())
            ]
        );
        let rb =
            find("test/a_test.rb", "class AddTest < Minitest::Test\n  def test_adds\n  end\nend\nclass Plain\nend\n");
        assert_eq!(summary(&rb), [(0, Kind::Suite, "AddTest".into()), (1, Kind::Test, "AddTest::test_adds".into())]);
        let java = find(
            "src/test/A.java",
            "package p;\nclass A {\n  @Test\n  void adds() {}\n  public static void main(String[] a) {}\n}\n",
        );
        assert_eq!(
            summary(&java),
            [(1, Kind::Suite, "p.A".into()), (3, Kind::Test, "p.A::adds".into()), (4, Kind::Main, "p.A".into())]
        );
        let kt = find("A.kt", "class B {\n  @Test fun works() {}\n}\nfun main() {}\n");
        assert_eq!(
            kt.iter().map(|t| (t.row, t.kind)).collect::<Vec<_>>(),
            [(0, Kind::Suite), (1, Kind::Test), (3, Kind::Main)]
        );
        let cs = find("A.cs", "namespace N;\nclass T {\n  [Fact]\n  public void Adds() {}\n}\n");
        assert_eq!(summary(&cs), [(3, Kind::Suite, "N.T".into()), (3, Kind::Test, "N.T::Adds".into())]);
    }

    #[test]
    fn a_cargo_package_above_the_project_root_is_not_selected() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"outer\"\n").unwrap();
        let project = dir.path().join("proj");
        std::fs::create_dir_all(project.join("src")).unwrap();
        let rs = find("src/lib.rs", "mod tests {\n    #[test]\n    fn adds() {}\n}\n");
        let c = config(&rs[1], &project.join("src/lib.rs"), "src/lib.rs").unwrap();
        assert!(!c.args.contains(&"outer".to_owned()), "{:?}", c.args);
        std::fs::write(project.join("Cargo.toml"), "[package]\nname = \"inner\"\n").unwrap();
        let c = config(&rs[1], &project.join("src/lib.rs"), "src/lib.rs").unwrap();
        assert!(c.args.windows(2).any(|w| w == ["-p", "inner"]), "{:?}", c.args);
    }

    #[test]
    fn the_gutter_offers_debug_only_when_a_session_can_start() {
        let rs = find("src/lib.rs", "mod tests {\n    #[test]\n    fn adds() {}\n}\n");
        let cargo = config(&rs[1], Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap();
        assert!(can_debug(&rs[1], &cargo) && crate::launch::launch_config(&cargo, "/p").is_ok());
        let doc = find("src/lib.rs", "/// ```\n/// assert!(true);\n/// ```\npub fn f() {}\n");
        assert!(!can_debug(&doc[0], &config(&doc[0], Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap()));
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("build.gradle.kts"), "").unwrap();
        let rel = "src/test/kotlin/MoneyTest.kt";
        let kt = find(rel, "class MoneyTest {\n  @Test fun adds() {}\n}\n");
        let test = kt.iter().find(|t| t.kind == Kind::Test).unwrap();
        let jc = config(test, &dir.path().join(rel), rel).unwrap();
        assert!(can_debug(test, &jc));
        let mut go = cargo.clone();
        go.debug_adapter = Some("delve".into());
        assert!(can_debug(&rs[1], &go));
    }

    #[test]
    fn nextest_replaces_cargo_test_but_not_doctests() {
        let t = find("src/lib.rs", "mod tests {\n    #[test]\n    fn adds() {}\n}\n");
        let c = config(&t[1], Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap();
        assert_eq!(with_rust_test_runner(c.clone(), false).args, c.args);
        assert_eq!(with_rust_test_runner(c, true).args, ["nextest", "run", "--", "tests::adds", "--exact"]);
        let mut doc = config(&t[1], Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap();
        doc.args = vec!["+nightly".into(), "test".into(), "--doc".into()];
        assert_eq!(with_rust_test_runner(doc.clone(), true).args, doc.args);
        doc.args.retain(|a| a != "--doc");
        assert_eq!(with_rust_test_runner(doc, true).args, ["+nightly", "nextest", "run"]);
    }

    #[test]
    fn a_test_runs_through_cargo_with_its_module_path() {
        let t = find("src/lib.rs", "mod tests {\n    #[test]\n    fn adds() {}\n}\n");
        let args = |t: &Target| config(t, Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap().args;
        assert_eq!(args(&t[1]), ["test", "--", "tests::adds", "--exact"]);
        assert_eq!(args(&t[0]), ["test", "--", "tests::"], "a module runs its own tests, not `more_tests`");
        assert!(config(&t[1], Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap().is_test);
    }

    const SPECS: &str = r#"package shop

import io.kotest.core.spec.style.BehaviorSpec
import io.kotest.core.spec.style.DescribeSpec
import io.kotest.core.spec.style.FunSpec
import io.kotest.core.spec.style.StringSpec
import io.kotest.datatest.withData

class CartSpec : FunSpec({
    test("adds items") { 1 shouldBe 1 }
    context("discounts") {
        test("ten percent") { }
        withData(
            "alpha",
            "beta",
        ) { }
    }
})

class PriceSpec : DescribeSpec({
    describe("rounding") {
        it("rounds up") { }
    }
})

class NameSpec : StringSpec({
    "trims (spaces)" { }
    "upper".config(enabled = true) { }
})

class OrderSpec : BehaviorSpec({
    Given("an order") {
        `when`("paid") {
            then("it ships") { }
        }
    }
})
"#;

    #[test]
    fn kotest_specs_have_their_containers_tests_and_rows() {
        let found = find("src/test/kotlin/shop/CartSpec.kt", SPECS);
        let rows: Vec<(u32, Kind, String)> = found.iter().map(|t| (t.row, t.kind, t.path.join(" / "))).collect();
        assert_eq!(
            rows,
            [
                (8, Kind::Suite, "shop.CartSpec".into()),
                (9, Kind::Test, "shop.CartSpec / adds items".into()),
                (10, Kind::Suite, "shop.CartSpec / discounts".into()),
                (11, Kind::Test, "shop.CartSpec / discounts / ten percent".into()),
                (13, Kind::Test, "shop.CartSpec / discounts / alpha".into()),
                (14, Kind::Test, "shop.CartSpec / discounts / beta".into()),
                (19, Kind::Suite, "shop.PriceSpec".into()),
                (20, Kind::Suite, "shop.PriceSpec / rounding".into()),
                (21, Kind::Test, "shop.PriceSpec / rounding / rounds up".into()),
                (25, Kind::Suite, "shop.NameSpec".into()),
                (26, Kind::Test, "shop.NameSpec / trims (spaces)".into()),
                (27, Kind::Test, "shop.NameSpec / upper".into()),
                (30, Kind::Suite, "shop.OrderSpec".into()),
                (31, Kind::Suite, "shop.OrderSpec / an order".into()),
                (32, Kind::Suite, "shop.OrderSpec / an order / paid".into()),
                (33, Kind::Test, "shop.OrderSpec / an order / paid / it ships".into()),
            ]
        );
        assert_eq!(found[3].name, "CartSpec > discounts > ten percent");
    }

    #[test]
    fn a_kotest_filter_matches_the_containers_on_the_way_and_escapes_names() {
        assert_eq!(kotest_filter(&["adds items".into()]), "adds items( -- *)?");
        assert_eq!(
            kotest_filter(&["an order".into(), "paid".into(), "it ships".into()]),
            "an order( -- paid( -- it ships( -- *)?)?)?"
        );
        assert_eq!(kotest_filter(&["Row(a=1, b=2)".into()]), r"Row\(a=1. b=2\)( -- *)?");
    }

    #[test]
    fn a_kotest_test_runs_its_spec_with_kotest_filters() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("build.gradle.kts"), "").unwrap();
        let file = dir.path().join("src/test/kotlin/shop/CartSpec.kt");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, SPECS).unwrap();
        let found = find("src/test/kotlin/shop/CartSpec.kt", SPECS);
        let c = config(&found[3], &file, "src/test/kotlin/shop/CartSpec.kt").unwrap();
        assert_eq!(c.args, ["test", "--tests", "shop.CartSpec"]);
        assert_eq!(c.env["kotest_filter_specs"], "shop.CartSpec");
        assert_eq!(c.env["kotest_filter_tests"], "discounts( -- ten percent( -- *)?)?");
        let spec = config(&found[0], &file, "src/test/kotlin/shop/CartSpec.kt").unwrap();
        assert_eq!(spec.args, ["test", "--tests", "shop.CartSpec"]);
        assert!(!spec.env.contains_key("kotest_filter_tests"));
    }

    #[test]
    fn a_gradle_test_uses_the_wrapper_and_a_go_test_has_a_debugger() {
        let dir = tempfile::tempdir().unwrap();
        let kt = dir.path().join("src/test/kotlin/MoneyTest.kt");
        std::fs::create_dir_all(kt.parent().unwrap()).unwrap();
        std::fs::write(dir.path().join("build.gradle.kts"), "").unwrap();
        let found = find("src/test/kotlin/MoneyTest.kt", "class MoneyTest {\n  @Test fun adds() {}\n}\n");
        let test = found.iter().find(|t| t.kind == Kind::Test).unwrap();
        let command = |file: &Path| config(test, file, "src/test/kotlin/MoneyTest.kt").unwrap().command;
        assert_eq!(command(&kt), "gradle");
        std::fs::write(dir.path().join("gradlew"), "").unwrap();
        assert_eq!(command(&kt), if cfg!(windows) { "gradle" } else { "./gradlew" });

        let module = dir.path().join("feature/billing");
        std::fs::create_dir_all(module.join("src/test/kotlin")).unwrap();
        std::fs::write(dir.path().join("settings.gradle.kts"), "").unwrap();
        std::fs::write(module.join("build.gradle.kts"), "").unwrap();
        let file = module.join("src/test/kotlin/MoneyTest.kt");
        let rel = "feature/billing/src/test/kotlin/MoneyTest.kt";
        let c = config(test, &file, rel).unwrap();
        assert_eq!(c.cwd.as_ref().unwrap().0, dir.path(), "runs where the wrapper is");
        assert_eq!(c.args[..2], [":feature:billing:test", "--tests"]);
        let main = find("feature/billing/src/main/kotlin/Main.kt", "package shop.billing\n\nfun main() {\n}\n");
        let c = config(&main[0], &module.join("src/main/kotlin/Main.kt"), "feature/billing/src/main/kotlin/Main.kt")
            .unwrap();
        assert_eq!((c.kind.as_str(), c.command.as_str(), c.is_test), ("application", "java", false));
        assert_eq!(c.args, ["-cp", "${classpath}", "shop.billing.MainKt"]);
        assert_eq!(c.extras.module.as_deref(), Some("feature/billing"));
        let java = find("A.java", "package p;\npublic class A {\n  public static void main(String[] a) {}\n}\n");
        let c = config(&java[0], &dir.path().join("A.java"), "A.java").unwrap();
        assert_eq!(c.args[2], "p.A");

        // The build is the nearest settings file; a wrapper above it is used by its path.
        std::fs::write(module.join("settings.gradle.kts"), "").unwrap();
        let c = config(test, &file, rel).unwrap();
        assert_eq!(c.cwd.as_ref().unwrap().0, module);
        assert_eq!(c.args[0], "test");
        let wrapper = dir.path().join("gradlew");
        assert_eq!(c.command, if cfg!(windows) { "gradle" } else { wrapper.to_str().unwrap() });
        let go = find("a_test.go", "package main\n\nfunc TestAdd(t *testing.T) {\n}\n");
        let go = config(&go[0], Path::new("/p/a_test.go"), "a_test.go").unwrap();
        assert_eq!(go.debug_adapter.as_deref(), Some("delve"));
    }

    #[test]
    fn go_benchmarks_and_subtests_run_only_themselves() {
        let text = "package calc\n\nimport \"testing\"\n\nfunc BenchmarkSum(b *testing.B) {}\n\nfunc TestSum(t *testing.T) {\n\tfor _, tc := range []struct{ name string }{\n\t\t{name: \"two items\"},\n\t} {\n\t\tt.Run(tc.name, func(t *testing.T) {})\n\t}\n}\n";
        let found = find("calc/sum_test.go", text);
        let args = |t: &Target| config(t, Path::new("/p/calc/sum_test.go"), "calc/sum_test.go").unwrap().args;
        assert_eq!(args(&found[0]), ["test", "-run", "^$", "-bench", "^BenchmarkSum$"]);
        assert_eq!((found[2].row, args(&found[2])), (8, vec!["test".into(), "-run".into(), "^TestSum$/^two_items$".into()]));
        let c = config(&found[2], Path::new("/p/calc/sum_test.go"), "calc/sum_test.go").unwrap();
        assert_ne!(c.id, config(&found[1], Path::new("/p/calc/sum_test.go"), "calc/sum_test.go").unwrap().id);
    }

    #[test]
    fn ruby_tests_run_through_rake_or_minitest_with_bundler_and_exact_names() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("test")).unwrap();
        std::fs::create_dir_all(root.join("lib")).unwrap();
        let text = "require_relative \"test_helper\"\n\nmodule Outer\n  class LibraryTest < Minitest::Test\n    def test_by_author\n    end\n  end\nend\n";
        let file = root.join("test/library_test.rb");
        std::fs::write(&file, text).unwrap();
        let found = find("test/library_test.rb", text);
        let pick = |kind: Kind, name: &str| found.iter().find(|t| t.kind == kind && t.name == name).unwrap().clone();
        let (test, class, module) = (
            pick(Kind::Test, "Outer::LibraryTest#test_by_author"),
            pick(Kind::Suite, "Outer::LibraryTest"),
            pick(Kind::Suite, "Outer"),
        );
        let line = |t: &Target| {
            let c = config(t, &file, "test/library_test.rb").unwrap();
            assert!(c.is_test);
            assert_eq!(c.debug_adapter.as_deref(), Some("rdbg"));
            assert_eq!(c.cwd.as_ref().unwrap().0, root);
            (c.kind, std::iter::once(c.command).chain(c.args).collect::<Vec<_>>().join(" "))
        };
        // No Gemfile, no Rakefile.
        assert_eq!(
            line(&test),
            ("ruby".into(), "ruby -Ilib -Itest test/library_test.rb --name=Outer::LibraryTest#test_by_author".into())
        );
        assert_eq!(line(&class).1, "ruby -Ilib -Itest test/library_test.rb --name=/^Outer::LibraryTest#/");
        assert_eq!(line(&module).1, "ruby -Ilib -Itest test/library_test.rb --name=/^Outer::/");
        // Bundler.
        std::fs::write(root.join("Gemfile"), "source \"https://rubygems.org\"\n").unwrap();
        assert_eq!(
            line(&test).1,
            "bundle exec ruby -Ilib -Itest test/library_test.rb --name=Outer::LibraryTest#test_by_author"
        );
        // The project's `rake test`.
        std::fs::write(root.join("Rakefile"), "require \"rake/testtask\"\nRake::TestTask.new(:test) do |t|\nend\n")
            .unwrap();
        assert_eq!(
            line(&test),
            (
                "rake".into(),
                "bundle exec rake test TEST=test/library_test.rb TESTOPTS=--name=Outer::LibraryTest#test_by_author"
                    .into()
            )
        );
        // A file the project does not contain finds its root from the Gemfile.
        let c = config(&test, &file, file.to_str().unwrap()).unwrap();
        assert_eq!(c.cwd.as_ref().unwrap().0, root);
        assert!(c.args.contains(&"TEST=test/library_test.rb".to_owned()), "{:?}", c.args);
    }

    #[test]
    fn a_ruby_script_with_a_shebang_runs_through_bundler() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::write(root.join("Gemfile"), "").unwrap();
        let text = "#!/usr/bin/env ruby\n# frozen_string_literal: true\nputs 1\n";
        assert!(has_language(Path::new("bin/shelf")) && !has_language(Path::new("Makefile")));
        let found = find("bin/shelf", text);
        assert_eq!(summary(&found), [(0, Kind::Main, String::new())]);
        let c = config(&found[0], &root.join("bin/shelf"), "bin/shelf").unwrap();
        assert_eq!((c.kind.as_str(), c.command.as_str(), c.is_test), ("ruby", "bundle", false));
        assert_eq!(c.args, ["exec", "ruby", "bin/shelf"]);
        assert_eq!(c.debug_adapter.as_deref(), Some("rdbg"));
        assert!(find("lib/a.rb", "class A\nend\n").is_empty());
        assert!(find("bin/tool", "#!/bin/sh\necho\n").is_empty());
        assert_eq!(find("tools/report.rb", "#!/usr/bin/ruby -w\n").len(), 1);
    }

    #[test]
    fn rake_tasks_run_by_their_full_names_through_bundler() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("lib/tasks")).unwrap();
        std::fs::write(root.join("Gemfile"), "").unwrap();
        std::fs::write(root.join("Rakefile"), "").unwrap();
        let rakefile = "require \"rake/testtask\"\n\nRake::TestTask.new(:test) do |t|\n  t.libs << \"test\"\nend\n\n# task :commented\ndesc \"Print the report\"\ntask :report do\n  ruby \"bin/shelf\"\nend\n\ntask default: :test\n";
        assert!(has_language(Path::new("Rakefile")) && has_language(Path::new("lib/tasks/db.rake")));
        let found = find("Rakefile", rakefile);
        let names: Vec<(u32, &str)> = found.iter().map(|t| (t.row, t.name.as_str())).collect();
        assert_eq!(names, [(2, "test"), (8, "report"), (12, "default")]);
        assert_eq!((label(&found[1]), title(&found[1])), ("report".to_owned(), "Run 'rake report'".to_owned()));
        let c = config(&found[1], &root.join("Rakefile"), "Rakefile").unwrap();
        assert_eq!((c.kind.as_str(), c.command.as_str(), c.is_test), ("rake", "bundle", false));
        assert_eq!(c.args, ["exec", "rake", "report"]);
        assert_eq!(c.debug_adapter.as_deref(), Some("rdbg"));
        assert!(config(&found[0], &root.join("Rakefile"), "Rakefile").unwrap().is_test);

        let db = "namespace :db do\n  desc \"Seed\"\n  task seed: :environment do\n    puts 1\n  end\n\n  namespace \"cache\" do\n    task(:clear)\n  end\nend\n\ntask \"stats\"\n";
        let found = find("lib/tasks/db.rake", db);
        let names: Vec<(u32, &str)> = found.iter().map(|t| (t.row, t.name.as_str())).collect();
        assert_eq!(names, [(2, "db:seed"), (7, "db:cache:clear"), (11, "stats")]);
        let file = root.join("lib/tasks/db.rake");
        let c = config(&found[1], &file, &file.to_string_lossy()).unwrap();
        assert_eq!(c.args, ["exec", "rake", "db:cache:clear"]);
        assert_eq!(c.cwd.map(|c| c.to_path_buf()), Some(root.to_path_buf()), "from the project, found by its markers");
    }

    #[test]
    fn rspec_groups_and_examples_are_named_as_rspec_names_them() {
        let text = r##"# frozen_string_literal: true

require "spec_helper"

RSpec.describe Shelf::Book do
  subject(:book) { described_class.new("  Dune ", "Frank Herbert", 1965) }

  it "strips the title" do
    expect(book.title).to eq("Dune")
  end

  describe "#classic?" do
    it 'is true after fifty years' do
    end

    it("is false for a new book") { expect(1).to eq(1) }
  end

  context "when \"quoted\"", :slow do
    xit "is pending" do
    end
    it { is_expected.to be_a(Shelf::Book) }
  end

  describe Shelf::Library, "with books" do
    specify "counts" do
    end
  end
end
"##;
        let found = find("spec/book_spec.rb", text);
        let got: Vec<(u32, Kind, String)> = found.iter().map(|t| (t.row, t.kind, t.name.clone())).collect();
        assert_eq!(
            got,
            [
                (4, Kind::Suite, "Shelf::Book".into()),
                (7, Kind::Test, "Shelf::Book strips the title".into()),
                (11, Kind::Suite, "Shelf::Book#classic?".into()),
                (12, Kind::Test, "Shelf::Book#classic? is true after fifty years".into()),
                (15, Kind::Test, "Shelf::Book#classic? is false for a new book".into()),
                (18, Kind::Suite, "Shelf::Book when \"quoted\"".into()),
                (19, Kind::Test, "Shelf::Book when \"quoted\" is pending".into()),
                (21, Kind::Test, "Shelf::Book when \"quoted\" example at line 22".into()),
                (24, Kind::Suite, "Shelf::Book Shelf::Library with books".into()),
                (25, Kind::Test, "Shelf::Book Shelf::Library with books counts".into()),
            ]
        );
        assert_eq!(found[3].path, ["Shelf::Book", "#classic?", "is true after fifty years"]);

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("spec")).unwrap();
        std::fs::write(dir.path().join("Gemfile"), "").unwrap();
        let c = config(&found[3], &dir.path().join("spec/book_spec.rb"), "spec/book_spec.rb").unwrap();
        assert_eq!((c.kind.as_str(), c.command.as_str(), c.is_test), ("rspec", "bundle", true));
        assert_eq!(c.args, ["exec", "rspec", "spec/book_spec.rb:13"]);
        assert_eq!(c.debug_adapter.as_deref(), Some("rdbg"));
    }

    fn cmake_target(id: &str, runner: Option<&str>, sources: &[&str]) -> RunConfig {
        let mut extras = ide_run::RunExtras { test_runner: runner.map(Into::into), ..Default::default() };
        extras.params.insert("cmakeSources".into(), sources.join("\n"));
        RunConfig {
            id: id.into(),
            name: id.rsplit(':').next().unwrap_or(id).into(),
            kind: "cmake-application".into(),
            command: format!("/p/build/{id}"),
            args: vec!["--verbose".into()],
            cwd: None,
            env: Default::default(),
            detected: true,
            is_test: runner.is_some(),
            debug_adapter: Some("lldb-dap".into()),
            allow_parallel: false,
            extras,
        }
    }

    #[test]
    fn c_and_cpp_find_main_and_the_tests_of_each_framework() {
        let text = "#include <gtest/gtest.h>\n\nint main(int argc, char** argv) {}\nvoid  main ()\nint mainly() {}\nstatic int main_(void);\nTEST(Math, Adds) {}\nTEST_F(Fix, Works) {}\nTEST_CASE(\"a, b\", \"[x]\") {}\n";
        let found = find("/p/src/t.cpp", text);
        let rows: Vec<(u32, Kind, String)> = found.iter().map(|t| (t.row, t.kind, t.name.clone())).collect();
        assert_eq!(
            rows,
            [
                (2, Kind::Main, "main".into()),
                (3, Kind::Main, "main".into()),
                (6, Kind::Test, "Math.Adds".into()),
                (7, Kind::Test, "Fix.Works".into()),
                (8, Kind::Test, "a, b".into())
            ]
        );
        assert_eq!(found[2].path, ["Math", "Adds"]);
        assert_eq!(find("/p/a.c", "int main(void) {}\n").len(), 1);
        assert!(has_language(Path::new("/p/a.cc")) && !has_language(Path::new("/p/a.h")));
        // C / C++ targets run through the CMake target that builds the file, never on their own.
        assert!(config(&found[0], Path::new("/p/src/t.cpp"), "src/t.cpp").is_none());
    }

    #[test]
    fn a_cpp_target_runs_its_cmake_target_and_a_test_adds_its_filter() {
        let configs = [
            cmake_target("cmake:app", None, &["/p/src/main.cpp", "/p/src/shapes.cpp"]),
            cmake_target("cmake:gt", Some("gtest"), &["/p/tests/gt.cpp", "/p/src/shapes.cpp"]),
            cmake_target("cmake:ct", Some("catch2"), &["/p/tests/ct.cpp"]),
        ];
        let main = find("/p/src/main.cpp", "int main() {}\n").remove(0);
        let run = native_config(&main, Path::new("/p/src/main.cpp"), "src/main.cpp", "", &configs).unwrap();
        assert_eq!((run.id.as_str(), run.args.as_slice()), ("cmake:app", &["--verbose".to_owned()][..]));
        assert!(native_owner(Kind::Main, Path::new("/p/src/other.cpp"), &configs).is_none());

        let line = "TEST_P(Param, Works) {";
        let test = find("/p/tests/gt.cpp", line).remove(0);
        let run = native_config(&test, Path::new("/p/tests/gt.cpp"), "tests/gt.cpp", line, &configs).unwrap();
        assert_eq!(run.args, ["--verbose", "--gtest_filter=*Param.Works/*"]);
        assert_eq!(
            (run.id.as_str(), run.name.as_str()),
            ("context:target:cmake:gt:tests/gt.cpp:Param/Works", "Param.Works")
        );
        assert!(run.is_test && run.detected && run.command == "/p/build/cmake:gt");

        let line = "TEST_CASE(\"adds, with [brackets]\") {";
        let test = find("/p/tests/ct.cpp", line).remove(0);
        let run = native_config(&test, Path::new("/p/tests/ct.cpp"), "tests/ct.cpp", line, &configs).unwrap();
        assert_eq!(run.args.last().unwrap(), "adds\\, with \\[brackets\\]");
        // A test declared in a file no test executable builds has nothing to run.
        assert!(native_owner(Kind::Test, Path::new("/p/src/main.cpp"), &configs).is_none());
    }

    #[test]
    fn a_javascript_program_runs_with_node_from_its_package() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (path, text) in [
            ("package.json", "{}"),
            ("src/main.js", ""),
            ("tools/package.json", "{}"),
            ("tools/bin/gen.mjs", ""),
            ("loose/a.cjs", ""),
        ] {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), text).unwrap();
        }
        let run = |rel: &str| {
            let t = context_target(rel, &find(rel, "console.log(1)\n")).unwrap();
            assert_eq!((t.kind, title(&t)), (Kind::Main, format!("Run '{}'", rel.rsplit('/').next().unwrap())));
            let c = config(&t, &root.join(rel), rel).unwrap();
            let cwd = c.cwd.as_ref().unwrap().0.strip_prefix(root).unwrap().to_string_lossy().into_owned();
            (c.kind, c.command, c.args, cwd, c.debug_adapter, c.is_test)
        };
        let node = |args: &str, cwd: &str| {
            ("node".into(), "node".into(), vec![args.to_owned()], cwd.to_owned(), Some("js-debug".into()), false)
        };
        assert_eq!(run("src/main.js"), node("src/main.js", ""));
        assert_eq!(run("tools/bin/gen.mjs"), node("bin/gen.mjs", "tools"));
        // Without a package of its own the nearest one above it: the project's.
        assert_eq!(run("loose/a.cjs"), node("loose/a.cjs", ""));

        // A test file runs its tests, a JSX file is not run as a program.
        let test = "describe('a', () => {});\n";
        assert_eq!(context_target("src/a.test.js", &find("src/a.test.js", test)).unwrap().kind, Kind::Suite);
        assert_eq!(context_target("src/a.ts", &find("src/a.ts", "")).unwrap().name, "a.ts");
        assert!(context_target("src/A.jsx", &find("src/A.jsx", "")).is_none());
        // Other languages keep their own `main`.
        let rs = find("src/main.rs", "fn main() {}\n");
        assert_eq!(context_target("src/main.rs", &rs).unwrap().kind, Kind::Main);
    }

    #[test]
    fn package_json_scripts_are_found_on_their_lines() {
        let text = "{\n  \"name\": \"x\",\n  \"config\": { \"scripts\": { \"no\": 1 } },\n  \"scripts\": {\n    \"build\": \"tsc\",\n    \"te\\\"st\": \"jest --x \\\"{\\\"\",\n    \"start:dev\": \"node a.js\"\n  },\n  \"files\": [\"a\", {\"b\": 1}]\n}\n";
        assert_eq!(
            package_scripts(text),
            [(4, "build".to_owned()), (5, "te\"st".to_owned()), (6, "start:dev".to_owned())]
        );
        let found = find("web/package.json", text);
        assert_eq!(
            found.iter().map(|t| (t.row, t.kind, title(t))).collect::<Vec<_>>()[0],
            (4, Kind::Script, "Run 'build'".into())
        );
        assert!(has_language(Path::new("/p/web/package.json")));
        assert!(package_scripts("{\"scripts\": 1, \"a\": {\"b\": 2}}").is_empty());
    }

    #[test]
    fn a_script_runs_as_the_configuration_detection_lists() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (path, text) in [
            (
                "package.json",
                r#"{"name": "top", "scripts": {"build": "tsc", "test": "jest"}, "packageManager": "pnpm@9"}"#,
            ),
            ("pnpm-workspace.yaml", "packages:\n  - 'packages/*'\n"),
            ("packages/ui/package.json", r#"{"name": "@acme/ui", "scripts": {"dev": "vite"}}"#),
            ("tools/gen/package.json", r#"{"scripts": {"gen": "node gen.js"}}"#),
        ] {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), text).unwrap();
        }
        let detected = ide_run::detect(root);
        for (rel, script) in
            [("package.json", "test"), ("packages/ui/package.json", "dev"), ("tools/gen/package.json", "gen")]
        {
            let text = std::fs::read_to_string(root.join(rel)).unwrap();
            let target = find(rel, &text).into_iter().find(|t| t.name == script).unwrap();
            let c = config(&target, &root.join(rel), rel).unwrap();
            let listed = detected.iter().find(|d| d.id == c.id).unwrap_or_else(|| {
                panic!("{} not among {:?}", c.id, detected.iter().map(|d| &d.id).collect::<Vec<_>>())
            });
            assert_eq!(
                (&c.command, &c.args, &c.cwd, &c.name),
                (&listed.command, &listed.args, &listed.cwd, &listed.name)
            );
        }
    }

    #[test]
    fn a_javascript_test_runs_with_its_packages_runner_and_name_filter() {
        let dir = tempfile::tempdir().unwrap();
        let files = [
            ("unit/package.json", r#"{"scripts": {"test": "node --test"}}"#),
            ("unit/test/a.js", "describe('inventory', () => {\n  it('ships %s', () => {});\n});\n"),
            ("specs/package.json", r#"{"devDependencies": {"mocha": "^10"}}"#),
            ("specs/test/b.spec.js", "describe('pricing', () => {\n  it('adds (tax)', () => {});\n});\n"),
            ("specs/node_modules/.bin/mocha", ""),
            ("cart/package.json", r#"{"scripts": {"test": "jasmine"}}"#),
            ("cart/spec/cartSpec.js", "describe('cart', () => {\n  it('totals', () => {});\n});\n"),
            ("own/package.json", r#"{"devDependencies": {"jest": "^30"}}"#),
            ("own/test/c.test.js", "import { test } from 'node:test';\ntest('alone', () => {});\n"),
            ("web/package.json", r#"{"devDependencies": {"jest": "^30"}}"#),
            ("web/test/helper.js", "export const x = 1;\n"),
        ];
        for (rel, text) in files {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let run = |rel: &str, row: usize| {
            let text = std::fs::read_to_string(dir.path().join(rel)).unwrap();
            let found = find(rel, &text);
            config(&found[row], &dir.path().join(rel), rel).unwrap()
        };

        let node = run("unit/test/a.js", 1);
        assert_eq!((node.command.as_str(), node.args.clone()), ("node", vec!["--test".to_owned(), "test/a.js".into()]));
        assert_eq!(node.cwd.as_ref().unwrap().0, dir.path().join("unit"));
        assert_eq!(node.env["NODE_OPTIONS"], r#"--test-name-pattern="^inventory ships .*$""#);
        assert_eq!(node.extras.test_runner.as_deref(), Some("node-test"));
        let suite = run("unit/test/a.js", 0);
        assert_eq!(suite.env["NODE_OPTIONS"], r#"--test-name-pattern="^inventory""#);

        let mocha = run("specs/test/b.spec.js", 1);
        assert_eq!(mocha.command, dir.path().join("specs/node_modules/.bin/mocha").to_string_lossy());
        assert_eq!(mocha.args, ["test/b.spec.js", "--grep", r"^pricing adds \(tax\)$"]);
        let jasmine = run("cart/spec/cartSpec.js", 1);
        assert_eq!((jasmine.command.as_str(), jasmine.args.clone()), ("npx", vec!["jasmine".to_owned(), "spec/cartSpec.js".into(), "--filter=^cart totals$".into()]));
        assert_eq!(run("own/test/c.test.js", 0).command, "node", "the file's own node:test import wins");
        assert!(find("web/test/helper.js", "export const x = 1;\n").is_empty(), "no test calls, no icons");
    }

    #[test]
    fn jest_and_vitest_run_from_the_package_that_names_them_with_its_package_manager() {
        let dir = tempfile::tempdir().unwrap();
        let files = [
            (
                "package.json",
                r#"{"name": "top", "private": true, "workspaces": ["packages/*"], "devDependencies": {"jest": "^30"}}"#,
            ),
            ("node_modules/.bin/jest", ""),
            ("packages/ui/package.json", r#"{"name": "@acme/ui"}"#),
            ("packages/ui/src/button.test.js", "describe('button', () => {\n  test('clicks %s', () => {});\n});\n"),
            ("apps/site/package.json", r#"{"name": "site", "packageManager": "pnpm@9.1.0"}"#),
            ("apps/site/vite.config.js", "export default {\n  test: { environment: 'node' },\n};\n"),
            ("apps/site/test/home.test.js", "describe('home', () => {\n  it('renders', () => {});\n});\n"),
            ("tools/package.json", r#"{"scripts": {"test": "yarn vitest run"}, "packageManager": "yarn@4.2.0"}"#),
            ("tools/a.spec.mjs", "test('works', () => {});\n"),
        ];
        for (rel, text) in files {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let run = |rel: &str, row: usize| {
            let text = std::fs::read_to_string(dir.path().join(rel)).unwrap();
            config(&find(rel, &text)[row], &dir.path().join(rel), rel).unwrap()
        };
        let cwd =
            |c: &RunConfig| c.cwd.as_ref().unwrap().0.strip_prefix(dir.path()).unwrap().to_string_lossy().into_owned();

        // A workspace member without a runner of its own: the workspace's Jest, hoisted, from the root.
        let jest = run("packages/ui/src/button.test.js", 1);
        assert_eq!(jest.command, dir.path().join("node_modules/.bin/jest").to_string_lossy());
        assert_eq!(jest.args, ["packages/ui/src/button.test.js", "-t", "^button clicks .*$"]);
        assert_eq!((cwd(&jest), jest.is_test, jest.extras.test_runner.as_deref()), (String::new(), true, Some("jest")));
        assert_eq!(crate::testtree::framework_of(&jest), Some(crate::testtree::Framework::Js));

        // Vitest from a Vite configuration with a `test` section, not installed: the package manager runs it.
        let vitest = run("apps/site/test/home.test.js", 0);
        assert_eq!((vitest.command.as_str(), cwd(&vitest)), ("pnpm", "apps/site".to_owned()));
        assert_eq!(vitest.args, ["exec", "vitest", "run", "test/home.test.js", "-t", "^home"]);
        let yarn = run("tools/a.spec.mjs", 0);
        assert_eq!(
            (yarn.command.as_str(), yarn.args.clone()),
            ("yarn", vec!["vitest".to_owned(), "run".into(), "a.spec.mjs".into(), "-t".into(), "^works$".into()])
        );
        assert_eq!(yarn.debug_adapter.as_deref(), Some("js-debug"));
    }

    #[test]
    fn test_scripts_name_their_runner() {
        assert_eq!(script_runner("node --test --test-concurrency=1"), Some(JsRunner::NodeTest));
        assert_eq!(script_runner("node server.js --test"), None, "an argument of the program");
        assert_eq!(script_runner("tsc && mocha 'test/**/*.js'"), Some(JsRunner::Mocha));
        assert_eq!(script_runner("./node_modules/.bin/jasmine"), Some(JsRunner::Jasmine));
        assert_eq!(script_runner("vitest run"), Some(JsRunner::Vitest));
        assert_eq!(script_runner("cross-env CI=1 jest --ci"), Some(JsRunner::Jest));
    }
}
