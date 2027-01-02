//! Run targets of a Scala file: JUnit `@Test` methods, `test("…")` of ScalaTest's and MUnit's `FunSuite`, and the
//! tests and scopes of ScalaTest's spec styles ([`specs`]). sbt runs all of them; Gradle and Maven select classes and
//! JUnit methods only.

mod specs;

use crate::exec::targets::{Kind, Target};
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

macro_rules! patterns {
    ($($name:ident = $re:expr;)*) => {
        $(static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).expect("a valid pattern"));)*
    };
}
use patterns;

patterns! {
    PACKAGE = r"^package\s+(?:object\s+)?([\w.]+)";
    DECLARATION = r"^(?:@[\w.]+(?:\[[^\[\]]*\])?(?:\((?:[^()]|\([^()]*\))*\))?\s+)*(?:(?:final|sealed|private|open)\s+)*(?:class|object)\s+(\w+)\b";
    BASE = r"\bextends\s+([\w.]+)";
    JUNIT = r"^@(?:org\.junit\.(?:jupiter\.api\.)?)?Test\b";
    METHOD = r"\bdef\s+(\w+)\b";
    TEST = r"^test\s*\(";
    TEST_NAME = r#"^test\s*\(\s*("(?:[^"\\]|\\.)*")\s*\)"#;
    INTERPOLATOR = r"[\w]$";
    PROJECT = r#"(?m)\bval\s+(\w+)\s*(?::\s*Project\s*)?=\s*\(?\s*(?:project\b(?:\s*\.?\s*in\s*\(?\s*file\(\s*"([^"]*)"\s*\))?|Project\(\s*"[^"]*"\s*,\s*file\(\s*"([^"]*)"\s*\))"#;
}

/// How a test is selected after sbt's `--`.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Select {
    Class,
    Junit(String),
    Munit(String),
    /// The full names of the tests, of a scope or of one test.
    ScalaTest(Vec<String>),
    /// A `test("…")` of an unknown framework.
    Unknown,
}

#[derive(Clone, Copy, PartialEq)]
enum Framework {
    Munit,
    ScalaTest,
}

struct Suite {
    row: u32,
    name: String,
    class: String,
    framework: Option<Framework>,
}

impl Suite {
    fn target(&self, row: u32, kind: Kind, names: &[String]) -> Target {
        let mut name = self.name.clone();
        if !names.is_empty() {
            name = format!("{name}.{}", names.join(" "));
        }
        let path = std::iter::once(&self.class).chain(names).cloned().collect();
        Target { row, kind, name, path }
    }
}

/// The end of the string interpolation (`s"…"`) whose quote is at `at`, when it is closed.
fn interpolation_end(src: &[u8], at: usize, nested: usize) -> Option<usize> {
    if nested > 32 {
        return None;
    }
    let raw = src[at..].starts_with(b"\"\"\"");
    let quotes = if raw { 3 } else { 1 };
    let mut i = at + quotes;
    while i < src.len() {
        let c = src[i];
        if if raw { src[i..].starts_with(b"\"\"\"") } else { c == b'"' } {
            i += quotes;
            while raw && src.get(i) == Some(&b'"') {
                i += 1;
            }
            return Some(i);
        }
        let next = src.get(i + 1);
        if c == b'\n' && !raw {
            return None;
        }
        if c == b'\\' && !raw || c == b'$' && next == Some(&b'$') {
            i += 2;
        } else if c == b'$' && next == Some(&b'{') {
            // The expression can hold strings, braces and line breaks of its own.
            let mut depth = 0;
            i += 1;
            while i < src.len() {
                match src[i] {
                    b'{' => depth += 1,
                    b'}' if depth == 1 => break,
                    b'}' => depth -= 1,
                    b'"' => i = interpolation_end(src, i, nested + 1)? - 1,
                    _ => {}
                }
                i += 1;
            }
            i += 1;
        } else {
            i += 1;
        }
    }
    None
}

