//! Probing the Copilot CLI, and when to fall back to its ACP mode.

use super::{
    DISCOVER_TIMEOUT, ResponseError, attach_with_context, fetch_catalog, fetch_user_defaults, handshake, models,
    translate,
};
use crate::acp::AUTH_REQUIRED;
use crate::native::copilot::catalog::{CatalogCache, catalog_cache_key};
use crate::native::copilot::models::Settings;
use crate::providers::provider::ProviderSpec;
use ide_jsonrpc::{Framing, Handler, Peer, RpcError};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How a Copilot headless failure should fall back to `copilot --acp`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AcpFallback {
    /// Never fall back (auth failure, missing binary, transient timeout/network error after
    /// the binary already proved it speaks `--headless`).
    None,
    /// Try `copilot --acp` for this single call without pinning the provider to `--acp`
    /// (e.g., startup/handshake timed out under transient load).
    Once,
    /// Confirmed `--headless` incompatibility; pin the provider to `copilot --acp` only after
    /// the `--acp` fallback itself succeeds.
    Sticky,
}

pub(crate) fn is_transient_timeout_or_network_text(text: &str) -> bool {
    let lower = text.to_lowercase();
    crate::task::turn::failure::is_transient_network_text(&lower)
        || ["timed out", "timeout", "the agent did not answer"].iter().any(|k| lower.contains(k))
}

/// Classifies an RPC error from Copilot headless setup into an `AcpFallback` policy.
pub(crate) fn fallback_for_rpc_error(err: &RpcError, after_handshake: bool) -> AcpFallback {
    match err {
        RpcError::Timeout => {
            if after_handshake {
                AcpFallback::None
            } else {
                AcpFallback::Once
            }
        }
        RpcError::Server { code, message, data } => {
            let details = crate::task::turn::failure::with_details(message.clone(), data.as_ref());
            if crate::acp::auth_required(*code, message)
                || crate::task::turn::failure::is_transient_network_error(err)
                || crate::task::turn::failure::usage_limit(err).is_some()
                || crate::task::turn::failure::is_usage_limit_text(&details)
                || is_transient_timeout_or_network_text(&details)
            {
                AcpFallback::None
            } else {
                AcpFallback::Sticky
            }
        }
        RpcError::Closed => AcpFallback::Sticky,
        other => {
            if is_transient_timeout_or_network_text(&other.to_string()) {
                AcpFallback::None
            } else {
                AcpFallback::Sticky
            }
        }
    }
}

/// Copilot's configuration directory (`COPILOT_HOME`, otherwise `<home>/.copilot`); an empty value counts as
/// unset, and a leading `~` is the user's home.
pub(crate) fn config_dir(env: &[(String, String)], home: Option<&Path>) -> Option<PathBuf> {
    env.iter()
        .find(|(key, value)| key == "COPILOT_HOME" && !value.is_empty())
        .map(|(_, value)| PathBuf::from(crate::providers::provider::expand_home(value)))
        .or_else(|| std::env::var_os("COPILOT_HOME").filter(|v| !v.is_empty()).map(PathBuf::from))
        .or_else(|| home.map(|home| home.join(".copilot")))
}

/// Pre-session discovery result for `Shared::fetch_settings`.
pub(crate) struct Discovered {
    pub commands: Vec<Value>,
    pub options: Value,
    /// `(model_id, vec_of_per_model_config_options)` for every model in the catalog.
    pub per_model: Vec<(String, Vec<Value>)>,
}

#[derive(Clone, Debug)]
pub(crate) struct DiscoverError {
    pub message: String,
    pub acp_fallback: AcpFallback,
}

pub(crate) fn connect(
    spec: &ProviderSpec,
    cwd: &Path,
    client: Arc<dyn Handler>,
    on_stderr: Box<dyn Fn(String) + Send + Sync>,
    catalog_cache: Arc<CatalogCache>,
) -> std::io::Result<Peer> {
    let launch_args = spec.args.clone();
    let cache_key = Some(catalog_cache_key(spec));
    attach_with_context(client, launch_args, cache_key, catalog_cache, |events| {
        let args = headless_args(&spec.args);
        Peer::spawn_framed(spec.executable(), &args, cwd, &spec.env, events, on_stderr, Framing::ContentLength)
    })
}

