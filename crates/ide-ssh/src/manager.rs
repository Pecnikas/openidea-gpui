//! App-wide SSH connections, one per SSH configuration, shared by every
//! feature that works on that host (deployment, run targets, data sources).

use crate::askpass::AuthPrompt;
use crate::proxy::Proxy;
use crate::secrets::{LegacyPasswordAction, SecretFile};
use crate::session::{ConnectError, KeyPassphrases, PromptAnswer, Session, UnknownHostKey};
use crate::target::{SshFiles, SshTarget};
use ide_core::remote_settings::{SshAuth, SshConfiguration};
use ide_core::{IdeError, IdeResult};
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use zeroize::Zeroizing;

pub struct SshManager {
    files: SshFiles,
    saved: Arc<SecretFile>,
    startup_migration: std::sync::Once,
    /// Secrets entered this session (not saved, or not yet), by configuration id, and identity
    /// files' passphrases by [`key_passphrase_id`]. Wiped from memory when removed or replaced.
    entered: Mutex<HashMap<String, Zeroizing<String>>>,
    /// Asks for credentials while connecting (the desktop app's dialog).
    prompt: RwLock<Option<AuthPrompt>>,
    configs: RwLock<Vec<SshConfiguration>>,
    sessions: Mutex<HashMap<String, (u64, Arc<Session>)>>,
    /// Sessions whose configuration forwards are being stopped after a settings change.
    retiring: Arc<Mutex<HashMap<String, Arc<Session>>>>,
    /// Bumped when a configuration's connection settings change or the configuration is removed.
    epochs: Mutex<HashMap<String, u64>>,
    /// Serialises connecting per configuration so concurrent users share one
    /// session (an unreachable host doesn't hold up the others).
    opening: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Host keys awaiting the user's trust, by key (configuration id or a caller's own).
    unknown: Mutex<HashMap<String, UnknownHostKey>>,
}

impl SshManager {
    /// `secrets` is the file of saved SSH passwords.
    pub fn new(secrets: PathBuf) -> Self {
        Self::with_files(secrets, SshFiles::default())
    }

    pub fn with_files(secrets: PathBuf, files: SshFiles) -> Self {
        Self {
            files,
            saved: Arc::new(SecretFile::ssh_passwords(secrets)),
            startup_migration: std::sync::Once::new(),
            entered: Mutex::default(),
            prompt: RwLock::default(),
            configs: RwLock::default(),
            sessions: Mutex::default(),
            retiring: Arc::new(Mutex::default()),
            epochs: Mutex::default(),
            opening: Mutex::default(),
            unknown: Mutex::default(),
        }
    }

    pub fn files(&self) -> &SshFiles {
        &self.files
    }

    pub fn start_password_migration(&self) {
        self.startup_migration.call_once(|| match self.saved.resolve_legacy(LegacyPasswordAction::Retry) {
            Ok(None) => {}
            Ok(Some(why)) => tracing::warn!("ssh-passwords.json still contains legacy plaintext credentials: {why}"),
            Err(e) => tracing::warn!("could not check ssh-passwords.json for old credentials: {}", e.message),
        });
    }

    pub fn resolve_legacy_passwords(&self, action: LegacyPasswordAction) -> IdeResult<Option<String>> {
        self.start_password_migration();
        self.saved.resolve_legacy(action)
    }

    /// Replaces the configurations (Settings › SSH Configurations). Changed or removed
    /// configurations stop their `LocalForward` / `RemoteForward`s; holders of the old
    /// session keep the connection. Secrets of removed configurations are forgotten.
    pub fn set_configs(&self, configs: Vec<SshConfiguration>) {
        let old = std::mem::replace(&mut *self.configs.write(), configs.clone());
        for o in old {
            match configs.iter().find(|c| c.id == o.id) {
                Some(n) if SshTarget::from(n) == SshTarget::from(&o) => {}
                Some(_) => {
                    self.retire(&o.id);
                }
                None => {
                    self.retire(&o.id);
                    self.entered.lock().remove(&o.id);
                    self.saved.delete(&o.id);
                    let proxy = proxy_password_id(&o.id);
                    self.entered.lock().remove(&proxy);
                    self.saved.delete(&proxy);
                }
            }
        }
    }

