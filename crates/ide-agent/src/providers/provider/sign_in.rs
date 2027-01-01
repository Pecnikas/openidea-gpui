//! Signing in to an agent, and reading whether it is signed in.

use super::{ProviderSpec, builtin_spec, is_executable, registry_uses_separate_binary};
use crate::model::{AgentSource, ClaudeAuthStatus};
use crate::providers::provider::github::{AMBIENT_COPILOT_AUTH_VARS, enterprise_host_url, is_copilot_provider};
use crate::providers::provider::launch::{expand_home, render_shell_command};
use ide_core::{IdeError, IdeResult};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

impl ProviderSpec {
    pub(crate) fn login_hint(&self, program: &Path) -> String {
        if !program.is_absolute() {
            return self.login_hint.clone();
        }
        let search = ide_core::tool_path::search_path();
        let builtin = builtin_spec(self.base_id());
        let on_path = builtin.as_ref().and_then(|b| ide_core::process::find_executable(&b.command, &search));
        render_login_hint(self, program, on_path.as_deref(), cfg!(windows))
    }

    pub(crate) fn sign_in_message(&self, auth_methods: &[Value]) -> String {
        let name = &self.name;
        let program = Path::new(&self.command);
        let terminal_args = matches!(self.source, AgentSource::Registry { .. })
            .then(|| {
                auth_methods.iter().find_map(|method| {
                    if method.get("type").and_then(Value::as_str) != Some("terminal") {
                        return None;
                    }
                    method.get("args")?.as_array()?.iter().map(Value::as_str).collect::<Option<Vec<_>>>()
                })
            })
            .flatten();
        let hint = match terminal_args {
            Some(args) => {
                let command = render_shell_command(program, args, cfg!(windows));
                format!("Run `{command}` in a terminal.")
            }
            None => self.login_hint(program),
        };
        format!("{name} needs you to sign in. {hint}")
    }

    /// Resolves the executable, arguments, and environment to run this agent's interactive
    /// sign-in flow directly in an IDE PTY without shell quoting.
    pub(crate) fn login_launch(&self, cwd: &Path, terminal_auth_args: Option<&[String]>) -> IdeResult<LoginLaunch> {
        self.login_launch_with_host(cwd, terminal_auth_args, None)
    }

    /// Like `login_launch`, with an optional GitHub Enterprise host for `copilot login --host`.
    pub(crate) fn login_launch_with_host(
        &self,
        cwd: &Path,
        terminal_auth_args: Option<&[String]>,
        enterprise_host: Option<&str>,
    ) -> IdeResult<LoginLaunch> {
        let enterprise_host =
            enterprise_host.map(str::trim).filter(|host| !host.is_empty()).map(enterprise_host_url).transpose()?;
        let mut launch =
            self.resolve_login(cwd, terminal_auth_args, true, enterprise_host.as_deref()).ok_or_else(|| {
                IdeError::unavailable(format!("{} cannot be signed in directly from OpenIDEA", self.name))
            })?;
        let mut env = launch.env.into_iter().collect();
        crate::providers::node_runtime::prepare(&self.name, &mut launch.program, &mut launch.args, &mut env, cwd)?;
        launch.env = env.into_iter().collect();
        Ok(launch)
    }

    pub(super) fn resolve_login(
        &self,
        cwd: &Path,
        terminal_auth_args: Option<&[String]>,
        pick_newest: bool,
        enterprise_host: Option<&str>,
    ) -> Option<LoginLaunch> {
        let search = ide_core::tool_path::search_path();
        let resolve_exe = |cmd: &str, env: &[(String, String)]| -> Option<PathBuf> {
            let spawned = ide_jsonrpc::resolve_spawn_program(cmd, env);
            let candidate =
                if spawned.components().count() > 1 && !spawned.is_absolute() { cwd.join(&spawned) } else { spawned };
            if candidate.is_absolute() && is_executable(&candidate) {
                return Some(candidate);
            }
            ide_core::tool_path::find_command(&candidate.to_string_lossy(), &search, cwd)
        };

        if let Some((separate_cmd, separate_args)) = match self.base_id() {
            "claude-acp" => Some(("claude", &["auth", "login"][..])),
            "codex-acp" => Some(("codex", &["login"][..])),
            "vibe" => Some(("vibe", &[][..])),
            _ => None,
        } {
            let program = resolve_exe(separate_cmd, &self.env)?;
            return Some(LoginLaunch {
                program,
                args: separate_args.iter().map(|s| (*s).to_owned()).collect(),
                env: self.env.iter().map(|(name, value)| (name.clone(), expand_home(value))).collect(),
            });
        }

        if let Some(builtin) = builtin_spec(self.base_id())
            && !(matches!(self.source, AgentSource::Registry { .. }) && registry_uses_separate_binary(&self.id))
        {
            let mut args = terminal_auth_args
                .filter(|_| matches!(self.source, AgentSource::Registry { .. }))
                .map(<[String]>::to_vec)
                .or_else(|| builtin_login_args(&builtin))?;
            let resolved = self.clone().resolve_launch(cwd, true, pick_newest);
            let program = resolve_exe(&resolved.command, &resolved.env)?;
            let mut env: BTreeMap<String, String> = resolved.env.into_iter().collect();
            if is_copilot_provider(self.base_id()) {
                if let Some(host) = enterprise_host
                    && args.first().is_some_and(|arg| arg == "login")
                {
                    args.push("--host".into());
                    args.push(host.to_owned());
                }
                for key in AMBIENT_COPILOT_AUTH_VARS {
                    env.insert(key.to_owned(), String::new());
                }
            }
            return Some(LoginLaunch { program, args, env });
        }

        let args = terminal_auth_args?.to_vec();
        let resolved = self.clone().resolve_launch(cwd, true, pick_newest);
        let program = resolve_exe(&resolved.command, &resolved.env)?;
        Some(LoginLaunch { program, args, env: resolved.env.into_iter().collect() })
    }

