//! What a build shares between its modules: convention plugins of `buildSrc` and `build-logic`, and scripts that build
//! files apply. Which module uses which is told by the names in the build files.

use super::{BUILD_FILES, read};
use regex_lite::Regex;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// Folders whose Kotlin, Java and Groovy code is that of the build.
const LOGIC: &[&str] = &["buildSrc", "build-logic", "buildLogic", "build-src", "build-conventions"];
const CATALOG: &str = "gradle/libs.versions.toml";

/// `my.jooq` of `my.jooq.gradle.kts`, when it is no build file itself.
fn script(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    let stem = name.strip_suffix(".gradle.kts").or_else(|| name.strip_suffix(".gradle"))?;
    (!matches!(stem, "build" | "settings" | "init")).then_some(stem)
}

/// The name of a class of the build's own code.
fn class(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    let (stem, extension) = name.split_once('.')?;
    let code = matches!(extension, "kt" | "java" | "groovy");
    (code && path.iter().any(|dir| LOGIC.iter().any(|l| dir == *l))).then_some(stem)
}

/// Whether `path` may be a convention plugin or a script that build files apply.
pub(super) fn is_convention(path: &Path) -> bool {
    script(path).is_some() || class(path).is_some()
}

#[derive(Debug)]
struct Convention {
    /// The ids it is applied by, and the file name of a script.
    names: Vec<String>,
    /// As a build file has it, for the code that reads it.
    file: String,
    text: String,
}

/// The conventions that say something about jOOQ or Flyway, and those that only apply others.
#[derive(Debug, Default)]
pub(super) struct Conventions {
    all: Vec<Convention>,
    catalogs: Vec<(PathBuf, String)>,
}

impl Conventions {
    /// `found` are the files of the project, each with its root.
    pub(super) fn read(found: &[(PathBuf, PathBuf)]) -> Self {
        static REGISTERED: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"\bid\s*(?:=|\.set\s*\()?\s*["']([^"'$]+)["']\)?\s*[;\n]\s*implementationClass\s*(?:=|\.set\s*\()?\s*["']([^"'$]+)["']"#)
                .expect("the pattern is a constant")
        });
        let mut registered: Vec<(String, String)> = Vec::new();
        for (_, path) in found {
            let is_build = path.file_name().and_then(|n| n.to_str()).is_some_and(|n| BUILD_FILES.contains(&n));
            if is_build && let Some(text) = read(path).filter(|t| t.contains("implementationClass")) {
                registered.extend(REGISTERED.captures_iter(&text).map(|c| (c[1].to_owned(), c[2].to_owned())));
            }
        }
        let mut all = Vec::new();
        for (_, path) in found {
            let (script, class) = (script(path), class(path));
            if script.is_none() && class.is_none() {
                continue;
            }
            let Some(text) = read(path).map(|t| t.replace("\r\n", "\n")) else { continue };
            let names = match (script, class) {
                (Some(stem), _) => {
                    let package = text.lines().find_map(|l| l.trim().strip_prefix("package "));
                    let id = package.map_or_else(|| stem.to_owned(), |p| format!("{}.{stem}", p.trim()));
                    vec![id, format!("/{}", path.file_name().unwrap_or_default().to_string_lossy())]
                }
                (None, Some(class)) => {
                    let of = |full: &str| full.rsplit('.').next() == Some(class);
                    registered.iter().filter(|(_, full)| of(full)).map(|(id, _)| id.clone()).collect()
                }
                _ => continue,
            };
            if !names.is_empty() {
                let file =
                    if path.extension().is_some_and(|e| e == "gradle") { "build.gradle" } else { "build.gradle.kts" };
                all.push(Convention { names, file: file.to_owned(), text });
            }
        }
        let roots: BTreeSet<&PathBuf> = found.iter().map(|(root, _)| root).collect();
        let catalogs = if all.is_empty() { BTreeSet::new() } else { roots };
        let catalogs = catalogs.into_iter().filter_map(|root| Some((root.clone(), read(&root.join(CATALOG))?)));
        Self { catalogs: catalogs.collect(), all }
    }

    /// The names and texts of what the build of a module takes from elsewhere, one convention through another too.
    pub(super) fn of(&self, module: &Path, root: &Path) -> Vec<(String, String)> {
        if self.all.is_empty() {
            return Vec::new();
        }
        let mut texts: Vec<String> = Vec::new();
        for dir in module.ancestors().take_while(|dir| dir.starts_with(root)) {
            let build = BUILD_FILES.iter().filter_map(|name| read(&dir.join(name)));
            // A build file above applies a plugin to itself, unless it says for whom.
            texts.extend(build.filter(|t| dir == module || t.contains("allprojects") || t.contains("subprojects")));
        }
        let catalog = self.catalogs.iter().find(|(of, _)| of == root).map(|(_, text)| text.as_str());
        let mut used: BTreeSet<usize> = BTreeSet::new();
        while let Some(text) = texts.pop() {
            for (i, convention) in self.all.iter().enumerate() {
                if !used.contains(&i) && convention.names.iter().any(|name| applies(&text, name, catalog)) {
                    used.insert(i);
                    texts.push(convention.text.clone());
                }
            }
        }
        let found = used.into_iter().map(|i| &self.all[i]);
        found.map(|c| (c.file.clone(), c.text.clone())).collect()
    }
}

