//! Completion in `.editorconfig` (`editorconfig/completion.ts` of the web): `root` above the first section, the
//! properties the IDE applies (`ide_workspace::editorconfig`) inside one, and the values of each after its `=`.

use crate::compose::Item;
use std::ops::Range;
use std::path::Path;

const FLAG: &[&str] = &["true", "false"];

/// The properties the IDE applies, with their usual values.
const PROPERTIES: [(&str, &[&str]); 8] = [
    ("indent_style", &["space", "tab"]),
    ("indent_size", &["2", "4", "8", "tab"]),
    ("tab_width", &["2", "4", "8"]),
    ("end_of_line", &["lf", "crlf", "cr"]),
    (
        "charset",
        &[
            "utf-8",
            "utf-8-bom",
            "latin1",
            "utf-16le",
            "utf-16be",
            "gbk",
            "gb18030",
            "big5",
            "shift_jis",
            "euc-kr",
            "windows-1252",
            "iso-8859-1",
            "iso-8859-15",
            "koi8-r",
        ],
    ),
    ("trim_trailing_whitespace", FLAG),
    ("insert_final_newline", FLAG),
    ("max_line_length", &["off"]),
];

pub fn applies(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == ".editorconfig")
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-')
}

fn is_section(line: &str) -> bool {
    line.trim().starts_with('[') && line.trim().ends_with(']')
}

fn key_of(line: &str) -> Option<String> {
    let (key, _) = line.split_once(['=', ':'])?;
    let key = key.trim();
    (!key.is_empty() && key.chars().all(is_word)).then(|| key.to_lowercase())
}

/// What completes at byte `offset`, and the byte range it replaces: the whole word there.
pub fn complete(text: &str, offset: usize) -> Option<(Range<usize>, Vec<Item>)> {
    let start = text.get(..offset)?.rfind('\n').map_or(0, |i| i + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    let (before, after) = (&text[start..offset], &text[offset..end]);
    let word = offset - (before.len() - before.trim_end_matches(is_word).len());
    let range = word..offset + (after.len() - after.trim_start_matches(is_word).len());
    let lead = text[start..word].trim();

    let above: Vec<&str> = text[..start].lines().rev().take_while(|l| !is_section(l)).collect();
    let in_section = text[..start].lines().any(is_section);
    let item = |label: &str, insert: String| Item { label: label.to_owned(), insert, detail: "" };
    if lead.is_empty() {
        let below = text[end..].lines().skip(1).take_while(|l| !is_section(l));
        let set: Vec<String> = above.into_iter().chain(below).filter_map(key_of).collect();
        let names: Vec<&str> =
            if in_section { PROPERTIES.iter().map(|(name, _)| *name).collect() } else { vec!["root"] };
        // After a name with nothing behind it goes the separator.
        let bare = text[range.end..end].trim().is_empty();
        let insert = |name: &str| if bare { format!("{name} = ") } else { name.to_owned() };
        let left = names.into_iter().filter(|n| !set.iter().any(|s| s == n));
        let items: Vec<Item> = left.map(|n| item(n, insert(n))).collect();
        let range = range.start..if bare { end } else { range.end };
        return (!items.is_empty()).then_some((range, items));
    }
    let key = lead.strip_suffix(['=', ':'])?.trim_end();
    if key.is_empty() || !key.chars().all(is_word) {
        return None;
    }
    let mut values = match in_section {
        true => PROPERTIES.iter().find(|(name, _)| key.eq_ignore_ascii_case(name))?.1.to_vec(),
        false if key.eq_ignore_ascii_case("root") => FLAG.to_vec(),
        false => return None,
    };
    if in_section {
        values.push("unset");
    }
    // A value typed in full needs no list: Enter goes on to the next line.
    let typed = &text[word..offset];
    if values.iter().any(|v| v.eq_ignore_ascii_case(typed)) {
        return None;
    }
    Some((range, values.into_iter().map(|v| item(v, v.to_owned())).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The labels offered at `|` and the text after taking the first that starts with what is typed.
    fn at(marked: &str) -> (Vec<String>, String) {
        let offset = marked.find('|').unwrap();
        let text = marked.replacen('|', "", 1);
        let Some((range, items)) = complete(&text, offset) else { return (Vec::new(), text) };
        let typed = &text[range.start..offset];
        let first = items.iter().find(|i| i.label.starts_with(typed)).map_or("", |i| &i.insert);
        let done = format!("{}{first}{}", &text[..range.start], &text[range.end..]);
        (items.into_iter().map(|i| i.label).collect(), done)
    }

    #[test]
    fn names_are_those_the_section_lacks() {
        assert_eq!(at("|"), (vec!["root".into()], "root = ".into()));
        let (names, done) = at("root = true\n[*]\nindent_style = tab\nend|\ncharset = utf-8\n[*.md]\ntab_width = 2\n");
        assert_eq!(
            names,
            [
                "indent_size",
                "tab_width",
                "end_of_line",
                "trim_trailing_whitespace",
                "insert_final_newline",
                "max_line_length"
            ]
        );
        assert!(done.contains("\nend_of_line = \ncharset"), "{done}");
        assert_eq!(at("[*]\nend|_x = lf").1, "[*]\nend_of_line = lf");
        assert!(at("root = true\n|\n").0.is_empty());
    }

    #[test]
    fn values_belong_to_their_property() {
        assert_eq!(
            at("[*]\nindent_style = |"),
            (vec!["space".into(), "tab".into(), "unset".into()], "[*]\nindent_style = space".into())
        );
        assert_eq!(at("[*]\ncharset=utf-8-|").1, "[*]\ncharset=utf-8-bom");
        assert_eq!(at("root = t|").1, "root = true");
        for none in ["[*]\nindent_style = tab|", "[*]\nother = |", "indent_style = |", "# in|", "[*|]"] {
            assert!(at(none).0.is_empty(), "{none}");
        }
    }

    /// Every charset offered is one the IDE reads.
    #[test]
    fn the_offered_values_apply() {
        let dir = tempfile::tempdir().unwrap();
        let read = ide_workspace::editorconfig::EditorConfig::new();
        for charset in PROPERTIES[4].1 {
            read.clear();
            std::fs::write(dir.path().join(".editorconfig"), format!("root = true\n[*]\ncharset = {charset}\n"))
                .unwrap();
            let props = read.resolve(&dir.path().join("a.txt")).unwrap();
            assert_eq!(props.charset.as_deref(), Some(*charset));
        }
    }
}
