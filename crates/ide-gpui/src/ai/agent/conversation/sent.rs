//! The simple Markdown of a sent message: `code`, **bold**, *italic*, headings and bullets. People paste logs and code
//! outside ``` blocks, so only marks that can hardly mean anything else count: `__init__`, `*.ts`, `src/**` and
//! `**kwargs` stay as written, and so do `# ` (a comment), `* ` (a line of a log or of a comment), all of a diff and
//! what is in a ``` block.

use crate::ui::theme::Palette;
use fancy_regex::Regex;
use gpui_kit::{FontStyle, FontWeight, HighlightStyle, combine_highlights};
use std::ops::Range;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Code,
    Strong,
    Em,
    Heading,
    Bullet,
}

#[derive(Debug)]
struct Span {
    kind: Kind,
    all: Range<usize>,
    /// What shows, without the marks.
    inner: Range<usize>,
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a valid pattern")
}

static HEADING: LazyLock<Regex> = LazyLock::new(|| regex(r"(?m)^(#{2,6} +)(\S.*)$"));
static BULLET: LazyLock<Regex> = LazyLock::new(|| regex(r"(?m)^([ \t]*)- (?=\S)(?!- )"));
static DIFF: LazyLock<Regex> = LazyLock::new(|| regex(r"(?m)^(?:diff --git |@@ |\+)"));
// Chinese and Japanese run on without a space before a mark. The lengths are bounded so a long pasted line stays cheap.
// Word characters are the ASCII ones, as those languages follow a mark without a space too.
static INLINE: LazyLock<[(Kind, usize, Regex); 3]> = LazyLock::new(|| {
    const BEFORE: &str = r#"(^|[\s("'\x{3000}-\x{9fff}\x{ff00}-\x{ffef}])"#;
    [
        (Kind::Code, 1, regex(r"(?m)(^|[^`\\0-9A-Za-z_=$])`([^`\n]{1,500})`(?![`0-9A-Za-z_])")),
        (Kind::Strong, 2, regex(&format!(r"(?m){BEFORE}\*\*([^\s*/](?:[^\n]{{0,500}}?[^\s*])?)\*\*(?![0-9A-Za-z_*])"))),
        (
            Kind::Em,
            1,
            regex(&format!(r#"(?m){BEFORE}\*([\p{{L}}\p{{N}}"'(`\[](?:[^*\n]{{0,500}}?[^\s*/])?)\*(?![0-9A-Za-z_*])"#)),
        ),
    ]
});

fn contains(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start <= b.start && a.end >= b.end
}

/// The formatted parts of `text`, outer before inner; they nest whole or not at all.
fn spans(text: &str) -> Vec<Span> {
    if DIFF.is_match(text).unwrap_or(true) {
        return Vec::new();
    }
    let fences = fences(text);
    let free = |range: &Range<usize>| fences.iter().all(|f| f.end <= range.start || f.start >= range.end);
    let mut out: Vec<Span> = Vec::new();
    for m in HEADING.captures_iter(text).flatten() {
        let (Some(all), Some(inner)) = (m.get(0), m.get(2)) else { continue };
        let (all, inner) = (all.range(), inner.range());
        out.push(Span { kind: Kind::Heading, all, inner });
    }
    for m in BULLET.captures_iter(text).flatten() {
        let Some(at) = m.get(1).map(|indent| indent.end()) else { continue };
        out.push(Span { kind: Kind::Bullet, all: at..at + 1, inner: at..at });
    }
    out.retain(|s| free(&s.all));
    for (kind, mark, pattern) in INLINE.iter() {
        for m in pattern.captures_iter(text).flatten() {
            let (Some(before), Some(whole)) = (m.get(1), m.get(0)) else { continue };
            let all = before.end()..whole.end();
            let span = Span { kind: *kind, inner: all.start + mark..all.end - mark, all };
            let clear = |s: &Span| {
                s.all.end <= span.all.start
                    || s.all.start >= span.all.end
                    || contains(&span.inner, &s.all)
                    || s.kind != Kind::Code && contains(&s.inner, &span.all)
            };
            if free(&span.all) && out.iter().all(clear) {
                out.push(span);
            }
        }
    }
    out.sort_by(|a, b| a.all.start.cmp(&b.all.start).then(b.all.end.cmp(&a.all.end)));
    out
}

/// The ``` blocks, their fences included; one left open goes to the end.
fn fences(text: &str) -> Vec<Range<usize>> {
    let (mut out, mut open, mut at) = (Vec::new(), None, 0);
    for line in text.split_inclusive('\n') {
        if line.trim_start().starts_with("```") {
            match open.take() {
                Some(start) => out.push(start..at + line.len()),
                None => open = Some(at),
            }
        }
        at += line.len();
    }
    out.extend(open.map(|start| start..text.len()));
    out
}

/// `text` without its marks, and what each part of it is.
pub fn formatted(text: &str) -> (String, Vec<(Range<usize>, Kind)>) {
    let spans = spans(text);
    // The marks taken out, and what stands there instead.
    let mut cuts: Vec<(Range<usize>, &str)> = Vec::new();
    for s in &spans {
        match s.kind {
            Kind::Bullet => cuts.push((s.all.clone(), "\u{2022}")),
            _ => cuts.extend([(s.all.start..s.inner.start, ""), (s.inner.end..s.all.end, "")]),
        }
    }
    cuts.sort_by_key(|(range, _)| (range.start, range.end));
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    // Where a place of `text` outside the marks went.
    let mut moved: Vec<(usize, usize)> = vec![(0, 0)];
    for (range, instead) in cuts {
        out.push_str(&text[at..range.start]);
        out.push_str(instead);
        at = range.end;
        moved.push((at, out.len()));
    }
    out.push_str(&text[at..]);
    let place = |offset: usize| {
        let (from, to) = moved[moved.partition_point(|(from, _)| *from <= offset) - 1];
        to + (offset - from)
    };
    let styles = spans.iter().filter(|s| s.kind != Kind::Bullet);
    let styles = styles.map(|s| (place(s.inner.start)..place(s.inner.end), s.kind)).collect();
    (out, styles)
}

pub fn highlights(styles: Vec<(Range<usize>, Kind)>, p: &Palette) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut out: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    for (range, kind) in styles {
        let style = match kind {
            Kind::Code => HighlightStyle { background_color: Some(p.hover), ..Default::default() },
            Kind::Em => HighlightStyle { font_style: Some(FontStyle::Italic), ..Default::default() },
            Kind::Strong | Kind::Heading | Kind::Bullet => {
                HighlightStyle { font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() }
            }
        };
        out = combine_highlights(out, [(range, style)]).collect();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn shown(text: &str) -> (String, Vec<(Kind, String)>) {
        let (out, styles) = formatted(text);
        let styles = styles.into_iter().map(|(range, kind)| (kind, out[range].to_owned())).collect();
        (out, styles)
    }

    #[test]
    fn finds_code_bold_italic_headings_and_bullets() {
        let own = |styles: &[(Kind, &str)]| styles.iter().map(|(k, s)| (*k, (*s).to_owned())).collect::<Vec<_>>();
        assert_eq!(
            shown("run `pnpm test`, **not** *now*"),
            (
                "run pnpm test, not now".into(),
                own(&[(Kind::Code, "pnpm test"), (Kind::Strong, "not"), (Kind::Em, "now")])
            )
        );
        assert_eq!(
            shown("## Goal\n- one\n  - two"),
            ("Goal\n\u{2022} one\n  \u{2022} two".into(), own(&[(Kind::Heading, "Goal")]))
        );
        assert_eq!(shown("这是**重点**内容"), ("这是重点内容".into(), own(&[(Kind::Strong, "重点")])));
        assert_eq!(
            shown("**use `a` *now* too**"),
            ("use a now too".into(), own(&[(Kind::Strong, "use a now too"), (Kind::Code, "a"), (Kind::Em, "now")]))
        );
        assert_eq!(shown("`a **b** c`"), ("a **b** c".into(), own(&[(Kind::Code, "a **b** c")])));
        assert_eq!(shown("**é**"), ("é".into(), own(&[(Kind::Strong, "é")])));
    }

    #[test]
    fn leaves_code_and_logs_as_written() {
        for text in [
            "__init__",
            "snake_case_names",
            "*.ts",
            "src/**",
            "**kwargs",
            "a * b * c",
            "*.ts and src/*",
            "src/** and **/*.ts",
            "f(*args, **kwargs)",
            "def f(**a, **b):",
            "int *p = *q;",
            "/* a comment */",
            "#12 is a number",
            "- - -",
            "* * *",
            "an open ` and **bold",
            "```",
            "# a comment",
            " * a line of a comment",
            "now=`date`",
            "\\*no\\* and \\`no\\`",
            "make: *** No rule to make target `foo', needed by `bar'.  Stop.",
            "** BUILD FAILED **",
            "2026-12-29 10:02:11 INFO  [main] *** Starting build ***",
            "```sh\n- a\n## b\n**c**\n```",
            "@@ -1 +1 @@\n- **old**\n+ **new**",
        ] {
            assert_eq!(shown(text), (text.to_owned(), Vec::new()));
        }
    }
}