    /// Drops the shared session of `id` and stops its configuration forwards without closing
    /// a connection another holder still needs.
    fn retire(&self, id: &str) {
        *self.epochs.lock().entry(id.to_owned()).or_default() += 1;
        let Some((_, session)) = self.sessions.lock().remove(id) else { return };
        session.abort_config_listeners();
        self.retiring.lock().insert(id.to_owned(), session.clone());
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let retiring = self.retiring.clone();
            let id = id.to_owned();
            handle.spawn(async move {
                session.stop_config_forwards().await;
                let mut retiring = retiring.lock();
                if retiring.get(&id).is_some_and(|s| Arc::ptr_eq(s, &session)) {
                    retiring.remove(&id);
                }
            });
        }
    }

    fn epoch(&self, id: &str) -> u64 {
        self.epochs.lock().get(id).copied().unwrap_or(0)
    }

    /// Waits until a retired session of `id` has released its configuration forward ports.
    async fn wait_retired(&self, id: &str) {
        loop {
            let session = self.retiring.lock().get(id).cloned();
            if let Some(session) = session {
                session.stop_config_forwards().await;
                let mut retiring = self.retiring.lock();
                if retiring.get(id).is_some_and(|s| Arc::ptr_eq(s, &session)) {
                    retiring.remove(id);
                }
                return;
            }
            let stale = self.sessions.lock().get(id).is_some_and(|(epoch, _)| *epoch != self.epoch(id));
            if !stale {
                return;
            }
            tokio::task::yield_now().await;
        }
    }

    pub fn configs(&self) -> Vec<SshConfiguration> {
        self.configs.read().clone()
    }

    pub fn config(&self, id: &str) -> IdeResult<SshConfiguration> {
        self.configs
            .read()
            .iter()
            .find(|c| c.id == id)
            .cloned()
            .ok_or_else(|| IdeError::not_found(format!("no SSH configuration {id}")))
    }

    /// Remembers the password / passphrase of configuration `id` for the session,
    /// and in the saved passwords with `save` (`None` forgets it).
    pub fn set_secret(&self, id: &str, secret: Option<String>, save: bool) -> IdeResult<()> {
        match &secret {
            Some(s) => {
                self.entered.lock().insert(id.to_owned(), Zeroizing::new(s.clone()));
            }
            None => {
                self.entered.lock().remove(id);
            }
        }
        match (secret, save) {
            (Some(s), true) => self.saved.set(id, &s).map_err(|e| {
                IdeError::unavailable(format!("The credential was kept for this session only. {}", e.message))
            }),
            _ => {
                self.saved.delete(id);
                Ok(())
            }
        }
    }

    /// Lets connections ask for the passphrase of each encrypted identity file in turn (OpenSSH
    /// mode), or an additional server password after public-key authentication.
    /// Without it, the connection fails with an explicit credential-required error.
    pub fn set_auth_prompt(&self, prompt: AuthPrompt) {
        *self.prompt.write() = Some(prompt);
    }

    /// A password entered this session or saved under `key` (not an SSH configuration's).
    pub fn password(&self, key: &str) -> Option<String> {
        self.entered.lock().get(key).map(|s| s.to_string()).or_else(|| self.saved.get(key))
    }

    /// Whether a password is saved under `key` (not one only entered this session).
    pub fn password_saved(&self, key: &str) -> bool {
        self.saved.get(key).is_some()
    }

    /// The known password / passphrase of configuration `id`.
    pub fn secret(&self, config: &SshConfiguration) -> Option<String> {
        if let Some(s) = self.entered.lock().get(&config.id) {
            return Some(s.to_string());
        }
        config.save_secret.then(|| self.saved.get(&config.id)).flatten()
    }

    async fn secret_async(&self, config: &SshConfiguration) -> Option<String> {
        if let Some(s) = self.entered.lock().get(&config.id) {
            return Some(s.to_string());
        }
        if !config.save_secret {
            return None;
        }
        let saved = self.saved.clone();
        let id = config.id.clone();
        tokio::task::spawn_blocking(move || saved.get(&id)).await.ok().flatten()
    }

    /// The shared session of configuration `id`, connecting first if needed.
    pub async fn session(&self, id: &str) -> IdeResult<Arc<Session>> {
        loop {
            if let Some(s) = self.live(id) {
                return Ok(s);
            }
            let lock = self.opening.lock().entry(id.to_owned()).or_default().clone();
            let _opening = lock.lock().await;
            if let Some(s) = self.live(id) {
                return Ok(s);
            }
            self.wait_retired(id).await;
            let epoch = self.epoch(id);
            let config = self.config(id)?;
            let secret = self.secret_async(&config).await;
            let session = match self.connect_config(&config, id, secret.as_deref(), None).await {
                Ok(session) => Arc::new(session),
                Err(_) if self.epoch(id) != epoch => continue,
                Err(e) => return Err(e),
            };
            if self.epoch(id) != epoch {
                continue;
            }
            // The shared session carries the config's port forwards, restarted on every reconnect.
            session.start_forwards().await;
            if self.epoch(id) != epoch {
                session.stop_config_forwards().await;
                continue;
            }
            let inserted = {
                let mut sessions = self.sessions.lock();
                if self.epoch(id) != epoch {
                    false
                } else {
                    sessions.insert(id.to_owned(), (epoch, session.clone()));
                    true
                }
            };
            if !inserted {
                session.stop_config_forwards().await;
                continue;
            }
            return Ok(session);
        }
    }

    fn live(&self, id: &str) -> Option<Arc<Session>> {
        let epoch = self.epoch(id);
        let mut sessions = self.sessions.lock();
        match sessions.get(id) {
            Some((seen, s)) if *seen == epoch && !s.is_closed() => Some(s.clone()),
            Some((_, s)) if s.is_closed() => {
                sessions.remove(id);
                None
            }
            Some(_) => None,
            None => None,
        }
    }

    /// Connects with `config`, looking up its proxy's password (else asking for it), which is kept for
    /// configuration `saved_as`: `config` may be a changed copy of it with an id of its own.
    pub async fn connect_config(
        &self,
        config: &SshConfiguration,
        saved_as: &str,
        secret: Option<&str>,
        proxy_password: Option<String>,
    ) -> IdeResult<Session> {
        let mut target = SshTarget::from(config);
        let password_id = proxy_password_id(saved_as);
        if let Some(proxy) = target.proxy.as_mut().filter(|p| !p.login.is_empty()) {
            proxy.password = match proxy_password {
                Some(password) => Some(password),
                None => match self.proxy_password(&password_id).await {
                    Some(password) => Some(password),
                    None => self.ask_proxy_password(&password_id, proxy).await?,
                },
            };
        }
        let session = self.connect(&config.id, &target, secret).await;
        if session.as_ref().is_err_and(|e| target.proxy.as_ref().is_some_and(|p| p.is_login_refused(e))) {
            // Asked for again on the next connection.
            self.entered.lock().remove(&password_id);
            self.saved.delete(&password_id);
        }
        session
    }

    /// `None` when nobody can be asked.
    async fn ask_proxy_password(&self, id: &str, proxy: &Proxy) -> IdeResult<Option<String>> {
        let Some(prompt) = self.prompt.read().clone() else { return Ok(None) };
        let answer = prompt(format!("Password for proxy {}:", proxy.label()), true).await;
        let (password, save) = answer.ok_or_else(IdeError::cancelled)?;
        self.entered.lock().insert(id.to_owned(), Zeroizing::new(password.clone()));
        if save {
            let (saved, id, password) = (self.saved.clone(), id.to_owned(), password.clone());
            let result = tokio::task::spawn_blocking(move || saved.set(&id, &password)).await;
            if let Ok(Err(e)) = result {
                tracing::warn!("SSH proxy password kept for this session only: {}", e.message);
            }
        }
        Ok(Some(password))
    }

    /// The password entered this session, else the saved one.
    async fn proxy_password(&self, id: &str) -> Option<String> {
        if let Some(s) = self.entered.lock().get(id) {
            return Some(s.to_string());
        }
        // Off the async threads: the OS store may wait for the user.
        let (saved, id) = (self.saved.clone(), id.to_owned());
        tokio::task::spawn_blocking(move || saved.get(&id)).await.ok().flatten()
    }

    /// A private session to `target`; an unknown host key is kept under `key`
    /// for [`SshManager::trust_host`].
    pub async fn connect(&self, key: &str, target: &SshTarget, secret: Option<&str>) -> IdeResult<Session> {
        match Session::connect_with(target, secret, &self.files, Some(self)).await {
            Ok(s) => Ok(s),
            Err(ConnectError::Other(e)) => Err(e),
            Err(ConnectError::UnknownHostKey(k)) => {
                let e = k.error();
                self.unknown.lock().insert(key.to_owned(), *k);
                Err(e)
            }
        }
    }

    /// Connects with `config` as given (not necessarily saved) and describes the host. See
    /// [`SshManager::connect_config`] for `saved_as`.
    pub async fn test(
        &self,
        config: &SshConfiguration,
        saved_as: &str,
        secret: Option<String>,
        proxy_password: Option<String>,
    ) -> IdeResult<String> {
        let secret = match secret {
            Some(s) => Some(s),
            None => self.secret_async(config).await,
        };
        let session = self.connect_config(config, saved_as, secret.as_deref(), proxy_password).await?;
        let out = session.exec("uname -srm 2>/dev/null || ver", None).await?;
        let os = out.stdout_str().trim().to_owned();
        Ok(if os.is_empty() {
            format!("Connected to {}", session.label())
        } else {
            format!("Connected to {}: {os}", session.label())
        })
    }

    /// Trusts the host key that failed the last connection under `key` (adds it to `known_hosts`).
    pub async fn trust_host(&self, key: &str) -> IdeResult<()> {
        let k = self.unknown.lock().remove(key).ok_or_else(|| IdeError::not_found("no host key to trust"))?;
        let path = self.files.known_hosts.clone();
        tokio::task::spawn_blocking(move || k.trust(&path)).await.map_err(|e| IdeError::internal(e.to_string()))?
    }

    pub fn disconnect(&self, id: &str) {
        self.sessions.lock().remove(id);
    }

    /// Closes the shared session of configuration `id` when nothing but this manager holds it
    /// right now (no terminal, tunnel or transfer in progress); returns whether it did.
    pub fn release(&self, id: &str) -> bool {
        let mut sessions = self.sessions.lock();
        let unused = sessions.get(id).is_some_and(|(_, s)| Arc::strong_count(s) == 1);
        if unused {
            sessions.remove(id);
        }
        unused
    }

    /// Ids of the configurations with an open session.
    pub fn connected(&self) -> Vec<String> {
        self.sessions.lock().iter().filter(|(_, (_, s))| !s.is_closed()).map(|(k, _)| k.clone()).collect()
    }

    /// Whether connecting to `config` will need a secret the user has not given.
    pub fn needs_secret(&self, config: &SshConfiguration) -> bool {
        config.auth == SshAuth::Password && self.secret(config).is_none()
    }
}

