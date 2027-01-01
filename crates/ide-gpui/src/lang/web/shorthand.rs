//! `{ name }` in a JavaScript or TypeScript object literal reads the variable as well as naming the property.
//! TypeScript answers Go to Declaration there with the variable and, when the object's type is inferred from it (Vue's
//! `setup`), with the property itself. The variable is what the caret is on.

use ide_core::{LanguageId, Location, Pos};
use std::ops::Range;
use std::path::Path;

/// The script the offset is in and its language: the whole text, or the `<script>` of a component.
fn script(language: &str, text: &str, offset: usize) -> Option<(&'static str, Range<usize>)> {
    match language {
        "typescript" => Some(("typescript", 0..text.len())),
        "javascript" | "javascriptreact" => Some(("javascriptreact", 0..text.len())),
        "typescriptreact" => Some(("typescriptreact", 0..text.len())),
        "vue" | "svelte" | "astro" | "html" => {
            let open = text.get(..offset)?.rfind("<script")?;
            let from = open + text[open..].find('>')? + 1;
            let to = from + text[from..].find("</script").unwrap_or(text.len() - from);
            (from <= offset && offset <= to).then_some(("typescript", from..to))
        }
        _ => None,
    }
}

/// Whether `offset` is on, or at the end of, a shorthand property.
fn on_property(language: &str, text: &str, offset: usize) -> bool {
    let Some((language, range)) = script(language, text, offset) else { return false };
    let (source, at) = (&text[range.clone()], offset - range.start);
    let found = crate::edit::literals::SYNTAX.with_parsed(&LanguageId::new(language), source, &|| false, |parsed| {
        [Some(at), at.checked_sub(1)].into_iter().flatten().any(|at| {
            let node = parsed.tree.root_node().descendant_for_byte_range(at, at + 1);
            node.is_some_and(|n| n.kind() == "shorthand_property_identifier")
        })
    });
    found.unwrap_or(false)
}

/// Leaves the property at the caret out of `found`, when it is one and there is another target.
pub fn without_itself(found: &mut Vec<Location>, language: &str, path: &Path, text: &str, offset: usize, pos: Pos) {
    let itself = |l: &Location| l.uri.is_none() && &*l.path == path && l.range.start <= pos && pos <= l.range.end;
    let (own, other) = (found.iter().any(itself), found.iter().any(|l| !itself(l)));
    if own && other && on_property(language, text, offset) {
        found.retain(|l| !itself(l));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn on(language: &str, marked: &str) -> bool {
        on_property(language, &marked.replacen('|', "", 1), marked.find('|').unwrap())
    }

    #[test]
    fn a_shorthand_property_is_told_from_the_others() {
        for (language, text) in [
            ("typescript", "define({ setup() {\nconst reset = 1;\nreturn { |reset };\n} });"),
            ("typescript", "f({ a: 1, reset| });"),
            ("javascript", "const x = { re|set };"),
            ("typescriptreact", "const x = <A b={{ re|set }} />;"),
            (
                "vue",
                "<template>{{ reset }}</template>\n<script>\nexport default { setup() { return { re|set } } }\n</script>",
            ),
        ] {
            assert!(on(language, text), "{text}");
        }
        for (language, text) in [
            ("typescript", "f({ re|set: 1 });"),
            ("typescript", "f(re|set);"),
            ("typescript", "const { re|set } = x;"),
            ("vue", "<template>{{ re|set }}</template>\n<script>\nconst a = { reset };\n</script>"),
            ("java", "x = { re|set };"),
        ] {
            assert!(!on(language, text), "{text}");
        }
    }

    #[test]
    fn the_property_itself_is_no_target_beside_its_variable() {
        let text = "const reset = 1;\nf({ reset });";
        let at = |line, col| -> Location {
            let end = Pos::new(line, col + 5);
            Location {
                path: Path::new("/p/a.ts").to_path_buf().into(),
                range: ide_core::Range { start: Pos::new(line, col), end },
                uri: None,
            }
        };
        let run = |mut found: Vec<Location>, text: &str, offset| {
            without_itself(&mut found, "typescript", Path::new("/p/a.ts"), text, offset, Pos::new(1, 5));
            found.iter().map(|l| l.range.start.line).collect::<Vec<_>>()
        };
        assert_eq!(run(vec![at(0, 6), at(1, 4)], text, 22), [0]);
        assert_eq!(run(vec![at(1, 4)], text, 22), [1], "nowhere else to go");
        assert_eq!(run(vec![at(0, 6), at(1, 4)], "const reset = 1;\nf({ reset: 2 });", 22), [0, 1]);
    }
}
