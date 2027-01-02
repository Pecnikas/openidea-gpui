//! Where the names, folders and files in a manifest lead: Go to Declaration, usages and the names that are not there.
//! Everything is read from files of the project and its installed packages; nothing is run.

use super::Manifest;
use super::scan::{self, At, Kind};
use crate::names::Names;
use crate::suggest::closest;
use crate::support::Target;
use crate::value::Span;
use crate::{Context, File, Format, Problem};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// A key or a value, kept.
struct Leaf {
    path: Vec<String>,
    kind: Kind,
    span: Span,
}

impl Leaf {
    fn at(&self) -> At<'_> {
        At { path: &self.path, kind: self.kind, span: self.span.clone() }
    }

    fn is(&self, way: &[&str]) -> bool {
        self.at().is(way)
    }

    fn any(&self, ways: &[&[&str]]) -> bool {
        ways.iter().any(|way| self.is(way))
    }
}

fn leaves(format: Format, text: &str) -> Vec<Leaf> {
    let mut out = Vec::new();
    let mut add = |at: At<'_>| out.push(Leaf { path: at.path.to_vec(), kind: at.kind, span: at.span });
    match format {
        Format::Toml => scan::toml(text, &mut add),
        _ => scan::json(text, &mut add),
    }
    out
}

/// Of a file whose format is the one its name promises.
fn manifest(file: File<'_>) -> Option<Manifest> {
    let found = Manifest::of(file.path)?;
    let fits = match found {
        Manifest::PackageJson => file.format == Format::Json,
        Manifest::Cargo | Manifest::Pyproject | Manifest::Catalog => file.format == Format::Toml,
        _ => false,
    };
    fits.then_some(found)
}

fn is_tsconfig(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    ["tsconfig", "jsconfig"].iter().any(|stem| {
        name.strip_prefix(stem).is_some_and(|rest| rest == ".json" || rest.starts_with('.') && rest.ends_with(".json"))
    })
}

fn clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => _ = out.pop(),
            part => out.push(part),
        }
    }
    out
}

fn beside(file: &Path, name: &str) -> PathBuf {
    clean(&file.parent().unwrap_or(Path::new("")).join(name))
}

fn start_of(context: &Context<'_>, path: PathBuf) -> Option<Target> {
    let text = (context.read)(&path)?;
    Some(Target { file: Some((path, text.into())), span: 0..0 })
}

/// The key that the way `way` leads to.
fn key<'l>(all: &'l [Leaf], way: &[&str]) -> Option<&'l Leaf> {
    all.iter().find(|leaf| leaf.kind == Kind::Key && leaf.is(way))
}

fn in_file(span: &Span) -> Target {
    Target { file: None, span: span.clone() }
}

/// The folders from that of `path` up to the project's.
fn folders<'p>(path: &'p Path, context: &Context<'p>) -> impl Iterator<Item = &'p Path> {
    let root = context.root;
    path.ancestors().skip(1).take_while(move |dir| root.is_none_or(|root| dir.starts_with(root)))
}

const NPM_DEPENDENCIES: &[&[&str]] =
    &[&["dependencies", "*"], &["devDependencies", "*"], &["peerDependencies", "*"], &["optionalDependencies", "*"]];