/// Where the password of configuration `id`'s proxy is kept, beside the configurations' secrets.
fn proxy_password_id(id: &str) -> String {
    format!("ssh-proxy:{id}")
}

/// Where the passphrase of identity file `key` is kept, beside the configurations' secrets.
fn key_passphrase_id(key: &Path) -> String {
    format!("ssh-key:{}", key.display())
}

impl KeyPassphrases for SshManager {
    fn known(&self, key: &Path) -> Vec<String> {
        let id = key_passphrase_id(key);
        let entered = self.entered.lock().get(&id).map(|s| s.to_string());
        entered.into_iter().chain(self.saved.get(&id)).collect()
    }

    fn ask(&self, key: &Path, retry: bool) -> Option<PromptAnswer> {
        let prompt = self.prompt.read().clone()?;
        // `ssh`'s own wording, which the credential dialog recognises.
        let text = if retry {
            format!("Bad passphrase, try again for {}:", key.display())
        } else {
            format!("Enter passphrase for key '{}':", key.display())
        };
        Some(prompt(text, true))
    }

    fn ask_password(&self, user: &str, host: &str) -> Option<PromptAnswer> {
        let prompt = self.prompt.read().clone()?;
        // A username beginning with "username" must not turn this into a visible login prompt.
        Some(prompt(format!("Password for {user}@{host}:"), false))
    }

