//! The old property lists of NeXTSTEP that Xcode still writes: `project.pbxproj`, and `.strings` files, which are one
//! without its outer braces.

use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Text(String),
    List(Vec<Value>),
    Map(Vec<(String, Value)>),
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Self::Map(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }

    /// The text at `key`.
    pub fn string(&self, key: &str) -> Option<&str> {
        self.get(key)?.text()
    }

    /// The texts of the list at `key`.
    pub fn strings(&self, key: &str) -> Vec<&str> {
        match self.get(key) {
            Some(Self::List(items)) => items.iter().filter_map(Self::text).collect(),
            _ => Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Comment,
    Quoted,
    Word,
    /// `{`, `}`, `(`, `)`, `=`, `;`, `,`, and anything that has no place in such a file.
    Mark,
}

/// The tokens of `text`, in order; spaces are left out.
pub fn tokens(text: &str) -> Vec<(Range<usize>, Kind)> {
    let bytes = text.as_bytes();
    let find = |from: usize, end: &[u8]| {
        bytes[from..].windows(end.len()).position(|w| w == end).map_or(bytes.len(), |i| from + i + end.len())
    };
    let word = |b: u8| b.is_ascii_alphanumeric() || b >= 0x80 || b"_./$:-+*<>@&~#%?![]^|".contains(&b);
    let (mut at, mut out) = (0, Vec::new());
    while at < bytes.len() {
        let rest = &bytes[at..];
        let (end, kind) = match rest[0] {
            b if b.is_ascii_whitespace() => {
                at += 1;
                continue;
            }
            b'/' if rest.starts_with(b"/*") => (find(at + 2, b"*/"), Kind::Comment),
            b'/' if rest.starts_with(b"//") => {
                (rest.iter().position(|b| *b == b'\n').map_or(bytes.len(), |i| at + i), Kind::Comment)
            }
            quote @ (b'"' | b'\'') => {
                let mut end = at + 1;
                while end < bytes.len() && bytes[end] != quote {
                    end += if bytes[end] == b'\\' { 2 } else { 1 };
                }
                ((end + 1).min(bytes.len()), Kind::Quoted)
            }
            b if word(b) => {
                let mut end = at;
                while end < bytes.len() && word(bytes[end]) && !bytes[end..].starts_with(b"/*") {
                    end += 1;
                }
                (end, Kind::Word)
            }
            _ => (at + 1, Kind::Mark),
        };
        // An escape at the end of a broken text may point into a character.
        let end = (end..=text.len()).find(|&i| text.is_char_boundary(i)).unwrap_or(text.len());
        out.push((at..end, kind));
        at = end;
    }
    out
}

/// The contents of a quoted string.
pub fn unquote(token: &str) -> String {
    let inner = token.trim_start_matches(['"', '\'']);
    let inner = inner.strip_suffix(['"', '\'']).unwrap_or(inner);
    if !inner.contains('\\') {
        return inner.to_owned();
    }
    let (mut out, mut escaped) = (String::with_capacity(inner.len()), false);
    for c in inner.chars() {
        match (escaped, c) {
            (false, '\\') => escaped = true,
            (false, c) => out.push(c),
            (true, c) => {
                out.push(match c {
                    'n' => '\n',
                    't' => '\t',
                    c => c,
                });
                escaped = false;
            }
        }
    }
    out
}

/// Deeper than any file Xcode writes.
const MAX_DEPTH: usize = 64;

struct Reader<'t> {
    text: &'t str,
    tokens: Vec<(Range<usize>, Kind)>,
    at: usize,
}

impl Reader<'_> {
    fn mark(&mut self, mark: &str) -> bool {
        let found = self.tokens.get(self.at).is_some_and(|(r, k)| *k == Kind::Mark && &self.text[r.clone()] == mark);
        self.at += usize::from(found);
        found
    }

    fn word(&mut self) -> Option<String> {
        let (range, kind) = self.tokens.get(self.at)?;
        let text = &self.text[range.clone()];
        let word = match kind {
            Kind::Quoted => unquote(text),
            Kind::Word => text.to_owned(),
            _ => return None,
        };
        self.at += 1;
        Some(word)
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        if depth > MAX_DEPTH {
            return None;
        }
        if self.mark("{") {
            return self.entries(depth);
        }
        if self.mark("(") {
            let mut items = Vec::new();
            while !self.mark(")") {
                items.push(self.value(depth + 1)?);
                self.mark(",");
            }
            return Some(Value::List(items));
        }
        self.word().map(Value::Text)
    }

    /// The entries up to the closing brace, which a `.strings` file has none of.
    fn entries(&mut self, depth: usize) -> Option<Value> {
        let mut entries = Vec::new();
        while self.at < self.tokens.len() && !self.mark("}") {
            let key = self.word()?;
            // `"key";` stands for `"key" = "key";`.
            let value = if self.mark("=") { self.value(depth + 1)? } else { Value::Text(key.clone()) };
            self.mark(";");
            entries.push((key, value));
        }
        Some(Value::Map(entries))
    }
}

pub fn parse(text: &str) -> Option<Value> {
    if text.len() > super::MAX_GENERATED_BYTES {
        return None;
    }
    let tokens = tokens(text).into_iter().filter(|(_, kind)| *kind != Kind::Comment).collect();
    let mut reader = Reader { text, tokens, at: 0 };
    // A `.strings` file starts with its first key.
    reader.mark("{");
    reader.entries(0)
}
