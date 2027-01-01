//! The data formats: parsers that go on after a mistake, and JSON Schema over what they read.

pub mod json;
pub mod jsonl;
pub mod schema;
pub mod toml;
pub mod value;
pub(super) mod xml;
pub mod yaml;
