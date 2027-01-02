//! Koin: from a place that asks for a dependency to its definitions, and from a definition to the places that ask for
//! it. The Kotlin files of a project are read once; after a change only the changed ones are read again.

use crate::Host;
use ide_command::command;
use ide_core::{IdeResult, IpcPath, Pos};
use ide_language::{
    KoinClass, KoinCreated, KoinDefinition, KoinFunction, KoinQualifier, KoinRequest, KoinScope, KoinUnit, KoinWanted,
    KoinWired, Syntax, is_test_source, kotlin_top_level,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::SystemTime;

mod missing;
pub use missing::KoinProblem;

/// A bigger file is generated.
const MAX_FILE_BYTES: u64 = 1 << 20;
/// Types that are known without an import.
const BUILT_IN: &[&str] = &["Boolean", "Int", "Long", "Double", "Float", "String", "List", "Set", "Map"];
/// What an annotated class is not found by.
const NOT_BOUND: &[&str] = &["Any", "KoinComponent", "KoinScopeComponent", "ViewModel", "AndroidViewModel"];

/// A definition or a place that asks for one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KoinPlace {
    pub path: IpcPath,
    pub pos: Pos,
    /// The text of that line.
    pub text: String,
}

/// A line with definitions or requests and what they lead to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KoinLink {
    pub line: u32,
    /// The line defines; else it asks.
    pub defines: bool,
    pub places: Vec<KoinPlace>,
}

struct File {
    path: PathBuf,
    test: bool,
    changed: Option<SystemTime>,
    len: u64,
    package: String,
    /// What it declares at its top level.
    names: Vec<String>,
    /// It has definitions or requests, maybe.
    koin: bool,
    /// Read at once in a file with Koin, in another one when a type is looked up there.
    unit: OnceLock<Option<KoinUnit>>,
}

type Files = Arc<Vec<Arc<File>>>;

/// The files as they were last read, and whether they still are.
type Cache = Mutex<HashMap<PathBuf, (Files, bool)>>;
static CACHE: LazyLock<Cache> = LazyLock::new(Default::default);
/// Bumped on every invalidation, so a scan that raced with a file change does not count as current.
static EPOCH: AtomicUsize = AtomicUsize::new(0);

/// Files that came, went or changed: the project is looked through again when a Kotlin file may be among them.
pub(crate) fn files_changed<'a>(root: &Path, changed: impl IntoIterator<Item = &'a PathBuf>) {
    // Without an extension it is a folder.
    let matters = |path: &PathBuf| path.extension().is_none_or(|e| e == "kt");
    if changed.into_iter().any(matters) {
        EPOCH.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut cache) = CACHE.lock()
            && let Some((_, current)) = cache.get_mut(root)
        {
            *current = false;
        }
    }
}

fn read(path: &Path) -> Option<String> {
    Some(std::fs::read_to_string(path).ok()?.replace("\r\n", "\n"))
}

impl File {
    fn of(syntax: &Syntax, path: &Path, root: &Path, text: &str) -> Self {
        let (package, names) = kotlin_top_level(text);
        let koin = text.contains("org.koin");
        let unit = OnceLock::new();
        if koin {
            let _ = unit.set(syntax.koin_unit(text));
        }
        let test = is_test_source(path.strip_prefix(root).unwrap_or(path));
        File { path: path.to_path_buf(), test, changed: None, len: 0, package, names, koin, unit }
    }

    fn unit(&self, syntax: &Syntax) -> Option<&KoinUnit> {
        self.unit.get_or_init(|| read(&self.path).and_then(|text| syntax.koin_unit(&text))).as_ref()
    }
}

/// The Kotlin files under `roots`, those of `known` that have not changed as they are there.
fn scan(syntax: &Syntax, roots: &[(PathBuf, Vec<String>)], known: &[Arc<File>]) -> Vec<Arc<File>> {
    let known: HashMap<&Path, &Arc<File>> = known.iter().map(|f| (f.path.as_path(), f)).collect();
    let found = Mutex::new(Vec::new());
    for (root, excludes) in roots {
        ide_vfs::walk_files(root, excludes, |path| {
            if path.extension().is_none_or(|e| e != "kt") {
                return;
            }
            let Ok(meta) = std::fs::metadata(path) else { return };
            if meta.len() > MAX_FILE_BYTES {
                return;
            }
            let changed = meta.modified().ok();
            let same = known.get(path).filter(|f| f.changed.is_some() && f.changed == changed && f.len == meta.len());
            let file = match same {
                Some(file) => (*file).clone(),
                None => {
                    let Some(text) = read(path) else { return };
                    Arc::new(File { changed, len: meta.len(), ..File::of(syntax, path, root, &text) })
                }
            };
            if let Ok(mut found) = found.lock() {
                found.push(file);
            }
        });
    }
    let mut found = found.into_inner().unwrap_or_default();
    // Those of tests last, where a module replaces definitions of the program.
    found.sort_by(|a, b| (a.test, &a.path).cmp(&(b.test, &b.path)));
    found.dedup_by(|a, b| a.path == b.path);
    found
}

