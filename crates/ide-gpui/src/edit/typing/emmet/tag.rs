//! Update Tag with Emmet: an abbreviation applied to the element around the caret. The rest of its start tag stays as
//! written.

use regex::Regex;
use serde_json::json;
use std::borrow::Cow;
use std::ops::Range;
use std::sync::LazyLock;

const VOID: [&str; 14] =
    ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];

pub fn is_void(name: &str) -> bool {
    VOID.iter().any(|v| v.eq_ignore_ascii_case(name))
}

static TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"<!--(?s:.*?)-->|<(/?)([A-Za-z][\w:.-]*)((?:[^>"']|"[^"]*"|'[^']*')*?)(/?)>"#)
        .expect("a valid pattern")
});
static ATTR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"([^\s=/>"']+)(?:\s*=(?:\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+)))?)?"#).expect("a valid pattern")
});

struct Attr {
    name: Range<usize>,
    /// `None` for a boolean attribute.
    value: Option<Range<usize>>,
    /// Empty for an unquoted value, also a missing one (`id=`).
    quote: &'static str,
    range: Range<usize>,
}

pub struct Tag {
    pub name: Range<usize>,
    /// The start tag, `<…>`.
    pub range: Range<usize>,
    attrs: Vec<Attr>,
    /// The name in the end tag.
    pub close: Option<Range<usize>>,
}

fn attributes(masked: &str, within: Range<usize>) -> Vec<Attr> {
    let place = |m: regex::Match| within.start + m.start()..within.start + m.end();
    ATTR.captures_iter(&masked[within.clone()])
        .map(|c| {
            let range = place(c.get(0).expect("the whole match"));
            let (value, quote) = match (c.get(2), c.get(3), c.get(4)) {
                (Some(v), ..) => (Some(place(v)), "\""),
                (_, Some(v), _) => (Some(place(v)), "'"),
                (.., Some(v)) => (Some(place(v)), ""),
                _ => (c[0].ends_with('=').then_some(range.end..range.end), ""),
            };
            Attr { name: place(c.get(1).expect("every attribute has a name")), value, quote, range }
        })
        .collect()
}

/// Svelte's `{…}` blanked at the same length: its `>` and quotes are not markup.
fn masked<'t>(language: &str, text: &'t str) -> Cow<'t, str> {
    if language != "svelte" {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    for range in crate::edit::typing::blocktags::svelte_expressions(text) {
        out.push_str(&text[out.len()..range.start]);
        out.push_str(&"_".repeat(range.len()));
    }
    out.push_str(&text[out.len()..]);
    Cow::Owned(out)
}

/// The innermost element whose start tag, content or end tag has `pos`.
pub fn enclosing(source: &str, pos: usize, language: &str) -> Option<Tag> {
    let text = masked(language, source);
    let mut stack: Vec<Tag> = Vec::new();
    let mut best: Option<Tag> = None;
    let mut finish = |tag: Tag, end: usize| {
        if tag.range.start <= pos && pos <= end && best.as_ref().is_none_or(|b| tag.range.start > b.range.start) {
            best = Some(tag);
        }
    };
    let mut at = 0;
    while let Some(c) = TAG.captures_at(&text, at) {
        let range = c.get(0).expect("the whole match").range();
        at = range.end;
        let Some(name) = c.get(2) else { continue };
        let label = name.as_str();
        if !c[1].is_empty() {
            let open = |t: &Tag| text[t.name.clone()].eq_ignore_ascii_case(label);
            let Some(i) = stack.iter().rposition(open) else { continue };
            // Unclosed elements end where their parent does.
            for tag in stack.drain(i + 1..) {
                finish(tag, range.start);
            }
            if let Some(mut tag) = stack.pop() {
                tag.close = Some(name.range());
                finish(tag, range.end);
            }
            continue;
        }
        if range.start > pos && !stack.iter().any(|t| t.range.start <= pos) {
            break;
        }
        let attrs = attributes(&text, c.get(3).expect("a tag with a name has this group").range());
        let tag = Tag { name: name.range(), range: range.clone(), attrs, close: None };
        if !c[4].is_empty() || is_void(label) {
            finish(tag, range.end);
            continue;
        }
        stack.push(tag);
        if ["script", "style", "textarea", "title"].iter().any(|r| r.eq_ignore_ascii_case(label)) {
            let end = format!("</{}", label.to_ascii_lowercase());
            at += text[at..].to_ascii_lowercase().find(&end).unwrap_or(0);
        }
    }
    let end = text.len();
    for tag in stack {
        finish(tag, end);
    }
    best
}

