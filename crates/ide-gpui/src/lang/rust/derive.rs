//! Rust derives as code actions of the editor's own: on the line of a `struct`, `enum` or `union` (or its
//! attributes), Generate offers each common trait it does not derive yet and Alt+Enter offers `Debug`. Choosing
//! one adds it to the item's `#[derive(…)]`, or puts that attribute above the item's other attributes; traits it
//! needs come along (`Copy` brings `Clone`, `Eq` `PartialEq`, `Ord` `PartialOrd` and `Eq`).

use gpui_kit::component::input::EditorState;
use gpui_kit::{App, Entity, EntityInputHandler as _, Window};

/// The traits Generate offers, in this order, each with the ones it needs.
const TRAITS: [(&str, &[&str]); 9] = [
    ("Debug", &[]),
    ("Clone", &[]),
    ("Copy", &["Clone"]),
    ("PartialEq", &[]),
    ("Eq", &["PartialEq"]),
    ("Hash", &[]),
    ("Default", &[]),
    ("PartialOrd", &["PartialEq"]),
    ("Ord", &["PartialOrd", "Eq", "PartialEq"]),
];

/// Adding the derive of one trait: replace `from..to` (UTF-16 offsets) of the text, which reads `old`, with `new`.
#[derive(Clone, Debug, PartialEq)]
pub struct Derive {
    pub name: &'static str,
    pub from: usize,
    pub to: usize,
    pub old: String,
    pub new: String,
}

pub fn title(name: &str) -> String {
    format!("Derive `{name}`")
}

fn item_keyword(line: &str) -> bool {
    let mut rest = line.trim_start();
    if let Some(r) = rest.strip_prefix("pub") {
        rest = r.trim_start();
        if rest.starts_with('(') {
            let Some(close) = rest.find(')') else { return false };
            rest = rest[close + 1..].trim_start();
        }
    }
    ["struct", "enum", "union"].iter().any(|k| rest.strip_prefix(k).is_some_and(|r| r.starts_with(char::is_whitespace)))
}

fn doc(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("///") || t.starts_with("//!")
}

/// The traits a `#[derive(…)]` attribute (possibly over several lines) names, by their last path segment, and the
/// byte offset after the last of them.
fn derived(attr: &str) -> Option<(usize, Vec<String>)> {
    let t = attr.trim_start();
    let inner = t.strip_prefix("#[derive(")?;
    let close = inner.rfind(")]")?;
    let names = inner[..close]
        .split(',')
        .map(|n| n.trim().rsplit("::").next().unwrap_or_default().to_owned())
        .filter(|n| !n.is_empty())
        .collect();
    let list = inner[..close].trim_end().trim_end_matches(',').trim_end();
    let at = attr.len() - t.len() + "#[derive(".len() + list.len();
    Some((at, names))
}

fn utf16(text: &str, byte: usize) -> usize {
    text[..byte].encode_utf16().count()
}

/// The derives worth offering at byte offset `caret`: none unless the caret's line is a `struct`, `enum` or
/// `union` line or one of the attribute and doc lines just above it.
pub fn derives_at(text: &str, caret: usize) -> Vec<Derive> {
    let starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
    let line_of = |n: usize| {
        let end = starts.get(n + 1).map_or(text.len(), |s| s - 1);
        &text[starts[n]..end]
    };
    let caret_line = starts.partition_point(|s| *s <= caret.min(text.len())) - 1;
    // The line an attribute starts on, for each line of an attribute that spans several.
    let mut owner: Vec<Option<usize>> = Vec::with_capacity(starts.len());
    let mut open = None::<(usize, i32)>;
    for n in 0..starts.len() {
        let line = line_of(n);
        if open.is_none() && line.trim_start().starts_with("#[") {
            open = Some((n, 0));
        }
        owner.push(open.map(|(at, _)| at));
        if let Some((at, depth)) = open {
            let depth = depth + line.matches('[').count() as i32 - line.matches(']').count() as i32;
            open = (depth > 0).then_some((at, depth));
        }
    }
    let attribute_or_doc = |n: usize| owner[n].is_some() || doc(line_of(n));
    let mut item = caret_line;
    while !item_keyword(line_of(item)) {
        if !attribute_or_doc(item) || item + 1 >= starts.len() || item > caret_line + 20 {
            return Vec::new();
        }
        item += 1;
    }
    let mut first = item;
    while first > 0 && attribute_or_doc(first - 1) {
        first -= 1;
    }
    let attrs: Vec<usize> = (first..item).filter(|n| owner[*n] == Some(*n)).collect();
    let attr_text = |n: usize| {
        let last = (n..item).take_while(|m| owner[*m] == Some(n)).last().unwrap_or(n);
        &text[starts[n]..starts.get(last + 1).map_or(text.len(), |s| s - 1)]
    };
    // Traits of every derive attribute count; a new one joins the first attribute.
    let derives: Vec<(usize, (usize, Vec<String>))> =
        attrs.iter().filter_map(|n| derived(attr_text(*n)).map(|d| (*n, d))).collect();
    let have: Vec<String> = derives.iter().flat_map(|(_, (_, names))| names.iter().cloned()).collect();
    let existing = derives.into_iter().next();
    TRAITS
        .iter()
        .filter(|(name, _)| !have.iter().any(|h| h == name))
        .map(|(name, needs)| {
            let mut add: Vec<&str> = needs.iter().rev().copied().filter(|n| !have.iter().any(|h| h == n)).collect();
            add.push(name);
            let add = add.join(", ");
            match &existing {
                Some((n, (at, names))) => {
                    let at = starts[*n] + at;
                    let new = if names.is_empty() { add } else { format!(", {add}") };
                    Derive { name, from: utf16(text, at), to: utf16(text, at), old: String::new(), new }
                }
                None => {
                    let line = attrs.first().copied().unwrap_or(item);
                    let indent: String = line_of(line).chars().take_while(|c| c.is_whitespace()).collect();
                    let at = utf16(text, starts[line]);
                    Derive { name, from: at, to: at, old: String::new(), new: format!("{indent}#[derive({add})]\n") }
                }
            }
        })
        .collect()
}

