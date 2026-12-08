//! The file templates of New (web `features/templates/files`): the entries a folder offers, the file name a typed name
//! becomes and the text of the new file. The built-in set is the subset that needs no includes.

use ide_workspace::roots::{RootKind, SourceFolder};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Style {
    Pascal,
    Snake,
    AsIs,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Needs {
    Anywhere,
    Jvm,
    Cargo,
    Python,
    Go,
}

pub struct Kind {
    pub label: &'static str,
    pub body: &'static str,
    pub extension: Option<&'static str>,
}

pub struct Template {
    pub name: &'static str,
    pub extension: &'static str,
    pub style: Style,
    pub needs: Needs,
    pub kinds: &'static [Kind],
}

const fn k(label: &'static str, body: &'static str) -> Kind {
    Kind { label, body, extension: None }
}

pub const TEMPLATES: &[Template] = &[
    Template {
        name: "Kotlin Class/File",
        extension: "kt",
        style: Style::Pascal,
        needs: Needs::Jvm,
        kinds: &[
            k("Class", "package $PACKAGE$\n\n#parse(\"File Header\")\nclass $NAME$ {\n    $END$\n}\n"),
            k("File", "package $PACKAGE$\n\n$END$\n"),
            k("Interface", "package $PACKAGE$\n\ninterface $NAME$ {\n    $END$\n}\n"),
            k("Data class", "package $PACKAGE$\n\ndata class $NAME$($END$)\n"),
            k("Enum class", "package $PACKAGE$\n\nenum class $NAME$ {\n    $END$\n}\n"),
            k("Object", "package $PACKAGE$\n\nobject $NAME$ {\n    $END$\n}\n"),
            k(
                "JUnit 5 Test",
                "package $PACKAGE$\n\nimport org.junit.jupiter.api.Test\nimport org.junit.jupiter.api.Assertions.*\n\nclass $NAME$ {\n\n    @Test\n    fun test() {\n        $END$\n    }\n}\n",
            ),
        ],
    },
    Template {
        name: "Java Class",
        extension: "java",
        style: Style::Pascal,
        needs: Needs::Jvm,
        kinds: &[
            k("Class", "package $PACKAGE$;\n\n#parse(\"File Header\")\npublic class $NAME$ {\n    $END$\n}\n"),
            k("Interface", "package $PACKAGE$;\n\npublic interface $NAME$ {\n    $END$\n}\n"),
            k("Enum", "package $PACKAGE$;\n\npublic enum $NAME$ {\n    $END$\n}\n"),
            k("Record", "package $PACKAGE$;\n\npublic record $NAME$($END$) {\n}\n"),
            k("Annotation", "package $PACKAGE$;\n\npublic @interface $NAME$ {\n    $END$\n}\n"),
            k(
                "JUnit 5 Test",
                "package $PACKAGE$;\n\nimport org.junit.jupiter.api.Test;\n\nimport static org.junit.jupiter.api.Assertions.*;\n\nclass $NAME$ {\n\n    @Test\n    void test() {\n        $END$\n    }\n}\n",
            ),
        ],
    },
    Template {
        name: "Rust File",
        extension: "rs",
        style: Style::Snake,
        needs: Needs::Cargo,
        kinds: &[
            k("Module", "$END$\n"),
            k("Struct", "pub struct $NAME$ {\n    $END$\n}\n"),
            k(
                "Test module",
                "#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn it_works() {\n        $END$\n    }\n}\n",
            ),
        ],
    },
    Template {
        name: "Python File",
        extension: "py",
        style: Style::Snake,
        needs: Needs::Python,
        kinds: &[
            k("Module", "\"\"\"$NAME$ module.\"\"\"\n\n$END$\n"),
            k("Class", "class $NAME$:\n    def __init__(self):\n        $END$\n"),
            k("Test (pytest)", "def test_$NAME$():\n    $END$\n"),
            k(
                "Test (unittest)",
                "import unittest\n\n\nclass TestCase(unittest.TestCase):\n    def test_something(self):\n        $END$\n\n\nif __name__ == \"__main__\":\n    unittest.main()\n",
            ),
            k("Script", "def main():\n    $END$\n\n\nif __name__ == \"__main__\":\n    main()\n"),
        ],
    },
    Template {
        name: "Go File",
        extension: "go",
        style: Style::Snake,
        needs: Needs::Go,
        kinds: &[
            k("Empty file", "package $PACKAGE$\n\n$END$\n"),
            k("Test file", "package $PACKAGE$\n\nimport \"testing\"\n\nfunc Test$NAME$(t *testing.T) {\n\t$END$\n}\n"),
            k("Main", "package main\n\nfunc main() {\n\t$END$\n}\n"),
        ],
    },
    Template {
        name: "TypeScript File",
        extension: "ts",
        style: Style::AsIs,
        needs: Needs::Anywhere,
        kinds: &[
            k("File", "$END$\n"),
            k("Class", "export class $NAME$ {\n  $END$\n}\n"),
            k(
                "Test",
                "import { describe, expect, it } from \"vitest\";\n\ndescribe(\"$NAME$\", () => {\n  it(\"works\", () => {\n    $END$\n  });\n});\n",
            ),
        ],
    },
    Template {
        name: "JavaScript File",
        extension: "js",
        style: Style::AsIs,
        needs: Needs::Anywhere,
        kinds: &[k("File", "$END$\n")],
    },
    Template {
        name: "Stylesheet",
        extension: "css",
        style: Style::AsIs,
        needs: Needs::Anywhere,
        kinds: &[
            k("CSS File", "$END$\n"),
            Kind { label: "SCSS File", body: "$END$\n", extension: Some("scss") },
            Kind { label: "Sass File", body: "$END$\n", extension: Some("sass") },
            Kind { label: "Less File", body: "$END$\n", extension: Some("less") },
        ],
    },
    Template {
        name: "Markdown File",
        extension: "md",
        style: Style::AsIs,
        needs: Needs::Anywhere,
        kinds: &[k("Markdown file", "# $NAME$\n\n$END$\n")],
    },
    Template {
        name: "JSON File",
        extension: "json",
        style: Style::AsIs,
        needs: Needs::Anywhere,
        kinds: &[k("JSON file", "{\n  $END$\n}\n")],
    },
    Template {
        name: "YAML File",
        extension: "yaml",
        style: Style::AsIs,
        needs: Needs::Anywhere,
        kinds: &[k("YAML file", "$END$\n")],
    },
    Template {
        name: "TOML File",
        extension: "toml",
        style: Style::AsIs,
        needs: Needs::Anywhere,
        kinds: &[k("TOML file", "$END$\n")],
    },
    Template {
        name: "Shell Script",
        extension: "sh",
        style: Style::AsIs,
        needs: Needs::Anywhere,
        kinds: &[
            k("Bash script", "#!/usr/bin/env bash\nset -euo pipefail\n\n$END$\n"),
            k("POSIX sh script", "#!/bin/sh\n\n$END$\n"),
            Kind { label: "Zsh script", body: "#!/usr/bin/env zsh\n\n$END$\n", extension: Some("zsh") },
        ],
    },
];

/// The templates `dir` offers: those without a requirement, and the ones whose build file sits in `dir` or above it
/// inside the project (`jvm` is the package kind the tree found for the folder).
pub fn offered(dir: &Path, project: &Path, jvm: bool, python: bool) -> Vec<usize> {
    let marks = |names: &[&str]| {
        dir.ancestors().take_while(|d| d.starts_with(project)).any(|d| names.iter().any(|n| d.join(n).exists()))
    };
    let have = |needs: Needs| match needs {
        Needs::Anywhere => true,
        Needs::Jvm => {
            jvm || marks(&["build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts", "pom.xml"])
        }
        Needs::Cargo => marks(&["Cargo.toml"]),
        Needs::Python => python || marks(&["pyproject.toml", "setup.py", "requirements.txt"]),
        Needs::Go => marks(&["go.mod"]),
    };
    (0..TEMPLATES.len()).filter(|i| have(TEMPLATES[*i].needs)).collect()
}

fn words(name: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut prev_lower = false;
    for c in name.chars() {
        if !c.is_alphanumeric() {
            out.push(String::new());
            prev_lower = false;
            continue;
        }
        if c.is_uppercase() && prev_lower {
            out.push(String::new());
        }
        if out.is_empty() {
            out.push(String::new());
        }
        out.last_mut().unwrap().push(c);
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
    }
    out.retain(|w| !w.is_empty());
    out
}

pub fn styled(name: &str, style: Style) -> String {
    let parts = words(name);
    match style {
        Style::AsIs => name.to_owned(),
        Style::Snake => {
            let s = parts.iter().map(|w| w.to_lowercase()).collect::<Vec<_>>().join("_");
            if s.is_empty() { name.to_owned() } else { s }
        }
        Style::Pascal => {
            if name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                && name.chars().all(|c| c.is_ascii_alphanumeric())
            {
                return name.to_owned();
            }
            let s: String = parts
                .iter()
                .map(|w| {
                    let mut c = w.chars();
                    c.next().map(|f| f.to_uppercase().chain(c).collect::<String>()).unwrap_or_default()
                })
                .collect();
            if s.is_empty() { name.to_owned() } else { s }
        }
    }
}

/// `(subfolders, name, file name)` of what was typed: a typed extension is dropped, `a/b/Name` makes folders and
/// `com.acme.Name` too for the JVM kinds.
pub fn plan(t: &Template, kind: &Kind, input: &str) -> Option<(Vec<String>, String, String)> {
    let extension = kind.extension.unwrap_or(t.extension);
    let mut raw = input.trim().replace('\\', "/");
    raw = raw.trim_matches('/').to_owned();
    if raw.is_empty() {
        return None;
    }
    let suffix = format!(".{extension}");
    if raw.to_lowercase().ends_with(&suffix) {
        raw.truncate(raw.len() - suffix.len());
    }
    let mut parts: Vec<String> = raw.split('/').filter(|p| !p.is_empty()).map(str::to_owned).collect();
    let dotted = parts.len() == 1
        && t.needs == Needs::Jvm
        && parts[0].split('.').count() > 1
        && parts[0].split('.').all(|s| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$'));
    if dotted {
        parts = parts[0].split('.').map(str::to_owned).collect();
    }
    if parts.iter().any(|p| p == "." || p == "..") {
        return None;
    }
    let last = parts.pop()?;
    let name = styled(&last, t.style);
    if name.is_empty() || name.contains(['<', '>', ':', '"', '|', '?', '*']) {
        return None;
    }
    let file = format!("{name}.{extension}");
    Some((parts, name, file))
}

/// The package of `dir` (project-relative, `/`-separated): the path below the nearest source or test root, else below
/// `src/{main,test}/{java,kotlin}`, else below `src`; empty when a part is no identifier.
pub fn jvm_package(rel: &str, roots: &[SourceFolder]) -> String {
    let within = |dir: &str| dir.is_empty() || rel == dir || rel.strip_prefix(dir).is_some_and(|r| r.starts_with('/'));
    let segs: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
    let nearest = roots
        .iter()
        .filter(|r| matches!(r.kind, RootKind::Source | RootKind::Test) && within(&r.path))
        .max_by_key(|r| r.path.len());
    let skip = match nearest {
        Some(r) => r.path.split('/').filter(|s| !s.is_empty()).count(),
        None => match segs.iter().rposition(|s| *s == "src") {
            Some(src) => {
                match segs.iter().skip(src + 1).rposition(|s| matches!(*s, "java" | "kotlin" | "scala" | "groovy")) {
                    Some(i) => src + 1 + i + 1,
                    None => src + 1 + usize::from(matches!(segs.get(src + 1), Some(&"main" | &"test"))),
                }
            }
            None => segs.len(),
        },
    };
    let parts: Vec<String> = segs.iter().skip(skip).map(|s| s.replace('-', "_")).collect();
    let ident = |s: &String| {
        let mut c = s.chars();
        c.next().is_some_and(|f| f.is_alphabetic() || f == '_' || f == '$')
            && c.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
    };
    if parts.iter().all(ident) { parts.join(".") } else { String::new() }
}

/// The Go package of a folder: `main` under `cmd/`, else its name as a lowercase identifier.
pub fn go_package(dir: &Path, project: &Path) -> String {
    let below = dir.strip_prefix(project).unwrap_or(dir);
    let names: Vec<_> = below.iter().map(|s| s.to_string_lossy().into_owned()).collect();
    if names.len() >= 2 && names[..names.len() - 1].iter().any(|n| n == "cmd") {
        return "main".into();
    }
    let base: String = names
        .last()
        .map(|n| n.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect())
        .unwrap_or_default();
    if base.is_empty() || base.starts_with(|c: char| c.is_ascii_digit()) { "main".into() } else { base }
}

/// The body with its variables filled in and the caret mark removed; a line naming an empty package goes away, with
/// one blank line after it.
/// Whether New offers `kind` of `template` under the project's Default test runner (Settings › Python ›
/// Testing): an explicit `pytest` or `unittest` hides the other's test kind; `auto` offers both.
pub fn kind_offered(template: &Template, kind: &Kind, test_runner: &str) -> bool {
    template.needs != Needs::Python
        || !matches!((kind.label, test_runner), ("Test (pytest)", "unittest") | ("Test (unittest)", "pytest"))
}

pub fn render(body: &str, name: &str, file: &str, package: &str) -> String {
    render_with(body, &Default::default(), "", name, file, package)
}

/// [`render`] with the user's `includes` for `#parse` and the project name for `$PROJECT_NAME$`.
pub fn render_with(
    body: &str,
    includes: &std::collections::BTreeMap<String, String>,
    project: &str,
    name: &str,
    file: &str,
    package: &str,
) -> String {
    let body = fill_context(&expand_includes(body, includes), project);
    let mut lines: Vec<&str> = body.split('\n').collect();
    if package.is_empty() {
        let mut out = Vec::new();
        let mut i = 0;
        while i < lines.len() {
            if lines[i].contains("$PACKAGE$") {
                if lines.get(i + 1).is_some_and(|l| l.trim().is_empty()) {
                    i += 1;
                }
            } else {
                out.push(lines[i]);
            }
            i += 1;
        }
        lines = out;
    }
    lines
        .join("\n")
        .replace("$NAME$", name)
        .replace("$FILE_NAME$", file)
        .replace("$PACKAGE$", package)
        .replace("$END$", "")
}

/// The user's file template settings (`file-templates.json` in the config folder): includes by name, e.g.
/// `{"includes": {"File Header": "/** Created by $USER$ on $DATE$. */"}}`, which `#parse("File Header")` inserts.
pub const SETTINGS_FILE: &str = "file-templates.json";

/// What a new settings file holds.
pub const SETTINGS_DEFAULT: &str = "{\n  \"includes\": {\n    \"File Header\": \"\"\n  }\n}\n";

/// The includes of `file`: name to body. A missing or unreadable file has none.
pub fn includes(file: &Path) -> std::collections::BTreeMap<String, String> {
    let Ok(text) = std::fs::read_to_string(file) else { return Default::default() };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else { return Default::default() };
    value
        .get("includes")
        .and_then(|i| i.as_object())
        .map(|o| o.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))).collect())
        .unwrap_or_default()
}