pub(crate) fn definition(file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Target> {
    let tsconfig = matches!(file.format, Format::Json | Format::Jsonc) && is_tsconfig(file.path);
    let found = manifest(file);
    if found.is_none() && !tsconfig {
        return Vec::new();
    }
    let all = leaves(file.format, file.text);
    let Some(here) = all.iter().find(|leaf| leaf.span.start <= offset && offset <= leaf.span.end) else {
        return Vec::new();
    };
    let value = &file.text[here.span.clone()];
    let one = match found {
        Some(Manifest::PackageJson) => npm(file, here, value, context),
        Some(Manifest::Cargo) => cargo(file, &all, here, value, context),
        Some(Manifest::Pyproject) => pyproject(file, &all, here, value, context),
        // On a declaration, as elsewhere: its usages, which are in the build scripts.
        Some(Manifest::Catalog) if here.kind == Kind::Key => return references(file, offset, context),
        Some(Manifest::Catalog) => catalog(&all, here, value).map(|leaf| in_file(&leaf.span)),
        _ => of_tsconfig(file, here, value, context),
    };
    one.into_iter().collect()
}

/// An installed package: its own manifest, in the nearest `node_modules` that has it.
fn installed(path: &Path, name: &str, context: &Context<'_>) -> Option<Target> {
    folders(path, context).find_map(|dir| start_of(context, dir.join("node_modules").join(name).join("package.json")))
}

fn npm(file: File<'_>, here: &Leaf, value: &str, context: &Context<'_>) -> Option<Target> {
    if here.any(NPM_DEPENDENCIES) {
        let local = ["file:", "link:", "portal:"].iter().find_map(|protocol| value.strip_prefix(protocol));
        return match local.filter(|_| here.kind == Kind::String) {
            Some(folder) => start_of(context, beside(file.path, folder).join("package.json")),
            None => installed(file.path, &here.path[1], context),
        };
    }
    let entry = ["main", "module", "browser", "types", "typings", "bin", "exports", "imports"];
    let leads = here.kind == Kind::String
        && here.path.first().is_some_and(|key| entry.contains(&key.as_str()))
        && !value.contains('*');
    leads.then(|| start_of(context, beside(file.path, value)))?
}

fn of_tsconfig(file: File<'_>, here: &Leaf, value: &str, context: &Context<'_>) -> Option<Target> {
    if here.kind != Kind::String || value.contains('*') {
        return None;
    }
    let base = beside(file.path, value);
    if here.any(&[&["files", "[]"], &["compilerOptions", "paths", "*", "[]"]]) {
        let endings = ["", ".ts", ".tsx", ".d.ts", ".js", "/index.ts", "/index.tsx"];
        return endings.iter().find_map(|end| start_of(context, with_ending(&base, end)));
    }
    let extends = here.any(&[&["extends"], &["extends", "[]"]]);
    if extends && !value.starts_with('.') {
        let packages = folders(file.path, context).map(|dir| dir.join("node_modules").join(value));
        return packages.flat_map(configs).find_map(|path| start_of(context, path));
    }
    (extends || here.is(&["references", "[]", "path"]))
        .then(|| configs(base).into_iter().find_map(|path| start_of(context, path)))?
}

fn with_ending(path: &Path, ending: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(ending);
    name.into()
}

/// The files a reference to a TypeScript configuration can mean.
fn configs(path: PathBuf) -> [PathBuf; 3] {
    [path.clone(), with_ending(&path, ".json"), path.join("tsconfig.json")]
}

/// The tables of Cargo's dependencies, each with the package's key after it.
const CARGO_DEPENDENCIES: &[&[&str]] = &[
    &["dependencies", "*"],
    &["dev-dependencies", "*"],
    &["build-dependencies", "*"],
    &["target", "*", "dependencies", "*"],
    &["target", "*", "dev-dependencies", "*"],
    &["target", "*", "build-dependencies", "*"],
];

fn cargo_dependency<'l>(all: &'l [Leaf], name: &str) -> Option<&'l Leaf> {
    all.iter().find(|leaf| {
        leaf.kind == Kind::Key && leaf.any(CARGO_DEPENDENCIES) && leaf.path.last().is_some_and(|key| key == name)
    })
}

/// The feature or the dependency that an entry of `[features]` names.
fn feature<'l>(all: &'l [Leaf], value: &str) -> Option<&'l Leaf> {
    if let Some(name) = value.strip_prefix("dep:") {
        return cargo_dependency(all, name);
    }
    match value.split_once('/') {
        Some((package, _)) => cargo_dependency(all, package.trim_end_matches('?')),
        // An optional dependency is a feature of its name.
        None => key(all, &["features", value]).or_else(|| cargo_dependency(all, value)),
    }
}

