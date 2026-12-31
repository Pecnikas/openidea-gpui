//! Files in memory for the tests of the analyses.

use super::{ConfFiles, Location, Suggestion, TextIndex};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const ROOT: &str = "/project";

pub(crate) struct Memory(BTreeMap<PathBuf, Arc<str>>);

impl Memory {
    pub fn new(files: &[(&str, &str)]) -> Self {
        Self(files.iter().map(|(p, t)| (Self::path(p), Arc::from(*t))).collect())
    }

    pub fn path(name: &str) -> PathBuf {
        Path::new(ROOT).join(name)
    }

    pub fn text(&self, name: &str) -> &str {
        &self.0[&Self::path(name)]
    }

    /// The offset right after `word` in a file.
    pub fn after(&self, name: &str, word: &str) -> usize {
        self.text(name).find(word).unwrap_or_else(|| panic!("no {word} in {name}")) + word.len()
    }

    /// `file: line` of each place.
    pub fn lines(&self, places: &[Location]) -> Vec<String> {
        let line = |l: &Location| {
            let text = &self.0[&l.path];
            let line = TextIndex::new(text).pos(l.span.start).line as usize;
            let name = l.path.strip_prefix(ROOT).unwrap().to_str().unwrap().replace('\\', "/");
            format!("{name}: {}", text.lines().nth(line).unwrap_or_default().trim())
        };
        places.iter().map(line).collect()
    }

    /// The labels that `at` offers at the `|` of the first file, which is taken out.
    pub fn complete(files: &[(&str, &str)], at: impl Fn(&Self, &Path, usize) -> Vec<Suggestion>) -> Vec<String> {
        let (name, text) = files[0];
        let offset = text.find('|').unwrap();
        let text = text.replacen('|', "", 1);
        let mut files = files.to_vec();
        files[0].1 = &text;
        let memory = Self::new(&files);
        at(&memory, &Self::path(name), offset).into_iter().map(|s| s.label).collect()
    }
}

impl ConfFiles for Memory {
    fn read(&self, path: &Path) -> Option<Arc<str>> {
        self.0.get(path).cloned()
    }

    fn list(&self, dir: &Path) -> Vec<String> {
        let first = |p: &PathBuf| Some(p.strip_prefix(dir).ok()?.components().next()?.as_os_str().to_str()?.to_owned());
        self.0.keys().filter_map(first).collect::<BTreeSet<_>>().into_iter().collect()
    }
}