/// Expands `#parse("name")`: a line holding only the directive becomes the include, indented like it (and goes away
/// when the include is empty); a directive inside a line is replaced in place. Includes may include others, a few
/// levels deep; an unknown name stays as written. A name may carry an extension (`File Header.java`).
pub fn expand_includes(body: &str, includes: &std::collections::BTreeMap<String, String>) -> String {
    fn find<'a>(includes: &'a std::collections::BTreeMap<String, String>, name: &str) -> Option<&'a String> {
        includes.get(name).or_else(|| {
            includes
                .iter()
                .find(|(k, _)| name.strip_prefix(k.as_str()).is_some_and(|r| r.starts_with('.')))
                .map(|(_, v)| v)
        })
    }
    fn directive(text: &str) -> Option<(usize, usize, &str)> {
        let at = text.find("#parse(")?;
        let rest = &text[at + 7..];
        let open = rest.find('"')?;
        if !rest[..open].trim().is_empty() {
            return None;
        }
        let close = rest[open + 1..].find('"')? + open + 1;
        let end = rest[close + 1..].find(')')? + close + 1;
        if !rest[close + 1..end].trim().is_empty() {
            return None;
        }
        Some((at, at + 7 + end + 1, &rest[open + 1..close]))
    }
    fn expand(body: &str, includes: &std::collections::BTreeMap<String, String>, depth: u32) -> String {
        if depth > 4 || !body.contains("#parse") {
            return body.to_owned();
        }
        let mut out: Vec<String> = Vec::new();
        for line in body.split('\n') {
            let trimmed = line.trim_start();
            if let Some((0, end, name)) = directive(trimmed)
                && trimmed[end..].trim().is_empty()
                && let Some(inc) = find(includes, name)
            {
                let indent = &line[..line.len() - trimmed.len()];
                let text = expand(inc.trim_end_matches('\n'), includes, depth + 1);
                if !text.is_empty() {
                    out.extend(
                        text.split('\n').map(|l| if l.is_empty() { String::new() } else { format!("{indent}{l}") }),
                    );
                }
                continue;
            }
            let mut rest = line;
            let mut done = String::new();
            while let Some((at, end, name)) = directive(rest) {
                done.push_str(&rest[..at]);
                match find(includes, name) {
                    Some(inc) => done.push_str(&expand(inc.trim_end_matches('\n'), includes, depth + 1)),
                    None => done.push_str(&rest[at..end]),
                }
                rest = &rest[end..];
            }
            done.push_str(rest);
            out.push(done);
        }
        out.join("\n")
    }
    let mut all = std::collections::BTreeMap::from([("File Header".to_owned(), String::new())]);
    all.extend(includes.iter().map(|(k, v)| (k.clone(), v.clone())));
    expand(body, &all, 0)
}

