//! GitHub views against the fake `gh` of `common/fake_gh.py` and real temporary repositories.

mod common;

use common::gh::fake_gh;
use common::{Rig, rig};
use gpui_kit::TestAppContext;
use ide_gpui::forge::{Account, AccountStatus, Forge, GitHub};
use std::path::Path;
use std::process::Command;

fn git_cli(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A trusted project whose `origin` is `github.com/me/app`.
fn github_project(cx: &mut TestAppContext) -> Rig {
    let mut rig = common::rig_prepared(cx, &[], false, |dir| {
        git_cli(dir, &["init", "-q", "-b", "main"]);
        git_cli(dir, &["remote", "add", "origin", "https://github.com/me/app.git"]);
    });
    rig.trust();
    rig
}

fn two_accounts() -> serde_json::Value {
    serde_json::json!({
        "accounts": [{"login": "alice", "active": true}, {"login": "bob", "active": false}],
        "access": {"alice": ["me/app"], "bob": []},
        "orgs": {"alice": ["acme"]},
    })
}

#[gpui_kit::test]
fn the_forge_reads_accounts_access_and_owners(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let gh = fake_gh(rig.dir.path(), two_accounts());
    let forge = GitHub;
    let accounts = forge.accounts().unwrap();
    assert_eq!(
        accounts.iter().map(|a| (a.login.as_str(), a.active)).collect::<Vec<_>>(),
        [("alice", true), ("bob", false)]
    );
    assert_eq!(forge.status(&accounts[0], Some("me/app")), AccountStatus::Ready);
    assert_eq!(forge.status(&accounts[1], Some("me/app")), AccountStatus::NoAccess("me/app".into()));
    assert_eq!(forge.status(&accounts[1], None), AccountStatus::Ready);
    let gone = Account { forge: "github", host: "github.com".into(), login: "carol".into(), active: false };
    assert!(matches!(forge.status(&gone, None), AccountStatus::NotLoggedIn(_)));
    assert_eq!(forge.owners(&accounts[0]).unwrap(), ["alice", "acme"]);
    assert!(forge.repo_exists(&accounts[0], "me/app").unwrap());
    assert!(!forge.repo_exists(&accounts[1], "me/app").unwrap());
    assert_eq!(gh.callers("repos/me/app"), ["alice", "bob", "alice", "bob"], "each call runs as its account");
    assert_eq!(forge.repo_of_remote("git@github.com:me/app.git").as_deref(), Some("me/app"));
    assert_eq!(forge.repo_of_remote("https://gitlab.com/me/app.git"), None);
}

#[gpui_kit::test]
fn the_accounts_page_shows_access_and_switches_the_project_account(cx: &mut TestAppContext) {
    let rig = github_project(cx);
    let gh = fake_gh(rig.dir.path(), two_accounts());
    let mut rig = rig;
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let page = rig.cx.update(|window, cx| ide_gpui::github::open_accounts(backend.clone(), window, cx));
    let probe = page.clone();
    rig.until("the accounts", |cx| probe.read_with(cx, |p, _| p.state().is_some() && !p.loading()));
    page.read_with(&rig.cx, |p, _| {
        let s = p.state().unwrap();
        assert_eq!(s.repo.as_deref(), Some("me/app"));
        assert_eq!(s.access_of("alice"), Some(&AccountStatus::Ready));
        assert_eq!(s.access_of("bob"), Some(&AccountStatus::NoAccess("me/app".into())));
        assert_eq!(s.status.configured_account, "");
        assert_eq!(s.status.effective_account.as_deref(), Some("alice"));
    });

    // Choosing bob: the project's gh calls (pull requests, commit checks) run as bob.
    rig.cx.update(|_, cx| page.update(cx, |p, cx| p.choose("bob".into(), cx)));
    let probe = page.clone();
    rig.until("bob", |cx| {
        probe.read_with(cx, |p, _| !p.loading() && p.state().is_some_and(|s| s.status.configured_account == "bob"))
    });
    let (host, w) = (backend.host.clone(), backend.window.clone());
    let request = || ide_github::GhApiRequest {
        method: "GET".into(),
        endpoint: "user".into(),
        body: None,
        paginate: false,
        host: None,
    };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let who = rt.block_on(ide_host::ops::github::gh_api(&host, &w, None, request())).unwrap();
    assert!(who.contains("bob"), "{who}");

    // Back to Automatic: gh's active account again.
    rig.cx.update(|_, cx| page.update(cx, |p, cx| p.choose(String::new(), cx)));
    let probe = page.clone();
    rig.until("automatic", |cx| {
        probe.read_with(cx, |p, _| !p.loading() && p.state().is_some_and(|s| s.status.configured_account.is_empty()))
    });
    let who = rt.block_on(ide_host::ops::github::gh_api(&host, &w, None, request())).unwrap();
    assert!(who.contains("alice"), "{who}");

    // An account added with `gh auth login` shows on Refresh, without a restart.
    gh.edit(|s| {
        s["accounts"].as_array_mut().unwrap().push(serde_json::json!({"login": "carol", "active": false}));
        s["access"]["carol"] = serde_json::json!(["me/app"]);
    });
    rig.cx.update(|_, cx| page.update(cx, |p, cx| p.refresh(cx)));
    let probe = page.clone();
    rig.until("carol", |cx| {
        probe.read_with(cx, |p, _| p.state().is_some_and(|s| s.access_of("carol") == Some(&AccountStatus::Ready)))
    });
}
