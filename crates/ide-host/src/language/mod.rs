//! What the host adds to single language servers: formatting, refactorings and hints.

pub(crate) mod formatter;
pub(crate) mod go_signature;
pub(crate) mod inlined;
pub(crate) mod kotlin_bridge;
pub(crate) mod metals;
pub(crate) mod python_move;
pub(crate) mod python_signature;
pub(crate) mod retired_java_server;
pub(crate) mod ts_code_style;
