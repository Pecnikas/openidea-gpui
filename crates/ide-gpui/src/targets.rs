//! Run targets of a file for the gutter play icons, found with line patterns as the web version does (`features/run/targets.ts`).

use ide_run::RunConfig;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Main,
    Test,
    Suite,
    /// The whole file is the program (`node main.js`); not drawn in the gutter.
    File,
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
    let mut mods: Vec<(String, i32)> = Vec::new();
    let (mut depth, mut test, mut cfg_test) = (0i32, false, false);
    for (row, raw) in text.lines().enumerate() {
        let line = code_only(raw);
        let t = line.trim();
        if t.starts_with("#[test]")
            || t.starts_with("#[tokio::test")
            || t.starts_with("#[rstest")
            || t.starts_with("#[test_case")
            || t.starts_with("#[async_std::test")
        {
            test = true;
        }
        if t.starts_with("#[cfg(test)]") {
            cfg_test = true;
        }
        let body = strip(t, &["pub", "async", "unsafe"]);
        let body =
            if body.starts_with('(') { body.split_once(')').map_or(body, |(_, r)| r.trim_start()) } else { body };
        let body = strip(body, &["async", "unsafe"]);
        if let Some(name) = body.strip_prefix("fn ").and_then(ident) {
            let mut path = prefix.clone();
            path.extend(mods.iter().map(|m| m.0.clone()));
            if test {
                path.push(name.into());
                out.push(Target { row: row as u32, kind: Kind::Test, name: name.into(), path });
            } else if name == "main" && depth == 0 && binary {
                out.push(Target { row: row as u32, kind: Kind::Main, name: "main".into(), path: Vec::new() });
            }
            test = false;
            cfg_test = false;
        } else if let Some(name) = body.strip_prefix("mod ").and_then(ident).filter(|_| body.contains('{')) {
            let mut path = prefix.clone();
            path.extend(mods.iter().map(|m| m.0.clone()));
            path.push(name.into());
            if cfg_test || name == "tests" {
                out.push(Target { row: row as u32, kind: Kind::Suite, name: name.into(), path });
            }
            mods.push((name.into(), depth));
            test = false;
            cfg_test = false;
        } else if !t.is_empty() && !t.starts_with("#[") && !t.starts_with("//") {
            test = false;
            cfg_test = false;
        }
        for c in line.chars() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    while mods.last().is_some_and(|m| m.1 >= depth) {
                        mods.pop();
                    }
                }
                _ => {}
            }
        }
    }
    out
}

fn go(text: &str) -> Vec<Target> {
    let main = text.lines().any(|l| l.trim() == "package main");
    text.lines()
        .enumerate()
        .filter_map(|(row, l)| {
            let rest = l.strip_prefix("func ")?;
            let name = ident(rest)?;
            let row = row as u32;
            let test = (name.starts_with("Test") || name.starts_with("Example")) && rest[name.len()..].starts_with('(');
            if test && rest.contains("testing.T") {
                Some(Target { row, kind: Kind::Test, name: name.into(), path: Vec::new() })
            } else if name == "main" && main && rest.starts_with("main()") {
                Some(Target { row, kind: Kind::Main, name: "main".into(), path: Vec::new() })
            } else {
                None
            }
        })
        .collect()
}

fn python(text: &str) -> Vec<Target> {
    let mut out = Vec::new();
    for (row, l) in text.lines().enumerate() {
        let t = l.trim_start();
        let row = row as u32;
        let t = t.strip_prefix("async ").unwrap_or(t);
        if let Some(name) = t.strip_prefix("def ").and_then(ident).filter(|n| n.starts_with("test")) {
            out.push(Target { row, kind: Kind::Test, name: name.into(), path: Vec::new() });
        } else if let Some(name) = t.strip_prefix("class ").and_then(ident).filter(|n| n.starts_with("Test")) {
            out.push(Target { row, kind: Kind::Suite, name: name.into(), path: Vec::new() });
        } else if l.starts_with("if __name__") && l.contains("__main__") {
            out.push(Target { row, kind: Kind::Main, name: "main".into(), path: Vec::new() });
        }
    }
    out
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

/// Whether run icons are looked for in files like `path`.
pub fn has_language(path: &Path) -> bool {
    is_package_json(&path.to_string_lossy())
        || matches!(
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
            )
        )
}