fn cargo(file: File<'_>, all: &[Leaf], here: &Leaf, value: &str, context: &Context<'_>) -> Option<Target> {
    if here.kind == Kind::String && here.is(&["features", "*", "[]"]) {
        return feature(all, value).map(|leaf| in_file(&leaf.span));
    }
    let folder = here.kind == Kind::String && here.path.last().is_some_and(|key| key == "path");
    if folder {
        let path = beside(file.path, value);
        // That of a target is a source file.
        return start_of(context, path.join("Cargo.toml")).or_else(|| start_of(context, path));
    }
    if here.kind == Kind::String && here.is(&["workspace", "members", "[]"]) && !value.contains('*') {
        return start_of(context, beside(file.path, value).join("Cargo.toml"));
    }
    // `log.workspace = true`, on the name or on the word.
    let (name, way) = match here.path.split_last() {
        Some((last, rest)) if last == "workspace" && rest.len() > 1 => (rest.last()?, rest),
        _ if here.kind == Kind::Key && here.any(CARGO_DEPENDENCIES) => (here.path.last()?, &here.path[..]),
        _ => return None,
    };
    let inherits = all.iter().any(|leaf| {
        leaf.kind == Kind::Key
            && leaf.path.len() == way.len() + 1
            && leaf.path.starts_with(way)
            && leaf.path[way.len()] == "workspace"
    });
    if !inherits {
        return None;
    }
    folders(file.path, context).find_map(|dir| {
        let path = dir.join("Cargo.toml");
        let text = (context.read)(&path)?;
        let declared = leaves(Format::Toml, &text);
        let span = key(&declared, &["workspace", "dependencies", name])?.span.clone();
        Some(Target { file: Some((path, text.into())), span })
    })
}

fn pyproject(file: File<'_>, all: &[Leaf], here: &Leaf, value: &str, context: &Context<'_>) -> Option<Target> {
    if here.kind != Kind::String {
        return None;
    }
    if here.any(&[&["project", "scripts", "*"], &["project", "gui-scripts", "*"], &["tool", "poetry", "scripts", "*"]])
    {
        return entry_point(file.path, value, context);
    }
    if here.is(&["dependency-groups", "*", "[]", "include-group"]) {
        return key(all, &["dependency-groups", value]).map(|leaf| in_file(&leaf.span));
    }
    if here.path.last().is_some_and(|key| key == "path") {
        return start_of(context, beside(file.path, value).join("pyproject.toml"));
    }
    let files = [&["project", "readme"][..], &["project", "readme", "file"], &["project", "license", "file"]];
    here.any(&files).then(|| start_of(context, beside(file.path, value)))?
}

/// The function that `shop.cli:main` names, in the project's folder or its `src`.
pub fn entry_point(manifest: &Path, value: &str, context: &Context<'_>) -> Option<Target> {
    let value = value.split('[').next()?.trim();
    let (module, function) = value.split_once(':').unwrap_or((value, ""));
    if module.is_empty() || !module.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.') {
        return None;
    }
    let inside = module.replace('.', "/");
    let places = ["src/", "", "lib/"]
        .into_iter()
        .flat_map(|folder| [format!("{folder}{inside}.py"), format!("{folder}{inside}/__init__.py")]);
    let (path, text) = places.map(|name| beside(manifest, &name)).find_map(|p| (context.read)(&p).map(|t| (p, t)))?;
    let first = function.split('.').next().unwrap_or_default();
    let mut at = 0;
    let span = text.split_inclusive('\n').find_map(|line| {
        let start = at;
        at += line.len();
        let rest = ["async def ", "def ", "class "].iter().find_map(|word| line.strip_prefix(word));
        let (rest, lead) = rest.map_or((line, 0), |rest| (rest, line.len() - rest.len()));
        let named = rest.strip_prefix(first)?;
        let declares =
            if lead > 0 { named.starts_with(['(', ':', ' ', '[']) } else { named.trim_start().starts_with('=') };
        (!first.is_empty() && declares).then(|| start + lead..start + lead + first.len())
    });
    Some(Target { file: Some((path, text.into())), span: span.unwrap_or(0..0) })
}

