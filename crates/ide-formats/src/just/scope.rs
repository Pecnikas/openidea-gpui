//! The files a justfile is made of: what it imports counts as written in it, a `mod` is a justfile of its own.

use super::Disk;
use super::parser::{File, Import, Module, Name, parse};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

/// Files read for one question: more are not looked at.
const MAX_FILES: usize = 100;
/// Folders that a pattern looks into.
const MAX_LISTED: usize = 200;
/// Folders above a file in which its justfile is looked for.
const MAX_FOLDERS: usize = 6;

#[derive(Debug)]
pub struct Source {
    pub path: PathBuf,
    pub text: String,
    pub file: File,
}

/// The files just reads, each parsed once.
pub struct Sources<'a> {
    disk: &'a Disk<'a>,
    parsed: RefCell<HashMap<PathBuf, Option<Rc<Source>>>>,
}

/// A justfile with its imports, itself first.
#[derive(Clone)]
pub struct Scope {
    pub files: Vec<Rc<Source>>,
    /// Names can come from elsewhere: an import isn't found or known, or the file is a part of an unknown justfile.
    pub open: bool,
}

/// Where a `mod` leads.
pub enum Target {
    File(Rc<Source>),
    /// Several files could be meant; their names.
    Ambiguous(Vec<String>),
    /// Named by an expression this doesn't evaluate.
    Unknown,
    Missing,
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

pub fn beside(file: &Path, relative: &str) -> PathBuf {
    if let Some(rest) = relative.strip_prefix("~/")
        && let Some(home) = std::env::home_dir()
    {
        return clean(&home.join(rest));
    }
    clean(&file.parent().unwrap_or(Path::new("")).join(relative))
}

/// The names just looks for in a folder, in the spellings people use.
const JUSTFILES: [&str; 4] = ["justfile", "Justfile", "JUSTFILE", ".justfile"];

/// Whether just runs the file by itself, so that everything it names has to be in it.
fn is_root(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_ascii_lowercase();
    matches!(name.as_str(), "justfile" | ".justfile" | "mod.just")
}

impl<'a> Sources<'a> {
    /// Files come from `disk`, `path` itself is `text`.
    pub fn new(path: &Path, text: &str, disk: &'a Disk<'a>) -> (Self, Rc<Source>) {
        let path = clean(path);
        let source = Rc::new(Source { path: path.clone(), text: text.to_owned(), file: parse(text) });
        let parsed = RefCell::new(HashMap::from([(path, Some(source.clone()))]));
        (Self { disk, parsed }, source)
    }

    pub fn get(&self, path: &Path) -> Option<Rc<Source>> {
        if let Some(known) = self.parsed.borrow().get(path) {
            return known.clone();
        }
        if self.parsed.borrow().values().flatten().count() >= MAX_FILES {
            return None;
        }
        let source = (self.disk.read)(path).map(|text| {
            let file = parse(&text);
            Rc::new(Source { path: path.to_owned(), text, file })
        });
        self.parsed.borrow_mut().insert(path.to_owned(), source.clone());
        source
    }

    /// The justfile whose first file is `root`.
    pub fn scope(&self, root: Rc<Source>) -> Scope {
        let mut scope = Scope { files: vec![root], open: false };
        let mut at = 0;
        while let Some(source) = scope.files.get(at).cloned() {
            at += 1;
            for import in &source.file.imports {
                let (found, all) = self.imported(&source, import);
                scope.open |= !all && (!import.optional || import.path.is_none());
                for file in found {
                    if scope.files.iter().all(|f| f.path != file.path) {
                        scope.files.push(file);
                    }
                }
            }
        }
        scope
    }

    /// The files that `import` of the file `from` names, and whether these are all.
    pub fn imported(&self, from: &Source, import: &Import) -> (Vec<Rc<Source>>, bool) {
        let Some(path) = &import.path else { return (Vec::new(), false) };
        let path = beside(&from.path, path);
        let paths = if import.glob { self.matching(&path) } else { vec![path] };
        let found: Vec<_> = paths.iter().filter_map(|path| self.get(path)).collect();
        let all = !paths.is_empty() && found.len() == paths.len();
        (found, all)
    }

