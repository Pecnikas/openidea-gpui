//! Passwords, tunnels and testing a connection.

use super::route;
use super::{DbManager, reject_duck_lake_password};
use crate::conn::Pool;
use crate::console::manual_session::Session;
use crate::engine::snowflake;
use crate::source::secrets::SecretStore;
use crate::source::{DataSource, DbAuth, DbDriver, DbSsh, secrets};
use crate::tools;
use ide_core::{CancellationToken, IdeError, IdeResult};
use ide_ssh::{SshTarget, Tunnel};
use std::sync::Arc;
use std::time::Duration;

/// Connection target: a data source id (its configured database), or
/// `<id>:<database>` for another database of the same server. Data source ids
/// never contain `:`.
/// Snowflake is HTTPS to a named host: a tunnel's local end cannot pass its certificate check.
pub(crate) fn tunneled(driver: DbDriver) -> bool {
    !matches!(driver, DbDriver::Sqlite | DbDriver::Snowflake | DbDriver::Jdbc)
}

/// The database host and port the SSH host forwards to.
pub(crate) fn tunnel_target(source: &DataSource) -> (&str, u16) {
    let port = source.port.or(source.driver.default_port()).unwrap_or_default();
    (if source.host.trim().is_empty() { "localhost" } else { source.host.trim() }, port)
}

/// Options › Run keep-alive query: pings the pool until it is closed or dropped
/// (a dropped SSH tunnel or an idle-killing proxy stays alive meanwhile).
pub(crate) fn keep_alive(pool: &Arc<Pool>, every: Duration) {
    let pool = Arc::downgrade(pool);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await;
        loop {
            tick.tick().await;
            let Some(p) = pool.upgrade().filter(|p| !p.is_closed()) else { break };
            if let Err(e) = p.ping().await {
                tracing::info!("keep-alive: {}", e.message);
            }
        }
    });
}

/// Rolls back a session's transaction and releases its connection.
pub(crate) async fn end_session(session: &Session) {
    let _ = session.rollback_and_release().await;
}

impl DbManager {
    /// A keyring may be unavailable or still contain the previous destination's
    /// secret. Only enable saved-password lookup after verifying this session's write.
    pub fn password_stored_for_session(&self, source: &DataSource) -> bool {
        let key = self.password_key(source);
        let saved = self.store_of(source).get(&key);
        saved.is_some() && saved.as_ref() == self.session_passwords.lock().get(&key)
    }

    /// [`DbManager::set_password`] for the SSH password / key passphrase.
    /// A data source using an SSH configuration sets that configuration's secret.
    pub async fn set_ssh_secret(&self, id: &str, secret: Option<String>, save: bool) -> IdeResult<()> {
        let source = self.sources()?.into_iter().find(|s| s.id == id);
        if source.as_ref().is_some_and(|s| s.duck_lake.is_some()) {
            return reject_duck_lake_password(secret.as_deref());
        }
        let config = source.and_then(|s| s.ssh).map(|s| s.config);
        if let Some(c) = config.filter(|c| !c.trim().is_empty()) {
            let save = self.ssh.config(&c).map(|c| c.save_secret).unwrap_or(save);
            return self.ssh.set_secret(&c, secret, save);
        }
        self.remember(self.saved_for(id), secrets::ssh_key(id), secret, save).await
    }

    pub(super) async fn remember(
        &self,
        store: &SecretStore,
        key: String,
        secret: Option<String>,
        save: bool,
    ) -> IdeResult<()> {
        match &secret {
            Some(p) => {
                self.session_passwords.lock().insert(key.clone(), p.clone());
            }
            None => {
                self.session_passwords.lock().remove(&key);
            }
        }
        let result = match (secret, save) {
            (Some(p), true) => store.set(&key, &p),
            _ => {
                store.delete(&key);
                Ok(())
            }
        };
        if let Err(e) = result {
            // The session copy still works; the user is asked again next time.
            tracing::warn!("a password is not in the credential store: {}", e.message);
        }
        Ok(())
    }

    pub(super) async fn secret(&self, source: &DataSource, key: String, saved: bool) -> Option<String> {
        if let Some(p) = self.session_passwords.lock().get(&key) {
            return Some(p.clone());
        }
        if !saved {
            return None;
        }
        // The OS may wait for the user to unlock the credential store. A cancelled connection
        // must be able to stop waiting without starting its helper when the prompt is answered.
        let store = Arc::clone(self.store_of(source));
        tokio::task::spawn_blocking(move || store.get(&key)).await.ok().flatten()
    }

    pub(crate) async fn password(&self, source: &DataSource) -> Option<String> {
        if source.duck_lake.is_some() || (source.driver == DbDriver::SqlServer && source.auth == DbAuth::Windows) {
            return None;
        }
        match self
            .secret(source, self.password_key(source), source.driver != DbDriver::Sqlite && source.save_password)
            .await
        {
            Some(p) => Some(p),
            None => source.url_password(),
        }
    }

