//! Agents and how to launch them: the built-in ones, plus user-defined agents from
//! `<config>/agents/<id>.toml` (written by hand, or by installing one from the ACP
//! Registry, see `registry`).

pub(crate) mod builtin;
pub(crate) mod custom;
pub(crate) mod github;
pub(crate) mod launch;
pub(crate) mod sign_in;
#[cfg(test)]
mod tests;

use crate::model::{AgentCommandReadOnlyReason, AgentExecutable, AgentExecutables, AgentProvider, AgentSource};
pub(crate) use builtin::{set_builtin_additional_args, set_builtin_command, set_builtin_env};
pub(super) use custom::{CustomAgent, RegistryRef, slugify_id};
pub(crate) use custom::{import_acp, load, remove_custom, save_custom};
pub use github::gh_authenticated_accounts;
pub(crate) use github::{
    copilot_github_account, has_unconfigured_copilot_ambient_token, is_copilot_provider,
    mark_prefer_stored_copilot_auth, prefer_stored_copilot_auth,
};
pub(crate) use launch::expand_home;
pub(super) use launch::render_shell_command;
use launch::{codex_install_dirs, provider_search_dirs};
use serde::{Deserialize, Serialize};
pub use sign_in::LoginLaunch;
use sign_in::parse_qoder_signed_in;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(crate) const COPILOT_GITHUB_ACCOUNT_ENV: &str = "OPENIDEA_COPILOT_GITHUB_ACCOUNT";

/// The protocol an agent speaks. Native ones run behind an in-process ACP endpoint
/// (`native`), so tasks see every agent as ACP and read features from its capabilities.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Driver {
    #[default]
    Acp,
    /// `codex app-server`.
    Codex,
    /// `claude` in stream-json mode.
    Claude,
    /// `copilot --headless --no-auto-update --stdio`.
    Copilot,
}

