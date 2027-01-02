//! What a failed request means: a limit, the network, a missing sign-in.

use crate::acp;
use crate::task::Task;
use ide_jsonrpc::RpcError;
use serde_json::Value;

impl Task {
    /// What a failed request means for the user: signed out, out of quota, or the agent's message.
    pub(super) fn failure(&self, e: RpcError) -> Failure {
        if let Some(resets) = usage_limit(&e) {
            let message = match &e {
                RpcError::Server { message, .. } if !message.is_empty() => message.clone(),
                _ => "The usage limit was reached.".into(),
            };
            return Failure { message, limit: Some(resets), network: false };
        }
        let network = is_transient_network_error(&e);
        let guidance = self.live.lock().as_ref().map(|live| live.sign_in_message.clone());
        let message = self.sign_in_error(&e, guidance.as_deref()).unwrap_or_else(|| self.describe(e));
        Failure { message, limit: None, network }
    }

    pub(in crate::task) fn sign_in_error(&self, e: &RpcError, guidance: Option<&str>) -> Option<String> {
        let RpcError::Server { code, message, .. } = e else { return None };
        if !acp::auth_required(*code, message) {
            return None;
        }
        ide_core::warn_with_output!(message, "agent task {}: sign-in failed with code {code}", self.id);
        let Some(guidance) = guidance else { return Some(message.clone()) };
        Some(if message.trim().is_empty() || guidance.contains(message) {
            guidance.to_owned()
        } else {
            format!("{guidance}\n\n{message}")
        })
    }
}

/// Why a turn failed.
pub(super) struct Failure {
    pub(super) message: String,
    /// The usage limit was reached: `Some(when it resets, if known)`.
    pub(super) limit: Option<Option<f64>>,
    /// Failed due to a transient outbound network / transport error.
    pub(super) network: bool,
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        let lower = message.to_lowercase();
        let network = is_transient_network_text(&lower);
        Self { message, limit: None, network }
    }
}

pub(crate) fn is_transient_network_error(e: &RpcError) -> bool {
    let RpcError::Server { code, message, data } = e else { return false };
    if acp::auth_required(*code, message) || usage_limit(e).is_some() {
        return false;
    }
    if let Some(d) = data.as_ref()
        && (d.pointer("/openidea/network").and_then(Value::as_bool) == Some(true)
            || d.get("failureKind").and_then(Value::as_str) == Some("transport"))
    {
        return true;
    }
    let full = with_details(message.clone(), data.as_ref()).to_lowercase();
    is_transient_network_text(&full)
}

pub(crate) fn is_transient_network_text(lower: &str) -> bool {
    if ["400", "401", "403", "404", "422", "bad request", "unauthorized", "forbidden", "invalid model"]
        .iter()
        .any(|k| lower.contains(k))
    {
        return false;
    }
    [
        "network error",
        "network is unreachable",
        "connection reset",
        "connection refused",
        "connection closed",
        "connection timed out",
        "tls handshake",
        "enotfound",
        "eai_again",
        "econnreset",
        "econnrefused",
        "etimedout",
        "ehostunreach",
        "enetunreach",
        "temporary failure in name resolution",
        "failed to lookup address",
        "failed to connect",
        "transport error",
        "502 bad gateway",
        "503 service unavailable",
        "504 gateway timeout",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

pub(crate) fn is_usage_limit_text(text: &str) -> bool {
    let m = text.to_lowercase();
    ["usage limit", "rate limit", "rate_limit", "quota", "too many requests", "429"].iter().any(|k| m.contains(k))
}

/// Whether `e` reports a usage or rate limit, and when it resets: as native agents report
/// it (`data.openidea.usageLimit.resetsAtMs`), or as ACP agents word it.
pub(crate) fn usage_limit(e: &RpcError) -> Option<Option<f64>> {
    let RpcError::Server { message, data, .. } = e else { return None };
    if let Some(limit) = data.as_ref().and_then(|d| d.pointer("/openidea/usageLimit")) {
        return Some(limit.get("resetsAtMs").and_then(Value::as_f64));
    }
    is_usage_limit_text(message).then_some(None)
}

/// An error's message with the detail ACP agents put in `data` (`{"details": …}` or a string):
/// generic codes such as "Internal error" say nothing without it.
pub(crate) fn with_details(message: String, data: Option<&Value>) -> String {
    let details = match data {
        Some(Value::String(text)) => text.as_str(),
        Some(data) => data.get("details").and_then(Value::as_str).unwrap_or_default(),
        None => "",
    }
    .trim();
    if details.is_empty() || message.contains(details) {
        message
    } else if message.trim().is_empty() {
        details.to_owned()
    } else {
        format!("{message}: {details}")
    }
}
