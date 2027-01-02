//! GitHub accounts signed in to in the IDE (`github-accounts.json` in the data directory: servers, logins, the
//! OAuth app). Their tokens are in the OS credential store ([`ForgeTokens`]), on this machine only.
//!
//! Every function that talks to a server blocks.

use crate::agent_secrets::Kept;
use crate::forge_tokens::{ForgeTokens, NoToken, Renewable, sign_in_again};
use ide_core::project_env::{GitHubLogin, GitHubVia};
use ide_core::{CancellationToken, IdeError, IdeResult};
use ide_github::oauth::{self, DeviceCode, Tokens};
use ide_github::{Server, Target};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubAccount {
    /// Stable id, the key of the tokens.
    pub id: String,
    /// `https://github.com`.
    pub server: String,
    pub login: String,
    /// The OAuth App the tokens belong to, needed to renew them.
    pub client_id: String,
    /// GitHub has ended the sign-in. The account and what projects chose stay.
    #[serde(default)]
    pub signed_out: bool,
}

impl GitHubAccount {
    /// `github.com`.
    pub fn host(&self) -> &str {
        self.server.split_once("://").map_or(self.server.as_str(), |(_, host)| host)
    }

    /// `alice@github.com`.
    pub fn label(&self) -> String {
        format!("{}@{}", self.login, self.host())
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    accounts: Vec<GitHubAccount>,
}

impl Renewable for Tokens {
    fn access(&self) -> &str {
        &self.access_token
    }
    fn can_renew(&self) -> bool {
        self.refresh_token.is_some()
    }
    fn ends_soon(&self) -> bool {
        self.needs_refresh(oauth::now())
    }
    fn has_ended(&self) -> bool {
        self.expires_at.is_some_and(|at| at <= oauth::now())
    }
}

/// A sign-in that waits for the user to enter a code.
#[derive(Clone, Debug)]
pub struct PendingSignIn {
    server: Server,
    client_id: String,
    code: DeviceCode,
}

impl PendingSignIn {
    /// What to type.
    pub fn user_code(&self) -> &str {
        &self.code.user_code
    }
    /// Where to type it: a page of the server the sign-in was started at.
    pub fn page(&self) -> &str {
        &self.code.verification_uri
    }
    pub fn host(&self) -> &str {
        self.server.host()
    }
}

/// What came of signing out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignedOut {
    /// The server has withdrawn the tokens.
    Withdrawn,
    /// They are deleted here, but the server could not be told: they may work until they end. The page where
    /// the user can withdraw the access.
    DeletedHere { page: String },
}

pub struct GitHubAccounts {
    file: PathBuf,
    tokens: ForgeTokens,
}

impl GitHubAccounts {
    pub fn new(data_dir: &Path) -> Self {
        Self { file: data_dir.join("github-accounts.json"), tokens: ForgeTokens::new(data_dir, "github-tokens") }
    }

    pub fn accounts(&self) -> Vec<GitHubAccount> {
        match std::fs::read(&self.file) {
            Ok(bytes) => serde_json::from_slice::<Stored>(&bytes).map(|s| s.accounts).unwrap_or_else(|e| {
                tracing::warn!("GitHub accounts: {}: {e}", self.file.display());
                Vec::new()
            }),
            Err(_) => Vec::new(),
        }
    }

    pub fn account(&self, id: &str) -> Option<GitHubAccount> {
        self.accounts().into_iter().find(|a| a.id == id)
    }

    /// The account for `host`: `login`'s, else, when `login` names none, the first that works.
    pub fn serving(&self, host: &str, login: Option<&str>) -> Option<GitHubAccount> {
        let mut accounts = self.accounts();
        accounts.retain(|a| a.host().eq_ignore_ascii_case(host));
        match login {
            Some(login) => accounts.into_iter().find(|a| a.login.eq_ignore_ascii_case(login)),
            None => {
                accounts.sort_by_key(|a| a.signed_out);
                accounts.into_iter().next()
            }
        }
    }

    /// Where tokens went when the credential store refused them.
    pub fn local_token_file(&self) -> &Path {
        self.tokens.local_file()
    }

    fn edit<T>(&self, change: impl FnOnce(&mut Vec<GitHubAccount>) -> IdeResult<T>) -> IdeResult<T> {
        let _one = self.tokens.lock("accounts");
        let mut stored = match std::fs::read(&self.file) {
            Ok(bytes) => serde_json::from_slice::<Stored>(&bytes).map_err(|e| {
                IdeError::invalid(format!("{} cannot be read, fix or remove it first: {e}", self.file.display()))
            })?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Stored::default(),
            Err(e) => return Err(e.into()),
        };
        let out = change(&mut stored.accounts)?;
        let bytes = serde_json::to_vec_pretty(&stored).map_err(|e| IdeError::internal(e.to_string()))?;
        ide_vfs::write_atomic_private(&self.file, &bytes)?;
        Ok(out)
    }

    /// Asks `server` for a code to show. `client_id`: the OAuth App on that server; empty for the one built in
    /// for github.com.
    pub fn begin(&self, server: &str, client_id: &str) -> IdeResult<PendingSignIn> {
        let server = Server::new(server)?;
        let client_id = match client_id.trim() {
            "" => oauth::builtin_client_id(&server).unwrap_or_default(),
            id => id,
        };
        if client_id.is_empty() {
            return Err(IdeError::invalid(match server.host() {
                ide_github::GITHUB_COM => {
                    "This build has no GitHub application of its own. Enter the client ID of an OAuth App with the \
                     device flow enabled, or sign in with `gh auth login`."
                }
                _ => "Enter the client ID of an OAuth App on this server, with the device flow enabled.",
            }));
        }
        let code = oauth::start(&server, client_id)?;
        Ok(PendingSignIn { server, client_id: client_id.to_owned(), code })
    }