/// Whether a build file applies the plugin or script `name`: `id("my.jooq")`, `` `my.jooq` ``,
/// `alias(libs.plugins.my.jooq)`, `apply(from = "gradle/jooq.gradle.kts")`.
fn applies(text: &str, name: &str, catalog: Option<&str>) -> bool {
    if let Some(file) = name.strip_prefix('/') {
        let ends = |at: usize| text[at + file.len()..].starts_with(['"', '\'']);
        let starts = |at: usize| text[..at].ends_with(['/', '"', '\'']);
        return text.match_indices(file).any(|(at, _)| starts(at) && ends(at));
    }
    if [('"', '"'), ('\'', '\''), ('`', '`')].iter().any(|(a, b)| text.contains(&format!("{a}{name}{b}"))) {
        return true;
    }
    let quoted = [format!("\"{name}\""), format!("\"{name}:"), format!("'{name}'")];
    let aliases = catalog.into_iter().flat_map(str::lines).filter(|l| quoted.iter().any(|q| l.contains(q)));
    aliases.filter_map(|line| line.split_once('=')).any(|(alias, _)| {
        let accessor = format!("libs.plugins.{}", alias.trim().replace(['-', '_'], "."));
        text.match_indices(&accessor).any(|(at, _)| {
            !text[at + accessor.len()..].starts_with(|c: char| c.is_alphanumeric() || matches!(c, '.' | '_'))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_file_names_the_conventions_it_applies() {
        let catalog = "[plugins]\nshop-jooq = { id = \"shop.jooq\", version = \"x\" }\nother = \"shop.other:1\"\n";
        let uses = |text: &str, name: &str| applies(text, name, Some(catalog));
        for text in [
            "plugins { id(\"shop.jooq\") }",
            "plugins { `shop.jooq` }",
            "apply plugin: 'shop.jooq'",
            "plugins { alias(libs.plugins.shop.jooq) }",
        ] {
            assert!(uses(text, "shop.jooq"), "{text}");
        }
        assert!(uses("plugins { alias(libs.plugins.other) }", "shop.other"));
        assert!(!uses("plugins { alias(libs.plugins.shop.jooq.more) }", "shop.jooq"));
        assert!(!uses("plugins { id(\"shop.jooq-more\") }", "shop.jooq"));
        assert!(uses("apply(from = \"$rootDir/gradle/jooq.gradle.kts\")", "/jooq.gradle.kts"));
        assert!(!uses("apply(from = \"$rootDir/gradle/my-jooq.gradle.kts\")", "/jooq.gradle.kts"));
    }

    #[test]
    fn scripts_and_code_of_the_build_are_conventions() {
        for path in [
            "/p/buildSrc/src/main/kotlin/shop.jooq.gradle.kts",
            "/p/gradle/jooq.gradle",
            "/p/build-logic/src/main/kotlin/a/Jooq.kt",
        ] {
            assert!(is_convention(Path::new(path)), "{path}");
        }
        for path in ["/p/build.gradle.kts", "/p/buildSrc/settings.gradle.kts", "/p/src/main/kotlin/A.kt"] {
            assert!(!is_convention(Path::new(path)), "{path}");
        }
    }
}
