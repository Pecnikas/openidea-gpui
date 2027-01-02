//! The OpenIDEA package for Unity (`toolkits/unity/editor`) as an embedded package of a project: the folder
//! `Packages/com.openidea.ide`, which every colleague gets with the project. Earlier versions of the IDE added a git
//! address to `Packages/manifest.json` instead.

mod files;

use super::assets::{is_link, workspace_edit::no_nested_links};
use files::FILES;
use ide_core::{FileEdit, IdeError, IdeResult, Range, TextEdit};
use ide_text::Document;
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub const MANIFEST: &str = "Packages/manifest.json";
pub const FOLDER: &str = "Packages/com.openidea.ide";
const NAME: &str = "com.openidea.ide";
/// Which files of the folder are the IDE's, and what they held. Unity ignores names that start with a dot.
const RECORD: &str = ".openidea-package.json";
/// The repository on GitHub that earlier versions had Unity download the package from. Only to recognize their line.
const OLD_OWNER: &str = "l0ng-ai";
const OLD_REPOSITORY: &str = "openidea-unity";
const SIZE_LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UnityPackage {
    /// Also when the project takes it from elsewhere: a folder of its own, a `file:` path, a fork.
    Installed,
    Missing,
    /// The manifest has Unity download it from the address of earlier versions of the IDE.
    Downloaded,
    /// The IDE's folder is older than the package of this IDE.
    Outdated,
    /// As `Outdated`, and somebody changed files that an update would replace.
    Changed,
    /// The manifest is missing or invalid, or the folder is not the package.
    Unreadable,
}

/// What [`plan`] found and, for a window to undo it, the workspace edit that was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnityPackageChange {
    pub before: UnityPackage,
    /// `None` when nothing was changed.
    pub edit: Option<u32>,
}

/// The edit that brings the package to this version, with the contents of the files it creates in their order.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub files: Vec<FileEdit>,
    pub contents: Vec<Vec<u8>>,
}

/// The package in the project's `Packages` folder.
enum Embedded {
    Missing,
    /// Under another name, linked or a Git checkout: somebody works on it there.
    Theirs,
    Current,
    /// Older, with its record when none of the files was changed since.
    Older(Option<Record>),
}

/// The line of the package in the manifest.
enum Line {
    Missing,
    /// The address of earlier versions of the IDE, and the edit that removes it.
    Old(TextEdit),
    Other,
}

#[derive(Serialize, Deserialize)]
struct Record {
    /// The digest of each file, by its path with `/`.
    files: BTreeMap<String, String>,
}

/// Only modify a regular manifest in this project. A link may point outside the project.
pub fn manifest_path(root: &Path) -> IdeResult<PathBuf> {
    let path = root.join(MANIFEST);
    let metadata = std::fs::symlink_metadata(&path).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => IdeError::not_found("The project has no Packages/manifest.json"),
        _ => e.into(),
    })?;
    let packages = std::fs::symlink_metadata(root.join("Packages"))?;
    if !metadata.is_file() || metadata.len() > SIZE_LIMIT || is_link(&packages) {
        return Err(invalid_manifest());
    }
    Ok(path)
}

fn invalid_manifest() -> IdeError {
    IdeError::invalid("Packages/manifest.json is not a valid package manifest")
}

pub fn status(root: &Path) -> UnityPackage {
    match manifest_path(root).and_then(|path| inspect(root, &read(&path)?)) {
        Ok((package, ..)) => package,
        // Unity uses an embedded package whatever the manifest says about it.
        Err(_) if matches!(embedded(root), Ok(Embedded::Theirs | Embedded::Current)) => UnityPackage::Installed,
        Err(_) => UnityPackage::Unreadable,
    }
}

