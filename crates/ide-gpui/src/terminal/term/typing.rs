//! The keyboard of a terminal: key sequences and text from an input method.

use super::*;

impl EntityInputHandler for TermView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: 0..0, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|m| 0..m.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.write(text.replace("\r\n", "\r").replace('\n', "\r"), cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = Some(text.to_owned()).filter(|t| !t.is_empty());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        element: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let cursor = self.term.grid().cursor.point;
        let origin = element.origin + point(self.cell.w * cursor.column.0 as f32, self.cell.h * cursor.line.0 as f32);
        Some(Bounds { origin, size: size_of(self.cell.w, self.cell.h) })
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(0)
    }
}

/// What a key sends to the program, or `None` when the key is not the terminal's (cmd-* stays
/// with the app, plain text arrives as `key_char`).
pub fn encode_key(key: &str, key_char: Option<&str>, m: &Modifiers, app_cursor: bool) -> Option<String> {
    if m.platform {
        return None;
    }
    let level = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.control);
    let arrow = |c: char| match (level, app_cursor) {
        (1, true) => format!("\x1bO{c}"),
        (1, false) => format!("\x1b[{c}"),
        _ => format!("\x1b[1;{level}{c}"),
    };
    let tilde = |n: u8| if level == 1 { format!("\x1b[{n}~") } else { format!("\x1b[{n};{level}~") };
    let function = |n: u8| match n {
        1..=4 => {
            let c = ['P', 'Q', 'R', 'S'][n as usize - 1];
            if level == 1 { format!("\x1bO{c}") } else { format!("\x1b[1;{level}{c}") }
        }
        _ => tilde([15, 17, 18, 19, 20, 21, 23, 24][n as usize - 5]),
    };
    let text = match key {
        "enter" => "\r".into(),
        "escape" => "\x1b".into(),
        "tab" if m.shift => "\x1b[Z".into(),
        "tab" => "\t".into(),
        "backspace" if m.alt => "\x1b\x7f".into(),
        "backspace" if m.control => "\x08".into(),
        "backspace" => "\x7f".into(),
        "up" => arrow('A'),
        "down" => arrow('B'),
        "right" => arrow('C'),
        "left" => arrow('D'),
        "home" => arrow('H'),
        "end" => arrow('F'),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "delete" => tilde(3),
        "insert" => tilde(2),
        "space" if m.control => "\0".into(),
        "space" if m.alt => "\x1b ".into(),
        "space" => " ".into(),
        f if f.starts_with('f') && f[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)) => {
            function(f[1..].parse().ok()?)
        }
        k if k.chars().count() == 1 => {
            let c = k.chars().next()?;
            if m.control && c.is_ascii() {
                let code = match c.to_ascii_lowercase() {
                    'a'..='z' => c.to_ascii_lowercase() as u8 - b'a' + 1,
                    '@' | '2' => 0,
                    '[' | '3' => 0x1b,
                    '\\' | '4' => 0x1c,
                    ']' | '5' => 0x1d,
                    '^' | '6' => 0x1e,
                    '_' | '/' | '7' => 0x1f,
                    '?' | '8' => 0x7f,
                    _ => return None,
                };
                let ctrl = char::from(code).to_string();
                return Some(if m.alt { format!("\x1b{ctrl}") } else { ctrl });
            }
            if m.alt {
                let base = if m.shift { c.to_uppercase().to_string() } else { c.to_string() };
                return Some(format!("\x1b{base}"));
            }
            key_char.unwrap_or(k).to_owned()
        }
        _ => key_char?.to_owned(),
    };
    Some(text)
}
