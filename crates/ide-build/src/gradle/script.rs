//! Reading build scripts without running Gradle.

use super::{GradleModel, GradleProject, normalize};
use crate::gradle::settings::literals;
use ide_core::gradle::strip_comments;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// `JavaLanguageVersion.of(21)` / `sourceCompatibility = JavaVersion.VERSION_17` in a build script.
pub fn script_java_version(text: &str) -> Option<u32> {
    let number = |s: &str| -> Option<u32> {
        let s = s.trim_start_matches([' ', '\t']);
        let s = s.strip_prefix('=').map_or(s, str::trim_start);
        let s = s.trim_start_matches([' ', '\t', '(', '"', '\'']);
        let s = s.strip_prefix("JavaVersion.VERSION_").unwrap_or(s);
        let s = s.strip_prefix("1_").or_else(|| s.strip_prefix("1.")).unwrap_or(s);
        s.chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok()
    };
    for key in ["JavaLanguageVersion.of(", "sourceCompatibility", "jvmToolchain("] {
        if let Some(v) = text.match_indices(key).find_map(|(i, _)| number(&text[i + key.len()..])) {
            return Some(v);
        }
    }
    None
}

/// Configurations whose dependencies are libraries (`testFixturesImplementation` ends in one).
const DEPENDENCY_CONFIGURATIONS: &[&str] = &[
    "implementation",
    "api",
    "compileOnly",
    "runtimeOnly",
    "compileOnlyApi",
    "annotationProcessor",
    "kapt",
    "ksp",
    "compile",
    "runtime",
    "testCompile",
    "testRuntime",
    "developmentOnly",
];

fn is_dependency_configuration(name: &str) -> bool {
    DEPENDENCY_CONFIGURATIONS.iter().any(|c| {
        name == *c || {
            let mut cap = c.chars();
            let first = cap.next().map(|f| f.to_ascii_uppercase()).into_iter();
            let capitalised: String = first.chain(cap).collect();
            name.len() > c.len() && name.ends_with(&capitalised)
        }
    })
}

/// `(group, artifact, version)` of the external dependencies a build script declares:
/// `implementation 'g:a:v'`, `api("g:a:v:classifier@jar")`, the map notation
/// `implementation group: 'g', name: 'a', version: 'v'` (Groovy) / `group = "g", …` (Kotlin),
/// and whole-statement references into an `ext` map from an applied script
/// (`compile libraries.exampleCommon`, see [`assigned_map`]).
/// Versions written as `${gsonVersion}` are filled in from `properties` (`ext` values, see
/// [`script_properties`]); ranges, unknown names and catalog aliases (`libs.x`) are skipped.
pub fn script_dependencies(text: &str, properties: &BTreeMap<String, String>) -> Vec<(String, String, String)> {
    let text = strip_comments(text);
    let mut out = Vec::new();
    for line in text.lines().flat_map(statements) {
        let line = line.trim_start();
        let name: String = line.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        if name.is_empty() || !is_dependency_configuration(&name) {
            continue;
        }
        let rest = &line[name.len()..];
        let lits = literals(rest);
        let map_value = |key: &str| -> Option<String> {
            let i = rest.find(key)?;
            let after = rest[i + key.len()..].trim_start().strip_prefix([':', '='])?;
            literals(after).into_iter().next()
        };
        let split = |l: &str| {
            let l = l.split('@').next().unwrap_or(l);
            let mut parts = l.split(':');
            Some((parts.next()?.to_owned(), parts.next()?.to_owned(), parts.next()?.to_owned()))
        };
        let coordinates: Vec<(String, String, String)> =
            match (map_value("group"), map_value("name"), map_value("version")) {
                (Some(g), Some(a), Some(v)) => vec![(g, a, v)],
                _ => match lits.first() {
                    Some(l) => split(l).into_iter().collect(),
                    None => {
                        // `compile libraries.exampleCommon`: the whole statement references an
                        // entry of an `ext` map from an applied script (a shared libraries.gradle).
                        // The entry holds the full coordinate, or one per line for a list entry,
                        // its versions interpolated from the sibling entries.
                        let name = rest.trim_start();
                        let value = (!name.is_empty() && !name.contains([' ', '\t', '(']) && name.contains('.'))
                            .then(|| {
                                properties
                                    .get(name)
                                    .or_else(|| name.rsplit('.').next().and_then(|last| properties.get(last)))
                            })
                            .flatten();
                        value
                            .map(|value| interpolate(value, properties))
                            .map(|value| value.lines().filter_map(split).collect())
                            .unwrap_or_default()
                    }
                },
            };
        for (g, a, v) in coordinates {
            let v = interpolate(&v, properties);
            let plain = |s: &str| {
                !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
            };
            if plain(&g) && plain(&a) && plain(&v) && !v.contains('+') {
                out.push((g, a, v));
            }
        }
    }
    out
}

