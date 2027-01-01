//! The tests of ScalaTest's spec styles: FlatSpec (`"A Stack" should "pop" in {`), WordSpec (`"A Stack" when {`),
//! FunSpec (`describe` / `it`) and FreeSpec (`"A Stack" - {`). The forms don't overlap, so the class's base (often
//! the project's own `UnitSpec`) doesn't have to tell the style.

use super::patterns;
use crate::edit::actions::line_start;
use regex::{Captures, Regex};
use std::sync::LazyLock;

pub struct Spec {
    /// Offset of the statement.
    pub pos: usize,
    /// The scopes and the test as ScalaTest's reporter prints them; joined by a space, the test's name.
    pub path: Vec<String>,
    /// A scope: the full names of the tests in it.
    pub tests: Option<Vec<String>>,
}

// Matched against the masked text: a string keeps its first quotes, its contents are spaces.
const STRING: &str = r#""[" ]*(?:[^\S ]\s*)?"#;
const PARENS: &str = r"\((?:[^()]|\((?:[^()]|\([^()]*\))*\))*\)";
// The line's end belongs to the match, not to the `:` that opens an indented body.
const OPENS: &str = r"(?:\{|:[^\S\n]*\n)";
const DECLARATION: &str = "(?:import|val|var|def|lazy|implicit|given|override|private|protected|final|sealed|abstract|type|class|object|trait|case)";

static TAGS: LazyLock<String> = LazyLock::new(|| format!(r"(?:taggedAs\s*(?:[\w.]+\s*)?(?:{PARENS}\s*)?)?"));

patterns! {
    FLAT = &format!(r"^(?:({STRING})|(?:it|they|ignore)\s+)(should|must|can)\s+({STRING}){}(in|ignore|is)\b", *TAGS);
    SUBJECT = &format!(r"^({STRING})(?:should|must|can)\s+[^\s{{:]");
    BEHAVIOR = &format!(r"^behavior(?:\s+of\s+|\.of\s*\(\s*)({STRING})");
    WORDS = &format!(r"^(?:({STRING})|(?:it|they)\s+)(when|should|must|can|which|that)\s*{OPENS}");
    DESCRIBE = &format!(r"^describe\s*\(\s*({STRING})\)\s*{OPENS}");
    FREE = &format!(r"^({STRING})-\s*{OPENS}");
    IN = &format!(r"^({STRING}){}(in|ignore|is)\b", *TAGS);
    IT = &format!(r"^(it|they|ignore)\s*\(\s*({STRING})[,)]");
    NO_SUBJECT = &format!(r"^(?:(?:it|they|ignore|{DECLARATION})\b|@)");
    // A statement that gives a FlatSpec another subject, one the patterns above can't read.
    OTHER_SUBJECT = r"^(?:behavior\b|(?:[^\n(){}\[\]]|\([^()\n]*\))*\s(?:should|must|can)\s+[^\s=:])";
    // Anything that looks like a test, for the ones whose name is computed or shared.
    TEST_LIKE = r#"(?m)["\w)\]]\s+in(?:\s*[{(]|\s+\w|:[^\S\n]*$)|\b(?:it|they)\s*\(|\bbehave\s+like\b"#;
    // Statements that register no tests; any other one might, by calling a method with shared tests.
    NO_TESTS = &format!(r"^(?:(?:{DECLARATION}|before|after|info|note|alert|markup|pending|println)\b|@|\w+\s*=[^=])");
    LITERAL = r#"^"((?:[^"\\\n]|\\.)*)""#;
    HEADING_GOES_ON = r"^\s*(?:extends\b|with\b|[{(,])";
    HEADING_OPEN = r"(?:\b(?:extends|with)|,)\s*$";
    INDENTED = r"^:[^\S\n]*\n";
}

/// The longest list of names a scope may run: Windows limits a command to 8191 characters.
const MAX_NAMES: usize = 7000;
/// Scopes nested deeper than this aren't read.
const MAX_DEPTH: usize = 50;

fn closer(open: u8) -> Option<u8> {
    match open {
        b'{' => Some(b'}'),
        b'(' => Some(b')'),
        b'[' => Some(b']'),
        _ => None,
    }
}

