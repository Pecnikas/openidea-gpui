//! GPUI Actions for OpenIDEA: an action, the keys bound to it, its handlers and its menu items point at each other in
//! the gutter. rust-analyzer goes from a name to its declaration; what it doesn't tell is which of an action's usages
//! binds a key and which one runs.

use openidea_plugin::indexing::{Anchor, Document, DocumentIndexer, Edges};
use openidea_plugin::{Error, Invocation, Plugin, Position, Range, register_plugin};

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

register_plugin!(Actions, indexing);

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
