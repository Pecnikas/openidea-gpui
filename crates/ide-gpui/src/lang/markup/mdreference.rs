//! Convert to reference link and Convert to inline link on the Markdown link at the caret (`referenceLink.ts` of the
//! web): `[text](address "title")` and `[text][label]` with a definition `[label]: address "title"`. Every link with
//! the same address and title, or with the same label, is converted with it.

use crate::edit::actions::line_start;
use ide_language::Intention;
use markdown::mdast::{Node, ReferenceKind};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

const MAX_LABEL: usize = 24;
const MAX_TEXT: usize = 1_000_000;

type Edits = Vec<(Range<usize>, String)>;

#[derive(Clone, PartialEq, Eq)]
struct Target {
    address: String,
    /// With its quotes.
    title: String,
}

struct Link {
    range: Range<usize>,
    image: bool,
    /// The ends of `[text]`; an address or a label follows.
    text: Range<usize>,
    /// What a reference names, none for an inline link.
    label: Option<String>,
    target: Target,
    in_table: bool,
    code: Vec<Range<usize>>,
}

struct Definition {
    range: Range<usize>,
    label: String,
    target: Target,
}

struct Source<'t> {
    text: &'t str,
    tree: Node,
    links: Vec<Link>,
    /// Of definitions with one label only the first counts.
    definitions: Vec<(String, Definition)>,
}

pub fn span(node: &Node) -> Range<usize> {
    node.position().map_or(0..0, |p| p.start.offset..p.end.offset)
}

/// The end of the label whose `[` is at `open`: where its `]` is.
pub fn label_end(text: &str, open: usize) -> Option<usize> {
    let mut escaped = false;
    for (i, c) in text[open + 1..].char_indices() {
        if c == ']' && !escaped {
            return Some(open + 1 + i);
        }
        escaped = c == '\\' && !escaped;
    }
    None
}

/// Labels are compared without case; one that goes on in the next line of a block quote has a `>` in it.
fn normalized(label: &str) -> String {
    static WRAP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n[\s>]*").expect("a valid pattern"));
    WRAP.replace_all(label, " ").split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase().to_uppercase()
}

/// The address and the title as `written` in the parentheses of a link or after the colon of a definition.
fn target(written: &str) -> Target {
    static LEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:\n[\s>]*)?").expect("a valid pattern"));
    let written = written[LEAD.find(written).map_or(0, |m| m.end())..].trim_end();
    let end = if written.starts_with('<') {
        let mut escaped = false;
        let close = written.char_indices().find(|(_, c)| {
            let found = *c == '>' && !escaped;
            escaped = *c == '\\' && !escaped;
            found
        });
        close.map_or(written.len(), |(i, _)| i + 1)
    } else {
        written.find(char::is_whitespace).unwrap_or(written.len())
    };
    Target { address: written[..end].to_owned(), title: written[end..].trim_start().to_owned() }
}

impl Target {
    fn bare(&self) -> &str {
        self.address.strip_prefix('<').and_then(|a| a.strip_suffix('>')).unwrap_or(&self.address)
    }

    fn same(&self, other: &Self) -> bool {
        let quoted = |t: &str| t.get(1..t.len().saturating_sub(1)).unwrap_or_default().to_owned();
        self.bare().replace(' ', "%20") == other.bare().replace(' ', "%20")
            && quoted(&self.title) == quoted(&other.title)
    }

    /// Whether it can move between a link and a definition as it is written.
    fn portable(&self) -> bool {
        !self.bare().is_empty() && !self.title.contains('\n')
    }

    fn written(&self) -> String {
        format!("{} {}", self.address, self.title).trim_end().to_owned()
    }
}

impl<'t> Source<'t> {
    fn read(text: &'t str) -> Self {
        let mut source =
            Self { text, tree: crate::lang::markup::mdexport::parse(text), links: Vec::new(), definitions: Vec::new() };
        let tree = std::mem::replace(
            &mut source.tree,
            Node::Root(markdown::mdast::Root { children: Vec::new(), position: None }),
        );
        source.collect(&tree, false);
        source.tree = tree;
        source
    }

