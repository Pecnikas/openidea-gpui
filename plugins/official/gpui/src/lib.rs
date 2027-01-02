//! GPUI Actions for OpenIDEA: an action, the keys bound to it, its handlers and its menu items point at each other in
//! the gutter. rust-analyzer goes from a name to its declaration; what it doesn't tell is which of an action's usages
//! binds a key and which one runs.

use openidea_plugin::diagnostics::{Diagnostic, DiagnosticsProvider};
use openidea_plugin::indexing::{Anchor, Document, DocumentIndexer, Edges};
use openidea_plugin::{Error, Invocation, Plugin, Position, Range, Severity, register_plugin};

#[derive(Default)]
struct Actions;

impl Plugin for Actions {
    fn run_command(&mut self, id: &str, _: &Invocation, _: Option<&str>) -> Result<Option<String>, Error> {
        Err(Error::NotFound(id.into()))
    }
}

/// What a place has to do with an action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Declared,
    Key,
    Handler,
    Menu,
}

/// An action named in a file: where, in bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub role: Role,
    pub action: String,
    pub at: std::ops::Range<usize>,
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// `text` with its comments and what is in its strings as spaces, byte for byte.
fn code(text: &str) -> Vec<u8> {
    let b = text.as_bytes();
    let mut out = b.to_vec();
    let mut at = 0;
    while at < b.len() {
        let rest = &text.as_bytes()[at..];
        let end = if rest.starts_with(b"//") {
            rest.iter().position(|c| *c == b'\n').unwrap_or(rest.len())
        } else if rest.starts_with(b"/*") {
            rest.windows(2).skip(2).position(|w| w == b"*/").map_or(rest.len(), |n| n + 4)
        } else if rest[0] == b'r' && (at == 0 || !is_word(b[at - 1])) && raw_quotes(rest).is_some() {
            let hashes = raw_quotes(rest).unwrap_or(0);
            let close: Vec<u8> = std::iter::once(b'"').chain(std::iter::repeat_n(b'#', hashes)).collect();
            let from = hashes + 2;
            rest[from..].windows(close.len()).position(|w| w == close).map_or(rest.len(), |n| from + n + close.len())
        } else if rest[0] == b'"' {
            let mut end = 1;
            while end < rest.len() && rest[end] != b'"' {
                end += if rest[end] == b'\\' { 2 } else { 1 };
            }
            (end + 1).min(rest.len())
        } else if rest[0] == b'\'' && rest.len() > 2 && (rest[1] == b'\\' || rest[2] == b'\'') {
            // A character; a lifetime has no quote behind it.
            2 + rest[2..].iter().position(|c| *c == b'\'').map_or(0, |n| n + 1)
        } else {
            at += 1;
            continue;
        };
        for c in &mut out[at..at + end] {
            if *c != b'\n' {
                *c = b' ';
            }
        }
        at += end;
    }
    out
}

/// The number of `#` of a raw string that starts here.
fn raw_quotes(rest: &[u8]) -> Option<usize> {
    let hashes = rest[1..].iter().take_while(|c| **c == b'#').count();
    (rest.get(1 + hashes) == Some(&b'"')).then_some(hashes)
}

struct Source<'a> {
    code: &'a [u8],
}

