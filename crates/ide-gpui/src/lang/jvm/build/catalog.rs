//! Gradle version catalogs (`gradle/libs.versions.toml`, catalogs declared in settings): in a
//! build script, Go to Declaration on `libs.ktor.client` opens that alias in the TOML file.
//! Read from the files themselves, no Gradle run.

use ide_text::{line_end, line_start};
use parking_lot::Mutex;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Versions,
    Libraries,
    Bundles,
    Plugins,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub section: Section,
    pub alias: String,
    /// 0-based line and UTF-16 column of the alias.
    pub line: u32,
    pub col: u32,
    /// The declaration as written (first line).
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Catalog {
    /// Accessor name in build scripts (`libs`).
    pub name: String,
    pub path: PathBuf,
    pub entries: Vec<Entry>,
}

/// A catalog as its file was last read.
#[derive(Debug)]
pub struct CatalogFile {
    pub catalog: Catalog,
    text: String,
    /// The file as TOML, for what the entries stand for; `None` inside when it is none.
    doc: OnceLock<Option<toml::Table>>,
}

impl CatalogFile {
    /// What `entry` stands for, as [`resolved_in`] says.
    pub fn resolved(&self, entry: &Entry) -> Option<Vec<String>> {
        resolved_in(self.doc.get_or_init(|| toml::from_str(&self.text).ok()).as_ref()?, entry)
    }
}

/// When a file was written, and its length: another one has to be read again.
type Revision = (Option<SystemTime>, u64);
/// By the file and the catalog's name.
type Files = HashMap<(PathBuf, String), (Revision, Arc<CatalogFile>)>;

/// More catalogs than the builds somebody works on have; those of closed projects go when it is full.
const KEPT_FILES: usize = 32;

/// The catalog `name` in the file `path`, read once for each revision of the file.
fn read(name: &str, path: &Path) -> Option<Arc<CatalogFile>> {
    static FILES: LazyLock<Mutex<Files>> = LazyLock::new(Default::default);
    // Before the text: a file written in between is read again the next time.
    let about = std::fs::metadata(path).ok()?;
    let revision = (about.modified().ok(), about.len());
    let key = (path.to_path_buf(), name.to_owned());
    if let Some((_, file)) = FILES.lock().get(&key).filter(|(of, _)| *of == revision) {
        return Some(file.clone());
    }
    let text = std::fs::read_to_string(path).ok()?;
    let file = Arc::new(CatalogFile { catalog: parse(name, path, &text), text, doc: OnceLock::new() });
    let mut files = FILES.lock();
    if files.len() >= KEPT_FILES {
        files.clear();
    }
    files.insert(key, (revision, file.clone()));
    Some(file)
}

fn section_of(name: &str) -> Option<Section> {
    match name {
        "versions" => Some(Section::Versions),
        "libraries" => Some(Section::Libraries),
        "bundles" => Some(Section::Bundles),
        "plugins" => Some(Section::Plugins),
        _ => None,
    }
}