/// `line` split at `{` and `;` outside quoted strings, so a `${version}` stays in one piece.
pub(super) fn statements(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < line.len() {
        let Some(c) = line[index..].chars().next() else { break };
        if c == '"' || c == '\'' {
            index += literal(&line[index..]).map_or(line.len() - index, |(_, used)| used);
            continue;
        }
        if matches!(c, '{' | '}' | ';' | '\n') {
            out.push(&line[start..index]);
            start = index + c.len_utf8();
        }
        index += c.len_utf8();
    }
    out.push(&line[start..]);
    out
}

/// `apply from: 'x.gradle'` (Groovy) and `apply(from = "x.gradle.kts")` (Kotlin DSL)
/// targets, as written in the script.
pub fn applied_scripts(text: &str) -> Vec<String> {
    let text = strip_comments(text);
    let mut out = Vec::new();
    for (index, word) in code_words(&text) {
        if word != "apply" || !starts_word(&text, index) {
            continue;
        }
        let mut rest = text[index + "apply".len()..].trim_start();
        if let Some(inner) = rest.strip_prefix('(') {
            rest = inner.trim_start();
        }
        let Some(rest) = rest.strip_prefix("from") else { continue };
        let Some(rest) = rest.trim_start().strip_prefix(':').or_else(|| rest.trim_start().strip_prefix('=')) else {
            continue;
        };
        let mut rest = rest.trim_start();
        if let Some(inner) = rest.strip_prefix("file") {
            let inner = inner.trim_start();
            if let Some(inner) = inner.strip_prefix('(') {
                rest = inner.trim_start();
            }
        }
        if let Some((path, _)) = literal(rest) {
            out.push(path);
        }
    }
    out
}

/// Literal extra properties declared by Groovy's `ext` or Kotlin's `extra`.
pub fn script_properties(text: &str) -> BTreeMap<String, String> {
    let text = strip_comments(text);
    let mut out = BTreeMap::new();
    for (index, word) in code_words(&text) {
        if !starts_word(&text, index) {
            continue;
        }
        let rest = text[index + word.len()..].trim_start();
        if word == "val" || word == "var" {
            let (name, rest) = identifier(rest);
            let Some(rest) = rest.trim_start().strip_prefix("by").map(str::trim_start) else { continue };
            let Some(rest) = rest.strip_prefix("extra").map(str::trim_start) else { continue };
            if let Some(rest) = rest.strip_prefix('(')
                && let Some((value, used)) = literal(rest.trim_start())
                && rest.trim_start()[used..].trim_start().starts_with(')')
                && !name.is_empty()
            {
                out.insert(name.to_owned(), value);
            }
            continue;
        }
        if word != "ext" && word != "extra" {
            continue;
        }
        if let Some(block) = rest.strip_prefix('{') {
            if let Some(end) = matching_brace(block) {
                out.extend(assignments(&block[..end]));
            }
        } else if let Some(rest) = rest.strip_prefix('.') {
            let (name, rest) = identifier(rest);
            if let Some(value) = assigned_literal(rest)
                && !name.is_empty()
            {
                out.insert(name.to_owned(), value);
            } else if !name.is_empty()
                && let Some(entries) = assigned_map(rest)
            {
                // `ext.versions = [ springBoot : '2.0.8', … ]`: entries are stored as
                // `<map>.<key>` so a `${versions.springBoot}` reference finds them.
                for (key, value) in entries {
                    out.insert(format!("{name}.{key}"), value);
                }
            }
        } else if let Some(rest) = rest.strip_prefix('[')
            && let Some((name, used)) = literal(rest.trim_start())
            && let Some(rest) = rest.trim_start()[used..].trim_start().strip_prefix(']')
            && let Some(value) = assigned_literal(rest)
        {
            out.insert(name, value);
        }
    }
    out
}

pub(crate) fn file_properties(build_dir: &Path) -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(build_dir.join("gradle.properties")).unwrap_or_default();
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.starts_with(['#', '!']) {
                return None;
            }
            let separator = line.find(|c: char| c == '=' || c == ':' || c.is_whitespace())?;
            let (key, rest) = line.split_at(separator);
            let value = rest.trim_start().trim_start_matches(['=', ':']).trim_start();
            (!key.is_empty()).then(|| (key.to_owned(), value.to_owned()))
        })
        .collect()
}

