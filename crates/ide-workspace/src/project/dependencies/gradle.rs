//! Gradle build scripts (`build.gradle(.kts)`, `settings.gradle(.kts)`) and version catalogs (`*.versions.toml`):
//! the `group:artifact:version` coordinates they declare, the coordinate under the caret for completion, and whether
//! Maven Central has a newer stable version.
mod repositories;

use super::{DependencyUpdate, ManifestDependency};
pub use repositories::Repository;
use std::cmp::Ordering;

/// Whether `name` is a file this module reads.
pub fn is_gradle_file(name: &str) -> bool {
    name.ends_with(".gradle") || name.ends_with(".gradle.kts") || name.ends_with(".versions.toml")
}

fn is_catalog(name: &str) -> bool {
    name.ends_with(".versions.toml")
}

fn utf16(text: &str, byte: usize) -> u32 {
    text[..byte].encode_utf16().count() as u32
}

fn byte_at(text: &str, offset: u32) -> usize {
    let mut seen = 0u32;
    for (byte, c) in text.char_indices() {
        if seen >= offset {
            return byte;
        }
        seen += c.len_utf16() as u32;
    }
    text.len()
}

fn coordinate_part(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// A version Gradle resolves as written: no `$`/`${}` interpolation, range, dynamic `+` or `latest.` selector.
fn plain_version(v: &str) -> bool {
    coordinate_part(v) && !v.starts_with("latest.") && !v.contains('+')
}

/// The string literals of a line-oriented text, as byte ranges of their contents (quotes excluded). Kotlin and Groovy
/// strings in double or single quotes; comments (`//` and `/* … */`, `#` in TOML) have none.
fn strings(text: &str, toml: bool) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if (!toml && b == b'/' && bytes.get(i + 1) == Some(&b'/')) || (toml && b == b'#') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if !toml && bytes[i..].starts_with(b"/*") {
            i = text[i + 2..].find("*/").map_or(bytes.len(), |end| i + 2 + end + 2);
            continue;
        }
        if b == b'"' || b == b'\'' {
            let start = i + 1;
            let mut j = start;
            while j < bytes.len() && bytes[j] != b && bytes[j] != b'\n' {
                if bytes[j] == b'\\' {
                    j += 1;
                }
                j += 1;
            }
            let end = j.min(bytes.len());
            out.push((start, end));
            i = end + 1;
            continue;
        }
        i += 1;
    }
    out
}

/// `group:artifact:version` (with an optional `:classifier` or `@ext`) in a string's contents: the byte range of the
/// version within the contents.
fn split_coordinate(s: &str) -> Option<(String, String, usize, usize)> {
    let body = s.split('@').next()?;
    let parts: Vec<&str> = body.split(':').collect();
    if !(3..=4).contains(&parts.len()) || !parts[..2].iter().all(|p| coordinate_part(p)) {
        return None;
    }
    let from = parts[0].len() + parts[1].len() + 2;
    let to = from + parts[2].len();
    Some((parts[0].to_owned(), parts[1].to_owned(), from, to))
}

/// The value of `key = "…"` on `line`, as the byte range of its contents within `line`.
fn toml_value(line: &str, key: &str) -> Option<(usize, usize)> {
    if key.is_empty() {
        return None;
    }
    let mut search = 0;
    while let Some(found) = line[search..].find(key) {
        let at = search + found;
        search = at + key.len();
        let before = line[..at].chars().next_back();
        if before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-') {
            continue;
        }
        let rest = line[search..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else { continue };
        let rest = rest.trim_start();
        let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
        let start = line.len() - rest.len() + 1;
        let end = start + line[start..].find(quote)?;
        return Some((start, end));
    }
    None
}

