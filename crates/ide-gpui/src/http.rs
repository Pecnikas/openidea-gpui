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

/// A pattern of this area, each a literal.
fn regex(pattern: &str) -> regex::Regex {
    regex::Regex::new(pattern).expect("a constant pattern")
}
