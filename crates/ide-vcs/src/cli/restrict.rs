//! Git that runs nothing a repository names.

use crate::cli::capture::run_bounded;
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

const RESTRICTED_CONFIG: [&str; 8] = [
    "core.fsmonitor=false",
    // `git diff` writes the index back after refreshing it, and that write runs the hooks a
    // config names for `post-index-change`, which `core.hooksPath` does not reach.
    "diff.autoRefreshIndex=false",
    "hook.post-index-change.enabled=false",
    "diff.external=",
    "core.attributesFile=",
    "submodule.recurse=false",
    "log.showSignature=false",
    "safe.bareRepository=explicit",
];

/// The keys that name a signature verifier; `gpg.openpgp.program` is an alias of `gpg.program`.
const VERIFIER_KEYS: [&str; 4] = ["gpg.program", "gpg.openpgp.program", "gpg.ssh.program", "gpg.x509.program"];

/// A program path git opens directly and cannot find, as nothing exists below a regular file.
/// An empty name is not enough: Git for Windows looks it up on `PATH` and runs a file named `.exe`.
pub(super) fn no_program() -> &'static std::ffi::OsStr {
    static PATH: OnceLock<std::ffi::OsString> = OnceLock::new();
    PATH.get_or_init(|| match std::env::current_exe() {
        Ok(exe) if exe.is_absolute() => exe.join("no-program").into_os_string(),
        _ => if cfg!(windows) { r"\\.\NUL\no-program" } else { NO_PROGRAM_UNIX }.into(),
    })
}

const NO_PROGRAM_UNIX: &str = "/dev/null/no-program";

/// The setting that keeps this machine's git from running hooks. An empty `core.hooksPath` is not
/// enough: git then looks for them in the root of the file system.
pub(crate) fn no_hooks() -> String {
    format!("core.hooksPath={}", no_program().to_string_lossy())
}

/// [`no_hooks`] for the git of a WSL distro.
#[cfg(windows)]
pub(crate) fn no_hooks_wsl() -> String {
    format!("core.hooksPath={NO_PROGRAM_UNIX}")
}

/// Keeps `cmd`, a git that reads a repository, from running what that repository's config names
/// for a read: the fsmonitor hook, hooks, the external diff, a signature verifier and a lazy
/// fetch. Call it before the subcommand is added. Clean and process filters have a key per
/// driver ([`filter_overrides_from`] empties those); signing, transport and credential helpers
/// are not covered.
pub fn restrict(cmd: &mut Command) {
    restrict_repository_programs(cmd);
    // Older Git versions ignore GIT_NO_LAZY_FETCH. Restricted reads need no transports.
    cmd.env("GIT_ALLOW_PROTOCOL", "");
}

pub(super) fn restrict_repository_programs(cmd: &mut Command) {
    for setting in RESTRICTED_CONFIG {
        cmd.arg("-c").arg(setting);
    }
    cmd.arg("-c").arg(no_hooks());
    for key in VERIFIER_KEYS {
        let mut setting = std::ffi::OsString::from(format!("{key}="));
        setting.push(no_program());
        cmd.arg("-c").arg(setting);
    }
    cmd.env_remove("GIT_EXTERNAL_DIFF").env("GIT_NO_LAZY_FETCH", "1").env("GIT_OPTIONAL_LOCKS", "0");
}

/// Neutralizes repository clean/process filters for a read of working-tree bytes.
/// Git still applies them with --no-ext-diff and --no-textconv.
pub(crate) fn filter_overrides(root: &Path, cancel: &CancellationToken) -> IdeResult<Vec<String>> {
    if crate::cli::execution::execution_allowed() {
        return Ok(Vec::new());
    }
    let config = run_bounded(root, &["config", "--null", "--list"], cancel, 4 << 20)?;
    filter_overrides_from(&config.stdout)
}

/// `-c` arguments that empty every clean and process filter in `config`, the output of
/// `git config --null --list`. Fails when one of them cannot be emptied this way: git splits
/// `-c name=value` at the first `=`, and a name that is not UTF-8 does not reach git as it is
/// on every platform.
pub fn filter_overrides_from(config: &[u8]) -> IdeResult<Vec<String>> {
    let mut overrides = Vec::new();
    for record in config.split(|b| *b == 0) {
        let key = record.split(|b| *b == b'\n').next().unwrap_or_default();
        let required = key.ends_with(b".required");
        if !key.starts_with(b"filter.") || !(key.ends_with(b".clean") || key.ends_with(b".process") || required) {
            continue;
        }
        let Some(key) = std::str::from_utf8(key).ok().filter(|key| !key.contains('=')) else {
            let key = String::from_utf8_lossy(key);
            return Err(IdeError::invalid(format!("git cannot be told to skip the filter setting `{key}`")));
        };
        overrides.push("-c".into());
        overrides.push(format!("{key}={}", if required { "false" } else { "" }));
    }
    Ok(overrides)
}
