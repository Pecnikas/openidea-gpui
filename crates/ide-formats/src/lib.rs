//! Configuration formats without a language server: syntax problems, completion and hover computed in the IDE itself.
//!
//! Nothing here keeps state: a document is parsed for a check or a completion and dropped afterwards. The only thing
//! worth keeping is a [`schema::Schema`], which the caller owns.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

mod containers;
mod documents;
mod paths;

pub mod ci;
mod complete;
mod conf;
#[cfg(any(test, feature = "fuzzing"))]
pub mod fuzz;
pub mod graphql;
pub mod just;
mod make;
pub mod manifests;
pub mod markdown;
pub mod names;
mod plain;
pub mod proto;
pub mod requirements;
mod suggest;
pub mod support;

pub use complete::{Item, ItemKind, escape};
pub use containers::compose;
use containers::{docker, stages};
use documents::schema::Schema;
use documents::value::Node;
pub use documents::value::Span;
use documents::xml;
pub use documents::{json, jsonl, schema, toml, value, yaml};
pub use ide_docker::dockerfile::{DiskFiles, Entry, Files, Project};
pub use paths::path_rules;
use paths::rules;
use std::path::{Path, PathBuf};
use std::sync::Arc;
pub use support::{Change, Support, Target};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
    Hint,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// Bytes of the text.
    pub span: Span,
    pub severity: Severity,
    pub message: String,
    pub code: &'static str,
    pub deprecated: bool,
}

impl Problem {
    pub fn error(span: Span, message: impl Into<String>, code: &'static str) -> Self {
        Self { span, severity: Severity::Error, message: message.into(), code, deprecated: false }
    }

