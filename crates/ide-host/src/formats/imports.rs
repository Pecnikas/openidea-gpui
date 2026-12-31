//! The files another file names: `.proto` imports, and the DTD or XSD of an XML document.

use super::Formats;
use std::cell::OnceCell;
use std::path::{Component, Path, PathBuf};

/// Files looked through for import roots.
const MAX_FILES: usize = 5000;
const MAX_BYTES: u64 = 4 << 20;

/// `a/../b` → `b`: what a location reaches is judged by where it ends up.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            part => out.push(part),
        }
    }
    out
}

pub(super) struct Imports<'f> {
    formats: &'f Formats,
    from: PathBuf,
    /// Every `.proto` of the project; looked for only when an import is not next to the file or above it.
    files: OnceCell<Vec<PathBuf>>,
}

impl<'f> Imports<'f> {
    pub fn new(formats: &'f Formats, from: &Path) -> Self {
        Self { formats, from: from.to_path_buf(), files: OnceCell::new() }
    }

    fn files(&self) -> &[PathBuf] {
        self.files.get_or_init(|| {
            let walk = ignore::WalkBuilder::new(&self.formats.root).max_depth(Some(20)).build();
            let is_proto = |p: &PathBuf| p.extension().is_some_and(|e| e == "proto");
            walk.flatten().map(ignore::DirEntry::into_path).filter(is_proto).take(MAX_FILES).collect()
        })
    }

    /// The text as it is in the editor, or on disk.
    fn read(&self, path: &Path) -> Option<String> {
        if let Some(text) = self.formats.documents.text_of(path) {
            return Some(text);
        }
        let small = std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MAX_BYTES);
        small.then(|| std::fs::read_to_string(path).ok()).flatten()
    }

    /// A file next to the document or named by it. A project that is not trusted reads its own files only.
    pub fn file(&self, path: &Path) -> Option<String> {
        let path = lexical(path);
        let trusted = self.formats.trusted.load(std::sync::atomic::Ordering::Acquire);
        let near = self.from.parent().is_some_and(|dir| path.starts_with(dir));
        (trusted || near || path.starts_with(&self.formats.root)).then(|| self.read(&path))?
    }

    /// The names of the files and folders of a folder, by the same rule.
    pub fn list(&self, dir: &Path) -> Vec<String> {
        let dir = lexical(dir);
        let trusted = self.formats.trusted.load(std::sync::atomic::Ordering::Acquire);
        let near = self.from.parent().is_some_and(|own| dir.starts_with(own));
        if !(trusted || near || dir.starts_with(&self.formats.root)) {
            return Vec::new();
        }
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten().take(MAX_FILES);
        entries.filter_map(|e| e.file_name().into_string().ok()).collect()
    }

    /// A schema location: a URL, a file beside the document, or a schema that comes with the IDE.
    pub fn schema(&self, location: &str) -> Option<(PathBuf, String)> {
        if let Some(text) = ide_lsp::bundled_xml_schema(location) {
            return Some((PathBuf::new(), text.to_owned()));
        }
        let trusted = self.formats.trusted.load(std::sync::atomic::Ordering::Acquire);
        if location.starts_with("http://") || location.starts_with("https://") {
            let schemas = self.formats.schemas().filter(|_| trusted)?;
            return Some((PathBuf::new(), schemas.text(location)?));
        }
        let path = match url::Url::parse(location).ok().filter(|u| u.scheme() == "file") {
            Some(url) => url.to_file_path().ok()?,
            None => self.from.parent()?.join(location),
        };
        let path = lexical(&path);
        if !trusted && !path.starts_with(&self.formats.root) {
            return None;
        }
        Some((path.clone(), self.read(&path)?))
    }

    /// An import is relative to a root nobody names here: a folder above the file, or one some other file is in.
    pub fn open(&self, name: &str) -> Option<(PathBuf, String)> {
        let relative = Path::new(name);
        if !relative.components().all(|c| matches!(c, Component::Normal(_))) {
            return None;
        }
        let root = &self.formats.root;
        let above = self.from.ancestors().skip(1).take_while(|d| d.starts_with(root)).map(|d| d.join(relative));
        let near = above.into_iter().find_map(|p| Some((self.read(&p)?, p)));
        let (text, path) = near.or_else(|| {
            let path = self.files().iter().find(|p| p.ends_with(relative))?;
            Some((self.read(path)?, path.clone()))
        })?;
        Some((path, text))
    }

    /// Every file as an import would name it: from the root its own package folder says, else from the project.
    pub fn all(&self) -> Vec<String> {
        let mut out = Vec::new();
        for path in self.files().iter().filter(|p| **p != self.from) {
            let above = self.from.ancestors().skip(1).take_while(|d| d.starts_with(&self.formats.root));
            // The farthest folder above both files whose name does not only say "protos are here".
            let shared: Vec<&Path> = above.filter(|d| path.starts_with(d)).collect();
            let named = |d: &&&Path| d.file_name().is_some_and(|n| matches!(n.to_str(), Some("proto" | "protos")));
            let base = shared.iter().find(named).or(shared.last());
            if let Some(name) = base.and_then(|b| path.strip_prefix(b).ok()) {
                out.push(name.to_string_lossy().replace('\\', "/"));
            }
        }
        out.sort();
        out
    }
}