/// Every coordinate with a plain version that the file declares: `"g:a:v"` strings in scripts and catalogs, and the
/// catalog's `module = "g:a"` / `group = "g", name = "a"` libraries with `version = "v"` or `version.ref = "key"`
/// (the version is then the `[versions]` entry). The plugins of a catalog count by their marker artifacts
/// ([`plugin_marker`]). `from`/`to` are UTF-16 offsets of the version.
pub fn dependencies(file_name: &str, text: &str) -> Vec<ManifestDependency> {
    let mut out = Vec::new();
    let toml = is_catalog(file_name);
    for (start, end) in strings(text, toml) {
        if let Some((group, artifact, vf, vt)) = split_coordinate(&text[start..end]) {
            let version = &text[start + vf..start + vt];
            if plain_version(version) {
                out.push(ManifestDependency {
                    package: format!("{group}:{artifact}"),
                    requirement: version.to_owned(),
                    from: utf16(text, start + vf),
                    to: utf16(text, start + vt),
                });
            }
        }
    }
    if !toml {
        return out;
    }
    let versions = catalog_versions(text);
    let mut line_start = 0;
    let mut section = String::new();
    for line in text.split_inclusive('\n') {
        let at = line_start;
        line_start += line.len();
        let trimmed = line.trim();
        if let Some(name) = trimmed.strip_prefix('[').and_then(|t| t.split(']').next()) {
            section = name.trim().to_owned();
            continue;
        }
        if section == "plugins"
            && let Some((id, from, to)) = plugin_text(line)
        {
            let version = &line[from..to];
            if plain_version(version) {
                out.push(ManifestDependency {
                    package: plugin_marker(id),
                    requirement: version.to_owned(),
                    from: utf16(text, at + from),
                    to: utf16(text, at + to),
                });
            }
            continue;
        }
        if section != "libraries" && section != "plugins" {
            continue;
        }
        let plugin = (section == "plugins").then(|| toml_value(line, "id").map(|(s, e)| plugin_marker(&line[s..e])));
        let module = plugin.unwrap_or_else(|| {
            toml_value(line, "module").map(|(s, e)| line[s..e].to_owned()).or_else(|| {
                let group = toml_value(line, "group").map(|(s, e)| &line[s..e])?;
                let name = toml_value(line, "name").map(|(s, e)| &line[s..e])?;
                Some(format!("{group}:{name}"))
            })
        });
        let Some(module) = module.filter(|m| m.split(':').count() == 2 && m.split(':').all(coordinate_part)) else {
            continue;
        };
        let (from, to, version) = if let Some((s, e)) = toml_value(line, "version") {
            (at + s, at + e, line[s..e].to_owned())
        } else if let Some((s, e)) = toml_value(line, "version.ref").or_else(|| toml_value(line, "ref")) {
            let Some(&(vs, ve)) = versions.iter().find(|(k, _)| *k == &line[s..e]).map(|(_, r)| r) else { continue };
            (vs, ve, text[vs..ve].to_owned())
        } else {
            continue;
        };
        if plain_version(&version) && !out.iter().any(|d| d.from == utf16(text, from) && d.package == module) {
            out.push(ManifestDependency {
                package: module,
                requirement: version,
                from: utf16(text, from),
                to: utf16(text, to),
            });
        }
    }
    out
}

/// The artifact that stands for the plugin `id` in Maven repositories.
pub fn plugin_marker(id: &str) -> String {
    format!("{id}:{id}.gradle.plugin")
}

pub fn is_plugin_marker(package: &str) -> bool {
    package.split_once(':').is_some_and(|(id, _)| plugin_marker(id) == package)
}

/// `alias = "id:version"` of `[plugins]`: the id, and the byte range of the version in `line`.
fn plugin_text(line: &str) -> Option<(&str, usize, usize)> {
    let (key, value) = line.split_once('=')?;
    let value = value.trim_start();
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\'') && !key.trim_start().starts_with('#'))?;
    let start = line.len() - value.len() + 1;
    let end = start + line[start..].find(quote)?;
    let (id, version) = line[start..end].split_once(':')?;
    coordinate_part(id).then_some((id, end - version.len(), end))
}

pub const PLUGIN_PORTAL: &str = "https://plugins.gradle.org/m2";

/// The Maven repositories a settings script resolves plugins from (`pluginManagement { repositories { … } }`), as far
/// as their addresses are written out; the Gradle Plugin Portal when it names none, as Gradle does.
pub fn plugin_repositories(settings: &str) -> Vec<Repository> {
    let code: Vec<(usize, char)> = code_chars(settings);
    let block = block_in(settings, &code, 0..settings.len(), "pluginManagement")
        .and_then(|outer| block_in(settings, &code, outer, "repositories"));
    match block {
        Some(block) => repositories::repositories(settings, &code, block),
        None => vec![Repository::unfiltered(PLUGIN_PORTAL)],
    }
}

