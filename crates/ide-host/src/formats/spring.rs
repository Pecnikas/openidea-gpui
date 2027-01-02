//! The keys of Spring Boot's `application.yml` and `application.properties`: from the metadata that Spring Boot ships in
//! its jars, and from that of the project itself. Only files that are here already are read: the local Maven repository
//! and Gradle's cache. Nothing is resolved, downloaded or run.

use super::schemas::Builtin;
use ide_core::settings::Settings;
use ide_formats::{Format, Item, ItemKind, Span};
use parking_lot::Mutex;
use regex_lite::Regex;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::hash::{Hash as _, Hasher as _};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::SystemTime;

const METADATA: &str = "META-INF/spring-configuration-metadata.json";
const GROUP: &str = "org.springframework.boot";
/// Build files are small; a bigger one is no build file.
const MAX_BUILD_FILE: u64 = 1 << 20;
/// The metadata of Spring Boot's largest module has about 1 MB.
const MAX_METADATA: u64 = 16 << 20;
/// Projects whose keys are kept: windows with several are few.
const KEPT: usize = 4;

/// Whether Spring Boot reads the file as its configuration: `application.yml`, `application-dev.properties`.
fn is_configuration(path: &Path) -> bool {
    let (Some(stem), Some(extension)) = (path.file_stem(), path.extension()) else { return false };
    let stem = stem.to_string_lossy();
    ["application", "bootstrap"]
        .iter()
        .any(|n| stem.strip_prefix(n).is_some_and(|r| r.is_empty() || r.starts_with('-')))
        && ["yml", "yaml", "properties"].iter().any(|e| extension == *e)
}

/// One key as the metadata describes it.
#[derive(Clone, Debug, Default, PartialEq)]
struct Key {
    /// `java.lang.Integer`.
    kind: String,
    description: Option<String>,
    default: Option<Value>,
    /// What to do instead, for a deprecated key.
    deprecated: Option<String>,
    values: Vec<Value>,
}

/// The keys of one project.
pub(super) struct Keys {
    version: String,
    keys: BTreeMap<String, Key>,
    schema: Arc<Value>,
    url: String,
}

/// What [`Keys`] were read from: the jars of a version do not change, the files of the project do.
type Stamp = (String, Vec<(PathBuf, Option<SystemTime>)>);

/// The keys for the configuration file `path`; `None` when it is none, or nothing is known of its Spring Boot.
pub(super) fn keys(root: &Path, path: &Path, settings: &Settings) -> Option<Arc<Keys>> {
    static CACHE: Mutex<Vec<(Stamp, Arc<Keys>)>> = Mutex::new(Vec::new());
    if !is_configuration(path) {
        return None;
    }
    let version = path.ancestors().skip(1).take_while(|dir| dir.starts_with(root)).find_map(version_of)?;
    let maven = ide_sdk::apply::maven_local_repository(root, settings)
        .or_else(|| Some(std::env::home_dir()?.join(".m2").join("repository")));
    let gradle = std::env::var_os("GRADLE_USER_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(std::env::home_dir()?.join(".gradle")))
        .map(|home| home.join("caches").join("modules-2").join("files-2.1"));
    let mut files = jars(maven.as_deref(), gradle.as_deref(), &version);
    if files.is_empty() {
        return None;
    }
    files.extend(own_metadata(root, path));
    let modified = |p: &PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let stamp: Stamp = (version.clone(), files.iter().map(|p| (p.clone(), modified(p))).collect());
    if let Some((_, known)) = CACHE.lock().iter().find(|(s, _)| *s == stamp) {
        return Some(known.clone());
    }
    let read: Vec<Value> = files.iter().filter_map(|p| metadata(p)).collect();
    let known = Arc::new(Keys::of(version, &read));
    let mut cache = CACHE.lock();
    cache.insert(0, (stamp, known.clone()));
    cache.truncate(KEPT);
    Some(known)
}

/// As [`keys`], for a file whose completion and hover no schema gives.
pub(super) fn of_properties(root: &Path, path: &Path, format: Format, settings: &Settings) -> Option<Arc<Keys>> {
    (format == Format::Properties).then(|| keys(root, path, settings)).flatten()
}

/// The version of Spring Boot that the build files of `dir` name.
fn version_of(dir: &Path) -> Option<String> {
    const FILES: [&str; 6] = [
        "pom.xml",
        "build.gradle.kts",
        "build.gradle",
        "settings.gradle.kts",
        "settings.gradle",
        "gradle/libs.versions.toml",
    ];
    FILES.iter().find_map(|name| {
        let path = dir.join(name);
        let small = std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() < MAX_BUILD_FILE);
        small.then(|| std::fs::read_to_string(&path).ok()).flatten().and_then(|text| version_in(&text))
    })
}

