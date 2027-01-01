//! The user's own command, arguments and environment for a built-in agent.

use super::{COPILOT_GITHUB_ACCOUNT_ENV, ProviderSpec, allows_additional_args, builtin_spec};
use crate::providers::provider::custom::{CustomAgent, validated_custom_id};
use ide_ai::SecretStore as EnvSecrets;
use ide_core::{IdeError, IdeResult};
use std::collections::BTreeMap;
use std::path::Path;

/// Overrides built-in `id`'s command through its agent file, preserving other
/// customizations. `None` restores the built-in command and removes a redundant file.
pub(crate) fn set_builtin_command(
    custom_dir: &Path,
    secrets: Option<&dyn EnvSecrets>,
    id: &str,
    command: Option<&str>,
) -> IdeResult<()> {
    update_builtin(custom_dir, secrets, id, |agent, builtin| {
        agent.command = command.unwrap_or(&builtin.command).to_owned();
        Ok(())
    })
}

/// Appends arguments to a directly launched built-in ACP agent; an empty list resets them.
pub(crate) fn set_builtin_additional_args(
    custom_dir: &Path,
    secrets: Option<&dyn EnvSecrets>,
    id: &str,
    args: Vec<String>,
) -> IdeResult<()> {
    update_builtin(custom_dir, secrets, id, |agent, builtin| {
        if !allows_additional_args(builtin, agent.driver) {
            return Err(IdeError::invalid(format!("{id} does not support additional arguments")));
        }
        agent.additional_args = args;
        Ok(())
    })
}

/// The environment built-in `id` (or an instance of one) starts with, through its agent file
/// (empty clears it).
pub(crate) fn set_builtin_env(
    custom_dir: &Path,
    secrets: Option<&dyn EnvSecrets>,
    id: &str,
    env: BTreeMap<String, String>,
) -> IdeResult<()> {
    if builtin_spec(id).is_none() {
        return set_instance_env(custom_dir, secrets, id, env);
    }
    if id == "copilot" {
        let file = custom_dir.join("copilot.toml");
        if file.try_exists()?
            && let mut agent = CustomAgent::read_with(&file, id, secrets).map_err(IdeError::invalid)?
            && agent.registry.is_some()
        {
            let existing = agent.env.clone();
            let mut existing_launch_env = existing.clone();
            let mut next_launch_env = env.clone();
            existing_launch_env.remove(COPILOT_GITHUB_ACCOUNT_ENV);
            next_launch_env.remove(COPILOT_GITHUB_ACCOUNT_ENV);
            if existing_launch_env != next_launch_env {
                return Err(IdeError::invalid(format!("{id} is installed from the ACP Registry")));
            }
            match env.get(COPILOT_GITHUB_ACCOUNT_ENV).filter(|value| !value.trim().is_empty()) {
                Some(account) => {
                    agent.env.insert(COPILOT_GITHUB_ACCOUNT_ENV.into(), account.trim().into());
                }
                None => {
                    agent.env.remove(COPILOT_GITHUB_ACCOUNT_ENV);
                }
            }
            return agent.write(&file).map_err(Into::into);
        }
    }
    update_builtin(custom_dir, secrets, id, |agent, _| {
        agent.env = env;
        Ok(())
    })
}

/// An instance's environment is all its own: never merged with its base's.
fn set_instance_env(
    custom_dir: &Path,
    secrets: Option<&dyn EnvSecrets>,
    id: &str,
    env: BTreeMap<String, String>,
) -> IdeResult<()> {
    let id = validated_custom_id(id)?;
    let _lock = lock_custom_agents(custom_dir)?;
    let file = custom_dir.join(format!("{id}.toml"));
    let mut agent = match CustomAgent::read_with(&file, &id, secrets) {
        Ok(agent) if agent.registry.is_none() && agent.base.as_deref().is_some_and(|b| builtin_spec(b).is_some()) => {
            agent
        }
        _ => return Err(IdeError::invalid(format!("{id} is not a built-in agent or an instance of one"))),
    };
    agent.env = env;
    agent.write_with(&file, &id, secrets)
}

/// Changes built-in `id`'s agent file; a file left with only the built-in's values is removed.
fn update_builtin(
    custom_dir: &Path,
    secrets: Option<&dyn EnvSecrets>,
    id: &str,
    change: impl FnOnce(&mut CustomAgent, &ProviderSpec) -> IdeResult<()>,
) -> IdeResult<()> {
    let Some(builtin) = builtin_spec(id) else {
        return Err(IdeError::invalid(format!("{id} is not a built-in agent")));
    };
    let file = custom_dir.join(format!("{id}.toml"));
    let mut agent = if file.try_exists()? {
        CustomAgent::read_with(&file, id, secrets).map_err(IdeError::invalid)?
    } else {
        CustomAgent {
            name: Some(builtin.name.clone()),
            base: None,
            driver: builtin.driver,
            command: builtin.command.clone(),
            args: builtin.args.clone(),
            additional_args: Vec::new(),
            env: BTreeMap::new(),
            registry: None,
        }
    };
    if agent.registry.is_some() {
        return Err(IdeError::invalid(format!("{id} is installed from the ACP Registry")));
    }
    change(&mut agent, &builtin)?;
    if agent.command == builtin.command
        && agent.name.as_deref() == Some(builtin.name.as_str())
        && agent.driver == builtin.driver
        && agent.args == builtin.args
        && agent.additional_args.is_empty()
        && agent.env.is_empty()
    {
        match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        forget_env(secrets, id, &[]);
        return Ok(());
    }
    agent.write_with(&file, id, secrets)
}

/// Project backends can share a config directory. Keep the ID check, credential
/// changes and file write in the same critical section.
pub(super) fn lock_custom_agents(custom_dir: &Path) -> std::io::Result<std::fs::File> {
    std::fs::create_dir_all(custom_dir)?;
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(custom_dir.join(".custom-agents.lock"))?;
    lock.lock()?;
    Ok(lock)
}

pub(super) fn env_key(id: &str, name: &str) -> String {
    format!("agent/{id}/env/{}", name.replace('%', "%25").replace('/', "%2F"))
}

/// Forgets agent `id`'s saved environment values, except `keep`.
pub(super) fn forget_env(secrets: Option<&dyn EnvSecrets>, id: &str, keep: &[String]) {
    let Some(secrets) = secrets else { return };
    for key in secrets.keys(&format!("agent/{id}/env/")) {
        if !keep.contains(&key) {
            secrets.delete(&key);
        }
    }
}
