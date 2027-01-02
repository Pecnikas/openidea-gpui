//! Java and Kotlin: the build tools, launching, libraries and the JVM debugger's views.

pub mod build;
pub(in crate::ops) mod frameworks;
pub mod heap;
pub mod java;
pub mod jvm_icons;
mod kotlin_files;
pub mod kotlin_names;
pub(crate) mod library_classes;
pub(crate) mod library_files;
pub mod maven_placeholder;
pub mod stream_trace;
pub mod thread_dump;
