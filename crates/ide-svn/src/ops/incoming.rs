//! Revisions the repository has and the working copy does not.

use crate::cli::{args, target, url_target};
use crate::ops::branch::normalize_key;
use crate::ops::merge::validate_merge_source;
use crate::workspace::{WorkingCopy, unescape_url};
use crate::xml;
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The most revisions Incoming, or Update Info grouped by changelist, reads at once: the newest.
pub const REVISIONS_LIMIT: u64 = 500;

/// Revisions given to one `svn log -r N -r M …` of [`WorkingCopy::source_revisions`].
const SOURCE_REVISIONS_PER_CALL: usize = 100;

/// `entries` of a verbose log as revisions with their files; a file under `repo_path` (the log's
/// location in the repository, percent-decoded as log paths are) is also given as its place under
/// `local_root`.
fn incoming_revisions(entries: Vec<xml::LogEntry>, repo_path: &str, local_root: &Path) -> Vec<IncomingRevision> {
    let prefix = repo_path.trim_end_matches('/').to_owned();
    let local = |path: &str| -> Option<PathBuf> {
        let rest = if prefix.is_empty() { Some(path) } else { path.strip_prefix(&prefix) }?;
        if !(rest.is_empty() || rest.starts_with('/')) {
            return None;
        }
        // Segment by segment: the platform's separators (`C:\wc\src\a.txt` on Windows, as
        // `svn update` prints it), and never a `..` out of the working copy.
        rest.split('/').filter(|s| !s.is_empty()).try_fold(local_root.to_path_buf(), |dir, segment| {
            (segment != "." && segment != "..").then(|| dir.join(segment))
        })
    };
    entries
        .into_iter()
        .map(|e| IncomingRevision {
            revision: e.revision,
            author: e.author,
            time_ms: e.time_ms,
            message: e.message,
            paths: e
                .paths
                .into_iter()
                .map(|p| IncomingPath {
                    local: local(&p.path),
                    action: p.action,
                    path: p.path,
                    kind: p.kind,
                    copy_from: p.copy_from,
                })
                .collect(),
        })
        .collect()
}

