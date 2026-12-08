//! Run targets of a file for the gutter play icons, found with line patterns as the web version does (`features/run/targets.ts`).

use ide_run::RunConfig;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Main,
    Test,
    Suite,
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

/// Whether run icons are looked for in files like `path`.
pub fn has_language(path: &Path) -> bool {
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
        )
    )
}

/// The targets of `text`, a file at `rel` (relative to the project); empty for languages without any.
pub fn find(rel: &str, text: &str) -> Vec<Target> {
    if text.len() > MAX_SCAN {
        return Vec::new();
    }
    match Path::new(rel).extension().and_then(|e| e.to_str()) {
        Some("rs") => rust(text, rel),
        Some("go") => go(text),
        Some("py") => python(text),
        Some("js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts") if js_is_test_file(rel) => js(text),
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
        Some("kt") if text.contains("io.kotest") => {
            let mut found = kotest(text);
            let rows: Vec<u32> = found.iter().map(|t| t.row).collect();
            found.extend(jvm(text, true).into_iter().filter(|t| !rows.contains(&t.row)));
            found.sort_by_key(|t| t.row);
            found
        }
        Some("kt" | "kts") => jvm(text, true),
        Some("cs") => csharp(text),
        _ => Vec::new(),
    }
}

pub fn label(t: &Target) -> String {
    if t.kind == Kind::Main { "main".into() } else { t.name.clone() }
}

pub fn title(t: &Target) -> String {
    match t.kind {
        Kind::Main => "Run 'main'".into(),
        Kind::Suite => format!("Run tests of '{}'", t.name),
        Kind::Test => format!("Run '{}'", t.name),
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
    let dir = file.parent()?;
    let mut command_override = None::<String>;
    let mut env = std::collections::BTreeMap::new();
    let (kind, command, args, test, cwd): (&str, &str, Vec<String>, bool, Option<&Path>) =
        match Path::new(rel).extension().and_then(|e| e.to_str())? {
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
    Some(RunConfig {
        id: format!("gutter:{rel}:{}", target.name),
        name: format!("{} {}", if test { "Test" } else { "Run" }, target.name),
        kind: kind.into(),
        command: command_override.unwrap_or_else(|| command.into()),
        args,
        cwd: cwd.map(Into::into),
        env,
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
}
