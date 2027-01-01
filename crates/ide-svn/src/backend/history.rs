//! Revisions and the files of each.

use crate::cli::{args, target, url_target};
use crate::workspace::{BATCH, Rev, WorkingCopy};
use crate::xml;
use crate::xml::LogEntry;
use ide_core::{CancellationToken, IdeError, IdeResult};
use ide_vcs::{ChangeKind, ChangedFile, Commit};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub(super) fn revision_number(id: &str) -> IdeResult<u64> {
    id.trim()
        .trim_start_matches('r')
        .parse()
        .map_err(|_| IdeError::invalid(format!("{id} is not a Subversion revision")))
}

impl WorkingCopy {
    pub(super) fn revision_entry(&self, revision: u64) -> IdeResult<LogEntry> {
        self.log_entries(&[revision], true, None)?
            .remove(&revision)
            .ok_or_else(|| IdeError::not_found(format!("revision {revision} does not exist")))
    }

    /// `svn log -c` of `revisions` (`-v`: with their paths), asked of the working copy's own URL
    /// first: a server that authorizes by path may refuse the repository root (E175013) to a
    /// user who can read the project. Revisions it does not list (a change outside the working
    /// copy's history) are asked of the root. A failure is told only when nothing was read.
    pub(super) fn log_entries(
        &self,
        revisions: &[u64],
        verbose: bool,
        cancel: Option<&CancellationToken>,
    ) -> IdeResult<HashMap<u64, LogEntry>> {
        let repository = self.current_repository();
        let mut urls = vec![repository.url];
        if repository.root_url != urls[0] {
            urls.push(repository.root_url);
        }
        let mut out = HashMap::new();
        let mut failure = None;
        for url in urls {
            let missing: Vec<u64> = revisions.iter().copied().filter(|r| !out.contains_key(r)).collect();
            for chunk in missing.chunks(BATCH) {
                let list = chunk.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
                let mut argv = args(["log", "--xml", "-c", &list]);
                if verbose {
                    argv.push("-v".into());
                }
                argv.push(url_target(&url));
                match self.remote(&argv, cancel).and_then(|log| xml::log(&log)) {
                    Ok(entries) => out.extend(entries.into_iter().map(|e| (e.revision, e))),
                    Err(e) => {
                        failure.get_or_insert(e);
                        break;
                    }
                }
            }
        }
        match failure {
            Some(e) if out.is_empty() && !revisions.is_empty() => Err(e),
            _ => Ok(out),
        }
    }

    /// Paths a revision changed, as working-copy paths. A copy whose source the
    /// same revision deleted is a rename.
    pub(super) fn revision_files(&self, entry: &LogEntry) -> Vec<ChangedFile> {
        // A new folder's files are listed with it; a deleted or copied folder, or one whose
        // properties changed, is listed alone and stands for itself.
        let files: Vec<&xml::LogPath> =
            entry.paths.iter().filter(|p| !(p.kind == "dir" && p.action == "A" && p.copy_from.is_none())).collect();
        let deleted: HashSet<&str> = files.iter().filter(|p| p.action == "D").map(|p| p.path.as_str()).collect();
        let moved: HashSet<&str> = files
            .iter()
            .filter(|p| p.action == "A")
            .filter_map(|p| p.copy_from.as_ref().map(|(from, _)| from.as_str()))
            .filter(|from| deleted.contains(from))
            .collect();
        let mut out: Vec<ChangedFile> = files
            .iter()
            .filter(|p| !(p.action == "D" && moved.contains(p.path.as_str())))
            .map(|p| {
                let source = p.copy_from.as_ref().map(|(from, _)| from.as_str()).filter(|from| moved.contains(from));
                ChangedFile {
                    path: self.rel_of_repo_path(&p.path),
                    kind: match (p.action.as_str(), source) {
                        (_, Some(_)) => ChangeKind::Renamed,
                        ("A", None) => ChangeKind::Added,
                        ("D", None) => ChangeKind::Deleted,
                        _ => ChangeKind::Modified,
                    },
                    old_path: source.map(|from| self.rel_of_repo_path(from)),
                    link: None,
                }
            })
            .collect();
        out.sort_by(|a, b| a.path.cmp(&b.path));
        out
    }

    pub(crate) fn commit_of(entry: &LogEntry, older: Option<u64>) -> Commit {
        let id = entry.revision.to_string();
        let message = entry.message.trim_end().to_owned();
        Commit {
            short_id: id.clone(),
            id,
            parents: Vec::new(),
            graph_parents: Some(older.map(|o| vec![o.to_string()]).unwrap_or_default()),
            graph_dashed: Vec::new(),
            history_path: None,
            log_position: None,
            log_total: None,
            log_merge_time_ms: None,
            graph_boundary_parents: Vec::new(),
            on_current_branch: Some(true),
            containing_branches: Vec::new(),
            author: entry.author.clone(),
            // Subversion records a user name only.
            email: String::new(),
            committer: entry.author.clone(),
            committer_email: String::new(),
            time_ms: entry.time_ms,
            summary: message.lines().next().unwrap_or_default().to_owned(),
            message,
            message_truncated: false,
            refs: Vec::new(),
            commit_time_ms: entry.time_ms,
            dashed: Vec::new(),
        }
    }

    /// `svn diff --summarize` between `from` and `to` (`None` = the working copy).
    pub(super) fn summarize(&self, from: &Rev, to: Option<&Rev>) -> IdeResult<Vec<ChangedFile>> {
        let range = match to {
            Some(to) => format!("{}:{}", from.arg(), to.arg()),
            None => from.arg().to_owned(),
        };
        // Like `svn diff`, the summary reads a peg revision only against a repository revision.
        let pegged = matches!(from, Rev::Other(_)) || matches!(to, Some(Rev::Other(_)));
        let dot = if pegged { target(Path::new(".")) } else { ".".into() };
        let out = self.remote(&[args(["diff", "--summarize", "--xml", "-r", &range]), vec![dot]].concat(), None)?;
        let mut files: Vec<ChangedFile> = xml::summarize(&out)?
            .into_iter()
            .filter(|s| s.kind != "dir" && (s.item != "none" || s.props != "none"))
            .map(|s| ChangedFile {
                path: self.rel(&self.abs(&s.path)),
                kind: match s.item.as_str() {
                    "added" => ChangeKind::Added,
                    "deleted" => ChangeKind::Deleted,
                    _ => ChangeKind::Modified,
                },
                old_path: None,
                link: None,
            })
            .collect();
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(files)
    }
}
