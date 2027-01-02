//! Vim emulation without the editor: the engine that turns keys into edits of a text, its text objects and
//! motions, and the reader of `.ideavimrc` scripts.

pub mod engine;
pub mod objects;
pub mod rcscript;
pub mod text;
