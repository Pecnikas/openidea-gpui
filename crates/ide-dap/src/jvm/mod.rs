//! Java and Kotlin: what goes past the Debug Adapter Protocol through JDWP.

pub mod coroutines;
pub(crate) mod exception_classes;
pub(crate) mod hot_swap;
pub(crate) mod java_evaluate;
pub mod jdwp;
pub(crate) mod jvm_controls;
pub(crate) mod jvm_memory;
pub mod kotlin;
pub(crate) mod kotlin_frames;
pub mod kotlin_lsp;
pub(crate) mod stream_trace;
