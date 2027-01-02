//! Signing in to GitHub and GitLab with OAuth, against a local server: getting, renewing, losing and withdrawing
//! the tokens, and what the calls and git commands of a project make of them.

use crate::common::host_config;
use ide_core::error::ErrorKind;
use ide_core::{CancellationToken, IdeResult};
use ide_github::GhAvailability;
use ide_gitlab::mock::{MockServer, Recorded};
use ide_gitlab::{Account, AuthMethod, Credential};
use ide_host::Host;
use ide_host::github_accounts::{GitHubAccount, GitHubAccounts, SignedOut};
use ide_host::gitlab::GitLab;
use ide_ssh::secrets::testing::{files_containing, use_memory_store};
use serde_json::json;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// A GitHub of its own at `{server}`, as an Enterprise Server is, that hands out tokens `gho_1`, `gho_2`, …
/// lasting `lasts` seconds, each with a refresh token that works once. Only the newest access token is accepted.
struct FakeGitHub {
    server: MockServer,
    issued: Arc<Mutex<u32>>,
}

impl FakeGitHub {
    async fn start(lasts: i64) -> Self {
        let server = MockServer::start().await;
        let issued = Arc::new(Mutex::new(0));
        let code = json!({"device_code": "dev", "user_code": "WDJB-MJHT", "expires_in": 900, "interval": 0,
                          "verification_uri": format!("{}/login/device", server.url)});
        server.on("POST", "/login/device/code", 200, &code.to_string());
        let count = issued.clone();
        server.on_each("POST", "/login/oauth/access_token", move |request| {
            let mut count = count.lock().unwrap();
            if request.body.contains("grant_type=refresh_token") {
                let spent = !request.body.contains(&format!("refresh_token=ghr_{count}"));
                if spent || *count == 0 {
                    return (200, json!({"error": "bad_refresh_token"}).to_string());
                }
            }
            *count += 1;
            let tokens = json!({"access_token": format!("gho_{count}"), "refresh_token": format!("ghr_{count}"),
                                "expires_in": lasts});
            (200, tokens.to_string())
        });
        let fake = Self { server, issued };
        fake.signed("GET", "/api/v3/user", |_| json!({"login": "alice"}));
        fake.signed("POST", "/api/graphql", |request| {
            if request.body.contains("viewer{login}") {
                return json!({"data": {"viewer": {"login": "alice"}, "repository": {
                    "nameWithOwner": "me/app", "url": "http://x/me/app", "defaultBranchRef": {"name": "main"},
                    "viewerPermission": "WRITE"}}});
            }
            let pull = json!({"number": 7, "title": "Fix", "author": {"login": "bob"}, "state": "OPEN",
                              "labels": {"nodes": [{"name": "bug", "color": "ff0000"}]}, "reviewDecision": null});
            json!({"data": {"repository": {"pullRequests": {"nodes": [pull], "pageInfo": {"hasNextPage": false}}}}})
        });
        fake
    }

    /// A route that only the newest access token opens.
    fn signed(&self, method: &str, path: &str, answer: fn(&Recorded) -> serde_json::Value) {
        let issued = self.issued.clone();
        self.server.on_each(method, path, move |request| {
            let wanted = format!("Bearer gho_{}", issued.lock().unwrap());
            match request.header("authorization") {
                Some(sent) if sent == wanted => (200, answer(request).to_string()),
                _ => (401, r#"{"message":"Bad credentials"}"#.into()),
            }
        });
    }

    fn sign_in(&self, accounts: &Arc<GitHubAccounts>) -> IdeResult<GitHubAccount> {
        let pending = accounts.begin(&self.server.url, "client-1")?;
        assert_eq!(pending.user_code(), "WDJB-MJHT");
        assert_eq!(pending.page(), format!("{}/login/device", self.server.url));
        accounts.finish(&pending, &CancellationToken::new()).map(|(account, _)| account)
    }

    fn refreshes(&self) -> usize {
        let asked = self.server.requests_to("POST", "/login/oauth/access_token");
        asked.iter().filter(|r| r.body.contains("grant_type=refresh_token")).count()
    }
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

/// A trusted project open in `main` whose `origin` is `url`.
fn project(host: &Host, base: &Path, url: &str) -> std::path::PathBuf {
    let dir = base.join("app");
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "first"]);
    git(&dir, &["remote", "add", "origin", url]);
    host.trust.inherit(&dir).unwrap();
    host.open_project("main", &dir).unwrap();
    dir
}

