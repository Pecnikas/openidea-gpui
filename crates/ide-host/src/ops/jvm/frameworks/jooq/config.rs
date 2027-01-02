//! What build files and application configuration say about Flyway's locations and the tables jOOQ generates. Read as
//! text: only what is written out as a literal is known.

use regex_lite::{Regex, RegexBuilder};
use std::sync::LazyLock;

/// A folder of migrations, by its parts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Location {
    /// Below a resource folder.
    Classpath(Vec<String>),
    /// Below the module or the project.
    Folder(Vec<String>),
}

/// The locations a file configures.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Locations {
    pub(super) known: Vec<Location>,
    /// Some are computed, or not in the project.
    pub(super) partial: bool,
}

/// Whether a file of this name can configure Flyway; build files can too.
pub(super) fn is_config(name: &str) -> bool {
    let Some((stem, extension)) = name.rsplit_once('.') else { return false };
    let of = |prefix: &str| stem == prefix || stem.strip_prefix(prefix).is_some_and(|rest| rest.starts_with('-'));
    matches!(extension, "properties" | "yml" | "yaml" | "conf" | "toml")
        && ["application", "flyway"].iter().any(|p| of(p))
}

/// The Flyway locations configured in the file `name`; `None` when it says nothing about them.
pub(super) fn locations(name: &str, text: &str) -> Option<Locations> {
    if !text.contains("flyway") || !text.contains("locations") {
        return None;
    }
    let written = match name.rsplit_once('.')?.1 {
        "properties" => in_properties(text),
        "yml" | "yaml" => in_yaml(text),
        "conf" => in_properties(text).or_else(|| assigned(&without_comments(text, "#"))),
        "toml" => assigned(&without_comments(text, "#")),
        "gradle" | "kts" => assigned(&without_comments(text, "//")),
        _ => None,
    }?;
    let mut found = Locations::default();
    for one in written {
        match one.and_then(|text| location(&text)) {
            Some(location) => found.known.push(location),
            None => found.partial = true,
        }
    }
    Some(found)
}

fn location(text: &str) -> Option<Location> {
    let text = text.trim();
    let (folder, path) = match text.split_once(':') {
        Some(("classpath", path)) => (false, path),
        Some(("filesystem", path)) => (true, path),
        Some(_) => return None,
        None => (false, text),
    };
    let own = ["$projectDir/", "${projectDir}/", "./"].iter().find_map(|p| path.strip_prefix(p).filter(|_| folder));
    let path = own.unwrap_or(path);
    if path.contains(['$', '\\']) || path.split('/').any(|p| p == "..") || folder && path.starts_with('/') {
        return None;
    }
    // Up to a wildcard or Spring's `{vendor}`.
    let parts = path.split('/').filter(|p| !p.is_empty() && *p != ".");
    let parts: Vec<String> = parts.take_while(|p| !p.contains(['*', '?', '{'])).map(str::to_owned).collect();
    (!parts.is_empty()).then_some(if folder { Location::Folder(parts) } else { Location::Classpath(parts) })
}

fn without_comments(text: &str, line: &str) -> String {
    // `://` of an address is no comment.
    let cut = |l: &str| {
        let at = l.match_indices(line).map(|(at, _)| at).find(|at| !l[..*at].ends_with(':'));
        l[..at.unwrap_or(l.len())].to_owned()
    };
    text.lines().map(cut).collect::<Vec<_>>().join("\n")
}

fn separated(value: &str) -> Vec<Option<String>> {
    value.split(',').map(|v| v.trim().trim_matches(['"', '\''])).filter(|v| !v.is_empty()).map(own).collect()
}

fn own(text: &str) -> Option<String> {
    Some(text.to_owned())
}

/// `spring.flyway.locations=a,b`.
fn in_properties(text: &str) -> Option<Vec<Option<String>>> {
    let values = text.lines().filter_map(|line| {
        let (key, value) = line.trim().split_once('=')?;
        let key = key.trim();
        let value = value.trim();
        // A list is HOCON's.
        (!key.starts_with(['#', '!'])
            && (key == "flyway.locations" || key.ends_with(".flyway.locations"))
            && !value.starts_with('['))
        .then(|| separated(value))
    });
    let values: Vec<_> = values.flatten().collect();
    (!values.is_empty()).then_some(values)
}

