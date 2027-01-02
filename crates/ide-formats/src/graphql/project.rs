//! The GraphQL files of a project and the schemas they make up. A schema is put together when something first asks for
//! it, and again after one of its files changed.

use super::config::{Config, CopyOf, NAMES, clean};
use super::index::{Index, Kind};
use super::introspection;
use crate::Problem;
use apollo_compiler::ast::{self, Definition};
use apollo_compiler::diagnostic::ToCliReport;
use apollo_compiler::validation::{DiagnosticList, Valid};
use apollo_compiler::{ExecutableDocument, Name, Node, Schema};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

/// The text of a file, an open document's included; `None` when there is no such file.
pub type Read<'a> = dyn Fn(&Path) -> Option<String> + 'a;

/// What every GraphQL service has.
const BUILT_IN: &str = r#"
"A signed 32-bit integer." scalar Int
"A signed double-precision floating-point value." scalar Float
"A sequence of UTF-8 characters." scalar String
"`true` or `false`." scalar Boolean
"A unique identifier, written as a string." scalar ID
"Leaves a field or fragment out when `if` is true." directive @skip(if: Boolean!) on FIELD | FRAGMENT_SPREAD | INLINE_FRAGMENT
"Leaves a field or fragment out unless `if` is true." directive @include(if: Boolean!) on FIELD | FRAGMENT_SPREAD | INLINE_FRAGMENT
"Marks something that should not be used any more." directive @deprecated(reason: String = "No longer supported") on FIELD_DEFINITION | ARGUMENT_DEFINITION | INPUT_FIELD_DEFINITION | ENUM_VALUE
"The specification of a scalar." directive @specifiedBy(url: String!) on SCALAR
"Exactly one field of the input object has to be given." directive @oneOf on INPUT_OBJECT
"#;

/// Directives that tools and gateways add to the language without a definition in the project.
const TOOL_DIRECTIVES: &[&str] = &[
    // Apollo Federation
    "authenticated",
    "composeDirective",
    "context",
    "extends",
    "external",
    "fromContext",
    "inaccessible",
    "interfaceObject",
    "key",
    "link",
    "listSize",
    "cost",
    "override",
    "policy",
    "provides",
    "requires",
    "requiresScopes",
    "shareable",
    "tag",
    "connect",
    "source",
    // Apollo Client and Relay
    "client",
    "connection",
    "export",
    "rest",
    "nonreactive",
    "unmask",
    "argumentDefinitions",
    "arguments",
    "relay",
    "refetchable",
    "inline",
    "raw_response_type",
    "appendEdge",
    "prependEdge",
    "appendNode",
    "prependNode",
    "deleteEdge",
    "deleteRecord",
    "required",
    "catch",
    "throwOnFieldError",
    "live",
    "defer",
    "stream",
    "preloadable",
    "module",
    "match",
    "updatable",
    "assignable",
    "waterfall",
    "alias",
    "semanticNonNull",
    // AWS AppSync and Amplify
    "aws_api_key",
    "aws_auth",
    "aws_cognito_user_pools",
    "aws_iam",
    "aws_lambda",
    "aws_oidc",
    "aws_publish",
    "aws_subscribe",
    "auth",
    "model",
    "index",
    "primaryKey",
    "hasOne",
    "hasMany",
    "belongsTo",
    "manyToMany",
    "searchable",
    "function",
    "http",
    "default",
];

fn tool_type(name: &str) -> bool {
    matches!(name, "_Any" | "_Entity" | "_Service" | "_FieldSet" | "FieldSet")
        || ["AWS", "federation__", "link__"].iter().any(|prefix| name.starts_with(prefix))
}

#[derive(Debug)]
pub struct File {
    pub path: Arc<PathBuf>,
    pub text: String,
    pub document: Arc<ast::Document>,
    pub problems: Vec<Problem>,
    /// Whether it defines types or directives, and whether it has operations or fragments.
    pub defines: bool,
    pub operates: bool,
    /// Written by a tool, as JSON: places in it mean nothing.
    generated: bool,
}

