//! Names typed in the wrong keyboard layout: learns which Latin letter each typed character shares a key with, so a
//! search can also match Latin names without any layout tables.

use gpui_kit::{App, Global, Keystroke};
use std::collections::HashMap;

#[derive(Default)]
struct Learned(HashMap<char, char>);

impl Global for Learned {}

pub fn init(cx: &mut App) {
    if cx.has_global::<Learned>() {
        return;
    }
    cx.set_global(Learned::default());
    // Before the key is typed, so the first query already knows its last character.
    cx.intercept_keystrokes(|event, _, cx| learn(&event.keystroke, cx)).detach();
}

fn learn(key: &Keystroke, cx: &mut App) {
    if let Some((typed, latin)) = pair(key)
        && cx.global::<Learned>().0.get(&typed) != Some(&latin)
    {
        cx.global_mut::<Learned>().0.insert(typed, latin);
    }
}

/// The character a keystroke types and the Latin letter of its key, when they differ.
fn pair(key: &Keystroke) -> Option<(char, char)> {
    let single = |text: &str| {
        let mut chars = text.chars();
        chars.next().filter(|_| chars.next().is_none())
    };
    let latin = single(&key.key)?.to_ascii_lowercase();
    let typed = single(&key.key_char.as_ref()?.to_lowercase())?;
    (latin.is_ascii_lowercase() && !typed.is_ascii() && typed.is_alphabetic()).then_some((typed, latin))
}

/// The Latin letters on the keys `query` was typed with; `None` when it has Latin letters or no known key.
pub fn alternative(query: &str, cx: &App) -> Option<String> {
    in_latin(query, &cx.try_global::<Learned>()?.0)
}

fn in_latin(query: &str, learned: &HashMap<char, char>) -> Option<String> {
    if query.chars().any(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let mut changed = false;
    let latin = query
        .chars()
        .map(|c| {
            let found = c.to_lowercase().next().and_then(|c| learned.get(&c));
            changed |= found.is_some();
            found.copied().unwrap_or(c)
        })
        .collect();
    changed.then_some(latin)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke(key: &str, typed: &str) -> Keystroke {
        Keystroke { key: key.into(), key_char: Some(typed.into()), ..Default::default() }
    }

    #[test]
    fn a_key_teaches_its_latin_letter() {
        assert_eq!(pair(&stroke("v", "м")), Some(('м', 'v')));
        assert_eq!(pair(&stroke("v", "М")), Some(('м', 'v')));
        for (key, typed) in [("v", "v"), ("[", "х"), ("space", " "), ("s", "ß2")] {
            assert_eq!(pair(&stroke(key, typed)), None, "{key} {typed}");
        }
    }

    #[test]
    fn only_a_query_without_latin_letters_is_rewritten() {
        let learned = HashMap::from([('ь', 'm'), ('ф', 'a'), ('ш', 'i'), ('т', 'n')]);
        assert_eq!(in_latin("ьфшт", &learned).as_deref(), Some("main"));
        assert_eq!(in_latin("Ьфшт.12", &learned).as_deref(), Some("main.12"));
        for none in ["main", "mфшт", "дом", "", "12"] {
            assert_eq!(in_latin(none, &learned), None, "{none}");
        }
    }
}
