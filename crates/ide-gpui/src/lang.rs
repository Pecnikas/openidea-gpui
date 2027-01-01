//! Support for one language or ecosystem each, in a folder of its own.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod config;
pub mod dotnet;
pub mod go;
pub mod json;
pub mod jvm;
pub mod markup;
pub mod mobile;
pub mod native;
pub mod php;
pub mod py;
pub mod ruby;
pub mod rust;
pub mod web;