/// The offset of the bracket closing the one at `open`, or `end`.
fn closing(code: &str, open: usize, end: usize) -> usize {
    let mut stack = Vec::new();
    for (i, b) in code.as_bytes()[..end].iter().enumerate().skip(open) {
        if let Some(close) = closer(*b) {
            stack.push(close);
        } else if stack.last() == Some(b) {
            stack.pop();
            if stack.is_empty() {
                return i;
            }
        }
    }
    end
}

fn column_of(code: &str, pos: usize) -> usize {
    pos - line_start(code, pos)
}

/// The end of an indented (Scala 3) block opened by the `:` at `colon` in a statement at `column`.
fn indented_end(code: &str, colon: usize, column: usize, end: usize) -> usize {
    let mut at = colon;
    while let Some(line) = code[at..end].find('\n').map(|n| at + n) {
        let rest = &code[line + 1..];
        let text = rest.trim_start_matches(|c: char| c != '\n' && c.is_whitespace());
        if !text.is_empty() && !text.starts_with('\n') && rest.len() - text.len() <= column {
            return line;
        }
        at = line + 1;
    }
    end
}

/// The body of the class declared at `pos`, whose heading can span lines, when it has one.
pub fn class_body(code: &str, pos: usize) -> Option<(usize, usize)> {
    let mut i = pos;
    while i < code.len() {
        match code.as_bytes()[i] {
            b'{' => return Some((i + 1, closing(code, i, code.len()))),
            b'(' | b'[' => i = closing(code, i, code.len()),
            b':' if INDENTED.is_match(&code[i..]) => {
                return Some((i + 1, indented_end(code, i, column_of(code, pos), code.len())));
            }
            b'\n' if !HEADING_GOES_ON.is_match(&code[i..]) && !HEADING_OPEN.is_match(&code[pos..i]) => return None,
            _ => {}
        }
        i += 1;
    }
    None
}

/// The tests and scopes in the class body from `start` to `end` of `text`; `code` is its masked form. A name that isn't
/// a plain string gets no test, and a scope with such a test gets no entry: its tests can't be listed.
pub fn specs(text: &str, code: &str, start: usize, end: usize) -> Vec<Spec> {
    let mut reader = Reader { text, code, out: Vec::new(), known: 0 };
    reader.read(start, end, &[], "", 0);
    reader.out
}

struct Reader<'a> {
    text: &'a str,
    code: &'a str,
    out: Vec<Spec>,
    /// The test statements read so far, minus the calls that may register others.
    known: i64,
}

/// The `behavior of` whose tests are being read.
struct Behavior {
    spec: usize,
    tests: Vec<String>,
    from: usize,
    known: i64,
}

/// A body being read.
struct Body<'a> {
    path: &'a [String],
    /// The word before the names in this scope (`should` in `"A Stack" should {`).
    verb: &'a str,
    to: usize,
    depth: usize,
    all: Vec<String>,
    /// What `it` stands for, when it can be read.
    subject: Option<String>,
    behavior: Option<Behavior>,
}

impl Body<'_> {
    fn own(&self, name: Option<String>) -> Option<String> {
        name.filter(|n| !n.is_empty()).map(|n| format!("{} {n}", self.verb).trim().to_owned())
    }
}