/// `src` with the contents of comments, strings and characters blanked; bytes and lines keep their places.
fn masked(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let blank = |out: &mut String, to: usize| {
        let from = out.len();
        out.extend(bytes[from..to].iter().map(|b| if *b == b'\n' { '\n' } else { ' ' }));
    };
    while let Some(c) = src[out.len()..].chars().next() {
        let i = out.len();
        let rest = &src[i..];
        let until = |needle: &str, skip: usize| rest[skip..].find(needle).map(|n| i + skip + n);
        if rest.starts_with("//") {
            blank(&mut out, until("\n", 0).unwrap_or(src.len()));
        } else if rest.starts_with("/*") {
            blank(&mut out, until("*/", 2).map_or(src.len(), |n| n + 2));
        } else if c == '`' && until("`", 1).is_some_and(|end| end > i + 1 && !src[i..end].contains('\n')) {
            // A quoted name can hold anything: `application/*`.
            out.push_str(&src[i..=until("`", 1).unwrap_or(i)]);
        } else if c == '"'
            && INTERPOLATOR.is_match(&src[src.floor_char_boundary(i.saturating_sub(4))..i])
            && let Some(end) = interpolation_end(bytes, i, 0)
        {
            out.push('"');
            blank(&mut out, end - 1);
            out.push('"');
        } else if rest.starts_with("\"\"\"") {
            let mut end = until("\"\"\"", 3).map_or(src.len(), |n| n + 3);
            // Quotes right before the closing ones belong to the string.
            while bytes.get(end) == Some(&b'"') {
                end += 1;
            }
            out.push_str("\"\"");
            blank(&mut out, end);
        } else if c == '"' || c == '\'' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] != c as u8 && bytes[j] != b'\n' {
                j += if bytes[j] == b'\\' { 2 } else { 1 };
            }
            let closed = bytes.get(j) == Some(&(c as u8));
            out.push(c);
            // Not closed on its line: a symbol (`'name`), or a string still being typed.
            if closed || c == '"' {
                blank(&mut out, j.min(bytes.len()));
            }
            if closed {
                out.push(c);
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

fn read(text: &str) -> Vec<(Target, Select)> {
    let mask = masked(text);
    let mut out: Vec<(Target, Select)> = Vec::new();
    let (mut package, mut imports) = (String::new(), String::new());
    let mut suite: Option<Suite> = None;
    let mut pending = false;
    let (mut depth, mut body_depth) = (0i32, 0i32);
    // Lines before this offset are the rest of a suite's heading, or a class nested in an indented body.
    let (mut skip_to, mut offset) = (0, 0);
    let mut suite_indent = 0;
    for (row, line) in mask.split('\n').enumerate() {
        let start = offset;
        offset += line.len() + 1;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let before = depth;
        depth += trimmed.bytes().map(|b| i32::from(b == b'{') - i32::from(b == b'}')).sum::<i32>();
        if before == 0 {
            if let Some(part) = PACKAGE.captures(trimmed) {
                package.push_str(&part[1]);
                package.push('.');
            }
            if trimmed.starts_with("import ") {
                imports.push_str(trimmed);
                imports.push('\n');
            }
        }
        if start < skip_to {
            continue;
        }
        if suite.is_some() && (before < body_depth || body_depth == 0 && indent(line) <= suite_indent) {
            suite = None;
        }
        if before == 0
            && let Some(declared) = DECLARATION.captures(trimmed)
        {
            let heading = start + indent(line);
            let body = specs::class_body(&mask, heading);
            if suite.is_some() {
                skip_to = body.map_or(0, |b| b.1);
                continue;
            }
            let from = body.map_or(0, |b| b.0);
            skip_to = from;
            body_depth = if from < offset { depth } else { i32::from(mask.as_bytes()[from - 1] == b'{') };
            suite_indent = indent(line);
            pending = false;
            let head = &mask[heading..from.max(offset).min(mask.len())];
            let base = BASE.captures(head).and_then(|c| c.get(1)).map_or("", |m| m.as_str());
            let imported = |of: &str| imports.lines().any(|l| l.starts_with(of));
            let framework = if base.starts_with("munit.") || base == "FunSuite" && imported("import munit.") {
                Some(Framework::Munit)
            } else if base.starts_with("org.scalatest.") || imported("import org.scalatest.") {
                Some(Framework::ScalaTest)
            } else {
                None
            };
            let name = declared[1].to_owned();
            let of = Suite { row: row as u32, class: format!("{package}{name}"), name, framework };
            if let Some((from, to)) = body.filter(|_| framework == Some(Framework::ScalaTest)) {
                let found = specs::specs(text, &mask, from, to);
                if !found.is_empty() {
                    out.push((of.target(of.row, Kind::Suite, &[]), Select::Class));
                }
                let (mut at, mut spec_row) = (start, of.row);
                for spec in found {
                    spec_row += mask.as_bytes()[at..spec.pos].iter().filter(|b| **b == b'\n').count() as u32;
                    at = spec.pos;
                    // One icon a line, for the outermost: a scope written on one line runs its tests.
                    if out.last().is_some_and(|(t, _)| t.row == spec_row) {
                        continue;
                    }
                    let kind = if spec.tests.is_some() { Kind::Suite } else { Kind::Test };
                    let tests = spec.tests.unwrap_or_else(|| vec![spec.path.join(" ")]);
                    out.push((of.target(spec_row, kind, &spec.path), Select::ScalaTest(tests)));
                }
            }
            suite = Some(of);
            continue;
        }
        let Some(of) = suite.as_ref().filter(|_| before == body_depth) else { continue };
        if JUNIT.is_match(trimmed) {
            pending = true;
            if !trimmed.contains("def ") {
                continue;
            }
        }
        let method = METHOD.captures(trimmed).filter(|_| pending).map(|c| c[1].to_owned());
        if !trimmed.starts_with('@') || method.is_some() {
            pending = false;
        }
        let (name, select) = if let Some(name) = method {
            (name.clone(), Select::Junit(name))
        } else if TEST.is_match(trimmed)
            && let Some(call) = TEST_NAME.captures(text[start..start + line.len()].trim())
            && let Ok(name) = serde_json::from_str::<String>(&call[1])
        {
            let select = match of.framework {
                Some(Framework::Munit) => Select::Munit(name.clone()),
                Some(Framework::ScalaTest) => Select::ScalaTest(vec![name.clone()]),
                None => Select::Unknown,
            };
            (name, select)
        } else {
            continue;
        };
        if out.last().is_none_or(|(t, _)| t.path[0] != of.class) {
            out.push((of.target(of.row, Kind::Suite, &[]), Select::Class));
        }
        out.push((of.target(row as u32, Kind::Test, &[name]), select));
    }
    out
}

pub fn targets(text: &str) -> Vec<Target> {
    read(text).into_iter().map(|(target, _)| target).collect()
}

/// The sbt build `file` belongs to, inside the project folder `project`.
fn sbt_root(file: &Path, project: &Path) -> Option<PathBuf> {
    let dirs = || file.ancestors().skip(1).take_while(|d| d.starts_with(project));
    let build = dirs().find(|d| d.join("project/build.properties").is_file());
    build.or_else(|| dirs().filter(|d| d.join("build.sbt").is_file()).last()).map(Path::to_path_buf)
}

fn project_dir<'a>(file: &'a Path, rel: &str) -> &'a Path {
    file.ancestors().nth(Path::new(rel).components().count()).unwrap_or(file)
}