/// The characters outside strings and comments.
fn code_chars(text: &str) -> Vec<(usize, char)> {
    let literals = strings(text, false);
    let mut literals = literals.iter().peekable();
    let mut out = Vec::new();
    let mut skip = 0;
    for (at, c) in text.char_indices() {
        while literals.next_if(|(_, end)| *end < at).is_some() {}
        if at < skip || literals.peek().is_some_and(|(start, end)| *start <= at && at < *end) {
            continue;
        }
        let rest = &text[at..];
        if rest.starts_with("//") {
            skip = at + rest.find('\n').unwrap_or(rest.len());
        } else if rest.starts_with("/*") {
            skip = at + rest.find("*/").map_or(rest.len(), |i| i + 2);
        } else {
            out.push((at, c));
        }
    }
    out
}

/// Where the word `name` stands in the code within `range`.
fn words<'a>(
    text: &'a str,
    code: &'a [(usize, char)],
    range: std::ops::Range<usize>,
    name: &'a str,
) -> impl Iterator<Item = usize> + 'a {
    let part = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    text[range.clone()].match_indices(name).map(move |(i, _)| range.start + i).filter(move |at| {
        code.binary_search_by_key(at, |(i, _)| *i).is_ok()
            && !part(text[..*at].chars().next_back())
            && !part(text[at + name.len()..].chars().next())
    })
}

/// The inside of the block `name { … }` within `range`.
fn block_in(
    text: &str,
    code: &[(usize, char)],
    range: std::ops::Range<usize>,
    name: &str,
) -> Option<std::ops::Range<usize>> {
    blocks_in(text, code, range, name).next().map(|(_, block)| block)
}

/// The blocks `name { … }` within `range`: where the word stands, and the inside.
fn blocks_in<'a>(
    text: &'a str,
    code: &'a [(usize, char)],
    range: std::ops::Range<usize>,
    name: &'a str,
) -> impl Iterator<Item = (usize, std::ops::Range<usize>)> + 'a {
    words(text, code, range.clone(), name).filter_map(move |at| {
        let after = at + name.len();
        let open =
            after + text[after..].find(|c: char| !c.is_whitespace()).filter(|i| text[after + i..].starts_with('{'))?;
        let mut depth = 0;
        for &(i, c) in code.iter().skip_while(|(i, _)| *i < open).take_while(|(i, _)| *i < range.end) {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                return Some((at, open + 1..i));
            }
        }
        None
    })
}

/// The `[versions]` entries of a catalog: key and the byte range of a plain string value.
fn catalog_versions(text: &str) -> Vec<(&str, (usize, usize))> {
    let mut out = Vec::new();
    let mut line_start = 0;
    let mut section = "";
    for line in text.split_inclusive('\n') {
        let at = line_start;
        line_start += line.len();
        let trimmed = line.trim();
        if let Some(name) = trimmed.strip_prefix('[').and_then(|t| t.split(']').next()) {
            section = name.trim();
            continue;
        }
        if section != "versions" {
            continue;
        }
        let Some((key, _)) = trimmed.split_once('=') else { continue };
        let key = key.trim().trim_matches('"');
        if let Some((s, e)) = toml_value(line, key) {
            out.push((key, (at + s, at + e)));
        }
    }
    out
}

/// Which part of a coordinate the caret is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Group,
    Artifact,
    Version,
}

/// The coordinate being typed at the caret: the replaced span (UTF-16), the text before the caret in it, and the
/// parts before it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoordinateTarget {
    pub from: u32,
    pub to: u32,
    pub typed: String,
    pub part: Part,
    pub group: Option<String>,
    pub artifact: Option<String>,
}

