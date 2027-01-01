//! Surround with Emmet: the selection in the innermost element of an abbreviation, or line by line in one that repeats
//! without a count (`ul>li*`).

use super::tag::{enclosing, is_void};
use super::{Syntax, is_markup, syntax_at};
use regex::Regex;
use serde_json::json;
use std::ops::Range;
use std::sync::LazyLock;

/// The id of the row in the Surround With popup.
pub const ENTRY: &str = "emmet";

/// `text` wrapped with `abbreviation` as a snippet; `None` when it is no abbreviation or has no place for the text.
pub fn wrap(abbreviation: &str, text: &str, syntax: &str) -> Option<String> {
    let request = json!({ "abbr": abbreviation.trim(), "text": text, "syntax": syntax });
    super::call("wrap", request).as_str().map(str::to_owned)
}

/// Whether every tag in `text` is opened and closed there. Names in capitals are components, never void elements.
fn balanced(text: &str) -> bool {
    static TAG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"<!--(?s:.*?)-->|<(/?)([A-Za-z][\w:.-]*)(?:[^>"']|"[^"]*"|'[^']*')*?(/?)>"#)
            .expect("a valid pattern")
    });
    let mut open: Vec<&str> = Vec::new();
    for c in TAG.captures_iter(text) {
        let Some(name) = c.get(2).map(|m| m.as_str()) else { continue };
        let void = is_void(name) && name.starts_with(|c: char| c.is_ascii_lowercase());
        if !c[1].is_empty() {
            if open.pop() != Some(name) {
                return false;
            }
        } else if c[3].is_empty() && !void {
            open.push(name);
        }
    }
    open.is_empty()
}

/// The markup syntax for wrapping `range` of `text`, or `None` where an end of it is in a tag, a comment, template
/// code, a script or a style. `whole`: nothing is selected, so `range` must not have only one tag of an element or of a
/// template block either.
pub fn syntax(language: &str, text: &str, range: Range<usize>, whole: bool) -> Option<&'static str> {
    static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{(?s:.*?)(?:\}\}|$)").expect("a valid pattern"));
    static BLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{(?:[#:/]|%)").expect("a valid pattern"));
    if crate::lang::web::jsxtags::is_jsx(language) {
        return crate::lang::web::jsxtags::is_part(language, text, range).then_some("jsx");
    }
    if !is_markup(language) {
        return None;
    }
    let code: Vec<Range<usize>> = if language == "svelte" {
        crate::edit::typing::blocktags::svelte_expressions(text)
    } else {
        CODE.find_iter(text).map(|m| m.range()).collect()
    };
    // The `<` and `>` of template code are not markup.
    let mut plain = String::with_capacity(text.len());
    for c in &code {
        plain.push_str(&text[plain.len()..c.start]);
        plain.push_str(&"_".repeat(c.len()));
    }
    plain.push_str(&text[plain.len()..]);
    for pos in [range.start, range.end] {
        if !matches!(syntax_at(language, &plain[..pos]), Some(Syntax::Markup(_)))
            || code.iter().any(|c| c.start < pos && pos < c.end)
            || enclosing(&plain, pos, "html").is_some_and(|t| t.range.start < pos && pos < t.range.end)
        {
            return None;
        }
    }
    let part = whole && (BLOCK.is_match(&text[range.clone()]) || !balanced(&plain[range]));
    (!part).then_some("html")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn html(abbreviation: &str, text: &str) -> Option<String> {
        wrap(abbreviation, text, "html")
    }

    #[test]
    fn the_text_goes_into_the_innermost_element_or_one_per_line() {
        assert_eq!(
            html("section>div.card", "<p>\n  hi\n</p>").unwrap(),
            "<section>\n\t<div class=\"card\">\n\t\t<p>\n\t\t  hi\n\t\t</p>\n\t</div>\n</section>"
        );
        assert_eq!(html("b", "x").unwrap(), "<b>x</b>");
        assert_eq!(
            html("ul>li.i$*", "one\n\n    two").unwrap(),
            "<ul>\n\t<li class=\"i1\">one</li>\n\t<li class=\"i2\">two</li>\n</ul>"
        );
        assert_eq!(html("a", "x").unwrap(), "<a href=\"${1}\">x</a>");
        assert_eq!(html("a", "me@example.com").unwrap(), "<a href=\"mailto:me@example.com\">me@example.com</a>");
        assert_eq!(
            html("li[title=$#]>{$#}", "say \"hi\"").unwrap(),
            "<li title=\"say &quot;hi&quot;\">say \"hi\"</li>"
        );
    }

    #[test]
    fn the_text_is_not_read_as_a_snippet() {
        let text = "${1:x} \\ $y";
        assert_eq!(crate::edit::snippets::snippet::parse(&html("p", text).unwrap()).text, format!("<p>{text}</p>"));
    }

    #[test]
    fn what_has_no_place_for_the_text_is_refused() {
        for bad in
            ["", "  ", "div)", "hello world", "123", "<b>", "lorem", "!", "html:5", "{x}", "br", "div>img", "p+hr"]
        {
            assert_eq!(html(bad, "x"), None, "{bad}");
        }
        assert_eq!(html("p*999999999", "x"), None);
        assert_eq!(html("ul*9999>li*9999", "x"), None);
    }

    #[test]
    fn it_applies_to_markup_only() {
        let at = |language: &str, marked: &str| {
            let parts: Vec<&str> = marked.split('|').collect();
            let (text, start) = (parts.concat(), parts[0].len());
            let whole = parts.len() == 2;
            let line_end = text[start..].find('\n').map_or(text.len(), |i| start + i);
            let end = if whole { line_end } else { start + parts[1].len() };
            syntax(language, &text, start..end, whole)
        };
        for (language, marked) in [
            ("html", "<body>|<p>x</p>|</body>"),
            ("html", "<p>a > |b|</p>"),
            ("html", "<div>\n|<p>x<br></p>\n</div>"),
            ("vue", "<p>{{ a < c }} |b|</p>"),
            ("vue", "<p>|{{ a }}|</p>"),
            ("svelte", "{#if a > b}|<b>x</b>|{/if}"),
            ("svelte", "{#if a < b}\n  |<p>x</p>\n{/if}"),
            ("svelte", "|<Link href=\"/\">Home</Link>"),
            ("django-html", "{% if a %}\n|<p>{{ a }}</p>\n{% endif %}"),
        ] {
            assert_eq!(at(language, marked), Some("html"), "{marked}");
        }
        for (language, marked) in [
            ("html", "<p class=\"|x|\"></p>"),
            ("html", "<p title=\"a > |b|\"></p>"),
            ("html", "<style>\n.a { |color: red| }</style>"),
            ("html", "|<div class=\"a\">\n  <p>x</p>\n</div>"),
            ("html", "<div>\n|</div>"),
            ("html", "|<b>x</b><p cl|ass='a'></p>"),
            ("svelte", "|{#if ok}\n  x\n{/if}"),
            ("django-html", "|{% if ok %}\n  x\n{% endif %}"),
            ("vue", "<p>{{ |user| }}</p>"),
            ("svelte", "<button on:click={() => |go()|}>x</button>"),
            ("css", ".a { |color: red| }"),
            ("typescript", "|f();|"),
        ] {
            assert_eq!(at(language, marked), None, "{marked}");
        }
        assert_eq!(at("typescriptreact", "const a = <div>|<p/>|</div>;"), Some("jsx"));
        assert_eq!(at("typescriptreact", "f(|x|)"), None);
    }
}
