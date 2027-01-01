//! A debug server the launch starts beside the program.

use ide_core::{IdeError, IdeResult};
use serde_json::Value;

/// Where a running adapter listens: `debugServer` of the launch arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DebugServer {
    /// `None` for the loopback interface (an adapter inside a local process such as jdtls).
    pub host: Option<String>,
    pub port: u16,
    /// [`DEBUG_SERVER_PREAMBLE`]: sent on connecting, before the first message.
    pub preamble: Option<String>,
}

/// IDE-side launch attribute next to `debugServer`, never sent to the adapter: what the
/// connection sends first (java-debug's session token, which the IDE asked jdtls for).
pub const DEBUG_SERVER_PREAMBLE: &str = "__debugServerPreamble";

/// Removes `debugServer` (VS Code's "connect to a running adapter" attribute) from the
/// launch arguments: a port (`4711`, `"4711"`) on this machine, or `"host:port"` /
/// `"[v6]:port"` of a remote one (`dlv --headless`, `debugpy --listen`).
pub(crate) fn take_debug_server(arguments: &mut Value) -> IdeResult<Option<DebugServer>> {
    let preamble = arguments
        .as_object_mut()
        .and_then(|o| o.remove(DEBUG_SERVER_PREAMBLE))
        .and_then(|v| v.as_str().map(str::to_owned));
    let Some(v) = arguments.as_object_mut().and_then(|o| o.remove("debugServer")) else { return Ok(None) };
    let invalid = || IdeError::invalid(format!("invalid debugServer address: {v}"));
    let port_of = |p: u64| u16::try_from(p).ok().filter(|p| *p != 0);
    if let Some(p) = v.as_u64() {
        return port_of(p).map(|port| Some(DebugServer { host: None, port, preamble })).ok_or_else(invalid);
    }
    let s = v.as_str().map(str::trim).ok_or_else(invalid)?;
    let (host, port) = match s.rsplit_once(':') {
        Some((host, port)) => {
            let host = host.trim().trim_start_matches('[').trim_end_matches(']');
            (Some(host).filter(|h| !h.is_empty()).map(str::to_owned), port)
        }
        None => (None, s),
    };
    let port = port.trim().parse::<u64>().ok().and_then(port_of).ok_or_else(invalid)?;
    Ok(Some(DebugServer { host, port, preamble }))
}
