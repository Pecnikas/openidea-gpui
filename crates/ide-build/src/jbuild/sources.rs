//! Source files and their fingerprints.

use super::{ContentStamps, FingerprintMemo, PreviousContentStamps, file_stamp, model};
use crate::jbuild::model::SourceSet;
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

pub(super) fn subdir(root: &Path, rel: &str) -> PathBuf {
    root.join(rel).components().collect()
}

/// The stamps of `paths` for the set's stamp, with their content fingerprints. A file rewritten
/// with the same bytes (a build tool re-resolving a dependency, `purge-local-repository`) keeps
/// the stamp the previous state recorded, so it does not invalidate the compilation.
pub(super) fn content_stamps<'a>(
    paths: impl IntoIterator<Item = &'a PathBuf>,
    previous: Option<PreviousContentStamps<'_>>,
) -> ContentStamps {
    let mut stamps = Vec::new();
    let mut contents = BTreeMap::new();
    for path in paths {
        let stamp = file_stamp(path);
        let old = previous.and_then(|(stamps, contents)| {
            let recorded = stamps.iter().find(|(p, _)| p == path).and_then(|(_, s)| *s)?;
            Some((recorded, contents.get(path).copied()))
        });
        let entry = match (stamp, old) {
            (Some(stamp), Some((recorded, Some(hash)))) if stamp != recorded => match content_fingerprint(path) {
                Some(now) if now == hash => Some((recorded, hash)),
                Some(now) => Some((stamp, now)),
                None => None,
            },
            (Some(_), Some((recorded, Some(hash)))) => Some((recorded, hash)),
            (Some(stamp), _) => content_fingerprint(path).map(|hash| (stamp, hash)),
            (None, _) => None,
        };
        match entry {
            Some((stamp, hash)) => {
                contents.insert(path.clone(), hash);
                stamps.push((path.clone(), Some(stamp)));
            }
            None => stamps.push((path.clone(), None)),
        }
    }
    (stamps, contents)
}

/// Content fingerprint of a library or processor file. Memoized by `(path, size, mtime)`: several
/// source sets share the same jars, and a build only hashes the ones it has not seen at that
/// timestamp before.
fn content_fingerprint(path: &Path) -> Option<u64> {
    static MEMO: std::sync::LazyLock<FingerprintMemo> = std::sync::LazyLock::new(Default::default);
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let key = (path.to_path_buf(), meta.len(), mtime);
    if let Ok(memo) = MEMO.lock()
        && let Some(hash) = memo.get(&key)
    {
        return Some(*hash);
    }
    let mut hasher = blake3::Hasher::new();
    let hash = hasher.update_reader(std::fs::File::open(path).ok()?).ok()?.finalize();
    let hash = u64::from_le_bytes(hash.as_bytes()[..8].try_into().ok()?);
    if let Ok(mut memo) = MEMO.lock() {
        if memo.len() > 8192 {
            memo.clear();
        }
        memo.insert(key, hash);
    }
    Some(hash)
}

/// Matches Ant-style patterns (`**/*.java`, `com/acme/**`) against a `/`-separated path.
pub(super) fn ant_match(pattern: &str, path: &str) -> bool {
    fn segments(p: &[&str], s: &[&str]) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some(&"**") => (0..=s.len()).any(|i| segments(&p[1..], &s[i..])),
            Some(seg) => !s.is_empty() && glob(seg, s[0]) && segments(&p[1..], &s[1..]),
        }
    }
    fn glob(p: &str, s: &str) -> bool {
        let (p, s): (Vec<char>, Vec<char>) = (p.chars().collect(), s.chars().collect());
        let (mut pi, mut si, mut star, mut mark) = (0, 0, None, 0);
        while si < s.len() {
            if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
                pi += 1;
                si += 1;
            } else if pi < p.len() && p[pi] == '*' {
                star = Some(pi);
                mark = si;
                pi += 1;
            } else if let Some(st) = star {
                pi = st + 1;
                mark += 1;
                si = mark;
            } else {
                return false;
            }
        }
        while pi < p.len() && p[pi] == '*' {
            pi += 1;
        }
        pi == p.len()
    }
    let pattern = pattern.replace('\\', "/");
    let pattern = if pattern.ends_with('/') { format!("{pattern}**") } else { pattern };
    let p: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let s: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    segments(&p, &s)
}

