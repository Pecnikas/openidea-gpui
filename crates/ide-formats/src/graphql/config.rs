//! `.graphqlrc`, `graphql.config.*` and the `graphql` key of `package.json`: which files make up a schema and which
//! hold the operations it answers.

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde_json::Value;
use std::path::{Component, Path, PathBuf};

/// The names a configuration can have, in the order graphql-config looks for them.
pub const NAMES: &[&str] = &[
    "graphql.config.ts",
    "graphql.config.cts",
    "graphql.config.mts",
    "graphql.config.js",
    "graphql.config.cjs",
    "graphql.config.mjs",
    "graphql.config.json",
    "graphql.config.yaml",
    "graphql.config.yml",
    "graphql.config.toml",
    ".graphqlrc",
    ".graphqlrc.ts",
    ".graphqlrc.cts",
    ".graphqlrc.mts",
    ".graphqlrc.js",
    ".graphqlrc.cjs",
    ".graphqlrc.mjs",
    ".graphqlrc.json",
    ".graphqlrc.yml",
    ".graphqlrc.yaml",
    ".graphqlrc.toml",
    "package.json",
];

#[derive(Debug, Default)]
pub struct Config {
    pub path: PathBuf,
    pub projects: Vec<Project>,
}

/// One schema and its documents.
#[derive(Debug, Default)]
pub struct Project {
    pub schema: Files,
    pub documents: Files,
    pub include: Files,
    pub exclude: Files,
    /// Where the copies of the schemas behind an address are. There is no file before the user has one loaded.
    pub copies: Vec<PathBuf>,
    /// A part of the schema can't be read here: it comes from a script or a repository.
    pub incomplete: bool,
}

/// Files by path and by pattern.
#[derive(Debug, Default)]
pub struct Files {
    pub paths: Vec<PathBuf>,
    globs: GlobSet,
    not: GlobSet,
    given: bool,
}

impl Files {
    fn new(folder: &Path, patterns: &[String]) -> Self {
        let (mut paths, mut globs, mut not) = (Vec::new(), GlobSetBuilder::new(), GlobSetBuilder::new());
        for pattern in patterns {
            let (set, pattern) = match pattern.strip_prefix('!') {
                Some(rest) => (&mut not, rest),
                None => (&mut globs, pattern.as_str()),
            };
            // `../shared/*.graphql` starts in a folder above. What the folder is called is no pattern.
            let (mut base, mut rest) = (folder, pattern.trim_start_matches("./"));
            while let Some(above) = rest.strip_prefix("../") {
                (base, rest) = (base.parent().unwrap_or(base), above);
            }
            if !rest.contains(['*', '?', '[', '{']) {
                paths.push(clean(&folder.join(pattern)));
            }
            let text = globset::escape(&base.to_string_lossy().replace('\\', "/")) + "/" + rest;
            if let Ok(glob) = GlobBuilder::new(&text).literal_separator(true).build() {
                set.add(glob);
            }
        }
        let build = |set: GlobSetBuilder| set.build().unwrap_or_default();
        Self { paths, globs: build(globs), not: build(not), given: !patterns.is_empty() }
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.globs.is_match(path) && !self.not.is_match(path)
    }
}

/// `path` without `.` and `..`.
pub fn clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// The strings of a string, a list, or a map whose keys are the pointers (`{ 'https://…': { headers } }`).
fn pointers(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(items)) => items.iter().flat_map(|i| pointers(Some(i))).collect(),
        Some(Value::Object(map)) => map.keys().cloned().collect(),
        _ => Vec::new(),
    }
}

/// Whether a schema pointer is, or can become, an address to load a schema from.
pub(super) fn is_address(pointer: &str) -> bool {
    ["http://", "https://", "${"].iter().any(|start| pointer.starts_with(start))
}

/// Whether a schema pointer names files with a schema language document or an introspection result.
fn local(pointer: &str) -> bool {
    let pointer = pointer.trim_start_matches('!');
    let remote = pointer.contains("://")
        || pointer.contains("${")
        || pointer.starts_with("github:")
        || pointer.starts_with("git:");
    // `{graphql,gql}` ends in a brace.
    let code = [".ts", ".js", ".tsx", ".jsx", ".mjs", ".cjs", ".mts", ".cts"].iter().any(|e| pointer.ends_with(e));
    !remote && !code
}

/// Where the copy of the schema behind an address of a configuration is kept; whether there is one doesn't matter.
pub type CopyOf<'a> = dyn Fn(&Path, &str) -> PathBuf + 'a;

