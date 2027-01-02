//! GraphQL: problems by the specification, Go to Declaration, completion and hover over all the documents of a
//! project. `apollo-compiler` parses and validates; what makes up a schema, and everything about a place in a text, is
//! worked out here.

mod config;
mod index;
mod introspection;
mod names;
mod project;
mod remote;
mod support;
#[cfg(test)]
mod tests;
mod walk;

pub use index::Place;
pub use project::{Project, Read, is_config};
pub use remote::{Remote, document, expand, remotes};
pub use support::{Graphql, is_held};