/// Ensures `--headless --no-auto-update --stdio` are passed even if an older agent file
/// listed `--acp` or omitted flags.
pub(crate) fn headless_args(raw: &[String]) -> Vec<String> {
    let mut out: Vec<String> = raw.iter().filter(|a| a.as_str() != "--acp").cloned().collect();
    if !out.iter().any(|a| a == "--headless" || a == "--server") {
        out.push("--headless".into());
    }
    if !out.iter().any(|a| a == "--no-auto-update") {
        out.push("--no-auto-update".into());
    }
    if !out.iter().any(|a| a == "--stdio") {
        out.push("--stdio".into());
    }
    out
}

/// Builds `copilot --acp` arguments from `raw`, stripping headless-only flags while
/// preserving any user-configured flags (such as `--context` or `--allow-all`).
pub(crate) fn acp_args(raw: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(raw.len() + 1);
    out.push("--acp".into());
    for arg in raw {
        if matches!(arg.as_str(), "--acp" | "--headless" | "--server" | "--no-auto-update" | "--stdio") {
            continue;
        }
        out.push(arg.clone());
    }
    out
}

/// Converts a `Driver::Copilot` provider spec into its `Driver::Acp` (`--acp`) fallback.
pub(crate) fn acp_fallback_spec(spec: &ProviderSpec) -> ProviderSpec {
    let mut fallback = spec.clone();
    fallback.driver = crate::providers::provider::Driver::Acp;
    fallback.args = acp_args(&spec.args);
    fallback
}

/// True when `err` indicates the executable itself is missing or non-executable (so
/// spawning `--acp` with the same command cannot succeed either).
pub(crate) fn is_missing_binary_error(err: &std::io::Error) -> bool {
    matches!(err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied)
}

/// Discovers Copilot's full model catalog (with per-model effort levels, `200K`/`1M`
/// context tiers, and token pricing) plus slash commands and skills without opening a chat session.
pub(crate) async fn discover(
    spec: ProviderSpec,
    cwd: PathBuf,
    catalog_cache: Arc<CatalogCache>,
) -> Result<Discovered, DiscoverError> {
    discover_with_timeout(spec, cwd, catalog_cache, DISCOVER_TIMEOUT).await
}

pub(crate) async fn discover_with_timeout(
    spec: ProviderSpec,
    cwd: PathBuf,
    catalog_cache: Arc<CatalogCache>,
    timeout: Duration,
) -> Result<Discovered, DiscoverError> {
    let handshook = Arc::new(AtomicBool::new(false));
    let work_handshook = handshook.clone();
    tokio::time::timeout(timeout, async move {
        let prefer_stored = crate::providers::provider::prefer_stored_copilot_auth();
        let has_ambient = crate::providers::provider::has_unconfigured_copilot_ambient_token(&spec.env, &cwd);
        match discover_once(spec.clone(), cwd.clone(), prefer_stored, &work_handshook, &catalog_cache).await {
            Err(err)
                if !prefer_stored
                    && has_ambient
                    && err.acp_fallback == AcpFallback::None
                    && crate::acp::auth_required(0, &err.message) =>
            {
                work_handshook.store(false, Ordering::Release);
                let retry = discover_once(spec, cwd, true, &work_handshook, &catalog_cache).await;
                if retry.is_ok() {
                    crate::providers::provider::mark_prefer_stored_copilot_auth();
                }
                retry
            }
            other => other,
        }
    })
    .await
    .map_err(|_| DiscoverError {
        message: "Copilot settings discovery timed out".to_owned(),
        acp_fallback: if handshook.load(Ordering::Acquire) { AcpFallback::None } else { AcpFallback::Once },
    })?
}

fn resolve_launch(spec: ProviderSpec, cwd: &Path, strip_ambient: bool) -> Result<ProviderSpec, String> {
    spec.resolve_for_launch_with_copilot_env(cwd, strip_ambient)?.prepare_node(cwd).map_err(|error| error.message)
}

