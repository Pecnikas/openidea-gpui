//! systemd units and their drop-ins.

mod assist;
mod parse;
mod reference;
#[cfg(test)]
mod tests;
mod view;

pub use assist::Unit;
pub use parse::{Section, Setting, UnitFile, parse};
pub(crate) use reference::TYPES;
pub use reference::{Key, Kind, Reference};
pub use view::{folding, outline, paints};
