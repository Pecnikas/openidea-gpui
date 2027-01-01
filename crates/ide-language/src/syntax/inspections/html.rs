//! JetBrains' inspections for the tags of HTML files.

use super::{Finding, fixed};
use crate::syntax::intentions::Ask;
use crate::syntax::markup::is_void;
use crate::syntax::python::intentions::{indent_at, line_end, line_start};
use crate::syntax::rewrites::{all_children, ancestors, child_of_kind, is_blank};
use tree_sitter::Node;

/// Goes through every node of the file.
fn walk<'t>(ask: &Ask<'t>, visit: &mut dyn FnMut(Node<'t>)) {
    let mut stack: Vec<Node> = ask.tree.map(|t| t.root_node()).into_iter().collect();
    while let Some(node) = stack.pop() {
        visit(node);
        stack.extend(all_children(node));
    }
}

/// The start tag of an element, its name in lower case, and the `>` or `/>` it ends with.
fn tag<'t>(element: Node<'t>, text: &str) -> Option<(Node<'t>, Node<'t>, String, Node<'t>)> {
    let tag = element.child(0).filter(|n| matches!(n.kind(), "start_tag" | "self_closing_tag"))?;
    let name = child_of_kind(tag, "tag_name")?;
    let end = all_children(tag).pop().filter(|n| matches!(n.kind(), ">" | "/>") && !n.is_missing())?;
    Some((tag, name, text[name.byte_range()].to_lowercase(), end))
}

fn in_foreign_content(node: Node, text: &str) -> bool {
    ancestors(node).skip(1).filter_map(|n| tag(n, text)).any(|(_, _, name, _)| matches!(&*name, "svg" | "math"))
}

/// An `img`, `area`, `applet` or `input type="image"` without `alt`.
pub(super) fn required_alt(ask: &Ask, out: &mut Vec<Finding>) {
    walk(ask, &mut |element| {
        let Some((tag, name, tag_name, end)) = tag(element, ask.text) else { return };
        if !matches!(&*tag_name, "area" | "img" | "applet" | "input") {
            return;
        }
        let mut quote = None;
        let mut image = false;
        for attribute in all_children(tag).into_iter().filter(|n| n.kind() == "attribute") {
            let Some(name) = child_of_kind(attribute, "attribute_name") else { continue };
            let quoted = child_of_kind(attribute, "quoted_attribute_value").map(|v| &ask.text[v.byte_range()]);
            let bare = child_of_kind(attribute, "attribute_value").map(|v| &ask.text[v.byte_range()]);
            quote = quote.or(quoted.and_then(|q| q.chars().next()));
            match &*ask.text[name.byte_range()].to_lowercase() {
                "alt" => return,
                "type" => {
                    let value = quoted.or(bare).unwrap_or_default().trim_matches(['"', '\'']);
                    image = value.eq_ignore_ascii_case("image");
                }
                _ => {}
            }
        }
        if tag_name == "input" && !image {
            return;
        }
        let quote = quote.unwrap_or('"');
        let space = if ask.text[..end.start_byte()].ends_with([' ', '\t']) { "" } else { " " };
        let insert = format!("{space}alt={quote}{quote}");
        let caret = end.start_byte() + insert.len() - 1;
        let edits = vec![(end.start_byte()..end.start_byte(), insert)];
        out.push(Finding {
            producer: "html-required-alt-attribute",
            range: name.byte_range(),
            reach: tag.byte_range(),
            message: "Missing required 'alt' attribute".into(),
            values: Vec::new(),
            fixes: fixed("Insert required attribute 'alt'", edits, caret),
        });
    });
}

/// Whether `node` is the void element `name`, or an element without an end tag that ends in one.
fn ends_with_void(node: Node, name: &str, text: &str) -> bool {
    if node.kind() != "element" {
        return false;
    }
    let Some((_, _, own, _)) = tag(node, text) else { return false };
    if own == name {
        return true;
    }
    let last = all_children(node).pop();
    last.is_some_and(|last| ends_with_void(last, name, text))
}

