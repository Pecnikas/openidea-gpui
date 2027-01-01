//! User-defined agents in `<config>/agents`.

use super::{Driver, ProviderSpec, allows_additional_args, builtin_spec, builtins, registry_uses_separate_binary};
use crate::model::{AcpImportOutcome, AgentSource, CustomAgentInput};
use crate::providers::provider::builtin::{env_key, forget_env, lock_custom_agents};
use ide_ai::SecretStore as EnvSecrets;
use ide_core::{IdeError, IdeResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Saves a new custom agent; refuses built-in and ACP Registry ids, taken ids
/// and an empty command. The id is also the agent file's name, so it must be
/// a safe file stem. An instance of a built-in (`base`) may leave the command
/// empty to launch as its base does.
pub(crate) fn save_custom(
    custom_dir: &Path,
    secrets: Option<&dyn EnvSecrets>,
    input: &CustomAgentInput,
) -> IdeResult<()> {
    let id = validated_custom_id(&input.id)?;
    if builtin_spec(&id).is_some() {
        return Err(IdeError::invalid(format!("{id} is a built-in agent; change its command instead")));
    }
    let base = match input.base.as_deref() {
        Some(base) => {
            Some(builtin_spec(base).ok_or_else(|| IdeError::invalid(format!("{base} is not a built-in agent")))?)
        }
        None => None,
    };
    let inherits = input.command.trim().is_empty();
    if inherits && base.is_none() {
        return Err(IdeError::invalid("the agent command must not be empty"));
    }
    if inherits && !input.args.is_empty() {
        return Err(IdeError::invalid("an agent without its own command takes no arguments"));
    }
    let _lock = lock_custom_agents(custom_dir)?;
    let file = custom_dir.join(format!("{id}.toml"));
    if file.try_exists()? {
        if CustomAgent::read(&file).is_ok_and(|a| a.registry.is_some()) {
            return Err(IdeError::invalid(format!(
                "{id} is installed from the ACP Registry; uninstall it there to replace it"
            )));
        }
        return Err(IdeError::invalid(format!("there is already a custom agent '{id}'")));
    }
    CustomAgent {
        name: Some(input.name.clone()),
        driver: base.as_ref().filter(|_| !inherits).map_or(Driver::Acp, |b| b.driver),
        command: if inherits { String::new() } else { input.command.clone() },
        base: base.map(|b| b.id),
        args: input.args.clone(),
        additional_args: Vec::new(),
        env: input.env.clone(),
        registry: None,
    }
    .write_with(&file, &id, secrets)
}

/// Removes a custom agent's file; refuses built-in, ACP Registry and missing ids.
pub(crate) fn remove_custom(custom_dir: &Path, secrets: Option<&dyn EnvSecrets>, id: &str) -> IdeResult<()> {
    let id = validated_custom_id(id)?;
    let id = id.as_str();
    if builtin_spec(id).is_some() {
        return Err(IdeError::invalid(format!("{id} is a built-in agent and cannot be removed")));
    }
    let _lock = lock_custom_agents(custom_dir)?;
    let file = custom_dir.join(format!("{id}.toml"));
    let agent =
        CustomAgent::read(&file).map_err(|_| IdeError::not_found(format!("there is no custom agent '{id}'")))?;
    if agent.registry.is_some() {
        return Err(IdeError::invalid(format!("{id} is installed from the ACP Registry; uninstall it there")));
    }
    if agent.base.is_some()
        && let Some(store) = secrets
    {
        crate::providers::model_services::detach(store, id)?;
    }
    match std::fs::remove_file(&file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => {
            forget_env(secrets, id, &[]);
            Ok(())
        }
    }
}

/// Imports a JetBrains `acp.json` file's `agent_servers` entries as custom
/// agents, one outcome per entry; entries that collide, lack a command or
/// have no usable name are skipped with a reason.
pub(crate) fn import_acp(
    custom_dir: &Path,
    secrets: Option<&dyn EnvSecrets>,
    text: &str,
) -> IdeResult<Vec<AcpImportOutcome>> {
    #[derive(Deserialize)]
    struct AcpJson {
        #[serde(default)]
        agent_servers: BTreeMap<String, AcpServer>,
    }
    #[derive(Deserialize)]
    struct AcpServer {
        #[serde(default)]
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    }
    let parsed: AcpJson =
        serde_json::from_str(text).map_err(|e| IdeError::invalid(format!("not an acp.json file: {e}")))?;
    let _lock = lock_custom_agents(custom_dir)?;
    let mut outcomes = Vec::with_capacity(parsed.agent_servers.len());
    for (name, server) in parsed.agent_servers {
        let id = slugify_id(&name);
        let mut outcome = AcpImportOutcome { name, id: id.clone(), saved: false, reason: String::new() };
        if id.is_empty() {
            outcome.reason = "the name has no usable characters for an id".to_owned();
        } else if builtin_spec(&id).is_some() {
            outcome.reason = format!("{id} is a built-in agent");
        } else if server.command.trim().is_empty() {
            outcome.reason = "the entry has no command".to_owned();
        } else if custom_dir.join(format!("{id}.toml")).try_exists()? {
            outcome.reason = format!("there is already a custom agent '{id}'");
        } else {
            CustomAgent {
                name: Some(outcome.name.clone()),
                base: None,
                driver: Driver::Acp,
                command: server.command,
                args: server.args,
                additional_args: Vec::new(),
                env: server.env,
                registry: None,
            }
            .write_with(&custom_dir.join(format!("{id}.toml")), &id, secrets)?;
            outcome.saved = true;
        }
        outcomes.push(outcome);
    }
    Ok(outcomes)
}

/// A custom agent id doubles as a file stem: letters, digits, `-` and `_` only.
pub(super) fn validated_custom_id(id: &str) -> IdeResult<String> {
    if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Ok(id.to_owned());
    }
    Err(IdeError::invalid(format!("'{id}' is not a usable agent id (letters, digits, '-' and '_' only)")))
}