/// `apollo-compiler`'s errors as problems of the files they are in.
fn problems(list: &DiagnosticList) -> impl Iterator<Item = (PathBuf, &'static str, Problem)> {
    list.iter().filter_map(|d| {
        let at = d.error.location()?;
        let path = d.sources.get(&at.file_id())?.path().to_owned();
        let name = d.error.unstable_error_name().unwrap_or("syntax");
        let message = d.error.unstable_compat_message().unwrap_or_else(|| d.error.to_string());
        Some((path, name, Problem::error(at.offset()..at.end_offset(), worded(&message), code(name))))
    })
}

/// A message of the compiler without the names it has for tokens, and with its quotes closed.
fn worded(message: &str) -> String {
    const TOKENS: [(&str, &str); 10] = [
        ("L_CURLY", "`{`"),
        ("R_CURLY", "`}`"),
        ("L_PAREN", "`(`"),
        ("R_PAREN", "`)`"),
        ("L_BRACK", "`[`"),
        ("R_BRACK", "`]`"),
        ("COLON", "`:`"),
        ("EOF", "end of file"),
        ("on field \"@", "on directive \"@"),
        ("expected at least one Selection in Selection Set", "expected at least one field"),
    ];
    let message = message.strip_prefix("syntax error: ").unwrap_or(message);
    let mut out = TOKENS.iter().fold(message.to_owned(), |out, (from, to)| out.replace(from, to));
    if let Some(at) = out.find(" and \"").filter(|at| !out[..*at].ends_with('"')) {
        out.insert(at, '"');
    }
    let first = out.chars().next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
    out.replace_range(..out.chars().next().map_or(0, char::len_utf8), &first);
    if !out.ends_with(['.', '?']) {
        out.push('.');
    }
    out
}

fn code(name: &str) -> &'static str {
    match name {
        "syntax" => "syntax",
        "UndefinedField" => "unknown-field",
        "UndefinedArgument" => "unknown-argument",
        "UndefinedDefinition"
        | "UndefinedTypeInNamedFragmentTypeCondition"
        | "UndefinedTypeInInlineFragmentTypeCondition" => "unknown-type",
        "UndefinedDirective" => "unknown-directive",
        "UndefinedFragment" => "unknown-fragment",
        "UndefinedVariable" => "unknown-variable",
        "UnusedVariable" => "unused-variable",
        "RequiredArgument" | "RequiredField" => "missing-argument",
        "MissingSubselection" => "missing-selection",
        _ => "validation",
    }
}

/// A syntax problem on one line, and at the end of a text on its last word.
fn on_line(text: &str, mut problem: Problem) -> Problem {
    let from = problem.span.start.min(text.len());
    if text[from..].trim().is_empty() {
        let end = text.trim_end().len();
        let start = text[..end].char_indices().next_back().map_or(0, |(i, _)| i);
        problem.span = start..end;
    } else {
        let line = text[from..].find('\n').map_or(text.len(), |i| from + i);
        problem.span = from..problem.span.end.clamp(from, line);
    }
    problem
}

impl File {
    fn parse(path: &Path, text: String) -> Self {
        let generated = path.extension().is_some_and(|e| e == "json");
        let source = if generated { introspection::to_document(&text).unwrap_or_default() } else { text.clone() };
        let (document, mut found) = match ast::Document::parse(source.as_str(), path) {
            Ok(document) => (document, Vec::new()),
            Err(broken) => {
                // What comes after the first mistake is often its consequence.
                let first = problems(&broken.errors).map(|(_, _, p)| p).min_by_key(|p| p.span.start);
                (broken.partial, first.map(|p| on_line(&source, p)).into_iter().collect::<Vec<_>>())
            }
        };
        // A file with nothing in it, or only comments, is fine.
        if generated || source.lines().all(|l| l.trim().is_empty() || l.trim_start().starts_with('#')) {
            found.clear();
        }
        let operation =
            |d: &Definition| matches!(d, Definition::OperationDefinition(_) | Definition::FragmentDefinition(_));
        Self {
            path: Arc::new(path.to_owned()),
            defines: document.definitions.iter().any(|d| !operation(d)),
            operates: document.definitions.iter().any(operation),
            document: Arc::new(document),
            text,
            problems: found,
            generated,
        }
    }
}