/// The files with those of `unsaved` as they are in the editor.
fn as_open(syntax: &Syntax, files: &[Arc<File>], unsaved: Vec<(PathBuf, String)>) -> Vec<Arc<File>> {
    let mut files = files.to_vec();
    for (path, text) in unsaved {
        if let Some(file) = files.iter_mut().find(|f| f.path == path) {
            *file = Arc::new(File { test: file.test, ..File::of(syntax, &path, &path, &text) });
        }
    }
    files
}

/// The files and where the names of their top levels are.
struct Index<'a> {
    syntax: &'a Syntax,
    files: Vec<Arc<File>>,
    names: HashMap<String, Vec<usize>>,
}

enum Declared<'a> {
    Class(&'a KoinClass),
    Function(&'a KoinFunction),
}

impl<'a> Index<'a> {
    fn new(syntax: &'a Syntax, files: Vec<Arc<File>>) -> Self {
        let mut names: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, file) in files.iter().enumerate() {
            for name in &file.names {
                names.entry(name.clone()).or_default().push(i);
            }
        }
        Index { syntax, files, names }
    }

    fn declares(&self, package: &str, name: &str) -> bool {
        self.names.get(name).is_some_and(|files| files.iter().any(|&i| self.files[i].package == package))
    }

    /// The full names that `name` can have in `unit`, one unless it can't be told.
    fn names_of(&self, unit: &KoinUnit, within: &[String], name: &str) -> Vec<String> {
        let (first, rest) = name.split_once('.').map_or((name, ""), |(first, _)| (first, &name[first.len()..]));
        if !rest.is_empty() && first.starts_with(char::is_lowercase) {
            return vec![name.to_owned()];
        }
        let full = |package: &str, name: &str| {
            if package.is_empty() { name.to_owned() } else { format!("{package}.{name}") }
        };
        for depth in (1..=within.len()).rev() {
            let nested = format!("{}.{first}", within[..depth].join("."));
            if unit.classes.iter().any(|c| c.name == nested) {
                return vec![full(&unit.package, &nested) + rest];
            }
        }
        if let Some((_, path)) = unit.imports.iter().find(|(used, _)| used == first) {
            return vec![format!("{path}{rest}")];
        }
        if self.declares(&unit.package, first) {
            return vec![full(&unit.package, first) + rest];
        }
        if let Some(package) = unit.stars.iter().find(|package| self.declares(package, first)) {
            return vec![full(package, first) + rest];
        }
        if BUILT_IN.contains(&first) {
            return vec![format!("kotlin.{name}")];
        }
        unit.stars.iter().chain([&unit.package]).map(|package| full(package, first) + rest).collect()
    }

    /// The class or else function with one of the full `names`, and the file it is in.
    fn declared(&self, names: &[String]) -> Option<(&KoinUnit, Declared<'_>)> {
        names.iter().find_map(|name| {
            let parts: Vec<&str> = name.split('.').collect();
            (0..parts.len()).find_map(|at| {
                let (package, path) = (parts[..at].join("."), parts[at..].join("."));
                let files = self.names.get(parts[at])?.iter().map(|&i| &self.files[i]);
                let units: Vec<&KoinUnit> =
                    files.filter(|f| f.package == package).filter_map(|f| f.unit(self.syntax)).collect();
                let class = units.iter().find_map(|u| {
                    let class = u.classes.iter().find(|c| c.name == path)?;
                    Some((*u, Declared::Class(class)))
                });
                let function = || {
                    // Of overloads any may be meant.
                    let mut all = units.iter().flat_map(|u| u.functions.iter().map(move |f| (*u, f)));
                    let (unit, function) = all.find(|(_, f)| f.name == path)?;
                    all.all(|(_, f)| f.name != path).then_some((unit, Declared::Function(function)))
                };
                match class {
                    // An interface has no constructor: the function of its name is called.
                    Some((_, Declared::Class(c))) if c.interface => function().or(class),
                    Some(_) => class,
                    None => function(),
                }
            })
        })
    }

    /// The type a call of `name` makes.
    fn made(&self, unit: &KoinUnit, within: &[String], name: &str) -> Vec<String> {
        let names = self.names_of(unit, within, name);
        match self.declared(&names) {
            Some((there, Declared::Function(function))) => match &function.returns {
                Some(ty) if !function.type_parameters.contains(ty) => self.names_of(there, &[], ty),
                _ => Vec::new(),
            },
            Some(_) => names,
            // One of a library: its name tells whether it is a class.
            None if name.rsplit('.').next().is_some_and(|n| n.starts_with(char::is_uppercase)) => names,
            None => Vec::new(),
        }
    }

    /// The types a definition can be asked for by.
    fn types(&self, unit: &KoinUnit, definition: &KoinDefinition) -> Vec<Vec<String>> {
        let within = &definition.within;
        let mut types = vec![match &definition.created {
            KoinCreated::Type(name) => self.names_of(unit, within, name),
            KoinCreated::Called(name) => self.made(unit, within, name),
        }];
        types.extend(definition.binds.iter().map(|name| self.names_of(unit, within, name)));
        if definition.supertypes
            && let Some((_, Declared::Class(class))) = self.declared(&types[0])
        {
            for (name, called) in &class.supertypes {
                let names = self.names_of(unit, within, name);
                let bound = match self.declared(&names) {
                    Some((_, Declared::Class(c))) => c.interface || c.is_abstract,
                    _ => !called,
                };
                if bound && !NOT_BOUND.contains(&name.rsplit('.').next().unwrap_or(name)) {
                    types.push(names);
                }
            }
        }
        types
    }

    /// The type a request asks for; none when it can't be told.
    fn wanted(&self, unit: &KoinUnit, request: &KoinRequest) -> Vec<String> {
        let (callee, index, name, wrapped) = match &request.wanted {
            KoinWanted::Type(name) => return self.names_of(unit, &request.within, name),
            KoinWanted::Argument { callee, index, name, wrapped } => (callee, *index, name, *wrapped),
        };
        let Some((there, declared)) = self.declared(&self.names_of(unit, &request.within, callee)) else {
            return Vec::new();
        };
        let (parameters, generics, within) = match declared {
            // Which constructor is called takes the types of all arguments.
            Declared::Class(class) if class.constructors => return Vec::new(),
            Declared::Class(class) => {
                let within: Vec<String> = class.name.split('.').map(str::to_owned).collect();
                (&class.parameters, &class.type_parameters, within)
            }
            Declared::Function(function) => (&function.parameters, &function.type_parameters, Vec::new()),
        };
        let place = match name {
            Some(name) => parameters.iter().position(|p| p.name == *name),
            None => Some(index),
        };
        let Some(parameter) = place.and_then(|i| parameters.get(i)) else { return Vec::new() };
        if parameters.iter().take(place.unwrap_or(0) + 1).any(|p| p.vararg) {
            return Vec::new();
        }
        let ty = if wrapped { parameter.ty.argument.as_ref() } else { Some(&parameter.ty.name) };
        match ty {
            Some(ty) if !ty.is_empty() && !generics.contains(ty) => self.names_of(there, &within, ty),
            _ => Vec::new(),
        }
    }

    /// The parameters that Koin gives a constructor or function by itself, each with the names its type can have.
    fn parameters(
        &self,
        unit: &KoinUnit,
        within: &[String],
        wired: &KoinWired,
    ) -> Vec<(&ide_language::KoinParameter, Vec<String>)> {
        let Some((there, declared)) = self.declared(&self.names_of(unit, within, &wired.callee)) else {
            return Vec::new();
        };
        let (parameters, generics, within) = match declared {
            Declared::Class(class) if class.constructors || class.interface => return Vec::new(),
            Declared::Class(class) => {
                let within: Vec<String> = class.name.split('.').map(str::to_owned).collect();
                (&class.parameters, &class.type_parameters, within)
            }
            Declared::Function(function) => (&function.parameters, &function.type_parameters, Vec::new()),
        };
        let own = parameters.iter().filter(|p| !p.vararg && !p.ty.name.is_empty() && !generics.contains(&p.ty.name));
        own.map(|p| (p, self.names_of(there, &within, &p.ty.name))).collect()
    }

    /// Whether the definitions of one scope are in sight from the other: those of the root always are, and what can't
    /// be told may be.
    fn sees(&self, from: (&KoinUnit, &[String], &KoinScope), scope: (&KoinUnit, &[String], &KoinScope)) -> bool {
        match (from.2, scope.2) {
            (_, KoinScope::Root | KoinScope::Unknown) | (KoinScope::Unknown, _) => true,
            (KoinScope::Root, KoinScope::Of(_)) => false,
            (KoinScope::Of(KoinQualifier::Type(from_type)), KoinScope::Of(KoinQualifier::Type(own))) => {
                let asked = self.names_of(from.0, from.1, from_type);
                self.names_of(scope.0, scope.1, own).iter().any(|name| asked.contains(name))
            }
            (KoinScope::Of(from), KoinScope::Of(own)) => may_equal(Some(from), Some(own)),
        }
    }

    fn units(&self) -> impl Iterator<Item = (&File, &KoinUnit)> {
        self.files.iter().filter(|f| f.koin).filter_map(|f| Some((&**f, f.unit(self.syntax)?)))
    }
}