fn version_in(text: &str) -> Option<String> {
    static PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [
            // `<artifactId>spring-boot-starter-parent</artifactId><version>3.4.1</version>`
            r"<artifactId>spring-boot[\w-]*</artifactId>\s*<version>\s*(\d[\w.-]*)",
            r"<spring-?boot\.version>\s*(\d[\w.-]*)",
            // `id("org.springframework.boot") version "3.4.1"`
            r#"org\.springframework\.boot["'`]?\s*\)?\s*version\s*\(?\s*["'](\d[\w.-]*)"#,
            // `org.springframework.boot:spring-boot-gradle-plugin:3.4.1`
            r"org\.springframework\.boot:spring-boot[\w-]*:(\d[\w.-]*)",
            r#"(?i)\bspring_?boot_?version["']?\s*[=,]\s*["'](\d[\w.-]*)"#,
            // `spring-boot = "3.4.1"` of a version catalog, and a plugin there with its version
            r#"(?mi)^\s*spring-?_?boot\s*=\s*["'](\d[\w.-]*)"#,
            r#"(?m)org\.springframework\.boot["'][^\n]*version\s*=\s*["'](\d[\w.-]*)"#,
        ]
        .iter()
        .map(|p| Regex::new(p).expect("a valid pattern"))
        .collect()
    });
    PATTERNS.iter().find_map(|p| Some(p.captures(text)?[1].trim_end_matches(['.', '-']).to_owned()))
}

/// The jars of Spring Boot's modules in this version: `<group>/<module>/<version>/<module>-<version>.jar` in a Maven
/// repository, with a folder for the checksum between the last two in Gradle's cache.
fn jars(maven: Option<&Path>, gradle: Option<&Path>, version: &str) -> Vec<PathBuf> {
    let folders = |dir: &Path| -> Vec<PathBuf> {
        let mut all: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
        all.sort();
        all
    };
    let mut found = BTreeMap::new();
    for (repository, checksum) in
        [(maven.map(|m| m.join(GROUP.replace('.', "/"))), false), (gradle.map(|g| g.join(GROUP)), true)]
    {
        for module in repository.iter().flat_map(|r| folders(r)) {
            let Some(name) = module.file_name().map(|n| format!("{}-{version}.jar", n.to_string_lossy())) else {
                continue;
            };
            let release = module.join(version);
            let places = if checksum { folders(&release) } else { vec![release] };
            if let Some(jar) = places.into_iter().map(|p| p.join(&name)).find(|jar| jar.is_file()) {
                found.entry(name).or_insert(jar);
            }
        }
    }
    found.into_values().collect()
}

/// What the module of `path` says of its own keys: by hand, and from its `@ConfigurationProperties` after a build.
fn own_metadata(root: &Path, path: &Path) -> Vec<PathBuf> {
    const PLACES: [&str; 6] = [
        "src/main/resources/META-INF/additional-spring-configuration-metadata.json",
        "target/classes/META-INF/spring-configuration-metadata.json",
        "build/classes/java/main/META-INF/spring-configuration-metadata.json",
        "build/classes/kotlin/main/META-INF/spring-configuration-metadata.json",
        "build/tmp/kapt3/classes/main/META-INF/spring-configuration-metadata.json",
        "out/production/classes/META-INF/spring-configuration-metadata.json",
    ];
    let modules = path.ancestors().skip(1).take_while(|dir| dir.starts_with(root));
    modules.flat_map(|dir| PLACES.iter().map(move |p| dir.join(p))).filter(|p| p.is_file()).collect()
}

