//! Starting an agent only to learn what it offers.

use super::AgentManager;
use crate::acp::openidea::client_info;
use crate::model::{AgentCapabilities, AgentProbe};
use crate::providers::provider;
use crate::task::session::open::{STDERR_LINES, capabilities_of};
use crate::{acp, native};
use ide_core::{IdeError, IdeResult};
use ide_jsonrpc::RpcError;
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

/// How long a probe waits for the agent to answer `initialize`.
pub(super) const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

impl AgentManager {
    /// What `provider` reports about itself, from `initialize` alone: no session is opened,
    /// so no MCP server, hook or sign-in runs. A successful answer is remembered until
    /// `refresh`; a failed one is not, so a transient startup failure (a CLI updating itself,
    /// a busy machine) is retried on the next call instead of being shown for the rest of
    /// the session.
    pub async fn probe(&self, provider: &str, refresh: bool) -> IdeResult<AgentProbe> {
        if !refresh && let Some(p) = self.shared.probes.lock().get(provider) {
            return Ok(p.clone());
        }
        let raw_spec =
            self.shared.spec(provider).ok_or_else(|| IdeError::invalid(format!("unknown agent {provider}")))?;
        let can_fallback =
            raw_spec.driver == provider::Driver::Copilot && !self.shared.uses_copilot_acp_fallback(&raw_spec);
        let mut active_spec = if raw_spec.driver == provider::Driver::Copilot && !can_fallback {
            native::copilot::acp_fallback_spec(&raw_spec)
        } else {
            raw_spec.clone()
        };
        let reply = match self.probe_once(&active_spec).await {
            Ok(reply) => Ok(reply),
            Err((err, fallback)) if can_fallback && fallback != native::copilot::AcpFallback::None => {
                ide_core::warn_with_output!(err, "Copilot headless probe failed; falling back to `copilot --acp`");
                active_spec = native::copilot::acp_fallback_spec(&raw_spec);
                let reply = self.probe_once(&active_spec).await.map_err(|(e, _)| e);
                if reply.is_ok() && fallback == native::copilot::AcpFallback::Sticky {
                    self.shared.mark_copilot_acp_fallback(&raw_spec);
                }
                reply
            }
            Err((err, _)) => Err(err),
        };
        let mut probe = AgentProbe {
            provider: active_spec.id.clone(),
            name: None,
            version: None,
            protocol: match active_spec.driver {
                provider::Driver::Acp => "ACP".into(),
                _ => "native".into(),
            },
            capabilities: AgentCapabilities::default(),
            auth_methods: Vec::new(),
            error: None,
        };
        match reply {
            Ok(reply) => {
                let init = acp::Negotiated::from_initialize(&reply);
                let info = init.agent_info.clone().unwrap_or_default();
                let text = |k: &str| info.get(k).and_then(Value::as_str).map(str::to_owned);
                probe.name = text("title").or_else(|| text("name"));
                probe.version = text("version");
                if active_spec.driver == provider::Driver::Acp {
                    probe.protocol = format!("ACP v{}", init.generation);
                }
                probe.capabilities = capabilities_of(&init).0;
                probe.auth_methods = init
                    .auth_methods
                    .iter()
                    .filter_map(|m| m.get("name").or_else(|| m.get("id")).and_then(Value::as_str).map(str::to_owned))
                    .collect();
            }
            Err(e) => probe.error = Some(e),
        }
        if probe.error.is_none() {
            self.shared.probes.lock().insert(active_spec.id, probe.clone());
        }
        Ok(probe)
    }

    async fn probe_once(&self, spec: &provider::ProviderSpec) -> Result<Value, (String, native::copilot::AcpFallback)> {
        let spec = {
            let spec = spec.clone();
            let cwd = self.shared.paths.project_root.clone();
            tokio::task::spawn_blocking(move || spec.resolve_for_launch(&cwd).prepare_node(&cwd))
                .await
                .map_err(|e| (e.to_string(), native::copilot::AcpFallback::None))?
                .map_err(|e| (e.message, native::copilot::AcpFallback::None))?
        };
        let stderr: Arc<Mutex<VecDeque<String>>> = Arc::default();
        let lines = stderr.clone();
        let on_stderr: Box<dyn Fn(String) + Send + Sync> = Box::new(move |l| {
            let mut buf = lines.lock();
            if buf.len() == STDERR_LINES {
                buf.pop_front();
            }
            buf.push_back(l);
        });
        let started = (self.shared.connector)(
            &spec,
            &self.shared.paths.project_root,
            Arc::new(ide_jsonrpc::NoopHandler),
            on_stderr,
        );
        match started {
            Err(e) => Err((
                format!("Couldn't start {} (`{}`): {e}", spec.name, spec.command),
                if native::copilot::is_missing_binary_error(&e) {
                    native::copilot::AcpFallback::None
                } else {
                    native::copilot::AcpFallback::Sticky
                },
            )),
            Ok(peer) => {
                let params = acp::initialize_params(&client_info());
                let r = tokio::time::timeout(PROBE_TIMEOUT, peer.request::<_, Value>("initialize", params, None)).await;
                peer.kill();
                match r {
                    Ok(Ok(v)) => Ok(v),
                    Ok(Err(e)) => {
                        let fallback = native::copilot::fallback_for_rpc_error(&e, false);
                        Err((Self::probe_failure(&e, &spec, &stderr), fallback))
                    }
                    Err(_) => Err(("the agent did not answer".into(), native::copilot::AcpFallback::Once)),
                }
            }
        }
    }

    /// Why a probe failed, as the new-task page reads it: the error, the command that ran (a shim
    /// or a workspace-local toolchain shows up in that path), and every stderr line the process
    /// wrote. Its first line usually names the problem and the last only points at a site
    /// (`mise-shim: failed to execute mise …` / `See https://mise.jdx.dev …`), so a tail says more
    /// than its last line.
    fn probe_failure(e: &RpcError, spec: &provider::ProviderSpec, stderr: &Mutex<VecDeque<String>>) -> String {
        let mut text = format!("{e} (`{}`)", spec.command);
        let buf = stderr.lock();
        let tail: Vec<&str> = buf.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
        if !tail.is_empty() {
            text.push_str(":\n");
            text.push_str(&tail.join("\n"));
        }
        text
    }
}
