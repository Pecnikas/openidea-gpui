//! What the editor draws besides the text: grammars and highlighting, gutter and inline decorations, the outline.

pub mod colors;
pub mod deco_ui;
pub mod decor;
pub mod doctags;
pub mod helm;
#[cfg(test)]
pub(crate) mod ideacolours;
pub mod lane;
pub mod lens;
pub mod linehl;
pub mod manifesthl;
pub mod outline;
pub mod paintedhl;
pub mod rainbow;
pub mod syntax;
pub mod templatehl;
pub mod tokeninfo;
