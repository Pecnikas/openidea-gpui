//! What the editor reads off a tree of any language: outline, folding, selection, highlighting and the order of members.

pub(super) mod folding;
pub(super) mod highlight;
pub(super) mod inheritance;
pub(super) mod outline;
mod rearrange;
pub(super) mod selection;
pub(super) mod variable_roles;
