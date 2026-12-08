//! Settings › Version Control › Issue Navigation: commit-message text matching a pattern becomes a
//! link, e.g. `ABC-\d+` → `https://tracker.example.com/browse/$0`.

use crate::theme;
use gpui_kit::*;
use ide_core::workflow_settings::IssueLink;
use regex::Regex;
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

type Compiled = Rc<Vec<(Regex, String)>>;

thread_local! {
    static CACHE: RefCell<Option<(Vec<IssueLink>, Compiled)>> = const { RefCell::new(None) };
}

fn compiled(links: &[IssueLink]) -> Compiled {
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if let Some((seen, done)) = c.as_ref()
            && seen == links
        {
            return done.clone();
        }
        let done: Compiled = Rc::new(
            links
                .iter()
                .filter(|l| !l.pattern.trim().is_empty() && !l.link.trim().is_empty())
                .filter_map(|l| Regex::new(&l.pattern).ok().map(|r| (r, l.link.clone())))
                .collect(),
        );
        *c = Some((links.to_vec(), done.clone()));
        done
    })
}

/// The matches in `text` with their URLs, in text order; an earlier pattern wins an overlap.
pub fn links(text: &str, links: &[IssueLink]) -> Vec<(Range<usize>, String)> {
    let mut found: Vec<(Range<usize>, String)> = Vec::new();
    for (regex, link) in compiled(links).iter() {
        for caps in regex.captures_iter(text) {
            let whole = caps.get(0).expect("group 0");
            if whole.is_empty() || found.iter().any(|(r, _)| r.start < whole.end() && whole.start() < r.end) {
                continue;
            }
            let mut url = String::new();
            caps.expand(link, &mut url);
            found.push((whole.range(), url));
        }
    }
    found.sort_by_key(|(r, _)| r.start);
    found
}

/// `text` with the issue links of the effective settings; plain text when none match.
pub fn linked_text(id: impl Into<ElementId>, text: String, issue_links: &[IssueLink], cx: &App) -> AnyElement {
    let found = links(&text, issue_links);
    if found.is_empty() {
        return text.into_any_element();
    }
    let p = theme::palette(cx);
    let style = HighlightStyle {
        color: Some(p.link),
        underline: Some(UnderlineStyle { thickness: px(1.), color: Some(p.link), wavy: false }),
        ..Default::default()
    };
    let ranges: Vec<Range<usize>> = found.iter().map(|(r, _)| r.clone()).collect();
    let styled = StyledText::new(text).with_highlights(ranges.iter().map(|r| (r.clone(), style)));
    let urls: Vec<String> = found.into_iter().map(|(_, u)| u).collect();
    InteractiveText::new(id, styled)
        .on_click(ranges, move |i, _, cx| {
            if let Some(url) = urls.get(i) {
                cx.open_url(url);
            }
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn link(pattern: &str, link: &str) -> IssueLink {
        IssueLink { pattern: pattern.into(), link: link.into() }
    }

    #[test]
    fn a_pattern_turns_its_matches_into_links_with_the_groups_put_in() {
        let rules = [link(r"([A-Z]+)-(\d+)", "https://t.example/$1/issue/$2"), link(r"\bbug (\d+)", "https://b/$1")];
        let text = "Fix ABC-12 and bug 7; see XY-3";
        let found = links(text, &rules);
        let shown: Vec<(&str, &str)> = found.iter().map(|(r, u)| (&text[r.clone()], u.as_str())).collect();
        assert_eq!(
            shown,
            vec![
                ("ABC-12", "https://t.example/ABC/issue/12"),
                ("bug 7", "https://b/7"),
                ("XY-3", "https://t.example/XY/issue/3")
            ]
        );
        assert!(links(text, &[link("(", "x"), link("", "y")]).is_empty(), "invalid and empty patterns are skipped");
    }
}