impl File {
    /// Whether the field at `at` has a selection of its own, whatever is wrong with it.
    fn selects(&self, at: usize) -> bool {
        fn find(selections: &[ast::Selection], at: usize) -> bool {
            selections.iter().any(|s| match s {
                ast::Selection::Field(f) => {
                    f.location().is_some_and(|l| l.offset() == at) && !f.selection_set.is_empty()
                        || find(&f.selection_set, at)
                }
                ast::Selection::InlineFragment(f) => find(&f.selection_set, at),
                ast::Selection::FragmentSpread(_) => false,
            })
        }
        self.document.definitions.iter().any(|d| match d {
            Definition::OperationDefinition(d) => find(&d.selection_set, at),
            Definition::FragmentDefinition(d) => find(&d.selection_set, at),
            _ => false,
        })
    }

    /// A problem of a whole operation or fragment at the part of it that is wrong.
    fn closer(&self, name: &str, mut problem: Problem) -> Problem {
        let at = problem.span.start;
        let found = self.document.definitions.iter().find(|d| d.location().is_some_and(|l| l.offset() == at));
        let part = match (name, found) {
            ("SubscriptionUsesMultipleFields", Some(Definition::OperationDefinition(d))) => {
                d.selection_set.get(1).and_then(ast::Selection::location)
            }
            ("RecursiveFragmentDefinition", Some(Definition::FragmentDefinition(d))) => {
                spread(&d.selection_set, &d.name).or_else(|| {
                    // Through others: at the first one on the way.
                    let via = problem.message.split('"').skip(1).step_by(2).nth(1)?;
                    spread(&d.selection_set, via)
                })
            }
            _ => None,
        };
        if let Some(part) = part {
            problem.span = part.offset()..part.end_offset();
        }
        problem
    }
}

/// Where the fragment `name` is spread in a selection.
fn spread(selections: &[ast::Selection], name: &str) -> Option<apollo_compiler::parser::SourceSpan> {
    selections.iter().find_map(|s| match s {
        ast::Selection::Field(f) => spread(&f.selection_set, name),
        ast::Selection::InlineFragment(f) => spread(&f.selection_set, name),
        ast::Selection::FragmentSpread(f) if f.fragment_name.as_str() == name => s.location(),
        ast::Selection::FragmentSpread(_) => None,
    })
}

/// A schema with the documents that use it.
#[derive(Debug)]
pub struct Scope {
    pub index: Index,
    /// To check operations with; `None` when not all of it is known.
    schema: Option<Valid<Schema>>,
    problems: HashMap<PathBuf, Vec<Problem>>,
    /// The files the schema is made of.
    sources: HashSet<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    /// A configuration and its project.
    Config(PathBuf, usize),
    /// The files below a folder.
    Folder(PathBuf),
    /// Files below a folder that don't fit into one schema.
    Mixed(PathBuf),
}

/// The GraphQL files of a project. Nothing is read before the first of them is opened, and dropping this frees
/// everything.
pub struct Project {
    root: PathBuf,
    files: BTreeMap<PathBuf, Arc<File>>,
    configs: Vec<Config>,
    scopes: Mutex<HashMap<Key, Arc<Scope>>>,
}

pub fn is_document(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e, "graphql" | "graphqls" | "gql"))
}

pub fn is_config(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| NAMES.contains(&n))
}

/// Whether a change of the file can change what is known of the project's GraphQL.
pub fn concerns(path: &Path) -> bool {
    is_document(path) || is_config(path)
}

impl Project {
    /// Reads the documents and configurations among `files`; a run that `stop` ends early knows less.
    pub fn new(
        root: &Path,
        files: impl Iterator<Item = PathBuf>,
        read: &Read<'_>,
        copy: &CopyOf<'_>,
        stop: &dyn Fn() -> bool,
    ) -> Self {
        let mut project =
            Self { root: clean(root), files: BTreeMap::new(), configs: Vec::new(), scopes: Mutex::default() };
        for path in files.filter(|p| concerns(p)) {
            if stop() {
                break;
            }
            project.set(&path, read, copy);
        }
        project
    }