impl WorkingCopy {
    /// Lists incoming repository updates for the working copy (`svn status -u --xml`).
    pub fn incoming(&self, cancel: &CancellationToken) -> IdeResult<Vec<IncomingChange>> {
        let argv = [args(["status", "-u", "--xml", "--"]), vec![target(self.root())]].concat();
        let out = self.remote(&argv, Some(cancel))?;
        let (entries, against_rev) = xml::status_with_against(&out)?;
        let mut min_base_rev = None::<u64>;
        let mut items: Vec<IncomingChange> = entries
            .into_iter()
            .filter_map(|e| {
                let raw_path = PathBuf::from(&e.path);
                let abs = if raw_path.is_absolute() { raw_path } else { self.root().join(&raw_path) };
                let rel_path = self.rel(&abs);
                let item_changed = e.repos_item.as_deref().is_some_and(|s| s != "none" && s != "normal");
                let props_changed = e.repos_props.as_deref().is_some_and(|s| s != "none" && s != "normal");
                let has_lock = e.repos_lock.is_some();
                if !item_changed && !props_changed && !has_lock {
                    return None;
                }
                // `svn status -u` marks the root folder itself as `modified` whenever any descendant bumped revisions;
                // only report the root if it has a property change or lock of its own.
                if rel_path.is_empty() && !props_changed && !has_lock {
                    return None;
                }
                if e.repos_revision.is_none()
                    && let Some(rev) = e.revision
                {
                    min_base_rev = Some(min_base_rev.map_or(rev, |m| m.min(rev)));
                }
                let has_local_change = (e.item != "none" && e.item != "normal" && e.item != "unversioned")
                    || (e.props != "none" && e.props != "normal");
                Some(IncomingChange {
                    path: abs.display().to_string(),
                    rel_path,
                    item: e.repos_item.unwrap_or_else(|| "none".into()),
                    props: e.repos_props.unwrap_or_else(|| "none".into()),
                    revision: e.repos_revision,
                    author: e.repos_author,
                    time_ms: e.repos_time_ms,
                    has_local_change,
                    locked_by: e.repos_lock.map(|l| l.owner).filter(|o| !o.is_empty()),
                })
            })
            .collect();
        // `svn status -u --xml` omits `<commit>` inside `<repos-status>` in SVN 1.15; resolve the
        // latest server revision/author/time per incoming item from a single `svn log -v` range query.
        if items.iter().any(|i| i.revision.is_none())
            && let Some(head_rev) = against_rev
        {
            let repo = self.current_repository();
            let base_rev = min_base_rev.or(repo.revision).unwrap_or(0);
            let start_rev = base_rev.saturating_add(1).min(head_rev);
            let rev_range = format!("{head_rev}:{start_rev}");
            let pegged_url = format!("{}@{head_rev}", normalize_key(&repo.url));
            let log_argv = [
                args(["log", "--xml", "-v", "-r", &rev_range, "--limit", "100", "--"]),
                vec![OsString::from(pegged_url)],
            ]
            .concat();
            if let Ok(log_out) = self.remote(&log_argv, Some(cancel))
                && let Ok(log_entries) = xml::log(&log_out)
            {
                let repo_prefix = if repo.path == "/" { "" } else { repo.path.trim_end_matches('/') };
                for item in items.iter_mut().filter(|i| i.revision.is_none()) {
                    let expected = if item.rel_path.is_empty() {
                        if repo_prefix.is_empty() { "/".to_owned() } else { repo_prefix.to_owned() }
                    } else {
                        format!("{repo_prefix}/{}", item.rel_path)
                    };
                    if let Some(entry) = log_entries.iter().find(|entry| {
                        entry.paths.iter().any(|p| {
                            let p_trimmed = p.path.trim_end_matches('/');
                            p.path == expected
                                || (!p_trimmed.is_empty() && expected.starts_with(&format!("{p_trimmed}/")))
                        })
                    }) {
                        item.revision = Some(entry.revision);
                        item.author = entry.author.clone();
                        item.time_ms = entry.time_ms;
                    }
                }
            }
        }
        items.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        Ok(items)
    }