impl Driver {
    /// Whether a model the agent doesn't list can be sent to it, as relay services need. The
    /// others only take a value from the list they report.
    pub(crate) fn accepts_any_model(self) -> bool {
        matches!(self, Driver::Codex | Driver::Claude)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ProviderSpec {
    pub id: String,
    pub name: String,
    pub driver: Driver,
    pub command: String,
    pub managed_cli: Option<String>,
    pub args: Vec<String>,
    /// Number of trailing arguments added by the built-in agent's settings.
    pub additional_args_len: usize,
    pub service: Option<ide_ai::ResolvedModel>,
    pub env: Vec<(String, String)>,
    /// How to sign in when the agent reports it needs authentication.
    pub login_hint: String,
    pub source: AgentSource,
    /// The built-in agent an instance copies (its identity); `None` for every other agent.
    pub base: Option<String>,
}

/// `(id, name, driver, command line, sign-in hint)`. npm adapters are pinned so a
/// session's protocol does not change under the user.
const BUILTIN: &[(&str, &str, Driver, &[&str], &str)] = &[
    ("claude", "Claude Code", Driver::Claude, &["claude"], "Run `claude auth login` in a terminal."),
    ("codex", "Codex", Driver::Codex, &["codex", "app-server"], "Run `codex login` in a terminal."),
    (
        "claude-acp",
        "Claude Code (ACP)",
        Driver::Acp,
        &["npx", "-y", "@agentclientprotocol/claude-agent-acp@0.97.0"],
        "Run `claude auth login` in a terminal.",
    ),
    (
        "codex-acp",
        "Codex (ACP)",
        Driver::Acp,
        &["npx", "-y", "@agentclientprotocol/codex-acp@2.3.0"],
        "Run `codex login` in a terminal.",
    ),
    (
        "deepseek-harness",
        "DeepSeek Harness",
        Driver::Acp,
        &["dsh", "--profile", "acp"],
        "Run `dsh --profile web` in a terminal and sign in.",
    ),
    ("gemini", "Gemini CLI", Driver::Acp, &["gemini", "--experimental-acp"], "Run `gemini` in a terminal and sign in."),
    (
        "copilot",
        "GitHub Copilot",
        Driver::Copilot,
        &["copilot", "--headless", "--no-auto-update", "--stdio"],
        "Run `copilot login` in a terminal.",
    ),
    ("cursor", "Cursor", Driver::Acp, &["cursor-agent", "acp"], "Run `cursor-agent login` in a terminal."),
    ("opencode", "OpenCode", Driver::Acp, &["opencode", "acp"], "Run `opencode auth login` in a terminal."),
    ("qwen", "Qwen Code", Driver::Acp, &["qwen", "--experimental-acp"], "Run `qwen` in a terminal and sign in."),
    ("qoder", "Qoder", Driver::Acp, &["qodercli", "--acp"], "Run `qodercli login` in a terminal."),
    ("qodercn", "Qoder CN", Driver::Acp, &["qoderclicn", "--acp"], "Run `qoderclicn login` in a terminal."),
    ("codebuddy", "CodeBuddy Code", Driver::Acp, &["codebuddy", "--acp"], "Run `codebuddy` in a terminal and sign in."),
    ("kimi", "Kimi CLI", Driver::Acp, &["kimi", "acp"], "Run `kimi` in a terminal and sign in."),
    ("trae", "TRAE CLI", Driver::Acp, &["traecli", "acp", "serve"], "Run `traecli` in a terminal and sign in."),
    ("goose", "Goose", Driver::Acp, &["goose", "acp"], "Run `goose configure` in a terminal."),
    ("auggie", "Auggie", Driver::Acp, &["auggie", "--acp"], "Run `auggie login` in a terminal."),
    ("kiro", "Kiro", Driver::Acp, &["kiro-cli", "acp"], "Run `kiro-cli login` in a terminal."),
    ("vibe", "Mistral Vibe", Driver::Acp, &["vibe-acp"], "Run `vibe` in a terminal and sign in."),
    ("omp", "OMP", Driver::Acp, &["omp", "acp"], "Run `omp` in a terminal and sign in."),
    ("hermes", "Hermes Agent", Driver::Acp, &["hermes", "acp"], "Run `hermes model` in a terminal."),
    ("antigravity-acp", "Google Antigravity", Driver::Acp, &["agy", "acp"], "Run `agy login` in a terminal."),
    ("jcode", "Jcode", Driver::Acp, &["jcode", "acp"], "Run `jcode login` in a terminal."),
];

fn builtins() -> Vec<ProviderSpec> {
    BUILTIN
        .iter()
        .map(|(id, name, driver, cmd, hint)| ProviderSpec {
            id: (*id).into(),
            name: (*name).into(),
            driver: *driver,
            command: cmd[0].into(),
            managed_cli: None,
            args: cmd[1..].iter().map(|a| (*a).to_owned()).collect(),
            additional_args_len: 0,
            service: None,
            env: Vec::new(),
            login_hint: (*hint).into(),
            source: AgentSource::Builtin,
            base: None,
        })
        .collect()
}

impl ProviderSpec {
    /// The built-in id this agent is an instance of, or else its own id.
    pub(crate) fn base_id(&self) -> &str {
        self.base.as_deref().unwrap_or(&self.id)
    }

    pub(crate) fn executable(&self) -> &str {
        self.managed_cli.as_deref().unwrap_or(&self.command)
    }

    /// The installs Executable offers (`managed`: the copy OpenIDEA installed, whether or not
    /// it is in use) and the executable used for sign-in.
    pub(crate) fn executables(
        &self,
        managed: Option<PathBuf>,
        cwd: &Path,
        terminal_auth_args: Option<&[String]>,
    ) -> AgentExecutables {
        let login = self.resolve_login(cwd, terminal_auth_args, true, None);
        let login_program = login.as_ref().map(|launch| launch.program.to_string_lossy().into_owned());
        let Some(builtin) = builtin_spec(self.base_id()) else {
            return AgentExecutables { login_program, ..Default::default() };
        };
        let signed_in = if matches!(self.base_id(), "qoder" | "qodercn") && self.service.is_none() {
            login
                .and_then(|launch| self.status_output(cwd, launch, &["status", "-o", "json"]))
                .and_then(|stdout| parse_qoder_signed_in(&stdout))
        } else {
            None
        };
        // What an empty setting launches: the built-in command, through the managed install when there is one.
        let mut auto = self.clone();
        auto.command = builtin.command.clone();
        auto.managed_cli = managed.as_deref().and_then(Path::to_str).map(str::to_owned);
        let auto = auto.resolve_launch(cwd, false, true).command;
        let real = |p: &Path| dunce::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let auto = real(Path::new(&auto));
        let dirs = if builtin.driver == Driver::Codex {
            codex_install_dirs(&self.env, cwd)
        } else {
            provider_search_dirs(&self.env)
        };
        let found = managed
            .into_iter()
            .map(|p| {
                let version = crate::native::install_version(&p);
                (p, version, true)
            })
            .chain(crate::native::installs_in(&builtin.command, dirs).into_iter().map(|(p, v)| (p, v, false)));
        let mut seen = Vec::new();
        let installs = found
            .filter(|(p, ..)| {
                let r = real(p);
                let new = !seen.contains(&r);
                seen.push(r);
                new
            })
            .map(|(p, version, managed)| AgentExecutable {
                auto: real(&p) == auto,
                path: p.to_string_lossy().into_owned(),
                version: version.map(|v| v.iter().map(u64::to_string).collect::<Vec<_>>().join(".")),
                managed,
            })
            .collect();
        AgentExecutables { installs, login_program, signed_in }
    }
}

/// Whether `id` names a built-in agent that needs no registry install (native drivers
/// other than `copilot`, and `npx -y` adapters). CLI built-ins (`copilot`, `gemini`, …)
/// can be installed and updated from the ACP Registry into `<config>/agents/<id>.toml`.
pub(crate) fn is_builtin(id: &str) -> bool {
    id != "copilot"
        && BUILTIN
            .iter()
            .any(|&(bid, _, driver, cmd, _)| bid == id && (driver != Driver::Acp || cmd.first() == Some(&"npx")))
}

/// Display name of a built-in agent, when `id` is one.
pub(crate) fn builtin_name(id: &str) -> Option<&'static str> {
    BUILTIN.iter().find(|&&(bid, _, _, _, _)| bid == id).map(|&(_, name, _, _, _)| name)
}

/// The built-in spec of `id`.
pub(crate) fn builtin_spec(id: &str) -> Option<ProviderSpec> {
    builtins().into_iter().find(|s| s.id == id)
}

/// The ACP adapters of Claude Code and Codex, which the native drivers replace: they still
/// launch, but are listed only once customized through an agent file or used by a task.
const UNLISTED: &[&str] = &["claude-acp", "codex-acp"];

pub(crate) fn is_unlisted(spec: &ProviderSpec) -> bool {
    UNLISTED.contains(&spec.id.as_str()) && builtin_spec(&spec.id).as_ref() == Some(spec)
}

/// Built-in CLI agents whose ACP Registry archive ships a separate ACP server binary
/// rather than the CLI itself, so the built-in CLI's login subcommand does not apply
/// to a registry install.
fn registry_uses_separate_binary(id: &str) -> bool {
    id == "antigravity-acp"
}

fn uses_package_runner(command: &str) -> bool {
    matches!(command, "npx" | "bunx" | "uvx")
}

fn allows_additional_args(builtin: &ProviderSpec, driver: Driver) -> bool {
    builtin.driver == Driver::Acp && driver == Driver::Acp && !uses_package_runner(&builtin.command)
}

/// [`describe_with_login`] without a project or terminal sign-in arguments.
pub(crate) fn describe(spec: &ProviderSpec) -> AgentProvider {
    describe_with_login(spec, Path::new("."), None)
}

/// Public launch metadata, keeping the built-in defaults separate from agent-file overrides;
/// whether it can sign in is resolved for `cwd` and the terminal sign-in arguments.
pub(crate) fn describe_with_login(
    spec: &ProviderSpec,
    cwd: &Path,
    terminal_auth_args: Option<&[String]>,
) -> AgentProvider {
    let builtin = builtin_spec(&spec.id);
    let reason = if matches!(spec.source, AgentSource::Registry { .. }) {
        Some(AgentCommandReadOnlyReason::Registry)
    } else if spec.base.is_some() {
        Some(AgentCommandReadOnlyReason::CustomAgent)
    } else if let Some(default) = &builtin {
        uses_package_runner(&default.command).then_some(AgentCommandReadOnlyReason::PackageRunner)
    } else {
        Some(AgentCommandReadOnlyReason::CustomAgent)
    };
    let additional_args = builtin
        .as_ref()
        .filter(|b| reason.is_none() && allows_additional_args(b, spec.driver))
        .map(|_| spec.args[spec.args.len() - spec.additional_args_len..].to_vec());
    AgentProvider {
        id: spec.id.clone(),
        name: spec.name.clone(),
        command: std::iter::once(spec.executable())
            .chain(spec.args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" "),
        program: spec.executable().to_owned(),
        args: spec.args.clone(),
        additional_args,
        default_program: builtin.as_ref().map(|b| b.command.clone()),
        default_args: builtin.as_ref().map(|b| b.args.clone()).unwrap_or_default(),
        login_hint: Some(spec.login_hint(&ide_jsonrpc::resolve_spawn_program(spec.executable(), &spec.env))),
        command_overridden: builtin.as_ref().is_some_and(|b| b.command != spec.command),
        command_editable: reason.is_none(),
        command_read_only_reason: reason,
        installed: if spec.driver == Driver::Codex && spec.executable() == "codex" {
            crate::native::first_install_in("codex", codex_install_dirs(&spec.env, cwd)).is_some()
        } else {
            installed_with_env(spec.executable(), &spec.env)
        },
        cli_install_command: None,
        can_sign_in: spec.can_sign_in(cwd, terminal_auth_args),
        can_check_cli_update: spec.source == AgentSource::Builtin
            && crate::providers::cli_update::package(&spec.id).is_some(),
        accepts_any_model: spec.driver.accepts_any_model(),
        base: spec.base.clone(),
        can_duplicate: builtin.is_some(),
        env: spec.env.iter().cloned().collect(),
        config: vec![],
        thought_levels: BTreeMap::new(),
        commands: vec![],
        source: spec.source.clone(),
    }
}

/// Whether `command` resolves to an executable (a path, or a name on [`ide_core::tool_path::search_path`]).
#[cfg(test)]
pub(crate) fn installed(command: &str) -> bool {
    installed_with_env(command, &[])
}

pub(crate) fn installed_with_env(command: &str, env: &[(String, String)]) -> bool {
    let p = Path::new(command);
    if p.components().count() > 1 || p.is_absolute() {
        return is_executable(p);
    }
    if let Some((_, path)) = env.iter().find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
        && ide_core::process::find_executable(command, std::ffi::OsStr::new(path)).is_some()
    {
        return true;
    }
    ide_core::process::find_executable(command, &ide_core::tool_path::search_path()).is_some()
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}