/// `core/` for a file of the subproject `core` of the build at `root`, else nothing: the root project hands the task
/// to the projects it aggregates.
fn scope(root: &Path, file: &Path) -> String {
    let Ok(script) = std::fs::read_to_string(root.join("build.sbt")) else { return String::new() };
    let script = masked_comments(&script);
    let dirs: Vec<(String, String)> = PROJECT
        .captures_iter(&script)
        .map(|c| {
            let dir = c.get(2).or(c.get(3)).map_or(&c[1], |d| d.as_str());
            (c[1].to_owned(), dir.trim_start_matches("./").trim_end_matches('/').to_owned())
        })
        .collect();
    let inside = file.ancestors().skip(1).take_while(|d| *d != root).filter_map(|d| d.strip_prefix(root).ok());
    let owner = inside
        .map(|d| d.to_string_lossy().replace('\\', "/"))
        .find_map(|dir| dirs.iter().find(|(_, d)| *d == dir).map(|(id, _)| format!("{id}/")));
    owner.unwrap_or_default()
}

/// The build script without its `//` comments; the folders of its projects are strings.
fn masked_comments(script: &str) -> String {
    script.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n")
}

/// The `testOnly` task that runs `target`, a target of `text`. `None` when sbt can't select it.
fn task(target: &Target, text: &str) -> Option<String> {
    let select = read(text).into_iter().find(|(t, _)| t == target).map(|(_, select)| select)?;
    let quoted = |s: &str| serde_json::to_string(s).unwrap_or_default();
    let class = &target.path[0];
    // sbt splits a command at `;`.
    if target.path[1..].iter().any(|n| n.is_empty() || n.contains(['\r', '\n', ';'])) {
        return None;
    }
    let filter = match select {
        Select::Class => return Some(format!("testOnly {class}")),
        Select::Unknown => return None,
        Select::ScalaTest(names) if names.iter().any(|n| n.contains(['\r', '\n', ';'])) => return None,
        // `-t` takes one exact name; the substring filter (`-z`) could match other scopes.
        Select::ScalaTest(names) => names.iter().map(|n| format!("-t {}", quoted(n))).collect::<Vec<_>>().join(" "),
        // MUnit 1.0 cuts `--tests` names at `(`. Its full-name glob keeps punctuation except for `*`.
        Select::Munit(name) if !name.contains('*') => quoted(&format!("{class}.{name}")),
        Select::Junit(name) | Select::Munit(name) if !name.contains([',', '(']) => {
            quoted(&format!("--tests=^{}$", crate::testing::testtree::escape_regex(&name)))
        }
        Select::Junit(_) | Select::Munit(_) => return None,
    };
    Some(format!("testOnly {class} -- {filter}"))
}

