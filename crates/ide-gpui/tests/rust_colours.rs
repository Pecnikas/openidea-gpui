//! The colours of a Rust file before and after a real rust-analyzer has answered: what the grammar already shows keeps
//! its colour, so nothing blinks when the semantic tokens come.

mod common;

use gpui_kit::component::highlighter::SyntaxHighlighter;
use gpui_kit::{Hsla, TestAppContext};
use ide_gpui::theme::Setting;
use std::collections::BTreeMap;

const SOURCE: &str = include_str!("fixtures/rust_roles.rs");

/// What takes the declarations, line by line: links in documentation and the variables of its examples, imported
/// traits, type and constant parameters where they are used, a variable that
/// holds a closure where it is called, and a static where it is used.
const ONLY_THE_SERVER_KNOWS: &[(usize, &str)] = &[
    (1, "[`Shape`]"),
    (1, "[Vec]"),
    (5, "Debug"),
    (5, "Display"),
    (7, "[`Shape::area`]"),
    (12, "s"),
    (12, "="),
    (19, "T"),
    (19, "N"),
    (37, "T"),
    (37, "N"),
    (86, "add(sum,"),
    (87, "COUNTER"),
];

/// The pieces of one colour in every word: the line, the offset and the text.
fn words(colour: impl Fn(usize) -> Option<Hsla>) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut start = 0;
    for (row, line) in SOURCE.split_inclusive('\n').enumerate() {
        let mut word: Option<(usize, usize)> = None;
        for (at, c) in line.char_indices().chain([(line.len(), ' ')]) {
            let same = word.is_some_and(|(_, to)| colour(start + to) == colour(start + at));
            if (c.is_whitespace() || !same)
                && let Some((from, _)) = word.take()
            {
                out.push((row + 1, start + from, line[from..at].to_owned()));
            }
            if !c.is_whitespace() {
                word = Some((word.map_or(at, |w| w.0), at));
            }
        }
        start += line.len();
    }
    out
}

#[gpui_kit::test]
fn nothing_changes_its_colour_when_rust_analyzer_answers(cx: &mut TestAppContext) {
    let on_path = std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join("rust-analyzer").is_file()));
    if !on_path {
        return common::skipped("rust-analyzer is not on PATH");
    }
    let manifest: &[u8] =
        b"[package]\nname = \"roles\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\nextra = []\n[workspace]\n";
    let mut rig = common::rig_with(cx, &[("Cargo.toml", manifest), ("src/main.rs", SOURCE.as_bytes())]);
    rig.trust();
    let file = rig.project().join("src/main.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    // `HashMap` is known once the standard library is loaded.
    let line = SOURCE.lines().position(|l| l.contains("use std::collections")).unwrap() as u32;
    rig.until_clocked("the semantic tokens", |cx| {
        state.read_with(cx, |s, _| {
            s.lsp().semantic_tokens_cache().iter().any(|(r, kind)| r.start.line == line && kind.as_ref() == "type")
        })
    });

    let mut blinks = Vec::new();
    for theme_id in ["light", "dark"] {
        let (syntax, theme, tokens) = rig.cx.update(|_, cx| {
            let setting = Setting { theme: theme_id.into(), ..cx.global::<Setting>().clone() };
            ide_gpui::theme::set_setting(setting, false, cx);
            let mut highlighter = SyntaxHighlighter::new("rust");
            highlighter.update(None, &gpui_kit::component::input::Rope::from_str(SOURCE), None);
            let theme = ide_gpui::theme::highlight(cx);
            let syntax = highlighter.styles(&(0..SOURCE.len()), &*theme);
            (syntax, theme, state.read(cx).lsp().semantic_tokens_cache().to_vec())
        });
        let before: BTreeMap<usize, Option<Hsla>> =
            syntax.iter().flat_map(|(r, s)| r.clone().map(|at| (at, s.color))).collect();
        let starts: Vec<usize> = std::iter::once(0).chain(SOURCE.match_indices('\n').map(|(i, _)| i + 1)).collect();
        let mut after = before.clone();
        for (range, kind) in &tokens {
            let colour = theme.style.syntax.style_in("rust", kind).and_then(|s| s.color);
            let at = |p: gpui_kit::component::input::Position| starts[p.line as usize] + p.character as usize;
            for byte in at(range.start)..at(range.end) {
                after.insert(byte, colour.or(after.get(&byte).copied().flatten()));
            }
        }
        let show = |c: Option<Hsla>| {
            c.map_or("none".to_owned(), |c| format!("{:06x}", u32::from(gpui_kit::Rgba::from(c)) >> 8))
        };
        for (row, at, word) in words(|at| after.get(&at).copied().flatten()) {
            // Text without a colour of its own has the editor's.
            let text = theme.style.syntax.style_in("rust", "variable").and_then(|s| s.color);
            let (was, now) = (before[&at].or(text), after[&at].or(text));
            if was != now && !ONLY_THE_SERVER_KNOWS.contains(&(row, word.as_str())) {
                blinks.push(format!("{theme_id} {row}: {word} {} -> {}", show(was), show(now)));
            }
        }
    }
    assert!(blinks.is_empty(), "{}", blinks.join("\n"));
}