/// Top-level keys of the catalog's four tables, with where they are declared.
pub fn parse(name: &str, path: &Path, text: &str) -> Catalog {
    let mut entries: Vec<Entry> = Vec::new();
    let mut known: HashSet<(Section, String)> = HashSet::new();
    let mut section: Option<Section> = None;
    let mut depth = 0usize;
    for (line, raw) in text.lines().enumerate() {
        let trimmed = raw.trim();
        if depth == 0 && trimmed.starts_with('[') {
            let header = trimmed.split('#').next().unwrap_or("").trim();
            if let Some(inner) = header.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
                section = section_of(inner.trim());
                continue;
            }
        }
        if let (Some(sec), 0) = (section, depth) {
            let indent = raw.len() - raw.trim_start().len();
            let key = if let Some(rest) = trimmed.strip_prefix('"').or_else(|| trimmed.strip_prefix('\'')) {
                let quote = trimmed.as_bytes()[0] as char;
                rest.split(quote).next().map(|k| (k.to_owned(), indent + 1))
            } else {
                let k: String =
                    trimmed.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
                (!k.is_empty()).then_some((k, indent))
            };
            if let Some((alias, col)) = key {
                let after = &raw[col + alias.len()..];
                if let Some((_, value)) = after.split_once('=') {
                    let value = value.split(" #").next().unwrap_or("").trim().to_owned();
                    if known.insert((sec, alias.clone())) {
                        let col = raw[..col].encode_utf16().count() as u32;
                        entries.push(Entry { section: sec, alias, line: line as u32, col, value });
                    }
                }
            }
        }
        // A bundle's array or an inline table may span lines.
        let mut quote: Option<char> = None;
        for c in raw.chars() {
            match (quote, c) {
                (Some(q), c) if c == q => quote = None,
                (Some(_), _) => {}
                (None, '"' | '\'') => quote = Some(c),
                (None, '#') => break,
                (None, '[' | '{') => depth += 1,
                (None, ']' | '}') => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
    }
    Catalog { name: name.to_owned(), path: path.to_path_buf(), entries }
}

/// Gradle's accessor for an alias: `-`, `_` and `.` all separate segments.
pub fn accessor_segments(alias: &str) -> Vec<&str> {
    alias.split(['-', '_', '.']).filter(|s| !s.is_empty()).collect()
}

/// The entry `segments` (after the catalog name) refer to: the longest prefix that names one.
pub fn entry<'a>(catalog: &'a Catalog, segments: &[&str]) -> Option<&'a Entry> {
    let (first, rest) = segments.split_first()?;
    let (section, path) = match *first {
        "versions" => (Section::Versions, rest),
        "bundles" => (Section::Bundles, rest),
        "plugins" => (Section::Plugins, rest),
        _ => (Section::Libraries, segments),
    };
    (1..=path.len()).rev().find_map(|n| {
        let want = path[..n].join(".");
        catalog.entries.iter().find(|e| e.section == section && accessor_segments(&e.alias).join(".") == want)
    })
}

/// The dotted accessor chain around byte `pos` in `line` (`libs.spring.boot.starter`): byte range and segments.
pub fn chain_at(line: &str, pos: usize) -> Option<(usize, usize, Vec<&str>)> {
    let b = line.as_bytes();
    let word = |i: usize| b.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_');
    let mut from = pos.min(b.len());
    while from > 0 && (word(from - 1) || (b[from - 1] == b'.' && from >= 2 && word(from - 2))) {
        from -= 1;
    }
    let mut to = pos.min(b.len());
    while to < b.len() && (word(to) || (b[to] == b'.' && word(to + 1))) {
        to += 1;
    }
    if to <= from || !(b[from].is_ascii_alphabetic() || b[from] == b'_') {
        return None;
    }
    let segments: Vec<&str> = line[from..to].split('.').collect();
    (segments.len() > 1).then_some((from, to, segments))
}

/// A catalog declared in settings: from a file (relative to the build root) or a published `group:artifact:version`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Declared {
    File { name: String, file: String },
    Published { name: String, artifact: String },
}