/// `</br>` behind `<br>`.
pub(super) fn extra_closing_tag(ask: &Ask, out: &mut Vec<Finding>) {
    walk(ask, &mut |node| {
        // The grammar cannot read the end tag behind a `<br/>`.
        if !matches!(node.kind(), "erroneous_end_tag" | "end_tag" | "ERROR") {
            return;
        }
        let code = &ask.text[node.start_byte()..];
        let Some((name, _)) = code.strip_prefix("</").and_then(|c| c.split_once('>')) else { return };
        let range = node.start_byte()..node.start_byte() + name.len() + 3;
        let name = name.trim_end().to_lowercase();
        let Some(before) = node.prev_sibling().filter(|_| is_void(&name)) else { return };
        let blank = ask.text[before.end_byte()..node.start_byte()].trim().is_empty();
        // That of `<br></br>` is in the element.
        let own = before.kind() == "start_tag" && node.parent().is_some_and(|p| ends_with_void(p, &name, ask.text));
        let follows = own || ends_with_void(before, &name, ask.text);
        if !blank || !follows || in_foreign_content(node, ask.text) {
            return;
        }
        out.push(Finding {
            producer: "html-extra-closing-tag",
            reach: range.clone(),
            message: "Closing tag is redundant".into(),
            values: Vec::new(),
            fixes: fixed("Remove extra closing tag", vec![(range.clone(), String::new())], range.start),
            range,
        });
    });
}

/// A `<head>` without a `<title>` right in it.
pub(super) fn required_title(ask: &Ask, out: &mut Vec<Finding>) {
    let text = ask.text;
    walk(ask, &mut |element| {
        let Some((tag_node, name, tag_name, end)) = tag(element, text) else { return };
        if tag_name != "head" {
            return;
        }
        let is_title = |n: &Node| tag(*n, text).is_some_and(|(_, _, name, _)| name == "title");
        let alone = tag_node.kind() == "self_closing_tag";
        // A browser ignores the slash: what follows is in the head.
        let follows =
            alone && std::iter::successors(element.next_sibling(), |n| n.next_sibling()).any(|n| is_title(&n));
        if follows || all_children(element).iter().any(is_title) {
            return;
        }
        let title = "<title></title>";
        let inside = "<title>".len();
        let fixes = if alone {
            let open = &text[line_start(text, end.start_byte())..end.start_byte()];
            let spaces = if is_blank(open) { 0 } else { open.len() - open.trim_end().len() };
            let from = end.start_byte() - spaces;
            fixed("Add 'title'", vec![(from..end.end_byte(), format!(">{title}</head>"))], from + 1 + inside)
        } else if let Some(close) = child_of_kind(element, "end_tag").filter(|c| !c.has_error()) {
            let start = line_start(text, close.start_byte());
            let own_line = is_blank(&text[start..close.start_byte()])
                && is_blank(text[close.end_byte()..line_end(text, close.end_byte())].trim_end_matches('\r'));
            if own_line {
                let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
                let indent = format!("{}{}", indent_at(text, element.start_byte()), ask.style.unit);
                let caret = start + indent.len() + inside;
                fixed("Add 'title'", vec![(start..start, format!("{indent}{title}{eol}"))], caret)
            } else {
                let at = close.start_byte();
                fixed("Add 'title'", vec![(at..at, title.to_owned())], at + inside)
            }
        } else {
            Vec::new()
        };
        out.push(Finding {
            producer: "html-required-title-element",
            range: name.byte_range(),
            reach: element.byte_range(),
            message: "Missing required 'title' element".into(),
            values: Vec::new(),
            fixes,
        });
    });
}

/// `<div/>`: browsers ignore the slash, so what follows is in the `div`.
pub(super) fn empty_self_closing(ask: &Ask, out: &mut Vec<Finding>) {
    let text = ask.text;
    walk(ask, &mut |element| {
        // The grammar takes no slash in a `<script/>`, and sees an error in it or in what follows it.
        let start = element.child(0).filter(|n| matches!(n.kind(), "start_tag" | "self_closing_tag"));
        let Some(node) = start.or(Some(element).filter(Node::is_error)) else { return };
        let Some(written) = child_of_kind(node, "tag_name").map(|n| &text[n.byte_range()]) else { return };
        let parts = all_children(node).into_iter();
        let mut parts = parts.flat_map(|n| if n.is_error() { all_children(n) } else { vec![n] });
        let Some(end) = parts.find(|n| matches!(n.kind(), ">" | "/>")).filter(|n| n.kind() == "/>") else { return };
        let name = written.to_lowercase();
        let other = is_void(&name) || matches!(&*name, "svg" | "math") || name.contains(['-', ':']);
        if other || in_foreign_content(element, text) {
            return;
        }
        // `<div/>text</div>` has its end tag.
        let closed = std::iter::successors(element.next_sibling(), |n| n.next_sibling()).any(|n| {
            let end = text[n.byte_range()].strip_prefix("</").and_then(|c| c.get(..name.len()));
            end.is_some_and(|n| n.eq_ignore_ascii_case(&name))
        });
        if closed {
            return;
        }
        let open = &text[line_start(text, end.start_byte())..end.start_byte()];
        let spaces = if is_blank(open) { 0 } else { open.len() - open.trim_end().len() };
        let from = end.start_byte() - spaces;
        out.push(Finding {
            producer: "html-empty-self-closing-tag",
            range: node.start_byte()..end.end_byte(),
            reach: node.start_byte()..end.end_byte(),
            message: "Empty tag doesn't work in some browsers".into(),
            values: Vec::new(),
            fixes: fixed("Expand tag", vec![(from..end.end_byte(), format!("></{written}>"))], from + 1),
        });
    });
}