    /// Takes in a file that was changed, made or deleted.
    pub fn set(&mut self, path: &Path, read: &Read<'_>, copy: &CopyOf<'_>) {
        let path = clean(path);
        if is_config(&path) {
            let before = self.configs.len();
            self.configs.retain(|c| c.path != path);
            let config = read(&path).and_then(|text| Config::parse(&path, &text, copy));
            if config.is_none() && before == self.configs.len() {
                return;
            }
            // Files a pattern can't find by looking at the project's documents: introspection results, other folders.
            for named in config.iter().flat_map(|c| &c.projects).flat_map(|p| p.schema.paths.iter()) {
                if !self.files.contains_key(named)
                    && (is_document(named) || named.extension().is_some_and(|e| e == "json"))
                    && let Some(text) = read(named)
                {
                    self.files.insert(named.clone(), Arc::new(File::parse(named, text)));
                }
            }
            // The configuration counts as changed when one of its copies was loaded: they are looked at each time.
            for copy in config.iter().flat_map(|c| &c.projects).flat_map(|p| &p.copies) {
                match read(copy) {
                    Some(text) if self.files.get(copy).is_some_and(|f| f.text == text) => {}
                    Some(text) => {
                        self.files.insert(copy.clone(), Arc::new(File::parse(copy, text)));
                    }
                    None => {
                        self.files.remove(copy);
                    }
                }
            }
            self.configs.extend(config);
            // The nearest configuration is the one that counts.
            self.configs.sort_by_key(|c| std::cmp::Reverse(c.path.components().count()));
        } else {
            match read(&path) {
                Some(text) if self.files.get(&path).is_some_and(|f| f.text == text) => return,
                Some(text) => {
                    self.files.insert(path.clone(), Arc::new(File::parse(&path, text)));
                }
                None if self.files.remove(&path).is_none() => return,
                None => {}
            }
        }
        self.forget();
    }

    fn forget(&mut self) {
        self.scopes.get_mut().unwrap_or_else(|e| e.into_inner()).clear();
    }

    pub fn file(&self, path: &Path) -> Option<&Arc<File>> {
        self.files.get(&clean(path))
    }

    fn key(&self, path: &Path) -> Key {
        let config = self.configs.iter().find(|c| c.path.parent().is_some_and(|folder| path.starts_with(folder)));
        if let Some((config, project)) = config.and_then(|c| Some((c, c.project(path)?))) {
            return Key::Config(config.path.clone(), project);
        }
        // Without a configuration, the widest folder around the file whose types fit together.
        let folders: Vec<&Path> = path.ancestors().skip(1).take_while(|f| f.starts_with(&self.root)).collect();
        let mut mixed = None;
        for folder in folders.iter().rev() {
            if self.below(folder).any(|f| f.defines) {
                if self.fits(folder) {
                    return Key::Folder(folder.to_path_buf());
                }
                mixed = Some(Key::Mixed(folder.to_path_buf()));
            }
        }
        mixed.unwrap_or_else(|| Key::Folder(self.root.clone()))
    }

    fn below<'s>(&'s self, folder: &'s Path) -> impl Iterator<Item = &'s Arc<File>> {
        self.files.range(folder.to_path_buf()..).take_while(move |(p, _)| p.starts_with(folder)).map(|(_, f)| f)
    }

    /// Whether no type but the root ones is defined in two files below `folder`.
    fn fits(&self, folder: &Path) -> bool {
        let mut seen: HashMap<&str, &Path> = HashMap::new();
        self.below(folder).flat_map(|f| f.document.definitions.iter().map(move |d| (f, d))).all(|(file, d)| {
            let Some(name) = defined(d).filter(|n| !root_type(n)) else { return true };
            *seen.entry(name.as_str()).or_insert(&file.path) == file.path.as_path()
        })
    }

    pub fn scope(&self, path: &Path) -> Arc<Scope> {
        let key = self.key(&clean(path));
        let mut scopes = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(known) = scopes.get(&key) {
            return known.clone();
        }
        let scope = Arc::new(self.build(&key));
        scopes.insert(key, scope.clone());
        scope
    }