    /// The revisions the server has for this working copy and it does not, newest first, with
    /// their files: IntelliJ's Incoming changes. `svn status -u` names the files and folders that
    /// are out of date, each at its own BASE (after a commit only the committed files move on, so a
    /// working copy has mixed revisions); a revision counts when it changed one of them after its
    /// BASE. At most [`REVISIONS_LIMIT`] revisions, the newest.
    pub fn incoming_revisions(&self, cancel: &CancellationToken) -> IdeResult<Vec<IncomingRevision>> {
        let argv = [args(["status", "-u", "--xml", "--"]), vec![target(self.root())]].concat();
        let (entries, head) = xml::status_with_against(&self.remote(&argv, Some(cancel))?)?;
        let head = head.ok_or_else(|| IdeError::internal("unexpected `svn status -u` output: no HEAD revision"))?;
        let root = self.root();
        let root_base = self.current_repository().revision.unwrap_or(0);
        let abs = |p: &str| {
            let path = PathBuf::from(p);
            if path.is_absolute() { path } else { root.join(path) }
        };
        // Folders switched to another URL: IntelliJ's mapping lists each as a location of its own
        // (`NestedCopyType.switched`), and so does Incoming, from that URL's log.
        let mut switched: Vec<PathBuf> =
            entries.iter().filter(|e| e.switched).map(|e| abs(&e.path)).filter(|p| p != root).collect();
        switched.sort();
        switched.dedup();
        // The location a path belongs to: its innermost switched folder, or the root (`None`).
        let owner = |path: &Path| switched.iter().filter(|s| path.starts_with(s)).max_by_key(|s| s.as_os_str().len());
        // (path, its BASE, a remote add / delete / replace that takes what is below it along)
        let stale: Vec<(PathBuf, u64, bool)> = entries
            .iter()
            .filter_map(|e| {
                let item = e.repos_item.as_deref().filter(|s| *s != "none" && *s != "normal");
                let props = e.repos_props.as_deref().is_some_and(|s| s != "none" && s != "normal");
                if item.is_none() && !props {
                    return None;
                }
                let path = abs(&e.path);
                // svn marks a location's folder `modified` whenever anything below it is newer:
                // only a property change of its own is the folder's.
                if (path == root || switched.contains(&path)) && !props {
                    return None;
                }
                let whole = matches!(item, Some("added" | "deleted" | "replaced"));
                Some((path, e.revision.unwrap_or(root_base), whole))
            })
            .collect();
        let mut out: Vec<IncomingRevision> = Vec::new();
        for location in std::iter::once(None).chain(switched.iter().map(Some)) {
            let mine: Vec<&(PathBuf, u64, bool)> = stale.iter().filter(|(p, ..)| owner(p) == location).collect();
            let Some(from) = mine.iter().map(|(_, base, _)| *base).min() else { continue };
            let found = match location {
                None => self.newest_revisions(from + 1, head, REVISIONS_LIMIT, cancel)?,
                Some(folder) => {
                    let out = self.run(&[args(["info", "--xml", "--"]), vec![target(folder)]].concat())?;
                    let Some(info) = xml::info(&out)?.into_iter().next() else { continue };
                    let repo = crate::workspace::repository(&info);
                    self.log_of(&repo.url, &repo.path, folder, from + 1, head, REVISIONS_LIMIT, cancel)?
                }
            };
            for mut r in found {
                // A path of this location's log that is in another location is that one's.
                let counts = r.paths.iter().filter_map(|p| p.local.as_deref()).any(|local| {
                    owner(local) == location
                        && mine.iter().any(|(path, base, whole)| {
                            *base < r.revision && (local == path || (*whole && local.starts_with(path)))
                        })
                });
                if !counts {
                    continue;
                }
                match out.iter_mut().find(|o| o.revision == r.revision) {
                    // One revision committed to the trunk and a branch: one row, both its files.
                    Some(same) => {
                        r.paths.retain(|p| !same.paths.contains(p));
                        same.paths.append(&mut r.paths);
                    }
                    None => out.push(r),
                }
            }
        }
        out.sort_by_key(|a| std::cmp::Reverse(a.revision));
        Ok(out)
    }

    /// The revisions `from` to `to` committed to the working copy's URL, newest first, with their
    /// files (`svn log -v`): Incoming, and Update Info grouped by changelist. At most
    /// [`REVISIONS_LIMIT`], the newest.
    pub fn revisions_between(
        &self,
        from: u64,
        to: u64,
        cancel: &CancellationToken,
    ) -> IdeResult<Vec<IncomingRevision>> {
        if from > to {
            return Ok(Vec::new());
        }
        self.newest_revisions(from, to, REVISIONS_LIMIT, cancel)
    }

    /// [`revisions_between`](Self::revisions_between), at most `limit` of them: the newest.
    pub fn newest_revisions(
        &self,
        from: u64,
        to: u64,
        limit: u64,
        cancel: &CancellationToken,
    ) -> IdeResult<Vec<IncomingRevision>> {
        let repo = self.current_repository();
        self.log_of(&repo.url, &repo.path, self.root(), from, to, limit, cancel)
    }

    /// The files of `revisions` of `source_url` (`svn log -v`), newest first, each also given as
    /// its place in this working copy: what a merge from `source_url` changes of it (IntelliJ's
    /// To Be Merged details and its local changes intersection check).
    pub fn source_revisions(
        &self,
        source_url: &str,
        revisions: &[u64],
        cancel: &CancellationToken,
    ) -> IdeResult<Vec<IncomingRevision>> {
        self.source_revisions_per_call(source_url, revisions, SOURCE_REVISIONS_PER_CALL, cancel)
    }

