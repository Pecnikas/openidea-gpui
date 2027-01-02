//! Where the calls go and what they carry: through a stand-in for `gh`, and through the API against a local server.

use ide_core::project_env::{GitAccess, GitHubAccess, GitHubLogin, GitHubVia, TokenSource, set_github_access};
use ide_core::{CancellationToken, IdeResult};
use ide_github::review::{NewThread, PrChange, Side, Viewed};
use ide_github::{
    CreatePullRequest, GhApiRequest, PrListQuery, PrStateFilter, RepoBranch, RepoId, ReviewEvent, Target,
};
use ide_gitlab::mock::MockServer;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// One account for every host the closure names.
struct Accounts {
    hosts: Vec<(String, GitHubVia)>,
    token: TokenSource,
}

impl GitHubAccess for Accounts {
    fn key(&self) -> String {
        format!("{:?}", self.hosts)
    }
    fn login(&self, host: &str) -> IdeResult<Option<GitHubLogin>> {
        let found = self.hosts.iter().find(|(h, _)| h == host);
        Ok(found.map(|(_, via)| GitHubLogin { login: "bob".into(), via: via.clone(), token: self.token.clone() }))
    }
    fn git(&self) -> GitAccess {
        GitAccess::default()
    }
}

fn bob() -> TokenSource {
    Arc::new(|_| Ok("gho_bob".into()))
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A repository with one commit whose `origin` is `url`.
fn repository(base: &Path, url: &str) -> PathBuf {
    let dir = base.join("app");
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "first"]);
    git(&dir, &["remote", "add", "origin", url]);
    dir
}

/// A `gh` that logs its arguments, input and token and prints `answer`.
#[cfg(unix)]
fn fake_gh(base: &Path, answer: &str) -> PathBuf {
    let (gh, log) = (base.join("gh"), base.join("log"));
    std::fs::write(base.join("answer"), answer).unwrap();
    let text = format!(
        "#!/bin/sh\necho \"ARGS $*\" >> '{log}'\necho \"TOKEN $GH_TOKEN\" >> '{log}'\n\
         case \"$*\" in *'--input -'*) echo \"INPUT $(cat)\" >> '{log}';; esac\n\
         case \"$1\" in repo) echo '{{\"nameWithOwner\":\"me/app\",\"url\":\"https://ghe.example.com/me/app\"}}';; \
         *) cat '{answer}';; esac\n",
        log = log.display(),
        answer = base.join("answer").display()
    );
    ide_core::script::write_executable_script(&gh, text);
    // SAFETY: nextest runs each test in a process of its own.
    unsafe {
        std::env::set_var("OPENIDEA_GH", &gh);
        std::env::remove_var("GH_TOKEN");
    }
    log
}

#[cfg(unix)]
#[test]
fn every_gh_call_names_the_host_of_the_repository() {
    let dir = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(dir.path()).unwrap();
    let log = fake_gh(&base, "{}");
    let root = repository(&base, "git@ghe.example.com:me/app.git");
    // The project chose an account of github.com.
    let hosts = vec![("github.com".to_owned(), GitHubVia::Cli)];
    set_github_access(&root, Some(Arc::new(Accounts { hosts, token: bob() })));

    let target = Target::of(&root).unwrap();
    assert_eq!((target.host.as_str(), target.uses_gh()), ("ghe.example.com", true));
    ide_github::add_comment(&target, 7, "a remark").unwrap();
    ide_github::submit_review(&target, 7, ReviewEvent::Comment, "a review").unwrap();
    let _ = ide_github::view(&target, 7);
    let request = GhApiRequest {
        method: "POST".into(),
        endpoint: "repos/{owner}/{repo}/pulls/7/comments".into(),
        body: Some(r#"{"body":"on a line"}"#.into()),
        paginate: false,
        host: None,
    };
    ide_github::api(&root, &request).unwrap();
    let text = std::fs::read_to_string(&log).unwrap();
    let calls: Vec<&str> = text.lines().filter(|l| l.starts_with("ARGS") && !l.starts_with("ARGS repo")).collect();
    assert_eq!(calls.len(), 4, "{text}");
    for call in &calls {
        let named = call.contains("--hostname ghe.example.com") || call.contains("--repo ghe.example.com/me/app");
        assert!(named, "{call}");
        assert!(!call.contains("remark") && !call.contains("a review") && !call.contains("on a line"), "{call}");
    }
    assert!(calls[3].contains("repos/me/app/pulls/7/comments"));
    assert!(text.contains("a remark") && text.contains("on a line"), "the texts go through the input: {text}");
    assert!(!text.contains("gho_bob"), "the account of github.com is not for this server: {text}");

    // A server that is named goes before the project's.
    let other = GhApiRequest { host: Some("github.com".into()), endpoint: "user".into(), ..request };
    ide_github::api(&root, &other).unwrap();
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("--hostname github.com") && text.contains("TOKEN gho_bob"), "{text}");
}