/// Whether a definition of the qualifier `defined` answers the request.
fn qualifies(request: &KoinRequest, definition: &KoinDefinition) -> bool {
    let unknown = |q: &Option<_>| matches!(q, Some(ide_language::KoinQualifier::Unknown));
    request.all
        || request.qualifier == definition.qualifier && !unknown(&request.qualifier) && !unknown(&definition.qualifier)
}

/// Whether two qualifiers can be the same one: a constant may have any value.
fn may_equal(a: Option<&KoinQualifier>, b: Option<&KoinQualifier>) -> bool {
    use KoinQualifier::{Constant, Name, Type, Unknown};
    let last = |name: &str| name.rsplit('.').next().unwrap_or_default().to_owned();
    match (a, b) {
        (None, None) => true,
        (None, Some(_)) | (Some(_), None) => false,
        (Some(Unknown | Constant(_)), _) | (_, Some(Unknown | Constant(_))) => true,
        (Some(Name(a)), Some(Name(b))) => a == b,
        (Some(Type(a)), Some(Type(b))) => last(a) == last(b),
        (Some(Name(_)), Some(Type(_))) | (Some(Type(_)), Some(Name(_))) => false,
    }
}

/// A definition and the file it is in.
struct Defined<'a> {
    file: &'a File,
    unit: &'a KoinUnit,
    definition: &'a KoinDefinition,
    types: Vec<Vec<String>>,
}