fn inspect(root: &Path, manifest: &str) -> IdeResult<(UnityPackage, Embedded, Line)> {
    let (embedded, line) = (embedded(root)?, line(manifest)?);
    let package = match (&embedded, &line) {
        (Embedded::Theirs, _) => UnityPackage::Installed,
        (Embedded::Older(None), _) => UnityPackage::Changed,
        (Embedded::Older(Some(_)), _) => UnityPackage::Outdated,
        (_, Line::Old(_)) => UnityPackage::Downloaded,
        (Embedded::Missing, Line::Missing) => UnityPackage::Missing,
        (Embedded::Current, _) | (_, Line::Other) => UnityPackage::Installed,
    };
    Ok((package, embedded, line))
}

/// What the project has, and the edit that gives it the package of this IDE. There is none when it needs none, and for
/// a folder that somebody changed unless `overwrite` is set, which replaces the whole folder.
pub fn plan(root: &Path, manifest: &str, overwrite: bool) -> IdeResult<(UnityPackage, Option<Plan>)> {
    // An edit counts positions in the text as documents hold it.
    let (package, embedded, line) = inspect(root, &ide_text::normalize_line_endings(manifest))?;
    if package == UnityPackage::Installed || package == UnityPackage::Changed && !overwrite {
        return Ok((package, None));
    }
    let dir = root.join(FOLDER);
    let mut plan = Plan { files: Vec::new(), contents: Vec::new() };
    match embedded {
        Embedded::Missing => plan.create(&dir, |_| true)?,
        Embedded::Older(Some(record)) => plan.update(&dir, &record)?,
        Embedded::Older(None) => {
            plan.files.push(FileEdit::Delete { path: dir.clone().into(), recursive: true });
            plan.create(&dir, |_| true)?;
        }
        Embedded::Current | Embedded::Theirs => {}
    }
    if let Line::Old(edit) = line {
        plan.files.push(FileEdit::Edit { path: root.join(MANIFEST).into(), edits: vec![edit], version: None });
    }
    Ok((package, Some(plan)))
}

impl Plan {
    /// Creates the files that `needed` picks, and the record of all.
    fn create(&mut self, dir: &Path, needed: impl Fn(&str) -> bool) -> IdeResult<()> {
        for (path, bytes) in FILES.iter().filter(|(path, _)| needed(path)) {
            self.write(dir.join(path), normalized(bytes).into_owned());
        }
        let files = FILES.iter().map(|(path, bytes)| ((*path).to_owned(), digest(bytes))).collect();
        let mut record =
            serde_json::to_vec_pretty(&Record { files }).map_err(|error| IdeError::internal(error.to_string()))?;
        record.push(b'\n');
        // Last: a folder without it is never taken for one that nobody changed.
        self.write(dir.join(RECORD), record);
        Ok(())
    }

    fn write(&mut self, path: PathBuf, bytes: Vec<u8>) {
        self.files.push(FileEdit::Create { path: path.into(), overwrite: false });
        self.contents.push(bytes);
    }

    /// Replaces what differs and removes what this version does not have. Files that somebody added stay.
    fn update(&mut self, dir: &Path, record: &Record) -> IdeResult<()> {
        let same = |path: &str, bytes: &[u8]| record.files.get(path) == Some(&digest(bytes));
        let kept: HashSet<&str> =
            FILES.iter().filter(|(path, bytes)| same(path, bytes)).map(|(path, _)| *path).collect();
        // A file that the record lacks exists already when somebody added the same one.
        let old = record.files.keys().map(String::as_str);
        let added = FILES.iter().map(|(path, _)| *path).filter(|path| !record.files.contains_key(*path));
        let mut gone: HashSet<PathBuf> = old
            .filter(|path| !kept.contains(path))
            .chain(added.filter(|path| dir.join(path).exists()))
            .chain([RECORD])
            .map(|path| dir.join(path))
            .collect();
        let mut deleted: Vec<PathBuf> = gone.iter().cloned().collect();
        deleted.sort();
        // Folders that lose all their files go as well, from the inside out.
        let mut folders: Vec<PathBuf> = deleted
            .iter()
            .flat_map(|path| path.ancestors().skip(1).take_while(|parent| *parent != dir))
            .filter(|folder| !FILES.iter().any(|(path, _)| dir.join(path).starts_with(folder)))
            .map(Path::to_owned)
            .collect();
        folders.sort_by_key(|folder| std::cmp::Reverse(folder.components().count()));
        folders.dedup();
        for folder in folders {
            let entries = std::fs::read_dir(&folder)?.collect::<Result<Vec<_>, _>>()?;
            if entries.iter().all(|entry| gone.contains(&entry.path())) && gone.insert(folder.clone()) {
                deleted.push(folder);
            }
        }
        self.files.extend(deleted.into_iter().map(|path| FileEdit::Delete { path: path.into(), recursive: false }));
        self.create(dir, |path| !kept.contains(path))
    }
}

