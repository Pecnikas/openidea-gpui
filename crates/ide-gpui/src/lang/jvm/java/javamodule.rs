//! The names in a `module-info.java` the Java server has no declaration for: the packages of `exports`, `opens`, `uses`
//! and `provides`, and the modules a dependency JAR without a descriptor makes (an automatic module, named by its
//! manifest or its file name).

use crate::edit::actions::line_start;
use crate::lang::jvm::java::javanav::{PackageSegment, segment_in};
use ide_core::{Location, Pos, Range};
use ide_host::Host;
use ide_host::ops;
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

pub fn applies(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == "module-info.java")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Name {
    Package(PackageSegment),
    Module(String),
}

fn without_comments(text: &str) -> String {
    static COMMENT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?s)/\*.*?\*/|//[^\r\n]*").expect("a valid pattern"));
    COMMENT.replace_all(text, |c: &regex::Captures| " ".repeat(c[0].len())).into_owned()
}

/// The package segment or module name at byte `offset` of the descriptor `text`. A directive can span lines.
pub fn name_at(text: &str, offset: usize) -> Option<Name> {
    static HEADER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bmodule\s+[\w.]+\s*\{").expect("a valid pattern"));
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\w.]+").expect("a valid pattern"));
    let code = without_comments(text);
    let header = HEADER.find(&code)?.end();
    if offset < header {
        return None;
    }
    let from = code[header..offset].rfind(';').map_or(header, |i| header + i + 1);
    let to = code[offset..].find([';', '}']).map_or(code.len(), |i| offset + i);
    let col = offset - from;
    let words: Vec<_> = WORD.find_iter(&code[from..to]).collect();
    let at = words.iter().position(|w| (w.start()..=w.end()).contains(&col))?;
    let word = &words[at];
    let after = |clause: &str| at > 2 && words[2].as_str() == clause;
    let parts: Vec<&str> = word.as_str().split('.').collect();
    let module = || Some(Name::Module(word.as_str().to_owned()));
    match words[0].as_str() {
        "requires" if at > 0 && at == words.len() - 1 => module(),
        "exports" | "opens" if after("to") => module(),
        "exports" | "opens" if at == 1 => segment_in(&parts, word.start(), col).map(Name::Package),
        "uses" | "provides" if at == 1 || after("with") => {
            let types = parts.iter().position(|p| p.starts_with(char::is_uppercase)).unwrap_or(parts.len() - 1);
            segment_in(&parts[..types], word.start(), col).map(Name::Package)
        }
        _ => None,
    }
}