/// The coordinate under the caret at UTF-16 `offset`: a `"g:a:v"` string in a script or catalog, a catalog's
/// `module = "g:a"`, or the `version = "…"` beside a `module` in a catalog line.
pub fn completion_target(file_name: &str, text: &str, offset: u32) -> Option<CoordinateTarget> {
    if !is_gradle_file(file_name) {
        return None;
    }
    let toml = is_catalog(file_name);
    let caret = byte_at(text, offset);
    let (start, end) = strings(text, toml).into_iter().find(|&(s, e)| s <= caret && caret <= e)?;
    let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[end..].find('\n').map_or(text.len(), |i| end + i);
    let line = &text[line_start..line_end];
    let key_before = text[line_start..start - 1].trim_end().strip_suffix('=').map(str::trim_end);
    if toml && key_before.is_some_and(|k| k.ends_with("version") && !k.ends_with("version.ref")) {
        let module = toml_value(line, "module").map(|(s, e)| line[s..e].to_owned())?;
        let (group, artifact) = module.split_once(':')?;
        return Some(CoordinateTarget {
            from: utf16(text, start),
            to: utf16(text, end),
            typed: text[start..caret].trim().to_owned(),
            part: Part::Version,
            group: Some(group.to_owned()),
            artifact: Some(artifact.to_owned()),
        });
    }
    if toml && !key_before.is_some_and(|k| k.ends_with("module")) && !text[start..end].contains(':') {
        return None;
    }
    let contents = &text[start..end];
    let before = &text[start..caret];
    // After `@` comes the artifact's extension (`g:a:1.0@aar`), no coordinate part.
    if before.contains(char::is_whitespace) || before.contains('$') || before.contains('/') || before.contains('@') {
        return None;
    }
    let colons = before.matches(':').count();
    let part_start = start + before.rfind(':').map_or(0, |i| i + 1);
    let part_end =
        start + contents[part_start - start..].find([':', '@']).map_or(contents.len(), |i| part_start - start + i);
    let parts: Vec<&str> = before.split(':').collect();
    let part = match colons {
        0 => Part::Group,
        1 => Part::Artifact,
        2 => Part::Version,
        _ => return None,
    };
    if parts[..colons].iter().any(|p| !coordinate_part(p)) {
        return None;
    }
    // A bare word in a script string is not a coordinate yet: only offer groups once it looks like one.
    if part == Part::Group && !toml && !(before.contains('.') && coordinate_part(before)) {
        return None;
    }
    Some(CoordinateTarget {
        from: utf16(text, part_start),
        to: utf16(text, part_end),
        typed: text[part_start..caret].to_owned(),
        part,
        group: (colons >= 1).then(|| parts[0].to_owned()),
        artifact: (colons >= 2).then(|| parts[1].to_owned()),
    })
}