    pub fn warning(span: Span, message: impl Into<String>, code: &'static str) -> Self {
        Self { severity: Severity::Warning, ..Self::error(span, message, code) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Format {
    Toml,
    Json,
    /// With comments and trailing commas.
    Jsonc,
    /// A JSON document on every line.
    JsonLines,
    Yaml,
    Dockerfile,
    Dockerignore,
    /// `.gitignore` and the ignore files of tools that follow Git's rules.
    Ignore,
    CodeOwners,
    Makefile,
    Dotenv,
    Ini,
    Properties,
    Proto,
    Xml,
    /// One of [`support::SUPPORTED`], by its name.
    Other(&'static str),
}

/// A text with what tells its dialect.
#[derive(Clone, Copy, Debug)]
pub struct File<'a> {
    pub format: Format,
    pub path: &'a Path,
    pub text: &'a str,
}

impl Format {
    /// The format of a language of the IDE, by its id.
    pub fn of(language: &str, path: &Path) -> Option<Self> {
        if let Some(own) = support::of(language, path) {
            return Some(Self::Other(own.name()));
        }
        Some(match language {
            "toml" => Self::Toml,
            // Tools read these with comments, whatever the extension says.
            "json" if json_with_comments(path) => Self::Jsonc,
            "json" => Self::Json,
            "jsonc" => Self::Jsonc,
            "jsonl" => Self::JsonLines,
            "yaml" => Self::Yaml,
            "dockerfile" => Self::Dockerfile,
            "ignore" => rules::format(path)?,
            "codeowners" => Self::CodeOwners,
            "makefile" => Self::Makefile,
            "dotenv" => Self::Dotenv,
            "ini" => Self::Ini,
            "properties" => Self::Properties,
            "proto" => Self::Proto,
            "xml" => Self::Xml,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Toml => "TOML",
            Self::Json | Self::Jsonc => "JSON",
            Self::JsonLines => "JSON Lines",
            Self::Yaml => "YAML",
            Self::Dockerfile => "Dockerfile",
            Self::Dockerignore => ".dockerignore",
            Self::Ignore => "Ignore",
            Self::CodeOwners => "CODEOWNERS",
            Self::Makefile => "Makefile",
            Self::Dotenv => "dotenv",
            Self::Ini => "INI",
            Self::Properties => "Properties",
            Self::Proto => "Protobuf",
            Self::Xml => "XML",
            Self::Other(name) => name,
        }
    }

    /// What serves it, unless it is built in.
    pub fn support(self) -> Option<&'static dyn Support> {
        match self {
            Self::Other(name) => support::named(name),
            _ => None,
        }
    }

    /// Whether its answers depend on other files.
    pub fn reads_others(self) -> bool {
        self == Self::Proto || self.support().is_some_and(Support::reads_others)
    }

    /// Whether [`names`] mean nothing outside the file. Programs read the variables of a `.env`.
    pub fn renames(self) -> bool {
        matches!(self, Self::Dockerfile | Self::Yaml | Self::Xml) || self.support().is_some_and(Support::renames)
    }

    /// Whether a JSON Schema can describe it.
    pub fn has_schemas(self) -> bool {
        matches!(self, Self::Toml | Self::Json | Self::Jsonc | Self::JsonLines | Self::Yaml)
    }

    /// Whether [`format`] lays it out.
    pub fn can_format(self) -> bool {
        matches!(self, Self::Toml | Self::Json | Self::Jsonc | Self::JsonLines | Self::Xml)
            || self.support().is_some_and(Support::can_format)
    }

    /// How serious a value the schema does not accept is: what the format's server says.
    fn schema_severity(self) -> Severity {
        match self {
            Self::Json | Self::Jsonc | Self::JsonLines => Severity::Warning,
            _ => Severity::Error,
        }
    }

    /// The characters that open the list of completions while typing.
    pub fn triggers(self) -> &'static [&'static str] {
        match self {
            Self::Toml => &[".", "=", "[", "\"", "{", ","],
            Self::Json | Self::Jsonc | Self::JsonLines => &["\"", ":"],
            Self::Yaml => &[":", "-"],
            Self::Dockerfile => &["$", "{", "-", "=", "/", ","],
            Self::Dockerignore | Self::Ignore => &["/"],
            Self::CodeOwners => &["/", "@"],
            Self::Dotenv => &["$", "{"],
            Self::Ini | Self::Properties => &["=", "["],
            Self::Proto => &[".", "\"", "(", "<"],
            Self::Xml => &["<", "/", " ", "\""],
            Self::Makefile => &[],
            Self::Other(_) => self.support().map_or(&[], Support::triggers),
        }
    }
}

fn json_with_comments(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    let in_folder = |folder: &str| path.parent().and_then(Path::file_name).is_some_and(|f| f == folder);
    let config = |stem: &str| {
        name.strip_prefix(stem).is_some_and(|rest| rest == ".json" || rest.starts_with('.') && rest.ends_with(".json"))
    };
    config("tsconfig")
        || config("jsconfig")
        || in_folder(".vscode")
        || in_folder(".devcontainer")
        || matches!(
            &*name,
            ".eslintrc.json" | ".eslintrc" | ".swcrc" | ".babelrc" | "devcontainer.json" | "api-extractor.json"
        )
}

/// A document of a format with schemas, parsed.
fn documents(format: Format, text: &str) -> (Vec<Node>, Vec<Problem>) {
    if let Some(at) = too_deep(text) {
        return (Vec::new(), vec![depth_problem(at)]);
    }
    let one = |(node, problems): (Option<Node>, Vec<Problem>)| (node.into_iter().collect(), problems);
    match format {
        Format::Toml => one(toml::parse(text)),
        Format::Json => one(json::parse(text, false)),
        Format::Jsonc => one(json::parse(text, true)),
        Format::Yaml => yaml::parse(text),
        _ => (Vec::new(), Vec::new()),
    }
}

/// The schema a document names itself: `"$schema": "…"`, `#:schema …` or `# yaml-language-server: $schema=…`.
pub fn own_schema(format: Format, text: &str) -> Option<String> {
    let comment = |marker: &str| {
        let lines = text.lines().take_while(|l| l.trim().is_empty() || l.trim_start().starts_with('#'));
        lines.filter_map(|l| l.trim_start().strip_prefix('#')).find_map(|l| {
            let url = l.trim_start().strip_prefix(marker)?.trim();
            (!url.is_empty()).then(|| url.split_whitespace().next().unwrap_or(url).to_owned())
        })
    };
    match format {
        Format::Json | Format::Jsonc => {
            // Cheap enough to ask on every edit: only what is before the first nested value is read.
            let head = &text[..text.find("\"$schema\"")? + 9];
            if head.matches(['{', '[']).count() != 1 {
                return None;
            }
            let rest = text[head.len()..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
            let url = &rest[..rest.find(['"', '\n'])?];
            (!url.is_empty()).then(|| url.to_owned())
        }
        Format::Toml => comment(":schema"),
        Format::Yaml => comment("yaml-language-server: $schema="),
        _ => None,
    }
}

/// Brackets open at once before a document is no longer read: the parsers recurse or take quadratic time.
const MAX_BRACKETS: usize = 400;

/// The bracket that is one too many. Counts those in strings too, which only ever come in pairs in sane files.
fn too_deep(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    text.bytes().position(|b| {
        match b {
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        depth > MAX_BRACKETS
    })
}

fn depth_problem(at: usize) -> Problem {
    Problem::error(at..at + 1, "The document is nested too deeply to be checked.", "depth")
}

/// The schema of one document of a file: every object of a Kubernetes manifest has its own.
pub type Pick<'a> = &'a dyn Fn(&Node) -> Option<Arc<Schema>>;

/// The files whose path a test accepts.
pub type ProjectFiles<'a> = &'a dyn Fn(&dyn Fn(&Path) -> bool) -> Vec<PathBuf>;

/// What a file is seen with.
#[derive(Clone, Copy)]
pub struct Context<'a> {
    pub schema: Pick<'a>,
    /// Other files whose names are worth offering (`.env.example` for `.env`).
    pub siblings: &'a dyn Fn() -> Vec<String>,
    /// The file an `import`, a DTD or a schema location names: its path and text.
    pub import: &'a dyn Fn(&str) -> Option<(PathBuf, String)>,
    /// Every name that can be imported.
    pub imports: &'a dyn Fn() -> Vec<String>,
    /// The project folder, when the file is in one.
    pub root: Option<&'a Path>,
    /// The text of any file: as it is in an editor, else on disk.
    pub read: &'a dyn Fn(&Path) -> Option<String>,
    /// Where the copy of the schema behind an address of a GraphQL configuration is kept, loaded or not.
    pub schema_copy: &'a dyn Fn(&Path, &str) -> PathBuf,
    /// The names in a folder, those of folders with a `/` at the end.
    pub list: &'a dyn Fn(&Path) -> Vec<String>,
    /// Whether the answer is no longer wanted.
    pub cancelled: &'a dyn Fn() -> bool,
    /// The files of the project that a test of their path accepts; those Git ignores are left out.
    pub files: ProjectFiles<'a>,
    /// One level of indentation.
    pub indent: &'a str,
    /// The files of the project and the file's place among them.
    pub project: Option<Project<'a>>,
    /// Every file of the project the index knows, sorted, as [`Project`] writes paths; `None` while it is not ready.
    pub indexed: &'a dyn Fn() -> Option<Vec<String>>,
}

impl Context<'static> {
    /// A file on its own.
    pub const NONE: Self = Self {
        schema: &|_| None,
        siblings: &Vec::new,
        import: &|_| None,
        imports: &Vec::new,
        root: None,
        read: &|_| None,
        schema_copy: &|_, _| PathBuf::new(),
        list: &|_| Vec::new(),
        files: &|_| Vec::new(),
        cancelled: &|| false,
        indent: "  ",
        project: None,
        indexed: &|| None,
    };
}

/// Every problem of a file; those of a schema only where the syntax is sound.
pub fn check(file: File<'_>, context: &Context<'_>) -> Vec<Problem> {
    if let Some(support) = file.format.support() {
        return support.check(file, context);
    }
    let File { format, path, text } = file;
    match format {
        Format::Dockerfile => return docker::check(text, context),
        Format::Dockerignore => return docker::check_ignore(text, context),
        Format::Ignore | Format::CodeOwners => return rules::check(format, text, context),
        Format::Makefile => return make::check(text),
        Format::Proto => return proto::check(text, context),
        Format::Xml => return xml::check(text),
        Format::JsonLines => return jsonl::check(text, context.schema, context.cancelled),
        Format::Dotenv | Format::Ini | Format::Properties => return plain::check(format, path, text),
        _ => {}
    }
    let (documents, mut problems) = documents(format, text);
    let broken = |p: &Problem| p.severity == Severity::Error && p.code != "duplicate-key";
    if format == Format::Yaml || !problems.iter().any(broken) {
        for document in &documents {
            // A YAML file that only has comments, or a document left empty between two `---`.
            if format == Format::Yaml && matches!(document.data, value::Data::Null) {
                continue;
            }
            if let Some(schema) = (context.schema)(document) {
                problems.extend(schema.validate(document, format.schema_severity()));
            }
            if format == Format::Yaml && compose::applies(path, document) {
                problems.extend(compose::check(text, document, context));
            }
        }
        if manifests::npm::applies(file) {
            problems.extend(manifests::npm::check(file, context));
        }
        problems.extend(manifests::links::check(file));
    }
    problems.sort_by_key(|p| (p.span.start, p.span.end));
    problems
}

/// What could be better in a file without mistakes: apart from [`check`], so that it can be turned off as a whole.
pub fn advice(file: File<'_>) -> Vec<Problem> {
    match file.format {
        Format::Dockerfile => docker::advice(file.text),
        _ => Vec::new(),
    }
}

/// `text` formatted with `indent` per level; `None` when it has syntax errors or the format has no formatter here.
pub fn format(format: Format, text: &str, indent: &str, config: Option<&str>) -> Option<String> {
    match format {
        Format::Toml => toml::format(text, indent, config),
        Format::Json | Format::Jsonc => json::format(text, indent),
        Format::JsonLines => Some(jsonl::format(text)),
        Format::Xml => xml::format(text, indent),
        _ => None,
    }
}

/// Where the name at `offset` is declared, when that takes more than [`names`].
pub fn definition(file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Target> {
    match file.format {
        Format::Proto => proto::definition(file.text, offset, context).into_iter().collect(),
        Format::Dockerfile => docker::definition(file, offset, context),
        Format::Dockerignore | Format::Ignore | Format::CodeOwners => rules::definition(file, offset, context),
        Format::Yaml => in_compose(file, |d| compose::definition(file, d, offset, context)).unwrap_or_default(),
        Format::Json if manifests::npm::applies(file) => {
            let scripts = manifests::npm::definition(file.text, offset);
            if scripts.is_empty() { manifests::links::definition(file, offset, context) } else { scripts }
        }
        Format::Toml | Format::Json | Format::Jsonc => manifests::links::definition(file, offset, context),
        format => format.support().map(|s| s.definition(file, offset, context)).unwrap_or_default(),
    }
}

/// The usages of the name at `offset`, when that takes more than [`names`]. `declaration`: with the places that declare
/// it, for a stage of a Dockerfile.
pub fn references(file: File<'_>, offset: usize, context: &Context<'_>, declaration: bool) -> Vec<Target> {
    match file.format {
        Format::Dockerfile | Format::Yaml => stages::references(file, offset, context, declaration),
        Format::Toml => manifests::links::references(file, offset, context),
        format => format.support().map(|s| s.references(file, offset, context)).unwrap_or_default(),
    }
}

/// The name at `offset` that Rename changes with [`renamed`], also in other files.
pub fn renamable(file: File<'_>, offset: usize, context: &Context<'_>) -> Option<Span> {
    match file.format {
        Format::Dockerfile | Format::Yaml => stages::renamable(file, offset, context),
        format => format.support()?.renamable(file, offset, context),
    }
}

/// What changes when the name at `offset` becomes `name`, when that takes more than [`names`].
pub fn renamed(file: File<'_>, offset: usize, name: &str, context: &Context<'_>) -> Vec<Change> {
    match file.format {
        Format::Dockerfile | Format::Yaml => stages::renamed(file, offset, name, context),
        format => format.support().map(|s| s.renamed(file, offset, name, context)).unwrap_or_default(),
    }
}

/// What the caret can become.
pub fn complete(file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Item> {
    if let Some(support) = file.format.support() {
        return support.complete(file, offset, context);
    }
    match file.format {
        Format::Dockerfile => docker::complete(file.text, offset, context),
        Format::Dockerignore | Format::Ignore | Format::CodeOwners => {
            rules::complete(file.format, file.text, offset, context)
        }
        Format::Makefile => Vec::new(),
        Format::Proto => proto::complete(file.text, offset, context),
        Format::Xml => xml::complete(file.text, offset, context),
        Format::JsonLines => jsonl::complete(file.text, offset, context.schema),
        Format::Dotenv | Format::Ini | Format::Properties => {
            plain::complete(file.format, file.path, file.text, offset, &(context.siblings)())
        }
        Format::Json if manifests::npm::applies(file) => {
            let mut items = manifests::npm::complete(file.text, offset);
            items.extend(complete::complete(file.format, file.text, offset, context.schema, context.indent));
            items
        }
        format => {
            let mut items = in_compose(file, |d| compose::complete(file.text, d, offset, context)).unwrap_or_default();
            items.extend(complete::complete(format, file.text, offset, context.schema, context.indent));
            items
        }
    }
}

/// Markdown about what is at `offset`, and the text it is about.
pub fn hover(file: File<'_>, offset: usize, context: &Context<'_>) -> Option<(Span, String)> {
    if let Some(support) = file.format.support() {
        return support.hover(file, offset, context);
    }
    match file.format {
        Format::Dockerfile => docker::hover(file.text, offset),
        Format::Dockerignore | Format::Ignore | Format::CodeOwners => {
            rules::hover(file.format, file.text, offset, context)
        }
        Format::Makefile => None,
        Format::Proto => proto::hover(file.text, offset, context),
        Format::Xml => xml::hover(file.text, offset, context),
        Format::JsonLines => jsonl::hover(file.text, offset, context.schema),
        Format::Dotenv | Format::Ini | Format::Properties => plain::hover(file.format, file.path, file.text, offset),
        format => in_compose(file, |d| compose::hover(file.text, d, offset, context))
            .flatten()
            .or_else(|| manifests::npm::applies(file).then(|| manifests::npm::hover(file.text, offset))?)
            .or_else(|| complete::hover(format, file.text, offset, context.schema)),
    }
}

/// A key of a document, or an item of a list, for the Structure view.
#[derive(Clone, Debug, PartialEq)]
pub struct Outline {
    /// The key; the index of an item.
    pub name: String,
    /// A scalar as it is written.
    pub detail: Option<String>,
    pub span: Span,
    pub name_span: Span,
    pub children: Vec<Outline>,
}

/// Entries a Structure view shows; a data file can have millions.
const MAX_OUTLINE: usize = 20_000;

/// The keys and items of a file whose format has them.
pub fn outline(format: Format, text: &str) -> Vec<Outline> {
    if format == Format::JsonLines {
        return jsonl::outline(text);
    }
    fn of(text: &str, node: &Node, left: &mut usize) -> Vec<Outline> {
        let mut out = Vec::new();
        let mut add = |name: String, name_span: Span, value: &Node| {
            if *left == 0 {
                return;
            }
            *left -= 1;
            let detail = value.is_scalar().then(|| text[value.span.clone()].lines().next().unwrap_or_default());
            let detail = detail.map(|d| match value.as_str() {
                Some(s) if d.starts_with(['"', '\'']) => s.lines().next().unwrap_or_default().to_owned(),
                _ => d.to_owned(),
            });
            let span = name_span.start.min(value.span.start)..name_span.end.max(value.span.end);
            out.push(Outline { name, detail, span, name_span, children: of(text, value, left) });
        };
        match &node.data {
            value::Data::Object(entries) => {
                entries.iter().for_each(|e| add(e.key.clone(), e.key_span.clone(), &e.value));
            }
            value::Data::Array(items) => {
                items
                    .iter()
                    .enumerate()
                    .for_each(|(i, item)| add(i.to_string(), item.span.start..item.span.start, item));
            }
            _ => {}
        }
        out
    }
    let mut left = MAX_OUTLINE;
    documents(format, text).0.iter().flat_map(|d| of(text, d, &mut left)).collect()
}

/// The names the file declares and uses itself.
pub fn names(file: File<'_>) -> Vec<names::Names> {
    if let Some(support) = file.format.support() {
        return support.names(file);
    }
    match file.format {
        Format::Dockerfile => docker::names(file.text),
        Format::Proto => proto::names(file.text),
        Format::Xml => xml::names(file.text),
        Format::Yaml if too_deep(file.text).is_none() => yaml::names(file.text),
        Format::Json if manifests::npm::applies(file) => manifests::npm::names(file.text),
        Format::Toml => manifests::links::names(file),
        Format::Dotenv => plain::names(file.format, file.path, file.text),
        _ => Vec::new(),
    }
}

/// An edit that settles a problem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fix {
    pub title: String,
    /// Of the problem.
    pub problem: Span,
    /// The problem's code.
    pub code: &'static str,
    /// What `text` replaces.
    pub span: Span,
    pub text: String,
}

/// The fixes of the problems [`check`] finds.
pub fn fixes(file: File<'_>, context: &Context<'_>) -> Vec<Fix> {
    match file.format {
        Format::Dockerfile => docker::fixes(file.text, context),
        Format::Dockerignore => docker::ignore_fixes(file.text, context),
        Format::Ignore | Format::CodeOwners => rules::fixes(file.format, file.text, context),
        Format::Json if manifests::npm::applies(file) => manifests::npm::fixes(file, context),
        format => format.support().map(|s| s.fixes(file, context)).unwrap_or_default(),
    }
}

/// The place `span` of the project's file `path`, which [`Project`] names.
fn target_in(file: File<'_>, project: &Project<'_>, path: &str, span: Span) -> Target {
    // The text only serves to find the line.
    let text = if span.end == 0 { None } else { project.files.read(path) };
    Target { file: Some((absolute(file, project, path), text.unwrap_or_default().into())), span }
}

fn absolute(file: File<'_>, project: &Project<'_>, path: &str) -> PathBuf {
    let root = file.path.ancestors().nth(Path::new(project.path).components().count()).unwrap_or(Path::new(""));
    root.join(path)
}

/// Runs `ask` on the document of a Compose file.
fn in_compose<T>(file: File<'_>, ask: impl FnOnce(&Node) -> T) -> Option<T> {
    if file.format != Format::Yaml || !file.text.contains("services") {
        return None;
    }
    let documents = documents(Format::Yaml, file.text).0;
    documents.first().filter(|d| compose::applies(file.path, d)).map(ask)
}
