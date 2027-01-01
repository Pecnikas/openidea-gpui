//! Enter in a Go file where gofmt indents by more than the bracket at the end of the line: inside a list that goes on
//! (`query(ctx,`), before the first `case` of a `switch` and after a `case`.

use crate::edit::actions::line_start;
use crate::edit::actions::{Out, Sel};
use crate::edit::editor::DocView;
use crate::edit::literals::literal_at;
use gpui_kit::{Context, Window};
use regex::Regex;
use std::sync::LazyLock;

static SWITCH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(?:\w+:\s*)?(?:switch|select)\b[^{]*\{$").expect("a valid pattern"));
static CASE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:case\b.*|default\s*):$").expect("a valid pattern"));

/// Whether `line` leaves a bracket open before its end.
fn leaves_open(line: &str) -> bool {
    let bytes = line.as_bytes();
    let (mut open, mut i) = (0usize, 0);
    while i < bytes.len() {
        match bytes[i] {
            quote @ (b'"' | b'\'' | b'`') => {
                i += 1;
                while i < bytes.len() && bytes[i] != quote {
                    i += if bytes[i] == b'\\' && quote != b'`' { 2 } else { 1 };
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => break,
            b'(' | b'[' | b'{' => open += 1,
            b')' | b']' | b'}' => open = open.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    open > 0
}

/// The line break at `caret`; `None` leaves it to the editor.
fn enter(text: &str, caret: usize, unit: &str) -> Option<Out> {
    let start = line_start(text, caret);
    let line = text[start..caret].trim_end();
    let indent = &line[..line.len() - line.trim_start().len()];
    let after = text[caret..].split('\n').next().unwrap_or("").trim();
    let switch = SWITCH.is_match(line) && matches!(after, "" | "}");
    let deeper = line.ends_with(',') && leaves_open(line) || CASE.is_match(line) && after.is_empty();
    if !switch && !deeper {
        return None;
    }
    let inert =
        crate::edit::typing::smartkeys::parsed("go", text, |root| literal_at(root, caret.checked_sub(1)?).map(|_| ()));
    if inert.is_some() {
        return None;
    }
    let inner = if switch { format!("\n{indent}") } else { format!("\n{indent}{unit}") };
    let end = if switch && after == "}" { format!("\n{indent}") } else { String::new() };
    let blank = text[caret..].len() - text[caret..].trim_start_matches([' ', '\t']).len();
    let from = start + line.len();
    let to = Sel::caret(from + inner.len());
    Some(Out { edits: vec![(from..caret + blank, format!("{inner}{end}"))], sels: vec![to] })
}

pub(crate) fn enter_key(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) -> bool {
    if view.read_only || view.language != "go" || view.snippet.is_some() {
        return false;
    }
    if !crate::edit::actions::smart(view, |s| s.editor.smart_keys.smart_indent) {
        return false;
    }
    let (text, caret) = {
        let s = view.state.read(cx);
        let sels = crate::edit::actions::selections(s);
        if s.completion_menu_state().open || sels.len() != 1 || sels[0].anchor != sels[0].head {
            return false;
        }
        (s.text().to_string(), sels[0].head)
    };
    let Some(out) = enter(&text, caret, &view.indent.unit()) else { return false };
    view.state.update(cx, |s, cx| crate::edit::actions::apply(s, out, window, cx));
    true
}

#[cfg(test)]
mod tests {
    use super::enter;
    use core::prelude::v1::test;

    fn after(body: &str) -> Option<String> {
        let marked = format!("package p\n\n{body}\n");
        let caret = marked.find('|').unwrap();
        let text = marked.replacen('|', "", 1);
        let out = enter(&text, caret, "\t")?;
        let mut text = crate::edit::actions::splice(&text, &out.edits);
        text.insert(out.sels[0].head, '|');
        Some(text["package p\n\n".len()..text.len() - 1].to_owned())
    }

    #[test]
    fn enter_indents_as_gofmt_does() {
        for (body, want) in [
            ("func f() {\n\tquery(ctx,|)\n}", "func f() {\n\tquery(ctx,\n\t\t|)\n}"),
            ("func f() {\n\tu := User{Name: \"a)\", |}\n}", "func f() {\n\tu := User{Name: \"a)\",\n\t\t|}\n}"),
            ("func f(a int,|) {\n}", "func f(a int,\n\t|) {\n}"),
            ("func f() {\n\tswitch x {|\n\t}\n}", "func f() {\n\tswitch x {\n\t|\n\t}\n}"),
            ("func f() {\n\tselect {|}\n}", "func f() {\n\tselect {\n\t|\n\t}\n}"),
            (
                "func f() {\n\tswitch x {\n\tcase \"a\":|\n\t}\n}",
                "func f() {\n\tswitch x {\n\tcase \"a\":\n\t\t|\n\t}\n}",
            ),
            ("func f() {\n\tswitch {\n\tdefault:|\n\t}\n}", "func f() {\n\tswitch {\n\tdefault:\n\t\t|\n\t}\n}"),
        ] {
            assert_eq!(after(body).as_deref(), Some(want), "{body}");
        }
        for body in [
            "func f() {\n\tfor range t.C {|\n\t}\n}",
            "func f() {\n\tquery(\n\t\ta,|\n\t)\n}",
            "func f() {\n\tx := `case a:|`\n}",
            "func f() {\n\ta, b := 1, 2|\n}",
            "// query(ctx,|",
        ] {
            assert_eq!(after(body), None, "{body}");
        }
    }
}