impl Project {
    fn new(config: &Path, folder: &Path, value: &Value, copy: &CopyOf<'_>) -> Self {
        let schema = pointers(value.get("schema"));
        let (here, elsewhere): (Vec<String>, Vec<String>) = schema.into_iter().partition(|p| local(p));
        let (remote, unknown): (Vec<String>, Vec<String>) = elsewhere.into_iter().partition(|p| is_address(p));
        let files = |key: &str| Files::new(folder, &pointers(value.get(key)));
        Self {
            incomplete: !unknown.is_empty() || here.is_empty() && remote.is_empty(),
            copies: remote.iter().map(|address| copy(config, address)).collect(),
            schema: Files::new(folder, &here),
            documents: files("documents"),
            include: files("include"),
            exclude: files("exclude"),
        }
    }

    fn holds(&self, path: &Path) -> bool {
        self.schema.contains(path) || self.documents.contains(path)
    }
}

impl Config {
    /// The configuration in `text`; `None` when the file has none, or is a script this can't follow.
    pub fn parse(path: &Path, text: &str, copy: &CopyOf<'_>) -> Option<Self> {
        let name = path.file_name()?.to_str()?;
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
        let value = match extension {
            _ if is_script(path) => script(text)?,
            "json" if name == "package.json" => serde_json::from_str::<Value>(text).ok()?.get("graphql")?.clone(),
            "toml" => serde_json::to_value(toml::from_str::<toml::Value>(text).ok()?).ok()?,
            // JSON is YAML too.
            _ => crate::yaml::parse(text).0.first()?.to_json(),
        };
        let folder = path.parent()?;
        let projects = match value.get("projects").and_then(Value::as_object) {
            Some(projects) => projects
                .values()
                .map(|value| {
                    // A project can be written as its schema alone.
                    let whole = value.get("schema").is_some();
                    let value = if whole { value.clone() } else { serde_json::json!({ "schema": value }) };
                    Project::new(path, folder, &value, copy)
                })
                .collect(),
            None => vec![Project::new(path, folder, &value, copy)],
        };
        Some(Self { path: path.to_owned(), projects })
    }

    /// The project `path` belongs to: one that names it, else one that doesn't leave it out.
    pub fn project(&self, path: &Path) -> Option<usize> {
        let open = |p: &Project| !p.exclude.contains(path) && (!p.include.given || p.include.contains(path));
        let named = self.projects.iter().position(|p| p.holds(path));
        let included = || self.projects.iter().position(|p| p.include.contains(path) && !p.exclude.contains(path));
        named.or_else(included).or_else(|| {
            let any = self.projects.iter().position(|p| !p.documents.given && open(p));
            any.or_else(|| self.projects.iter().position(open))
        })
    }
}

pub(super) fn is_script(path: &Path) -> bool {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    matches!(extension, "ts" | "cts" | "mts" | "js" | "cjs" | "mjs")
}

