//! The environment of a run.

use super::{LaunchEnv, resolve_cwd};
use crate::RunConfig;
use crate::process::invocation::is_shell_line;
use ide_core::{IdeError, IdeResult};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

pub(crate) fn configure_environment(command: &mut Command, root: &Path, config: &RunConfig) -> IdeResult<()> {
    apply_env(command, &launch_env(root, config)?);
    Ok(())
}

/// Variables of the configuration's environment files, in order (later files win): what a run
/// starts with, and what a debug launch is given.
pub(crate) fn env_file_vars(root: &Path, config: &RunConfig) -> IdeResult<BTreeMap<String, String>> {
    let extras = &config.extras;
    let files = extras.env_files.iter().filter(|f| !f.trim().is_empty());
    let paths: Vec<PathBuf> = files.map(|f| resolve_cwd(root, Some(Path::new(f)))).collect();
    if paths.is_empty() {
        return Ok(BTreeMap::new());
    }
    let base: BTreeMap<String, String> =
        if extras.include_system_env { crate::system_env_in(root) } else { BTreeMap::new() };
    crate::config::envfile::load_for_launch(&paths, &base)
        .map_err(|e| IdeError::not_found(format!("cannot load environment file: {e}")))
}

pub(super) fn launch_env(root: &Path, config: &RunConfig) -> IdeResult<LaunchEnv> {
    let extras = &config.extras;
    let mut vars = env_file_vars(root, config)?;
    if crate::is_python_kind(&config.kind) {
        for (key, value) in crate::PYTHON_ENV {
            vars.entry(key.into()).or_insert_with(|| value.into());
        }
    }
    vars.extend(config.env.iter().map(|(k, v)| (crate::config::envfile::path_key(k).to_owned(), v.clone())));
    let mut env = LaunchEnv { clear: !extras.include_system_env, vars };
    // `npm.cmd` is found on the login-shell and Windows user PATH, then started by its
    // full path. The script it runs (`node …`) only sees this process's PATH, which
    // does not include that directory, so `node` is not recognized.
    let cwd = resolve_cwd(root, config.cwd.as_deref());
    if !env.clear && !env.vars.keys().any(|k| k.eq_ignore_ascii_case("PATH")) {
        let path = crate::process::wrap::search_path_in(config, &cwd);
        if let Some(text) = path.to_str().filter(|s| !s.is_empty()) {
            env.vars.insert("PATH".into(), text.to_owned());
        }
    }
    let command = config.command.trim();
    let program = if is_shell_line(config, &cwd) { ide_core::output_encoding::first_word(command) } else { command };
    let var = |key: &str| match env.vars.get(key) {
        Some(value) => Some(value.into()),
        None if env.clear => None,
        None => ide_core::process::host_var_os_in(&cwd, key),
    };
    if let Some(home) = env.vars.get("JAVA_HOME")
        && let Some(java) = ide_core::version_managers::shim_java_version(program, OsStr::new(home), &cwd, &var)
    {
        env.vars.insert(ide_core::version_managers::MISE_JAVA_VERSION.into(), java);
    }
    Ok(env)
}

/// What a run in the project at `root` inherits with "Include system environment variables"
/// on: this process's variables, the login shell's ones it lacks and the project's own.
pub(crate) fn inherited_env(root: &Path) -> BTreeMap<String, String> {
    inherited_env_with(root, std::iter::empty::<&str>())
}

/// [`inherited_env`] of a run that sets the variables `own` names.
fn inherited_env_with<K: AsRef<OsStr>>(root: &Path, own: impl IntoIterator<Item = K>) -> BTreeMap<String, String> {
    ide_core::process::host_vars_with(root, own)
        .chain(ide_core::process::shell_env_in(root))
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect()
}

/// The variables a run adds to the ones it inherits.
pub(crate) fn configured_env(root: &Path, config: &RunConfig) -> IdeResult<BTreeMap<String, String>> {
    Ok(launch_env(root, config)?.vars)
}

pub(crate) fn resolved_env(root: &Path, config: &RunConfig) -> IdeResult<BTreeMap<String, String>> {
    let env = launch_env(root, config)?;
    let mut vars = if env.clear { BTreeMap::new() } else { inherited_env_with(root, env.vars.keys()) };
    if cfg!(windows) && env.vars.contains_key("PATH") {
        vars.retain(|key, _| !key.eq_ignore_ascii_case("PATH"));
    }
    vars.extend(env.vars);
    Ok(vars)
}

pub(super) fn apply_env(cmd: &mut Command, env: &LaunchEnv) {
    if env.clear {
        cmd.env_clear();
    } else {
        // `host_env` picks the project's environment from the working directory, set by now.
        let shell: Vec<_> = match cmd.get_current_dir() {
            Some(dir) => ide_core::process::shell_env_in(dir).collect(),
            None => ide_core::process::shell_env().collect(),
        };
        ide_core::process::host_env_with(cmd, env.vars.keys()).envs(shell);
    }
    cmd.envs(&env.vars);
}