/// What runs `target` in an sbt build: the build's folder and the command's only argument.
pub fn sbt_run(target: &Target, file: &Path, rel: &str, text: &str) -> Option<Result<(PathBuf, String), ()>> {
    let root = sbt_root(file, project_dir(file, rel))?;
    Some(task(target, text).map(|task| (root.clone(), format!("{}{task}", scope(&root, file)))).ok_or(()))
}

/// Whether Gradle and Maven can select `target`: a class, or a JUnit method.
pub fn selectable(target: &Target, text: &str) -> bool {
    target.path.len() == 1 || matches!(read(text).into_iter().find(|(t, _)| t == target), Some((_, Select::Junit(_))))
}

/// Drops the targets of the Scala file `file` that its build can't run.
pub fn retain_runnable(found: &mut Vec<Target>, file: &Path, rel: &str, text: &str) {
    if file.extension().is_none_or(|e| e != "scala") || found.is_empty() {
        return;
    }
    let sbt = sbt_root(file, project_dir(file, rel)).is_some();
    let all = read(text);
    found.retain(|t| {
        all.iter().find(|(of, _)| of == t).is_some_and(|(_, select)| match select {
            Select::Class | Select::Junit(_) => true,
            Select::Unknown => false,
            _ => sbt,
        })
    });
}

/// Whether the result at `path` is one of the target's at `of`. ScalaTest reports a suite's simple name.
pub fn covers(of: &[String], path: &[String]) -> bool {
    let (Some((class, names)), Some((suite, tests))) = (of.split_first(), path.split_first()) else { return false };
    (class == suite || class.rsplit('.').next() == Some(suite)) && tests.starts_with(names)
}

#[cfg(test)]
mod tests;
