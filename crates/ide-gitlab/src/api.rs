//! The calls the IDE makes, one method each. `project` is a numeric id or a
//! `group/sub/project` path.

use crate::client::Client;
use crate::model::*;
use ide_core::{IdeError, IdeResult};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// A project id for a URL path: `group/project` → `group%2Fproject`.
pub fn project_id(project: &str) -> String {
    url::form_urlencoded::byte_serialize(project.trim_matches('/').as_bytes()).collect()
}

fn mr(project: &str, iid: u64) -> String {
    format!("projects/{}/merge_requests/{iid}", project_id(project))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProjectFilter {
    /// Projects the user is a member of (directly or through a group).
    #[default]
    Member,
    Owned,
    Starred,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectQuery {
    pub filter: ProjectFilter,
    pub search: String,
    pub limit: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MrState {
    #[default]
    Opened,
    Merged,
    Closed,
    All,
}

impl MrState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Opened => "opened",
            Self::Merged => "merged",
            Self::Closed => "closed",
            Self::All => "all",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MrQuery {
    pub state: MrState,
    pub author: Option<String>,
    pub reviewer: Option<String>,
    pub assignee: Option<String>,
    pub labels: Vec<String>,
    pub search: String,
    /// Only the merge requests from this branch.
    pub source_branch: Option<String>,
    pub limit: usize,
}

impl MrQuery {
    pub fn params(&self) -> Vec<(&'static str, String)> {
        let mut q = vec![
            ("state", self.state.as_str().to_owned()),
            ("order_by", "updated_at".to_owned()),
            ("sort", "desc".to_owned()),
        ];
        if let Some(a) = self.author.as_deref().filter(|s| !s.is_empty()) {
            q.push(("author_username", a.trim_start_matches('@').to_owned()));
        }
        if let Some(r) = self.reviewer.as_deref().filter(|s| !s.is_empty()) {
            q.push(("reviewer_username", r.trim_start_matches('@').to_owned()));
        }
        if let Some(a) = self.assignee.as_deref().filter(|s| !s.is_empty()) {
            q.push(("assignee_username", a.trim_start_matches('@').to_owned()));
        }
        if !self.labels.is_empty() {
            q.push(("labels", self.labels.join(",")));
        }
        if !self.search.trim().is_empty() {
            q.push(("search", self.search.trim().to_owned()));
        }
        if let Some(b) = self.source_branch.as_deref().filter(|s| !s.is_empty()) {
            q.push(("source_branch", b.to_owned()));
        }
        q
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreateProject {
    pub name: String,
    /// None: the user's own namespace.
    pub namespace_id: Option<u64>,
    /// `private`, `internal` or `public`.
    pub visibility: String,
    pub description: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreateMergeRequest {
    pub source_branch: String,
    pub target_branch: String,
    pub title: String,
    pub description: String,
    pub assignee_ids: Vec<u64>,
    pub reviewer_ids: Vec<u64>,
    pub labels: Vec<String>,
    pub draft: bool,
    pub remove_source_branch: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergeOptions {
    pub squash: bool,
    pub remove_source_branch: bool,
    /// Merge when the pipeline succeeds (auto-merge) instead of now.
    pub when_pipeline_succeeds: bool,
    /// The head the user saw; the server refuses the merge if the branch moved.
    pub sha: Option<String>,
    pub squash_commit_message: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SnippetFile {
    pub file_path: String,
    pub content: String,
}

/// The pipeline of one commit as the Git Log shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommitPipeline {
    /// Lower case REST status (`success`, `failed`, `running`, …).
    pub status: String,
    pub web_url: String,
    /// `(stage, status)` in order.
    pub stages: Vec<(String, String)>,
}

/// Title + state of an issue or merge request (link hover).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Titled {
    pub title: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub web_url: String,
}

impl Client {
    pub async fn current_user(&self) -> IdeResult<User> {
        self.get("user", &[]).await
    }

    /// The scopes of a personal access token; for an OAuth token, those of `oauth/token/info`.
    pub async fn token_scopes(&self) -> IdeResult<Vec<String>> {
        match self.get::<TokenInfo>("personal_access_tokens/self", &[]).await {
            Ok(info) => Ok(info.scopes),
            Err(e) => match self.get_root("oauth/token/info").await {
                Ok(v) => Ok(v
                    .get("scope")
                    .or_else(|| v.get("scopes"))
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect())
                    .unwrap_or_default()),
                Err(_) => Err(e),
            },
        }
    }

    pub async fn projects(&self, q: &ProjectQuery) -> IdeResult<Vec<Project>> {
        let mut params = vec![
            ("order_by", "last_activity_at".to_owned()),
            ("archived", "false".to_owned()),
            ("simple", "true".to_owned()),
        ];
        params.push(match q.filter {
            ProjectFilter::Member => ("membership", "true".to_owned()),
            ProjectFilter::Owned => ("owned", "true".to_owned()),
            ProjectFilter::Starred => ("starred", "true".to_owned()),
        });
        if !q.search.trim().is_empty() {
            params.push(("search", q.search.trim().to_owned()));
            params.push(("search_namespaces", "true".to_owned()));
        }
        self.get_all("projects", &params, q.limit.max(1)).await
    }

    pub async fn project(&self, project: &str) -> IdeResult<Project> {
        self.get(&format!("projects/{}", project_id(project)), &[]).await
    }

    /// Namespaces the user can create projects in (their own and groups with that right).
    pub async fn namespaces(&self) -> IdeResult<Vec<Namespace>> {
        self.get_all("namespaces", &[("min_access_level", "30".to_owned())], 200).await
    }

    pub async fn create_project(&self, req: &CreateProject) -> IdeResult<Project> {
        let name = req.name.trim();
        if name.is_empty() {
            return Err(IdeError::invalid("enter a project name"));
        }
        let mut body = json!({ "name": name, "path": slug(name), "visibility": req.visibility });
        if let Some(ns) = req.namespace_id {
            body["namespace_id"] = json!(ns);
        }
        if !req.description.trim().is_empty() {
            body["description"] = json!(req.description.trim());
        }
        self.send(Method::POST, "projects", Some(body)).await
    }

    pub async fn merge_requests(&self, project: &str, q: &MrQuery) -> IdeResult<Vec<MergeRequest>> {
        let path = format!("projects/{}/merge_requests", project_id(project));
        self.get_all(&path, &q.params(), q.limit.max(1)).await
    }

    pub async fn merge_request(&self, project: &str, iid: u64) -> IdeResult<MergeRequest> {
        self.get(&mr(project, iid), &[]).await
    }

    pub async fn approvals(&self, project: &str, iid: u64) -> IdeResult<Approvals> {
        self.get(&format!("{}/approvals", mr(project, iid)), &[]).await
    }

    /// The changed files; `…/diffs` (GitLab 15.7+), else the older `…/changes`.
    pub async fn mr_diffs(&self, project: &str, iid: u64) -> IdeResult<Vec<FileDiff>> {
        match self.get_all(&format!("{}/diffs", mr(project, iid)), &[], 3000).await {
            Ok(files) => Ok(files),
            Err(e) if e.kind == ide_core::error::ErrorKind::NotFound => {
                #[derive(Deserialize)]
                struct Changes {
                    changes: Vec<FileDiff>,
                }
                let c: Changes = self.get(&format!("{}/changes", mr(project, iid)), &[]).await?;
                Ok(c.changes)
            }
            Err(e) => Err(e),
        }
    }

    pub async fn mr_commits(&self, project: &str, iid: u64) -> IdeResult<Vec<Commit>> {
        self.get_all(&format!("{}/commits", mr(project, iid)), &[], 500).await
    }

    pub async fn mr_discussions(&self, project: &str, iid: u64) -> IdeResult<Vec<Discussion>> {
        self.get_all(&format!("{}/discussions", mr(project, iid)), &[], 2000).await
    }

    pub async fn mr_pipelines(&self, project: &str, iid: u64) -> IdeResult<Vec<Pipeline>> {
        self.get_all(&format!("{}/pipelines", mr(project, iid)), &[], 50).await
    }

    /// A new thread: general when `position` is none, else on that diff line.
    pub async fn create_discussion(
        &self,
        project: &str,
        iid: u64,
        body: &str,
        position: Option<&Position>,
    ) -> IdeResult<Discussion> {
        let body = non_empty(body)?;
        let mut json = json!({ "body": body });
        if let Some(p) = position {
            json["position"] = serde_json::to_value(p).map_err(|e| IdeError::internal(e.to_string()))?;
        }
        self.send(Method::POST, &format!("{}/discussions", mr(project, iid)), Some(json)).await
    }

    pub async fn reply(&self, project: &str, iid: u64, discussion: &str, body: &str) -> IdeResult<Note> {
        let body = non_empty(body)?;
        let path = format!("{}/discussions/{discussion}/notes", mr(project, iid));
        self.send(Method::POST, &path, Some(json!({ "body": body }))).await
    }

    pub async fn resolve(&self, project: &str, iid: u64, discussion: &str, resolved: bool) -> IdeResult<Discussion> {
        let path = format!("{}/discussions/{discussion}", mr(project, iid));
        self.send(Method::PUT, &path, Some(json!({ "resolved": resolved }))).await
    }

    pub async fn approve(&self, project: &str, iid: u64, sha: Option<&str>) -> IdeResult<()> {
        let body = sha.map(|s| json!({ "sha": s }));
        self.send_ignoring(Method::POST, &format!("{}/approve", mr(project, iid)), body).await
    }

    pub async fn unapprove(&self, project: &str, iid: u64) -> IdeResult<()> {
        self.send_ignoring(Method::POST, &format!("{}/unapprove", mr(project, iid)), None).await
    }

    pub async fn merge(&self, project: &str, iid: u64, opts: &MergeOptions) -> IdeResult<MergeRequest> {
        let mut body = json!({
            "squash": opts.squash,
            "should_remove_source_branch": opts.remove_source_branch,
        });
        if opts.when_pipeline_succeeds {
            // `merge_when_pipeline_succeeds` is what GitLab before 17.11 reads; newer ones take
            // `auto_merge` and still accept the old name.
            body["merge_when_pipeline_succeeds"] = json!(true);
            body["auto_merge"] = json!(true);
        }
        if let Some(sha) = &opts.sha {
            body["sha"] = json!(sha);
        }
        if let Some(msg) = opts.squash_commit_message.as_deref().filter(|m| !m.trim().is_empty()) {
            body["squash_commit_message"] = json!(msg);
        }
        self.send(Method::PUT, &format!("{}/merge", mr(project, iid)), Some(body)).await
    }

    /// Cancels "merge when pipeline succeeds".
    /// The answer is a merge request or, from newer servers, only `{"status":"success"}`.
    pub async fn cancel_auto_merge(&self, project: &str, iid: u64) -> IdeResult<()> {
        self.send_ignoring(Method::POST, &format!("{}/cancel_merge_when_pipeline_succeeds", mr(project, iid)), None)
            .await
    }

    /// Marks the merge request draft or ready by its title's `Draft:` prefix, as GitLab's web page does.
    pub async fn set_draft(&self, project: &str, iid: u64, title: &str, draft: bool) -> IdeResult<MergeRequest> {
        let title = draft_title(title, draft);
        self.send(Method::PUT, &mr(project, iid), Some(json!({ "title": title }))).await
    }

    pub async fn create_merge_request(&self, project: &str, req: &CreateMergeRequest) -> IdeResult<MergeRequest> {
        if req.title.trim().is_empty() {
            return Err(IdeError::invalid("the title must not be empty"));
        }
        if req.source_branch.trim().is_empty() || req.target_branch.trim().is_empty() {
            return Err(IdeError::invalid("choose the source and target branches"));
        }
        if req.source_branch.trim() == req.target_branch.trim() {
            return Err(IdeError::invalid("the source and target branches are the same"));
        }
        let mut body = json!({
            "source_branch": req.source_branch.trim(),
            "target_branch": req.target_branch.trim(),
            "title": draft_title(&req.title, req.draft),
            "description": req.description,
            "remove_source_branch": req.remove_source_branch,
        });
        if !req.assignee_ids.is_empty() {
            body["assignee_ids"] = json!(req.assignee_ids);
        }
        if !req.reviewer_ids.is_empty() {
            body["reviewer_ids"] = json!(req.reviewer_ids);
        }
        if !req.labels.is_empty() {
            body["labels"] = json!(req.labels.join(","));
        }
        self.send(Method::POST, &format!("projects/{}/merge_requests", project_id(project)), Some(body)).await
    }

    pub async fn labels(&self, project: &str) -> IdeResult<Vec<Label>> {
        self.get_all(&format!("projects/{}/labels", project_id(project)), &[], 500).await
    }

    /// Members who can be assignees and reviewers.
    pub async fn project_users(&self, project: &str, search: &str) -> IdeResult<Vec<User>> {
        let mut q = Vec::new();
        if !search.trim().is_empty() {
            q.push(("search", search.trim().to_owned()));
        }
        self.get_all(&format!("projects/{}/users", project_id(project)), &q, 100).await
    }

    pub async fn branches(&self, project: &str) -> IdeResult<Vec<Branch>> {
        self.get_all(&format!("projects/{}/repository/branches", project_id(project)), &[], 500).await
    }

    /// Pipelines of the project, newest first; `git_ref` narrows to a branch.
    pub async fn pipelines(&self, project: &str, git_ref: Option<&str>, limit: usize) -> IdeResult<Vec<Pipeline>> {
        let mut q = vec![("order_by", "id".to_owned()), ("sort", "desc".to_owned())];
        if let Some(r) = git_ref.filter(|r| !r.is_empty()) {
            q.push(("ref", r.to_owned()));
        }
        self.get_all(&format!("projects/{}/pipelines", project_id(project)), &q, limit.max(1)).await
    }

    pub async fn pipeline(&self, project: &str, id: u64) -> IdeResult<Pipeline> {
        self.get(&format!("projects/{}/pipelines/{id}", project_id(project)), &[]).await
    }

    /// The jobs of a pipeline, latest attempt of each.
    pub async fn pipeline_jobs(&self, project: &str, id: u64) -> IdeResult<Vec<Job>> {
        let path = format!("projects/{}/pipelines/{id}/jobs", project_id(project));
        self.get_all(&path, &[("include_retried", "false".to_owned())], 1000).await
    }

    pub async fn job(&self, project: &str, id: u64) -> IdeResult<Job> {
        self.get(&format!("projects/{}/jobs/{id}", project_id(project)), &[]).await
    }

    /// The raw log with ANSI colours and section markers ([`crate::parse_trace`]).
    pub async fn job_trace(&self, project: &str, id: u64) -> IdeResult<String> {
        self.get_text(&format!("projects/{}/jobs/{id}/trace", project_id(project))).await
    }

    pub async fn retry_job(&self, project: &str, id: u64) -> IdeResult<Job> {
        self.send(Method::POST, &format!("projects/{}/jobs/{id}/retry", project_id(project)), None).await
    }

    pub async fn cancel_job(&self, project: &str, id: u64) -> IdeResult<Job> {
        self.send(Method::POST, &format!("projects/{}/jobs/{id}/cancel", project_id(project)), None).await
    }

    /// Starts a manual job.
    pub async fn play_job(&self, project: &str, id: u64) -> IdeResult<Job> {
        self.send(Method::POST, &format!("projects/{}/jobs/{id}/play", project_id(project)), None).await
    }

    pub async fn retry_pipeline(&self, project: &str, id: u64) -> IdeResult<Pipeline> {
        self.send(Method::POST, &format!("projects/{}/pipelines/{id}/retry", project_id(project)), None).await
    }

    pub async fn cancel_pipeline(&self, project: &str, id: u64) -> IdeResult<Pipeline> {
        self.send(Method::POST, &format!("projects/{}/pipelines/{id}/cancel", project_id(project)), None).await
    }

    /// The latest pipeline of each of `shas` (one GraphQL request), with its stages.
    pub async fn commit_pipelines(&self, project: &str, shas: &[String]) -> IdeResult<Vec<Option<CommitPipeline>>> {
        if shas.is_empty() {
            return Ok(Vec::new());
        }
        let (query, variables) = commit_pipelines_query(project, shas);
        let data = self.graphql(&query, variables).await?;
        Ok(parse_commit_pipelines(&data, self.server(), shas.len()))
    }

    pub async fn issue(&self, project: &str, iid: u64) -> IdeResult<Titled> {
        self.get(&format!("projects/{}/issues/{iid}", project_id(project)), &[]).await
    }

    pub async fn merge_request_title(&self, project: &str, iid: u64) -> IdeResult<Titled> {
        self.get(&mr(project, iid), &[]).await
    }

    /// A snippet of `project`, or a personal one when `project` is none.
    pub async fn create_snippet(
        &self,
        project: Option<&str>,
        title: &str,
        visibility: &str,
        files: &[SnippetFile],
    ) -> IdeResult<Snippet> {
        let title = non_empty(title).map_err(|_| IdeError::invalid("enter a title"))?;
        if files.is_empty() || files.iter().all(|f| f.content.is_empty()) {
            return Err(IdeError::invalid("the snippet is empty"));
        }
        let files: Vec<Value> =
            files.iter().map(|f| json!({ "file_path": f.file_path, "content": f.content })).collect();
        let body = json!({ "title": title, "visibility": visibility, "files": files });
        let path = match project {
            Some(p) => format!("projects/{}/snippets", project_id(p)),
            None => "snippets".to_owned(),
        };
        self.send(Method::POST, &path, Some(body)).await
    }
}

fn non_empty(text: &str) -> IdeResult<&str> {
    let t = text.trim();
    if t.is_empty() { Err(IdeError::invalid("the comment is empty")) } else { Ok(text) }
}

/// The path GitLab derives from a name: lower case, runs of other characters as `-`.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '.') {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches(|c| c == '-' || c == '.').to_owned()
}

const DRAFT_PREFIXES: [&str; 4] = ["Draft:", "[Draft]", "(Draft)", "WIP:"];

/// `title` with or without the `Draft: ` prefix.
pub fn draft_title(title: &str, draft: bool) -> String {
    let mut bare = title.trim();
    loop {
        let before = bare;
        for p in DRAFT_PREFIXES {
            if bare.get(..p.len()).is_some_and(|head| head.eq_ignore_ascii_case(p)) {
                bare = bare[p.len()..].trim_start();
            }
        }
        if before == bare {
            break;
        }
    }
    if draft { format!("Draft: {bare}") } else { bare.to_owned() }
}

pub(crate) fn commit_pipelines_query(project: &str, shas: &[String]) -> (String, Value) {
    let params: String = (0..shas.len()).map(|i| format!(", $s{i}: String!")).collect();
    let fields: String = (0..shas.len())
        .map(|i| {
            format!(
                "c{i}: pipelines(sha: $s{i}, first: 1) {{ nodes {{ status path stages {{ nodes {{ name status }} }} }} }} "
            )
        })
        .collect();
    let query = format!("query($path: ID!{params}) {{ project(fullPath: $path) {{ {fields}}} }}");
    let mut vars = json!({ "path": project.trim_matches('/') });
    for (i, sha) in shas.iter().enumerate() {
        vars[format!("s{i}")] = json!(sha);
    }
    (query, vars)
}

pub(crate) fn parse_commit_pipelines(data: &Value, server: &str, n: usize) -> Vec<Option<CommitPipeline>> {
    (0..n)
        .map(|i| {
            let node = data.pointer(&format!("/project/c{i}/nodes/0"))?;
            let status = node.get("status")?.as_str()?.to_ascii_lowercase();
            let path = node.get("path").and_then(Value::as_str).unwrap_or_default();
            let stages = node
                .pointer("/stages/nodes")
                .and_then(Value::as_array)
                .map(|nodes| {
                    nodes
                        .iter()
                        .filter_map(|s| {
                            Some((
                                s.get("name")?.as_str()?.to_owned(),
                                s.get("status").and_then(Value::as_str).unwrap_or_default().to_ascii_lowercase(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let origin =
                url::Url::parse(server).map(|u| u.origin().ascii_serialization()).unwrap_or_else(|_| server.to_owned());
            Some(CommitPipeline { status, web_url: format!("{origin}{path}"), stages })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_titles_toggle_every_prefix_gitlab_knows() {
        assert_eq!(draft_title("Fix it", true), "Draft: Fix it");
        assert_eq!(draft_title("Draft: Fix it", true), "Draft: Fix it");
        assert_eq!(draft_title("draft: [Draft] WIP: Fix it", false), "Fix it");
        assert_eq!(draft_title("(Draft) Fix it", false), "Fix it");
        assert_eq!(draft_title("Drafting docs", false), "Drafting docs");
        assert_eq!(draft_title("修复登录", true), "Draft: 修复登录");
    }

    #[test]
    fn slugs_and_ids_are_url_safe() {
        assert_eq!(slug("My New App!"), "my-new-app");
        assert_eq!(slug(" a.b_c "), "a.b_c");
        assert_eq!(project_id("group/sub/app"), "group%2Fsub%2Fapp");
        assert_eq!(project_id("42"), "42");
    }

    #[test]
    fn mr_filters_become_api_parameters() {
        let q = MrQuery {
            state: MrState::Merged,
            author: Some("@alice".into()),
            labels: vec!["bug".into(), "ui".into()],
            search: " crash ".into(),
            source_branch: Some("feature/x".into()),
            ..Default::default()
        };
        let p = q.params();
        assert!(p.contains(&("state", "merged".into())));
        assert!(p.contains(&("author_username", "alice".into())));
        assert!(p.contains(&("labels", "bug,ui".into())));
        assert!(p.contains(&("search", "crash".into())));
        assert!(p.contains(&("source_branch", "feature/x".into())));
        assert!(!p.iter().any(|(k, _)| *k == "reviewer_username"));
    }

    #[test]
    fn commit_pipeline_answers_map_in_order() {
        let (query, vars) = commit_pipelines_query("g/p", &["a".into(), "b".into()]);
        assert!(query.contains("c1: pipelines(sha: $s1, first: 1)"));
        assert_eq!(vars["s1"], "b");
        let data = json!({ "project": {
            "c0": { "nodes": [{ "status": "FAILED", "path": "/g/p/-/pipelines/7",
                     "stages": { "nodes": [{ "name": "build", "status": "success" }, { "name": "test", "status": "failed" }] } }] },
            "c1": { "nodes": [] } } });
        let got = parse_commit_pipelines(&data, "https://gl.example/gitlab", 2);
        let first = got[0].as_ref().unwrap();
        assert_eq!(first.status, "failed");
        assert_eq!(first.web_url, "https://gl.example/g/p/-/pipelines/7");
        assert_eq!(first.stages, vec![("build".into(), "success".into()), ("test".into(), "failed".into())]);
        assert!(got[1].is_none());
    }
}