fn metadata(path: &Path) -> Option<Value> {
    let mut text = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    if path.extension().is_some_and(|e| e == "jar") {
        let mut jar = zip::ZipArchive::new(std::io::BufReader::new(file)).ok()?;
        jar.by_name(METADATA).ok()?.take(MAX_METADATA).read_to_end(&mut text).ok()?;
    } else {
        file.take(MAX_METADATA).read_to_end(&mut text).ok()?;
    }
    serde_json::from_slice(&text).ok()
}

impl Keys {
    fn of(version: String, read: &[Value]) -> Self {
        let mut keys: BTreeMap<String, Key> = BTreeMap::new();
        let list = |v: &Value, name: &str| v.get(name).and_then(Value::as_array).cloned().unwrap_or_default();
        let text = |v: &Value, name: &str| v.get(name).and_then(Value::as_str).map(str::to_owned);
        for property in read.iter().flat_map(|m| list(m, "properties")) {
            let Some(name) = text(&property, "name") else { continue };
            let deprecated = property.get("deprecation").map(|d| {
                let instead = text(d, "replacement").map(|r| format!("Use `{r}`."));
                let said: Vec<String> = [text(d, "reason"), instead].into_iter().flatten().collect();
                if said.is_empty() { "Deprecated.".to_owned() } else { said.join(" ") }
            });
            let key = keys.entry(name).or_default();
            // A file written by hand adds to what the compiler found.
            if let Some(kind) = text(&property, "type") {
                key.kind = kind;
            }
            key.description = text(&property, "description").or(key.description.take());
            key.default = property.get("defaultValue").filter(|d| !d.is_null()).cloned().or(key.default.take());
            key.deprecated = deprecated.or(key.deprecated.take());
        }
        for hint in read.iter().flat_map(|m| list(m, "hints")) {
            let Some(name) = text(&hint, "name") else { continue };
            let values: Vec<Value> = list(&hint, "values").iter().filter_map(|v| v.get("value").cloned()).collect();
            if values.is_empty() {
                continue;
            }
            let of_map =
                [".keys", ".values"].iter().any(|end| name.strip_suffix(end).is_some_and(|m| keys.contains_key(m)));
            if of_map || keys.contains_key(&name) {
                keys.entry(name).or_default().values = values;
            }
        }
        let schema = Arc::new(schema(&version, &keys));
        // The keys of the project change, and a schema is kept by its address.
        let mut print = std::hash::DefaultHasher::new();
        schema.to_string().hash(&mut print);
        let url = format!("openidea://schemas/spring-boot-{version}-{:016x}", print.finish());
        Self { version, keys, schema, url }
    }

    pub(super) fn builtin(&self) -> Builtin {
        let files = ["application", "bootstrap"].iter().flat_map(|n| ["yml", "yaml"].map(|e| format!("{n}*.{e}")));
        Builtin { url: self.url.clone(), files: files.collect(), inline: Some(self.schema.clone()) }
    }

    /// The key and its values in a `.properties` file.
    pub(super) fn complete(&self, text: &str, offset: usize) -> Vec<Item> {
        let Some(line) = Line::at(text, offset) else { return Vec::new() };
        if let Some(key) = line.value_of {
            let Some(known) = self.keys.get(key) else { return Vec::new() };
            let flags = if known.kind == BOOLEAN { vec![json!(true), json!(false)] } else { Vec::new() };
            let all = known.default.iter().cloned().chain(known.values.iter().cloned()).chain(flags);
            let mut out: Vec<Item> = Vec::new();
            for value in all.filter(|v| !v.is_array() && !v.is_object()) {
                let label = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
                if out.iter().all(|item| item.label != label) {
                    out.push(Item {
                        kind: ItemKind::Value,
                        detail: (known.default.as_ref() == Some(&value)).then(|| "default".to_owned()),
                        documentation: None,
                        insert: ide_formats::escape(&label),
                        replace: line.span.clone(),
                        deprecated: false,
                        required: false,
                        label,
                    });
                }
            }
            return out;
        }
        let of_map = |name: &str| {
            [".keys", ".values"].iter().any(|end| name.strip_suffix(end).is_some_and(|map| self.keys.contains_key(map)))
        };
        let assigned = text[line.span.end..].trim_start_matches([' ', '\t']).starts_with(['=', ':']);
        let item = |(name, key): (&String, &Key)| Item {
            label: name.clone(),
            kind: ItemKind::Property,
            detail: Some(short(&key.kind)).filter(|k| !k.is_empty()),
            documentation: about(key),
            insert: format!("{name}{}", if assigned { "" } else { "=" }),
            replace: line.span.clone(),
            deprecated: key.deprecated.is_some(),
            required: false,
        };
        let mut items: Vec<Item> = self.keys.iter().filter(|(name, _)| !of_map(name)).map(item).collect();
        items.sort_by_key(|item| item.deprecated);
        items
    }

