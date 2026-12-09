//! Kotlin Multiplatform: the source set a file belongs to (`src/commonMain/kotlin/…`) and the `expect` / `actual`
//! declarations that pair across source sets, for the status bar and the gutter arrows.

use ide_core::Pos;
use std::path::{Path, PathBuf};

/// The module folder and source set of a Kotlin file under `src/<set>/kotlin` (or `src/<set>/java`); `main` and `test`
/// of a plain JVM module are left out: only multiplatform-style names (`commonMain`, `jvmTest`, …) are shown.
pub fn source_set(path: &Path) -> Option<(PathBuf, String)> {
    let parts: Vec<_> = path.components().collect();
    let at = parts.iter().rposition(|c| c.as_os_str() == "src")?;
    let set = parts.get(at + 1)?.as_os_str().to_str()?;
    let lang = parts.get(at + 2)?.as_os_str();
    if !(lang == "kotlin" || lang == "java") || parts.len() <= at + 3 {
        return None;
    }
    let multiplatform = set.len() > 4 && (set.ends_with("Main") || set.ends_with("Test"));
    multiplatform.then(|| (parts[..at].iter().collect(), set.to_owned()))
}

const KINDS: [&str; 7] = ["fun", "class", "interface", "object", "val", "var", "typealias"];

/// What tells declarations of one name apart: functions, properties and classifiers (a class may be actual as a
/// typealias), the receiver, and a function's parameter types (unknown when its parameters go on past the line).
#[derive(Debug, PartialEq)]
struct Shape {
    kind: u8,
    receiver: String,
    params: Option<Vec<String>>,
}

impl Shape {
    fn pairs(&self, other: &Shape) -> bool {
        self.kind == other.kind
            && self.receiver == other.receiver
            && (self.params.is_none() || other.params.is_none() || self.params == other.params)
    }
}

/// The parameter types of the list `(x: Int, y: String = "")` at the start of `rest`, without spaces; None when the
/// list does not close on this line.
fn parameter_types(rest: &str) -> Option<Vec<String>> {
    let inner = rest.trim_start().strip_prefix('(')?;
    let mut depth = 0;
    let mut params = vec![String::new()];
    for c in inner.chars() {
        match c {
            ')' if depth == 0 => {
                let types = params.iter().filter(|p| !p.trim().is_empty()).map(|p| {
                    let ty = p.split_once(':').map_or(p.as_str(), |(_, t)| t);
                    let ty = ty.split('=').next().unwrap_or(ty);
                    ty.split_whitespace().collect::<String>()
                });
                return Some(types.collect());
            }
            '(' | '<' | '[' => depth += 1,
            ')' | '>' | ']' if depth > 0 => depth -= 1,
            ',' if depth == 0 => {
                params.push(String::new());
                continue;
            }
            _ => {}
        }
        params.last_mut()?.push(c);
    }
    None
}

/// The `expect` (or `actual`) declarations of `text`: (row, column of the name, name). A declaration is named by the
/// word after its keyword (`fun`, `class`, …); an extension function `fun Foo.bar` is `bar`.
pub fn declarations(text: &str, modifier: &str) -> Vec<(u32, u32, String)> {
    shaped_declarations(text, modifier).into_iter().map(|(row, col, name, _)| (row, col, name)).collect()
}

fn shaped_declarations(text: &str, modifier: &str) -> Vec<(u32, u32, String, Shape)> {
    let mut out = Vec::new();
    for (row, line) in text.lines().enumerate() {
        let t = line.trim_start();
        if t.starts_with("//") || t.starts_with('*') {
            continue;
        }
        let words: Vec<&str> = t.split_whitespace().collect();
        let Some(m) = words.iter().position(|w| *w == modifier) else { continue };
        // The modifier comes before the keyword, among other modifiers only.
        let Some(k) = words[m + 1..].iter().position(|w| KINDS.contains(w)).map(|k| k + m + 1) else { continue };
        let Some(token) = words.get(k + 1) else { continue };
        // `fun String.shout()` is named after the receiver's dot, `class Box<T>` before its `<`.
        let callable = matches!(words[k], "fun" | "val" | "var");
        let from = if callable { token.split('(').next().unwrap_or(token).rfind('.').map_or(0, |d| d + 1) } else { 0 };
        let rest = token[from..].trim_start_matches('<');
        let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        if name.is_empty() {
            continue;
        }
        let keyword = line.find(&format!("{} ", words[k])).unwrap_or(0);
        let at = keyword + line[keyword..].find(token).unwrap_or(0) + from + (token[from..].len() - rest.len());
        let shape = Shape {
            kind: match words[k] {
                "fun" => 0,
                "val" | "var" => 1,
                _ => 2,
            },
            receiver: token[..from].trim_end_matches('.').to_owned(),
            params: if words[k] == "fun" { parameter_types(&line[at + name.len()..]) } else { None },
        };
        out.push((row as u32, line[..at].encode_utf16().count() as u32, name, shape));
    }
    out
}

/// The package a Kotlin file declares.
pub fn package(text: &str) -> String {
    text.lines().find_map(|l| l.trim().strip_prefix("package ")).map(|p| p.trim().to_owned()).unwrap_or_default()
}