/// `spring: flyway: locations:` with a text, a list in brackets or one item per line.
fn in_yaml(text: &str) -> Option<Vec<Option<String>>> {
    let mut above: Vec<(usize, String)> = Vec::new();
    let mut listed: Option<usize> = None;
    let mut found = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        let trimmed = trimmed.split(" #").next().unwrap_or_default().trim_end();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(item) = trimmed.strip_prefix('-').filter(|_| listed.is_some_and(|at| indent >= at)) {
            found.extend(separated(item));
            continue;
        }
        listed = None;
        let Some((key, value)) = trimmed.split_once(':').filter(|(_, v)| v.is_empty() || v.starts_with(' ')) else {
            continue;
        };
        above.retain(|a| a.0 < indent);
        let key = key.trim_matches(['"', '\'']);
        let full = above.last().map_or_else(|| key.to_owned(), |a| format!("{}.{key}", a.1));
        let is_ours = full == "flyway.locations" || full.ends_with(".flyway.locations");
        let value = value.trim();
        if value.is_empty() {
            listed = is_ours.then_some(indent);
            above.push((indent, full));
        } else if is_ours {
            found.extend(separated(value.trim_matches(['[', ']'])));
        }
    }
    (!found.is_empty()).then_some(found)
}

/// `locations = arrayOf("a", "b")`, `locations = ['a']`, `locations.set(listOf("a"))`; `None` in place of what is no
/// literal.
fn assigned(text: &str) -> Option<Vec<Option<String>>> {
    static LOCATIONS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\blocations\s*(?:\+?=|\.set\s*\(|\.addAll\s*\()\s*(?:(?:arrayOf|listOf|mutableListOf|setOf)\s*\(|\[)?",
        )
        .expect("the pattern is a constant")
    });
    let mut found = Vec::new();
    for head in LOCATIONS.find_iter(text) {
        let mut rest = &text[head.end()..];
        let mut any = false;
        loop {
            rest = rest.trim_start_matches([' ', '\t', '\r', '\n', ',']);
            match literal(rest) {
                Some((value, after)) => {
                    found.push(Some(value));
                    any = true;
                    rest = after;
                }
                None => break,
            }
        }
        let in_list = head.as_str().ends_with(['(', '[']);
        if !any || rest.starts_with(['+', '.']) || in_list && !rest.starts_with([')', ']']) {
            found.push(None);
        }
    }
    (!found.is_empty()).then_some(found)
}

/// The text in quotes at the start of `text`, and what follows it.
fn literal(text: &str) -> Option<(String, &str)> {
    if let Some(rest) = text.strip_prefix("\"\"\"") {
        let end = rest.find("\"\"\"")?;
        return Some((rest[..end].to_owned(), &rest[end + 3..]));
    }
    let quote = text.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let mut value = String::new();
    let mut chars = text[1..].char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' => value.push(chars.next()?.1),
            '\n' => return None,
            c if c == quote => return Some((value, &text[at + 2..])),
            c => value.push(c),
        }
    }
    None
}

/// The tables the generator is told to leave out or to take.
#[derive(Clone, Debug, Default)]
pub(super) struct Filter {
    includes: Vec<Regex>,
    excludes: Vec<Regex>,
    /// Something decides about tables that can't be told here.
    pub(super) unknown: bool,
}