/// What a reference in a version catalog names.
fn catalog<'l>(all: &'l [Leaf], here: &Leaf, value: &str) -> Option<&'l Leaf> {
    if here.kind != Kind::String {
        return None;
    }
    if here.any(CATALOG_VERSIONS) {
        return key(all, &["versions", value]);
    }
    // `-`, `_` and `.` are the same in an alias.
    let plain = |name: &str| name.replace(['_', '.'], "-");
    here.is(&["bundles", "*", "[]"]).then(|| {
        all.iter()
            .find(|leaf| leaf.kind == Kind::Key && leaf.is(&["libraries", "*"]) && plain(&leaf.path[1]) == plain(value))
    })?
}

const CATALOG_VERSIONS: &[&[&str]] = &[&["libraries", "*", "version", "ref"], &["plugins", "*", "version", "ref"]];

/// The names a manifest declares and uses itself: Cargo's features, and the versions and libraries of a catalog.
pub(crate) fn names(file: File<'_>) -> Vec<Names> {
    let Some(found @ (Manifest::Cargo | Manifest::Catalog)) = manifest(file) else { return Vec::new() };
    let all = leaves(file.format, file.text);
    let (declares, kind): (&[&[&str]], _) = match found {
        Manifest::Cargo => (&[&["features", "*"]], "feature"),
        _ => (&[&["versions", "*"], &["libraries", "*"]], "alias"),
    };
    let used = |declared: &Leaf| {
        let uses = all.iter().filter(|leaf| {
            let value = &file.text[leaf.span.clone()];
            leaf.kind == Kind::String
                && match found {
                    Manifest::Cargo => {
                        leaf.is(&["features", "*", "[]"])
                            && !value.contains([':', '/'])
                            && feature(&all, value).is_some_and(|to| to.span == declared.span)
                    }
                    _ => catalog(&all, leaf, value).is_some_and(|to| to.span == declared.span),
                }
        });
        uses.map(|leaf| leaf.span.clone()).collect()
    };
    let keys = all.iter().filter(|leaf| leaf.kind == Kind::Key && leaf.any(declares));
    keys.map(|leaf| Names {
        name: leaf.path.last().cloned().unwrap_or_default(),
        kind,
        declared: vec![leaf.span.clone()],
        used: used(leaf),
    })
    .collect()
}

/// References to what the manifest does not declare.
pub(crate) fn check(file: File<'_>) -> Vec<Problem> {
    let Some(found @ (Manifest::Cargo | Manifest::Catalog)) = manifest(file) else { return Vec::new() };
    let all = leaves(file.format, file.text);
    let mut problems = Vec::new();
    for leaf in all.iter().filter(|leaf| leaf.kind == Kind::String) {
        let value = &file.text[leaf.span.clone()];
        let (what, way, ok): (_, &[&str], _) = if found == Manifest::Cargo {
            if !leaf.is(&["features", "*", "[]"]) {
                continue;
            }
            let what = if value.contains([':', '/']) { "dependency" } else { "feature" };
            (what, &["features", "*"], feature(&all, value).is_some())
        } else if leaf.any(CATALOG_VERSIONS) {
            ("version", &["versions", "*"], catalog(&all, leaf, value).is_some())
        } else if leaf.is(&["bundles", "*", "[]"]) {
            ("library", &["libraries", "*"], catalog(&all, leaf, value).is_some())
        } else {
            continue;
        };
        if ok || value.is_empty() {
            continue;
        }
        let name = value.trim_start_matches("dep:").split('/').next().unwrap_or(value).trim_end_matches('?');
        let known = all.iter().filter(|leaf| {
            leaf.kind == Kind::Key && if what == "dependency" { leaf.any(CARGO_DEPENDENCIES) } else { leaf.is(way) }
        });
        let hint = closest(name, known.filter_map(|leaf| leaf.path.last()).map(String::as_str));
        let hint = hint.map(|meant| format!(" Did you mean {meant}?")).unwrap_or_default();
        let message = format!("There is no {what} {name} in this file.{hint}");
        problems.push(Problem::error(leaf.span.clone(), message, "unresolved-reference"));
    }
    problems
}

