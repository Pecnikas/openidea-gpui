//! GitHub accounts and tokens for Copilot.

use super::COPILOT_GITHUB_ACCOUNT_ENV;
use crate::model::GhAuthAccount;
use crate::providers::provider::sign_in::LoginLaunch;
use ide_core::{IdeError, IdeResult};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(super) const AMBIENT_COPILOT_AUTH_VARS: [&str; 3] = ["COPILOT_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"];

static PREFER_STORED_COPILOT_AUTH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Normalizes a GitHub Enterprise Cloud with data residency host (`*.ghe.com`)
/// to the `https://host` form `copilot login --host` expects.
pub(super) fn enterprise_host_url(raw: &str) -> IdeResult<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let lower = trimmed.to_ascii_lowercase();
    let host = if let Some(host) = lower.strip_prefix("https://") {
        host
    } else if lower.starts_with("http://") {
        return Err(IdeError::invalid("GitHub Enterprise host must use https://"));
    } else {
        lower.as_str()
    };
    let valid_host = host.len() > ".ghe.com".len()
        && host.ends_with(".ghe.com")
        && !host.starts_with('.')
        && !host.contains("..")
        && host.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'.');
    if !valid_host {
        return Err(IdeError::invalid(
            "Enter a GitHub Enterprise host such as https://example.ghe.com (a *.ghe.com host)",
        ));
    }
    Ok(format!("https://{host}"))
}

pub(crate) fn is_copilot_provider(id: &str) -> bool {
    id == "copilot" || id.starts_with("copilot-")
}

pub(crate) fn copilot_github_account(env: &[(String, String)]) -> Option<String> {
    env.iter()
        .rev()
        .find(|(name, _)| name == COPILOT_GITHUB_ACCOUNT_ENV)
        .map(|(_, value)| value.trim())
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn find_gh_executable() -> Option<PathBuf> {
    ide_core::tool_path::find_gh_executable()
}

fn is_valid_github_login(account: &str) -> bool {
    let bytes = account.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 39
        && bytes[0].is_ascii_alphanumeric()
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
}

pub(super) fn github_token_for_account(account: &str) -> Result<String, String> {
    if !is_valid_github_login(account) {
        return Err(format!("Invalid GitHub account login: {account}"));
    }
    let program = find_gh_executable()
        .ok_or_else(|| "GitHub CLI (`gh`) is required to select a Copilot GitHub account".to_owned())?;
    let mut command = std::process::Command::new(program);
    ide_core::process::prepare(&mut command);
    command.args(["auth", "token", "--hostname", "github.com", "--user", account]).envs(ide_core::process::shell_env());
    for name in AMBIENT_COPILOT_AUTH_VARS {
        command.env_remove(name);
    }
    let output = command
        .output()
        .map_err(|error| format!("Couldn't read GitHub authentication for account {account}: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        return Err(if detail.is_empty() {
            format!("GitHub CLI has no authenticated account named {account}")
        } else {
            format!("Couldn't use GitHub account {account}: {detail}")
        });
    }
    let token = String::from_utf8(output.stdout)
        .map_err(|_| format!("GitHub CLI returned a non-text token for account {account}"))?;
    let token = token.trim();
    if token.is_empty() {
        return Err(format!("GitHub CLI returned no token for account {account}"));
    }
    Ok(token.to_owned())
}

/// Interactive `gh auth login` launch for adding/switching GitHub CLI accounts in-IDE,
/// with ambient `GITHUB_TOKEN` / `GH_TOKEN` cleared so `gh` does not refuse to run.
pub fn gh_login_launch() -> IdeResult<LoginLaunch> {
    let program = find_gh_executable().ok_or_else(|| IdeError::unavailable("GitHub CLI (`gh`) is not installed"))?;
    let mut env = BTreeMap::new();
    for key in AMBIENT_COPILOT_AUTH_VARS {
        env.insert(key.to_owned(), String::new());
    }
    Ok(LoginLaunch {
        program,
        args: vec!["auth".into(), "login".into(), "--hostname".into(), "github.com".into()],
        env,
    })
}

