//! Files that differ only in line endings.

use crate::api::Repo;
use crate::model::status::{ChangeKind, FileStatus};
use crate::worktree::status::git::read_only;
use ide_core::CancellationToken;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::time::{Duration, SystemTime};

/// Drops working-tree entries whose only difference from the index is the line endings: their
/// size changed, so `git status` lists them, while `git diff` is empty and `git add` leaves the
/// index untouched, because the clean conversion writes the same text back. The Commit view
/// would offer a change that commits nothing (#9342).
///
/// A candidate is a modified file with a CR in it whose text, with CRLF read as LF, is the
/// index's blob; only those are put to one `git diff --numstat`, which applies the repository's
/// attributes and filters to decide. Without a candidate (the usual case, even with many edits)
/// no process runs. Restricted Mode skips the check, as the comparison runs the clean filters.
pub(super) fn drop_line_ending_only(
    r: &Repo,
    rows: Vec<FileStatus>,
    cancel: Option<&CancellationToken>,
) -> Vec<FileStatus> {
    if !crate::cli::execution::execution_allowed() || cancel.is_some_and(CancellationToken::is_cancelled) {
        return rows;
    }
    let candidates = line_ending_candidates(r, &rows);
    if candidates.is_empty() {
        return rows;
    }
    let mut args = vec![
        // The comparison must not refresh and write the index: that write is not ours to the
        // watcher and would schedule another refresh (#4792).
        "-c",
        "diff.autoRefreshIndex=false",
        "--literal-pathspecs",
        "diff",
        "--numstat",
        "-z",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=all",
        "--",
    ];
    args.extend(candidates.iter().map(String::as_str));
    let out = match cancel {
        Some(cancel) => crate::cli::run_raw_env_cancellable(r.root(), &args, None, &read_only(), cancel),
        None => crate::cli::run_raw_env(r.root(), &args, None, &read_only()),
    };
    let out = match out {
        Ok(out) if out.code == Some(0) => out,
        _ => return rows,
    };
    let differs: HashSet<String> = out
        .stdout
        .split(|byte| *byte == 0)
        .filter_map(|record| {
            let text = std::str::from_utf8(record).ok()?;
            let mut fields = text.splitn(3, '\t');
            fields.next()?;
            fields.next()?;
            fields.next().map(str::to_owned)
        })
        .collect();
    rows.into_iter()
        .filter_map(|mut row| {
            if !candidates.contains(&row.rel_path) || differs.contains(&row.rel_path) {
                return Some(row);
            }
            // A partially staged file keeps its staged side; only the worktree side goes.
            row.unstaged = None;
            row.staged.is_some().then_some(row)
        })
        .collect()
}

/// Bound so a long-lived repository cannot keep a fact for every path it has ever modified.
const LINE_ENDING_CACHE_CAP: usize = 4096;

/// A file whose mtime is this recent may still be rewritten in the same timestamp tick.
const STAT_RACY: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, PartialEq, Eq)]
struct LineEndingStat {
    mtime: SystemTime,
    size: u64,
    #[cfg(unix)]
    ctime: (i64, i64),
}

#[derive(Clone)]
struct LineEndingFacts {
    stat: LineEndingStat,
    has_cr: bool,
    /// Hash of the worktree bytes with CRLF read as LF. Set when `has_cr`.
    normalized: Option<gix::ObjectId>,
}

/// Per-path CR flag and normalized hash. The candidate answer is recomputed against the
/// current index entry, so a staged blob change does not need another file read.
#[derive(Default)]
pub(crate) struct LineEndingCache {
    entries: HashMap<String, LineEndingFacts>,
    order: VecDeque<String>,
}

impl LineEndingCache {
    fn get(&self, path: &str, stat: LineEndingStat) -> Option<LineEndingFacts> {
        self.entries.get(path).filter(|facts| facts.stat == stat).cloned()
    }

    fn insert(&mut self, path: String, facts: LineEndingFacts) {
        if self.entries.insert(path.clone(), facts).is_none() {
            self.order.push_back(path);
        }
        while self.entries.len() > LINE_ENDING_CACHE_CAP {
            let Some(old) = self.order.pop_front() else { break };
            self.entries.remove(&old);
        }
    }

    fn remove(&mut self, path: &str) {
        if self.entries.remove(path).is_some() {
            self.order.retain(|kept| kept != path);
        }
    }
}