/// Maven-ish order: numeric runs numerically, qualifiers `alpha < beta < milestone < rc < snapshot < release < sp`.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    fn tokens(v: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = String::new();
        for c in v.chars() {
            let boundary = !c.is_ascii_alphanumeric()
                || cur.chars().last().is_some_and(|l| l.is_ascii_digit() != c.is_ascii_digit());
            if boundary && !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            if c.is_ascii_alphanumeric() {
                cur.push(c.to_ascii_lowercase());
            }
        }
        if !cur.is_empty() {
            out.push(cur);
        }
        out
    }
    fn rank(t: &str) -> u8 {
        match t {
            "a" | "alpha" => 0,
            "b" | "beta" => 1,
            "m" | "milestone" => 2,
            "rc" | "cr" => 3,
            "snapshot" => 4,
            "sp" => 6,
            _ => 5,
        }
    }
    // A missing part is a zero, or a release next to a qualifier: `1.0` = `1.0.0`, `1.0-rc1` < `1.0` < `1.0-sp1`.
    fn alone(t: &str) -> Ordering {
        match t.parse::<u64>() {
            Ok(0) => Ordering::Equal,
            Ok(_) => Ordering::Greater,
            Err(_) => rank(t).cmp(&5),
        }
    }
    let (a, b) = (tokens(a), tokens(b));
    for i in 0..a.len().max(b.len()) {
        let order = match (a.get(i).map(String::as_str), b.get(i).map(String::as_str)) {
            (Some(x), Some(y)) => match (x.parse::<u64>(), y.parse::<u64>()) {
                (Ok(m), Ok(n)) => m.cmp(&n),
                (Ok(_), Err(_)) => Ordering::Greater,
                (Err(_), Ok(_)) => Ordering::Less,
                (Err(_), Err(_)) => rank(x).cmp(&rank(y)).then_with(|| x.cmp(y)),
            },
            (Some(x), None) => alone(x),
            (None, Some(y)) => alone(y).reverse(),
            (None, None) => Ordering::Equal,
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    Ordering::Equal
}

/// A pre-release by its qualifier: alpha, beta, milestone, RC, snapshot, preview, dev, EAP.
pub fn is_prerelease(version: &str) -> bool {
    let v = version.to_ascii_lowercase();
    let qualifier = |q: &str| {
        v.split(|c: char| !c.is_ascii_alphanumeric()).any(|t| {
            t == q || (t.starts_with(q) && t[q.len()..].bytes().all(|b| b.is_ascii_digit()) && !t[q.len()..].is_empty())
        })
    };
    ["alpha", "a", "beta", "b", "m", "milestone", "rc", "cr", "snapshot", "preview", "pre", "dev", "eap", "ea"]
        .iter()
        .any(|q| qualifier(q))
}

/// The `-jre` / `-android` style suffix: a trailing alphabetic segment that is not a pre-release qualifier.
fn flavour(version: &str) -> Option<&str> {
    let (_, tail) = version.rsplit_once('-')?;
    (tail.bytes().all(|b| b.is_ascii_alphabetic()) && !is_prerelease(tail)).then_some(tail)
}

/// Old Central artifacts versioned by date (`20030203.000550`).
fn dated(version: &str) -> bool {
    version.bytes().take_while(u8::is_ascii_digit).count() >= 8
}

/// The newest version above `current` among `versions`: stable ones only, unless `current` is itself a pre-release.
pub fn update(current: &str, versions: &[String]) -> Option<DependencyUpdate> {
    let pre = is_prerelease(current);
    let latest = versions
        .iter()
        .filter(|v| (pre || !is_prerelease(v)) && flavour(v) == flavour(current) && (dated(current) || !dated(v)))
        .max_by(|a, b| compare_versions(a, b))?;
    (compare_versions(latest, current) == Ordering::Greater)
        .then(|| DependencyUpdate { latest: latest.clone(), replacement: latest.clone() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deps(name: &str, text: &str) -> Vec<(String, String, String)> {
        dependencies(name, text)
            .into_iter()
            .map(|d| {
                let slice: String =
                    String::from_utf16(&text.encode_utf16().collect::<Vec<_>>()[d.from as usize..d.to as usize])
                        .unwrap();
                (d.package, d.requirement, slice)
            })
            .collect()
    }

    #[test]
    fn scripts_declare_plain_string_coordinates() {
        let text = "dependencies {\n    implementation(\"org.slf4j:slf4j-api:2.0.13\")\n    // implementation(\"a.b:c:1.0\")\n    testImplementation('junit:junit:4.13.2')\n    implementation(\"x.y:z:$v\")\n    implementation(\"x.y:dyn:1.+\")\n    runtimeOnly(\"g.h:k:1.0:linux@zip\")\n    implementation(project(\":core\"))\n}\n";
        assert_eq!(
            deps("build.gradle.kts", text),
            vec![
                ("org.slf4j:slf4j-api".into(), "2.0.13".into(), "2.0.13".into()),
                ("junit:junit".into(), "4.13.2".into(), "4.13.2".into()),
                ("g.h:k".into(), "1.0".into(), "1.0".into()),
            ]
        );
    }

    #[test]
    fn catalogs_declare_modules_with_their_versions_and_refs() {
        let text = "[versions]\nktor = \"2.3.4\"\n\n[libraries]\nktor-client = { module = \"io.ktor:ktor-client-core\", version.ref = \"ktor\" }\nslf4j = { group = \"org.slf4j\", name = \"slf4j-api\", version = \"2.0.9\" }\nold = \"junit:junit:4.12\"\nbom = { module = \"a.b:bom\" }\n";
        assert_eq!(
            deps("libs.versions.toml", text),
            vec![
                ("junit:junit".into(), "4.12".into(), "4.12".into()),
                ("io.ktor:ktor-client-core".into(), "2.3.4".into(), "2.3.4".into()),
                ("org.slf4j:slf4j-api".into(), "2.0.9".into(), "2.0.9".into()),
            ]
        );
    }

    #[test]
    fn catalogs_declare_plugins_by_their_markers() {
        let text = "[versions]\nkotlin = \"2.0.0\"\n\n[libraries]\nstdlib = { module = \"org.jetbrains.kotlin:kotlin-stdlib\", version.ref = \"kotlin\" }\n\n[plugins]\njvm = { id = \"org.jetbrains.kotlin.jvm\", version.ref = \"kotlin\" }\nshadow = { id = \"com.example.shadow\", version = \"8.1.0\" }\nshort = \"com.example.short:1.2\"\n# old = \"com.example.old:1.2\"\nbare = { id = \"com.example.bare\" }\nrange = { id = \"com.example.range\", version = { strictly = \"[1,2[\" } }\ndynamic = \"com.example.dynamic:1.+\"\n";
        let marker = |id: &str| format!("{id}:{id}.gradle.plugin");
        assert_eq!(
            deps("libs.versions.toml", text),
            vec![
                ("org.jetbrains.kotlin:kotlin-stdlib".into(), "2.0.0".into(), "2.0.0".into()),
                (marker("org.jetbrains.kotlin.jvm"), "2.0.0".into(), "2.0.0".into()),
                (marker("com.example.shadow"), "8.1.0".into(), "8.1.0".into()),
                (marker("com.example.short"), "1.2".into(), "1.2".into()),
            ]
        );
        let windows = text.replace("[plugins]", "# ключ\n[plugins]").replace('\n', "\r\n");
        assert_eq!(deps("libs.versions.toml", &windows), deps("libs.versions.toml", text));
        assert!(is_plugin_marker(&marker("com.example.short")));
        assert!(!is_plugin_marker("com.example:short.gradle.plugin") && !is_plugin_marker("a:b"));
    }

    #[test]
    fn plugins_come_from_the_repositories_of_the_settings() {
        let addresses =
            |settings: &str| -> Vec<String> { plugin_repositories(settings).into_iter().map(|r| r.address).collect() };
        assert_eq!(addresses(""), [PLUGIN_PORTAL]);
        let elsewhere = "dependencyResolutionManagement { repositories { mavenCentral() } }";
        assert_eq!(addresses(elsewhere), [PLUGIN_PORTAL]);
        let kotlin = r#"pluginManagement {
    // repositories { mavenLocal() }
    includeBuild("build-logic")
    repositories {
        google { content { includeGroupByRegex("com\\.android.*") } }
        // maven("https://old.example.com")
        maven("https://repo.example.com/plugins/")
        maven { url = uri("https://more.example.com/m2") }
        maven("$base/m2")
        maven("http://plain.example.com")
        gradlePluginPortal()
    }
}
dependencyResolutionManagement { repositories { mavenCentral() } }"#;
        assert_eq!(
            addresses(kotlin),
            [
                "https://dl.google.com/dl/android/maven2",
                "https://repo.example.com/plugins",
                "https://more.example.com/m2",
                PLUGIN_PORTAL
            ]
        );
        assert_eq!(addresses(&kotlin.replace('\n', "\r\n")), addresses(kotlin));
        let other = "// ё\npluginManagementё { repositories { mavenCentral() } }";
        assert_eq!(addresses(other), [PLUGIN_PORTAL]);
        let groovy =
            "pluginManagement { repositories { maven { url 'https://repo.example.com/m2' }\n mavenCentral() } }";
        assert_eq!(addresses(groovy), ["https://repo.example.com/m2", "https://repo1.maven.org/maven2"]);
        let removed = r#"pluginManagement { repositories { /* maven("https://retired.example/m2")
            don't */ gradlePluginPortal() /* google() */ } }"#;
        assert_eq!(addresses(removed), [PLUGIN_PORTAL]);
    }

    #[test]
    fn dependencies_inside_block_comments_do_not_count() {
        let text = "/* implementation(\"com.example:old:1.0\") isn't used */\nimplementation(\"com.example:new:2.0\")";
        let found: Vec<_> = dependencies("build.gradle.kts", text).into_iter().map(|d| d.package).collect();
        assert_eq!(found, ["com.example:new"]);
        let glob = "exclude(\"**/*.txt\")\nimplementation(\"com.example:new:2.0\") // \"*/\"";
        assert_eq!(dependencies("build.gradle.kts", glob).len(), 1);
    }

    #[test]
    fn the_caret_in_a_coordinate_names_its_part() {
        let text = "implementation(\"org.jetbrains.kotlinx:kotlinx-coroutines-\")";
        let caret = text.find("-\")").unwrap() as u32 + 1;
        let t = completion_target("build.gradle.kts", text, caret).unwrap();
        assert_eq!(t.part, Part::Artifact);
        assert_eq!(t.typed, "kotlinx-coroutines-");
        assert_eq!(t.group.as_deref(), Some("org.jetbrains.kotlinx"));
        assert_eq!(&text[t.from as usize..t.to as usize], "kotlinx-coroutines-");

        let text = "implementation(\"io.ktor:ktor-client-core:2.\")";
        let caret = text.find("2.").unwrap() as u32 + 2;
        let t = completion_target("build.gradle.kts", text, caret).unwrap();
        assert_eq!((t.part, t.typed.as_str(), t.artifact.as_deref()), (Part::Version, "2.", Some("ktor-client-core")));

        // The version ends before the artifact's extension, which a completion keeps.
        let text = "implementation(\"g:a:1.0@aar\")";
        let caret = text.find("@").unwrap() as u32;
        let t = completion_target("build.gradle.kts", text, caret).unwrap();
        assert_eq!((t.part, &text[t.from as usize..t.to as usize]), (Part::Version, "1.0"));
        assert_eq!(completion_target("build.gradle.kts", text, caret + 2), None, "the extension");

        let text = "implementation(\"org.jetb\")";
        let t = completion_target("app/build.gradle", text, 24).unwrap();
        assert_eq!((t.part, t.typed.as_str()), (Part::Group, "org.jetb"));
        assert_eq!(completion_target("build.gradle.kts", "println(\"hello\")", 12), None, "a plain word");
        assert_eq!(completion_target("Main.kt", text, 24), None);

        let text = "[libraries]\nx = { module = \"io.ktor:ktor-client-core\", version = \"2.\" }\n";
        let caret = text.find("2.\"").unwrap() as u32 + 2;
        let t = completion_target("gradle/libs.versions.toml", text, caret).unwrap();
        assert_eq!(
            (t.part, t.group.as_deref(), t.artifact.as_deref()),
            (Part::Version, Some("io.ktor"), Some("ktor-client-core"))
        );
    }

    #[test]
    fn versions_order_and_the_newest_stable_is_the_update() {
        assert_eq!(compare_versions("1.10.0", "1.9.2"), Ordering::Greater);
        assert_eq!(compare_versions("2.0.0-RC1", "2.0.0"), Ordering::Less);
        assert_eq!(compare_versions("1.0", "1.0.0"), Ordering::Equal);
        assert_eq!(compare_versions("1.8.0-M1", "1.7.3"), Ordering::Greater);
        assert!(is_prerelease("2.0.0-beta3") && is_prerelease("1.8.0-RC") && is_prerelease("6.0.0.M2"));
        assert!(!is_prerelease("2.0.13") && !is_prerelease("32.1.3-jre") && !is_prerelease("1.9.22"));
        let versions: Vec<String> = ["2.1.0-alpha1", "2.0.13", "2.0.9", "1.7.36"].map(String::from).to_vec();
        assert_eq!(update("1.7.36", &versions).map(|u| u.latest), Some("2.0.13".into()));
        assert_eq!(update("2.0.13", &versions).map(|u| u.latest), None);
        assert_eq!(update("2.1.0-alpha0", &versions).map(|u| u.latest), Some("2.1.0-alpha1".into()));
        let guava: Vec<String> = ["33.0.0-jre", "33.0.0-android", "32.1.3-jre"].map(String::from).to_vec();
        assert_eq!(update("32.1.3-jre", &guava).map(|u| u.latest.starts_with("33.0.0")), Some(true));
    }

    #[test]
    fn an_update_keeps_the_flavour_and_skips_date_stamped_versions() {
        let guava: Vec<String> = ["33.0.0-jre", "33.0.0-android", "32.1.3-jre"].map(String::from).to_vec();
        assert_eq!(update("32.1.3-android", &guava).map(|u| u.latest), Some("33.0.0-android".into()));
        let io: Vec<String> = ["20030203.000550", "2.16.1", "2.17.0"].map(String::from).to_vec();
        assert_eq!(update("2.16.1", &io).map(|u| u.latest), Some("2.17.0".into()));
        assert_eq!(update("20030203.000550", &io).map(|u| u.latest), None);
    }

    #[test]
    fn an_empty_catalog_key_does_not_hang() {
        let text = "[versions]\n\"\" = \"1\"\n";
        assert!(dependencies("libs.versions.toml", text).is_empty());
    }
}