    fn unlocked(&self, key: &Path, passphrase: &str, save: bool) {
        let id = key_passphrase_id(key);
        self.entered.lock().insert(id.clone(), Zeroizing::new(passphrase.to_owned()));
        if save && let Err(e) = self.saved.set(&id, passphrase) {
            tracing::warn!("SSH key passphrase kept for this session only: {}", e.message);
        }
    }
}

#[cfg(test)]
impl SshManager {
    fn with_saved(saved: SecretFile) -> Self {
        Self {
            files: SshFiles::default(),
            saved: Arc::new(saved),
            startup_migration: std::sync::Once::new(),
            entered: Mutex::default(),
            prompt: RwLock::default(),
            configs: RwLock::default(),
            sessions: Mutex::default(),
            retiring: Arc::new(Mutex::default()),
            epochs: Mutex::default(),
            opening: Mutex::default(),
            unknown: Mutex::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::Vault;
    use ide_core::remote_settings::SshAuth;
    use keyring_core::{Error as StoreError, Result as StoreResult};
    use std::collections::BTreeMap;

    struct ThreadRecordingVault {
        thread_on_get: Mutex<Option<std::thread::ThreadId>>,
        entries: Mutex<BTreeMap<(String, String), String>>,
    }

    impl Vault for ThreadRecordingVault {
        fn available(&self) -> bool {
            true
        }

        fn get(&self, service: &str, key: &str) -> StoreResult<String> {
            *self.thread_on_get.lock() = Some(std::thread::current().id());
            self.entries.lock().get(&(service.to_owned(), key.to_owned())).cloned().ok_or(StoreError::NoEntry)
        }

        fn set(&self, service: &str, key: &str, secret: &str) -> StoreResult<()> {
            self.entries.lock().insert((service.to_owned(), key.to_owned()), secret.to_owned());
            Ok(())
        }

        fn delete(&self, service: &str, key: &str) -> StoreResult<()> {
            self.entries.lock().remove(&(service.to_owned(), key.to_owned()));
            Ok(())
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn secret_async_reads_store_off_worker_thread() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(ThreadRecordingVault { thread_on_get: Mutex::default(), entries: Mutex::default() });
        let saved = SecretFile::with_vault(
            dir.path().join("ssh-passwords.json"),
            |v| serde_json::from_value(v).ok(),
            vault.clone(),
        );
        saved.set("cfg", "secret").unwrap();
        let manager = SshManager::with_saved(saved);
        let config = SshConfiguration {
            id: "cfg".into(),
            name: "cfg".into(),
            host: "example".into(),
            port: None,
            user: "me".into(),
            auth: SshAuth::Password,
            key_file: String::new(),
            save_secret: true,
            start_directory: String::new(),
            ..Default::default()
        };

        let worker_id = std::thread::current().id();
        let secret = manager.secret_async(&config).await;
        assert_eq!(secret.as_deref(), Some("secret"));
        let store_thread = vault.thread_on_get.lock().take().expect("vault should be read");
        assert_ne!(store_thread, worker_id, "credential store read on the tokio worker");
    }

    #[test]
    fn server_password_prompt_is_masked_without_offering_to_remember() {
        let dir = tempfile::tempdir().unwrap();
        let manager = SshManager::new(dir.path().join("ssh-passwords.json"));
        manager.set_auth_prompt(Arc::new(|prompt, remember| {
            assert_eq!(crate::askpass::classify(&prompt), crate::askpass::AskpassKind::Secret);
            assert!(!remember);
            Box::pin(async { None })
        }));
        assert!(manager.ask_password("username", "bastion").is_some());
    }

    #[tokio::test]
    async fn key_passphrases_are_asked_for_by_key_and_saved_when_remembered() {
        crate::secrets::testing::use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let manager = SshManager::new(dir.path().join("ssh-passwords.json"));
        let key = dir.path().join("id_ed25519");
        assert!(manager.ask(&key, false).is_none(), "nobody to ask without the desktop's dialog");

        let asked: Arc<Mutex<Vec<(String, bool)>>> = Arc::default();
        let a = asked.clone();
        manager.set_auth_prompt(Arc::new(move |prompt, remember| {
            a.lock().push((prompt, remember));
            Box::pin(async { Some(("pw".to_owned(), true)) })
        }));
        assert_eq!(manager.ask(&key, false).unwrap().await, Some(("pw".to_owned(), true)));
        let _ = manager.ask(&key, true);
        assert_eq!(
            *asked.lock(),
            [
                (format!("Enter passphrase for key '{}':", key.display()), true),
                (format!("Bad passphrase, try again for {}:", key.display()), true),
            ]
        );

        manager.unlocked(&key, "session", false);
        assert_eq!(manager.known(&key), ["session"]);
        let other = dir.path().join("work_key");
        manager.unlocked(&other, "saved", true);
        let restarted = SshManager::new(dir.path().join("ssh-passwords.json"));
        assert_eq!(restarted.known(&other), ["saved"]);
        assert!(restarted.known(&key).is_empty(), "a passphrase not remembered lasts for the session");
    }

    #[test]
    fn removing_a_session_secret_stops_returning_it() {
        crate::secrets::testing::use_memory_store();
        let dir = tempfile::tempdir().unwrap();
        let manager = SshManager::new(dir.path().join("ssh-passwords.json"));
        manager.set_secret("ssh-1", Some("pw".to_owned()), false).unwrap();
        assert_eq!(manager.password("ssh-1"), Some("pw".to_owned()));

        manager.set_secret("ssh-1", None, false).unwrap();
        assert_eq!(manager.password("ssh-1"), None, "a removed session secret must not survive");
    }
}
