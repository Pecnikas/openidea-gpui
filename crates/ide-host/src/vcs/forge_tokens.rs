//! Tokens of GitHub and GitLab accounts: one entry per account in the OS credential store (an owner-only file
//! without one), renewed by one process at a time.
//!
//! A refresh token works once, and two processes can have one data directory (an installed build and one under
//! development). So renewing holds a lock file, looks at the store again under it, and saves the new tokens
//! before anyone uses them.

use crate::agent_secrets::{AgentSecrets, Kept};
use ide_core::error::ErrorKind;
use ide_core::{IdeError, IdeResult};
use ide_http::oauth::Refusal;
use serde::{Serialize, de::DeserializeOwned};
use std::path::{Path, PathBuf};

/// What an account signs its calls with.
pub(crate) trait Renewable: Serialize + DeserializeOwned + Clone {
    fn access(&self) -> &str;
    fn can_renew(&self) -> bool;
    /// It ends within the next minute, or has.
    fn ends_soon(&self) -> bool;
    fn has_ended(&self) -> bool;
}

/// Why an account has no usable token.
pub(crate) enum NoToken {
    /// The user has to sign in again.
    SignIn,
    Failed(IdeError),
}

pub(crate) struct ForgeTokens {
    secrets: AgentSecrets,
    dir: PathBuf,
    stem: &'static str,
}

/// Released when dropped.
pub(crate) struct FileLock(Option<std::fs::File>);

impl ForgeTokens {
    pub(crate) fn new(data_dir: &Path, stem: &'static str) -> Self {
        Self { secrets: AgentSecrets::named(data_dir, stem), dir: data_dir.to_path_buf(), stem }
    }

    fn key(id: &str) -> String {
        match id.contains('/') {
            true => id.to_owned(),
            false => format!("account/{id}"),
        }
    }

    /// Where tokens went when the credential store refused them.
    pub(crate) fn local_file(&self) -> &Path {
        self.secrets.local_file()
    }

    /// Waits until no other process (or thread) holds the lock `name`.
    pub(crate) fn lock(&self, name: &str) -> FileLock {
        let name: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        let path = self.dir.join(format!("{}.{name}.lock", self.stem));
        let locked = std::fs::create_dir_all(&self.dir)
            .and_then(|()| std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path))
            .and_then(|file| file.lock().map(|()| file));
        // A file system without locks: as good as it was before there was one.
        FileLock(locked.inspect_err(|e| tracing::warn!("{}: {e}", path.display())).ok())
    }

    pub(crate) fn get<T: Renewable>(&self, id: &str) -> Option<T> {
        serde_json::from_str(&self.secrets.get(&Self::key(id))?).ok()
    }

    /// As [`Self::get`], past what this process remembers.
    pub(crate) fn read<T: Renewable>(&self, id: &str) -> Option<T> {
        serde_json::from_str(&self.secrets.get_again(&Self::key(id))?).ok()
    }

    pub(crate) fn store<T: Renewable>(&self, id: &str, tokens: &T) -> IdeResult<Kept> {
        let json = serde_json::to_string(tokens).map_err(|e| IdeError::internal(e.to_string()))?;
        let _one = self.lock("store");
        self.secrets.set(&Self::key(id), &json)
    }

    pub(crate) fn delete(&self, id: &str) {
        let _one = self.lock("store");
        self.secrets.delete(&Self::key(id));
    }

    /// The account's tokens, renewed by `renew` when they end soon or when `refused` names the access token a
    /// server has just turned down. `keep` stores new tokens, if the account is still there.
    /// Blocks for the whole request: run it where it can finish even when nobody waits for the answer.
    pub(crate) fn current<T: Renewable>(
        &self,
        id: &str,
        refused: Option<&str>,
        renew: impl FnOnce(&T) -> Result<T, Refusal>,
        keep: impl FnOnce(&T) -> IdeResult<()>,
    ) -> Result<T, NoToken> {
        let usable = |t: &T| !t.ends_soon() && refused != Some(t.access());
        match self.get::<T>(id) {
            Some(t) if usable(&t) => return Ok(t),
            // A personal access token: there is nothing to renew, and the server's own answer says why.
            Some(t) if !t.can_renew() && refused.is_none() => return Ok(t),
            _ => {}
        }
        let _one = self.lock(id);
        let Some(now) = self.read::<T>(id) else { return Err(NoToken::SignIn) };
        if usable(&now) {
            return Ok(now);
        }
        if !now.can_renew() {
            return if refused.is_none() { Ok(now) } else { Err(NoToken::SignIn) };
        }
        match renew(&now) {
            Ok(new) => keep(&new).map(|()| new).map_err(NoToken::Failed),
            Err(Refusal::Refused { code, message }) => {
                tracing::info!("{}: the sign-in cannot be renewed: {code} {message}", self.stem);
                // A process that takes no lock (an older version) may have renewed it just now.
                match self.read::<T>(id) {
                    Some(other) if other.access() != now.access() && usable(&other) => Ok(other),
                    _ => Err(NoToken::SignIn),
                }
            }
            // Renewing early failed, e.g. without a network: the token may still do for a moment.
            Err(Refusal::Failed(_)) if !now.has_ended() && refused.is_none() => Ok(now),
            Err(Refusal::Failed(e)) => Err(NoToken::Failed(e)),
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        if let Some(file) = self.0.take() {
            let _ = file.unlock();
        }
    }
}

/// The error for an account whose sign-in has ended.
pub(crate) fn sign_in_again(account: &str) -> IdeError {
    IdeError::new(ErrorKind::PermissionDenied, format!("Sign in to {account} again: its sign-in has ended"))
}
