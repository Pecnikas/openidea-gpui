//! SSH configuration commands shared by the desktop shell's IPC commands and the remote
//! server ([`crate::rpc`]). A remote window connects from the server (deployment, database
//! tunnels, run targets, SSH sessions), so the host keys it trusts and the passwords it is
//! given belong to the server's [`ide_ssh::SshManager`], not the desktop's.
use crate::Host;
use ide_command::command;
use ide_core::event::NotifyLevel;
use ide_core::remote_settings::SshConfiguration;
use ide_core::{IdeError, IdeEvent, IdeResult};
use ide_ssh::secrets::LegacyPasswordAction;
use ide_workspace::SettingsScope;
use std::sync::Arc;

/// Adds `config` to the user's SSH configurations on the machine that connects.
#[command(trust = always)]
pub async fn ssh_add_config(host: &Arc<Host>, window: &str, config: SshConfiguration) -> IdeResult<()> {
    let (host, window) = (host.clone(), window.to_owned());
    crate::ops::blocking(move || {
        let mut configs = host.global_settings.effective().ssh.configs;
        if configs.iter().any(|c| c.id == config.id) {
            return Err(IdeError::invalid(format!("The SSH configuration {} is there already", config.id)));
        }
        configs.push(config);
        let value = serde_json::to_string(&configs).map_err(|e| IdeError::internal(e.to_string()))?;
        crate::ops::project::settings_set(&host, &window, SettingsScope::Global, "ssh.configs".into(), value).map(drop)
    })
    .await
}

/// Connects with the configuration `id`, for a terminal or a file list that follows.
#[command(trust = always)]
pub async fn ssh_connect(host: &Host, id: String) -> IdeResult<()> {
    host.ssh.session(&id).await.map(drop)
}

/// Test Connection: connects with `config` as edited (not necessarily saved).
#[command(trust = always)]
pub async fn ssh_test(
    host: &Host,
    config: SshConfiguration,
    secret: Option<String>,
    proxy_password: Option<String>,
) -> IdeResult<String> {
    host.ssh.test(&config, &config.id, secret, proxy_password).await
}

/// Remembers the password / passphrase of configuration `id` (`None` forgets it).
#[command(trust = always)]
pub async fn ssh_set_secret(host: &Host, window: &str, id: String, secret: Option<String>, save: bool) {
    let ssh = host.ssh.clone();
    let sink = host.window_sink(window);
    match tokio::task::spawn_blocking(move || ssh.set_secret(&id, secret, save)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            sink.emit(IdeEvent::Notify {
                level: NotifyLevel::Warning,
                title: "Could not save credential".into(),
                body: Some(e.message),
            });
        }
        Err(_) => {
            sink.emit(IdeEvent::Notify {
                level: NotifyLevel::Warning,
                title: "Could not save credential".into(),
                body: None,
            });
        }
    }
}

/// `Some` means legacy credentials remain in plaintext on this host.
#[command(trust = always)]
pub async fn ssh_legacy_passwords(host: &Host, action: LegacyPasswordAction) -> IdeResult<Option<String>> {
    let ssh = host.ssh.clone();
    tokio::task::spawn_blocking(move || ssh.resolve_legacy_passwords(action))
        .await
        .map_err(|e| IdeError::internal(e.to_string()))?
}

/// Whether a password is saved under `key` (an FTP deployment server's).
#[command(trust = always)]
pub async fn ssh_password_saved(host: &Host, key: String) -> bool {
    let ssh = host.ssh.clone();
    match tokio::task::spawn_blocking(move || ssh.password_saved(&key)).await {
        Ok(saved) => saved,
        Err(e) => {
            tracing::warn!("cannot tell whether an SSH password is saved, the question failed: {e}");
            false
        }
    }
}

/// Whether connecting with configuration `id` needs a password first.
#[command(trust = always)]
pub async fn ssh_needs_secret(host: &Host, id: String) -> IdeResult<bool> {
    let ssh = host.ssh.clone();
    tokio::task::spawn_blocking(move || {
        let config = ssh.config(&id)?;
        Ok(ssh.needs_secret(&config))
    })
    .await
    .map_err(|e| IdeError::internal(e.to_string()))?
}

/// Trusts the host key that failed the last connection of configuration `id`.
#[command(trust = always)]
pub async fn ssh_trust_host(host: &Host, id: String) -> IdeResult<()> {
    host.ssh.trust_host(&id).await
}

/// Ids of the configurations with an open connection.
#[command(trust = always)]
pub fn ssh_connected(host: &Host) -> Vec<String> {
    host.ssh.connected()
}

#[command(trust = always)]
pub fn ssh_disconnect(host: &Host, id: String) {
    host.ssh.disconnect(&id);
}

ide_command::domain!(
    ssh:
    ssh_add_config,
    ssh_connect,
    ssh_connected,
    ssh_disconnect,
    ssh_legacy_passwords,
    ssh_needs_secret,
    ssh_password_saved,
    ssh_set_secret,
    ssh_test,
    ssh_trust_host,
);