    fn build(&self, key: &Key) -> Scope {
        let (schema, documents, incomplete): (Vec<&Arc<File>>, Vec<&Arc<File>>, bool) = match key {
            Key::Config(path, project) => {
                let config = self.configs.iter().find(|c| c.path == *path);
                let folder = path.parent().unwrap_or(&self.root);
                match config.and_then(|c| c.projects.get(*project)) {
                    Some(p) => {
                        let schema: Vec<_> = self
                            .files
                            .values()
                            .filter(|f| p.schema.contains(&f.path) || p.copies.contains(&f.path))
                            .collect();
                        let unloaded = p.copies.iter().any(|copy| !self.files.contains_key(copy));
                        let incomplete = p.incomplete || unloaded || schema.is_empty();
                        // Fragments are found wherever they are below the configuration.
                        (schema, self.below(folder).collect(), incomplete)
                    }
                    None => (Vec::new(), Vec::new(), true),
                }
            }
            Key::Folder(folder) | Key::Mixed(folder) => {
                let schema: Vec<_> = self.below(folder).filter(|f| f.defines).collect();
                let incomplete = schema.is_empty() || matches!(key, Key::Mixed(_));
                (schema, self.below(&self.root).collect(), incomplete)
            }
        };
        let mut index = built_in().clone();
        // What a broken file defines isn't all known.
        let broken = schema.iter().any(|f| !f.problems.is_empty());
        for file in &schema {
            index.add_schema(&file.path, &file.document);
        }
        for ty in index.types.values_mut().filter(|t| !t.places.is_empty()) {
            ty.places.retain(|p| p.path.extension().is_none_or(|e| e != "json"));
        }
        for file in documents.iter().filter(|f| f.operates) {
            index.add_fragments(&file.path, &file.document);
        }
        let sources = schema.iter().map(|f| f.path.to_path_buf()).collect();
        let mut scope = Scope { index, schema: None, problems: HashMap::new(), sources };
        if incomplete || broken {
            return scope;
        }
        let (built, found) = schema_of(&schema);
        for (path, name, problem) in found {
            let text = schema.iter().find(|f| *f.path == path).filter(|f| !f.generated).map(|f| f.text.as_str());
            if let Some(problem) = text.and_then(|t| shown(t, name, problem)) {
                scope.problems.entry(path).or_default().push(problem);
            }
        }
        scope.schema = Some(built);
        scope
    }

    /// The problems of the document `path`.
    pub fn check(&self, path: &Path) -> Vec<Problem> {
        let Some(file) = self.file(path) else { return Vec::new() };
        // One mistake in the syntax makes what follows look wrong too.
        if !file.problems.is_empty() {
            return file.problems.clone();
        }
        let scope = self.scope(&file.path);
        let mut out = scope.problems.get(&*file.path).cloned().unwrap_or_default();
        if file.operates {
            out.extend(self.operations(file, &scope));
        }
        if file.defines && scope.schema.is_some() && !scope.sources.contains(&*file.path) {
            out.extend(super::names::unknown_types(&file.text, &scope.index));
        }
        super::names::suggest(&file.text, &scope.index, &mut out);
        out.extend(super::names::deprecated(&file.text, &scope.index));
        out.sort_by_key(|p| (p.span.start, p.span.end));
        out.dedup_by(|a, b| a.span == b.span && a.message == b.message);
        out
    }