/// The edits that apply `abbreviation` to `tag`: a leading name renames the element, `.class` adds classes, `#id` and
/// `[attr=value]` set attributes. `None` when the abbreviation is not a single element.
pub fn update(source: &str, language: &str, tag: &Tag, abbreviation: &str) -> Option<Vec<(Range<usize>, String)>> {
    static BRACKETS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[^\]]*\]").expect("a valid pattern"));
    let abbr = abbreviation.trim();
    if abbr.is_empty() || BRACKETS.replace_all(abbr, "").contains(['>', '+', '^', '*', '{']) {
        return None;
    }
    let html = super::call("html", json!({ "abbr": abbr }));
    let html = html.as_str()?;
    let made = TAG.captures(html).filter(|c| c.get(0).expect("the whole match").start() == 0 && c.get(2).is_some())?;
    let text = masked(language, source);
    let old_name = &source[tag.name.clone()];
    let name = if abbr.starts_with(|c: char| c.is_ascii_alphabetic()) { &made[2] } else { old_name };
    let mut edits = Vec::new();
    if name != old_name {
        edits.push((tag.name.clone(), name.to_owned()));
    }
    // Names are case-insensitive; the last of `[ID=a id=b]` wins, at the place of the first.
    let mut wanted: Vec<(String, Attr)> = Vec::new();
    for attr in attributes(html, made.get(3).expect("a tag with a name has this group").range()) {
        let key = html[attr.name.clone()].to_ascii_lowercase();
        match wanted.iter_mut().find(|(k, _)| *k == key) {
            Some(same) => same.1 = attr,
            None => wanted.push((key, attr)),
        }
    }
    let mut added = String::new();
    for (key, attr) in &wanted {
        let new = attr.value.clone().map(|v| &html[v]);
        // The engine quotes every value with `"`.
        let mut value = new.map_or(String::new(), |v| format!("=\"{v}\""));
        let Some(old) = tag.attrs.iter().find(|a| source[a.name.clone()].eq_ignore_ascii_case(key)) else {
            added.push_str(&format!(" {}{value}", &html[attr.name.clone()]));
            continue;
        };
        if let Some(classes) = old.value.clone().filter(|v| key == "class" && !v.is_empty()) {
            let have: Vec<&str> = text[classes.clone()].split_whitespace().collect();
            let more: Vec<&str> = new.unwrap_or("").split_whitespace().filter(|c| !have.contains(c)).collect();
            if more.is_empty() {
                continue;
            }
            let apostrophe = more.iter().any(|c| c.contains('\''));
            let quote = if apostrophe || old.quote.is_empty() { "\"" } else { old.quote };
            value = format!("={quote}{} {}{quote}", source[classes].trim(), more.join(" "));
        }
        edits.push((old.range.clone(), format!("{}{value}", &source[old.name.clone()])));
    }
    if !added.is_empty() {
        let last = tag.attrs.last();
        let end = last.map_or(tag.name.end, |a| a.range.end);
        // After `id=`, the next attribute would be read as its value.
        let unfinished = last.is_some_and(|a| {
            let key = source[a.name.clone()].to_ascii_lowercase();
            a.quote.is_empty()
                && a.value.as_ref().is_some_and(Range::is_empty)
                && !wanted.iter().any(|(k, _)| *k == key)
        });
        edits.push((end..end, if unfinished { format!("\"\"{added}") } else { added }));
    }
    if let Some(close) = tag.close.clone().filter(|_| name != old_name) {
        edits.push((close, name.to_owned()));
    }
    edits.sort_by_key(|(r, _)| (r.start, r.end));
    Some(edits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn updated(language: &str, text: &str, at: usize, abbreviation: &str) -> Option<String> {
        let tag = enclosing(text, at, language)?;
        let mut out = text.to_owned();
        for (range, insert) in update(text, language, &tag, abbreviation)?.into_iter().rev() {
            out.replace_range(range, &insert);
        }
        Some(out)
    }

    #[test]
    fn the_innermost_element_around_the_caret_is_found() {
        let text = "<div class=\"a\" id=\"x\">\n  <p>hi</p>\n</div>";
        let name = |text: &str, at: usize| enclosing(text, at, "html").map(|t| text[t.name].to_owned());
        assert_eq!(name(text, text.find("hi").unwrap()).as_deref(), Some("p"));
        assert_eq!(name(text, text.find("  <p>").unwrap()).as_deref(), Some("div"));
        assert_eq!(name("<ul><li>a<li>b</ul>", 10).as_deref(), Some("li"));
        assert_eq!(name("<br><span>x</span>", 2).as_deref(), Some("br"));
        assert_eq!(name("text", 2), None);
    }

    #[test]
    fn a_tag_is_renamed_and_gets_classes_and_attributes() {
        let text = "<div class=\"a\" id=\"x\">\n  <p>hi</p>\n</div>";
        assert_eq!(
            updated("html", text, 3, "section.b#y[data-k=v]").unwrap(),
            "<section class=\"a b\" id=\"y\" data-k=\"v\">\n  <p>hi</p>\n</section>"
        );
        assert_eq!(updated("html", text, 3, ".c").unwrap(), text.replace("\"a\"", "\"a c\""));
        assert_eq!(updated("html", text, 3, "ul>li"), None);
        assert_eq!(updated("html", text, 3, " "), None);
    }

    #[test]
    fn the_rest_of_the_start_tag_stays_as_written() {
        for (language, text, abbreviation, expected) in [
            ("html", "<p class='a' id=x>y</p>", ".a.b", "<p class='a b' id=x>y</p>"),
            ("html", "<p class=\"a\" hidden>y</p>", ".a", "<p class=\"a\" hidden>y</p>"),
            ("html", "<p\n  id='a'\n  title=t\n>x</p>", "#b.c", "<p\n  id=\"b\"\n  title=t class=\"c\"\n>x</p>"),
            (
                "html",
                "<p class='a'>x</p>",
                "[class=\"before:content-['x']\"]",
                "<p class=\"a before:content-['x']\">x</p>",
            ),
            ("html", "<p id=>x</p>", ".z", "<p id=\"\" class=\"z\">x</p>"),
            ("html", "<p id=>x</p>", "#q.z", "<p id=\"q\" class=\"z\">x</p>"),
            ("html", "<a href=/x?q=>x</a>", ".z", "<a href=/x?q= class=\"z\">x</a>"),
            ("html", "<p id=\"1\">x</p>", "[ID=2 id=3]", "<p id=\"3\">x</p>"),
            (
                "html",
                "<p a=\"1\" b c=\"3\">x</p>",
                "div[c=4 d=5 b=2 a=1 a=6]",
                "<div a=\"6\" b=\"2\" c=\"4\" d=\"5\">x</div>",
            ),
            ("html", "<p a={x>y}</p>", ".b", "<p a={x class=\"b\">y}</p>"),
        ] {
            assert_eq!(updated(language, text, 1, abbreviation).as_deref(), Some(expected), "{text} {abbreviation}");
        }
    }

    #[test]
    fn svelte_expressions_are_code() {
        for (text, abbreviation, expected) in [
            (
                "<button on:click={() => go()} title=\"t\">go</button>",
                ".b",
                "<button on:click={() => go()} title=\"t\" class=\"b\">go</button>",
            ),
            (
                "<a href={x > 1 ? \"}\" : `${y}>`} {...rest}>x</a>",
                "b#i",
                "<b href={x > 1 ? \"}\" : `${y}>`} {...rest} id=\"i\">x</b>",
            ),
            ("<Foo a={b}/>", "[c=d]", "<Foo a={b} c=\"d\"/>"),
            ("<p class={cls}>x</p>", ".b", "<p class=\"{cls} b\">x</p>"),
            ("<p class=\"a {on ? \"b\" : \"\"}\">x</p>", ".b", "<p class=\"a {on ? \"b\" : \"\"} b\">x</p>"),
            ("<p class={a}{b}>x</p>", "[class={c}]", "<p class=\"{a}{b} {c}\">x</p>"),
        ] {
            assert_eq!(updated("svelte", text, 1, abbreviation).as_deref(), Some(expected), "{text}");
        }
        let text = "<ul>{#if a <b}<li title={\"<p>\"}>{x}</li>{/if}</ul>";
        let expected = "<ul>{#if a <b}<li title={\"<p>\"} class=\"c\">{x}</li>{/if}</ul>";
        assert_eq!(updated("svelte", text, text.find("{x}").unwrap(), ".c").as_deref(), Some(expected));
    }
}