    pub(super) fn hover(&self, text: &str, offset: usize) -> Option<(Span, String)> {
        let line = Line::at(text, offset).filter(|line| line.value_of.is_none())?;
        let key = self.keys.get(&text[line.span.clone()])?;
        let mut facts = vec![format!("`{}`", short(&key.kind))];
        facts.extend(key.default.as_ref().map(|d| format!("Default: `{d}`")));
        let parts = [about(key), Some(facts.join("  \n")), Some(format!("Spring Boot {}", self.version))];
        Some((line.span, parts.into_iter().flatten().collect::<Vec<_>>().join("\n\n")))
    }
}

/// Where the caret is in a line of a `.properties` file.
struct Line<'t> {
    /// The word to replace: the key, or the value.
    span: Span,
    /// The key whose value it is.
    value_of: Option<&'t str>,
}

impl<'t> Line<'t> {
    fn at(text: &'t str, offset: usize) -> Option<Self> {
        let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
        let end = text[offset..].find(['\n', '\r']).map_or(text.len(), |i| offset + i);
        let line = &text[start..end];
        let from = start + (line.len() - line.trim_start().len());
        if line.trim_start().starts_with(['#', '!']) || offset < from {
            return None;
        }
        let key_end = text[from..end].find(['=', ':', ' ', '\t']).map_or(end, |i| from + i);
        if offset <= key_end {
            return Some(Self { span: from..key_end, value_of: None });
        }
        let rest = &text[key_end..end];
        let value = key_end + (rest.len() - rest.trim_start_matches([' ', '\t', '=', ':']).len());
        (offset >= value).then(|| Self { span: value..end, value_of: Some(&text[from..key_end]) })
    }
}

const BOOLEAN: &str = "java.lang.Boolean";

/// `java.util.Map<java.lang.String,java.lang.Integer>` → `Map<String,Integer>`.
fn short(kind: &str) -> String {
    static PACKAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:\w+\.)+(\w)").expect("a valid pattern"));
    PACKAGE.replace_all(kind, "$1").replace('$', ".")
}

fn about(key: &Key) -> Option<String> {
    let deprecated =
        key.deprecated.as_ref().map(|d| format!("**Deprecated.** {}", d.trim_start_matches("Deprecated.")));
    let parts: Vec<String> = [key.description.clone(), deprecated].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join("\n\n").trim_end().to_owned())
}