    fn operations(&self, file: &File, scope: &Scope) -> Vec<Problem> {
        let others = self.used_fragments(file, scope);
        // Broken schemas are checked against too, and a panic over one shows no problems instead of ending the check.
        let run = || {
            let mut errors = DiagnosticList::new(Default::default());
            let mut builder = ExecutableDocument::builder(scope.schema.as_ref(), &mut errors);
            builder.add_ast_document(&file.document, false);
            for other in &others {
                builder.add_ast_document(other, false);
            }
            let document = builder.build();
            match &scope.schema {
                Some(schema) => {
                    if let Err(found) = document.validate(schema) {
                        errors.merge(found.errors);
                    }
                }
                None => {
                    // The fragments of other files aren't unknown.
                    if let Err(found) = file.document.validate_standalone_executable() {
                        errors.merge(found);
                    }
                }
            }
            errors
        };
        let Ok(errors) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) else {
            return Vec::new();
        };
        let own = problems(&errors).filter(|(path, ..)| *path == *file.path);
        let own: Vec<_> = own.collect();
        // A variable of a type that can't be is reported once, where it is defined.
        let word = |p: &Problem| {
            let text = file.text[p.span.clone()].trim_start_matches(['$', '.']);
            text.split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or_default()
        };
        let mistyped: Vec<&str> = own
            .iter()
            .filter(|(_, name, _)| matches!(*name, "UndefinedDefinition" | "VariableInputType"))
            .map(|(.., p)| word(p))
            .collect();
        let consequence = |name: &str, p: &Problem| match name {
            "DisallowedVariableUsage" => mistyped.contains(&word(p)),
            "ConflictingFieldType" => {
                own.iter().any(|(_, other, q)| *other == "ConflictingFieldName" && q.span == p.span)
            }
            // The fields it has are reported themselves.
            "MissingSubselection" => file.selects(p.span.start),
            "RequiredArgument" => own.iter().any(|(.., other)| {
                other.message.ends_with("cannot represent value: null.")
                    && p.span.start < other.span.start
                    && other.span.end <= p.span.end
            }),
            _ => false,
        };
        let known = |name: &str| scope.index.fragments.iter().any(|f| f.name == name);
        let mut out: Vec<Problem> = own
            .iter()
            .filter(|(_, name, problem)| {
                // Without a schema only this file's fragments were looked at.
                *name != "UndefinedFragment"
                    || !file.text[problem.span.clone()].split(|c: char| !c.is_alphanumeric() && c != '_').any(known)
            })
            .filter(|(_, name, problem)| !consequence(name, problem))
            .filter_map(|(_, name, problem)| shown(&file.text, name, file.closer(name, problem.clone())))
            .collect();
        if scope.schema.is_none() {
            out.extend(super::names::undefined_variables(&file.text, &scope.index));
        }
        out
    }

    /// The fragments of other files that `file` spreads, and the ones those spread.
    fn used_fragments(&self, file: &File, scope: &Scope) -> Vec<ast::Document> {
        let mut known: HashSet<String> = HashSet::new();
        for definition in &file.document.definitions {
            if let Definition::FragmentDefinition(f) = definition {
                known.insert(f.name.to_string());
            }
        }
        let mut wanted = Vec::new();
        file.document.definitions.iter().for_each(|d| spreads(d, &mut wanted));
        let mut out = Vec::new();
        while let Some(name) = wanted.pop() {
            if !known.insert(name.clone()) {
                continue;
            }
            let Some(fragment) = scope.index.fragments.iter().find(|f| f.name == name) else { continue };
            let Some(other) = self.files.get(&*fragment.place.path) else { continue };
            let found = other
                .document
                .definitions
                .iter()
                .find(|d| matches!(d, Definition::FragmentDefinition(f) if f.name.as_str() == name));
            if let Some(found) = found {
                spreads(found, &mut wanted);
                out.push(ast::Document { sources: other.document.sources.clone(), definitions: vec![found.clone()] });
            }
        }
        out
    }
}

fn spreads(definition: &Definition, out: &mut Vec<String>) {
    fn of(selections: &[ast::Selection], out: &mut Vec<String>) {
        for selection in selections {
            match selection {
                ast::Selection::Field(f) => of(&f.selection_set, out),
                ast::Selection::InlineFragment(f) => of(&f.selection_set, out),
                ast::Selection::FragmentSpread(f) => out.push(f.fragment_name.to_string()),
            }
        }
    }
    match definition {
        Definition::OperationDefinition(d) => of(&d.selection_set, out),
        Definition::FragmentDefinition(d) => of(&d.selection_set, out),
        _ => {}
    }
}

/// The index of what needs no definition.
fn built_in() -> &'static Index {
    static BUILT: LazyLock<Index> = LazyLock::new(|| {
        let mut index = Index::default();
        let document = ast::Document::parse(BUILT_IN, "built-in").unwrap_or_else(|e| e.partial);
        index.add_schema(&Arc::new(PathBuf::new()), &document);
        index.types.values_mut().for_each(|t| t.places.clear());
        index.directives.values_mut().for_each(|d| d.place = None);
        index
    });
    &BUILT
}

fn root_type(name: &str) -> bool {
    matches!(name, "Query" | "Mutation" | "Subscription")
}

/// The name of the type a definition, not an extension, defines.
fn defined(definition: &Definition) -> Option<&Name> {
    match definition {
        Definition::ScalarTypeDefinition(d) => Some(&d.name),
        Definition::ObjectTypeDefinition(d) => Some(&d.name),
        Definition::InterfaceTypeDefinition(d) => Some(&d.name),
        Definition::UnionTypeDefinition(d) => Some(&d.name),
        Definition::EnumTypeDefinition(d) => Some(&d.name),
        Definition::InputObjectTypeDefinition(d) => Some(&d.name),
        _ => None,
    }
}