/// A request, or the definition whose constructor Koin gives a dependency by itself.
struct Asked<'a> {
    file: &'a File,
    unit: &'a KoinUnit,
    from: From<'a>,
}

#[derive(Clone, Copy)]
enum From<'a> {
    Request(&'a KoinRequest),
    Wired(&'a KoinDefinition),
}

impl<'a> Asked<'a> {
    fn sight(&self) -> (&'a KoinUnit, &'a [String], &'a KoinScope) {
        match self.from {
            From::Request(r) => (self.unit, &r.within, &r.scope),
            From::Wired(d) => (self.unit, &d.within, &d.scope),
        }
    }

    fn qualifies(&self, definition: &KoinDefinition) -> bool {
        match self.from {
            From::Request(request) => qualifies(request, definition),
            From::Wired(_) => definition.qualifier.is_none(),
        }
    }

    fn place(&self) -> KoinPlace {
        match self.from {
            From::Request(r) => place(self.file, r.at, &r.line),
            From::Wired(d) => place(self.file, d.at, &d.line),
        }
    }
}

/// The definitions and requests of the files, each type by its names, and where a name is asked for or defined.
struct Places<'a> {
    index: &'a Index<'a>,
    definitions: Vec<Defined<'a>>,
    requests: Vec<Asked<'a>>,
    defined: HashMap<String, Vec<usize>>,
    asked: HashMap<String, Vec<usize>>,
}

impl<'a> Places<'a> {
    fn of(index: &'a Index<'a>) -> Self {
        let (mut definitions, mut requests) = (Vec::new(), Vec::new());
        let (mut defined, mut asked): (HashMap<String, Vec<usize>>, HashMap<String, Vec<usize>>) = Default::default();
        for (file, unit) in index.units() {
            for definition in &unit.definitions {
                let types = index.types(unit, definition);
                types.iter().flatten().for_each(|n| defined.entry(n.clone()).or_default().push(definitions.len()));
                definitions.push(Defined { file, unit, definition, types });
                if let Some(wired) = &definition.wired {
                    let names = index.parameters(unit, &definition.within, wired);
                    let names = names.into_iter().flat_map(|(_, names)| names);
                    names.for_each(|n| asked.entry(n).or_default().push(requests.len()));
                    requests.push(Asked { file, unit, from: From::Wired(definition) });
                }
            }
            for request in &unit.requests {
                let wanted = index.wanted(unit, request);
                wanted.into_iter().for_each(|n| asked.entry(n).or_default().push(requests.len()));
                requests.push(Asked { file, unit, from: From::Request(request) });
            }
        }
        Places { index, definitions, requests, defined, asked }
    }