/// The keys as a JSON Schema for the YAML file. Every object stays open: other libraries add keys of their own, and
/// Spring accepts a name in several spellings. Placeholders (`${PORT:8080}`) fit everywhere.
fn schema(version: &str, keys: &BTreeMap<String, Key>) -> Value {
    fn place<'s>(root: &'s mut Map<String, Value>, name: &str) -> &'s mut Map<String, Value> {
        name.split('.').fold(root, |node, step| {
            let properties = node.entry("properties").or_insert_with(|| json!({}));
            let child = properties.as_object_mut().expect("made here").entry(step).or_insert_with(|| json!({}));
            child.as_object_mut().expect("made here")
        })
    }
    let mut root = Map::new();
    let suffixed =
        |name: &str, end: &str| name.strip_suffix(end).filter(|map| keys.contains_key(*map)).map(str::to_owned);
    for (name, key) in keys {
        if suffixed(name, ".keys").is_some() || suffixed(name, ".values").is_some() {
            continue;
        }
        let node = place(&mut root, name);
        if let Some(text) = about(key) {
            node.insert("markdownDescription".into(), text.into());
        }
        if let Some(default) = &key.default {
            node.insert("default".into(), default.clone());
        }
        if key.deprecated.is_some() {
            node.insert("deprecated".into(), true.into());
        }
        if !key.values.is_empty() {
            node.insert("examples".into(), key.values.clone().into());
        }
        let parent =
            keys.range(format!("{name}.")..).next().is_some_and(|(next, _)| next.starts_with(&format!("{name}.")));
        let pattern = match key.kind.as_str() {
            _ if parent => None,
            BOOLEAN => Some(("boolean", r"\$\{|^([Tt]rue|TRUE|[Ff]alse|FALSE|on|off|yes|no)$")),
            "java.lang.Integer" | "java.lang.Long" | "java.lang.Short" => Some(("integer", r"\$\{|^[-+]?\d+$")),
            "java.lang.Double" | "java.lang.Float" => Some(("number", r"\$\{|^[-+]?[\d.]+$")),
            _ => None,
        };
        if let Some((kind, pattern)) = pattern {
            node.insert("anyOf".into(), json!([{ "type": kind }, { "type": "string", "pattern": pattern }]));
        }
        let values = keys.get(&format!("{name}.values")).map(|k| json!({ "examples": k.values }));
        if let Some(named) = keys.get(&format!("{name}.keys")) {
            for entry in named.values.iter().filter_map(Value::as_str) {
                let own = node.entry("properties").or_insert_with(|| json!({}));
                let own = own.as_object_mut().expect("made here");
                own.insert(entry.to_owned(), values.clone().unwrap_or_else(|| json!({})));
            }
        }
        if let Some(values) = values {
            node.insert("additionalProperties".into(), values);
        }
    }
    root.insert("title".into(), format!("Spring Boot {version}").into());
    root.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> Keys {
        let compiled = json!({
            "properties": [
                {"name": "server.port", "type": "java.lang.Integer", "description": "Server HTTP port.", "defaultValue": 8080},
                {"name": "server.ssl.enabled", "type": "java.lang.Boolean", "defaultValue": true},
                {"name": "logging.level", "type": "java.util.Map<java.lang.String,java.lang.String>"},
                {"name": "logging.file", "type": "java.lang.String", "deprecation": {"replacement": "logging.file.name"}},
                {"name": "logging.file.name", "type": "java.lang.String"},
                {"name": "app.mode", "type": "com.example.App$Mode"}
            ],
            "hints": [
                {"name": "logging.level.keys", "values": [{"value": "root"}]},
                {"name": "logging.level.values", "values": [{"value": "debug"}, {"value": "info"}]}
            ]
        });
        let by_hand = json!({
            "properties": [{"name": "app.mode", "description": "How it runs."}],
            "hints": [{"name": "app.mode", "values": [{"value": "fast"}, {"value": "safe"}]}]
        });
        Keys::of("3.4.1".into(), &[compiled, by_hand])
    }

    fn complete(marked: &str) -> Vec<(String, String)> {
        let at = marked.find('|').unwrap();
        let text = marked.replace('|', "");
        keys().complete(&text, at).into_iter().map(|i| (i.label, text[i.replace].to_owned())).collect()
    }

    #[test]
    fn the_version_is_read_from_the_build_files() {
        for (text, version) in [
            (
                "<parent>\n<groupId>org.springframework.boot</groupId>\n<artifactId>spring-boot-starter-parent</artifactId>\n  <version>3.4.1</version>",
                "3.4.1",
            ),
            ("<properties><spring-boot.version>2.7.18</spring-boot.version>", "2.7.18"),
            ("plugins { id(\"org.springframework.boot\") version \"4.0.1\" }", "4.0.1"),
            ("id 'org.springframework.boot' version '3.3.0-SNAPSHOT'", "3.3.0-SNAPSHOT"),
            ("classpath(\"org.springframework.boot:spring-boot-gradle-plugin:3.1.2\")", "3.1.2"),
            ("ext { springBootVersion = '2.6.3' }", "2.6.3"),
            ("[versions]\nspring-boot = \"3.5.0\"\n", "3.5.0"),
            ("[plugins]\nboot = { id = \"org.springframework.boot\", version = \"3.5.1\" }", "3.5.1"),
        ] {
            assert_eq!(version_in(text).as_deref(), Some(version), "{text}");
        }
        for text in
            ["implementation(libs.spring.boot)", "<artifactId>spring-boot-starter-web</artifactId>\n</dependency>", ""]
        {
            assert_eq!(version_in(text), None, "{text}");
        }
    }

    #[test]
    fn the_files_spring_boot_reads() {
        for name in ["application.yml", "application-dev.yaml", "bootstrap.properties", "application.properties"] {
            assert!(is_configuration(Path::new(name)), "{name}");
        }
        for name in ["applications.yml", "application.json", "messages.properties", "application"] {
            assert!(!is_configuration(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn keys_become_a_schema_that_takes_placeholders_and_other_keys() {
        let keys = keys();
        let of = |pointer: &str| keys.schema.pointer(pointer).cloned();
        assert_eq!(of("/properties/server/properties/port/default"), Some(json!(8080)));
        assert_eq!(of("/properties/server/properties/port/anyOf/0/type"), Some(json!("integer")));
        let level = "/properties/logging/properties/level";
        assert_eq!(of(&format!("{level}/properties/root/examples")), Some(json!(["debug", "info"])));
        assert_eq!(of(&format!("{level}/additionalProperties/examples")), Some(json!(["debug", "info"])));
        let file = "/properties/logging/properties/file";
        assert_eq!(of(&format!("{file}/deprecated")), Some(json!(true)));
        assert!(of(&format!("{file}/properties/name")).is_some());
        assert_eq!(of("/properties/app/properties/mode/markdownDescription"), Some(json!("How it runs.")));
        assert_eq!(of("/properties/app/properties/mode/examples"), Some(json!(["fast", "safe"])));
    }

    #[test]
    fn a_properties_file_completes_keys_and_values() {
        let names: Vec<String> = complete("ser|\n").into_iter().map(|(label, _)| label).collect();
        assert_eq!(
            names,
            ["app.mode", "logging.file.name", "logging.level", "server.port", "server.ssl.enabled", "logging.file"]
        );
        assert!(complete("a=b\n  server.po|rt = 1\n").iter().all(|(_, replaced)| replaced == "server.port"));
        assert_eq!(complete("server.port=80|\n"), [("8080".to_owned(), "80".to_owned())]);
        let flags: Vec<String> = complete("server.ssl.enabled = |").into_iter().map(|(label, _)| label).collect();
        assert_eq!(flags, ["true", "false"]);
        assert!(complete("# server.|").is_empty() && complete("unknown=|").is_empty());
    }

    #[test]
    fn hovering_a_key_says_what_it_is_for() {
        let (span, about) = keys().hover("server.port=1", 3).unwrap();
        assert_eq!(span, 0..11);
        assert!(
            about.contains("Server HTTP port.") && about.contains("`Integer`") && about.contains("8080"),
            "{about}"
        );
        let (_, old) = keys().hover("logging.file=a", 1).unwrap();
        assert!(old.contains("Use `logging.file.name`."), "{old}");
        assert!(keys().hover("server.port=1", 13).is_none());
        assert_eq!(short("java.util.Map<java.lang.String,java.lang.Integer>"), "Map<String,Integer>");
    }

    #[test]
    fn the_jars_come_from_the_local_repositories() {
        let tmp = tempfile::tempdir().unwrap();
        let (maven, gradle) = (tmp.path().join("m2"), tmp.path().join("files-2.1"));
        let put = |path: PathBuf| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
            path
        };
        let boot = maven.join("org/springframework/boot");
        let a = put(boot.join("spring-boot/3.4.1/spring-boot-3.4.1.jar"));
        put(boot.join("spring-boot/3.3.0/spring-boot-3.3.0.jar"));
        let b = put(gradle.join(GROUP).join("spring-boot-web/3.4.1/0a1b/spring-boot-web-3.4.1.jar"));
        put(gradle.join(GROUP).join("spring-boot-web/3.4.1/2c3d/spring-boot-web-3.4.1.pom"));
        assert_eq!(jars(Some(&maven), Some(&gradle), "3.4.1"), [a, b]);
        assert!(jars(Some(&maven), None, "1.0").is_empty());
    }
}