/// The targets of `text`, a file at `rel` (relative to the project); empty for languages without any.
pub fn find(rel: &str, text: &str) -> Vec<Target> {
    if text.len() > MAX_SCAN {
        return Vec::new();
    }
    if is_package_json(rel) {
        return package_scripts(text)
            .into_iter()
            .map(|(row, name)| Target { row, kind: Kind::Script, name: name.clone(), path: Vec::new() })
            .collect();
    }
    match Path::new(rel).extension().and_then(|e| e.to_str()) {
        Some("rs") => rust(text, rel),
        Some("go") => go(text),
        Some("py") => python(text),
        Some("js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts") if js_is_test_file(rel) || in_test_folder(rel) => {
            js(text)
        }
        Some("php") if rel.ends_with("Test.php") || rel.starts_with("test") || rel.contains("/test") => php(text),
        Some("rb")
            if rel.ends_with("_test.rb")
                || rel.contains("test_")
                || rel.starts_with("test")
                || rel.contains("/test") =>
        {
            ruby(text)
        }
        Some("java") => jvm(text, false),
        Some("kt" | "kts") => jvm(text, true),
        Some("cs") => csharp(text),
        _ => Vec::new(),
    }
}

pub fn label(t: &Target) -> String {
    if t.kind == Kind::Main { "main".into() } else { t.name.clone() }
}

/// The file itself as a program, for files run whole (JavaScript: `node <file>`), when it is not a test file.
pub fn file_target(rel: &str) -> Option<Target> {
    let ext = Path::new(rel).extension()?.to_str()?;
    if !matches!(ext, "js" | "mjs" | "cjs") || js_is_test_file(rel) {
        return None;
    }
    let name = Path::new(rel).file_name()?.to_string_lossy().into_owned();
    Some(Target { row: 0, kind: Kind::File, name, path: Vec::new() })
}

/// What Run Context Configuration runs in a file: its `main`, else its first suite, else the file itself.
pub fn context_target(rel: &str, found: &[Target]) -> Option<Target> {
    found
        .iter()
        .find(|t| t.kind == Kind::Main)
        .or_else(|| found.iter().find(|t| t.kind == Kind::Suite))
        .cloned()
        .or_else(|| file_target(rel))
}