impl Filter {
    /// Reads what the build file `name` configures; other plugins have `includes` too, which only leaves more out.
    pub(super) fn read(&mut self, name: &str, text: &str) {
        static ASSIGNED: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\b(?:with)?([iI]ncludes|[eE]xcludes)\s*(?:=|\.set\s*\(|\()?\s*")
                .expect("the pattern is a constant")
        });
        static TAG: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"<(includes|excludes)>([^<]*)</(?:includes|excludes)>").expect("the pattern is a constant")
        });
        static OTHER: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\b(?:with|is)?(?:[iI]ncludeExcludeColumns|[iI]ncludeTables|(?:in|ex)cludeSql|(?:In|Ex)cludeSql|[rR]egexFlags|[cC]onfigurationFiles?|[cC]onfigFile)\b")
                .expect("the pattern is a constant")
        });
        if !text.to_lowercase().contains("jooq") {
            return;
        }
        let xml = name.ends_with(".xml");
        let text = if xml { text.to_owned() } else { without_comments(text, "//") };
        self.unknown |= OTHER.is_match(&text);
        if xml {
            for tag in TAG.captures_iter(&text) {
                let pattern = tag[2].trim();
                if !pattern.is_empty() {
                    self.add(&tag[1], (!pattern.contains(['$', '&'])).then_some(pattern));
                }
            }
            return;
        }
        for head in ASSIGNED.captures_iter(&text) {
            let Some(whole) = head.get(0) else { continue };
            let read = literal(&text[whole.end()..]);
            // What is joined to it is not told here.
            let alone = |rest: &str| {
                let rest = rest.trim_start_matches([' ', '\t', '\r']);
                rest.is_empty() || rest.starts_with(['\n', ')', ';', '}']) && !rest.trim_start().starts_with(['+', '.'])
            };
            let known = read.as_ref().filter(|(value, rest)| alone(rest) && !interpolated(value));
            self.add(&head[1].to_lowercase(), known.map(|(value, _)| value.as_str()));
        }
    }

    fn add(&mut self, kind: &str, pattern: Option<&str>) {
        // jOOQ ignores the case, white space and comments in patterns, and matches the whole name.
        let read = pattern
            .map(|p| RegexBuilder::new(&format!("^(?:{p}\n)$")).case_insensitive(true).ignore_whitespace(true).build());
        match read {
            Some(Ok(regex)) if kind == "includes" => self.includes.push(regex),
            Some(Ok(regex)) => self.excludes.push(regex),
            _ => self.unknown = true,
        }
    }

    /// Whether the table is generated, by its name alone or with its schema.
    pub(super) fn takes(&self, schema: Option<&str>, table: &str) -> bool {
        let names = [table.to_owned(), format!("{}.{table}", schema.unwrap_or("public"))];
        let has = |all: &[Regex]| all.iter().any(|r| names.iter().any(|n| r.is_match(n)));
        (self.includes.is_empty() || has(&self.includes)) && !has(&self.excludes)
    }
}