fn file_stat(meta: &std::fs::Metadata) -> Option<LineEndingStat> {
    Some(LineEndingStat {
        mtime: meta.modified().ok()?,
        size: meta.len(),
        #[cfg(unix)]
        ctime: {
            use std::os::unix::fs::MetadataExt;
            (meta.ctime(), meta.ctime_nsec())
        },
    })
}

fn stat_reliable(stat: LineEndingStat) -> bool {
    SystemTime::now().duration_since(stat.mtime).is_ok_and(|age| age >= STAT_RACY)
}

/// The worktree-modified rows whose file, with CRLF read as LF, hashes to the index entry's blob.
fn line_ending_candidates(r: &Repo, rows: &[FileStatus]) -> HashSet<String> {
    let modified: Vec<&FileStatus> = rows.iter().filter(|f| f.unstaged == Some(ChangeKind::Modified)).collect();
    if modified.is_empty() {
        return HashSet::new();
    }
    let Ok(repo) = r.gix() else { return HashSet::new() };
    let Ok(index) = repo.index_or_empty() else { return HashSet::new() };
    modified
        .into_iter()
        .filter(|row| {
            let Some(entry) = index.entry_by_path_and_stage(
                gix::bstr::BStr::new(row.rel_path.as_bytes()),
                gix::index::entry::Stage::Unconflicted,
            ) else {
                return false;
            };
            if !matches!(entry.mode, gix::index::entry::Mode::FILE | gix::index::entry::Mode::FILE_EXECUTABLE) {
                return false;
            }
            let Some(facts) = line_ending_facts(r, &row.rel_path, entry.id.kind()) else { return false };
            facts.has_cr && facts.normalized == Some(entry.id)
        })
        .map(|row| row.rel_path.clone())
        .collect()
}

fn line_ending_facts(r: &Repo, rel_path: &str, kind: gix::hash::Kind) -> Option<LineEndingFacts> {
    let path = r.root().join(rel_path);
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() {
        r.line_endings.lock().unwrap_or_else(|p| p.into_inner()).remove(rel_path);
        return None;
    }
    let stat = file_stat(&meta);
    let reliable = stat.filter(|stat| stat_reliable(*stat));
    if let Some(stat) = reliable
        && let Some(facts) = r.line_endings.lock().unwrap_or_else(|p| p.into_inner()).get(rel_path, stat)
    {
        return Some(facts);
    }
    let mut bytes = read_for_line_ending(&path).ok()?;
    let has_cr = bytes.contains(&b'\r');
    let normalized = if has_cr {
        Some(gix::objs::compute_hash(kind, gix::objs::Kind::Blob, crlf_to_lf(&mut bytes)).ok()?)
    } else {
        None
    };
    let facts = LineEndingFacts {
        stat: stat.unwrap_or(LineEndingStat {
            mtime: SystemTime::UNIX_EPOCH,
            size: bytes.len() as u64,
            #[cfg(unix)]
            ctime: (0, 0),
        }),
        has_cr,
        normalized,
    };
    let mut cache = r.line_endings.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(stat) = reliable {
        cache.insert(rel_path.to_owned(), LineEndingFacts { stat, ..facts.clone() });
    } else {
        cache.remove(rel_path);
    }
    Some(facts)
}

fn read_for_line_ending(path: &Path) -> std::io::Result<Vec<u8>> {
    #[cfg(test)]
    LINE_ENDING_READS.with(|n| n.set(n.get() + 1));
    std::fs::read(path)
}

// The write cursor never passes the read cursor, so the hash needs no second file-sized buffer.
pub(super) fn crlf_to_lf(bytes: &mut [u8]) -> &[u8] {
    let mut write = 0;
    for read in 0..bytes.len() {
        let byte = bytes[read];
        if byte == b'\r' && bytes.get(read + 1) == Some(&b'\n') {
            continue;
        }
        bytes[write] = byte;
        write += 1;
    }
    &bytes[..write]
}

#[cfg(test)]
thread_local! {
    pub(super) static BETWEEN_READ_AND_WRITE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
    pub(super) static BETWEEN_CHECK_AND_WRITE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
    pub(super) static LINE_ENDING_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn line_ending_reads() -> usize {
    LINE_ENDING_READS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(super) fn reset_line_ending_reads() {
    LINE_ENDING_READS.with(|n| n.set(0));
}
