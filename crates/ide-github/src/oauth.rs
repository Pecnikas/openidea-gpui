//! Signing in with the device flow of a GitHub OAuth App: the user types a code on the server's page, so the
//! app needs no client secret. Every function blocks.

use crate::api::{Server, block_on};
use ide_core::{CancellationToken, IdeError, IdeResult};
pub use ide_http::oauth::{DeviceCode, Refusal, Tokens, now};
use ide_http::{client, oauth};
use std::time::Duration;

/// `repo`: code, pull requests, issues, checks and Actions; `read:org`: reviewer teams and the organizations to
/// create a repository in; `workflow`: pushing changes of workflow files; `offline_access`: a token that ends
/// after hours and can be renewed.
pub const SCOPES: &str = "repo read:org workflow offline_access";

/// The client id of the OAuth App built in for github.com. Public: it only names the app.
pub fn builtin_client_id(server: &Server) -> Option<&'static str> {
    let id = option_env!("OPENIDEA_GITHUB_OAUTH_CLIENT_ID")?;
    (server.host() == crate::GITHUB_COM && !id.is_empty()).then_some(id)
}

/// Where the user can withdraw the access of apps.
pub fn access_page(server: &Server) -> String {
    format!("{}/settings/applications", server.web)
}

fn token_url(server: &Server) -> String {
    format!("{}/login/oauth/access_token", server.web)
}

/// Asks for a code to show to the user.
pub fn start(server: &Server, client_id: &str) -> IdeResult<DeviceCode> {
    let (url, page) = (format!("{}/login/device/code", server.web), format!("{}/login/device", server.web));
    block_on(async { Ok(oauth::start_device(&client::shared()?, &url, client_id, SCOPES, &page).await?) })?
}

/// Waits until the user has entered the code.
pub fn wait(server: &Server, client_id: &str, code: &DeviceCode, cancel: &CancellationToken) -> IdeResult<Tokens> {
    block_on(async { oauth::poll_device(&client::shared()?, &token_url(server), client_id, code, cancel).await })?
}

/// New tokens for a refresh token, which is spent afterwards.
pub fn refresh(server: &Server, client_id: &str, refresh_token: &str) -> Result<Tokens, Refusal> {
    block_on(async {
        let client = client::shared().map_err(Refusal::Failed)?;
        oauth::refresh(&client, &token_url(server), client_id, refresh_token, &[]).await
    })
    .map_err(Refusal::Failed)?
}

/// Ends the tokens at GitHub. The call carries no sign-in: GitHub refuses it otherwise.
pub fn revoke(server: &Server, tokens: &Tokens) -> IdeResult<()> {
    let credentials: Vec<&str> =
        std::iter::once(tokens.access_token.as_str()).chain(tokens.refresh_token.as_deref()).collect();
    let body = serde_json::json!({ "credentials": credentials }).to_string();
    let url = format!("{}/credentials/revoke", server.rest());
    block_on(async {
        let io = |e: reqwest::Error| {
            IdeError::new(ide_core::error::ErrorKind::Io, format!("{}: {}", server.host(), client::describe(&e)))
        };
        let answer = client::shared()?
            .post(&url)
            .timeout(Duration::from_secs(30))
            .header("Accept", "application/vnd.github+json")
            .header("Content-Type", "application/json")
            .body(body)
            .send()
            .await
            .map_err(io)?;
        let status = answer.status();
        if status.is_success() { Ok(()) } else { Err(IdeError::unavailable(format!("{url} answered {status}"))) }
    })?
}