/// The `.java` files of a source set, filtered by the compiler's includes and excludes. A file
/// reached through several links is listed once: javac 8 fails on a class named twice, and newer
/// ones record a single source for it, whose removal would leave the other spelling uncompiled.
/// Deduplication runs after includes/excludes so an excluded alias cannot hide a valid path, and
/// prefers a path that passes through no symlink over a linked one.
pub fn java_sources(set: &SourceSet, cancel: &CancellationToken) -> IdeResult<Vec<PathBuf>> {
    let config = set.compiler.as_ref();
    let includes = config.map(|c| c.includes.as_slice()).unwrap_or_default();
    let excludes = config.map(|c| c.excludes.as_slice()).unwrap_or_default();
    let mut kept: HashMap<PathBuf, (PathBuf, bool)> = HashMap::new();
    for root in &set.source_roots {
        if model::is_processor_output(set, root) || !root.is_dir() {
            continue;
        }
        walk_files(root, cancel, &mut |path, canonical, via_link| {
            if path.extension().is_none_or(|e| e != "java") {
                return;
            }
            let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            let included = includes.is_empty() || includes.iter().any(|p| ant_match(p, &rel));
            if !included || excludes.iter().any(|p| ant_match(p, &rel)) {
                return;
            }
            match kept.entry(canonical) {
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert((path, via_link));
                }
                std::collections::hash_map::Entry::Occupied(mut slot) => {
                    if slot.get().1 && !via_link {
                        slot.insert((path, false));
                    }
                }
            }
        })?;
    }
    let mut out: Vec<PathBuf> = kept.into_values().map(|(path, _)| path).collect();
    out.sort();
    Ok(out)
}

/// Reports the files under `root` with their canonical paths and whether the path passed through
/// any symlink, following links to folders: a module can link a shared source folder into its own,
/// and Maven's resources plugin copies through such links too. Files keep the spelling under
/// `root`, so javac's messages and the debugger name the path the user opened. Only links back to
/// an ancestor on the current descent path (cycles) are skipped. Each folder is read in full
/// before its subfolders, so a deep tree holds one open directory at a time; real entries come
/// before links, by name, so the walk order does not depend on the file system's order.
pub(super) fn walk_files(
    root: &Path,
    cancel: &CancellationToken,
    found: &mut dyn FnMut(PathBuf, PathBuf, bool),
) -> IdeResult<()> {
    type DirEntry = (bool, std::ffi::OsString, PathBuf, bool);
    struct Frame {
        canonical: std::rc::Rc<PathBuf>,
        via_link: bool,
        entries: std::vec::IntoIter<DirEntry>,
    }

    fn read_sorted_entries(dir: &Path, cancel: &CancellationToken) -> IdeResult<Option<std::vec::IntoIter<DirEntry>>> {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let Ok(read) = std::fs::read_dir(dir) else { return Ok(None) };
        let mut entries: Vec<DirEntry> = read
            .flatten()
            .filter_map(|e| {
                let kind = e.file_type().ok()?;
                Some((kind.is_symlink(), e.file_name(), e.path(), kind.is_dir()))
            })
            .collect();
        entries.sort();
        Ok(Some(entries.into_iter()))
    }

    let Ok(canonical) = dunce::canonicalize(root) else { return Ok(()) };
    let via_link = std::fs::symlink_metadata(root).is_ok_and(|m| m.file_type().is_symlink());
    let Some(entries) = read_sorted_entries(root, cancel)? else { return Ok(()) };

    let root_canonical = std::rc::Rc::new(canonical);
    let mut ancestors: HashSet<std::rc::Rc<PathBuf>> = HashSet::from([std::rc::Rc::clone(&root_canonical)]);
    let mut stack = vec![Frame { canonical: root_canonical, via_link, entries }];

    while let Some(frame) = stack.last_mut() {
        let Some((linked, name, path, is_dir)) = frame.entries.next() else {
            let done = stack.pop().expect("top frame");
            ancestors.remove(&done.canonical);
            continue;
        };
        let (is_dir, real) = if linked {
            let (Ok(meta), Ok(target)) = (std::fs::metadata(&path), dunce::canonicalize(&path)) else { continue };
            (meta.is_dir(), target)
        } else {
            (is_dir, frame.canonical.join(&name))
        };
        let entry_via_link = frame.via_link || linked;
        if !is_dir {
            found(path, real, entry_via_link);
        } else if !ancestors.contains(&real)
            && let Some(children) = read_sorted_entries(&path, cancel)?
        {
            let real = std::rc::Rc::new(real);
            ancestors.insert(std::rc::Rc::clone(&real));
            stack.push(Frame { canonical: real, via_link: entry_via_link, entries: children });
        }
    }
    Ok(())
}