/// The catalogs a settings script declares as `create("name") { from(files("path")) }` or `{ from("g:a:v") }`, with the
/// block as an argument (`create("name", { … })`, Groovy's `create 'name', { … }`), as `create("name").from(…)`, or as a
/// Kotlin delegate: `val name by creating { … }`.
pub fn declared_catalogs(settings: &str) -> Vec<Declared> {
    static HEAD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?x)
            \b(?:create|register|maybeCreate|named|getByName)\s*(?:
                \(\s*(?:"(\w+)"|'(\w+)')\s*(?:\)\s*(?:\{|\.\s*(?<chained>from\s*\())|,\s*\{)
                |(?:"(\w+)"|'(\w+)')\s*,\s*\{
            )
            |\bval\s+(\w+)\s*(?::\s*[\w.]+(?:<[\w.]+>)?\s*)?\bby\s+(?:versionCatalogs\s*\.\s*)?
                (?:creating|registering|getting|existing)\s*\{"#,
        )
        .expect("a valid pattern")
    });
    static FROM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"\bfrom(?:\s*\(\s*|\s+)(files(?:\s*\(\s*|\s+))?(?:"([^"\n]*)"|'([^'\n]*)')"#)
            .expect("a valid pattern")
    });
    let mut out = Vec::new();
    for head in HEAD.captures_iter(settings) {
        let Some(name) = [1, 2, 4, 5, 6].into_iter().find_map(|i| head.get(i)) else { continue };
        let name = name.as_str().to_owned();
        let from = match head.name("chained") {
            // The argument itself: a computed one must not take the next catalog's.
            Some(chained) => FROM.captures(&settings[chained.start()..]).filter(|m| m.get_match().start() == 0),
            None => {
                let body = &settings[head.get(0).map_or(0, |m| m.end())..];
                FROM.captures(&body[..body.find('}').unwrap_or(body.len())])
            }
        };
        let Some(from) = from else { continue };
        let Some(source) = from.get(2).or(from.get(3)) else { continue };
        let source = source.as_str().to_owned();
        if from.get(1).is_some() {
            out.push(Declared::File { name, file: source });
        } else if source.split(':').count() == 3 {
            out.push(Declared::Published { name, artifact: source });
        }
    }
    out
}

/// The settings script of the nearest enclosing build of `script` within `root`, and that build's root.
pub fn build_root(script: &Path, root: &Path) -> (PathBuf, Option<String>) {
    let mut dir = script.parent().map(Path::to_path_buf);
    while let Some(d) = dir {
        for name in super::GRADLE_SETTINGS {
            if let Ok(text) = std::fs::read_to_string(d.join(name)) {
                return (d, Some(text));
            }
        }
        if d == root || !d.starts_with(root) {
            break;
        }
        dir = d.parent().map(Path::to_path_buf);
    }
    (root.to_path_buf(), None)
}

/// The root of the build of `script` and the catalogs it declares: those of its settings, and `libs` from
/// `gradle/libs.versions.toml` unless settings name another `libs`.
fn declared(script: &Path, root: &Path) -> (PathBuf, Vec<Declared>) {
    let (build_root, settings) = build_root(script, root);
    let mut declared = declared_catalogs(settings.as_deref().unwrap_or(""));
    if !declared
        .iter()
        .any(|d| matches!(d, Declared::File { name, .. } | Declared::Published { name, .. } if name == "libs"))
    {
        declared.push(Declared::File { name: "libs".into(), file: "gradle/libs.versions.toml".into() });
    }
    (build_root, declared)
}

fn in_build(build_root: &Path, file: &str) -> PathBuf {
    build_root.join(file.trim_start_matches("./"))
}

/// The catalogs a build script sees from files. Published catalogs are left to the caller.
pub fn file_catalogs(script: &Path, root: &Path) -> (Vec<Arc<CatalogFile>>, Vec<Declared>) {
    let (build_root, declared) = declared(script, root);
    let mut catalogs = Vec::new();
    let mut published = Vec::new();
    for d in declared {
        match d {
            Declared::File { name, file } => catalogs.extend(read(&name, &in_build(&build_root, &file))),
            other => published.push(other),
        }
    }
    (catalogs, published)
}

/// The one of [`file_catalogs`] that is called `name`; no other is read.
pub fn file_catalog(script: &Path, root: &Path, name: &str) -> Option<Arc<CatalogFile>> {
    let (build_root, declared) = declared(script, root);
    declared.iter().find_map(|d| match d {
        Declared::File { name: own, file } if own == name => read(name, &in_build(&build_root, file)),
        _ => None,
    })
}

