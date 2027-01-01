//! The command and environment an agent starts with.

use super::{COPILOT_GITHUB_ACCOUNT_ENV, Driver, ProviderSpec, is_executable};
use crate::providers::provider::github::{
    AMBIENT_COPILOT_AUTH_VARS, copilot_github_account, github_token_for_account, is_copilot_provider,
    prefer_stored_copilot_auth, sanitized_copilot_env,
};
use ide_core::IdeResult;
use std::path::{Path, PathBuf};

impl ProviderSpec {
    /// Resolve once before connecting, so authentication guidance names that same install.
    pub(crate) fn resolve_for_launch(self, cwd: &Path) -> Self {
        let strip = prefer_stored_copilot_auth();
        self.resolve_for_launch_base(cwd, strip)
    }

    pub(crate) fn resolve_for_launch_with_copilot_env(
        self,
        cwd: &Path,
        strip_ambient_tokens: bool,
    ) -> Result<Self, String> {
        let is_copilot = is_copilot_provider(self.base_id());
        let account = is_copilot.then(|| copilot_github_account(&self.env)).flatten();
        let mut resolved = self.resolve_for_launch_base(cwd, strip_ambient_tokens || account.is_some());
        if let Some(account) = account {
            let token = github_token_for_account(&account)?;
            resolved.env.retain(|(name, _)| !AMBIENT_COPILOT_AUTH_VARS.contains(&name.as_str()));
            resolved.env.push(("COPILOT_GITHUB_TOKEN".into(), token));
        }
        Ok(resolved)
    }

    fn resolve_for_launch_base(self, cwd: &Path, strip_ambient_tokens: bool) -> Self {
        self.resolve_launch(cwd, strip_ambient_tokens, true)
    }

    /// Without `pick_newest`, a bare command is looked up on `PATH` without comparing the
    /// installs' versions: enough to know whether it starts, and spawns nothing.
    pub(super) fn resolve_launch(mut self, cwd: &Path, strip_ambient_tokens: bool, pick_newest: bool) -> Self {
        for (_, value) in &mut self.env {
            *value = expand_home(value);
        }
        if let Some(program) = self.managed_cli.take() {
            self.command = program;
        } else if self.driver == Driver::Codex && self.command == "codex" {
            let dirs = codex_install_dirs(&self.env, cwd);
            if pick_newest {
                self.command = crate::native::newest_install_in(&self.command, dirs);
            } else if let Some(program) = crate::native::first_install_in(&self.command, dirs) {
                self.command = program.to_string_lossy().into_owned();
            }
        } else if pick_newest && self.driver != Driver::Acp {
            self.command = crate::native::newest_install(&self.command);
        }
        if is_copilot_provider(self.base_id()) {
            self.env = sanitized_copilot_env(&self.env, cwd, strip_ambient_tokens);
            self.env.retain(|(name, _)| name != COPILOT_GITHUB_ACCOUNT_ENV);
        }
        let program = ide_jsonrpc::resolve_spawn_program(&self.command, &self.env);
        self.command =
            if program.components().count() > 1 && !program.is_absolute() { cwd.join(program) } else { program }
                .to_string_lossy()
                .into_owned();
        self
    }

    pub(crate) fn with_model_service(mut self) -> IdeResult<Self> {
        if let Some(service) = self.service.take() {
            crate::providers::model_services::configure(&service, &mut self)?;
        }
        Ok(self)
    }

    pub(crate) fn prepare_node(self, cwd: &Path) -> IdeResult<Self> {
        let mut this = self.with_model_service()?;
        let mut program = PathBuf::from(&this.command);
        crate::providers::node_runtime::prepare(&this.name, &mut program, &mut this.args, &mut this.env, cwd)?;
        if program != Path::new(&this.command) {
            this.command = program.to_string_lossy().into_owned();
        }
        Ok(this)
    }
}

/// The directories a bare agent command is looked up in: the agent's own `PATH` (from its
/// environment), then the IDE's search path.
pub(super) fn provider_search_dirs(env: &[(String, String)]) -> Vec<PathBuf> {
    let own =
        env.iter().find(|(k, _)| k.eq_ignore_ascii_case("PATH")).map(|(_, v)| std::ffi::OsString::from(expand_home(v)));
    let search = ide_core::tool_path::search_path();
    own.iter().chain(std::iter::once(&search)).flat_map(std::env::split_paths).collect()
}

pub(super) fn codex_install_dirs(env: &[(String, String)], cwd: &Path) -> Vec<PathBuf> {
    let home = env
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("CODEX_HOME"))
        .map(|(_, value)| expand_home(value).into())
        .or_else(|| ide_core::process::host_var_os_in(cwd, "CODEX_HOME"))
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| crate::manager::home_dir().map(|home| home.join(".codex")));
    let mut dirs: Vec<_> = provider_search_dirs(env)
        .into_iter()
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| cwd.join(dir))
        .collect();
    // Codex updates this selection independently of the CLI on PATH.
    let executable = if cfg!(windows) { "codex.exe" } else { "codex" };
    if let Some(bin) = home.map(|home| cwd.join(home).join("packages/app-server-daemon/current/bin"))
        && is_executable(&bin.join(executable))
    {
        dirs.push(bin);
    }
    dirs
}

pub(crate) fn render_shell_command<'a>(
    program: &Path,
    args: impl IntoIterator<Item = &'a str>,
    windows: bool,
) -> String {
    let quote = |word: &str| {
        if windows { format!("'{}'", word.replace('\'', "''")) } else { format!("'{}'", word.replace('\'', "'\\''")) }
    };
    let mut command = format!("{}{}", if windows { "& " } else { "" }, quote(&program.to_string_lossy()));
    for arg in args {
        command.push(' ');
        if !arg.is_empty() && arg.chars().all(|c| c.is_ascii_alphanumeric() || "-_=./".contains(c)) {
            command.push_str(arg);
        } else {
            command.push_str(&quote(arg));
        }
    }
    command
}

/// `value` with a leading `~` (alone or before a path separator) replaced by the user's home,
/// as a shell does for `NAME=~/path`.
pub(crate) fn expand_home(value: &str) -> String {
    let rest = match value.strip_prefix('~') {
        Some("") => "",
        Some(rest) if rest.starts_with('/') || rest.starts_with('\\') => &rest[1..],
        _ => return value.to_owned(),
    };
    match crate::manager::home_dir() {
        Some(home) if rest.is_empty() => home.to_string_lossy().into_owned(),
        Some(home) => home.join(rest).to_string_lossy().into_owned(),
        None => value.to_owned(),
    }
}