/// The name a `module-info.java` gives its module, and where.
fn declared(text: &str) -> Option<(String, Pos)> {
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bmodule\s+([\w.]+)\s*\{").expect("a valid pattern"));
    let code = without_comments(text);
    let name = NAME.captures(&code)?.get(1)?;
    let line = line_start(&code, name.start());
    let row = code[..line].matches('\n').count() as u32;
    Some((name.as_str().to_owned(), Pos::new(row, text[line..name.start()].encode_utf16().count() as u32)))
}

/// `Automatic-Module-Name` of a JAR's manifest and its line. A long value goes on in lines that start with a space.
fn manifest_name(manifest: &str) -> Option<(String, u32)> {
    let mut lines = manifest.lines().enumerate().skip_while(|(_, l)| !header_is(l, "Automatic-Module-Name"));
    let (row, first) = lines.next()?;
    let mut name = first.split_once(':')?.1.trim().to_owned();
    for (_, more) in lines.take_while(|(_, l)| l.starts_with(' ')) {
        name.push_str(more.trim());
    }
    (!name.is_empty()).then_some((name, row as u32))
}

fn header_is(line: &str, header: &str) -> bool {
    line.split_once(':').is_some_and(|(name, _)| name.eq_ignore_ascii_case(header))
}

/// The module name the JDK derives from a JAR's file name: no version, other characters as single dots.
fn file_module(jar: &Path) -> Option<String> {
    static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-\d+(?:\.|$)").expect("a valid pattern"));
    let stem = jar.file_stem()?.to_string_lossy();
    let stem = &stem[..VERSION.find(&stem).map_or(stem.len(), |v| v.start())];
    let parts: Vec<&str> = stem.split(|c: char| !c.is_ascii_alphanumeric()).filter(|p| !p.is_empty()).collect();
    (!parts.is_empty()).then(|| parts.join("."))
}

/// Where the JAR at `jar` gives itself the name `module`: the line of its manifest, else the JAR itself. A JAR with a
/// descriptor of its own is no automatic module.
fn automatic(jar: &Path, module: &str) -> Option<Location> {
    let manifest = ide_vfs::load_text(&ide_vfs::archive_entry_path(jar, "META-INF/MANIFEST.MF")).ok();
    let (at, row) = match manifest.as_ref().and_then(|m| manifest_name(&m.text)) {
        Some((name, _)) if name != module => return None,
        Some((_, row)) => (ide_vfs::archive_entry_path(jar, "META-INF/MANIFEST.MF"), row),
        None if file_module(jar).as_deref() == Some(module) => (ide_vfs::archive_root(jar), 0),
        None => return None,
    };
    let entries = ide_vfs::archive_file_names(jar).ok()?;
    let descriptor = |e: &String| {
        e == "module-info.class" || e.starts_with("META-INF/versions/") && e.ends_with("/module-info.class")
    };
    (!entries.iter().any(descriptor)).then(|| location(at, Pos::new(row, 0)))
}

fn location(path: PathBuf, at: Pos) -> Location {
    Location { path: path.into(), range: Range::new(at, at), uri: None }
}

/// The declaration of `module`: a descriptor of the project, the JDK's own in its sources, or a dependency JAR.
pub async fn module(host: &Host, w: &str, module: String, libraries: Vec<PathBuf>) -> Option<Location> {
    let own = ops::nav::find_files_named(host, w, "module-info.java".into()).await.unwrap_or_default();
    let look = move || {
        let own = own.into_iter().map(|p| p.into_path_buf()).find_map(|path| {
            let (_, at) = declared(&ide_vfs::load_text(&path).ok()?.text).filter(|(name, _)| *name == module)?;
            Some(location(path, at))
        });
        own.or_else(|| {
            let sources = libraries.iter().filter(|root| root.file_name().is_some_and(|n| n == module.as_str()));
            sources.map(|root| root.join("module-info.java")).find_map(|path| {
                let (_, at) = declared(&ide_vfs::load_text(&path).ok()?.text)?;
                Some(location(path, at))
            })
        })
        .or_else(|| {
            let jars = libraries.iter().filter_map(|root| ide_vfs::split_archive_path(root)).filter(|(jar, entry)| {
                let name = jar.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                entry.is_empty()
                    && name.ends_with(".jar")
                    && !name.ends_with("-sources.jar")
                    && !name.ends_with("-javadoc.jar")
            });
            jars.into_iter().find_map(|(jar, _)| automatic(&jar, &module))
        })
    };
    tokio::task::spawn_blocking(look).await.ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    const INFO: &str = "/* module x { */\n@Deprecated\nopen module com.acme.app {\n    requires static transitive org.auto.mod; // requires a.b;\n    exports com.acme.api to com.acme.web,\n        java.sql;\n    opens com.acme.model;\n    uses java.lang.System.LoggerFinder;\n    provides com.acme.api.Service with\n        com.acme.impl.First, com.acme.alt.Second;\n}\n";

    fn at(around: &str, word: &str) -> Option<Name> {
        let start = INFO.find(around).unwrap();
        name_at(INFO, start + INFO[start..].find(word).unwrap() + 1)
    }

    #[test]
    fn a_name_is_a_module_or_a_segment_of_a_package() {
        let module = |name: &str| Some(Name::Module(name.into()));
        let package =
            |name: &str, within: &str| Some(Name::Package(PackageSegment { name: name.into(), within: within.into() }));
        assert_eq!(at("transitive org", "auto"), module("org.auto.mod"));
        assert_eq!(at("to com.acme.web", "web"), module("com.acme.web"));
        assert_eq!(at("java.sql", "sql"), module("java.sql"));
        assert_eq!(at("com.acme.api to", "acme"), package("com.acme", "com.acme.api"));
        assert_eq!(at("com.acme.model", "model"), package("com.acme.model", "com.acme.model"));
        assert_eq!(at("java.lang.System", "lang"), package("java.lang", "java.lang"));
        assert_eq!(at("com.acme.api.Service", "api"), package("com.acme.api", "com.acme.api"));
        assert_eq!(at("com.acme.alt.Second", "alt"), package("com.acme.alt", "com.acme.alt"));
        for (around, word) in [
            ("requires static", "requires"),
            ("requires static", "static"),
            ("requires a.b", "a.b"),
            ("module com.acme.app", "acme"),
            ("System.LoggerFinder", "System"),
            ("System.LoggerFinder", "Logger"),
            ("impl.First", "First"),
            ("Service with", "with"),
        ] {
            assert_eq!(at(around, word), None, "{word}");
        }
        assert_eq!(declared(INFO), Some(("com.acme.app".into(), Pos::new(2, 12))));
    }

    #[test]
    fn a_jar_is_named_by_its_manifest_else_by_its_file() {
        let manifest = "Manifest-Version: 1.0\r\nAutomatic-Module-Name: org.demo.a.very.long\r\n .name\r\nX: y\r\n";
        assert_eq!(manifest_name(manifest), Some(("org.demo.a.very.long.name".into(), 1)));
        assert_eq!(manifest_name("Manifest-Version: 1.0\n"), None);
        let named = |jar: &str| file_module(Path::new(jar)).unwrap();
        assert_eq!(named("/m2/plain-thing-1.2.jar"), "plain.thing");
        assert_eq!(named("/m2/a__b.c-2-beta.jar"), "a.b.c.2.beta");
        assert_eq!(named("/m2/lib-33.4.8-jre.jar"), "lib");
        assert_eq!(named("/m2/lib-7.jar"), "lib");
    }
}