/// Whether `path` is a Gradle build script.
pub fn is_script(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".gradle.kts") || n.ends_with(".gradle"))
}

/// The value of `alias` in a table of a catalog. Gradle takes `-`, `_` and `.` in an alias for the same separator.
fn aliased<'a>(table: &'a toml::Table, alias: &str) -> Option<&'a toml::Value> {
    let same = |k: &str| accessor_segments(k) == accessor_segments(alias);
    table.get(alias).or_else(|| table.iter().find(|(k, _)| same(k)).map(|(_, v)| v))
}

/// A version as Gradle reads it: a string, `{ ref = "alias" }`, or a rich version (`{ strictly = "[1,2[", prefer = "1.5" }`).
fn version_text(value: &toml::Value, versions: Option<&toml::Value>) -> Option<String> {
    match value {
        toml::Value::String(s) => Some(s.clone()),
        toml::Value::Table(t) => {
            if let Some(alias) = t.get("ref").and_then(|r| r.as_str()) {
                return version_text(aliased(versions?.as_table()?, alias)?, None);
            }
            let rich: Vec<String> = ["strictly", "require", "prefer"]
                .iter()
                .filter_map(|k| Some(format!("{k} {}", t.get(*k)?.as_str()?)))
                .collect();
            (!rich.is_empty()).then(|| rich.join(", "))
        }
        _ => None,
    }
}

/// An accessor after the catalog's name and what it stands for.
pub type Accessor = (String, String);

/// The accessors that complete the chain at byte `pos` of `text` in the build script `script`, and the bytes they
/// replace: all of `libs.`, its libraries and the names of its other tables, or those of the table that is written.
pub fn complete(script: &Path, root: &Path, text: &str, pos: usize) -> Option<(Range<usize>, Vec<Accessor>)> {
    if !has_accessors(script, root) {
        return None;
    }
    let start = line_start(text, pos);
    let end = line_end(text, pos);
    let line = &text[start..end];
    let before = &line[..pos - start];
    if before.contains("//") || before.matches('"').count() % 2 == 1 || before.matches('\'').count() % 2 == 1 {
        return None;
    }
    let (from, to, segments) = chain_at(line, pos - start)?;
    let name = segments[0];
    let mut at = from + name.len() + 1;
    if pos - start < at {
        return None;
    }
    let file = file_catalog(script, root, name)?;
    let catalog = &file.catalog;
    let mut section = Section::Libraries;
    for (word, other) in TABLES {
        if line[at..pos - start].strip_prefix(word).is_some_and(|rest| rest.starts_with('.')) {
            section = other;
            at += word.len() + 1;
        }
    }
    let mut found: Vec<Accessor> = Vec::new();
    let mut known = HashSet::new();
    for entry in catalog.entries.iter().filter(|e| e.section == section) {
        let accessor = accessor_segments(&entry.alias).join(".");
        if !accessor.is_empty() && known.insert(accessor.clone()) {
            let detail = file.resolved(entry).unwrap_or_default().join(", ");
            found.push((accessor, detail));
        }
    }
    if section == Section::Libraries {
        let origin = catalog.path.file_name().unwrap_or_default().to_string_lossy();
        for (word, _) in TABLES.iter().filter(|(_, other)| catalog.entries.iter().any(|e| e.section == *other)) {
            found.push(((*word).to_owned(), origin.clone().into_owned()));
        }
    }
    (!found.is_empty()).then_some((start + at..start + to, found))
}

/// The tables of a catalog that its accessors name.
const TABLES: [(&str, Section); 3] =
    [("versions", Section::Versions), ("bundles", Section::Bundles), ("plugins", Section::Plugins)];

/// Whether Gradle generates accessors for `script`: for a project's build script, not for settings and the scripts of
/// convention plugins.
fn has_accessors(script: &Path, root: &Path) -> bool {
    let name = script.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let source = script.strip_prefix(root).unwrap_or(script).components().any(|c| c.as_os_str() == "src");
    is_script(script) && !source && !["settings.gradle", "init.gradle"].iter().any(|n| name.starts_with(n))
}