async fn discover_once(
    spec: ProviderSpec,
    cwd: PathBuf,
    strip_ambient: bool,
    handshook: &AtomicBool,
    catalog_cache: &CatalogCache,
) -> Result<Discovered, DiscoverError> {
    let launch = tokio::task::spawn_blocking({
        let cwd = cwd.clone();
        move || resolve_launch(spec, &cwd, strip_ambient)
    })
    .await
    .map_err(|e| DiscoverError { message: e.to_string(), acp_fallback: AcpFallback::None })?
    .map_err(|e| DiscoverError { message: e, acp_fallback: AcpFallback::None })?;
    let cwd = dunce::canonicalize(&cwd).unwrap_or(cwd);
    let args = headless_args(&launch.args);
    let peer = Peer::spawn_framed(
        &launch.command,
        &args,
        &cwd,
        &launch.env,
        Arc::new(ide_jsonrpc::NoopHandler),
        Box::new(|_| {}),
        Framing::ContentLength,
    )
    .map_err(|e| DiscoverError {
        message: format!("Couldn't start {} (`{}`): {e}", launch.name, launch.command),
        acp_fallback: if is_missing_binary_error(&e) { AcpFallback::None } else { AcpFallback::Sticky },
    })?;
    let _stop = crate::providers::catalogs::KillPeer(peer.clone());
    let cache_key = catalog_cache_key(&launch);
    let user_args = launch.args.clone();
    let work = async {
        handshake(&peer).await?;
        handshook.store(true, Ordering::Release);
        let catalog = fetch_catalog(&peer).await?;
        catalog_cache.store(&cache_key, Arc::new(catalog.clone()));
        let defaults = fetch_user_defaults(&peer, &user_args).await;
        let cwd_s = cwd.to_string_lossy().into_owned();
        let cmds_res: Option<Value> = peer.request("commands.list", json!({}), None).await.ok();
        let skills_res: Option<Value> =
            peer.request("skills.discover", json!({ "projectPaths": [cwd_s] }), None).await.ok();
        let settings = Settings::new(&catalog, &defaults);
        Ok::<Discovered, ResponseError>(Discovered {
            commands: translate::available_commands(cmds_res.as_ref(), skills_res.as_ref()),
            options: models::config_options(&catalog, &settings),
            per_model: models::per_model_options(&catalog, &defaults),
        })
    };
    work.await.map_err(|e| {
        let is_auth = e.code == AUTH_REQUIRED || crate::acp::auth_required(e.code, &e.message);
        if is_auth {
            catalog_cache.evict(&cache_key);
        }
        let acp_fallback = if is_auth || e.transient || is_transient_timeout_or_network_text(&e.message) {
            AcpFallback::None
        } else {
            AcpFallback::Sticky
        };
        DiscoverError { message: e.message, acp_fallback }
    })
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CliAuthStatus {
    pub authenticated: bool,
    pub login: Option<String>,
    pub auth_type: Option<String>,
    pub status_message: Option<String>,
}

/// Queries `auth.getStatus` on Copilot's headless server (ignoring any IDE-selected `gh`
/// account override so the UI can show what the "Default" account resolves to).
pub(crate) async fn probe_auth_status(mut spec: ProviderSpec, cwd: PathBuf) -> Option<CliAuthStatus> {
    spec.env.retain(|(name, _)| name != crate::providers::provider::COPILOT_GITHUB_ACCOUNT_ENV);
    tokio::time::timeout(Duration::from_secs(8), async move {
        let prefer_stored = crate::providers::provider::prefer_stored_copilot_auth();
        let has_ambient = crate::providers::provider::has_unconfigured_copilot_ambient_token(&spec.env, &cwd);
        let first = probe_auth_once(spec.clone(), cwd.clone(), prefer_stored).await;
        if !prefer_stored
            && has_ambient
            && first.as_ref().is_none_or(|s| !s.authenticated)
            && let Some(retry) = probe_auth_once(spec, cwd, true).await
        {
            if retry.authenticated {
                crate::providers::provider::mark_prefer_stored_copilot_auth();
            }
            return Some(retry);
        }
        first
    })
    .await
    .ok()
    .flatten()
}

async fn probe_auth_once(spec: ProviderSpec, cwd: PathBuf, strip_ambient: bool) -> Option<CliAuthStatus> {
    let launch = tokio::task::spawn_blocking({
        let cwd = cwd.clone();
        move || resolve_launch(spec, &cwd, strip_ambient)
    })
    .await
    .ok()?
    .ok()?;
    let cwd = dunce::canonicalize(&cwd).unwrap_or(cwd);
    let args = headless_args(&launch.args);
    let peer = Peer::spawn_framed(
        &launch.command,
        &args,
        &cwd,
        &launch.env,
        Arc::new(ide_jsonrpc::NoopHandler),
        Box::new(|_| {}),
        Framing::ContentLength,
    )
    .ok()?;
    let res = async {
        handshake(&peer).await.ok()?;
        let auth: Value = peer.request("auth.getStatus", json!({}), None).await.ok()?;
        let authenticated = auth.get("isAuthenticated").and_then(Value::as_bool).unwrap_or(false);
        let str_field = |key: &str| {
            auth.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
        };
        Some(CliAuthStatus {
            authenticated,
            login: str_field("login"),
            auth_type: str_field("authType"),
            status_message: str_field("statusMessage"),
        })
    }
    .await;
    peer.kill();
    res
}