/// A problem as it is shown: on a name rather than a whole selection, and `None` for what tools add to the language.
fn shown(text: &str, name: &str, mut problem: Problem) -> Option<Problem> {
    let whole = text.get(problem.span.clone())?;
    let words: Vec<(usize, &str)> = {
        let mut out = Vec::new();
        let mut from = None;
        for (i, c) in whole.char_indices().chain([(whole.len(), ' ')]) {
            match (c.is_ascii_alphanumeric() || c == '_', from) {
                (true, None) => from = Some(i),
                (false, Some(start)) => {
                    out.push((start, &whole[start..i]));
                    from = None;
                }
                _ => {}
            }
        }
        out
    };
    let first = words.first().map_or("", |w| w.1);
    match name {
        // The server doesn't report it either: another document may use it.
        "UnusedFragment" => return None,
        "UndefinedDirective" if TOOL_DIRECTIVES.contains(&first) => return None,
        "UndefinedDefinition" if tool_type(first) => return None,
        // Names that start with `__` are for tools.
        "ReservedName" => return None,
        _ => {}
    }
    // Several lines of an editor in red say less than the name they are about.
    let narrow = whole.contains('\n') || matches!(name, "UndefinedField" | "MissingSubselection" | "RequiredArgument");
    if narrow {
        let quoted = problem.message.split(['"', '`']).skip(1).step_by(2).filter_map(|q| {
            let name = q.rsplit(['.', '@', '$']).next()?;
            words.iter().find(|(_, w)| *w == name).copied()
        });
        let at = match name {
            "MissingSubselection" | "RequiredArgument" => words.first().copied(),
            _ => quoted.min().or(words.first().copied()),
        };
        if let Some((at, word)) = at {
            let start = problem.span.start + at;
            problem.span = start..start + word.len();
        }
    }
    Some(problem)
}