#[cfg(unix)]
#[test]
fn checking_out_a_pull_request_is_plain_git() {
    let dir = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(dir.path()).unwrap();
    let root = repository(&base, "https://github.com/me/app.git");
    // The pull request's commit, as a fetch of `refs/pull/7/head` leaves it.
    git(&root, &["checkout", "-q", "--detach"]);
    std::fs::write(root.join("b.txt"), "two\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "second"]);
    let sha = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["checkout", "-q", "main"]);
    let hook = root.join(".git/hooks/post-checkout");
    ide_core::script::write_executable_script(&hook, "#!/bin/sh\nenv > ../hook-env\n");
    let fork = json!({"full_name": "eve/app", "clone_url": "https://github.com/eve/app.git",
                      "ssh_url": "git@github.com:eve/app.git"});
    let pull = |branch: &str, can_push: bool| {
        json!({"head": {"ref": branch, "sha": sha, "user": {"login": "eve"}, "repo": fork},
               "maintainer_can_modify": can_push, "base": {"repo": {"default_branch": "main"}}})
        .to_string()
    };
    fake_gh(&base, &pull("fix", true));
    let hosts = vec![("github.com".to_owned(), GitHubVia::Cli)];
    set_github_access(&root, Some(Arc::new(Accounts { hosts, token: bob() })));
    let cancel = CancellationToken::new();
    let checkout = || {
        let head = ide_github::pull_request_head(&Target::of(&root).unwrap(), 7).unwrap();
        ide_github::checkout_head(&root, &head, &cancel, &|_| {}).unwrap();
        git(&root, &["rev-parse", "--abbrev-ref", "HEAD"])
    };
    assert_eq!(checkout(), "fix");
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), sha);
    let env = std::fs::read_to_string(base.join("hook-env")).unwrap();
    assert!(!env.contains("gho_bob") && !env.contains("GH_TOKEN"), "the hook has a token");
    // The maintainers may push to the fork's branch.
    assert_eq!(git(&root, &["config", "branch.fix.remote"]), "https://github.com/eve/app.git");
    assert_eq!(git(&root, &["config", "branch.fix.merge"]), "refs/heads/fix");

    // Again, from behind: the branch moves on.
    git(&root, &["reset", "-q", "--hard", "HEAD~1"]);
    git(&root, &["switch", "-q", "main"]);
    assert_eq!(checkout(), "fix");
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), sha);

    // A fork's `main` is not this repository's.
    std::fs::write(base.join("answer"), pull("main", false)).unwrap();
    assert_eq!(checkout(), "eve/main");
    assert_eq!(git(&root, &["config", "branch.eve/main.merge"]), "refs/pull/7/head");
    assert_ne!(git(&root, &["rev-parse", "main"]), sha);

    // A branch with work of its own is left as it is.
    git(&root, &["switch", "-q", "fix"]);
    git(&root, &["reset", "-q", "--hard", "main"]);
    git(&root, &["commit", "-q", "--allow-empty", "-m", "own"]);
    std::fs::write(base.join("answer"), pull("fix", true)).unwrap();
    let head = ide_github::pull_request_head(&Target::of(&root).unwrap(), 7).unwrap();
    let err = ide_github::checkout_head(&root, &head, &cancel, &|_| {}).unwrap_err();
    assert!(err.message.contains("fix has commits"), "{}", err.message);
}

