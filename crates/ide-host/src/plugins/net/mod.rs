//! The network as a plugin reaches it: requests, streams, sockets and OAuth redirects.

pub(in crate::plugins) mod auth;
pub(in crate::plugins) mod http_secrets;
pub(in crate::plugins) mod http_stream;
pub(in crate::plugins) mod ipc;
pub(in crate::plugins) mod net_requests;
pub(in crate::plugins) mod network_inbox;
pub(in crate::plugins) mod websocket;
