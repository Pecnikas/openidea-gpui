//! The project's files read from disk, one folder at a time and only when asked.

use super::context::{Entry, Files, parent};
use ignore::gitignore::GitignoreBuilder;
use std::path::PathBuf;

/// A larger file is not an ignore file or a `.env` anybody reads.
const MAX_READ: u64 = 1024 * 1024;

pub struct DiskFiles {
    pub root: PathBuf,
}

impl DiskFiles {
    fn has_case(&self, path: &str) -> bool {
        let mut folder = self.root.clone();
        path.split('/').filter(|p| !matches!(*p, "." | "..")).all(|part| {
            let listed =
                std::fs::read_dir(&folder).is_ok_and(|mut d| d.any(|e| e.is_ok_and(|e| e.file_name() == part)));
            folder.push(part);
            listed
        })
    }

    fn at(&self, path: &str) -> PathBuf {
        if path == "." { self.root.clone() } else { self.root.join(path) }
    }
}

fn entry(meta: &std::fs::Metadata) -> Entry {
    if meta.is_dir() { Entry::Folder } else { Entry::File }
}

impl Files for DiskFiles {
    fn entry(&self, path: &str) -> Option<Entry> {
        let at = self.at(path);
        // A link that leads nowhere is still copied.
        let found = at.metadata().or_else(|_| at.symlink_metadata()).ok().map(|m| entry(&m))?;
        // The disk may not tell `readme` from `README`; a build on Linux does.
        let exact = !cfg!(any(windows, target_os = "macos")) || self.has_case(path);
        exact.then_some(found)
    }

    fn list(&self, folder: &str) -> Vec<(String, Entry)> {
        let Ok(entries) = std::fs::read_dir(self.at(folder)) else { return Vec::new() };
        let entries = entries.flatten().filter_map(|e| {
            let folder = e.path().is_dir();
            Some((e.file_name().into_string().ok()?, if folder { Entry::Folder } else { Entry::File }))
        });
        entries.collect()
    }

    fn read(&self, path: &str) -> Option<String> {
        let path = self.at(path);
        path.metadata().ok().filter(|m| m.is_file() && m.len() <= MAX_READ)?;
        std::fs::read_to_string(path).ok()
    }

    fn generated(&self, path: &str) -> bool {
        let mut folder = path;
        // The nearest `.gitignore` with an opinion wins.
        while folder != "." {
            folder = parent(folder);
            let base = self.at(folder);
            let file = base.join(".gitignore");
            if !file.is_file() {
                continue;
            }
            let mut builder = GitignoreBuilder::new(&base);
            builder.add(file);
            let Ok(rules) = builder.build() else { continue };
            let path = self.at(path);
            let found = [false, true].map(|dir| rules.matched_path_or_any_parents(&path, dir));
            if found.iter().any(ignore::Match::is_ignore) {
                return true;
            }
            if found.iter().any(ignore::Match::is_whitelist) {
                return false;
            }
        }
        false
    }
}