    /// [`source_revisions`](Self::source_revisions), at most `per_call` revisions to one svn call.
    pub fn source_revisions_per_call(
        &self,
        source_url: &str,
        revisions: &[u64],
        per_call: usize,
        cancel: &CancellationToken,
    ) -> IdeResult<Vec<IncomingRevision>> {
        let source_url = validate_merge_source(source_url)?;
        let repository = self.current_repository();
        let rest = source_url.strip_prefix(repository.root_url.trim_end_matches('/')).unwrap_or_default();
        let repo_path = if rest.is_empty() { "/".to_owned() } else { unescape_url(rest) };
        let mut wanted = revisions.to_vec();
        wanted.sort_unstable();
        wanted.dedup();
        let mut found = Vec::new();
        // Only the revisions asked for (`-r N` for each), a bounded number per call: a pick of r100
        // and r5000 does not read what lies between them.
        for chunk in wanted.chunks(per_call.max(1)) {
            let mut argv = args(["log", "--xml", "-v"]);
            for revision in chunk {
                argv.extend(args(["-r", &revision.to_string()]));
            }
            argv.push("--".into());
            argv.push(url_target(source_url));
            let entries = xml::log(&self.remote(&argv, Some(cancel))?)?;
            found.extend(incoming_revisions(entries, &repo_path, self.root()));
        }
        found.sort_by_key(|r| std::cmp::Reverse(r.revision));
        Ok(found)
    }

    /// The newest `limit` revisions `from` to `to` of `url` (at `repo_path` in the repository),
    /// with their files; a file under `repo_path` is also given as its place under `local_root`.
    #[allow(clippy::too_many_arguments)]
    fn log_of(
        &self,
        url: &str,
        repo_path: &str,
        local_root: &Path,
        from: u64,
        to: u64,
        limit: u64,
        cancel: &CancellationToken,
    ) -> IdeResult<Vec<IncomingRevision>> {
        if from > to || limit == 0 {
            return Ok(Vec::new());
        }
        // Newest first, so the limit keeps the newest.
        let range = format!("{to}:{from}");
        let limit = limit.to_string();
        let argv =
            [args(["log", "--xml", "-v", "-r", &range, "--limit", &limit, "--"]), vec![url_target(url)]].concat();
        let entries = xml::log(&self.remote(&argv, Some(cancel))?)?;
        let mut out = incoming_revisions(entries, repo_path, local_root);
        out.sort_by_key(|a| std::cmp::Reverse(a.revision));
        Ok(out)
    }
}

/// Incoming remote change returned by [`WorkingCopy::incoming`].
#[derive(Clone, Debug, PartialEq)]
pub struct IncomingChange {
    pub path: String,
    pub rel_path: String,
    pub item: String,
    pub props: String,
    pub revision: Option<u64>,
    pub author: String,
    pub time_ms: f64,
    pub has_local_change: bool,
    pub locked_by: Option<String>,
}

/// A revision committed after a working copy's BASE (IntelliJ's Incoming changes): its files
/// as repository paths, and where they are in the working copy.
#[derive(Clone, Debug, PartialEq)]
pub struct IncomingRevision {
    pub revision: u64,
    pub author: String,
    pub time_ms: f64,
    pub message: String,
    pub paths: Vec<IncomingPath>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct IncomingPath {
    /// `A`, `D`, `M` or `R`.
    pub action: String,
    /// Repository path: `/trunk/a.txt`.
    pub path: String,
    /// The file in the working copy, for a path under the working copy's URL.
    pub local: Option<PathBuf>,
    /// `file`, `dir`, or empty from old servers.
    pub kind: String,
    /// The path and revision it was copied from (`svn copy`, or the new half of a move).
    pub copy_from: Option<(String, u64)>,
}