/// No GitHub CLI that works, nor a token of this machine's own.
fn without_gh() {
    // SAFETY: nextest runs each test in a process of its own.
    unsafe {
        std::env::set_var("OPENIDEA_GH", "/nonexistent/gh");
        std::env::remove_var("GH_TOKEN");
        std::env::remove_var("GITHUB_TOKEN");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signed_in_account_lists_pull_requests_without_gh_and_survives_a_restart() {
    use_memory_store();
    without_gh();
    let dir = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(dir.path()).unwrap();
    let github = FakeGitHub::start(28_800).await;
    let host = Arc::new(Host::new(host_config(&base)));
    project(&host, &base, &format!("{}/me/app.git", github.server.url));
    let accounts = host.github.clone();
    let account = tokio::task::block_in_place(|| github.sign_in(&accounts)).unwrap();
    assert_eq!((account.login.as_str(), account.signed_out), ("alice", false));
    assert!(files_containing(&base, "gho_1").is_empty() && files_containing(&base, "ghr_1").is_empty());

    for round in ["signed in", "after a restart"] {
        let host = match round {
            "signed in" => host.clone(),
            _ => {
                let host = Arc::new(Host::new(host_config(&base)));
                host.trust.inherit(&base.join("app")).unwrap();
                host.open_project("main", &base.join("app")).unwrap();
                host
            }
        };
        let found = ide_host::ops::github::gh_availability(&host, "main", None).await.unwrap();
        let GhAvailability::Ready { repo, login } = found else { panic!("{round}: {found:?}") };
        assert_eq!((repo.name_with_owner.as_str(), login.as_deref()), ("me/app", Some("alice")));
        let query = ide_github::PrListQuery {
            state: ide_github::PrStateFilter::Open,
            author_me: false,
            review_requested: false,
            assignee_me: false,
            search: String::new(),
            limit: 30,
        };
        let list = ide_host::ops::github::gh_pr_list(&host, "main", None, query).await.unwrap();
        assert_eq!(list.iter().map(|p| (p.number, p.labels.len())).collect::<Vec<_>>(), [(7, 1)], "{round}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ending_or_refused_token_is_renewed_once_for_everybody() {
    use_memory_store();
    let dir = tempfile::tempdir().unwrap();
    // Every token ends within the minute in which it is renewed early.
    let github = FakeGitHub::start(30).await;
    let first = Arc::new(GitHubAccounts::new(dir.path()));
    let account = tokio::task::block_in_place(|| github.sign_in(&first)).unwrap();
    assert_eq!(tokio::task::block_in_place(|| first.token(&account.id, None)).unwrap(), "gho_2");

    // Two processes with one data folder: each has its own memory, and a refresh token works once.
    let second = Arc::new(GitHubAccounts::new(dir.path()));
    let before = github.refreshes();
    let calls: Vec<_> = [&first, &second, &first, &second]
        .into_iter()
        .map(|accounts| {
            let (accounts, id) = (accounts.clone(), account.id.clone());
            tokio::task::spawn_blocking(move || accounts.token(&id, None))
        })
        .collect();
    for call in calls {
        assert!(call.await.unwrap().unwrap().starts_with("gho_"));
    }
    assert!(github.refreshes() > before);
    for accounts in [&first, &second] {
        assert!(!accounts.account(&account.id).unwrap().signed_out);
        tokio::task::block_in_place(|| accounts.token(&account.id, None)).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_another_process_has_renewed_is_taken_over_after_a_refusal() {
    use_memory_store();
    without_gh();
    let dir = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(dir.path()).unwrap();
    let github = FakeGitHub::start(28_800).await;
    let host = Host::new(host_config(&base));
    project(&host, &base, &format!("{}/me/app.git", github.server.url));
    let account = tokio::task::block_in_place(|| github.sign_in(&host.github)).unwrap();
    let other = Arc::new(GitHubAccounts::new(&base.join("data")));
    let token = tokio::task::block_in_place(|| other.token(&account.id, Some("gho_1"))).unwrap();
    assert_eq!((token.as_str(), github.refreshes()), ("gho_2", 1));

    // This process still remembers gho_1, which the server now refuses.
    let found = ide_host::ops::github::gh_availability(&host, "main", None).await.unwrap();
    assert!(matches!(found, GhAvailability::Ready { .. }), "{found:?}");
    assert_eq!(github.refreshes(), 1, "nobody spends the new refresh token");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_renewal_asks_to_sign_in_again_and_keeps_the_account() {
    use_memory_store();
    without_gh();
    let dir = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(dir.path()).unwrap();
    let github = FakeGitHub::start(28_800).await;
    let host = Host::new(host_config(&base));
    project(&host, &base, &format!("{}/me/app.git", github.server.url));
    let account = tokio::task::block_in_place(|| github.sign_in(&host.github)).unwrap();
    // The user withdrew the access on GitHub's page: no token works any more.
    *github.issued.lock().unwrap() = 50;
    let found = ide_host::ops::github::gh_availability(&host, "main", None).await.unwrap();
    assert!(matches!(&found, GhAvailability::NotLoggedIn { message } if message.contains("again")), "{found:?}");
    let kept = host.github.account(&account.id).unwrap();
    assert!(kept.signed_out);

    // Signing in again is the same account.
    let again = tokio::task::block_in_place(|| github.sign_in(&host.github)).unwrap();
    assert_eq!((again.id, again.signed_out), (account.id, false));
    assert_eq!(host.github.accounts().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn log_out_withdraws_the_tokens_or_says_where_to() {
    use_memory_store();
    let dir = tempfile::tempdir().unwrap();
    let github = FakeGitHub::start(28_800).await;
    github.server.on("POST", "/api/v3/credentials/revoke", 202, "{}");
    let accounts = Arc::new(GitHubAccounts::new(dir.path()));
    let account = tokio::task::block_in_place(|| github.sign_in(&accounts)).unwrap();
    let out = tokio::task::block_in_place(|| accounts.sign_out(&account.id)).unwrap();
    assert_eq!(out, SignedOut::Withdrawn);
    let asked = &github.server.requests_to("POST", "/api/v3/credentials/revoke")[0];
    assert_eq!(asked.json()["credentials"], json!(["gho_1", "ghr_1"]));
    assert!(asked.header("authorization").is_none(), "GitHub refuses a signed request");
    assert!(accounts.accounts().is_empty());
    let gone = tokio::task::block_in_place(|| accounts.token(&account.id, None)).unwrap_err();
    assert_eq!(gone.kind, ErrorKind::NotFound);

    let account = tokio::task::block_in_place(|| github.sign_in(&accounts)).unwrap();
    github.server.on("POST", "/api/v3/credentials/revoke", 503, "");
    let out = tokio::task::block_in_place(|| accounts.sign_out(&account.id)).unwrap();
    let page = format!("{}/settings/applications", github.server.url);
    assert_eq!(out, SignedOut::DeletedHere { page });
    assert!(accounts.accounts().is_empty());
}

/// The app's askpass helper as a script, and the server it asks.
#[cfg(unix)]
fn askpass(base: &Path) -> ide_ssh::askpass::AskpassServer {
    let python = std::process::Command::new("python3").args(["-c", "import sys; print(sys.executable)"]).output();
    let python = String::from_utf8(python.unwrap().stdout).unwrap().trim().to_owned();
    let helper = base.join("askpass");
    let script = r#"#!PYTHON
import json, os, socket, sys
port, ticket, prompt = int(os.environ["PORT"]), os.environ.get("SCOPE"), sys.argv[1]
if sys.platform.startswith("linux") and ticket:
    s = socket.socket(socket.AF_UNIX)
    s.connect("\0openidea-git-%d" % port)
    s.sendall((json.dumps([ticket, prompt]) + "\n").encode())
else:
    s = socket.create_connection(("127.0.0.1", port))
    s.sendall((json.dumps({"scope": ticket, "token": os.environ.get("TOKEN", ""), "prompt": prompt}) + "\n").encode())
answer = json.loads(s.makefile().readline() or "{}").get("answer")
if answer is None:
    sys.exit(1)
print(answer)
"#;
    let script = script
        .replace("PYTHON", &python)
        .replace("\"PORT\"", &format!("{:?}", ide_ssh::askpass::PORT_ENV))
        .replace("\"SCOPE\"", &format!("{:?}", ide_core::process::ASKPASS_SCOPE_ENV))
        .replace("\"TOKEN\"", &format!("{:?}", ide_ssh::askpass::TOKEN_ENV));
    ide_core::script::write_executable_script(&helper, script);
    let asked = Arc::new(|prompt: ide_ssh::askpass::AskpassPrompt| panic!("asked the user: {}", prompt.prompt));
    let server = ide_ssh::askpass::AskpassServer::start(python.into(), asked).unwrap();
    let mut env = server.env();
    env.retain(|(key, _)| [ide_ssh::askpass::PORT_ENV, ide_ssh::askpass::TOKEN_ENV].contains(&key.as_str()));
    env.push(("GIT_ASKPASS".into(), helper.display().to_string()));
    ide_vcs::set_askpass_env(env);
    server
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn fetch_and_push_run_as_the_signed_in_account_and_hooks_see_no_token() {
    use base64::Engine as _;
    use_memory_store();
    without_gh();
    let dir = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(dir.path()).unwrap();
    let _askpass = askpass(&base);
    let github = FakeGitHub::start(28_800).await;
    let issued = github.issued.clone();
    github.server.on_with_headers("GET", "/me/app.git/info/refs", 401, &[("WWW-Authenticate", "Basic realm=x")], "");
    let host = Host::new(host_config(&base));
    let root = project(&host, &base, &format!("{}/me/app.git", github.server.url));
    // Another helper of the user must neither answer nor be given the token.
    git(&root, &["config", "credential.helper", "!f() { cat > ../stored; echo username=x; echo password=other; }; f"]);
    tokio::task::block_in_place(|| github.sign_in(&host.github)).unwrap();
    *issued.lock().unwrap() = 1;
    let cancel = CancellationToken::new();
    let repo = host.project("main").unwrap().repos().primary().cloned().unwrap();
    let _ = tokio::task::block_in_place(|| repo.fetch_remote("origin", &cancel, &|_| {}));
    let sent: Vec<_> = github
        .server
        .requests_to("GET", "/me/app.git/info/refs")
        .iter()
        .filter_map(|r| r.header("authorization").map(str::to_owned))
        .collect();
    let wanted = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("alice:gho_1"));
    assert_eq!(sent.first(), Some(&wanted));
    assert!(!base.join("stored").exists());

    // A hook prints its environment: the token isn't there.
    let hook = root.join(".git/hooks/post-checkout");
    ide_core::script::write_executable_script(&hook, "#!/bin/sh\nenv > ../hook-env\n");
    tokio::task::block_in_place(|| repo.create_branch("work", None, true)).unwrap();
    let env = std::fs::read_to_string(base.join("hook-env")).unwrap();
    assert!(!env.contains("gho_1") && !env.contains("GH_TOKEN"), "the hook has a token");
}

/// GitLab accounts of two processes, one token endpoint that takes each refresh token once.
#[tokio::test(flavor = "multi_thread")]
async fn two_processes_renew_one_gitlab_account_and_both_stay_signed_in() {
    use_memory_store();
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::with_fixtures().await;
    let current = Arc::new(Mutex::new(1));
    let issued = current.clone();
    server.on_each("POST", "/oauth/token", move |request| {
        let mut n = issued.lock().unwrap();
        if !request.body.contains(&format!("refresh_token=r{n}&")) {
            return (400, json!({"error": "invalid_grant", "error_description": "spent"}).to_string());
        }
        *n += 1;
        let tokens = json!({"access_token": format!("a{n}"), "refresh_token": format!("r{n}"), "expires_in": 7200,
                            "created_at": 4_000_000_000i64});
        (200, tokens.to_string())
    });
    let newest = current.clone();
    server.on_each("GET", "/api/v4/user", move |request| {
        match request.header("authorization") == Some(&format!("Bearer a{}", newest.lock().unwrap())) {
            true => (200, ide_gitlab::mock::fixture::USER.into()),
            false => (401, r#"{"message":"401 Unauthorized"}"#.into()),
        }
    });
    let account = Account {
        id: "a".into(),
        server: server.url.clone(),
        username: "alice".into(),
        name: String::new(),
        avatar_url: None,
        auth: AuthMethod::OAuth,
        scopes: vec![],
        ca_pem: None,
        oauth_app_id: Some("app".into()),
        signed_out: false,
    };
    let ended = Credential::OAuth { access_token: "a1".into(), refresh_token: Some("r1".into()), expires_at: Some(10) };
    let (one, two) = (Arc::new(GitLab::new(dir.path())), Arc::new(GitLab::new(dir.path())));
    one.save(account.clone(), &ended).unwrap();
    assert!(two.credential("a").is_some(), "the second process has read the old pair");
    let (a, b) = tokio::join!(one.client(&account), two.client(&account));
    let (a, b) = (a.unwrap(), b.unwrap());
    a.current_user().await.unwrap();
    b.current_user().await.unwrap();
    assert_eq!(server.requests_to("POST", "/oauth/token").len(), 1);

    // The server ends the token early: each renews or takes over what the other got.
    *current.lock().unwrap() = 2;
    server.on("GET", "/api/v4/personal_access_tokens/self", 401, "{}");
    let asked = server.requests_to("POST", "/oauth/token").len();
    let _ = a.token_scopes().await;
    assert_eq!(server.requests_to("POST", "/oauth/token").len(), asked + 1, "once after a 401");
    b.current_user().await.unwrap();
    assert!(!one.account("a").unwrap().signed_out);

    // Refused for good: the account stays and says so.
    *current.lock().unwrap() = 90;
    let err = b.current_user().await.unwrap_err();
    assert!(err.message.contains("again"), "{}", err.message);
    assert!(one.account("a").unwrap().signed_out);
    assert!(one.client(&account).await.unwrap_err().message.contains("again"));
}

#[tokio::test(flavor = "multi_thread")]
async fn gitlab_signs_in_with_a_code_and_log_out_withdraws_oauth_tokens_only() {
    use_memory_store();
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::with_fixtures().await;
    let gitlab = GitLab::new(dir.path());
    let cancel = CancellationToken::new();
    let old = gitlab.login_device(&server.url, "app", "", |_| {}, &cancel).await.unwrap_err();
    assert!(old.message.contains("17.9"), "{}", old.message);

    let code = json!({"device_code": "dev", "user_code": "0A44L90H", "expires_in": 300, "interval": 0,
                      "verification_uri": format!("{}/oauth/device", server.url)});
    server.on("POST", "/oauth/authorize_device", 200, &code.to_string());
    let tokens =
        json!({"access_token": "a1", "refresh_token": "r1", "expires_in": 7200, "created_at": 4_000_000_000i64});
    server.on("POST", "/oauth/token", 200, &tokens.to_string());
    server.on("POST", "/oauth/revoke", 200, "{}");
    let shown = Arc::new(Mutex::new(String::new()));
    let seen = shown.clone();
    let show = move |code: &ide_gitlab::oauth::DeviceCode| *seen.lock().unwrap() = code.user_code.clone();
    let (account, _) = gitlab.login_device(&server.url, "app", "", show, &cancel).await.unwrap();
    assert_eq!((shown.lock().unwrap().as_str(), account.username.as_str()), ("0A44L90H", "user1"));
    assert_eq!(gitlab.sign_out(&account.id).await.unwrap(), SignedOut::Withdrawn);
    let revoked: Vec<_> = server.requests_to("POST", "/oauth/revoke").iter().map(|r| r.body.clone()).collect();
    assert_eq!(revoked, ["client_id=app&token=r1", "client_id=app&token=a1"]);

    let (token, _) = gitlab.add_token(&server.url, "glpat-1", "").await.unwrap();
    assert_eq!(gitlab.sign_out(&token.id).await.unwrap(), SignedOut::Withdrawn);
    assert_eq!(server.requests_to("POST", "/oauth/revoke").len(), 2, "a personal access token may be used elsewhere");

    let (account, _) = gitlab.login_device(&server.url, "app", "", |_| {}, &cancel).await.unwrap();
    server.on("POST", "/oauth/revoke", 500, "");
    let out = gitlab.sign_out(&account.id).await.unwrap();
    assert!(matches!(out, SignedOut::DeletedHere { page } if page.starts_with(&server.url)));
    assert!(gitlab.accounts().accounts.is_empty());
}
