//! Spelling of paths on disk, and folders with too many new files.

use super::Entry;
use crate::model::status::ChangeKind;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Spells repository paths the way the disk does, so that the tree, tabs and editors (which use
/// the disk's names) find a file's status: after a case-only rename on a disk that ignores case,
/// and for names Git precomposes that the disk holds decomposed.
pub(super) struct DiskSpelling {
    ignore_case: bool,
    precompose: bool,
    /// Directory → its entries' names by the key Git matches them with.
    dirs: HashMap<PathBuf, HashMap<String, String>>,
}

impl DiskSpelling {
    pub(super) fn new(repo: &gix::Repository) -> Option<Self> {
        let ignore_case = crate::repo::ignores_case(repo);
        let precompose = crate::repo::precomposes_unicode(repo);
        (ignore_case || precompose).then(|| Self { ignore_case, precompose, dirs: HashMap::new() })
    }

    /// `rel` as spelled on disk, `None` when it already is (or isn't there). Git spells tracked
    /// paths as the index does, and untracked ones as the disk does but precomposed.
    pub(super) fn spell(&mut self, root: &Path, rel: &str, untracked: bool) -> Option<String> {
        let (ignore_case, precompose) = (self.ignore_case, self.precompose);
        let case_may_differ = ignore_case && !untracked;
        let composition_may_differ = precompose && !rel.is_ascii();
        if !case_may_differ && !composition_may_differ {
            return None;
        }
        let key = |name: &str| {
            let name = if precompose { gix::utils::str::precompose(name.into()) } else { name.into() };
            if ignore_case { name.to_ascii_lowercase() } else { name.into_owned() }
        };
        let mut dir = root.to_path_buf();
        let mut parts: Vec<String> = Vec::new();
        let mut changed = false;
        let mut rest = rel.split('/').filter(|s| !s.is_empty());
        for part in rest.by_ref() {
            let names = self.dirs.entry(dir.clone()).or_insert_with(|| {
                std::fs::read_dir(&dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|e| e.file_name().into_string().ok())
                    .map(|name| (key(&name), name))
                    .collect()
            });
            let Some(name) = names.get(&key(part)).cloned() else {
                parts.push(part.to_owned());
                break;
            };
            changed |= name != part;
            dir.push(&name);
            parts.push(name);
        }
        parts.extend(rest.map(str::to_owned));
        changed.then(|| parts.join("/"))
    }
}

pub(super) type Entries = (BTreeMap<String, Entry>, HashSet<String>);

/// Above this many untracked files a status names their folders instead, as `git status` does by
/// default. A user's home folder that is a repository has millions, more than the UI can hold.
pub(super) const UNTRACKED_LIMIT: usize = if cfg!(test) { 300 } else { 50_000 };

pub(super) fn too_many_untracked(entries: &Entries) -> bool {
    entries.0.values().filter(|e| e.unstaged == Some(ChangeKind::Untracked)).count() > UNTRACKED_LIMIT
}

/// The untracked folders (`dir/`) that stand for the files below them.
pub(super) fn untracked_folders(entries: &Entries) -> Vec<String> {
    let folder = |(path, e): (&String, &Entry)| {
        (e.unstaged == Some(ChangeKind::Untracked) && path.ends_with('/')).then(|| path.clone())
    };
    entries.0.iter().filter_map(folder).collect()
}

/// A scoped read lists files below folders the last full status named as a whole: the folder
/// stays the entry for them.
pub(super) fn fold_into(folders: &[String], entries: &mut Entries) {
    if folders.is_empty() {
        return;
    }
    let mut found = HashSet::new();
    entries.0.retain(|path, e| {
        let folder = folders.iter().find(|f| path.starts_with(f.as_str()) && path.len() > f.len());
        match folder {
            Some(folder) if e.unstaged == Some(ChangeKind::Untracked) && e.staged.is_none() => {
                found.insert(folder.clone());
                false
            }
            _ => true,
        }
    });
    for folder in found {
        entries.0.entry(folder).or_default().unstaged = Some(ChangeKind::Untracked);
    }
}