/// The version of the package this IDE carries.
fn version() -> Version {
    let (_, bytes) = FILES.iter().find(|(path, _)| *path == "package.json").expect("the package has a package.json");
    let package: Package = serde_json::from_slice(bytes).expect("a test reads the package.json of this build");
    Version::parse(&package.version).expect("a test reads the version of this build")
}

#[derive(Deserialize)]
struct Package {
    name: String,
    #[serde(default)]
    version: String,
}

/// The package at `dir`, when it is ours.
fn package_at(dir: &Path) -> Option<Package> {
    let text = read(&dir.join("package.json")).ok()?;
    let package: Package = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    (package.name == NAME).then_some(package)
}

fn embedded(root: &Path) -> IdeResult<Embedded> {
    let dir = root.join(FOLDER);
    let elsewhere = |entry: std::fs::DirEntry| entry.file_name() != NAME && package_at(&entry.path()).is_some();
    if std::fs::read_dir(root.join("Packages")).is_ok_and(|entries| entries.flatten().any(elsewhere)) {
        return Ok(Embedded::Theirs);
    }
    let metadata = match std::fs::symlink_metadata(&dir) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Embedded::Missing),
        Err(e) => return Err(e.into()),
    };
    let not_ours = || IdeError::invalid("Packages/com.openidea.ide exists and is not the OpenIDEA package");
    let Some(package) = package_at(&dir) else {
        let empty = !is_link(&metadata) && metadata.is_dir() && std::fs::read_dir(&dir)?.next().is_none();
        return if empty { Ok(Embedded::Missing) } else { Err(not_ours()) };
    };
    if is_link(&metadata) || std::fs::symlink_metadata(dir.join(".git")).is_ok() {
        return Ok(Embedded::Theirs);
    }
    match Version::parse(&package.version) {
        Ok(found) if found < version() => {}
        _ => return Ok(Embedded::Current),
    }
    no_nested_links(&dir)?;
    Ok(Embedded::Older(unchanged(&dir)?))
}

/// The record of the folder when all its files are as the IDE wrote them and no other is in the way of this version.
fn unchanged(dir: &Path) -> IdeResult<Option<Record>> {
    let Some(record) = record(dir) else { return Ok(None) };
    for (path, written) in &record.files {
        if digest_of(&dir.join(path))?.as_ref() != Some(written) {
            return Ok(None);
        }
    }
    for (path, bytes) in FILES.iter().filter(|(path, _)| !record.files.contains_key(*path)) {
        let file = dir.join(path);
        if std::fs::symlink_metadata(&file).is_ok() && digest_of(&file)? != Some(digest(bytes)) {
            return Ok(None);
        }
    }
    Ok(Some(record))
}

/// The record in `dir`. It comes with the project, so a path that leaves the folder makes it none.
fn record(dir: &Path) -> Option<Record> {
    let record: Record = serde_json::from_str(&read(&dir.join(RECORD)).ok()?).ok()?;
    let inside = |path: &String| {
        !path.contains(['\\', ':']) && path.split('/').all(|part| !matches!(part, "" | "." | "..")) && path != RECORD
    };
    record.files.keys().all(inside).then_some(record)
}

/// Git may check the files out with other line ends.
fn normalized(bytes: &[u8]) -> Cow<'_, [u8]> {
    if !bytes.contains(&b'\r') {
        return Cow::Borrowed(bytes);
    }
    let mut out = Vec::with_capacity(bytes.len());
    for (index, byte) in bytes.iter().enumerate() {
        if *byte != b'\r' || bytes.get(index + 1) != Some(&b'\n') {
            out.push(*byte);
        }
    }
    Cow::Owned(out)
}