    /// Asks Claude Code which account its sessions use, with the executable and environment
    /// Sign In runs. `None` when that is unknown.
    pub(crate) fn claude_auth_status(&self, cwd: &Path) -> Option<ClaudeAuthStatus> {
        if self.base_id() != "claude" {
            return None;
        }
        let launch = self.resolve_login(cwd, None, true, None)?;
        parse_claude_auth_status(&self.status_output(cwd, launch, &["auth", "status"])?)
    }

    pub(super) fn status_output(&self, cwd: &Path, mut launch: LoginLaunch, args: &[&str]) -> Option<Vec<u8>> {
        launch.args = args.iter().map(|arg| (*arg).to_owned()).collect();
        let mut env = launch.env.into_iter().collect();
        crate::providers::node_runtime::prepare(&self.name, &mut launch.program, &mut launch.args, &mut env, cwd)
            .ok()?;
        let mut cmd = std::process::Command::new(&launch.program);
        cmd.args(&launch.args).current_dir(cwd).envs(ide_core::process::shell_env_in(cwd)).envs(env);
        ide_core::process::prepare(&mut cmd);
        let cmd = ide_core::process::own_group(&mut cmd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        // Qoder's account lookup can take longer than a local version probe on Windows.
        let out = if matches!(self.base_id(), "qoder" | "qodercn") {
            crate::native::command_output_with_timeout(cmd, std::time::Duration::from_secs(15))
        } else {
            crate::native::bounded_command_output(cmd)
        }?;
        out.status.success().then_some(out.stdout)
    }

    pub(crate) fn can_sign_in(&self, cwd: &Path, terminal_auth_args: Option<&[String]>) -> bool {
        self.resolve_login(cwd, terminal_auth_args, false, None).is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginLaunch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

pub(super) fn parse_qoder_signed_in(stdout: &[u8]) -> Option<bool> {
    #[derive(Deserialize)]
    struct Status {
        logged_in: bool,
    }
    serde_json::from_slice::<Status>(stdout).ok().map(|status| status.logged_in)
}

pub(super) fn parse_claude_auth_status(stdout: &[u8]) -> Option<ClaudeAuthStatus> {
    let status: Value = serde_json::from_slice(stdout).ok()?;
    let text =
        |key: &str| status.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    Some(ClaudeAuthStatus {
        signed_in: status.get("loggedIn")?.as_bool()?,
        email: text("email"),
        organization: text("orgName"),
    })
}

pub(super) fn builtin_login_args(builtin: &ProviderSpec) -> Option<Vec<String>> {
    let prefix = format!("Run `{}", builtin.command);
    let rest = builtin.login_hint.strip_prefix(&prefix)?.strip_prefix([' ', '`']);
    match rest {
        Some(after_space) if builtin.login_hint[prefix.len()..].starts_with(' ') => {
            let (args, _) = after_space.split_once('`')?;
            Some(args.split_whitespace().map(str::to_owned).collect())
        }
        Some(_) => Some(Vec::new()),
        None => None,
    }
}

pub(super) fn render_login_hint(spec: &ProviderSpec, program: &Path, on_path: Option<&Path>, windows: bool) -> String {
    let Some(builtin) = builtin_spec(spec.base_id()) else { return spec.login_hint.clone() };
    let prefix = format!("Run `{}", builtin.command);
    let Some(rest) = spec.login_hint.strip_prefix(&prefix).filter(|rest| rest.starts_with([' ', '`'])) else {
        return spec.login_hint.clone();
    };
    let same_path = |a: &Path, b: &Path| {
        a == b || dunce::canonicalize(a).ok().zip(dunce::canonicalize(b).ok()).is_some_and(|(a, b)| a == b)
    };
    if on_path.is_some_and(|path| same_path(path, program)) {
        return spec.login_hint.clone();
    }
    let (args, suffix) = rest.split_once('`').expect("built-in login hints delimit their command");
    let command = render_shell_command(program, args.split_whitespace(), windows);
    match suffix {
        " in a terminal." => format!("Run `{command}` in a terminal."),
        " in a terminal and sign in." => format!("Run `{command}` in a terminal and sign in."),
        _ => spec.login_hint.clone(),
    }
}