/// Applies `d` when the text still reads as it did.
pub fn apply(d: &Derive, state: &Entity<EditorState>, window: &mut Window, cx: &mut App) {
    state.update(cx, |s, cx| {
        let text = s.text().to_string();
        let byte = |units: usize| {
            let mut seen = 0;
            text.char_indices()
                .find(|(_, c)| {
                    let at = seen >= units;
                    seen += c.len_utf16();
                    at
                })
                .map_or(text.len(), |(i, _)| i)
        };
        if text.get(byte(d.from)..byte(d.to)) != Some(d.old.as_str()) {
            return;
        }
        s.replace_text_in_range(Some(d.from..d.to), &d.new, window, cx);
    });
}

#[cfg(test)]
mod tests {
    use super::{Derive, derives_at};

    fn applied(text: &str, d: &Derive) -> String {
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut out = String::from_utf16(&units[..d.from]).unwrap();
        out.push_str(&d.new);
        out.push_str(&String::from_utf16(&units[d.to..]).unwrap());
        out
    }

    fn with(text: &str, caret: &str, name: &str) -> String {
        let at = text.find(caret).unwrap();
        let found = derives_at(text, at);
        let d = found.iter().find(|d| d.name == name).unwrap_or_else(|| panic!("{name} in {found:?}"));
        applied(text, d)
    }

    #[test]
    fn a_struct_without_derives_gets_the_attribute_above_it() {
        let text = "/// A point.\npub struct Point {\n    x: i32,\n}\n";
        assert_eq!(
            with(text, "Point", "Clone"),
            "/// A point.\n#[derive(Clone)]\npub struct Point {\n    x: i32,\n}\n"
        );
        let names: Vec<_> = derives_at(text, text.find("Point").unwrap()).iter().map(|d| d.name).collect();
        assert_eq!(names, ["Debug", "Clone", "Copy", "PartialEq", "Eq", "Hash", "Default", "PartialOrd", "Ord"]);
    }

    #[test]
    fn an_existing_derive_grows_and_what_a_trait_needs_comes_along() {
        let text = "mod m {\n    #[derive(Debug)]\n    #[serde(rename = \"p\")]\n    pub(crate) enum E { A }\n}\n";
        assert_eq!(
            with(text, "enum", "Copy"),
            "mod m {\n    #[derive(Debug, Clone, Copy)]\n    #[serde(rename = \"p\")]\n    pub(crate) enum E { A }\n}\n"
        );
        assert_eq!(
            with(text, "#[serde", "Ord"),
            concat!(
                "mod m {\n    #[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]\n",
                "    #[serde(rename = \"p\")]\n    pub(crate) enum E { A }\n}\n"
            )
        );
        let names: Vec<_> = derives_at(text, text.find("enum").unwrap()).iter().map(|d| d.name).collect();
        assert!(!names.contains(&"Debug"));
    }

    #[test]
    fn a_new_derive_goes_above_helper_attributes() {
        let text = "#[serde(default)]\nstruct S;\n";
        assert_eq!(with(text, "struct", "Default"), "#[derive(Default)]\n#[serde(default)]\nstruct S;\n");
    }

    #[test]
    fn a_derive_over_several_lines_or_with_a_trailing_comma_grows_in_place() {
        let text = "#[derive(\n    Debug,\n    Clone,\n)]\nstruct S;\n#[derive(Debug, Clone,)]\nstruct T;\n";
        assert_eq!(
            with(text, "struct S", "Copy"),
            "#[derive(\n    Debug,\n    Clone, Copy,\n)]\nstruct S;\n#[derive(Debug, Clone,)]\nstruct T;\n"
        );
        assert!(!derives_at(text, text.find("struct S").unwrap()).iter().any(|d| d.name == "Debug"));
        assert!(with(text, "struct T", "Copy").contains("#[derive(Debug, Clone, Copy,)]"));
    }

    #[test]
    fn traits_of_every_derive_attribute_count() {
        let text = "#[derive(Debug)]\n#[derive(Clone)]\nstruct P;\n";
        assert_eq!(with(text, "struct", "Copy"), "#[derive(Debug, Copy)]\n#[derive(Clone)]\nstruct P;\n");
        let names: Vec<_> = derives_at(text, text.find("struct").unwrap()).iter().map(|d| d.name).collect();
        assert!(!names.contains(&"Debug") && !names.contains(&"Clone"), "{names:?}");
    }

    #[test]
    fn nothing_away_from_an_item_line() {
        let text = "struct S {\n    x: i32,\n}\nfn main() {}\n";
        assert!(derives_at(text, text.find("x:").unwrap()).is_empty());
        assert!(derives_at(text, text.find("main").unwrap()).is_empty());
        assert!(derives_at("// struct S\n", 3).is_empty());
    }
}