fn digest(bytes: &[u8]) -> String {
    blake3::hash(&normalized(bytes)).to_hex().to_string()
}

/// `None` when there is no such file, or one no version of the package could have.
fn digest_of(path: &Path) -> IdeResult<Option<String>> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() && metadata.len() <= SIZE_LIMIT => Ok(Some(digest(&std::fs::read(path)?))),
        Ok(_) => Ok(None),
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn line(manifest: &str) -> IdeResult<Line> {
    let invalid = |_| invalid_manifest();
    let json = manifest.trim_start_matches('\u{feff}');
    if manifest.len() as u64 > SIZE_LIMIT {
        return Err(invalid_manifest());
    }
    let root: &RawValue = serde_json::from_str(json).map_err(invalid)?;
    let members: HashMap<String, &RawValue> = serde_json::from_str(root.get()).map_err(invalid)?;
    let Some(dependencies) = members.get("dependencies") else { return Ok(Line::Missing) };
    let packages: HashMap<String, &RawValue> = serde_json::from_str(dependencies.get()).map_err(invalid)?;
    let Some(value) = packages.get(NAME) else { return Ok(Line::Missing) };
    let address: Option<String> = serde_json::from_str(value.get()).ok();
    if !address.is_some_and(|address| is_old_address(&address)) {
        return Ok(Line::Other);
    }
    remove_member(manifest, dependencies.get(), value.get()).map(Line::Old).ok_or_else(invalid_manifest)
}

/// Whether Unity downloads `address` from the repository of earlier versions, at whatever tag, branch or commit.
fn is_old_address(address: &str) -> bool {
    let source = address.split(['#', '?']).next().unwrap_or_default();
    let source = source.strip_prefix("git+").unwrap_or(source);
    let prefixes = ["https://github.com/", "ssh://git@github.com/", "git://github.com/", "git@github.com:"];
    let Some(path) = prefixes.iter().find_map(|prefix| source.strip_prefix(prefix)) else { return false };
    let path = path.trim_end_matches('/');
    path.strip_suffix(".git")
        .unwrap_or(path)
        .split_once('/')
        .is_some_and(|(owner, name)| owner.eq_ignore_ascii_case(OLD_OWNER) && name.eq_ignore_ascii_case(OLD_REPOSITORY))
}

/// Takes the member with `value` out of `object`, both parts of `text`; the others keep their layout.
fn remove_member(text: &str, object: &str, value: &str) -> Option<TextEdit> {
    let (object_start, value_start) = (offset(text, object), offset(text, value));
    let value_end = value_start + value.len();
    // The name has no quotes inside.
    let key = text[..value_start].trim_end().strip_suffix(':')?.trim_end().strip_suffix('"')?;
    let key_start = key.rfind('"')?;
    let rest = &text[value_end..];
    if let Some(next) = rest.trim_start().strip_prefix(',') {
        return Some(replace(text, key_start, offset(text, next.trim_start()), String::new()));
    }
    if let Some(before) = text[..key_start].trim_end().strip_suffix(',') {
        return Some(replace(text, before.len(), value_end, String::new()));
    }
    Some(replace(text, object_start, object_start + object.len(), "{}".to_owned()))
}

/// Where `part`, a slice of `text`, starts in it.
fn offset(text: &str, part: &str) -> usize {
    part.as_ptr() as usize - text.as_ptr() as usize
}

fn replace(text: &str, from: usize, to: usize, new_text: String) -> TextEdit {
    let document = Document::new(text);
    TextEdit { range: Range::new(document.byte_to_pos(from), document.byte_to_pos(to)), new_text }
}

fn read(path: &Path) -> io::Result<String> {
    if !path.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut text = String::new();
    std::fs::File::open(path)?.take(SIZE_LIMIT + 1).read_to_string(&mut text)?;
    Ok(text)
}

#[cfg(test)]
mod tests;