/// `$USER$`, `$DATE$` (`2026-01-31`), `$TIME$`, `$YEAR$` and `$PROJECT_NAME$` filled in.
pub fn fill_context(text: &str, project: &str) -> String {
    let user = std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default();
    let secs =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let (y, m, d) = civil(secs.div_euclid(86_400));
    let minutes = secs.rem_euclid(86_400) / 60;
    text.replace("$USER$", &user)
        .replace("$DATE$", &format!("{y:04}-{m:02}-{d:02}"))
        .replace("$TIME$", &format!("{:02}:{:02}", minutes / 60, minutes % 60))
        .replace("$YEAR$", &y.to_string())
        .replace("$PROJECT_NAME$", project)
}

/// Year, month and day of `days` since 1970-01-01 (UTC).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

pub fn target(dir: &Path, subfolders: &[String], file: &str) -> PathBuf {
    subfolders.iter().fold(dir.to_path_buf(), |p, s| p.join(s)).join(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn includes_expand_by_line_and_inline_and_an_empty_one_leaves_no_line() {
        let mut inc = std::collections::BTreeMap::new();
        let java = TEMPLATES.iter().find(|t| t.name == "Java Class").unwrap().kinds[0].body;
        assert_eq!(render(java, "A", "A.java", "p"), "package p;\n\npublic class A {\n    \n}\n");
        inc.insert("File Header".to_owned(), "/** Header of $NAME$ */".to_owned());
        assert_eq!(
            render_with(java, &inc, "demo", "A", "A.java", "p"),
            "package p;\n\n/** Header of A */\npublic class A {\n    \n}\n"
        );
        inc.insert("Inner".to_owned(), "x\ny".to_owned());
        assert_eq!(expand_includes("  #parse(\"Inner\")\na #parse(\"Inner.java\") b", &inc), "  x\n  y\na x\ny b");
        assert_eq!(expand_includes("#parse(\"Unknown\")", &inc), "#parse(\"Unknown\")");
        assert_eq!(fill_context("$PROJECT_NAME$", "demo"), "demo");
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(20_454), (2026, 1, 1));
    }

    fn kotlin() -> (&'static Template, &'static Kind) {
        (&TEMPLATES[0], &TEMPLATES[0].kinds[0])
    }

    #[test]
    fn the_python_test_kinds_follow_the_default_test_runner() {
        let python = TEMPLATES.iter().find(|t| t.name == "Python File").unwrap();
        let offered = |runner: &str| -> Vec<&str> {
            python.kinds.iter().filter(|k| kind_offered(python, k, runner)).map(|k| k.label).collect()
        };
        assert_eq!(offered("auto"), ["Module", "Class", "Test (pytest)", "Test (unittest)", "Script"]);
        assert_eq!(offered("pytest"), ["Module", "Class", "Test (pytest)", "Script"]);
        assert_eq!(offered("unittest"), ["Module", "Class", "Test (unittest)", "Script"]);
        let unittest = python.kinds.iter().find(|k| k.label == "Test (unittest)").unwrap();
        let (_, name, file) = plan(python, unittest, "test_orders").unwrap();
        let text = render(unittest.body, &name, &file, "");
        assert!(text.contains("class TestCase(unittest.TestCase):\n    def test_something(self):"), "{text}");
        assert!(text.ends_with("unittest.main()\n"));
    }

    #[test]
    fn a_dotted_name_makes_package_folders_and_the_file_is_pascal_case() {
        let (t, kind) = kotlin();
        let (dirs, name, file) = plan(t, kind, "com.acme.order_item.kt").unwrap();
        assert_eq!(
            (dirs, name.as_str(), file.as_str()),
            (vec!["com".into(), "acme".into()], "OrderItem", "OrderItem.kt")
        );
        assert!(plan(t, kind, "../x").is_none());
        assert!(plan(t, kind, "  ").is_none());
    }

    #[test]
    fn the_package_comes_from_the_source_root_or_the_conventional_folders() {
        assert_eq!(jvm_package("app/src/main/kotlin/com/acme/util", &[]), "com.acme.util");
        assert_eq!(jvm_package("src/test/java/a/b", &[]), "a.b");
        assert_eq!(jvm_package("src/main", &[]), "");
        let root = SourceFolder { path: "lib/src".into(), kind: RootKind::Source, detected_from: None };
        assert_eq!(jvm_package("lib/src/x/y-z", &[root]), "x.y_z");
    }

    #[test]
    fn rendering_fills_the_variables_and_drops_an_empty_package_line() {
        let body = TEMPLATES[0].kinds[0].body;
        assert_eq!(render(body, "A", "A.kt", "com.x"), "package com.x\n\nclass A {\n    \n}\n");
        assert_eq!(render(body, "A", "A.kt", ""), "class A {\n    \n}\n");
    }

    #[test]
    fn go_package_is_main_under_cmd_and_else_the_folder_name() {
        let p = Path::new("/p");
        assert_eq!(go_package(Path::new("/p/cmd/tool"), p), "main");
        assert_eq!(go_package(Path::new("/p/Pkg-Util"), p), "pkgutil");
    }
}
