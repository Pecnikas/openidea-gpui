//! nginx configuration.

mod assist;
mod parse;
mod place;
mod reference;
mod site;
#[cfg(test)]
mod tests;
mod view;

pub use parse::{Block, Directive, Nginx, Word};
pub use reference::{Entry, Family, Reference, Variable};
pub use site::*;
pub use view::{folding, outline, paints};

/// Reads a text alone.
pub fn parse(text: &str) -> Nginx {
    parse_with(text, &Reference::get())
}

/// Reads a text without knowing any directive.
pub(crate) fn parse_plain(text: &str) -> Nginx {
    parse::parse(text, &|_, _| false)
}

fn parse_with(text: &str, reference: &Reference) -> Nginx {
    parse::parse(text, &|directive, word| {
        let known = |name: &str| reference.named(name).next().is_some();
        // `proxy_next_upstream error` and `timeout` on the next line: a value named like a directive.
        let value = |e: &Entry| e.syntax.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == word);
        known(word) && known(directive) && !reference.named(directive).any(value)
    })
}

/// Blocks whose lines are entries of a table, not directives.
fn is_table(name: &str) -> bool {
    matches!(
        name,
        "map" | "geo" | "types" | "split_clients" | "charset_map" | "num_map" | "match" | "geoip2" | "upstream_conf"
    )
}
