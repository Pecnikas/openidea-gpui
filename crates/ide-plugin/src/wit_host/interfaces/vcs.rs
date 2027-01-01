//! `vcs` and `commit`.

use crate::wit_host::*;

impl vcs::Host for StoreData {
    fn log(
        &mut self,
        project: Resource<ProjectRes>,
        path: Option<String>,
        limit: u32,
    ) -> Fallible<Vec<vcs::CommitInfo>> {
        if let Err(e) = self.require(Capability::VcsRead) {
            return Ok(Err(e));
        }
        let root = &self.table.get(&project)?.root;
        Ok(self
            .host
            .vcs_log(root, path.as_deref(), limit.min(1000), &self.cancel.token())
            .map(|v| {
                v.into_iter()
                    .map(|c| vcs::CommitInfo {
                        id: c.id,
                        short_id: c.short_id,
                        author: c.author,
                        author_email: c.author_email,
                        date: c.date,
                        subject: c.subject,
                        body: c.body,
                        parents: c.parents,
                    })
                    .collect()
            })
            .map_err(to_wit))
    }
    fn blame(&mut self, project: Resource<ProjectRes>, path: String) -> Fallible<Vec<vcs::BlameLine>> {
        if let Err(e) = self.require(Capability::VcsRead) {
            return Ok(Err(e));
        }
        let root = &self.table.get(&project)?.root;
        Ok(self
            .host
            .vcs_blame(self.client(), root, &path)
            .map(|v| {
                v.into_iter()
                    .map(|c| vcs::BlameLine {
                        line: c.line,
                        commit: c.commit,
                        author: c.author,
                        date: c.date,
                        summary: c.summary,
                    })
                    .collect()
            })
            .map_err(to_wit))
    }
    fn diff(
        &mut self,
        project: Resource<ProjectRes>,
        path: Option<String>,
        against: Option<String>,
    ) -> Fallible<Option<String>> {
        if let Err(e) = self.require(Capability::VcsRead) {
            return Ok(Err(e));
        }
        let root = &self.table.get(&project)?.root;
        Ok(self.host.vcs_diff(root, path.as_deref(), against.as_deref(), &self.cancel.token()).map_err(to_wit))
    }

    fn status(&mut self, project: Resource<ProjectRes>) -> Fallible<Option<vcs::RepositoryStatus>> {
        if let Err(e) = self.require(Capability::VcsRead) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        // A full working-tree status takes seconds in a large repository, and the plugin can't
        // make it cheaper: that time doesn't count against the call's wall-clock budget.
        let started = Instant::now();
        let status = self.host.vcs_status(&root);
        let waited = started.elapsed();
        self.deadline += waited;
        self.call_started += waited;
        Ok(status
            .map(|s| {
                s.map(|s| vcs::RepositoryStatus {
                    root: s.root,
                    branch: s.branch,
                    commit: s.commit,
                    upstream: s.upstream,
                    ahead: s.ahead,
                    behind: s.behind,
                    operation: s.operation,
                    changed_files: s.changed_files,
                })
            })
            .map_err(to_wit))
    }

    fn fetch(&mut self, project: Resource<ProjectRes>) -> Fallible<()> {
        if let Err(e) = self.require(Capability::VcsWrite) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        let token = self.cancel.token();
        Ok(self.host.vcs_fetch(&root, &token).map_err(to_wit))
    }

    fn mark_resolved(&mut self, project: Resource<ProjectRes>, path: String) -> Fallible<()> {
        if let Err(e) = self.require(Capability::VcsWrite) {
            return Ok(Err(e));
        }
        if let Err(e) = self.host.require_api("vcs.mark-resolved", 26) {
            return Ok(Err(to_wit(e)));
        }
        let root = self.table.get(&project)?.root.clone();
        let real = match self.resolve_in_project(&root, &path) {
            Ok(real) => real,
            Err(e) => {
                let e = if e.ends_with("no such file") { wit::Error::NotFound(e) } else { wit::Error::Invalid(e) };
                return Ok(Err(e));
            }
        };
        Ok(self.host.vcs_mark_resolved(self.client(), &root, &real).map_err(to_wit))
    }

    fn remotes(&mut self, project: Resource<ProjectRes>) -> Fallible<Vec<(String, String)>> {
        if let Err(e) = self.require(Capability::VcsRead) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        Ok(self.host.vcs_remotes(&root).map_err(to_wit))
    }

    fn roots(&mut self, project: Resource<ProjectRes>) -> Fallible<Vec<String>> {
        if let Err(e) = self.require(Capability::VcsRead) {
            return Ok(Err(e));
        }
        Ok(self.host.vcs_roots(&self.table.get(&project)?.root).map_err(to_wit))
    }

    fn repository_at(&mut self, project: Resource<ProjectRes>, path: String) -> Fallible<Option<vcs::RepositoryInfo>> {
        if let Err(e) = self.require(Capability::VcsRead) {
            return Ok(Err(e));
        }
        Ok(self
            .host
            .vcs_repository_at(&self.table.get(&project)?.root, &path)
            .map(|r| {
                r.map(|r| vcs::RepositoryInfo {
                    root: r.root,
                    relative_path: r.relative_path,
                    branch: r.branch,
                    commit: r.commit,
                    upstream: r.upstream,
                    ahead: r.ahead,
                    remotes: r.remotes,
                })
            })
            .map_err(to_wit))
    }
}

impl commit::Host for StoreData {
    fn pending_commit(&mut self) -> Fallible<Option<commit::CommitDraft>> {
        if let Err(e) = self.require(Capability::VcsRead) {
            return Ok(Err(e));
        }
        if let Err(e) = self.require_interactive() {
            return Ok(Err(e));
        }
        // Waiting for the window (saving, diffing) doesn't count against the call's budget.
        let client = self.invocation.client.clone();
        let started = Instant::now();
        let draft = self.host.pending_commit(client.as_deref(), &self.cancel.token());
        let waited = started.elapsed();
        self.deadline += waited;
        self.call_started += waited;
        Ok(draft.map(|d| d.map(commit_draft_to_wit)).map_err(to_wit))
    }

    fn set_commit_message(&mut self, revision: u64, message: String) -> Fallible<()> {
        if let Err(e) = self.require(Capability::VcsWrite) {
            return Ok(Err(e));
        }
        if let Err(e) = self.require_interactive() {
            return Ok(Err(e));
        }
        if message.len() > MAX_COMMIT_MESSAGE {
            return Ok(Err(wit::Error::Invalid(format!("a commit message is at most {MAX_COMMIT_MESSAGE} bytes"))));
        }
        let client = self.invocation.client.clone();
        Ok(self.host.set_commit_message(client.as_deref(), revision, message).map_err(to_wit))
    }
}

/// Longest commit message a plugin may set.
const MAX_COMMIT_MESSAGE: usize = 64 << 10;

pub(crate) fn commit_draft_to_wit(d: crate::types::CommitDraft) -> commit::CommitDraft {
    commit::CommitDraft {
        revision: d.revision,
        message: d.message,
        amend: d.amend,
        changes: d
            .changes
            .into_iter()
            .map(|c| commit::CommitChange {
                repository: c.repository,
                path: c.path,
                old_path: c.old_path,
                status: c.status,
                diff: c.diff,
                truncated: c.truncated,
            })
            .collect(),
    }
}