/// The build script of a project and, recursively, the scripts it applies with `apply from`,
/// read from disk: absolute path and text. Targets that do not exist are skipped.
pub fn scripts_of(root: &Path, project_dir: &Path, build_dir: &Path, build_file: &Path) -> Vec<(PathBuf, String)> {
    const MAX_SCRIPTS: usize = 256;
    const MAX_DEPTH: usize = 32;
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let first = normalize(&root.join(build_file));
    let Ok(identity) = dunce::canonicalize(&first) else { return out };
    seen.insert(identity);
    let mut stack = vec![(first, 0)];
    while let Some((path, depth)) = stack.pop() {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        if depth < MAX_DEPTH {
            let mut targets = Vec::new();
            for spec in applied_scripts(&text) {
                if seen.len() >= MAX_SCRIPTS {
                    break;
                }
                if let Some(target) = resolve_script(&spec, &path, project_dir, build_dir)
                    && let Ok(identity) = dunce::canonicalize(&target)
                    && seen.insert(identity)
                {
                    targets.push((target, depth + 1));
                }
            }
            stack.extend(targets.into_iter().rev());
        }
        out.push((path, text));
    }
    out
}

/// Relative targets are project-scoped, with a lenient fallback beside the applying script.
pub(super) fn resolve_script(spec: &str, script: &Path, project_dir: &Path, build_dir: &Path) -> Option<PathBuf> {
    let spec = spec.trim();
    if spec.contains("://") {
        return None;
    }
    let properties = BTreeMap::from([
        ("rootDir".into(), build_dir.to_string_lossy().into_owned()),
        ("rootProject.projectDir".into(), build_dir.to_string_lossy().into_owned()),
        ("projectDir".into(), project_dir.to_string_lossy().into_owned()),
    ]);
    let spec = interpolate(spec, &properties);
    if spec.contains('$') {
        return None;
    }
    let path = Path::new(&spec);
    if path.is_absolute() {
        return path.is_file().then(|| normalize(path));
    }
    let project_path = normalize(&project_dir.join(path));
    if project_path.is_file() {
        return Some(project_path);
    }
    let path = normalize(&script.parent()?.join(path));
    path.is_file().then_some(path)
}

pub(crate) fn project_build_dir(root: &Path, model: &GradleModel, project: &GradleProject) -> PathBuf {
    let dir = project.build.as_ref().and_then(|build| model.projects.iter().find(|p| &p.path == build));
    root.join(dir.map_or(&model.dir, |p| &p.dir))
}

/// `2.8.9` for `${gsonVersion}` / `$gsonVersion` / `${ext.gsonVersion}`; unknown names and
/// expressions are left as written, so ranges and catalogs stay skipped.
fn interpolate(value: &str, properties: &BTreeMap<String, String>) -> String {
    if !value.contains('$') {
        return value.to_owned();
    }
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        let braced = chars.peek() == Some(&'{');
        if braced {
            chars.next();
        }
        let mut name = String::new();
        if braced {
            for n in chars.by_ref() {
                if n == '}' {
                    break;
                }
                name.push(n);
            }
        } else {
            while let Some(&n) = chars.peek() {
                if n.is_alphanumeric() || n == '_' || n == '.' {
                    name.push(n);
                    chars.next();
                } else {
                    break;
                }
            }
        }
        let key = name.strip_prefix("ext.").or_else(|| name.strip_prefix("extra.")).unwrap_or(&name);
        let bracket = name.strip_prefix("ext[").or_else(|| name.strip_prefix("extra[")).and_then(|rest| {
            let (key, used) = literal(rest.trim_start())?;
            (rest.trim_start()[used..].trim() == "]").then_some(key)
        });
        match properties.get(bracket.as_deref().unwrap_or(key)) {
            Some(v) if !name.is_empty() => out.push_str(v),
            _ => {
                out.push('$');
                if braced {
                    out.push('{');
                }
                out.push_str(&name);
                if braced {
                    out.push('}');
                }
            }
        }
    }
    out
}

/// Whether `index` starts a whole word in `text` (not `reapply`, `my.apply`).
fn starts_word(text: &str, index: usize) -> bool {
    text[..index].chars().next_back().is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '.'))
}

/// Identifiers outside quoted strings, with their byte positions.
fn code_words(text: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut index = 0;
    while index < text.len() {
        let Some(c) = text[index..].chars().next() else { break };
        if c == '"' || c == '\'' {
            index += literal(&text[index..]).map_or(text.len() - index, |(_, used)| used);
        } else if c.is_alphabetic() || c == '_' {
            let (word, _) = identifier(&text[index..]);
            out.push((index, word));
            index += word.len();
        } else {
            index += c.len_utf8();
        }
    }
    out
}

