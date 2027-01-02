//! Starting programs, feeding them, and reading what they print.

pub mod cli_process;
pub mod gh_token;
pub mod input;
pub mod locale;
pub mod output_encoding;
pub mod output_rate;
pub mod process;
pub mod pty;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
#[allow(clippy::unwrap_used, reason = "helpers of tests")]
pub mod script;