struct Api {
    server: MockServer,
    _rt: tokio::runtime::Runtime,
}

impl Api {
    fn start() -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        Self { server: rt.block_on(MockServer::start()), _rt: rt }
    }

    fn target(&self, token: TokenSource) -> Target {
        let host = self.server.url.trim_start_matches("http://").to_owned();
        let hosts = vec![(host.clone(), GitHubVia::Ide { server: self.server.url.clone() })];
        let repo = RepoId { host, owner: "me".into(), name: "app".into() };
        Target::here(Arc::new(Accounts { hosts, token }), repo).unwrap().expect("an account of the IDE")
    }

    /// Answers each GraphQL request with the next of `answers`.
    fn graphql(&self, answers: Vec<Value>) {
        let left = Mutex::new(answers.into_iter());
        self.server.on_each("POST", "/api/graphql", move |_| {
            (200, left.lock().unwrap().next().expect("one more answer").to_string())
        });
    }

    fn sent(&self) -> Vec<Value> {
        self.server.requests_to("POST", "/api/graphql").iter().map(|r| r.json()).collect()
    }
}

#[test]
fn a_refused_token_is_replaced_once_and_pages_are_followed() {
    let api = Api::start();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let token: TokenSource = Arc::new(move |refused| {
        seen.lock().unwrap().push(refused.map(str::to_owned));
        Ok(if refused.is_some() { "gho_new".into() } else { "gho_old".into() })
    });
    let next = format!("<{}/api/v3/repos/me/app/pulls/7/comments?page=2>; rel=\"next\"", api.server.url);
    let comment = |id: u64| json!([{"id": id, "path": "a.txt", "line": 1, "body": "x", "user": {"login": "eve"}}]);
    let path = "/api/v3/repos/me/app/pulls/7/comments";
    let first = comment(1).to_string();
    api.server.on_each("GET", path, |_| (401, r#"{"message":"Bad credentials"}"#.into()));
    let target = api.target(token);
    let err = ide_github::review_comments(&target, 7).unwrap_err();
    assert!(matches!(ide_github::classify_failure(&err.message), ide_github::GhAvailability::NotLoggedIn { .. }));
    assert_eq!(*asked.lock().unwrap(), [None, Some("gho_old".to_owned())]);
    let tokens: Vec<_> =
        api.server.requests_to("GET", path).iter().map(|r| r.header("authorization").unwrap().to_owned()).collect();
    assert_eq!(tokens, ["Bearer gho_old", "Bearer gho_new"]);

    api.server.on_with_headers("GET", path, 200, &[("Link", &next)], &first);
    api.server.on("GET", &format!("{path}?page=2"), 200, &comment(2).to_string());
    let all = ide_github::review_comments(&target, 7).unwrap();
    assert_eq!(all.iter().map(|c| c.id).collect::<Vec<_>>(), [1, 2]);
}

#[test]
fn errors_read_like_those_of_gh() {
    let api = Api::start();
    let target = api.target(bob());
    let missing = ide_github::pull_request_head(&target, 9).unwrap_err();
    assert!(missing.message.ends_with("(HTTP 404)") && missing.kind == ide_core::error::ErrorKind::NotFound);
    let sso = [("X-GitHub-SSO", "required; url=https://github.com/orgs/acme/sso?x=1")];
    api.server.on_with_headers("GET", "/api/v3/repos/me/app/pulls/9", 403, &sso, r#"{"message":"SAML enforcement"}"#);
    let refused = ide_github::pull_request_head(&target, 9).unwrap_err();
    assert!(refused.message.contains("https://github.com/orgs/acme/sso?x=1"), "{}", refused.message);
    let request = GhApiRequest {
        method: "GET".into(),
        endpoint: "user".into(),
        body: None,
        paginate: false,
        host: Some("github.com".into()),
    };
    assert!(ide_github::api_of(&target, &request).is_err(), "another server than the account's");
}

#[test]
fn pull_requests_are_listed_by_activity_and_read_page_by_page() {
    let api = Api::start();
    let target = api.target(bob());
    let pull = |n: u32| {
        json!({"number": n, "title": "Fix", "author": null, "state": "OPEN", "isDraft": false,
               "labels": {"nodes": [{"name": "bug", "color": "f00"}]}, "reviewDecision": null})
    };
    let last = json!({"hasNextPage": false, "endCursor": null});
    api.graphql(vec![
        json!({"data": {"repository": {"pullRequests": {"nodes": [pull(1)], "pageInfo": {"hasNextPage": true, "endCursor": "c1"}}}}}),
        json!({"data": {"repository": {"pullRequests": {"nodes": [pull(2)], "pageInfo": last}}}}),
        json!({"data": {"search": {"nodes": [pull(3)], "pageInfo": last}}}),
        json!({"data": {"repository": {"pullRequests": {"nodes": [pull(4)], "pageInfo": last}}}}),
        json!({"data": {"search": {"nodes": [pull(4)], "pageInfo": last}}}),
    ]);
    let mut query = PrListQuery {
        state: PrStateFilter::Open,
        author_me: false,
        review_requested: false,
        assignee_me: false,
        search: String::new(),
        limit: 100,
    };
    let list = ide_github::list(&target, &query).unwrap();
    assert_eq!(list.iter().map(|p| (p.number, p.author.as_str())).collect::<Vec<_>>(), [(1, "ghost"), (2, "ghost")]);
    (query.author_me, query.search) = (true, "crash".into());
    assert_eq!(ide_github::list(&target, &query).unwrap()[0].number, 3);
    let sent = api.sent();
    assert!(sent[0]["query"].as_str().unwrap().contains("UPDATED_AT"));
    assert_eq!(sent[1]["variables"]["after"], "c1");
    assert_eq!(sent[2]["variables"]["query"], "repo:me/app is:pr is:open author:@me crash sort:updated-desc");

    // Merged pull requests have a filter of their own.
    (query.state, query.author_me, query.search) = (PrStateFilter::Closed, false, String::new());
    ide_github::list(&target, &query).unwrap();
    query.search = "sort:created-asc".into();
    ide_github::list(&target, &query).unwrap();
    let sent = api.sent();
    assert_eq!(sent[3]["variables"]["states"], json!(["CLOSED"]));
    assert_eq!(sent[4]["variables"]["query"], "repo:me/app is:pr is:closed is:unmerged sort:created-asc");

    let commit = |oid: &str| {
        json!({"commit": {"oid": oid, "messageHeadline": "One", "messageBody": "", "committedDate": "2024-01-01T00:00:00Z",
                          "authors": {"nodes": [{"name": "Eve", "user": {"login": "eve"}}]}}})
    };
    let check = json!({"__typename": "CheckRun", "name": "test", "status": "COMPLETED", "conclusion": "SUCCESS",
                       "detailsUrl": "https://x/1", "checkSuite": {"workflowRun": {"workflow": {"name": "CI"}}}});
    let status = json!({"__typename": "StatusContext", "context": "legacy", "state": "FAILURE", "targetUrl": null});
    let mut first = pull(7);
    for (key, value) in [
        ("headRefOid", json!("h")),
        ("baseRefOid", json!("b")),
        ("commits", json!({"nodes": [commit("1")], "pageInfo": {"hasNextPage": true, "endCursor": "k1"}})),
        (
            "files",
            json!({"nodes": [{"path": "a.txt", "additions": 1, "deletions": 0, "changeType": "ADDED"}], "pageInfo": last}),
        ),
        ("comments", json!({"nodes": [], "pageInfo": last})),
        (
            "reviews",
            json!({"nodes": [{"author": {"login": "ann"}, "body": "", "state": "APPROVED", "submittedAt": "2024-01-02T00:00:00Z"}], "pageInfo": last}),
        ),
        ("reviewRequests", json!({"nodes": [{"requestedReviewer": {"slug": "core", "name": "Core"}}]})),
        ("assignees", json!({"nodes": [{"login": "me"}]})),
        (
            "head",
            json!({"nodes": [{"commit": {"statusCheckRollup": {"contexts": {"nodes": [check, status], "pageInfo": last}}}}]}),
        ),
    ] {
        first[key] = value;
    }
    api.graphql(vec![
        json!({"data": {"repository": {"pullRequest": first}}}),
        json!({"data": {"repository": {"pullRequest": {"commits": {"nodes": [commit("2")], "pageInfo": last}}}}}),
    ]);
    let details = ide_github::view(&target, 7).unwrap();
    assert_eq!(
        details.commits.iter().map(|c| (c.oid.as_str(), c.author.as_str())).collect::<Vec<_>>(),
        [("1", "eve"), ("2", "eve")]
    );
    let checks: Vec<_> = details.checks.iter().map(|c| (c.name.as_str(), c.workflow.as_deref())).collect();
    assert_eq!(checks, [("legacy", None), ("test", Some("CI"))]);
    let reviewers: Vec<_> = details.reviewers.iter().map(|r| (r.login.as_str(), r.state.as_str())).collect();
    assert_eq!(reviewers, [("ann", "APPROVED"), ("core", "REQUESTED")]);
    assert_eq!((details.head_oid.as_str(), details.assignees.len(), details.files.len()), ("h", 1, 1));
    let second = api.sent().last().unwrap()["query"].as_str().unwrap().to_owned();
    assert!(second.contains("after:\"k1\"") && !second.contains("files"), "{second}");
}

#[test]
fn a_pull_request_is_created_from_a_fork_with_its_owner() {
    let api = Api::start();
    let target = api.target(bob());
    api.server.on("POST", "/api/v3/repos/me/app/pulls", 201, r#"{"html_url":"https://x/me/app/pull/9"}"#);
    let new = CreatePullRequest {
        title: " Add ".into(),
        body: "Details".into(),
        base: "main".into(),
        draft: true,
        push: false,
    };
    let head = |owner: &str| RepoBranch { owner: Some(owner.into()), branch: "feature".into() };
    assert_eq!(ide_github::create(&target, &new, &head("eve")).unwrap(), "https://x/me/app/pull/9");
    ide_github::create(&target, &new, &head("Me")).unwrap();
    let sent: Vec<Value> = api.server.requests_to("POST", "/api/v3/repos").iter().map(|r| r.json()).collect();
    assert_eq!(
        sent[0],
        json!({"title": "Add", "body": "Details", "base": "main", "head": "eve:feature", "draft": true})
    );
    assert_eq!(sent[1]["head"], "feature");
    assert!(ide_github::create(&target, &CreatePullRequest { title: " ".into(), ..new }, &head("me")).is_err());
}

#[test]
fn a_review_has_threads_viewed_files_and_changes() {
    let api = Api::start();
    let target = api.target(bob());
    let comment = |id: &str| {
        json!({"id": id, "fullDatabaseId": "5000000000", "author": {"login": "eve"}, "body": "Why?", "state": "PENDING",
               "viewerCanUpdate": true})
    };
    let last = json!({"hasNextPage": false, "endCursor": null});
    let thread = json!({"id": "T1", "path": "a.txt", "isResolved": true, "resolvedBy": {"login": "me"}, "isOutdated": false,
        "line": 5, "startLine": 3, "originalLine": 5, "originalStartLine": 3, "diffSide": "LEFT", "startDiffSide": "LEFT",
        "subjectType": "LINE", "viewerCanReply": true, "viewerCanResolve": false, "viewerCanUnresolve": true,
        "comments": {"nodes": [comment("C1")], "pageInfo": {"hasNextPage": true, "endCursor": "k"}}});
    api.graphql(vec![
        json!({"data": {"repository": {"pullRequest": {
            "id": "PR", "isDraft": true, "viewerCanUpdate": true, "viewerCanEnableAutoMerge": true,
            "viewerCanDisableAutoMerge": false, "autoMergeRequest": {"mergeMethod": "SQUASH", "enabledBy": {"login": "me"}},
            "reviews": {"nodes": [{"id": "R0", "viewerDidAuthor": false}, {"id": "R1", "viewerDidAuthor": true}]},
            "reviewThreads": {"nodes": [thread], "pageInfo": last},
            "files": {"nodes": [{"path": "a.txt", "viewerViewedState": "DISMISSED"}], "pageInfo": last}}}}}),
        json!({"data": {"node": {"comments": {"nodes": [comment("C2")], "pageInfo": last}}}}),
    ]);
    let state = ide_github::review::state(&target, 7).unwrap();
    assert_eq!((state.id.as_str(), state.is_draft, state.pending_review.as_deref()), ("PR", true, Some("R1")));
    let thread = &state.threads[0];
    assert_eq!((thread.line, thread.start_line, thread.side, thread.resolved), (Some(5), Some(3), Side::Left, true));
    assert_eq!(thread.comments.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["C1", "C2"]);
    assert_eq!((thread.comments[0].database_id, thread.comments[0].pending), (Some(5_000_000_000), true));
    assert_eq!(state.files[0].state, Viewed::Dismissed);

    let answer = json!({"data": {"addPullRequestReviewThread": {"thread": {"id": "T2"}}}});
    let done = |name: &str| json!({"data": {name: {"clientMutationId": null}}});
    let denied = json!({"data": {"enablePullRequestAutoMerge": null}, "errors": [{"message": "Pull request is in clean status"}]});
    api.graphql(vec![answer, done("resolveReviewThread"), done("markFileAsViewed"), denied]);
    let new = NewThread {
        path: "a.txt".into(),
        body: "Two lines".into(),
        line: Some(4),
        side: Side::Right,
        start: Some((3, Side::Right)),
    };
    let change = |c: PrChange| ide_github::review::change(&target, &c);
    assert_eq!(
        change(PrChange::AddThread { review: "R1".into(), thread: new.clone() }).unwrap().as_deref(),
        Some("T2")
    );
    change(PrChange::Resolve { thread: "T1".into(), resolved: true }).unwrap();
    change(PrChange::SetViewed { pull_request: "PR".into(), path: "a.txt".into(), viewed: true }).unwrap();
    let merge = PrChange::EnableAutoMerge {
        pull_request: "PR".into(),
        method: ide_github::review::MergeMethod::Squash,
        head: "h".into(),
        title: None,
        message: None,
    };
    assert!(change(merge).unwrap_err().message.contains("clean status"));
    assert!(
        change(PrChange::AddThread { review: "R1".into(), thread: NewThread { body: " ".into(), ..new } }).is_err()
    );
    let sent = api.sent();
    let sent = &sent[sent.len() - 4..];
    assert_eq!(
        sent[0]["variables"]["input"],
        json!({"pullRequestReviewId": "R1", "path": "a.txt", "body": "Two lines", "line": 4, "side": "RIGHT",
               "startLine": 3, "startSide": "RIGHT"})
    );
    assert!(sent[1]["query"].as_str().unwrap().starts_with("mutation($input:ResolveReviewThreadInput!)"));
    assert_eq!(sent[3]["variables"]["input"]["expectedHeadOid"], "h");
}