fn identifier(text: &str) -> (&str, &str) {
    let end = text.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(text.len());
    text.split_at(end)
}

fn assigned_literal(text: &str) -> Option<String> {
    let rest = text.trim_start().strip_prefix('=')?.trim_start();
    let (value, used) = literal(rest)?;
    // Do not turn a computed value (`'1.' + suffix`) into a concrete version.
    let tail = rest[used..].trim_start_matches([' ', '\t', '\r']);
    (tail.is_empty() || tail.starts_with(['\n', ';', '}'])).then_some(value)
}

/// The entries of a Groovy map literal (`= [ key : 'value', … ]`), each `key` paired with
/// the first quoted literal of its entry (`dependencies.create("g:a:v") { … }` included).
fn assigned_map(text: &str) -> Option<Vec<(String, String)>> {
    let rest = text.trim_start().strip_prefix('=')?.trim_start();
    let inner = rest.strip_prefix('[')?;
    let mut depth = 0usize;
    let mut end = None;
    let mut chars = inner.char_indices().peekable();
    while let Some((index, c)) = chars.next() {
        match c {
            '"' | '\'' => {
                for (_, skipped) in chars.by_ref() {
                    if skipped == c {
                        break;
                    }
                }
            }
            '[' => depth += 1,
            ']' => {
                if depth == 0 {
                    // Closes the map itself; nested `]` (array-valued entries) just unwind.
                    end = Some(index);
                    break;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    let inner = &inner[..end?];
    let mut out = Vec::new();
    for statement in map_entries(inner) {
        let (name, rest) = identifier(statement.trim_start());
        if name.is_empty() {
            continue;
        }
        // A list entry (`poi : ["g:a:v", "g:b:v"]`) adds each of its coordinates, one per line.
        let value = if rest.trim_start().strip_prefix(':').is_some_and(|v| v.trim_start().starts_with('[')) {
            literals(rest).join("\n")
        } else {
            let Some(value) = literals(rest).into_iter().next() else { continue };
            value
        };
        if value.is_empty() {
            continue;
        }
        out.push((name.to_owned(), value));
    }
    Some(out)
}

/// The entries of a map literal's body: split at the commas outside strings and nested
/// `[…]`, `(…)` and `{…}`, so a list or a closure stays in its entry across lines.
fn map_entries(inner: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut start, mut depth, mut index) = (0, 0usize, 0);
    while index < inner.len() {
        let Some(c) = inner[index..].chars().next() else { break };
        match c {
            '"' | '\'' => {
                index += literal(&inner[index..]).map_or(inner.len() - index, |(_, used)| used);
                continue;
            }
            '[' | '(' | '{' => depth += 1,
            ']' | ')' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(&inner[start..index]);
                start = index + 1;
            }
            _ => {}
        }
        index += c.len_utf8();
    }
    out.push(&inner[start..]);
    out
}

/// The quoted string at the start of `s`, and how many bytes it spans.
pub(super) fn literal(s: &str) -> Option<(String, usize)> {
    let quote = s.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let rest = &s[quote.len_utf8()..];
    let mut index = 0;
    while index < rest.len() {
        let c = rest[index..].chars().next()?;
        if c == quote {
            return Some((rest[..index].to_owned(), quote.len_utf8() + index + c.len_utf8()));
        }
        if c == '\\' {
            index += c.len_utf8();
            index += rest[index..].chars().next()?.len_utf8();
        } else if quote == '"' && rest[index..].starts_with("${") {
            index += 2;
            index += matching_brace(&rest[index..])? + 1;
        } else {
            index += c.len_utf8();
        }
    }
    None
}

/// Byte index of the `}` closing a `{` that was already consumed, ignoring quoted text.
fn matching_brace(text: &str) -> Option<usize> {
    let mut depth = 1usize;
    let mut index = 0;
    while index < text.len() {
        let c = text[index..].chars().next()?;
        if c == '"' || c == '\'' {
            index += literal(&text[index..])?.1;
            continue;
        }
        if c == '{' {
            depth += 1;
        } else if c == '}' {
            depth -= 1;
            if depth == 0 {
                return Some(index);
            }
        }
        index += c.len_utf8();
    }
    None
}

/// `name = 'value'` pairs in `text`.
fn assignments(text: &str) -> Vec<(String, String)> {
    statements(text)
        .into_iter()
        .filter_map(|statement| {
            let (name, rest) = identifier(statement.trim_start());
            let value = assigned_literal(rest)?;
            (!name.is_empty()).then(|| (name.to_owned(), value))
        })
        .collect()
}