    /// What `names` lead to in `known`, in the order of the files.
    fn found<'n>(known: &HashMap<String, Vec<usize>>, names: impl Iterator<Item = &'n String>) -> Vec<usize> {
        let mut found: Vec<usize> = names.filter_map(|name| known.get(name)).flatten().copied().collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    fn sees(&self, asked: &Asked, defined: &Defined) -> bool {
        let Defined { unit, definition, .. } = defined;
        self.index.sees(asked.sight(), (unit, &definition.within, &definition.scope))
    }

    /// The definitions in the scopes the request looks in, or else those of other scopes.
    fn of_request(&self, unit: &KoinUnit, request: &KoinRequest, wanted: &[String]) -> Vec<KoinPlace> {
        let found = Self::found(&self.defined, wanted.iter()).into_iter().map(|i| &self.definitions[i]);
        let found: Vec<&Defined> = found.filter(|d| qualifies(request, d.definition)).collect();
        let from = (unit, request.within.as_slice(), &request.scope);
        let seen = |d: &&&Defined| self.index.sees(from, (d.unit, &d.definition.within, &d.definition.scope));
        let near: Vec<&Defined> = found.iter().filter(seen).copied().collect();
        let found = if near.is_empty() { found } else { near };
        found.into_iter().map(|d| place(d.file, d.definition.at, &d.definition.line)).collect()
    }

    fn of_definition(&self, unit: &KoinUnit, definition: &KoinDefinition, types: &[Vec<String>]) -> Vec<KoinPlace> {
        let found = Self::found(&self.asked, types.iter().flatten()).into_iter().map(|i| &self.requests[i]);
        let own = (unit, definition.within.as_slice(), &definition.scope);
        let found = found.filter(|a| a.qualifies(definition) && self.index.sees(a.sight(), own));
        found.map(Asked::place).collect()
    }
}

fn place(file: &File, pos: Pos, line: &str) -> KoinPlace {
    KoinPlace { path: file.path.clone().into(), pos, text: line.to_owned() }
}

/// The files with `own` in its place.
fn with_own(files: &[Arc<File>], own: &Arc<File>) -> Vec<Arc<File>> {
    let mut files: Vec<Arc<File>> = files.iter().filter(|f| f.path != own.path).cloned().collect();
    let place = files.partition_point(|f| (f.test, &f.path) < (own.test, &own.path));
    files.insert(place, own.clone());
    files
}

/// The other side of the request or definition around the byte `caret` of `path`, whose text is `text` now.
fn related(syntax: &Syntax, files: &[Arc<File>], root: &Path, path: &Path, text: &str, caret: usize) -> Vec<KoinPlace> {
    let own = Arc::new(File::of(syntax, path, root, text));
    let Some(unit) = own.unit(syntax) else { return Vec::new() };
    let request = unit.requests.iter().filter(|r| r.span.start <= caret && caret <= r.span.end);
    let request = request.min_by_key(|r| r.span.len());
    let definition = unit.definitions.iter().filter(|d| d.span.start <= caret && caret <= d.span.end);
    let definition = definition.min_by_key(|d| d.span.len());
    if request.is_none() && definition.is_none() {
        return Vec::new();
    }
    let index = Index::new(syntax, with_own(files, &own));
    let places = Places::of(&index);
    match (request, definition) {
        (Some(request), of) if of.is_none_or(|d| request.span.len() <= d.span.len()) => {
            places.of_request(unit, request, &index.wanted(unit, request))
        }
        (_, Some(definition)) => places.of_definition(unit, definition, &index.types(unit, definition)),
        _ => Vec::new(),
    }
}