impl Source<'_> {
    /// Where `word` stands on its own.
    fn words(&self, word: &str) -> Vec<usize> {
        let word = word.as_bytes();
        let last = self.code.len().saturating_sub(word.len());
        let alone = |at: usize| {
            (at == 0 || !is_word(self.code[at - 1])) && !self.code.get(at + word.len()).is_some_and(|c| is_word(*c))
        };
        let mut found = Vec::new();
        let mut at = 0;
        while at <= last {
            if self.code[at] == word[0] && self.code[at..].starts_with(word) && alone(at) {
                found.push(at);
                at += word.len();
            } else {
                at += 1;
            }
        }
        found
    }

    fn skip_space(&self, mut at: usize) -> usize {
        while self.code.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        at
    }

    /// The end of the brackets that open at `open`.
    fn close(&self, open: usize) -> Option<usize> {
        let mut depth = 0usize;
        for (at, c) in self.code.iter().enumerate().skip(open) {
            match c {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => {
                    depth = depth.checked_sub(1)?;
                    if depth == 0 {
                        return Some(at);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Where the visibility before `at` starts, else `at`.
    fn visible(&self, at: usize) -> usize {
        self.text(0..at).trim_end().strip_suffix("pub").map_or(at, str::len)
    }

    /// The attributes right before `at`.
    fn attributes(&self, at: usize) -> &str {
        let mut from = at;
        loop {
            let before = self.text(0..from).trim_end();
            if !before.ends_with(']') {
                return self.text(from..at);
            }
            let mut depth = 0usize;
            let open = before.bytes().rposition(|c| {
                match c {
                    b']' => depth += 1,
                    b'[' => depth -= 1,
                    _ => {}
                }
                depth == 0
            });
            match open.filter(|open| before[..*open].ends_with('#')) {
                Some(open) => from = open - 1,
                None => return self.text(from..at),
            }
        }
    }

    /// The parts of what is between the brackets at `open`, cut at its commas. Those of a closure's parameters are
    /// left in it.
    fn arguments(&self, open: usize) -> Vec<std::ops::Range<usize>> {
        let Some(close) = self.close(open) else { return Vec::new() };
        let (mut out, mut from, mut depth, mut bars) = (Vec::new(), open + 1, 0, false);
        for at in open + 1..close {
            match self.code[at] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b'|' if depth == 0 => bars = !bars,
                b',' if depth == 0 && !bars => {
                    out.push(from..at);
                    from = at + 1;
                }
                _ => {}
            }
        }
        out.push(from..close);
        out
    }

    fn text(&self, range: std::ops::Range<usize>) -> &str {
        std::str::from_utf8(&self.code[range]).unwrap_or_default()
    }

    /// The last name of the path that `range` begins with: `Quit` of `app::Quit { now: true }`.
    fn path(&self, range: std::ops::Range<usize>) -> Option<String> {
        let mut at = self.skip_space(range.start);
        // `Box::new(Quit)` and `&Quit`
        while at < range.end && self.code[at] == b'&' {
            at += 1;
        }
        let from = at;
        while at < range.end && (is_word(self.code[at]) || self.code[at] == b':') {
            at += 1;
        }
        let path = self.text(from..at);
        if path == "Box::new" {
            return self.path(at + 1..range.end);
        }
        action(path.rsplit("::").next()?)
    }

    /// The action a closure or a function takes: the type of the first parameter that is a reference to one.
    fn taken(&self, parameters: std::ops::Range<usize>) -> Option<String> {
        const CONTEXT: [&str; 8] =
            ["App", "AppContext", "AsyncApp", "Context", "Entity", "Self", "ViewContext", "Window"];
        let text = self.text(parameters.clone());
        text.match_indices('&').find_map(|(at, _)| {
            if text[at + 1..].trim_start().starts_with("mut ") {
                return None;
            }
            self.path(parameters.start + at..parameters.end).filter(|name| !CONTEXT.contains(&name.as_str()))
        })
    }

    /// The action of `on_action(…)`, whose parenthesis is at `open`.
    fn handled(&self, open: usize) -> Option<String> {
        let inside = open + 1..self.close(open)?;
        let text = self.text(inside.clone());
        if let Some(bar) = text.find('|') {
            let end = bar + 1 + text[bar + 1..].find('|')?;
            return self.taken(inside.start + bar + 1..inside.start + end);
        }
        // `Self::open` or `cx.listener(Self::open)`: the function is in this file.
        let name = text.trim().trim_end_matches([')', ' ', '\n', ',']).rsplit([':', '(', ' ']).next()?;
        let function = self.words(name).into_iter().find(|at| self.text(0..*at).trim_end().ends_with("fn"))?;
        let open = function + name.len();
        let open = open + self.code[open..].iter().position(|c| *c == b'(')?;
        self.taken(open + 1..self.close(open)?)
    }
}

/// `name` when it is written like a type.
fn action(name: &str) -> Option<String> {
    name.starts_with(|c: char| c.is_ascii_uppercase()).then(|| name.to_owned())
}

/// The actions a Rust file declares, binds, handles and has in its menus.
pub fn places(text: &str) -> Vec<Place> {
    if !["actions!", "Action", "KeyBinding", "on_action", "capture_action"].iter().any(|w| text.contains(w)) {
        return Vec::new();
    }
    let code = code(text);
    let source = Source { code: &code };
    let mut out = Vec::new();
    let mut add = |role, action: Option<String>, at: std::ops::Range<usize>| {
        out.extend(action.map(|action| Place { role, action, at }));
    };

    // `actions!(namespace, [Open, Close])`
    for name in ["actions", "impl_actions"] {
        for at in source.words(name) {
            let bang = at + name.len();
            let open = source.skip_space(bang + 1);
            if code.get(bang) != Some(&b'!') || !matches!(code.get(open), Some(b'(' | b'{' | b'[')) {
                continue;
            }
            let Some(list) = source.arguments(open).last().map(|last| source.skip_space(last.start)) else { continue };
            if code.get(list) != Some(&b'[') {
                continue;
            }
            for item in source.arguments(list) {
                // An attribute may stand before the name.
                let mut from = source.skip_space(item.start);
                while code.get(from) == Some(&b'#') {
                    let Some(end) = source.close(from + 1) else { break };
                    from = source.skip_space(end + 1);
                }
                let end = from + code[from..item.end.max(from)].iter().take_while(|c| is_word(**c)).count();
                add(Role::Declared, action(source.text(from..end)), from..end);
            }
        }
    }
    // `#[derive(Clone, Action)] struct Go { … }`
    for at in source.words("derive") {
        let open = source.skip_space(at + "derive".len());
        let Some(close) = source.close(open).filter(|_| code.get(open) == Some(&b'(')) else { continue };
        if !source.text(open..close).split(|c: char| !c.is_alphanumeric()).any(|w| w == "Action") {
            continue;
        }
        let item = ["struct", "enum"].iter().flat_map(|k| source.words(k).into_iter().map(move |i| (i, k.len())));
        let Some((item, len)) = item.filter(|(i, _)| *i > close).min() else { continue };
        let from = source.skip_space(item + len);
        let end = from + code[from..].iter().take_while(|c| is_word(**c)).count();
        add(Role::Declared, action(source.text(from..end)), from..end);
    }
    // `KeyBinding::new("ctrl-o", Open, None)`
    for at in source.words("KeyBinding") {
        let open = at + "KeyBinding::new".len();
        if code[at..].starts_with(b"KeyBinding::new(")
            && let Some(bound) = source.arguments(open).get(1)
        {
            add(Role::Key, source.path(bound.clone()), at..at + "KeyBinding".len());
        }
    }
    // `.on_action(cx.listener(|this, _: &Open, window, cx| …))`
    for name in ["on_action", "capture_action"] {
        for at in source.words(name) {
            let end = at + name.len();
            if code[end..].starts_with(b"::<") {
                add(Role::Handler, source.path(end + 3..code.len()), at..end);
            } else if code.get(end) == Some(&b'(') && !source.text(0..at).trim_end().ends_with("fn") {
                add(Role::Handler, source.handled(end), at..end);
            }
        }
    }
    // `MenuItem::action("Open…", Open)`
    for at in source.words("MenuItem") {
        let method = ["MenuItem::action", "MenuItem::os_action"]
            .iter()
            .find(|m| code[at..].starts_with(m.as_bytes()) && code.get(at + m.len()) == Some(&b'('));
        if let Some(titled) = method.and_then(|m| source.arguments(at + m.len()).get(1).cloned()) {
            add(Role::Menu, source.path(titled), at..at + "MenuItem".len());
        }
    }
    out.sort_by_key(|p| p.at.start);
    out
}

/// `KeyBinding::new("ctrl-o", Open, context)` with its key written out.
struct Binding {
    keys: String,
    /// The action and the context as they are written, without spaces.
    action: String,
    context: String,
    /// The string of the key, in bytes.
    at: std::ops::Range<usize>,
    /// Where the block it is in opens.
    block: usize,
    /// Below a `cfg` or in an arm of a `match`: it may not be there together with the others.
    conditional: bool,
}

/// The keystrokes of a binding in one spelling: `Shift-Ctrl-O` is `ctrl-shift-o`, and so is `ctrl-O`.
fn keystrokes(keys: &str) -> String {
    let stroke = |stroke: &str| {
        // `ctrl--` binds the minus.
        let (modifiers, key) = match stroke.strip_suffix("--") {
            Some(modifiers) => (modifiers, "-"),
            None => stroke.rsplit_once('-').filter(|(_, key)| !key.is_empty()).unwrap_or(("", stroke)),
        };
        let mut all: Vec<String> = modifiers.split('-').filter(|m| !m.is_empty()).map(str::to_lowercase).collect();
        if key.len() == 1 && key.as_bytes()[0].is_ascii_uppercase() {
            all.push("shift".into());
        }
        for modifier in &mut all {
            if matches!(modifier.as_str(), "super" | "win") {
                *modifier = "cmd".into();
            }
        }
        all.sort();
        all.dedup();
        all.push(key.to_lowercase());
        all.join("-")
    };
    keys.split_whitespace().map(stroke).collect::<Vec<_>>().join(" ")
}

/// Where `secondary` is which key.
const SECONDARY: [(&str, &str); 2] = [("cmd", "macOS"), ("ctrl", "Linux and Windows")];

/// Whether two keys in the spelling of [`keystrokes`] are one, and if only on some systems, on which.
fn meet(a: &str, b: &str) -> Option<&'static str> {
    if a == b {
        return Some("");
    }
    let on = |keys: &str, key: &str| keystrokes(&keys.replace("secondary-", &format!("{key}-")));
    SECONDARY.iter().find(|(key, _)| on(a, key) == on(b, key)).map(|(_, system)| *system)
}

/// The bindings of a file whose key is a string, those of its tests left out.
fn bindings(text: &str) -> Vec<Binding> {
    let code = code(text);
    let source = Source { code: &code };
    let squeezed = |range: std::ops::Range<usize>| text[range].split_whitespace().collect::<String>();
    let mut out = Vec::new();
    let tests: Vec<_> = (source.words("mod").into_iter())
        .filter(|at| {
            source.attributes(source.visible(*at)).split_whitespace().collect::<String>().contains("cfg(test)")
        })
        .filter_map(|at| {
            let open = at + code[at..].iter().position(|c| *c == b'{')?;
            Some(open..source.close(open)?)
        })
        .collect();
    for at in source.words("KeyBinding").into_iter().filter(|at| !tests.iter().any(|t| t.contains(at))) {
        let open = at + "KeyBinding::new".len();
        if !code[at..].starts_with(b"KeyBinding::new(") {
            continue;
        }
        let arguments = source.arguments(open);
        let [keys, action, context, ..] = &arguments[..] else { continue };
        let from = keys.start + text[keys.clone()].len() - text[keys.clone()].trim_start().len();
        let written = text[keys.clone()].trim();
        let Some(written) = written.strip_prefix('"').and_then(|k| k.strip_suffix('"')) else { continue };
        if written.contains(['\\', '"']) || written.trim().is_empty() {
            continue;
        }
        // Back to the block around it, and to the start of its statement there.
        let (mut depth, mut block, mut statement) = (0usize, None, None);
        for (i, c) in code[..at].iter().enumerate().rev() {
            match c {
                b')' | b']' | b'}' => depth += 1,
                b'(' | b'[' => depth = depth.saturating_sub(1),
                b'{' if depth == 0 => {
                    block = Some(i);
                    break;
                }
                b'{' => depth -= 1,
                b';' if depth == 0 && statement.is_none() => statement = Some(i),
                _ => {}
            }
        }
        let Some(block) = block else { continue };
        let before = source.text(statement.unwrap_or(block)..at);
        let conditional = before.contains("cfg!(")
            || before.contains("=>")
            || before.trim_start_matches([';', '{', ' ', '\n', '\t', '\r']).starts_with("#[cfg")
            || source.attributes(at).contains("cfg");
        out.push(Binding {
            keys: keystrokes(written),
            action: squeezed(action.clone()),
            context: squeezed(context.clone()),
            at: from..from + written.len() + 2,
            block,
            conditional,
        });
    }
    out
}

/// The bindings of one key to another action in the same context, each with the one before it, as indices: GPUI tries the
/// later first, and the earlier only when nothing handles that. Two actions that share several keys do so on purpose:
/// Stop and Stop Debugging, of which one is handled at a time.
fn conflicts(all: &[Binding]) -> Vec<(usize, usize)> {
    // Taking a key away on purpose.
    let off = |b: &Binding| ["NoAction", "Unbind"].iter().any(|n| b.action.contains(n));
    let beside = |a: &Binding, b: &Binding| a.block == b.block && a.context == b.context;
    let mut found = Vec::new();
    for (new, binding) in all.iter().enumerate().filter(|(_, b)| !b.conditional && !off(b)) {
        let same = |b: &Binding| !b.conditional && beside(b, binding) && meet(&b.keys, &binding.keys).is_some();
        let Some(old) = all[..new].iter().rposition(same) else { continue };
        let before = &all[old];
        if off(before) || before.action == binding.action {
            continue;
        }
        let shared = all.iter().filter(|b| beside(b, binding) && b.action == before.action && b.keys != binding.keys);
        let on_purpose = shared
            .into_iter()
            .any(|a| all.iter().any(|b| beside(b, binding) && b.action == binding.action && b.keys == a.keys));
        if !on_purpose {
            found.push((old, new));
        }
    }
    found
}

impl DiagnosticsProvider for Actions {
    fn diagnostics(&mut self, doc: &openidea_plugin::diagnostics::Document) -> Vec<Diagnostic> {
        let text = &doc.text;
        let all = bindings(text);
        let found = conflicts(&all).into_iter().map(|(old, new)| {
            let (old, new) = (&all[old], &all[new]);
            let place = Place { role: Role::Key, action: String::new(), at: new.at.clone() };
            let range = ranges(text, &[place])[0];
            let line = text[..old.at.start].matches('\n').count() + 1;
            let written = |b: &Binding| text[b.at.clone()].trim_matches('"').to_owned();
            let also = match meet(&old.keys, &new.keys) {
                Some("") | None => String::new(),
                Some(system) => format!(", {} on {system},", written(old)),
            };
            let message = format!(
                "{}{also} is bound to {} in the same context on line {line}, which runs only when nothing handles {}",
                written(new),
                old.action,
                new.action
            );
            Diagnostic::new(range, Severity::Warning, message).code("key-conflict")
        });
        found.collect()
    }
}

/// The positions of `places`, which are in order.
fn ranges(text: &str, places: &[Place]) -> Vec<Range> {
    let (mut at, mut position) = (0, Position { line: 0, character: 0 });
    let mut to = |end: usize| {
        for c in text[at.min(end)..end].chars() {
            if c == '\n' {
                position = Position { line: position.line + 1, character: 0 };
            } else {
                position.character += c.len_utf16() as u32;
            }
        }
        at = at.max(end);
        position
    };
    places.iter().map(|p| Range { start: to(p.at.start), end: to(p.at.end) }).collect()
}

impl DocumentIndexer for Actions {
    fn index(&mut self, doc: &Document) -> Edges {
        let places = places(&doc.text);
        let mut out = Edges::default();
        for (place, range) in places.iter().zip(ranges(&doc.text, &places)) {
            let anchor = |kind: &str| Anchor { key: format!("{kind}#{}", place.action), range };
            // The targets are `KeyBinding` and `on_action`, not the action's name: the host renames the definitions of
            // a key together, and two modules may have an action of one name.
            let (own, leads_to) = match place.role {
                Role::Declared => (None, "used"),
                Role::Key => (Some("key"), "handler"),
                Role::Handler => (Some("handler"), "key"),
                Role::Menu => (Some("menu"), "handler"),
            };
            if let Some(own) = own {
                out.definitions.extend([anchor(own), anchor("used")]);
            }
            out.markers.push(anchor(leads_to));
        }
        out
    }
}

register_plugin!(Actions, indexing, diagnostics);

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<(Role, String)> {
        places(text).into_iter().map(|p| (p.role, p.action)).collect()
    }

    fn named(role: Role, names: &[&str]) -> Vec<(Role, String)> {
        names.iter().map(|n| (role, (*n).to_owned())).collect()
    }

    #[test]
    fn actions_are_declared_by_macro_and_by_derive() {
        let text = "actions!(\n    file,\n    [\n        /// Opens, or not.\n        Open,\n        #[action(name = \"x\")]\n        Close, // Gone,\n    ]\n);\ngpui::actions!([Quit]);\n#[derive(Clone, PartialEq, Action)]\n#[action(namespace = tabs)]\npub struct Go { to: usize }\n#[derive(Clone)]\nstruct Other;\n";
        assert_eq!(found(text), named(Role::Declared, &["Open", "Close", "Quit", "Go"]));
        let first = &places(text)[0];
        assert_eq!(&text[first.at.clone()], "Open");
        assert_eq!(ranges(text, &places(text))[0].start, Position { line: 4, character: 8 });
    }

    #[test]
    fn keys_menus_and_handlers_name_their_action() {
        let keys = "cx.bind_keys([KeyBinding::new(\"ctrl-,\", app::Open, Some(\"A && B\")), KeyBinding::new(k, Go { to: 1 }, None)]);";
        assert_eq!(found(keys), named(Role::Key, &["Open", "Go"]));
        let menus = "MenuItem::action(\"Open, now\", Open); MenuItem::os_action(\"Copy\", Copy, OsAction::Copy); MenuItem::separator(); Menu::action(x)";
        assert_eq!(found(&format!("{menus} // Action")), named(Role::Menu, &["Open", "Copy"]));
        let handlers = "div()\n.on_action(cx.listener(|this, _: &Open, window, cx| this.x(a, b)))\n.on_action(|_: &app::Close, _, _| {})\n\
                        .capture_action(cx.listener(Self::go))\n.on_action(Self::quit)\n.on_action::<Tab>(f)\n.on_action(handler);\n\
                        fn go(&mut self, action: &Go, _: &mut Window, cx: &mut Context<Self>) {}\nfn quit(_: &Quit, cx: &mut App) {}\n\
                        fn on_action(x: &Nothing) {}";
        assert_eq!(found(handlers), named(Role::Handler, &["Open", "Close", "Go", "Quit", "Tab"]));
    }

    fn clashes(text: &str) -> Vec<String> {
        let all = bindings(text);
        let shown = |(old, new): (usize, usize)| format!("{}: {} {}", all[new].keys, all[old].action, all[new].action);
        conflicts(&all).into_iter().map(shown).collect()
    }

    #[test]
    fn one_key_for_two_actions_in_one_context_is_a_conflict() {
        let text = "fn keys(cx: &mut App) {\n    let ws = Some(\"Workspace\");\n    cx.bind_keys([\n\
                    KeyBinding::new(\"ctrl-shift-o\", Open, ws),\n\
                    KeyBinding::new(\"Shift-ctrl-O\", app::Close, ws),\n\
                    KeyBinding::new(\"ctrl--\", ZoomOut, None), KeyBinding::new(\"ctrl-k ctrl-c\", A, None),\n    ]);\n\
                    cx.bind_keys([KeyBinding::new(\"ctrl--\", Go { to: 1 }, None), KeyBinding::new(\"ctrl-k ctrl-C\", B, None)]);\n}\n";
        assert_eq!(clashes(text), ["ctrl-shift-o: Open app::Close", "ctrl--: ZoomOut Go{to:1}"]);
        let doc = openidea_plugin::diagnostics::Document {
            path: "/p/a.rs".into(),
            language: "rust".into(),
            text: text.into(),
            version: 1,
        };
        let problems = Actions.diagnostics(&doc);
        let first = &problems[0];
        assert_eq!(
            first.message,
            "Shift-ctrl-O is bound to Open in the same context on line 4, which runs only when nothing handles app::Close"
        );
        assert_eq!((first.range.start, first.range.end.character), (Position { line: 4, character: 16 }, 30));
    }

    #[test]
    fn the_secondary_key_is_another_one_on_each_system() {
        let of = |first: &str, second: &str| {
            let text = format!("fn f() {{ [KeyBinding::new(\"{first}\", A, ws), KeyBinding::new(\"{second}\", B, ws)] }}");
            let doc = openidea_plugin::diagnostics::Document {
                path: "/p/a.rs".into(),
                language: "rust".into(),
                text,
                version: 1,
            };
            let found = Actions.diagnostics(&doc);
            found.first().map(|d| d.message.split(" in the").next().unwrap().to_owned())
        };
        let some = |text: &str| Some(text.to_owned());
        assert_eq!(of("ctrl-a", "secondary-a"), some("secondary-a, ctrl-a on Linux and Windows, is bound to A"));
        assert_eq!(of("shift-secondary-a", "cmd-A"), some("cmd-A, shift-secondary-a on macOS, is bound to A"));
        assert_eq!(of("secondary-k s", "secondary-k s"), some("secondary-k s is bound to A"));
        assert_eq!(of("alt-a", "secondary-a"), None);
    }

    #[test]
    fn bindings_that_do_not_meet_are_no_conflict() {
        for text in [
            // Another context, the same action, a key taken away.
            "fn f() { [KeyBinding::new(\"a\", A, None), KeyBinding::new(\"a\", B, Some(\"Editor\"))] }",
            "fn f() { [KeyBinding::new(\"a\", A, ws), KeyBinding::new(\"a\", A, ws)] }",
            "fn f() { [KeyBinding::new(\"a\", A, ws), KeyBinding::new(\"a\", NoAction {}, ws), KeyBinding::new(\"a\", B, ws)] }",
            // Another keymap, another branch, another system.
            "fn f() { [KeyBinding::new(\"a\", A, ws)] } fn g() { [KeyBinding::new(\"a\", B, ws)] }",
            "fn f() { if x { [KeyBinding::new(\"a\", A, ws)] } else { [KeyBinding::new(\"a\", B, ws)] } }",
            "fn f() { match x { 1 => KeyBinding::new(\"a\", A, ws), _ => KeyBinding::new(\"a\", B, ws) } }",
            "fn f() { [#[cfg(target_os = \"macos\")] KeyBinding::new(\"a\", A, ws), #[cfg(any(windows, unix))] KeyBinding::new(\"a\", B, ws)] }",
            "fn f() { #[cfg(unix)] cx.bind_keys([KeyBinding::new(\"b\", C, ws), KeyBinding::new(\"a\", A, ws)]);\n cx.bind_keys([KeyBinding::new(\"a\", B, ws)]); }",
            // Two actions that share their keys, here and on another system; a test.
            "fn f() { [#[cfg(unix)] KeyBinding::new(\"a\", A, ws), KeyBinding::new(\"b\", A, ws), #[cfg(unix)] KeyBinding::new(\"a\", B, ws), KeyBinding::new(\"b\", B, ws)] }",
            "#[cfg(test)]\npub mod tests { fn f() { [KeyBinding::new(\"a\", A, ws), KeyBinding::new(\"a\", B, ws)] } }",
            // A key that is not written here, and keys that only look alike.
            "fn f() { [KeyBinding::new(key, A, ws), KeyBinding::new(key, B, ws), KeyBinding::new(\"ctrl-a\", A, ws), KeyBinding::new(\"cmd-a\", B, ws)] }",
            "fn f() { KeyBinding::new(\"",
        ] {
            assert_eq!(clashes(text), [""; 0], "{text}");
        }
    }

    /// `GPUI_SOURCES=<folder> cargo test -- --ignored --nocapture` lists the conflicts of real code.
    #[test]
    #[ignore = "reads a folder of sources"]
    fn conflicts_of_a_folder() {
        let mut open = vec![std::path::PathBuf::from(std::env::var("GPUI_SOURCES").unwrap())];
        let mut count = 0;
        while let Some(path) = open.pop() {
            if path.is_dir() && !path.ends_with("target") {
                open.extend(std::fs::read_dir(path).unwrap().flatten().map(|e| e.path()));
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                count += bindings(&text).len();
                clashes(&text).iter().for_each(|c| println!("{}: {c}", path.display()));
            }
        }
        println!("{count} bindings");
    }

    #[test]
    fn strings_comments_and_lifetimes_do_not_confuse_it() {
        let text = "// actions!(a, [No]);\nlet s = \"KeyBinding::new(\\\"x\\\", No, None)\"; let r = r#\"on_action(|_: &No| {}) \"# ;\n\
                    fn f<'a>(c: char, x: &'a str) { if c == '\"' || c == '\\'' {} }\nactions!(b, [Yes]);";
        assert_eq!(found(text), named(Role::Declared, &["Yes"]));
        for broken in
            ["actions!(a, [", "KeyBinding::new(\"", "x.on_action(|", "derive(Action) struct", "actions!", "r#\""]
        {
            places(broken);
        }
    }

    #[test]
    fn an_action_leads_to_its_uses_and_they_to_each_other() {
        let text = "actions!(a, [Open]);\nKeyBinding::new(\"o\", Open, None);\nx.on_action(|_: &Open, _, _| {});\n";
        let doc = Document { path: "/p/a.rs".into(), text: text.into(), symbols: Vec::new() };
        let edges = Actions.index(&doc);
        let shown =
            |all: &[Anchor]| all.iter().map(|a| format!("{}@{}", a.key, a.range.start.line)).collect::<Vec<_>>();
        assert_eq!(shown(&edges.definitions), ["key#Open@1", "used#Open@1", "handler#Open@2", "used#Open@2"]);
        assert_eq!(shown(&edges.markers), ["used#Open@0", "handler#Open@1", "key#Open@2"]);
        assert!(edges.references.is_empty());
    }
}