    fn collect(&mut self, node: &Node, in_table: bool) {
        let range = span(node);
        let raw = &self.text[range.clone()];
        match node {
            // One without brackets is a bare address.
            Node::Link(link) if raw.starts_with('[') => {
                let inner = link.children.last().map_or(range.start + 1, |n| span(n).end);
                if let Some(close) = self.text[inner..range.end].find(']').map(|i| inner + i) {
                    let code = link.children.iter().filter(|n| matches!(n, Node::InlineCode(_))).map(span).collect();
                    let target = target(self.text.get(close + 2..range.end - 1).unwrap_or_default());
                    let text = range.start..close + 1;
                    self.links.push(Link {
                        range: range.clone(),
                        image: false,
                        text,
                        label: None,
                        target,
                        in_table,
                        code,
                    });
                }
            }
            Node::LinkReference(r) => self.reference(range.clone(), &r.reference_kind, false, in_table),
            Node::ImageReference(r) => self.reference(range.clone(), &r.reference_kind, true, in_table),
            // Only for the caret: nothing is done to it.
            Node::Image(_) => self.links.push(Link {
                text: range.clone(),
                range: range.clone(),
                image: true,
                label: None,
                target: Target { address: String::new(), title: String::new() },
                in_table,
                code: Vec::new(),
            }),
            Node::Definition(_) => {
                if let Some(end) = label_end(self.text, range.start) {
                    let label = self.text[range.start + 1..end].to_owned();
                    let key = normalized(&label);
                    if !self.definitions.iter().any(|(k, _)| *k == key) {
                        let target = target(self.text.get(end + 2..range.end).unwrap_or_default());
                        self.definitions.push((key, Definition { range: range.clone(), label, target }));
                    }
                }
            }
            _ => {}
        }
        for child in node.children().into_iter().flatten() {
            self.collect(child, in_table || matches!(node, Node::TableCell(_)));
        }
    }

    fn reference(&mut self, range: Range<usize>, kind: &ReferenceKind, image: bool, in_table: bool) {
        let end = match kind {
            ReferenceKind::Shortcut => range.end,
            ReferenceKind::Collapsed => range.end - 2,
            ReferenceKind::Full => {
                let raw = &self.text[range.clone()];
                let open = raw
                    .rmatch_indices('[')
                    .map(|(i, _)| i)
                    .find(|i| raw[..*i].bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 0);
                range.start + open.unwrap_or(raw.len())
            }
        };
        let target = Target { address: String::new(), title: String::new() };
        let text = range.start + usize::from(image)..end;
        // The parser's own identifier has lost the spaces between words.
        let named = if matches!(kind, ReferenceKind::Full) { end..range.end } else { text.clone() };
        let label = Some(normalized(self.text.get(named.start + 1..named.end - 1).unwrap_or_default()));
        self.links.push(Link { range, image, text, label, target, in_table, code: Vec::new() });
    }

    /// Whether the brackets of `link` can be the label of what is before them, as in `[a][b](c)`.
    fn after_bracket(&self, link: &Link) -> bool {
        self.text[..link.range.start].ends_with(']')
    }

    /// The innermost link or image around the caret.
    fn at(&self, caret: usize) -> Option<&Link> {
        self.links.iter().rfind(|l| l.range.start <= caret && caret <= l.range.end)
    }

    fn convertible(&self, link: &Link) -> bool {
        if link.image || link.label.is_some() || link.text.len() < 3 {
            return false;
        }
        let inner = link.text.start + 1..link.text.end - 1;
        let text = &self.text[inner.clone()];
        if text.trim().is_empty()
            || text.starts_with('^')
            || self.after_bracket(link)
            || !link.target.portable()
            || !link.fits(&link.target.written())
        {
            return false;
        }
        // Brackets in code are not Markdown.
        let mut escaped = false;
        !text.char_indices().any(|(i, c)| {
            let bracket = matches!(c, '[' | ']') && !escaped;
            escaped = c == '\\' && !escaped;
            bracket && !link.code.iter().any(|r| r.contains(&(inner.start + i)))
        })
    }