/// One schema from several files, as the tools that load them make it: a type that is defined in two files has the
/// fields of both, and a root type can be made of extensions only.
fn schema_of(files: &[&Arc<File>]) -> (Valid<Schema>, Vec<(PathBuf, &'static str, Problem)>) {
    let mut first: HashMap<Name, &Path> = HashMap::new();
    let mut warnings = Vec::new();
    for file in files {
        for name in file.document.definitions.iter().filter_map(defined) {
            first.entry(name.clone()).or_insert(&file.path);
        }
    }
    let mut made: HashSet<Name> = HashSet::new();
    let mut builder = Schema::builder().ignore_builtin_redefinitions();
    let (mut definitions, mut extensions) = (Vec::new(), Vec::new());
    for file in files {
        let (mut own, mut more) = (Vec::new(), Vec::new());
        for definition in &file.document.definitions {
            match definition {
                Definition::OperationDefinition(_) | Definition::FragmentDefinition(_) => {}
                Definition::ObjectTypeExtension(e)
                    if !first.contains_key(&e.name)
                        && (root_type(&e.name) || e.directives.0.iter().any(|d| d.name == "key"))
                        && made.insert(e.name.clone()) =>
                {
                    let made = ast::ObjectTypeDefinition {
                        description: None,
                        name: e.name.clone(),
                        implements_interfaces: e.implements_interfaces.clone(),
                        directives: e.directives.clone(),
                        fields: e.fields.clone(),
                    };
                    own.push(Definition::ObjectTypeDefinition(e.same_location(made)));
                }
                _ => match defined(definition).filter(|n| first.get(*n).is_some_and(|p| *p != file.path.as_path())) {
                    Some(name) => {
                        if !root_type(name)
                            && let Some(at) = name.location()
                        {
                            let other = first[name].file_name().unwrap_or_default().to_string_lossy();
                            let message = format!("Type \"{name}\" is also defined in {other}.");
                            let problem = Problem::warning(at.offset()..at.end_offset(), message, "duplicate-type");
                            warnings.push((file.path.to_path_buf(), "duplicate", problem));
                        }
                        more.extend(addition(definition, files, &first));
                    }
                    None if defined(definition).is_some()
                        || matches!(
                            definition,
                            Definition::DirectiveDefinition(_) | Definition::SchemaDefinition(_)
                        ) =>
                    {
                        own.push(definition.clone());
                    }
                    None => more.push(definition.clone()),
                },
            }
        }
        let sources = &file.document.sources;
        definitions.push(ast::Document { sources: sources.clone(), definitions: own });
        extensions.push(ast::Document { sources: sources.clone(), definitions: more });
    }
    for document in definitions.iter().chain(&extensions) {
        builder = builder.add_ast(document);
    }
    let (schema, mut found) = match builder.build() {
        Ok(schema) => (schema, Vec::new()),
        Err(broken) => (broken.partial, problems(&broken.errors).collect()),
    };
    let schema = match schema.validate() {
        Ok(schema) => schema,
        Err(broken) => {
            found.extend(problems(&broken.errors));
            Valid::assume_valid(broken.partial)
        }
    };
    found.extend(warnings);
    (schema, found)
}

/// A second definition of a type as an extension of the first, with what that one doesn't have.
fn addition(definition: &Definition, files: &[&Arc<File>], first: &HashMap<Name, &Path>) -> Option<Definition> {
    let name = defined(definition)?;
    let file = files.iter().find(|f| f.path.as_path() == first[name])?;
    let original = file.document.definitions.iter().find(|d| defined(d) == Some(name))?;
    let fields = |old: &[Node<ast::FieldDefinition>], new: &[Node<ast::FieldDefinition>]| {
        new.iter().filter(|f| !old.iter().any(|o| o.name == f.name)).cloned().collect::<Vec<_>>()
    };
    let names = |old: &[Name], new: &[Name]| new.iter().filter(|n| !old.contains(n)).cloned().collect::<Vec<_>>();
    Some(match (original, definition) {
        (Definition::ObjectTypeDefinition(old), Definition::ObjectTypeDefinition(new)) => {
            Definition::ObjectTypeExtension(new.same_location(ast::ObjectTypeExtension {
                name: new.name.clone(),
                implements_interfaces: names(&old.implements_interfaces, &new.implements_interfaces),
                directives: Default::default(),
                fields: fields(&old.fields, &new.fields),
            }))
        }
        (Definition::InterfaceTypeDefinition(old), Definition::InterfaceTypeDefinition(new)) => {
            Definition::InterfaceTypeExtension(new.same_location(ast::InterfaceTypeExtension {
                name: new.name.clone(),
                implements_interfaces: names(&old.implements_interfaces, &new.implements_interfaces),
                directives: Default::default(),
                fields: fields(&old.fields, &new.fields),
            }))
        }
        (Definition::UnionTypeDefinition(old), Definition::UnionTypeDefinition(new)) => {
            Definition::UnionTypeExtension(new.same_location(ast::UnionTypeExtension {
                name: new.name.clone(),
                directives: Default::default(),
                members: names(&old.members, &new.members),
            }))
        }
        (Definition::EnumTypeDefinition(old), Definition::EnumTypeDefinition(new)) => {
            let more = new.values.iter().filter(|v| !old.values.iter().any(|o| o.value == v.value));
            Definition::EnumTypeExtension(new.same_location(ast::EnumTypeExtension {
                name: new.name.clone(),
                directives: Default::default(),
                values: more.cloned().collect(),
            }))
        }
        (Definition::InputObjectTypeDefinition(old), Definition::InputObjectTypeDefinition(new)) => {
            let more = new.fields.iter().filter(|f| !old.fields.iter().any(|o| o.name == f.name));
            Definition::InputObjectTypeExtension(new.same_location(ast::InputObjectTypeExtension {
                name: new.name.clone(),
                directives: Default::default(),
                fields: more.cloned().collect(),
            }))
        }
        _ => return None,
    })
}

/// The type a name in a list of expectations has to be.
pub fn accepts(kind: Kind, wanted: &super::walk::Expected) -> bool {
    use super::walk::Expected;
    match wanted {
        Expected::InputType => kind.is_input(),
        Expected::OutputType => kind.is_output(),
        Expected::Interface => kind == Kind::Interface,
        Expected::ObjectType => kind == Kind::Object,
        Expected::ExtendedType(wanted) => kind == *wanted,
        Expected::Condition { .. } => kind.is_composite(),
        _ => false,
    }
}