    /// Waits for the user to enter the code, then saves the account it was entered for.
    pub fn finish(&self, pending: &PendingSignIn, cancel: &CancellationToken) -> IdeResult<(GitHubAccount, Kept)> {
        let tokens = oauth::wait(&pending.server, &pending.client_id, &pending.code, cancel)?;
        let saved = self.identify(pending, &tokens).and_then(|login| {
            if cancel.is_cancelled() {
                return Err(IdeError::cancelled());
            }
            self.save(
                GitHubAccount {
                    id: uuid::Uuid::new_v4().to_string(),
                    server: pending.server.web.clone(),
                    login,
                    client_id: pending.client_id.clone(),
                    signed_out: false,
                },
                &tokens,
            )
        });
        if saved.is_err() {
            // Nobody will use them any more.
            let _ = oauth::revoke(&pending.server, &tokens);
        }
        saved
    }

    fn identify(&self, pending: &PendingSignIn, tokens: &Tokens) -> IdeResult<String> {
        let access = tokens.access_token.clone();
        let login = GitHubLogin {
            login: String::new(),
            via: GitHubVia::Ide { server: pending.server.web.clone() },
            token: Arc::new(move |_| Ok(access.clone())),
        };
        let login = ide_github::signed_in_user(&Target::as_login(pending.server.host(), &login)?)?;
        if login.is_empty() {
            return Err(IdeError::new(ide_core::error::ErrorKind::Protocol, "GitHub named no user"));
        }
        Ok(login)
    }

    /// Saves `account`; the same login on the same server is replaced and keeps its id.
    pub(crate) fn save(&self, mut account: GitHubAccount, tokens: &Tokens) -> IdeResult<(GitHubAccount, Kept)> {
        self.edit(|accounts| {
            let same = |a: &GitHubAccount| a.server == account.server && a.login.eq_ignore_ascii_case(&account.login);
            let old = accounts.iter().position(same);
            if let Some(at) = old {
                account.id = accounts[at].id.clone();
            }
            let kept = self.tokens.store(&account.id, tokens)?;
            match old {
                Some(at) => accounts[at] = account.clone(),
                None => accounts.push(account.clone()),
            }
            Ok((account, kept))
        })
    }

    /// The current access token of the account `id`.
    pub fn token(&self, id: &str, refused: Option<&str>) -> IdeResult<String> {
        let account = self.account(id).ok_or_else(|| IdeError::not_found("the GitHub account was removed"))?;
        if account.signed_out {
            return Err(sign_in_again(&account.label()));
        }
        let server = Server::new(&account.server)?;
        let renew = |tokens: &Tokens| {
            oauth::refresh(&server, &account.client_id, tokens.refresh_token.as_deref().unwrap_or_default())
        };
        // Checked together with the list, so that a sign-out meanwhile isn't undone.
        let keep = |tokens: &Tokens| {
            self.edit(|accounts| {
                let found = accounts.iter_mut().find(|a| a.id == id);
                let account = found.ok_or_else(|| IdeError::not_found("the GitHub account was removed"))?;
                account.signed_out = false;
                self.tokens.store(id, tokens).map(drop)
            })
        };
        match self.tokens.current(id, refused, renew, keep) {
            Ok(tokens) => Ok(tokens.access_token),
            Err(NoToken::Failed(e)) => Err(e),
            Err(NoToken::SignIn) => {
                self.mark_signed_out(id);
                Err(sign_in_again(&account.label()))
            }
        }
    }

    fn mark_signed_out(&self, id: &str) {
        let marked = self.edit(|accounts| {
            accounts.iter_mut().filter(|a| a.id == id).for_each(|a| a.signed_out = true);
            Ok(())
        });
        if let Err(e) = marked {
            tracing::warn!("GitHub accounts: {}", e.message);
        }
    }

    /// Calls and git commands as `account`.
    pub fn login_of(self: &Arc<Self>, account: &GitHubAccount) -> GitHubLogin {
        let (accounts, id) = (self.clone(), account.id.clone());
        GitHubLogin {
            login: account.login.clone(),
            via: GitHubVia::Ide { server: account.server.clone() },
            token: Arc::new(move |refused| accounts.token(&id, refused)),
        }
    }

    /// Withdraws the tokens at the server and deletes them here, the latter in any case.
    pub fn sign_out(&self, id: &str) -> IdeResult<SignedOut> {
        let account = self.account(id).ok_or_else(|| IdeError::not_found("the GitHub account was removed"))?;
        // A renewal under way ends first: it would bring new tokens.
        let _one = self.tokens.lock(id);
        let tokens = self.tokens.read::<Tokens>(id);
        self.edit(|accounts| {
            accounts.retain(|a| a.id != id);
            Ok(())
        })?;
        self.tokens.delete(id);
        let server = Server::new(&account.server)?;
        let withdrawn = match tokens {
            Some(tokens) => oauth::revoke(&server, &tokens),
            None => Ok(()),
        };
        Ok(match withdrawn {
            Ok(()) => SignedOut::Withdrawn,
            Err(e) => {
                tracing::warn!("GitHub could not withdraw the access of {}: {}", account.label(), e.message);
                SignedOut::DeletedHere { page: oauth::access_page(&server) }
            }
        })
    }
}