    /// Every label in brackets that do not start at one of `known` or an inline link, also where the parser sees no
    /// link.
    fn labels(&self, known: &[usize]) -> HashSet<String> {
        static LABEL: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?s)\[((?:[^\[\]\\]|\\.)+)\]").expect("a valid pattern"));
        let inline = |l: &&Link| l.label.is_none() && !l.image && !self.after_bracket(l);
        let mut skipped: HashSet<usize> = self.links.iter().filter(inline).map(|l| l.text.start).collect();
        skipped.extend(known);
        let found = LABEL.captures_iter(self.text).filter(|c| !skipped.contains(&c.get_match().start()));
        found.map(|c| normalized(&c[1])).collect()
    }

    /// A label from the text of `link` or from its host, which no brackets in the file have: those would become a link
    /// to the new definition.
    fn new_label(&self, link: &Link) -> String {
        static HOST: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^(?:[^/?#]*:)?//(?:[^/?#]*@)?([^/?#:]*)").expect("a valid pattern"));
        let text = &self.text[link.text.start + 1..link.text.end - 1];
        let host = HOST.captures(link.target.bare()).map_or(String::new(), |c| c[1].to_owned());
        // Some previews read `[\[1\]][1]` as a formula and a link.
        let from_text = if text.contains("\\[") || text.contains("\\]") { String::new() } else { slug(text) };
        let base = [from_text, slug(&host), "ref".to_owned()].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
        let taken = self.labels(&[]);
        let numbered = (1..).map(|n| format!("{base}-{n}"));
        std::iter::once(base.clone()).chain(numbered).find(|l| !taken.contains(&normalized(l))).unwrap_or(base)
    }

    fn blocks(&self) -> &[Node] {
        self.tree.children().map_or(&[], Vec::as_slice)
    }

    /// Adds a definition at the end of the file, or before an unclosed block that would take it in.
    fn append(&self, written: &str) -> (Range<usize>, String) {
        let text = self.text.trim_end();
        let end = text.len()..text.len();
        match self.blocks().last() {
            Some(Node::Definition(_)) => return (end, format!("\n{written}")),
            Some(last @ (Node::Code(_) | Node::Html(_))) => {
                let from = line_start(text, span(last).start);
                let probe = crate::lang::markup::mdexport::parse(&format!("{}\n\n{written}", &text[from..]));
                if !matches!(probe.children().and_then(|c| c.last()), Some(Node::Definition(_))) {
                    let above = text[..from].strip_suffix('\n').map(|t| &t[t.rfind('\n').map_or(0, |i| i + 1)..]);
                    let gap = if above.is_some_and(|l| !l.trim().is_empty()) { "\n" } else { "" };
                    return (from..from, format!("{gap}{written}\n\n"));
                }
            }
            _ => {}
        }
        (end, format!("\n\n{written}"))
    }

    fn to_reference(&self, caret: usize) -> Option<(Edits, usize)> {
        let link = self.at(caret).filter(|l| self.convertible(l))?;
        let suits =
            |d: &&Definition| d.target.portable() && d.target.same(&link.target) && !d.label.contains(['\n', '|']);
        let existing = self.definitions.iter().map(|(_, d)| d).find(suits);
        let label = existing.map_or_else(|| self.new_label(link), |d| d.label.clone());
        let same = self.links.iter().filter(|l| self.convertible(l) && l.target.same(&link.target));
        let mut edits: Edits = same.map(|l| (l.text.end..l.range.end, format!("[{label}]"))).collect();
        if existing.is_none() {
            edits.push(self.append(&format!("[{label}]: {}", link.target.written())));
        }
        edits.sort_by_key(|e| e.0.start);
        let caret = ide_language::moved(link.text.end, &edits) + 1;
        Some((edits, caret))
    }

    /// The edit that deletes the lines of a definition; `None` to keep it, where that would change what is around it.
    fn removal(&self, definition: &Definition) -> Option<Range<usize>> {
        let blocks = self.blocks();
        let index = blocks.iter().position(|n| span(n) == definition.range)?;
        let lines: Vec<Range<usize>> = {
            let mut at = 0;
            self.text.split('\n').map(|l| (at..at + l.len(), at += l.len() + 1).0).collect()
        };
        let blank = |n: usize| self.text[lines[n].clone()].trim().is_empty();
        let line_of = |at: usize| lines.partition_point(|l| l.start <= at) - 1;
        let (first, last) = (line_of(definition.range.start), line_of(definition.range.end));
        let before = (0..first).rev().find(|n| !blank(*n));
        let Some(after) = (last + 1..lines.len()).find(|n| !blank(*n)) else {
            return Some(before.map_or(0, |n| lines[n].end)..lines[last].end);
        };
        let next_line = &self.text[lines[after].clone()];
        let previous = index.checked_sub(1).map(|i| &blocks[i]);
        let lists = matches!(previous, Some(Node::List(_))) && matches!(blocks.get(index + 1), Some(Node::List(_)));
        // Without the definition between them, two lists are one, and an indented block belongs to the list. At the
        // start of a file `---` opens metadata, and a paragraph after another definition could be read as its title.
        if next_line.starts_with(char::is_whitespace)
            || lists
            || (before.is_none() && next_line.starts_with("---"))
            || (after == last + 1
                && matches!(previous, Some(Node::Definition(_)))
                && next_line.starts_with(['"', '\'', '(']))
        {
            return None;
        }
        let blank_before = before.is_none_or(|n| n + 1 < first);
        Some(lines[first].start..lines[if blank_before { after } else { last + 1 }].start)
    }

    fn to_inline(&self, caret: usize) -> Option<(Edits, usize)> {
        let label = self.at(caret)?.label.as_ref()?;
        let by_label: HashMap<&String, &Definition> = self.definitions.iter().map(|(k, d)| (k, d)).collect();
        let definition = by_label.get(label).filter(|d| d.target.portable())?;
        let address = format!("({})", definition.target.written());
        let mut edits = Edits::new();
        let mut known = vec![definition.range.start];
        for link in self.links.iter().filter(|l| l.label.as_ref() == Some(label)) {
            // Parsers disagree on whether `[label][` and `[label](<\>>)` start with a reference.
            let before_bracket = link.text.end == link.range.end && self.text[link.range.end..].starts_with(['[', '(']);
            if !link.fits(&address) || before_bracket || self.after_bracket(link) {
                return None;
            }
            edits.push((link.text.end..link.range.end, address.clone()));
            known.extend([link.text.start, link.text.end]);
        }
        if !self.labels(&known).contains(label) {
            edits.extend(self.removal(definition).map(|range| (range, String::new())));
        }
        edits.sort_by_key(|e| e.0.start);
        let caret = ide_language::moved(caret, &edits);
        Some((edits, caret))
    }
}

impl Link {
    /// A `|` in a table cell needs a backslash that it does not need elsewhere.
    fn fits(&self, written: &str) -> bool {
        !self.in_table || !written.contains('|')
    }
}

fn slug(text: &str) -> String {
    static OTHER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\p{L}\p{M}\p{N}]+").expect("a valid pattern"));
    let words = OTHER.replace_all(&text.to_lowercase(), "-").into_owned();
    let cut: String = words.trim_start_matches('-').chars().take(MAX_LABEL).collect();
    cut.trim_end_matches('-').to_owned()
}