    /// The files a pattern stands for, by name: `*`, `?` and `[…]` within a name, `**` for folders at any depth.
    fn matching(&self, pattern: &Path) -> Vec<PathBuf> {
        let mut left = MAX_LISTED;
        let mut names = |folder: &Path| {
            left = left.saturating_sub(1);
            if left == 0 { Vec::new() } else { (self.disk.list)(folder) }
        };
        let mut found = vec![PathBuf::new()];
        let mut parts = pattern.components().peekable();
        while let Some(part) = parts.next() {
            let text = part.as_os_str().to_string_lossy();
            if !matches!(part, Component::Normal(_)) || !text.contains(['*', '?', '[']) {
                found.iter_mut().for_each(|path| path.push(part));
                continue;
            }
            if text == "**" {
                let mut at = 0;
                while let Some(folder) = found.get(at).cloned() {
                    at += 1;
                    let inner = names(&folder);
                    found.extend(inner.iter().filter_map(|n| n.strip_suffix('/')).map(|n| folder.join(n)));
                }
                continue;
            }
            // Braces are no pattern to just.
            let text = text.replace('{', "[{]").replace('}', "[}]");
            let Ok(glob) = globset::Glob::new(&text) else { return Vec::new() };
            let (glob, last) = (glob.compile_matcher(), parts.peek().is_none());
            let fits = |name: &String| {
                let folder = name.strip_suffix('/');
                (folder.is_some() != last && glob.is_match(folder.unwrap_or(name)))
                    .then(|| folder.unwrap_or(name).to_owned())
            };
            found = found
                .iter()
                .flat_map(|folder| names(folder).iter().filter_map(fits).map(|n| folder.join(n)).collect::<Vec<_>>())
                .collect();
        }
        found
    }

    pub fn module(&self, from: &Source, module: &Module) -> Target {
        let mut candidates = Vec::new();
        let folder = match &module.path {
            Some((_, None)) => return Target::Unknown,
            Some((_, Some(path))) => {
                if let Some(file) = self.get(&beside(&from.path, path)) {
                    return Target::File(file);
                }
                path.clone()
            }
            None => {
                candidates.push(format!("{}.just", module.name.text));
                module.name.text.clone()
            }
        };
        candidates.push(format!("{folder}/mod.just"));
        let mut found: Vec<(String, Rc<Source>)> = Vec::new();
        for name in candidates {
            found.extend(self.get(&beside(&from.path, &name)).map(|file| (name, file)));
        }
        // On a disk that ignores case the spellings are one file.
        let named = JUSTFILES.iter().map(|name| format!("{folder}/{name}"));
        found.extend(named.filter_map(|n| self.get(&beside(&from.path, &n)).map(|file| (n, file))).next());
        match found.len() {
            0 => Target::Missing,
            1 => Target::File(found.remove(0).1),
            _ => Target::Ambiguous(found.into_iter().map(|(name, _)| name).collect()),
        }
    }

    /// The justfile the open file belongs to: its own, or the one that imports it, looked for in the folders above it
    /// up to `project`.
    pub fn around(&self, source: &Rc<Source>, project: Option<&Path>) -> Scope {
        if is_root(&source.path) {
            return self.scope(source.clone());
        }
        for folder in source.path.ancestors().skip(1) {
            for name in JUSTFILES {
                if let Some(root) = self.get(&folder.join(name))
                    && let Some((scope, _)) = self.containing(root, &source.path, &mut Vec::new())
                {
                    return scope;
                }
            }
            if project.is_none_or(|p| !folder.starts_with(p) || folder == p) {
                break;
            }
        }
        Scope { open: true, ..self.scope(source.clone()) }
    }

    /// The justfile that a part of one belongs to, with the modules on the way: `ci::deep::`.
    pub fn owner(&self, source: &Rc<Source>) -> Option<(PathBuf, String)> {
        source.path.ancestors().skip(1).take(MAX_FOLDERS).find_map(|folder| {
            JUSTFILES.iter().map(|name| folder.join(name)).filter(|path| *path != source.path).find_map(|path| {
                let (_, modules) = self.containing(self.get(&path)?, &source.path, &mut Vec::new())?;
                Some((path, modules))
            })
        })
    }

    /// The justfile or module of `root` that has the file `path`, and the way to it.
    fn containing(&self, root: Rc<Source>, path: &Path, seen: &mut Vec<PathBuf>) -> Option<(Scope, String)> {
        if seen.contains(&root.path) {
            return None;
        }
        seen.push(root.path.clone());
        let scope = self.scope(root);
        if scope.files.iter().any(|f| f.path == path) {
            return Some((scope, String::new()));
        }
        let modules = scope.files.iter().flat_map(|f| f.file.modules.iter().map(move |m| (f, m)));
        modules
            .filter_map(|(from, module)| match self.module(from, module) {
                Target::File(file) => {
                    let (scope, way) = self.containing(file, path, seen)?;
                    Some((scope, format!("{}::{way}", module.name.text)))
                }
                _ => None,
            })
            .next()
    }

    /// The scope a path of modules leads to; `Err` with the first name that isn't one, `Ok(None)` when it can't be known.
    pub fn inside<'n>(&self, scope: &Scope, path: &'n [Name]) -> Result<Option<Scope>, &'n Name> {
        let mut scope = scope.clone();
        for name in path {
            let modules = scope.files.iter().flat_map(|f| f.file.modules.iter().map(move |m| (f, m)));
            let mut named = modules.filter(|(_, m)| m.name.text == name.text).peekable();
            if named.peek().is_none() {
                return if scope.open { Ok(None) } else { Err(name) };
            }
            let file = named.find_map(|(from, module)| match self.module(from, module) {
                Target::File(file) => Some(file),
                _ => None,
            });
            let Some(file) = file else { return Ok(None) };
            scope = self.scope(file);
        }
        Ok(Some(scope))
    }
}