/// Turns an `acp.json` server name into a file-stem id (`"My Agent!"` → `"my-agent"`).
pub(crate) fn slugify_id(name: &str) -> String {
    let mut id = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            id.push(c.to_ascii_lowercase());
        } else if !id.ends_with('-') {
            id.push('-');
        }
    }
    id.trim_matches('-').to_owned()
}

/// An agent file, `<config>/agents/<id>.toml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CustomAgent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The built-in agent this one is an instance of; without a `command` it launches as the base does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(default, skip_serializing_if = "Driver::is_acp")]
    pub driver: Driver,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Kept separate from `args` so Settings reset does not erase a hand-written launch line.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Set when the agent was installed from the ACP Registry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry: Option<RegistryRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RegistryRef {
    pub id: String,
    pub version: String,
}

impl Driver {
    fn is_acp(&self) -> bool {
        *self == Driver::Acp
    }
}

impl CustomAgent {
    pub(crate) fn read(path: &Path) -> Result<Self, String> {
        let agent = std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|t| toml::from_str::<CustomAgent>(&t).map_err(|e| e.to_string()))?;
        if agent.command.is_empty() && agent.base.is_none() {
            return Err("missing field `command`".into());
        }
        Ok(agent)
    }

    /// Writes the file atomically (a reader never sees half of it).
    pub(crate) fn write(&self, path: &Path) -> std::io::Result<()> {
        let text = toml::to_string(self).map_err(std::io::Error::other)?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)
    }

    /// Reads agent `id`'s file with its environment values filled in from `secrets`; values
    /// still written in the file (by hand, by an older version) move there first. A registry
    /// install keeps the environment its registry entry gives it in the file.
    pub(crate) fn read_with(path: &Path, id: &str, secrets: Option<&dyn EnvSecrets>) -> Result<Self, String> {
        let mut agent = Self::read(path)?;
        let Some(secrets) = secrets.filter(|_| agent.registry.is_none()) else {
            return Ok(agent);
        };
        let written = agent.env.values().any(|v| !v.is_empty());
        for (name, value) in agent.env.iter_mut() {
            if value.is_empty()
                && let Some(saved) = secrets.get(&env_key(id, name))
            {
                *value = saved;
            }
        }
        if written && let Err(e) = agent.write_with(path, id, Some(secrets)) {
            tracing::warn!("agent {id}: could not move environment values out of {}: {}", path.display(), e.message);
        }
        Ok(agent)
    }

    /// Writes agent `id`'s file with the environment's names only, its values saved in `secrets`.
    pub(crate) fn write_with(&self, path: &Path, id: &str, secrets: Option<&dyn EnvSecrets>) -> IdeResult<()> {
        let Some(secrets) = secrets.filter(|_| self.registry.is_none()) else {
            return Ok(self.write(path)?);
        };
        let mut keys = Vec::with_capacity(self.env.len());
        for (name, value) in &self.env {
            let key = env_key(id, name);
            if value.is_empty() {
                secrets.delete(&key);
            } else if secrets.get(&key).as_deref() != Some(value.as_str()) {
                secrets.set(&key, value)?;
            }
            keys.push(key);
        }
        forget_env(Some(secrets), id, &keys);
        let names = self.env.keys().map(|name| (name.clone(), String::new())).collect();
        Ok(Self { env: names, ..self.clone() }.write(path)?)
    }
}