/// The usages of an alias of a catalog, in the catalog and in the build scripts.
pub(crate) fn references(file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Target> {
    if manifest(file) != Some(Manifest::Catalog) {
        return Vec::new();
    }
    let all = leaves(file.format, file.text);
    let on = all.iter().find(|leaf| leaf.span.start <= offset && offset <= leaf.span.end);
    let declared = on.and_then(|leaf| match leaf.kind {
        Kind::Key => Some(leaf),
        _ => catalog(&all, leaf, &file.text[leaf.span.clone()]),
    });
    let Some([table, alias]) = declared.map(|leaf| &leaf.path[..]) else { return Vec::new() };
    let section = match table.as_str() {
        "libraries" => "",
        "versions" | "bundles" | "plugins" => table,
        _ => return Vec::new(),
    };
    let name = file.path.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".versions.toml"));
    let way = [name.unwrap_or("libs"), section, &alias.replace(['-', '_'], ".")];
    let accessor = way.iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join(".");
    let own = names(file).into_iter().filter(|names| declared.is_some_and(|leaf| names.declared[0] == leaf.span));
    let mut out: Vec<Target> = own.flat_map(|names| names.used).map(|span| in_file(&span)).collect();
    let scripts =
        (context.files)(&|path| matches!(Manifest::of(path), Some(Manifest::GradleKotlin | Manifest::GradleGroovy)));
    for path in scripts {
        if (context.cancelled)() {
            break;
        }
        let Some(text) = (context.read)(&path) else { continue };
        let text: Arc<str> = text.into();
        for span in accessors(&text, &accessor) {
            out.push(Target { file: Some((path.clone(), text.clone())), span });
        }
    }
    out
}

/// Where `accessor` stands in a script, and not one that goes on: `libs.ktor` is not in `libs.ktor.client`.
fn accessors(text: &str, accessor: &str) -> Vec<Span> {
    let part = |c: char| c.is_alphanumeric() || c == '_';
    let found = text.match_indices(accessor).filter(|(at, _)| {
        let after = &text[at + accessor.len()..];
        let member = after.strip_prefix('.').map(|rest| &rest[..rest.find(|c| !part(c)).unwrap_or(rest.len())]);
        let ends = !after.starts_with(part) && member.is_none_or(|m| matches!(m, "" | "get" | "asProvider" | "orNull"));
        ends && !text[..*at].ends_with(|c: char| part(c) || c == '.')
    });
    found.map(|(at, _)| at..at + accessor.len()).collect()
}

/// go.sum leads to the line of go.mod that asks for the module.
pub struct GoSum;

impl crate::Support for GoSum {
    fn name(&self) -> &'static str {
        "Go Checksums"
    }

    fn check(&self, _: File<'_>, _: &Context<'_>) -> Vec<Problem> {
        Vec::new()
    }

    fn definition(&self, file: File<'_>, offset: usize, context: &Context<'_>) -> Vec<Target> {
        let start = file.text[..offset].rfind('\n').map_or(0, |at| at + 1);
        let module = file.text[start..].split([' ', '\r', '\n']).next().unwrap_or_default();
        let path = beside(file.path, "go.mod");
        let Some(text) = (context.read)(&path).filter(|_| !module.is_empty()) else { return Vec::new() };
        let found = super::golang::place(&text, module);
        found.map(|span| Target { file: Some((path, text.into())), span }).into_iter().collect()
    }
}
