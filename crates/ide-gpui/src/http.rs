//! The HTTP Client: `.http` files, their requests and the Endpoints tool window.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod endpoints;
pub mod httpclient;
pub mod httpcookies;
pub mod httpedit;
pub mod httpintent;
pub mod httpjson;
pub mod httpmove;
pub mod httpnav;