impl<'a> Reader<'a> {
    fn matches(&self, re: &Regex, pos: usize) -> Option<Captures<'a>> {
        let code = self.code;
        re.captures(&code[pos..])
    }

    /// The value of the string starting at `pos`, when it is one to run a test by.
    fn string_at(&self, pos: usize) -> Option<String> {
        let rest = &self.text[pos..];
        if let Some(raw) = rest.strip_prefix("\"\"\"") {
            let line = raw.lines().next()?;
            let mut end = line.find("\"\"\"")?;
            while line[end + 1..].starts_with("\"\"\"") {
                end += 1;
            }
            return Some(line[..end].trim().to_owned());
        }
        let value = LITERAL.captures(rest)?[1].replace('\t', "\\t").replace("\\'", "'");
        serde_json::from_str::<String>(&format!("\"{value}\"")).ok().map(|s| s.trim().to_owned())
    }

    /// Whether `tests` can stand for the scope: they are all the tests from `from` to `to`; `before`: `known` at `from`.
    fn complete(&self, tests: &[String], from: usize, to: usize, before: i64) -> bool {
        let quoted = |t: &String| serde_json::to_string(t).map_or(MAX_NAMES, |s| s.len());
        !tests.is_empty()
            && tests.iter().map(|t| quoted(t) + 6).sum::<usize>() <= MAX_NAMES
            && TEST_LIKE.find_iter(&self.code[from..to]).count() as i64 <= self.known - before
    }

    fn end_behavior(&mut self, body: &mut Body, at: usize) {
        let Some(b) = body.behavior.take() else { return };
        if self.complete(&b.tests, b.from, at, b.known) {
            self.out[b.spec].tests = Some(b.tests);
        } else {
            self.out.remove(b.spec);
        }
    }

    fn add(&mut self, body: &mut Body, pos: usize, names: [Option<String>; 2], ignored: bool) {
        let [Some(first), Some(second)] = names else { return };
        self.known += 1;
        if ignored {
            return;
        }
        let names = [first, second].into_iter().filter(|n| !n.is_empty());
        let path: Vec<String> = body.path.iter().cloned().chain(names).collect();
        let full = path.join(" ");
        self.out.push(Spec { pos, path, tests: None });
        if let Some(b) = &mut body.behavior {
            b.tests.push(full.clone());
        }
        body.all.push(full);
    }

    /// Reads the statement at `pos` and returns where to go on: past what it matched, or its scope. `continued`: the
    /// line is deeper than the body's first one, so it may belong to the statement above.
    fn statement(&mut self, body: &mut Body, pos: usize, continued: bool) -> usize {
        let quote = |m: &Captures| m[0].find('"').map(|q| pos + q);
        if let Some(name) = self.matches(&BEHAVIOR, pos).and_then(|m| Some(pos + m.get(1)?.start())) {
            self.end_behavior(body, pos);
            body.subject = self.string_at(name);
            let Some(subject) = body.subject.clone().filter(|s| !s.is_empty()) else { return pos };
            let path = body.path.iter().cloned().chain([subject]).collect();
            self.out.push(Spec { pos, path, tests: None });
            let spec = self.out.len() - 1;
            body.behavior = Some(Behavior { spec, tests: Vec::new(), from: pos, known: self.known });
            return pos;
        }
        if let Some(m) = self.matches(&FLAT, pos) {
            let (own, ignored) = (m.get(1).is_some(), m[0].starts_with("ignore"));
            let name = self.string_at(pos + m.get(3).map_or(0, |n| n.start())).filter(|n| !n.is_empty());
            let name = name.map(|n| format!("{} {n}", &m[2]));
            let (runs, after) = (&m[4] == "in", pos + m[0].len() - 1);
            if own {
                self.end_behavior(body, pos);
                body.subject = self.string_at(pos);
            }
            if runs {
                self.add(body, pos, [body.subject.clone(), name], ignored);
            }
            return after;
        }
        let scope = self.matches(&WORDS, pos).map(|m| (m[2].to_owned(), quote(&m), m[0].len(), m[0].ends_with('\n')));
        let scope = scope.or_else(|| {
            let m = self.matches(&DESCRIBE, pos).or_else(|| self.matches(&FREE, pos))?;
            Some((String::new(), quote(&m), m[0].len(), m[0].ends_with('\n')))
        });
        if let Some((word, quote, len, line_end)) = scope {
            let open = pos + len - 1 - usize::from(line_end);
            return self.scope(body, pos, open, &word, quote);
        }
        if let Some(m) = self.matches(&IN, pos) {
            let (runs, after) = (&m[2] == "in", pos + m[0].len() - 1);
            if runs {
                let name = body.own(self.string_at(pos));
                self.add(body, pos, [Some(String::new()), name], false);
            }
            return after;
        }
        if let Some(m) = self.matches(&IT, pos) {
            if &m[1] != "ignore" {
                let name = body.own(quote(&m).and_then(|q| self.string_at(q)));
                self.add(body, pos, [Some(String::new()), name], false);
            }
        } else if continued {
            return pos;
        } else if self.matches(&SUBJECT, pos).is_some() {
            self.end_behavior(body, pos);
            body.subject = self.string_at(pos);
        } else if self.matches(&NO_SUBJECT, pos).is_none() && self.matches(&OTHER_SUBJECT, pos).is_some() {
            self.end_behavior(body, pos);
            body.subject = None;
        } else if self.matches(&NO_TESTS, pos).is_none() {
            self.known -= 1;
        }
        pos
    }

    /// Reads the scope of the statement at `pos`, whose body opens at `open`; returns its end.
    fn scope(&mut self, body: &mut Body, pos: usize, open: usize, word: &str, quote: Option<usize>) -> usize {
        // `it` repeats the scope before it, which only a top-level one can.
        let name = match quote {
            Some(q) => self.string_at(q),
            None if body.path.is_empty() => body.subject.clone(),
            None => None,
        };
        let joined = matches!(word, "which" | "that");
        if !word.is_empty() && quote.is_some() {
            body.subject = name.clone().map(|n| if joined && !n.is_empty() { format!("{n} {word}") } else { n });
        }
        let close = if self.code.as_bytes()[open] == b'{' {
            closing(self.code, open, body.to)
        } else {
            indented_end(self.code, open, column_of(self.code, pos), body.to)
        };
        if name.is_none() || body.depth >= MAX_DEPTH {
            return close;
        }
        let mut own = body.own(name).unwrap_or_default();
        if joined {
            own = format!("{own} {word}").trim().to_owned();
        }
        let path: Vec<String> = body.path.iter().cloned().chain(Some(own).filter(|o| !o.is_empty())).collect();
        self.out.push(Spec { pos, path: path.clone(), tests: None });
        let (spec, before) = (self.out.len() - 1, self.known);
        let tests = self.read(open + 1, close, &path, if joined { "" } else { word }, body.depth + 1);
        body.all.extend(tests.iter().cloned());
        if !path.is_empty() && self.complete(&tests, open + 1, close, before) {
            self.out[spec].tests = Some(tests);
        } else {
            self.out.remove(spec);
        }
        close
    }

    /// Reads the body from `from` to `to` and returns the tests found.
    fn read(&mut self, from: usize, to: usize, path: &[String], verb: &str, depth: usize) -> Vec<String> {
        let code: &'a [u8] = self.code.as_bytes();
        let subject = Some(String::new());
        let mut body = Body { path, verb, to, depth, all: Vec::new(), subject, behavior: None };
        // The columns of the body's first line, of the last line, and of a line ending in `=` above.
        let (mut column, mut last, mut definition) = (None, 0, None::<usize>);
        let (mut continued, mut skipped) = (false, false);
        let mut pos = from;
        while pos < to {
            if code[pos].is_ascii_whitespace() || code[pos] == b';' || !self.code.is_char_boundary(pos) {
                pos += 1;
                continue;
            }
            let at = column_of(self.code, pos);
            if code[pos - at..pos].iter().all(u8::is_ascii_whitespace) {
                continued = at > *column.get_or_insert(at);
                let before = code[from.min(pos)..pos].iter().rfind(|b| !b.is_ascii_whitespace());
                if before == Some(&b'=') {
                    definition = Some(last);
                } else if definition.is_some_and(|d| at <= d) {
                    definition = None;
                }
                last = at;
                // A definition's body, or the rest of a name (`"a long " +`). In an indented body, deeper lines are
                // also a block of a scope or method that wasn't read.
                let braces = from.checked_sub(1).is_some_and(|open| code[open] == b'{');
                skipped = before == Some(&b'+') || definition.is_some() || continued && !braces;
            }
            if !skipped {
                pos = self.statement(&mut body, pos, continued);
            }
            // The rest of the statement's line, past the blocks it opens.
            while pos < to && !matches!(code[pos], b'\n' | b';') {
                if closer(code[pos]).is_some() {
                    pos = closing(self.code, pos, to);
                }
                pos += 1;
            }
        }
        self.end_behavior(&mut body, to);
        body.all
    }
}