/// The `schema` and `documents` a script writes as literals: `schema: './schema.graphql'`, `documents: ['src/**']`.
/// Of a pointer with options (`{ 'https://…': { headers } }`) only the pointer is known, and nothing after it.
pub(super) fn script(text: &str) -> Option<Value> {
    if text.contains("projects") {
        return None;
    }
    let mut out = serde_json::Map::new();
    for key in ["schema", "documents"] {
        let at = text.match_indices(key).map(|(i, _)| &text[i + key.len()..]);
        let mut values = at.filter_map(|rest| rest.trim_start_matches(['\'', '"']).trim_start().strip_prefix(':'));
        let Some(value) = values.next().map(str::trim_start) else { continue };
        let literal = match value.chars().next()? {
            '[' => &value[..value.find(']')?],
            '{' => &value[..value.find('}')?],
            _ => value.split(['\n', ',']).next()?,
        };
        let mut strings = Vec::new();
        let mut rest = literal;
        while let Some(from) = rest.find(['\'', '"', '`']) {
            let quote = &rest[from..=from];
            let inner = &rest[from + 1..];
            let to = inner.find(quote)?;
            rest = &inner[to + 1..];
            if rest.trim_start().starts_with(':') {
                strings.push(serde_json::json!({ &inner[..to]: null }));
                break;
            }
            strings.push(Value::String(inner[..to].to_owned()));
        }
        out.insert(key.to_owned(), Value::Array(strings));
    }
    out.get("schema")?.as_array().filter(|s| !s.is_empty())?;
    Some(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copy(config: &Path, address: &str) -> PathBuf {
        Path::new("/cache").join(config.file_name().unwrap()).join(address.replace('/', "_"))
    }

    fn project(name: &str, text: &str) -> Project {
        Config::parse(&Path::new("/p").join(name), text, &copy).unwrap().projects.remove(0)
    }

    #[test]
    fn every_format_names_the_schema() {
        let forms = [
            (".graphqlrc", "schema: a/*.graphql\ndocuments:\n  - src/**/*.gql\n  - '!src/old/**'\n"),
            (".graphqlrc", r#"{"schema": "./a/*.graphql", "documents": ["src/**/*.gql", "!src/old/**"]}"#),
            ("graphql.config.toml", "schema = 'a/*.graphql'\ndocuments = ['src/**/*.gql', '!src/old/**']\n"),
            (
                "package.json",
                r#"{"name": "x", "graphql": {"schema": "a/*.graphql", "documents": ["src/**/*.gql", "!src/old/**"]}}"#,
            ),
            (
                "graphql.config.ts",
                "export default {\n  schema: 'a/*.graphql',\n  documents: [\"src/**/*.gql\", '!src/old/**'],\n} satisfies X",
            ),
        ];
        for (name, text) in forms {
            let found = project(name, text);
            assert!(found.schema.contains(Path::new("/p/a/user.graphql")), "{name}");
            assert!(!found.schema.contains(Path::new("/p/a/b/user.graphql")), "{name}");
            assert!(found.documents.contains(Path::new("/p/src/x/y.gql")), "{name}");
            assert!(!found.documents.contains(Path::new("/p/src/old/y.gql")), "{name}");
            assert!(!found.incomplete, "{name}");
        }
        assert!(Config::parse(Path::new("/p/package.json"), "{}", &copy).is_none());
        assert!(Config::parse(Path::new("/p/graphql.config.js"), "module.exports = load()", &copy).is_none());
    }

    #[test]
    fn patterns_start_at_the_folder_of_the_configuration() {
        let text = "schema: ['../shared/*.graphql', ./own.graphql]\n";
        let config = Config::parse(Path::new("/p/[old] {a}/app/.graphqlrc"), text, &copy).unwrap();
        let schema = &config.projects[0].schema;
        assert!(schema.contains(Path::new("/p/[old] {a}/shared/x.graphql")));
        assert!(schema.contains(Path::new("/p/[old] {a}/app/own.graphql")));
        assert!(!schema.contains(Path::new("/p/o a/shared/x.graphql")));
        assert_eq!(schema.paths, [PathBuf::from("/p/[old] {a}/app/own.graphql")]);
    }

    #[test]
    fn a_schema_from_elsewhere_is_incomplete() {
        for schema in ["src/schema.ts", "github:a/b#main:s.graphql", "git:main:s.graphql"] {
            assert!(project(".graphqlrc", &format!("schema: \"{schema}\"\n")).incomplete, "{schema}");
        }
        assert!(project(".graphqlrc", "documents: a.graphql\n").incomplete);
    }

    #[test]
    fn a_schema_behind_an_address_has_a_copy() {
        for schema in ["https://example.com/graphql", "${SCHEMA}", "${HOST:http://localhost}/graphql"] {
            let found = project(".graphqlrc", &format!("schema: \"{schema}\"\n"));
            assert_eq!(found.copies, [copy(Path::new("/p/.graphqlrc"), schema)]);
            assert!(!found.incomplete, "{schema}");
        }
        let both = project(".graphqlrc", "schema:\n  - https://x.y:\n      headers: {}\n  - local.graphql\n");
        assert_eq!(both.copies.len(), 1);
        assert!(both.schema.contains(Path::new("/p/local.graphql")));
    }

    #[test]
    fn a_file_belongs_to_the_project_that_names_it() {
        let text = "projects:\n  a:\n    schema: a/s.graphql\n    documents: a/**/*.graphql\n  b: b/s.graphql\n  \
                    c:\n    schema: c.graphql\n    include: c/**\n";
        let config = Config::parse(Path::new("/p/.graphqlrc.yml"), text, &copy).unwrap();
        let of = |path: &str| config.project(&Path::new("/p").join(path));
        assert_eq!(of("a/x.graphql"), Some(0));
        assert_eq!(of("b/s.graphql"), Some(1));
        assert_eq!(of("c/x.graphql"), Some(2));
        assert_eq!(of("b/query.graphql"), Some(1));
    }
}