/// The Kotlin files of the module's other source sets (`src/*/kotlin`), at most `limit`.
pub fn sibling_files(module: &Path, own_set: &str, limit: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(sets) = std::fs::read_dir(module.join("src")) else { return out };
    let mut dirs: Vec<PathBuf> = sets
        .flatten()
        .filter(|e| e.file_name() != own_set)
        .map(|e| e.path().join("kotlin"))
        .filter(|d| d.is_dir())
        .collect();
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
            } else if p.extension().is_some_and(|x| x == "kt") {
                out.push(p);
                if out.len() >= limit {
                    return out;
                }
            }
        }
    }
    out.sort();
    out
}

/// For each `expect` (or `actual`, `wanted` = "expect") declaration of the file at `path`, the matching declarations
/// in the module's other source sets with the same package: (row of the declaration here, places there).
pub fn counterparts(path: &Path, text: &str, here: &str, wanted: &str) -> Vec<(u32, Vec<(PathBuf, Pos)>)> {
    let ours = shaped_declarations(text, here);
    let Some((module, set)) = source_set(path).filter(|_| !ours.is_empty()) else { return Vec::new() };
    let pkg = package(text);
    let mut found: Vec<(u32, Vec<(PathBuf, Pos)>)> = ours.iter().map(|d| (d.0, Vec::new())).collect();
    for file in sibling_files(&module, &set, 2000) {
        let Ok(other) = std::fs::read_to_string(&file) else { continue };
        if !other.contains(wanted) || package(&other) != pkg {
            continue;
        }
        for (row, col, name, shape) in shaped_declarations(&other, wanted) {
            for (i, d) in ours.iter().enumerate() {
                if d.2 == name && d.3.pairs(&shape) {
                    found[i].1.push((file.clone(), Pos::new(row, col)));
                }
            }
        }
    }
    found.retain(|f| !f.1.is_empty());
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_multiplatform_source_set_is_named_by_its_folder() {
        let (module, set) = source_set(Path::new("/p/shared/src/commonMain/kotlin/a/B.kt")).unwrap();
        assert_eq!((module, set.as_str()), (PathBuf::from("/p/shared"), "commonMain"));
        assert_eq!(source_set(Path::new("/p/app/src/main/kotlin/a/B.kt")), None);
        assert_eq!(source_set(Path::new("/p/app/src/jvmTest/kotlin/a/BTest.kt")).unwrap().1, "jvmTest");
        assert_eq!(source_set(Path::new("/p/app/src/commonMain/resources/x.txt")), None);
    }

    #[test]
    fn expect_and_actual_declarations_are_found_by_name() {
        let text = "package a\n\nexpect fun platform(): String\n// expect fun not(): Int\nexpect class Clock() {\n    fun now(): Long\n}\ninternal expect val name: String\nexpect fun String.shout(): String\n";
        let found: Vec<(u32, String)> = declarations(text, "expect").into_iter().map(|d| (d.0, d.2)).collect();
        assert_eq!(found, [(2, "platform".into()), (4, "Clock".into()), (7, "name".into()), (8, "shout".into())]);
        assert_eq!(declarations(text, "expect")[0].1, 11);
        let actual = "actual fun platform(): String = \"JVM\"\n";
        assert_eq!(declarations(actual, "actual"), [(0, 11, "platform".to_owned())]);
    }

    #[test]
    fn an_expect_finds_its_actuals_in_the_other_source_sets() {
        let dir = tempfile::tempdir().unwrap();
        let write = |rel: &str, text: &str| {
            let p = dir.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
            p
        };
        let common = "package a\n\nexpect fun platform(): String\n";
        let file = write("shared/src/commonMain/kotlin/a/Platform.kt", common);
        let jvm =
            write("shared/src/jvmMain/kotlin/a/Platform.jvm.kt", "package a\n\nactual fun platform() = \"JVM\"\n");
        write("shared/src/jsMain/kotlin/b/Platform.js.kt", "package b\n\nactual fun platform() = \"JS\"\n");
        let found = counterparts(&file, common, "expect", "actual");
        assert_eq!(found, [(2, vec![(jvm.clone(), Pos::new(2, 11))])]);
        let back = counterparts(&jvm, "package a\n\nactual fun platform() = \"JVM\"\n", "actual", "expect");
        assert_eq!(back, [(2, vec![(file, Pos::new(2, 11))])]);
    }

    #[test]
    fn overloads_and_other_kinds_pair_only_with_their_own_counterpart() {
        let dir = tempfile::tempdir().unwrap();
        let write = |rel: &str, text: &str| {
            let p = dir.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
            p
        };
        let common = "package a\n\nexpect fun convert(x: Int): String\nexpect fun convert(x: String = \"\"): String\nexpect fun Int.show(): String\nexpect class Clock\n";
        let file = write("shared/src/commonMain/kotlin/a/Convert.kt", common);
        let jvm = write(
            "shared/src/jvmMain/kotlin/a/Convert.jvm.kt",
            "package a\n\nactual fun convert(x: String): String = x\nactual fun convert(x: Int): String = \"$x\"\nactual fun String.show(): String = this\nactual fun Int.show(): String = \"$this\"\nactual typealias Clock = java.time.Clock\nactual val convert: Int = 1\n",
        );
        let found = counterparts(&file, common, "expect", "actual");
        assert_eq!(
            found,
            [
                (2, vec![(jvm.clone(), Pos::new(3, 11))]),
                (3, vec![(jvm.clone(), Pos::new(2, 11))]),
                (4, vec![(jvm.clone(), Pos::new(5, 15))]),
                (5, vec![(jvm, Pos::new(6, 17))]),
            ]
        );
    }
}
