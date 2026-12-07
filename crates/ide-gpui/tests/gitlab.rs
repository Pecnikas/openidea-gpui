//! GitLab in the window, against a mock GitLab serving recorded gitlab.com answers.

mod common;

use common::{Rig, rig};
use gpui_kit::{AppContext as _, Entity};
use ide_gitlab::mock::MockServer;
use ide_gpui::gitlab::accounts::{AccountsDialog, Check, Mode};

struct Mock {
    server: MockServer,
    _rt: tokio::runtime::Runtime,
}

fn mock(setup: impl FnOnce(&MockServer)) -> Mock {
    ide_ssh::secrets::testing::use_memory_store();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let server = rt.block_on(MockServer::with_fixtures());
    setup(&server);
    Mock { server, _rt: rt }
}

fn dialog(rig: &Rig) -> Entity<AccountsDialog> {
    rig.ws.read_with(&rig.cx, |w, _| w.gitlab_accounts().clone())
}

fn add_token(rig: &mut Rig, d: &Entity<AccountsDialog>, server: &str, token: &str) {
    let (server, token) = (server.to_owned(), token.to_owned());
    rig.cx.update(|window, cx| {
        d.update(cx, |d, cx| {
            d.open(window, cx);
            d.show_mode(Mode::AddToken, window, cx);
            d.server_input().update(cx, |i, cx| i.set_value(server, window, cx));
            d.token_input().update(cx, |i, cx| i.set_value(token, window, cx));
            d.add_token(cx);
        })
    });
}

#[gpui_kit::test]
fn an_account_added_with_a_token_is_checked_and_can_be_removed(cx: &mut gpui_kit::TestAppContext) {
    let m = mock(|_| {});
    let mut rig = rig(cx);
    let d = dialog(&rig);
    add_token(&mut rig, &d, &m.server.url, "glpat-secret-token");
    let gitlab = rig.ws.read_with(&rig.cx, |w, _| w.gitlab().clone());
    rig.until("the account", |cx| gitlab.read_with(cx, |g, _| g.list.accounts.len() == 1));
    let id = gitlab.read_with(&rig.cx, |g, _| g.list.accounts[0].id.clone());
    rig.until("the check", |cx| d.read_with(cx, |d, _| matches!(d.check(&id), Some(Check::Valid(_)))));
    d.read_with(&rig.cx, |d, _| {
        assert_eq!(d.mode(), Mode::List);
        assert!(d.error().is_none());
        let Some(Check::Valid(user)) = d.check(&id) else { unreachable!() };
        assert_eq!(user.username, "user1");
    });
    gitlab.read_with(&rig.cx, |g, _| {
        let a = &g.list.accounts[0];
        assert_eq!((a.username.as_str(), a.server.as_str()), ("user1", m.server.url.as_str()));
        assert_eq!(g.list.default_account.as_deref(), Some(id.as_str()));
        assert!(a.scopes.iter().any(|s| s == "api"));
    });
    let sent = m.server.requests_to("GET", "/api/v4/user");
    assert_eq!(sent[0].header("private-token"), Some("glpat-secret-token"));
    let leaked = ide_ssh::secrets::testing::files_containing(rig.dir.path(), "glpat-secret-token");
    assert!(leaked.iter().all(|f| !f.starts_with(rig.project())), "token in the project: {leaked:?}");

    rig.cx.update(|_, cx| d.update(cx, |d, cx| d.remove(id.clone(), cx)));
    rig.until("no accounts", |cx| gitlab.read_with(cx, |g, _| g.list.accounts.is_empty()));
}

#[gpui_kit::test]
fn a_refused_token_keeps_the_form_with_the_servers_answer(cx: &mut gpui_kit::TestAppContext) {
    let m = mock(|s| {
        s.on("GET", "/api/v4/personal_access_tokens/self", 401, r#"{"message":"401 Unauthorized"}"#);
        s.on("GET", "/api/v4/user", 401, r#"{"message":"401 Unauthorized"}"#);
    });
    let mut rig = rig(cx);
    let d = dialog(&rig);
    add_token(&mut rig, &d, &m.server.url, "glpat-wrong");
    rig.until("the error", |cx| d.read_with(cx, |d, _| d.error().is_some()));
    d.read_with(&rig.cx, |d, _| {
        assert_eq!(d.mode(), Mode::AddToken);
        assert!(d.error().unwrap().contains("401"), "{:?}", d.error());
    });
    let gitlab = rig.ws.read_with(&rig.cx, |w, _| w.gitlab().clone());
    assert!(gitlab.read_with(&rig.cx, |g, _| g.list.accounts.is_empty()));
}
