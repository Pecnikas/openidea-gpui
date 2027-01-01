//! Where child processes get their environment from: the login shell, direnv, SDKs and dev containers.

pub mod android_env;
pub mod devcontainer;
pub mod devcontainer_built;
pub(crate) mod direnv;
pub mod environment;
pub(crate) mod java_runtime;
pub(crate) mod proxy;
pub mod shell_env;
pub(crate) mod xcode_env;