/// `$name` or `${…}`; a `$` at the end is the pattern's.
fn interpolated(text: &str) -> bool {
    text.match_indices('$')
        .any(|(at, _)| text[at + 1..].starts_with(|c: char| c == '{' || c == '_' || c.is_alphabetic()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(name: &str, text: &str) -> Option<String> {
        let found = locations(name, text)?;
        let shown = found.known.iter().map(|l| match l {
            Location::Classpath(parts) => parts.join("/"),
            Location::Folder(parts) => format!("./{}", parts.join("/")),
        });
        Some(shown.chain(found.partial.then(|| "?".to_owned())).collect::<Vec<_>>().join(" "))
    }

    #[test]
    fn locations_are_read_where_they_are_written_out() {
        for (name, text, expected) in [
            ("build.gradle.kts", "flyway {\n    locations = arrayOf(\"classpath:db/x\", \"db/y\")\n}", "db/x db/y"),
            (
                "build.gradle",
                "flyway { locations = ['filesystem:src/main/resources/db/x'] }",
                "./src/main/resources/db/x",
            ),
            ("build.gradle.kts", "flyway { locations.set(listOf(\"filesystem:$projectDir/sql\")) }", "./sql"),
            ("build.gradle.kts", "flyway { locations = arrayOf(folder) }", "?"),
            ("build.gradle.kts", "flyway { locations = arrayOf(\"classpath:db/x\", folder) }", "db/x ?"),
            ("build.gradle.kts", "flyway { locations = arrayOf(\"filesystem:$folder/x\", \"s3:x\") }", "?"),
            ("application.properties", "spring.flyway.locations=classpath:db/x, classpath:/db/y/{vendor}", "db/x db/y"),
            ("application.properties", "spring.flyway.locations=${PLACES}", "?"),
            ("application.yml", "spring:\n  flyway:\n    enabled: true\n    locations: classpath:db/x # here", "db/x"),
            (
                "application.yaml",
                "spring:\n  flyway:\n    locations:\n      - classpath:db/x\n      - \"classpath:db/y\"\n    enabled: true",
                "db/x db/y",
            ),
            ("application.yml", "spring.flyway:\n  locations:\n  - classpath:db/x\n", "db/x"),
            ("application.yml", "spring:\n  flyway:\n    locations: [classpath:db/x, db/y]", "db/x db/y"),
            ("application.conf", "flyway {\n  locations = [\"classpath:db/x\"]\n}", "db/x"),
            ("flyway.conf", "flyway.locations=filesystem:sql", "./sql"),
            ("flyway.toml", "[flyway]\nlocations = [\"filesystem:sql\"]", "./sql"),
        ] {
            assert_eq!(read(name, text).as_deref(), Some(expected), "{text}");
        }
        for (name, text) in [
            ("build.gradle.kts", "flyway {\n    // locations = arrayOf(\"classpath:db/x\")\n}"),
            ("build.gradle.kts", "images { locations = listOf(\"a\") }"),
            ("application.yml", "flyway:\n  enabled: true\nshop:\n  locations: north"),
            ("application.properties", "# spring.flyway.locations=classpath:db/x\n#spring.flyway.locations=db/y"),
        ] {
            assert_eq!(read(name, text), None, "{text}");
        }
        for name in ["application.yml", "application-dev.properties", "flyway.toml", "application.conf"] {
            assert!(is_config(name), "{name}");
        }
        for name in ["applications.yml", "application.kt", "Cargo.toml", "application"] {
            assert!(!is_config(name), "{name}");
        }
    }

    fn filter(name: &str, text: &str) -> Filter {
        let mut filter = Filter::default();
        filter.read(name, &format!("// jOOQ\n<!-- jooq -->\n{text}"));
        filter
    }

    #[test]
    fn the_generator_takes_the_tables_it_is_told_to() {
        let kotlin =
            filter("build.gradle.kts", "includes = \".*\"\nexcludes = \"flyway_.* | audit\\\\..* # history\"\n");
        assert!(!kotlin.unknown);
        assert!(kotlin.takes(None, "orders"));
        assert!(!kotlin.takes(None, "FLYWAY_SCHEMA_HISTORY"));
        assert!(!kotlin.takes(Some("audit"), "log"));
        let groovy = filter("build.gradle", "database { includes = 'orders|public.lines' }");
        assert!(groovy.takes(None, "orders") && groovy.takes(None, "lines") && !groovy.takes(None, "invoices"));
        let raw = filter("build.gradle.kts", "withExcludes(\"\"\"tmp_.*\"\"\")");
        assert!(raw.takes(None, "orders") && !raw.takes(None, "tmp_orders"));
        let xml =
            filter("pom.xml", "<excludes>tmp_.*</excludes><includes>\n<include>**/*Test.java</include></includes>");
        assert!(!xml.unknown && !xml.takes(None, "tmp_orders") && xml.takes(None, "orders"));
        assert!(!filter("build.gradle.kts", "// excludes = computed\n").unknown);
    }

    #[test]
    fn what_the_build_computes_is_unknown() {
        for text in [
            "excludes = excluded.joinToString(\"|\")",
            "excludes = \"a|\" + others",
            "excludes = \"a|\"\n    + others",
            "excludes = \"$prefix.*\"",
            "excludes = \"(\"",
            "isIncludeExcludeColumns = true\nincludeExcludeColumns = true",
            "isIncludeTables = false",
            "excludeSql = \"select 1\"",
            "configurationFile = file(\"jooq.xml\")",
        ] {
            assert!(filter("build.gradle.kts", text).unknown, "{text}");
        }
        let mut other = Filter::default();
        other.read("build.gradle.kts", "coverage { excludes = generated }");
        assert!(!other.unknown);
    }
}