/// Returns `(gh_installed, authenticated_accounts)` for `github.com` from `gh auth status`,
/// ignoring ambient token environment variables so keyring accounts remain visible.
pub fn gh_authenticated_accounts() -> (bool, Vec<GhAuthAccount>) {
    let Some(program) = find_gh_executable() else {
        return (false, Vec::new());
    };
    let run_gh = |args: &[&str]| -> Option<std::process::Output> {
        let mut command = std::process::Command::new(&program);
        ide_core::process::prepare(&mut command);
        command
            .args(args)
            .envs(ide_core::process::shell_env())
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("NO_COLOR", "1");
        for name in AMBIENT_COPILOT_AUTH_VARS {
            command.env_remove(name);
        }
        command.output().ok()
    };
    if let Some(output) = run_gh(&["auth", "status", "--json", "hosts"]) {
        let stdout = String::from_utf8_lossy(&output.stdout);
        if let Some(accounts) = parse_gh_auth_status_json(&stdout) {
            return (true, accounts);
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !stderr.contains("unknown flag: --json") {
            return (true, Vec::new());
        }
    }
    let fallback = run_gh(&["auth", "status", "--hostname", "github.com"])
        .map(|out| format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
        .map(|text| parse_gh_auth_status_text(&text))
        .unwrap_or_default();
    (true, fallback)
}

pub(super) fn parse_gh_auth_status_json(text: &str) -> Option<Vec<GhAuthAccount>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Entry {
        #[serde(default)]
        state: Option<String>,
        #[serde(default)]
        active: bool,
        #[serde(default)]
        login: String,
        #[serde(default)]
        token_source: Option<String>,
    }
    #[derive(Deserialize)]
    struct Response {
        #[serde(default)]
        hosts: BTreeMap<String, Vec<Entry>>,
    }
    let parsed: Response = serde_json::from_str(text.trim()).ok()?;
    let mut accounts: Vec<GhAuthAccount> = Vec::new();
    if let Some(entries) = parsed.hosts.get("github.com") {
        for entry in entries {
            let login = entry.login.trim();
            if login.is_empty() {
                continue;
            }
            if entry.state.as_deref().is_some_and(|s| s != "success") {
                continue;
            }
            // Tokens from the environment (`GH_TOKEN`, `GITHUB_TOKEN`, …) are not keyring accounts.
            if entry.token_source.as_deref().is_some_and(|source| source.ends_with("_TOKEN") || source == "env") {
                continue;
            }
            if let Some(existing) = accounts.iter_mut().find(|a| a.login == login) {
                existing.active |= entry.active;
            } else {
                accounts.push(GhAuthAccount { login: login.to_owned(), active: entry.active });
            }
        }
    }
    Some(accounts)
}

pub(super) fn parse_gh_auth_status_text(text: &str) -> Vec<GhAuthAccount> {
    let mut accounts: Vec<GhAuthAccount> = Vec::new();
    let mut current: Option<usize> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some((_, rest)) = trimmed.split_once("Logged in to github.com account ") {
            let login = rest.split_whitespace().next().unwrap_or("").trim();
            current = None;
            if !login.is_empty() && !rest.contains("_TOKEN") {
                if let Some(idx) = accounts.iter().position(|a| a.login == login) {
                    current = Some(idx);
                } else {
                    accounts.push(GhAuthAccount { login: login.to_owned(), active: false });
                    current = Some(accounts.len() - 1);
                }
            }
        } else if trimmed.starts_with("- Active account: true")
            && let Some(idx) = current
        {
            accounts[idx].active = true;
        }
    }
    accounts
}

pub(crate) fn prefer_stored_copilot_auth() -> bool {
    PREFER_STORED_COPILOT_AUTH.load(std::sync::atomic::Ordering::Acquire)
}

pub(crate) fn mark_prefer_stored_copilot_auth() {
    PREFER_STORED_COPILOT_AUTH.store(true, std::sync::atomic::Ordering::Release);
}

pub(crate) fn has_unconfigured_copilot_ambient_token(spec_env: &[(String, String)], cwd: &Path) -> bool {
    AMBIENT_COPILOT_AUTH_VARS.iter().any(|&key| {
        !spec_env.iter().any(|(k, v)| k == key && !v.is_empty())
            && ambient_copilot_env_value(key, cwd).is_some_and(|v| !v.is_empty())
    })
}

fn ambient_copilot_env_value(key: &str, cwd: &Path) -> Option<String> {
    ide_core::process::host_var_os_in(cwd, key).map(|v| v.to_string_lossy().into_owned()).or_else(|| {
        ide_core::process::shell_env().find(|(k, _)| *k == key).map(|(_, v)| v.to_string_lossy().into_owned())
    })
}

/// Builds child environment overrides for `copilot`:
/// - Always clears ambient classic PATs (`ghp_…`), which Copilot CLI unconditionally rejects
///   (`"Classic PATs are not supported"`) instead of falling back to Keychain / `gh` login.
/// - When `strip_ambient_tokens` is true, clears unconfigured ambient `GITHUB_TOKEN` / `GH_TOKEN` /
///   `COPILOT_GITHUB_TOKEN` so Copilot uses its stored login (`~/.copilot` or `gh auth` keyring),
///   while preserving any token explicitly configured in OpenIDEA's agent `spec_env`.
pub(crate) fn sanitized_copilot_env(
    spec_env: &[(String, String)],
    cwd: &Path,
    strip_ambient_tokens: bool,
) -> Vec<(String, String)> {
    sanitize_copilot_env_with(spec_env, strip_ambient_tokens, |key| ambient_copilot_env_value(key, cwd))
}

pub(crate) fn sanitize_copilot_env_with(
    spec_env: &[(String, String)],
    strip_ambient_tokens: bool,
    lookup: impl Fn(&str) -> Option<String>,
) -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(spec_env.len() + AMBIENT_COPILOT_AUTH_VARS.len());
    for key in AMBIENT_COPILOT_AUTH_VARS {
        let explicit = spec_env.iter().any(|(k, v)| k == key && !v.is_empty());
        if explicit {
            continue;
        }
        if let Some(val) = lookup(key).filter(|v| !v.is_empty())
            && (strip_ambient_tokens || val.trim().starts_with("ghp_"))
        {
            out.push((key.to_owned(), String::new()));
        }
    }
    out.extend(spec_env.iter().cloned());
    out
}