/// `node <file>` from its package folder, debugged with js-debug (web `jsRuntime` in `producers.ts`).
fn node_file_config(target: &Target, file: &Path, rel: &str) -> Option<RunConfig> {
    file_target(rel)?;
    let cwd = package_dir(file)?;
    let script = file.strip_prefix(cwd).ok()?.to_string_lossy().into_owned();
    Some(RunConfig {
        id: format!("node:{rel}"),
        name: target.name.clone(),
        kind: "node".into(),
        command: "node".into(),
        args: vec![script],
        cwd: Some(cwd.to_path_buf().into()),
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

pub fn js_runner(file: &Path) -> Option<JsRunner> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    if text.contains("'node:test'") || text.contains("\"node:test\"") {
        return Some(JsRunner::NodeTest);
    }
    let dir = package_dir(file)?;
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
    let config = |prefix: &str| names.iter().any(|n| n.starts_with(prefix));
    if config("vitest.config.") {
        Some(JsRunner::Vitest)
    } else if config("jest.config.") {
        Some(JsRunner::Jest)
    } else if config(".mocharc") {
        Some(JsRunner::Mocha)
    } else if dir.join("spec/support/jasmine.json").is_file() {
        Some(JsRunner::Jasmine)
    } else {
        None
    }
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

/// The package's own binary of a tool (`node_modules/.bin`, also hoisted to a workspace's root), else `npx <tool>`.
fn local_tool(dir: &Path, tool: &str) -> (String, Vec<String>) {
    match dir.ancestors().map(|d| d.join("node_modules/.bin").join(tool)).find(|b| b.is_file()) {
        Some(bin) => (bin.to_string_lossy().into_owned(), Vec::new()),
        None => ("npx".into(), vec![tool.to_owned()]),
    }
}

/// A test or suite of a node:test, Mocha or Jasmine package: that runner on the file from the package folder, with
/// its own name filter; the IDE's reporter (`jsrecords`) puts the results in the tree.
fn js_records_config(target: &Target, file: &Path, rel: &str) -> Option<RunConfig> {
    let runner = js_runner(file)?;
    let dir = package_dir(file)?;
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
        JsRunner::Jest | JsRunner::Vitest => return None,
    };
    let mut extras = ide_run::RunExtras::default();
    extras.test_runner = Some(name.to_owned());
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
fn script_config(target: &Target, file: &Path, rel: &str) -> Option<RunConfig> {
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

pub fn title(t: &Target) -> String {
    match t.kind {
        Kind::Main => "Run 'main'".into(),
        Kind::Suite => format!("Run tests of '{}'", t.name),
        Kind::Test | Kind::File | Kind::Script => format!("Run '{}'", t.name),
    }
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

/// The configuration that runs `target`; `file` is the absolute path, `rel` the one inside the project.
pub fn config(target: &Target, file: &Path, rel: &str) -> Option<RunConfig> {
    match target.kind {
        Kind::File => return node_file_config(target, file, rel),
        Kind::Script => return script_config(target, file, rel),
        _ => {}
    }
    let dir = file.parent()?;
    let mut command_override = None::<String>;
    let (kind, command, args, test, cwd): (&str, &str, Vec<String>, bool, Option<&Path>) =
        match Path::new(rel).extension().and_then(|e| e.to_str())? {
            "rs" => match target.kind {
                Kind::File | Kind::Script => return None,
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
                Kind::Test => (
                    "cargo",
                    "cargo",
                    vec!["test".into(), "--".into(), target.path.join("::"), "--exact".into()],
                    true,
                    None,
                ),
            },
            "go" => match target.kind {
                Kind::Main => ("go", "go", vec!["run".into(), ".".into()], false, Some(dir)),
                _ => ("go", "go", vec!["test".into(), "-run".into(), format!("^{}$", target.name)], true, Some(dir)),
            },
            "py" => match target.kind {
                Kind::Main => ("python", "python3", vec![file.to_string_lossy().into_owned()], false, Some(dir)),
                _ => (
                    "pytest",
                    "python3",
                    vec![
                        "-m".into(),
                        "pytest".into(),
                        file.to_string_lossy().into_owned(),
                        "-k".into(),
                        target.name.clone(),
                    ],
                    true,
                    Some(dir),
                ),
            },
            "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts" => {
                if let Some(config) = js_records_config(target, file, rel) {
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
            "rb" => {
                let mut args = vec!["-Itest".to_owned(), rel.to_owned()];
                if target.kind == Kind::Test {
                    args.extend(["-n".into(), target.path[1].clone()]);
                }
                ("ruby", "ruby", args, true, None)
            }
            "java" | "kt" | "kts" => {
                let root = file.ancestors().find(|d| {
                    d.join("pom.xml").exists() || d.join("build.gradle").exists() || d.join("build.gradle.kts").exists()
                })?;
                let class = target.path.first()?;
                let selector = match target.kind {
                    Kind::Test => format!("{class}#{}", target.path[1]),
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
    Some(RunConfig {
        id: format!("gutter:{rel}:{}", target.name),
        name: format!("{} {}", if test { "Test" } else { "Run" }, target.name),
        kind: kind.into(),
        command: command_override.unwrap_or_else(|| command.into()),
        args,
        cwd: cwd.map(Into::into),
        env: Default::default(),
        detected: false,
        is_test: test,
        debug_adapter: (kind == "go").then(|| "delve".to_owned()),
        allow_parallel: false,
        extras: Default::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn go_and_python_targets() {
        let go = find("a_test.go", "package main\n\nfunc TestAdd(t *testing.T) {\n}\nfunc main() {\n}\n");
        assert_eq!(summary(&go), [(2, Kind::Test, "".into()), (4, Kind::Main, "".into())]);
        let py = find(
            "t.py",
            "class TestX:\n    def test_a(self):\n        pass\n\nif __name__ == \"__main__\":\n    pass\n",
        );
        assert_eq!(summary(&py), [(0, Kind::Suite, "".into()), (1, Kind::Test, "".into()), (4, Kind::Main, "".into())]);
        assert!(find("a.txt", "fn main() {}").is_empty());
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
            assert_eq!((t.kind, title(&t)), (Kind::File, format!("Run '{}'", rel.rsplit('/').next().unwrap())));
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

        // A test file runs its tests, a TypeScript or JSX file is not run as a program.
        let test = "describe('a', () => {});\n";
        assert_eq!(context_target("src/a.test.js", &find("src/a.test.js", test)).unwrap().kind, Kind::Suite);
        assert!(context_target("src/a.ts", &find("src/a.ts", "")).is_none());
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
    fn a_test_runs_through_cargo_with_its_module_path() {
        let t = find("src/lib.rs", "mod tests {\n    #[test]\n    fn adds() {}\n}\n");
        let args = |t: &Target| config(t, Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap().args;
        assert_eq!(args(&t[1]), ["test", "--", "tests::adds", "--exact"]);
        assert_eq!(args(&t[0]), ["test", "--", "tests::"], "a module runs its own tests, not `more_tests`");
        assert!(config(&t[1], Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap().is_test);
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
    fn test_scripts_name_their_runner() {
        assert_eq!(script_runner("node --test --test-concurrency=1"), Some(JsRunner::NodeTest));
        assert_eq!(script_runner("node server.js --test"), None, "an argument of the program");
        assert_eq!(script_runner("tsc && mocha 'test/**/*.js'"), Some(JsRunner::Mocha));
        assert_eq!(script_runner("./node_modules/.bin/jasmine"), Some(JsRunner::Jasmine));
        assert_eq!(script_runner("vitest run"), Some(JsRunner::Vitest));
        assert_eq!(script_runner("cross-env CI=1 jest --ci"), Some(JsRunner::Jest));
    }
}