#[cfg(test)]
mod tests {
    use super::super::testing::{check, fixes};

    fn fixed(producer: &str, html: &str) -> Vec<String> {
        check("html", producer, html).into_iter().map(|(_, _, after)| after.unwrap_or("no fix".into())).collect()
    }

    #[test]
    fn pictures_need_alternative_text() {
        let producer = "html-required-alt-attribute";
        assert_eq!(fixed(producer, "<img src='a.png'>"), ["<img src='a.png' alt='|'>"]);
        assert_eq!(fixed(producer, "<IMG src=a.png />"), ["<IMG src=a.png alt=\"|\"/>"]);
        assert_eq!(fixed(producer, "<input type=\"Image\">"), ["<input type=\"Image\" alt=\"|\">"]);
        let map = "<map><area href=\"#\"><area alt></map>";
        assert_eq!(fixed(producer, map), ["<map><area href=\"#\" alt=\"|\"><area alt></map>"]);
        assert_eq!(check("html", producer, "<p><img></p>")[0].1, "img");
        for kept in ["<img ALT=''>", "<input>", "<input type=text>", "<my-img>", "<!-- <img> -->", "<img src='a'"] {
            assert!(fixed(producer, kept).is_empty(), "{kept}");
        }
    }

    #[test]
    fn void_elements_have_no_closing_tag() {
        let producer = "html-extra-closing-tag";
        assert_eq!(fixed(producer, "<p>a<br></br>b</p>"), ["<p>a<br>|b</p>"]);
        assert_eq!(fixed(producer, "<img src=a>\n  </IMG>\n"), ["<img src=a>\n  |\n"]);
        assert_eq!(fixed(producer, "<hr/></hr>"), ["<hr/>|"]);
        for kept in [
            "a</br>",
            "<br>a</br>",
            "<br><!-- c --></br>",
            "<br><p></p></br>",
            "<div></div></div>",
            "<br></hr>",
            "<br></br",
        ] {
            assert!(fixed(producer, kept).is_empty(), "{kept}");
        }
    }

    #[test]
    fn a_head_needs_a_title() {
        let producer = "html-required-title-element";
        assert_eq!(
            fixed(producer, "<html>\n  <head>\n    <meta charset=utf-8>\n  </head>\n</html>\n"),
            ["<html>\n  <head>\n    <meta charset=utf-8>\n    <title>|</title>\n  </head>\n</html>\n"]
        );
        assert_eq!(fixed(producer, "<head>\r\n</head>\r\n"), ["<head>\r\n  <title>|</title>\r\n</head>\r\n"]);
        assert_eq!(fixed(producer, "<HEAD></HEAD>"), ["<HEAD><title>|</title></HEAD>"]);
        assert_eq!(fixed(producer, "<head />"), ["<head><title>|</title></head>"]);
        assert_eq!(fixed(producer, "<html><head><meta charset=utf-8>"), ["no fix"]);
        for kept in ["<head><TITLE>a</TITLE></head>", "<header></header>", "<my-head></my-head>", "<p>head</p>"] {
            assert!(fixed(producer, kept).is_empty(), "{kept}");
        }
    }

    #[test]
    fn a_slash_does_not_close_an_element() {
        let producer = "html-empty-self-closing-tag";
        assert_eq!(fixes("html", producer, "<Div id=a />b"), ["<Div id=a></Div>b"]);
        assert_eq!(fixed(producer, "<script src='a.js'/>"), ["<script src='a.js'>|</script>"]);
        let page = "<p>a</p><script src='a.js'/><p>x</p><script>b</script>";
        assert_eq!(fixed(producer, page), ["<p>a</p><script src='a.js'>|</script><p>x</p><script>b</script>"]);
        assert_eq!(fixed(producer, "<iframe\n  src='a'\n/>"), ["<iframe\n  src='a'\n>|</iframe>"]);
        for kept in
            ["<br/>", "<my-a/>", "<a:b/>", "<svg><path d=''/></svg>", "<svg/>", "<div/>text</div>", "<div></div>"]
        {
            assert!(fixed(producer, kept).is_empty(), "{kept}");
        }
    }
}
