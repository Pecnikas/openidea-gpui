//! Running with plugins: devices, run configurations and Java agents.

pub mod devices;
pub(in crate::plugins) mod java_agents;
pub(in crate::plugins) mod run_detectors;
pub mod run_targets;