/// The lines of `path` that define or ask for something with a known other side. A definition on a line that asks for
/// what it is made of goes first, as it stands first.
fn links(syntax: &Syntax, files: &[Arc<File>], root: &Path, path: &Path, text: &str) -> Vec<KoinLink> {
    let own = Arc::new(File::of(syntax, path, root, text));
    let Some(unit) = own.unit(syntax).filter(|u| !u.definitions.is_empty() || !u.requests.is_empty()) else {
        return Vec::new();
    };
    let index = Index::new(syntax, with_own(files, &own));
    let places = Places::of(&index);
    let defined = unit.definitions.iter().map(|d| KoinLink {
        line: d.at.line,
        defines: true,
        places: places.of_definition(unit, d, &index.types(unit, d)),
    });
    // What a definition is made of has its icon only where nothing else has one.
    let taken: Vec<u32> = unit.definitions.iter().map(|d| d.at.line).collect();
    let asked = unit.requests.iter().filter(|r| !taken.contains(&r.at.line)).map(|r| KoinLink {
        line: r.at.line,
        defines: false,
        places: places.of_request(unit, r, &index.wanted(unit, r)),
    });
    let mut found: Vec<KoinLink> = Vec::new();
    for link in defined.chain(asked).filter(|l| !l.places.is_empty()) {
        // Several on a line have one icon that leads to all.
        match found.iter_mut().find(|l| l.line == link.line) {
            Some(known) => {
                let new: Vec<_> = link.places.into_iter().filter(|p| !known.places.contains(p)).collect();
                known.places.extend(new);
            }
            None => found.push(link),
        }
    }
    found.sort_by_key(|l| l.line);
    found
}

/// The definitions of the dependency asked for at `at` in the Kotlin file `path`, those of tests last; on a definition
/// the places that ask for it.
#[command(trust = trusted)]
pub async fn koin_related(
    host: &Host,
    window: &str,
    path: IpcPath,
    text: String,
    at: Pos,
) -> IdeResult<Vec<KoinPlace>> {
    let found = in_project(host, window, path, text, move |syntax, files, root, path, text| {
        let caret = ide_text::Document::new(text).pos_to_byte(at);
        related(syntax, files, root, path, text, caret)
    });
    found.await
}

/// The lines of the Kotlin file `path` with Koin definitions and requests whose other side is in the project.
#[command(trust = trusted)]
pub async fn koin_links(host: &Host, window: &str, path: IpcPath, text: String) -> IdeResult<Vec<KoinLink>> {
    in_project(host, window, path, text, links).await
}

/// The dependencies that the Kotlin file `path` asks Koin for and no module defines.
#[command(trust = trusted)]
pub async fn koin_problems(host: &Host, window: &str, path: IpcPath, text: String) -> IdeResult<Vec<KoinProblem>> {
    in_project(host, window, path, text, missing::problems).await
}

/// Runs `find` on the Kotlin files of the project as they are in the editor, with the root and the text of `path`.
async fn in_project<T: Send + 'static>(
    host: &Host,
    window: &str,
    path: IpcPath,
    text: String,
    find: impl FnOnce(&Syntax, &[Arc<File>], &Path, &Path, &str) -> Vec<T> + Send + 'static,
) -> IdeResult<Vec<T>> {
    if !text.contains("org.koin") {
        return Ok(Vec::new());
    }
    let project = host.project(window)?;
    let syntax = host.syntax();
    host.blocking(move || {
        let root = project.root.clone();
        let known = CACHE.lock().ok().and_then(|c| c.get(&root).cloned());
        let files = match known {
            Some((files, true)) => files,
            known => {
                let epoch = EPOCH.load(Ordering::SeqCst);
                let roots = std::iter::once(root.clone()).chain(project.content_roots());
                let roots: Vec<_> = roots.map(|r| (r.clone(), project.search_excludes_in(&r))).collect();
                let known = known.map(|(files, _)| files).unwrap_or_default();
                let files: Files = Arc::new(scan(&syntax, &roots, &known));
                if let Ok(mut cache) = CACHE.lock() {
                    let current = EPOCH.load(Ordering::SeqCst) == epoch;
                    cache.insert(root.clone(), (files.clone(), current));
                }
                files
            }
        };
        let unsaved = project.documents.unsaved_texts(|p| p.extension().is_some_and(|e| e == "kt"));
        let files = as_open(&syntax, &files, unsaved);
        let text = text.replace("\r\n", "\n");
        let roots = std::iter::once(root).chain(project.content_roots());
        let root = roots.filter(|r| path.0.starts_with(r)).max_by_key(|r| r.components().count()).unwrap_or_default();
        Ok(find(&syntax, &files, &root, &path.0, &text))
    })
    .await
}

ide_command::domain!(koin: koin_related, koin_links, koin_problems);

#[cfg(test)]
#[path = "koin_tests.rs"]
mod tests;
