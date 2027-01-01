//! Installing a tool: what is asked of a registry, the download, the check, and the folder it ends up in.

pub mod archive;
pub(super) mod in_progress;
pub(super) mod maven_file;
mod methods;
mod partial;
pub(super) mod releases;
pub(super) mod replace;
pub mod sources;