    /// Trusts the host key that failed the last connection of `id` (adds it to `known_hosts`).
    pub async fn trust_ssh_host(&self, id: &str) -> IdeResult<()> {
        if self.ssh.trust_host(&self.host_key(id)).await.is_ok() {
            return Ok(());
        }
        let config = self.sources()?.into_iter().find(|s| s.id == id).and_then(|s| s.ssh).map(|s| s.config);
        match config.filter(|c| !c.trim().is_empty()) {
            Some(c) => self.ssh.trust_host(&c).await,
            None => Err(IdeError::not_found("no host key to trust")),
        }
    }

    /// Key of the unknown host keys of data source `id`'s own SSH settings.
    fn host_key(&self, id: &str) -> String {
        format!("db:{}:{id}", self.root.display())
    }

    /// How the SSH host of `ssh` is shown in errors.
    pub(crate) fn ssh_label(&self, ssh: &DbSsh) -> String {
        match self.ssh.config(ssh.config.trim()) {
            Ok(c) if !ssh.config.trim().is_empty() => c.label(),
            _ => ssh.host.clone(),
        }
    }

    /// The SSH session the tunnel of `source` goes through: its shared SSH configuration's, or one
    /// opened with the settings typed in the data source.
    pub(crate) async fn ssh_session(
        &self,
        source: &DataSource,
        ssh: &DbSsh,
        ssh_secret: Option<String>,
    ) -> IdeResult<Arc<ide_ssh::Session>> {
        let config = ssh.config.trim();
        Ok(if config.is_empty() {
            let secret = match ssh_secret {
                Some(s) => Some(s),
                None => self.secret(source, secrets::ssh_key(&source.id), ssh.save_secret).await,
            };
            let target = SshTarget {
                host: ssh.host.clone(),
                port: ssh.port,
                user: ssh.user.clone(),
                auth: ssh.auth,
                key_file: ssh.key_file.clone(),
                proxy: None,
            };
            Arc::new(self.ssh.connect(&self.host_key(&source.id), &target, secret.as_deref()).await?)
        } else {
            if let Some(s) = ssh_secret {
                let save = self.ssh.config(config)?.save_secret;
                if let Err(e) = self.ssh.set_secret(config, Some(s), save) {
                    tracing::warn!("could not save the SSH credential: {}", e.message);
                }
            }
            self.ssh.session(config).await?
        })
    }

    /// Data Source › SSH/SSL › Test SSH Tunnel: logs in to the SSH host and checks that it reaches
    /// the database host and port, without logging in to the database.
    pub async fn test_tunnel(&self, source: &DataSource, ssh_secret: Option<String>) -> IdeResult<String> {
        let source = &source.resolved()?;
        let ssh = source
            .ssh
            .as_ref()
            .filter(|s| s.enabled && tunneled(source.driver))
            .ok_or_else(|| IdeError::invalid("This data source does not use an SSH tunnel"))?;
        let session = self.ssh_session(source, ssh, ssh_secret).await?;
        let (host, port) = tunnel_target(source);
        drop(Tunnel::open(session.clone(), host, port).await?);
        Ok(format!("{} reaches {host}:{port}", session.label()))
    }

    /// Connects with `source` as given (not necessarily saved): Test Connection.
    pub async fn test(
        &self,
        source: &DataSource,
        password: Option<String>,
        ssh_secret: Option<String>,
    ) -> IdeResult<String> {
        if source.external_tunnel.is_some() {
            return Err(IdeError::invalid("Review the external tunnel in the local Test Connection dialog"));
        }
        self.test_connection(source, password, ssh_secret, route::RouteUse::Test).await
    }

    pub async fn test_external_tunnel(&self, source: &DataSource, password: Option<String>) -> IdeResult<String> {
        self.external_config(source)?;
        self.test_connection(source, password, None, route::RouteUse::ReviewedExternalTest).await
    }

    async fn test_connection(
        &self,
        source: &DataSource,
        password: Option<String>,
        ssh_secret: Option<String>,
        purpose: route::RouteUse,
    ) -> IdeResult<String> {
        let source = &source.resolved()?;
        if source.duck_lake.is_some() {
            reject_duck_lake_password(password.as_deref())?;
            reject_duck_lake_password(ssh_secret.as_deref())?;
        }
        let password = match password {
            Some(p) => Some(p),
            None => self.password(source).await,
        };
        let (target, _tunnel) = self.endpoint(source, ssh_secret, purpose).await?;
        self.restore_sso(source).await;
        let connected = self.open_pool(&target, password.as_deref(), true).await;
        self.keep_sso(source).await;
        let pool = connected.map_err(|e| self.connection_error(e, source))?;
        if let Pool::Jdbc(p) = &pool {
            let version = p.version.clone();
            pool.close().await;
            return Ok(version);
        }
        if let Pool::Mongo(p) = &pool {
            let version = Box::pin(p.version()).await;
            pool.close().await;
            return version;
        }
        let version = match source.driver {
            DbDriver::Jdbc | DbDriver::Mongodb => {
                return Err(IdeError::internal(format!("{:?} tells its version without a query", source.driver)));
            }
            DbDriver::Sqlite => "SELECT 'SQLite ' || sqlite_version()",
            DbDriver::Postgres | DbDriver::Clickhouse => "SELECT version()",
            DbDriver::Mysql => "SELECT CONCAT(@@version_comment, ' ', VERSION())",
            DbDriver::SqlServer => "SELECT @@VERSION",
            DbDriver::Oracle => "SELECT banner FROM v$version WHERE banner LIKE 'Oracle%' AND ROWNUM = 1",
            DbDriver::Snowflake => "SELECT 'Snowflake ' || CURRENT_VERSION()",
        };
        let result = match &pool {
            // On the session the login opened: metadata has its own, which would sign in again.
            Pool::Snowflake(p) => p.execute(version, 1, &CancellationToken::new()).await.map(|r| r.rows),
            _ => pool.rows(version, 1).await,
        };
        pool.close().await;
        let strict = pool.transaction_read_only()
            || source.external_tunnel.is_some()
            || matches!(source.driver, DbDriver::Clickhouse | DbDriver::Snowflake);
        let rows = if strict { result? } else { result.unwrap_or_default() };
        let v = rows.into_iter().next().and_then(|r| r.into_iter().next().flatten());
        let mut message = v.unwrap_or_else(|| "Connected".into());
        if pool.transaction_read_only() {
            message.push_str(
                "\nRead-only queries use BEGIN READ ONLY because this endpoint rejected the startup setting.",
            );
        }
        Ok(message)
    }

