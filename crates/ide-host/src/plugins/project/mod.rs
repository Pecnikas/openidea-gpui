//! What plugins contribute to a project: structure, generators, endpoints, databases and skills.

pub(in crate::plugins) mod build_graph;
pub(in crate::plugins) mod database;
pub(in crate::plugins) mod endpoints;
pub(in crate::plugins) mod project_generators;
pub(in crate::plugins) mod project_structure;
pub(in crate::plugins) mod project_view;
pub(in crate::plugins) mod skills;