/// What `entry` stands for in the catalog file `doc`, one line per dependency: `group:artifact:version` of a library
/// or of each library of a bundle, `id:version` of a plugin, the version itself.
fn resolved_in(doc: &toml::Table, entry: &Entry) -> Option<Vec<String>> {
    let versions = doc.get("versions");
    let with_version =
        |name: String, value: &toml::Value| match value.get("version").and_then(|v| version_text(v, versions)) {
            Some(version) => format!("{name}:{version}"),
            None => name,
        };
    let library = |value: &toml::Value| {
        if let Some(s) = value.as_str() {
            return Some(s.to_owned());
        }
        let field = |k: &str| value.get(k).and_then(|v| v.as_str());
        let module = match field("module") {
            Some(module) => module.to_owned(),
            None => format!("{}:{}", field("group")?, field("name")?),
        };
        Some(with_version(module, value))
    };
    let table = |name: &str| doc.get(name).and_then(|t| t.as_table());
    match entry.section {
        Section::Versions => Some(vec![version_text(table("versions")?.get(&entry.alias)?, None)?]),
        Section::Libraries => Some(vec![library(table("libraries")?.get(&entry.alias)?)?]),
        Section::Plugins => {
            let value = table("plugins")?.get(&entry.alias)?;
            let id = value.as_str().or_else(|| value.get("id")?.as_str())?;
            Some(vec![with_version(id.to_owned(), value)])
        }
        Section::Bundles => {
            let libraries = table("libraries")?;
            let names = table("bundles")?.get(&entry.alias)?.as_array()?;
            let lines = names
                .iter()
                .filter_map(|n| n.as_str())
                .map(|name| aliased(libraries, name).and_then(library).unwrap_or_else(|| name.to_owned()));
            Some(lines.collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    const TOML: &str = "[versions]\nktor = \"2.3.4\"\n\n[libraries]\nktor-client = { module = \"io.ktor:ktor-client-core\", version.ref = \"ktor\" }\n\"ktor-client-cio\" = { module = \"io.ktor:ktor-client-cio\", version.ref = \"ktor\" }\nspring_boot_starter = \"org.springframework.boot:spring-boot-starter:3.2.0\"\n\n[bundles]\nktor = [\n  \"ktor-client\",\n  \"ktor-client-cio\",\n]\n\n[plugins]\nkotlin-jvm = { id = \"org.jetbrains.kotlin.jvm\", version = \"1.9.22\" }\n";

    #[test]
    fn a_catalog_lists_its_aliases_where_they_are_declared() {
        let c = parse("libs", Path::new("/p/gradle/libs.versions.toml"), TOML);
        let list: Vec<(Section, &str, u32, u32)> =
            c.entries.iter().map(|e| (e.section, e.alias.as_str(), e.line, e.col)).collect();
        assert_eq!(
            list,
            vec![
                (Section::Versions, "ktor", 1, 0),
                (Section::Libraries, "ktor-client", 4, 0),
                (Section::Libraries, "ktor-client-cio", 5, 1),
                (Section::Libraries, "spring_boot_starter", 6, 0),
                (Section::Bundles, "ktor", 9, 0),
                (Section::Plugins, "kotlin-jvm", 15, 0),
            ]
        );
    }

    #[test]
    fn accessors_find_their_entries() {
        let c = parse("libs", Path::new("/p/gradle/libs.versions.toml"), TOML);
        let line = "    implementation(libs.ktor.client.cio)";
        let at = line.find("cio").unwrap();
        let (_, e) = lookup(std::slice::from_ref(&c), line, at).unwrap();
        assert_eq!(e.alias, "ktor-client-cio");
        let at = line.find("libs").unwrap() + 2;
        assert_eq!(lookup(std::slice::from_ref(&c), line, at).unwrap().1.alias, "ktor-client-cio", "the whole chain");
        let line = "implementation(libs.spring.boot.starter)";
        assert_eq!(lookup(std::slice::from_ref(&c), line, 22).unwrap().1.line, 6);
        let line = "alias(libs.plugins.kotlin.jvm)";
        assert_eq!(lookup(std::slice::from_ref(&c), line, 20).unwrap().1.section, Section::Plugins);
        let line = "version = libs.versions.ktor.get()";
        assert_eq!(lookup(std::slice::from_ref(&c), line, 18).unwrap().1.section, Section::Versions);
        let line = "implementation(libs.bundles.ktor)";
        assert_eq!(lookup(std::slice::from_ref(&c), line, 22).unwrap().1.section, Section::Bundles);
        assert_eq!(lookup(std::slice::from_ref(&c), "implementation(other.ktor)", 18), None);
        assert_eq!(chain_at("val x = 1", 4), None);
    }

    /// The catalog entry of the accessor at byte `byte` of `line` in a script, among `catalogs`.
    fn lookup<'a>(catalogs: &'a [Catalog], line: &str, byte: usize) -> Option<(&'a Catalog, &'a Entry)> {
        let (_, _, segments) = chain_at(line, byte)?;
        let catalog = catalogs.iter().find(|c| c.name == segments[0])?;
        Some((catalog, entry(catalog, &segments[1..])?))
    }

    /// The accessors at `|` in the script `name` of a build with two catalogs, and the text they replace.
    fn accessors(name: &str, line: &str) -> Option<(String, Vec<String>)> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("gradle")).unwrap();
        let settings = "versionCatalogs { create(\"tools\") { from(files(\"gradle/tools.versions.toml\")) } }";
        std::fs::write(dir.path().join("settings.gradle.kts"), settings).unwrap();
        std::fs::write(dir.path().join("gradle/libs.versions.toml"), TOML).unwrap();
        std::fs::write(dir.path().join("gradle/tools.versions.toml"), "[libraries]\nlint_core = \"g:lint:1\"\n")
            .unwrap();
        let text = format!("dependencies {{\n    {line}\n}}\n");
        let (at, text) = (text.find('|').unwrap(), text.replacen('|', "", 1));
        let (range, found) = complete(&dir.path().join(name), dir.path(), &text, at)?;
        Some((text[range].to_owned(), found.into_iter().map(|(a, detail)| format!("{a} {detail}")).collect()))
    }

    #[test]
    fn accessors_complete_from_the_catalogs_of_the_build() {
        let of = |line: &str| accessors("app/build.gradle.kts", line).unwrap_or_else(|| panic!("{line}"));
        let all = [
            "ktor.client io.ktor:ktor-client-core:2.3.4",
            "ktor.client.cio io.ktor:ktor-client-cio:2.3.4",
            "spring.boot.starter org.springframework.boot:spring-boot-starter:3.2.0",
            "versions libs.versions.toml",
            "bundles libs.versions.toml",
            "plugins libs.versions.toml",
        ];
        assert_eq!(of("implementation(libs.|)"), (String::new(), all.map(str::to_owned).to_vec()));
        assert_eq!(of("implementation(libs.ktor.cl|)").0, "ktor.cl");
        assert_eq!(of("implementation(libs.kt|or.client)").0, "ktor.client");
        assert_eq!(of("version = libs.versions.|"), (String::new(), vec!["ktor 2.3.4".to_owned()]));
        assert_eq!(of("alias(libs.plugins.ko|)").1, ["kotlin.jvm org.jetbrains.kotlin.jvm:1.9.22"]);
        assert_eq!(of("implementation(libs.bundles.k|)").0, "k");
        assert_eq!(of("implementation(tools.|)").1, ["lint.core g:lint:1"]);
        assert!(accessors("build.gradle", "implementation libs.|").is_some());
        assert_eq!(of("/* ё */ implementation(libs.kt|ё)").0, "kt");
        for line in
            ["ё.|", "libs.ё|", "li|bs.ktor", "other.|", "my.libs.|", "// libs.|", "println(\"libs.|\")", "val x = |"]
        {
            assert_eq!(accessors("build.gradle.kts", line), None, "{line}");
        }
        for name in ["settings.gradle.kts", "buildSrc/src/main/kotlin/conv.gradle.kts", "src/main/kotlin/App.kt"] {
            assert_eq!(accessors(name, "libs.|"), None, "{name}");
        }
    }

    #[test]
    fn an_entry_resolves_to_its_coordinates() {
        let toml = "[versions]\nktor = \"2.3.4\"\nguava = { strictly = \"[31,33[\", prefer = \"32.1\" }\n\n[libraries]\nktor-client = { module = \"io.ktor:client\", version.ref = \"ktor\" }\nguava = { group = \"com.google.guava\", name = \"guava\", version.ref = \"guava\" }\nbom-managed = { module = \"a:b\" }\nplain = \"c:d:1.0\"\n\n[bundles]\nall = [\n  \"ktor_client\", # same alias\n  \"plain\",\n]\n\n[plugins]\njvm = { id = \"org.jvm\", version = \"1.9\" }\n";
        let c = parse("libs", Path::new("/p/gradle/libs.versions.toml"), toml);
        let of = |chain: &str| {
            let (_, e) = lookup(std::slice::from_ref(&c), chain, 6).unwrap();
            resolved_in(&toml::from_str(toml).unwrap(), e).unwrap().join(" | ")
        };
        assert_eq!(of("libs.ktor.client"), "io.ktor:client:2.3.4");
        assert_eq!(of("libs.guava"), "com.google.guava:guava:strictly [31,33[, prefer 32.1");
        assert_eq!(of("libs.bom.managed"), "a:b", "a BOM gives the version");
        assert_eq!(of("libs.bundles.all"), "io.ktor:client:2.3.4 | c:d:1.0");
        assert_eq!(of("libs.plugins.jvm"), "org.jvm:1.9");
        assert_eq!(of("libs.versions.ktor"), "2.3.4");
    }

    #[test]
    fn settings_declare_more_catalogs() {
        let settings = "dependencyResolutionManagement {\n  versionCatalogs {\n    create(\"tools\") { from(files(\"gradle/tools.versions.toml\")) }\n    create(\"spring\") {\n      from(\"org.springframework:catalog:1.0\")\n    }\n  }\n}\n";
        assert_eq!(
            declared_catalogs(settings),
            vec![
                Declared::File { name: "tools".into(), file: "gradle/tools.versions.toml".into() },
                Declared::Published { name: "spring".into(), artifact: "org.springframework:catalog:1.0".into() },
            ]
        );
    }

    #[test]
    fn a_kotlin_delegate_names_its_catalog() {
        let settings = r#"versionCatalogs {
            val empty by creating
            val tools by creating { from(files("gradle/deps.toml")) }
            val testing by registering {
              from(files("gradle/testing.toml"))
            }
            val typed: VersionCatalogBuilder by creating { from(files("gradle/typed.toml")) }
            val lazy: NamedDomainObjectProvider<VersionCatalogBuilder> by registering { from("com.acme:catalog:1.0") }
            val libs by getting { from(files("gradle/main.toml")) }
            val shared by existing { from(files("gradle/shared.toml")) }
            val other = create("named") { from(files("named.toml")) }
        }"#;
        let file = |name: &str, file: &str| Declared::File { name: name.into(), file: file.into() };
        assert_eq!(
            declared_catalogs(settings),
            [
                file("tools", "gradle/deps.toml"),
                file("testing", "gradle/testing.toml"),
                file("typed", "gradle/typed.toml"),
                Declared::Published { name: "lazy".into(), artifact: "com.acme:catalog:1.0".into() },
                file("libs", "gradle/main.toml"),
                file("shared", "gradle/shared.toml"),
                file("named", "named.toml"),
            ]
        );
    }

    #[test]
    fn a_catalog_is_found_however_it_is_declared() {
        let file = |name: &str, file: &str| Declared::File { name: name.into(), file: file.into() };
        // Gradle 9.9.4 creates the catalog for each of these.
        for declaration in [
            r#"versionCatalogs.register("tools") { from(files("deps.toml")) }"#,
            r#"versionCatalogs.maybeCreate("tools").from(files("deps.toml"))"#,
            r#"versionCatalogs.create("tools", { from(files("deps.toml")) })"#,
            r#"versionCatalogs { create("tools", { from(files("deps.toml")) }) }"#,
            "versionCatalogs.create 'tools', { from files('deps.toml') }",
            "versionCatalogs { register 'tools', { from files('deps.toml') } }",
            r#"versionCatalogs.create("tools").from(files("deps.toml"))"#,
            r#"versionCatalogs { create("tools").from(files("deps.toml")) }"#,
            r#"val tools by versionCatalogs.creating { from(files("deps.toml")) }"#,
            r#"val tools: VersionCatalogBuilder by versionCatalogs.creating { from(files("deps.toml")) }"#,
        ] {
            let settings = format!(
                "dependencyResolutionManagement {{\n{declaration}\nversionCatalogs {{ create(\"next\") {{ from(files(\"next.toml\")) }} }}\n}}"
            );
            assert_eq!(
                declared_catalogs(&settings),
                [file("tools", "deps.toml"), file("next", "next.toml")],
                "{declaration}"
            );
        }
        let computed = r#"versionCatalogs {
            create("computed").from(files(path))
            create("tools").from(files("deps.toml"))
        }
        val other by configurations.creating { from(files("bad.toml")) }"#;
        assert_eq!(declared_catalogs(computed), [file("tools", "deps.toml")]);
        let unclosed = "versionCatalogs.create(\"tools\").from(\nversionCatalogs { create(\"next\") { from(files(\"next.toml\")) } }";
        assert_eq!(declared_catalogs(unclosed), [file("next", "next.toml")]);
    }

    #[test]
    fn a_catalog_is_read_again_when_its_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let (script, file) = (dir.path().join("build.gradle"), dir.path().join("gradle/libs.versions.toml"));
        std::fs::create_dir_all(dir.path().join("gradle")).unwrap();
        std::fs::write(&file, "[libraries]\na = \"g:a:1\"\n").unwrap();
        let read = || file_catalog(&script, dir.path(), "libs").unwrap();
        let first = read();
        assert!(Arc::ptr_eq(&first, &read()), "the same revision is not read twice");
        assert_eq!(first.resolved(&first.catalog.entries[0]).unwrap(), ["g:a:1"]);
        std::fs::write(&file, "[libraries]\nlonger = \"g:longer:1\"\n").unwrap();
        assert_eq!(read().catalog.entries[0].alias, "longer");
        assert!(file_catalog(&script, dir.path(), "project").is_none());
        std::fs::remove_file(&file).unwrap();
        assert!(file_catalog(&script, dir.path(), "libs").is_none());
    }

    #[test]
    fn a_build_without_settings_reads_the_catalog_of_its_project() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("build.gradle");
        std::fs::create_dir_all(dir.path().join("gradle")).unwrap();
        std::fs::write(&script, "dependencies { implementation(libs.ktor.client) }\n").unwrap();
        std::fs::write(
            dir.path().join("gradle/libs.versions.toml"),
            "[libraries]\nktor-client = \"io.ktor:ktor-client-core:2.3.0\"\n",
        )
        .unwrap();
        let (catalogs, _) = file_catalogs(&script, dir.path());
        assert_eq!(catalogs.iter().map(|c| c.catalog.name.as_str()).collect::<Vec<_>>(), ["libs"]);
    }
}