    /// Runs `job` with the client tool at `executable` against target `id`, connected like the
    /// data source (through its SSH tunnel, with its SSL settings and password), until it exits
    /// or `cancel` fires. Connects first, so a missing password fails the way it does for a
    /// console. Returns the exit code.
    pub async fn run_tool(
        &self,
        id: &str,
        executable: &std::path::Path,
        job: &tools::DbToolJob,
        cancel: &CancellationToken,
        on_output: impl FnMut(Vec<tools::ToolLine>),
    ) -> IdeResult<Option<i32>> {
        let tool = job.tool();
        if !tool.is_program(executable) {
            return Err(IdeError::invalid(format!("{} is not {}", executable.display(), tool.program())));
        }
        let source = self.source(id)?;
        if source.driver != tool.driver() {
            return Err(IdeError::invalid(format!("{} cannot connect to {}", tool.program(), source.name)));
        }
        // Keep the same route as the connected pool for the entire tool invocation.
        let connection = self.connection(id).await?;
        let target = connection.target(&source);
        let password = self.password(&source).await;
        let mut prepared = tools::prepare(job, executable, &target, password.as_deref())?;
        if source.external_tunnel.is_some() {
            // libpq gives PGHOSTADDR precedence over --host when choosing the TCP peer.
            prepared.env.push(("PGHOSTADDR".into(), target.host.clone()));
        }
        tools::run(executable, &prepared.args, &prepared.env, prepared.input.as_deref(), cancel, on_output).await
    }

    /// The command [`DbManager::run_tool`] would run, for the dialogs' preview: the data source's
    /// own host and port (not a tunnel's local end), and no password.
    pub fn tool_preview(&self, id: &str, executable: &std::path::Path, job: &tools::DbToolJob) -> IdeResult<String> {
        let source = self.source(id)?;
        let prepared = tools::prepare(job, executable, &source, None)?;
        Ok(tools::command_line(executable, &prepared.args, job.input()))
    }

    /// The PostgreSQL server's `server_version_num` (`150013` for 15.13).
    pub async fn server_version(&self, id: &str) -> IdeResult<u32> {
        let pool = self.pool(id).await?;
        if pool.driver() != DbDriver::Postgres {
            return Err(IdeError::invalid("not a PostgreSQL data source"));
        }
        let rows = pool.rows("SHOW server_version_num", 1).await?;
        rows.into_iter()
            .next()
            .and_then(|r| r.into_iter().next().flatten())
            .and_then(|v| v.trim().parse().ok())
            .ok_or_else(|| IdeError::internal("no server version"))
    }

    /// Credential key of the single sign-on ID token of data source `id`.
    pub(super) fn sso_credential(id: &str) -> String {
        format!("{id}#sso")
    }

    /// Hands the saved single sign-on token of `source` to the driver, so it signs in without the browser.
    pub(crate) async fn restore_sso(&self, source: &DataSource) {
        let Some(key) = snowflake::sso_key(source) else { return };
        if snowflake::sso_token(&key).is_none()
            && let Some(saved) = self.store_of(source).get(&Self::sso_credential(&source.id))
        {
            snowflake::sso_seed(&key, &saved);
        }
    }

    /// Keeps the token the last sign-in of `source` left in the credential store (or forgets a refused one).
    pub(crate) async fn keep_sso(&self, source: &DataSource) {
        let Some(key) = snowflake::sso_key(source) else { return };
        if source.id.is_empty() {
            return;
        }
        let credential = Self::sso_credential(&source.id);
        let store = self.store_of(source);
        let (now, saved) = (snowflake::sso_token(&key), store.get(&credential));
        if now == saved {
            return;
        }
        match now {
            Some(token) => {
                if let Err(e) = store.set(&credential, &token) {
                    tracing::warn!("the single sign-on is not in the credential store: {}", e.message);
                }
            }
            None => store.delete(&credential),
        }
    }
}