/// The conversions of the link at `caret`.
pub fn find(text: &str, caret: usize) -> Vec<Intention> {
    // The caret has to be next to brackets: most of a file is never parsed.
    let paragraph =
        text[..caret].rfind("\n\n").unwrap_or(0)..text[caret..].find("\n\n").map_or(text.len(), |i| caret + i);
    if text.len() > MAX_TEXT || !text[paragraph].contains('[') {
        return Vec::new();
    }
    let source = Source::read(text);
    let offers = [
        ("Convert to reference link", source.to_reference(caret)),
        ("Convert to inline link", source.to_inline(caret)),
    ];
    let offer = |(title, found): (&'static str, Option<(Edits, usize)>)| {
        let (edits, caret) = found?;
        Some(Intention { title: title.into(), values: Vec::new(), edits, select: caret..caret, also: None, copy: None })
    };
    offers.into_iter().filter_map(offer).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text after the action with the caret at `¦`; `None` when it is not offered.
    fn run(marked: &str, title: &str) -> Option<String> {
        let caret = marked.find('¦').expect("a caret");
        let text = marked.replacen('¦', "", 1);
        let found = find(&text, caret).into_iter().find(|i| i.title == title)?;
        let mut out = crate::edit::actions::splice(&text, &found.edits);
        out.insert(found.select.start, '¦');
        Some(out)
    }

    fn to_reference(marked: &str) -> Option<String> {
        run(marked, "Convert to reference link")
    }

    fn to_inline(marked: &str) -> Option<String> {
        run(marked, "Convert to inline link").map(|t| t.replace('¦', ""))
    }

    #[test]
    fn an_address_moves_to_a_definition() {
        for (before, after) in [
            (
                "See [the d¦ocs](https://a.io/x \"T\") now.\n\nEnd.\n",
                "See [the docs][¦the-docs] now.\n\nEnd.\n\n[the-docs]: https://a.io/x \"T\"\n",
            ),
            ("[a](¦u)", "[a][¦a]\n\n[a]: u"),
            // Every link with the same address and title.
            (
                "[a](u \"t\") ![i](u \"t\") [b](u) [c](v)\n\n- > [*d*](<u¦> 't')\n",
                "[a][d] ![i](u \"t\") [b](u) [c](v)\n\n- > [*d*][¦d]\n\n[d]: <u> 't'\n",
            ),
            ("[a¦](<x y>) [b](x%20y)", "[a][¦a] [b][a]\n\n[a]: <x y>"),
            // The definition that has them is used; the second one of a label is not in use.
            ("[a¦](u \"t\")\n\n[x]: u\n[y]: u \"t\"\n", "[a][¦y]\n\n[x]: u\n[y]: u \"t\"\n"),
            ("[a¦](u)\n\n[x]: v\n[x]: u", "[a][¦a]\n\n[x]: v\n[x]: u\n[a]: u"),
            (
                "[https://a.io¦](u) [https://a.io](v)",
                "[https://a.io][¦https-a-io] [https://a.io](v)\n\n[https-a-io]: u",
            ),
            ("[`a[]`¦](u)", "[`a[]`][¦a]\n\n[a]: u"),
            ("| a |\n|---|\n| [x¦](u) |\n", "| a |\n|---|\n| [x][¦x] |\n\n[x]: u\n"),
        ] {
            assert_eq!(to_reference(before).as_deref(), Some(after), "{before}");
        }
    }

    #[test]
    fn a_label_is_named_after_the_text_or_the_host_and_is_new() {
        for (link, label) in [
            ("[Hello, **World** `x`](u)", "hello-world-x"),
            ("[Документация](u)", "документация"),
            ("[a very long text of a link here](u)", "a-very-long-text-of-a-li"),
            ("[!!!](https://me@www.a.io:80/p)", "www-a-io"),
            ("[!!!](u)", "ref"),
            ("[\\[1\\]](//a.io)", "a-io"),
        ] {
            let done = to_reference(&format!("¦{link}")).unwrap();
            assert!(done.contains(&format!("[¦{label}]")), "{done}");
        }
        assert_eq!(to_reference("[a¦](u)\n\n[A]: v").as_deref(), Some("[a][¦a-1]\n\n[A]: v\n[a-1]: u"));
        assert_eq!(to_reference("[a¦](u) [a] [z][a-1]").as_deref(), Some("[a][¦a-2] [a] [z][a-1]\n\n[a-2]: u"));
        assert_eq!(to_reference("- [x] [x¦](u)").as_deref(), Some("- [x] [x][¦x-1]\n\n[x-1]: u"));
    }

    #[test]
    fn a_definition_goes_before_an_unclosed_block() {
        for block in ["```\ncode\n", "~~~\n\n[b](c)", "<!-- note\n", "<script>\nx"] {
            let done = to_reference(&format!("[a¦](u)\n\n{block}"));
            assert_eq!(done, Some(format!("[a][¦a]\n\n[a]: u\n\n{block}")));
        }
        assert_eq!(to_reference("[a¦](u)\n```\ncode").as_deref(), Some("[a][¦a]\n\n[a]: u\n\n```\ncode"));
        for block in ["```\ncode\n```\n", "<!-- note -->", "- item\n"] {
            let done = to_reference(&format!("[a¦](u)\n\n{block}"));
            let end = if block.ends_with('\n') { "\n" } else { "" };
            assert_eq!(done, Some(format!("[a][¦a]\n\n{}\n\n[a]: u{end}", block.trim_end())));
        }
    }

    #[test]
    fn what_cannot_be_a_reference_stays() {
        for marked in [
            "te¦xt [a](u)",
            "![a¦](u)",
            "[![a¦](u)](v)",
            "[a¦]()",
            "[¦](u)",
            "[^a¦](u)",
            "[x][y][a¦](u)",
            "<https://a¦.io>",
            "`[a¦](u)`",
            "```md\n[a¦](u)\n```",
            "---\nk: '[a¦](u)'\n---\n",
            "[a¦](u \"one\ntwo\")",
            "| a |\n|---|\n| [x¦](u\\|v) |",
            "[a¦][b]\n\n[b]: u",
        ] {
            assert_eq!(to_reference(marked), None, "{marked}");
        }
    }

    #[test]
    fn a_reference_takes_its_address_back() {
        for (before, after) in [
            (
                "[a¦][Doc  s] [doc s] [doc S][] ![i][doc s] [z]\n\n[doc s]: <u v> \"t\"\n",
                "[a](<u v> \"t\") [doc s](<u v> \"t\") [doc S](<u v> \"t\") ![i](<u v> \"t\") [z]\n",
            ),
            ("![i¦][a]\n\n[a]: u", "![i](u)"),
            ("[a¦]\n\n[a]: u\n\nEnd.\n", "[a](u)\n\nEnd.\n"),
            ("[a¦]\n\n[b]: v\n[a]: u\n[c]: w\n", "[a](u)\n\n[b]: v\n[c]: w\n"),
            ("[a]:\n  u\n  't'\n\n[a¦]", "[a](u 't')"),
            ("# H\n[a]: u\ntext [a¦]", "# H\ntext [a](u)"),
            // One that separates blocks, is in one, or is in use stays.
            ("- [a¦]\n\n[a]: u\n\n- b", "- [a](u)\n\n[a]: u\n\n- b"),
            ("- [a¦]\n\n[a]: u\n\n      code", "- [a](u)\n\n[a]: u\n\n      code"),
            ("[a¦]\n\n> [a]: u\n> text", "[a](u)\n\n> [a]: u\n> text"),
            ("[a]: u\n\n---\n\n[a¦]\n\n---", "[a]: u\n\n---\n\n[a](u)\n\n---"),
            ("[a¦]\n\n[a]: u\n\n[A]: v", "[a](u)\n\n[a]: u\n\n[A]: v"),
            // The parser finds no link in a label over two lines of a quote: its definition stays.
            (
                "[x][long label¦]\n\n> text [long\n> label]\n\n[long label]: u",
                "[x](u)\n\n> text [long\n> label]\n\n[long label]: u",
            ),
        ] {
            assert_eq!(to_inline(before).as_deref(), Some(after), "{before}");
        }
        for marked in [
            "[a¦]",
            "[a¦][b]\n\n[a]: u",
            "[^a¦]\n\n[^a]: u",
            "[a¦](u)\n\n[a]: u",
            "[a¦]\n\n[a]: u 'one\ntwo'",
            "[x][y][a¦]\n\n[a]: u",
            "| a |\n|---|\n| [a¦] |\n\n[a]: u|v",
            "`[a¦]`\n\n[a]: u",
        ] {
            assert_eq!(to_inline(marked), None, "{marked}");
        }
    }
}