/// Built-in agents, then the `*.toml` agents of `custom_dir`; a custom agent with a
/// built-in id replaces it. Instances of a built-in (`base`) are resolved last, against
/// the built-in as its own file left it, so file order does not matter.
pub(crate) fn load(custom_dir: Option<&Path>, secrets: Option<&dyn EnvSecrets>) -> Vec<ProviderSpec> {
    let mut specs = builtins();
    let mut files: Vec<PathBuf> = custom_dir
        .and_then(|d| std::fs::read_dir(d).ok())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .collect();
    files.sort();
    let mut instances = Vec::new();
    for path in files {
        let Some(id) = path.file_stem().and_then(|s| s.to_str()).map(str::to_owned) else { continue };
        let explicit_driver = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| toml::from_str::<toml::Table>(&t).ok())
            .is_some_and(|t| t.contains_key("driver"));
        let agent = match CustomAgent::read_with(&path, &id, secrets) {
            Ok(a) => a,
            Err(e) => {
                tracing::warn!("skipping agent {}: {e}", path.display());
                continue;
            }
        };
        if let Some(base) = agent.base.clone() {
            if builtin_spec(&id).is_some() {
                tracing::warn!("skipping agent {}: a built-in agent cannot have a base", path.display());
            } else if agent.registry.is_some() {
                tracing::warn!("skipping agent {}: an ACP Registry install cannot have a base", path.display());
            } else if builtin_spec(&base).is_none() {
                tracing::warn!("skipping agent {}: {base} is not a built-in agent", path.display());
            } else {
                instances.push((id, agent));
            }
            continue;
        }
        let env: Vec<(String, String)> = agent.env.into_iter().collect();
        let source = match agent.registry {
            Some(r) => AgentSource::Registry { version: r.version, update: None },
            None => AgentSource::Custom,
        };
        let mut spec = ProviderSpec {
            name: agent.name.unwrap_or_else(|| id.clone()),
            driver: agent.driver,
            command: agent.command,
            managed_cli: None,
            args: agent.args,
            additional_args_len: 0,
            service: None,
            env,
            login_hint: "Sign in with the agent's own command line first.".into(),
            source,
            base: None,
            id,
        };
        match specs.iter_mut().find(|s| s.id == spec.id) {
            Some(existing) => {
                if !(matches!(spec.source, AgentSource::Registry { .. }) && registry_uses_separate_binary(&spec.id)) {
                    spec.login_hint = existing.login_hint.clone();
                }
                if !explicit_driver && existing.driver == Driver::Copilot && spec.driver == Driver::Acp {
                    // Registry installs (`github-copilot-cli`) record `args = ["--acp"]` with no
                    // `driver`; upgrade them in place to the native headless driver (which
                    // automatically falls back to `--acp`) while keeping the installed executable
                    // path and registry version tracking. Explicit `driver = "acp"` stays ACP.
                    spec.driver = Driver::Copilot;
                    spec.args = crate::native::copilot::headless_args(&spec.args);
                }
                if spec.source == AgentSource::Custom {
                    if allows_additional_args(existing, spec.driver) {
                        spec.additional_args_len = agent.additional_args.len();
                        spec.args.extend(agent.additional_args);
                    }
                    spec.source = AgentSource::Builtin;
                }
                *existing = spec;
            }
            None => specs.push(spec),
        }
    }
    for (id, agent) in instances {
        let base = agent.base.expect("instances have a base");
        let Some(base_spec) = specs.iter().find(|s| s.id == base && s.base.is_none()) else { continue };
        let (driver, command, args) = if agent.command.is_empty() {
            (base_spec.driver, base_spec.command.clone(), base_spec.args.clone())
        } else {
            (agent.driver, agent.command, agent.args)
        };
        let login_hint = base_spec.login_hint.clone();
        // Copies of one agent follow it, in the order of their file names.
        let at = specs.iter().rposition(|s| s.base_id() == base).map_or(specs.len(), |i| i + 1);
        specs.insert(
            at,
            ProviderSpec {
                name: agent.name.unwrap_or_else(|| id.clone()),
                driver,
                command,
                managed_cli: None,
                args,
                additional_args_len: 0,
                service: None,
                env: agent.env.into_iter().collect(),
                login_hint,
                source: AgentSource::Custom,
                base: Some(base),
                id,
            },
        );
    }
    specs
}
