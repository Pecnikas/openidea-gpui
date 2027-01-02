//! JSON Lines: every line is a JSON document of its own. Logs and datasets run to hundreds of megabytes, so the lines
//! are read one at a time and [`Records`] remembers what is wrong in which, to look only at those an edit touched.

use crate::complete::{Item, ItemKind, escape};
use crate::value::{Data, Node, Span, Step};
use crate::{Outline, Pick, Problem, Severity, json};
use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

/// Problems after which the rest of a file is left unread: it is most likely something else.
pub const MAX_PROBLEMS: usize = 1000;
/// Bytes of a file that are checked.
pub const MAX_CHECKED: usize = 100 << 20;
/// The same where a schema describes the records: that takes many times longer.
pub const MAX_CHECKED_WITH_SCHEMA: usize = 20 << 20;
/// Problems shown of one line.
const MAX_IN_LINE: usize = 20;
/// How far the end of a value that goes on after its line is looked for.
const MAX_JOINED: usize = 256 << 10;
/// The longest line that is still read at the end of what is checked, in a file that is not held whole.
const MAX_LAST_LINE: usize = 1 << 20;

const fn most_checked(schema: bool) -> usize {
    if schema { MAX_CHECKED_WITH_SCHEMA } else { MAX_CHECKED }
}

/// Bytes to read of a file for [`Records::check_beginning`].
pub const fn read_for(schema: bool) -> usize {
    most_checked(schema) + MAX_LAST_LINE + MAX_JOINED
}

/// Records a Structure view shows: beyond that it is a list nobody reads.
const MAX_RECORDS: usize = 500;
/// Characters of a record shown there.
const PREVIEW: usize = 80;

/// Bytes of other lines read for the keys they have.
const NEARBY: usize = 512 << 10;
/// Lines of a value laid out in a description, and the bytes of one that is laid out at all.
const MAX_SHOWN_LINES: usize = 40;
const MAX_SHOWN_BYTES: usize = 256 << 10;
/// Characters of a string shown there.
const MAX_SHOWN_TEXT: usize = 1000;

/// A text by its lines, without their ends.
pub trait Lines {
    /// At least one; the last one is empty after a line break.
    fn count(&self) -> usize;
    fn from(&self, line: usize) -> Box<dyn Iterator<Item = Cow<'_, str>> + '_>;
    /// The line of a byte.
    fn at_byte(&self, byte: usize) -> usize;
}

/// A text in one piece.
pub struct Text<'t> {
    text: &'t str,
    starts: Vec<usize>,
}

impl<'t> Text<'t> {
    pub fn new(text: &'t str) -> Self {
        let starts = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
        Self { text, starts }
    }

    pub fn start(&self, line: usize) -> usize {
        self.starts[line]
    }

    fn line(&self, line: usize) -> &'t str {
        let rest = &self.text[self.starts[line]..];
        cut(rest.split_once('\n').map_or(rest, |(l, _)| l))
    }
}

impl Lines for Text<'_> {
    fn count(&self) -> usize {
        self.starts.len()
    }

    fn from(&self, line: usize) -> Box<dyn Iterator<Item = Cow<'_, str>> + '_> {
        Box::new((line..self.starts.len()).map(|l| Cow::Borrowed(self.line(l))))
    }

    fn at_byte(&self, byte: usize) -> usize {
        self.starts.partition_point(|s| *s <= byte).saturating_sub(1)
    }
}

impl Lines for ide_text::Document {
    fn count(&self) -> usize {
        self.rope().len_lines()
    }

    fn from(&self, line: usize) -> Box<dyn Iterator<Item = Cow<'_, str>> + '_> {
        Box::new(self.rope().lines_at(line.min(self.count())).map(|slice| match slice.as_str() {
            Some(text) => Cow::Borrowed(text.strip_suffix('\n').unwrap_or(text)),
            // It lies in several pieces of the rope.
            None => {
                let mut text = String::from(slice);
                if text.ends_with('\n') {
                    text.pop();
                }
                Cow::Owned(text)
            }
        }))
    }

    fn at_byte(&self, byte: usize) -> usize {
        self.rope().byte_to_line(byte.min(self.rope().len_bytes()))
    }
}

/// Without the `\r` of a Windows line break.
fn cut(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
}

/// A value without a mistake the parser of [`json`] would report. Reads many times faster, as it keeps nothing.
struct Sound;

impl<'de> Deserialize<'de> for Sound {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Values;
        impl<'de> Visitor<'de> for Values {
            type Value = Sound;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a value")
            }

            fn visit_bool<E>(self, _: bool) -> Result<Sound, E> {
                Ok(Sound)
            }

            fn visit_i64<E>(self, _: i64) -> Result<Sound, E> {
                Ok(Sound)
            }

            fn visit_u64<E>(self, _: u64) -> Result<Sound, E> {
                Ok(Sound)
            }

            fn visit_f64<E>(self, _: f64) -> Result<Sound, E> {
                Ok(Sound)
            }

            fn visit_str<E>(self, _: &str) -> Result<Sound, E> {
                Ok(Sound)
            }

            fn visit_unit<E>(self) -> Result<Sound, E> {
                Ok(Sound)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Sound, A::Error> {
                while items.next_element::<Sound>()?.is_some() {}
                Ok(Sound)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Sound, A::Error> {
                // Most objects have a few keys: a set costs more than looking through them.
                let (mut few, mut many) = (Vec::<Key>::new(), HashSet::new());
                while let Some((key, _)) = entries.next_entry::<Key, Sound>()? {
                    let seen =
                        if few.len() < 16 { few.contains(&key) } else { few.contains(&key) || many.contains(&key) };
                    if seen {
                        return Err(serde::de::Error::custom("duplicate key"));
                    }
                    if few.len() < 16 {
                        few.push(key);
                    } else {
                        many.insert(key);
                    }
                }
                Ok(Sound)
            }
        }
        deserializer.deserialize_any(Values)
    }
}

/// Borrowed unless it has escapes.
#[derive(PartialEq, Eq, Hash)]
struct Key<'de>(Cow<'de, str>);

impl<'de> Deserialize<'de> for Key<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Name;
        impl<'de> Visitor<'de> for Name {
            type Value = Key<'de>;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a key")
            }

            fn visit_borrowed_str<E>(self, key: &'de str) -> Result<Key<'de>, E> {
                Ok(Key(Cow::Borrowed(key)))
            }

            fn visit_str<E>(self, key: &str) -> Result<Key<'de>, E> {
                Ok(Key(Cow::Owned(key.to_owned())))
            }
        }
        deserializer.deserialize_str(Name)
    }
}

fn is_sound(line: &str) -> bool {
    serde_json::from_str::<Sound>(line).is_ok()
}

/// Whether the line ends before its value does.
fn is_cut_off(line: &str) -> bool {
    serde_json::from_str::<IgnoredAny>(line).is_err_and(|e| e.is_eof())
}

#[derive(Clone, Debug)]
struct Found {
    /// The lines of the value: more than one where it goes on after its line.
    lines: usize,
    /// The lines that were read to tell; an edit in them may settle the problem.
    reach: usize,
    /// Spans are bytes of the first line.
    problems: Vec<Problem>,
}

/// Why the lines from some line on were not checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopped {
    /// There are [`MAX_PROBLEMS`] before it.
    Problems,
    /// The file is longer than what is checked.
    Size,
}

/// What is known of the lines of one file. Report every edit to [`Records::edited`], then [`Records::check`] reads the
/// lines it touched.
#[derive(Clone, Debug, Default)]
pub struct Records {
    found: BTreeMap<usize, Found>,
    /// Lines to read again, all of them before `seen`: sorted, apart from each other.
    dirty: Vec<Range<usize>>,
    /// The lines from here on were never read.
    seen: usize,
    stopped: Option<Stopped>,
}

impl Records {
    /// The lines `first..=old_last` became `first..=new_last`.
    pub fn edited(&mut self, first: usize, old_last: usize, new_last: usize) {
        let moved = |line: usize| match line {
            l if l < first => l,
            l if l <= old_last => first,
            l => l - old_last + new_last,
        };
        // To the end of the new lines when the last one is among those replaced.
        let moved_end = |end: usize| match end {
            e if e <= first => e,
            e if e <= old_last + 1 => new_last + 1,
            e => e - old_last + new_last,
        };
        let mut dirty: Vec<Range<usize>> = self.dirty.iter().map(|r| moved(r.start)..moved_end(r.end)).collect();
        if first < self.seen {
            dirty.push(first..new_last + 1);
        }
        let touched = |line: usize, of: &Found| line <= old_last && line + of.reach > first;
        for (line, of) in std::mem::take(&mut self.found) {
            if touched(line, &of) {
                dirty.push(moved(line)..moved_end(line + of.lines));
            } else {
                self.found.insert(moved(line), of);
            }
        }
        if first < self.seen {
            self.seen = moved_end(self.seen);
        }
        self.dirty = merged(dirty);
    }

    /// Everything is read again: a schema describes the records now, or another one.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Reads the lines that changed and those never read. `false` when `cancelled`: what is known is of no use then.
    pub fn check(&mut self, text: &dyn Lines, schema: Option<Pick<'_>>, cancelled: &dyn Fn() -> bool) -> bool {
        self.check_within(text, schema, cancelled, most_checked(schema.is_some()))
    }

    /// [`Self::check`] of the whole lines a longer file begins with, `len` bytes of it. What ends near the last of them
    /// is not checked: a value there may go on after it.
    pub fn check_beginning(
        &mut self,
        text: &dyn Lines,
        len: usize,
        schema: Option<Pick<'_>>,
        cancelled: &dyn Fn() -> bool,
    ) -> bool {
        let most = most_checked(schema.is_some()).min(len.saturating_sub(MAX_JOINED));
        if !self.check_within(text, schema, cancelled, most) {
            return false;
        }
        if self.stopped.is_none() {
            // The last line of the text is the first one that was not read from the file.
            self.seen = self.seen.min(text.count() - 1);
            self.stopped = Some(Stopped::Size);
        }
        true
    }

    fn check_within(
        &mut self,
        text: &dyn Lines,
        schema: Option<Pick<'_>>,
        cancelled: &dyn Fn() -> bool,
        most: usize,
    ) -> bool {
        let count = text.count();
        // The line the limit falls into is still read.
        let end = count.min(text.at_byte(most) + 1);
        self.seen = self.seen.min(count);
        let mut left = self.problem_count();
        for range in std::mem::take(&mut self.dirty) {
            // Pasted garbage: everything after it waits.
            if !self.read(text, range, 2 * MAX_PROBLEMS, &mut left, schema, cancelled) {
                return false;
            }
        }
        if left < MAX_PROBLEMS && self.seen < end {
            let rest = self.seen..end;
            self.seen = end;
            if !self.read(text, rest, MAX_PROBLEMS, &mut left, schema, cancelled) {
                return false;
            }
        }
        let why = if left >= MAX_PROBLEMS { Stopped::Problems } else { Stopped::Size };
        self.stopped = (self.seen < count).then_some(why);
        true
    }

    fn problem_count(&self) -> usize {
        self.found.values().map(|f| f.problems.len()).sum()
    }

    /// Reads `range` until there are `most` problems; lines after that count as never read.
    fn read(
        &mut self,
        text: &dyn Lines,
        range: Range<usize>,
        most: usize,
        known: &mut usize,
        schema: Option<Pick<'_>>,
        cancelled: &dyn Fn() -> bool,
    ) -> bool {
        // A value over several lines may have taken some of these in.
        let covering = self.found.range(..range.start).next_back().map_or(0, |(line, of)| line + of.lines);
        let start = range.start.max(covering);
        if start >= self.seen {
            return true;
        }
        let last = text.count() - 1;
        let mut skip = start;
        for (line, record) in (start..range.end.min(self.seen)).zip(text.from(start)) {
            if line % 64 == 0 && cancelled() {
                return false;
            }
            if line < skip {
                continue;
            }
            if let Some(old) = self.found.remove(&line) {
                *known -= old.problems.len();
            }
            let Some(found) = look(&record, line == last, schema, || text.from(line + 1)) else { continue };
            skip = line + found.lines;
            for inside in line + 1..skip {
                if let Some(old) = self.found.remove(&inside) {
                    *known -= old.problems.len();
                }
            }
            // It may end after the lines that were asked for, or after what was read.
            self.seen = self.seen.max(skip);
            *known += found.problems.len();
            self.found.insert(line, found);
            if *known >= most {
                self.found.split_off(&skip);
                self.seen = skip;
                *known = self.problem_count();
                return true;
            }
        }
        true
    }

    /// The problems with their lines; spans are bytes of the line.
    pub fn problems(&self) -> impl Iterator<Item = (usize, &Problem)> {
        self.found.iter().flat_map(|(line, of)| of.problems.iter().map(|p| (*line, p)))
    }

    /// The first line that was not checked, and why.
    pub fn stopped(&self) -> Option<(usize, Stopped)> {
        Some((self.seen, self.stopped?))
    }

    /// What tells it at that line.
    pub fn stop_notice(&self, schema: bool) -> Option<(usize, Problem)> {
        let (line, why) = self.stopped()?;
        let message = match why {
            Stopped::Problems => format!("Not checked from here on: there are {MAX_PROBLEMS} problems before."),
            Stopped::Size => {
                let most = most_checked(schema) >> 20;
                format!("Not checked from here on: only the first {most} MB of a file are checked.")
            }
        };
        let problem = Problem { severity: Severity::Hint, ..Problem::error(0..0, message, "not-checked") };
        Some((line, problem))
    }
}

/// Sorts the ranges and joins those that touch.
fn merged(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.sort_by_key(|r| r.start);
    let mut out: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match out.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => out.push(range),
        }
    }
    out
}

/// What is wrong in `line`; `None` when nothing is. `last`: no line break follows it.
fn look<'t>(
    line: &str,
    last: bool,
    schema: Option<Pick<'_>>,
    next: impl FnOnce() -> Box<dyn Iterator<Item = Cow<'t, str>> + 't>,
) -> Option<Found> {
    let text = line.trim_start_matches('\u{feff}');
    if text.trim_matches([' ', '\t', '\r']).is_empty() {
        return None;
    }
    let sound = is_sound(text);
    if sound && schema.is_none() {
        return None;
    }
    let one =
        |problems: Vec<Problem>, reach: usize| (!problems.is_empty()).then_some(Found { lines: 1, reach, problems });
    let (node, mut problems) = json::parse(line, false);
    if !problems.iter().any(|p| p.severity == Severity::Error) {
        if let (Some(node), Some(pick)) = (node, schema)
            && let Some(schema) = pick(&node)
        {
            problems.extend(schema.validate(&node, Severity::Warning));
            problems.sort_by_key(|p| (p.span.start, p.span.end));
        }
        problems.truncate(MAX_IN_LINE);
        return one(problems, 1);
    }
    let mut reach = 1;
    if is_cut_off(text) {
        let end = line.trim_end().len();
        if last {
            // A log that is being written: the rest is on its way.
            let message = "The last record is not complete yet.";
            let problem = Problem { severity: Severity::Hint, ..Problem::error(0..end, message, "incomplete-record") };
            return one(vec![problem], 1);
        }
        let (lines, whole) = joined(text, next());
        if whole {
            let message = format!("This value takes {lines} lines: a record of JSON Lines takes one.");
            let problems = vec![Problem::error(0..end, message, "several-lines")];
            return Some(Found { lines, reach: lines, problems });
        }
        reach = lines;
    }
    one(shaped(line, problems), reach)
}

/// The problems of a line in the words of the format.
fn shaped(line: &str, mut problems: Vec<Problem>) -> Vec<Problem> {
    // What does not start as a value at all is one mistake, not two.
    if problems.first().is_some_and(|p| matches!(p.code, "value-expected" | "value")) {
        problems.truncate(1);
    }
    for problem in &mut problems {
        if problem.code == "end-of-file" {
            let rest = line[problem.span.start..].trim();
            (problem.message, problem.code) = match rest.as_bytes().first() {
                Some(b',') if rest.len() == 1 => ("Records are not separated by commas.".into(), "comma"),
                Some(b'{' | b'[' | b'"') => {
                    ("A line holds one record: this one belongs on the next line.".into(), "records")
                }
                _ => ("A line holds one record, and nothing after it.".into(), "records"),
            };
        }
        if problem.span.is_empty() {
            let at = problem.span.start;
            let at =
                if at >= line.trim_end().len() { 0 } else { at + line[at..].len() - line[at..].trim_start().len() };
            problem.span = at..at + line[at..].chars().next().map_or(0, char::len_utf8);
        }
    }
    problems.truncate(MAX_IN_LINE);
    problems
}

/// The number of lines from `first` on until every bracket is closed, and whether they are a value together.
fn joined<'t>(first: &str, next: impl Iterator<Item = Cow<'t, str>>) -> (usize, bool) {
    let mut depth = 0i64;
    let mut whole = String::new();
    let (mut lines, mut read) = (0, 0);
    for line in std::iter::once(Cow::Owned(first.to_owned())).chain(next) {
        lines += 1;
        read += line.len() + 1;
        let (mut quoted, mut escaped) = (false, false);
        for byte in line.bytes() {
            match byte {
                _ if escaped => escaped = false,
                b'\\' if quoted => escaped = true,
                b'"' => quoted = !quoted,
                b'{' | b'[' if !quoted => depth += 1,
                b'}' | b']' if !quoted => depth -= 1,
                _ => {}
            }
        }
        // No string goes on after its line.
        if quoted || depth < 0 || read > MAX_JOINED {
            break;
        }
        whole.push_str(&line);
        whole.push('\n');
        if depth == 0 {
            return (lines, lines > 1 && serde_json::from_str::<IgnoredAny>(&whole).is_ok());
        }
    }
    (lines, false)
}

/// Every problem of a text, by place.
pub(crate) fn check(text: &str, schema: Pick<'_>, cancelled: &dyn Fn() -> bool) -> Vec<Problem> {
    let lines = Text::new(text);
    let mut records = Records::default();
    // Whether anything describes the records is known from any of them.
    let described = schema(&Node::new(0..0, Data::Missing)).is_some();
    if !records.check(&lines, described.then_some(schema), cancelled) {
        return Vec::new();
    }
    let place = |(line, mut problem): (usize, Problem)| {
        let start = lines.start(line);
        problem.span = start + problem.span.start..start + problem.span.end;
        problem
    };
    let notice = records.stop_notice(described);
    records.problems().map(|(l, p)| (l, p.clone())).chain(notice).map(place).collect()
}

/// Spaces at the ends of a line go, and all but one of several between two tokens: `{"a": 1}` stays as its writer
/// lays records out, and a record stays on its line. Lines with mistakes are left alone.
pub(crate) fn format(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let (body, end) = match line.strip_suffix('\r') {
            Some(body) => (body, "\r"),
            None => (line, ""),
        };
        if is_sound(body) {
            tidy(body, &mut out);
        } else if !body.trim().is_empty() {
            out.push_str(body);
        }
        out.push_str(end);
    }
    out
}

fn tidy(line: &str, out: &mut String) {
    let (bytes, mut at) = (line.trim().as_bytes(), 0);
    let line = line.trim();
    let blank = |b: u8| matches!(b, b' ' | b'\t');
    while at < bytes.len() {
        let start = at;
        match bytes[at] {
            b'"' => {
                at += 1;
                while bytes[at] != b'"' {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                at += 1;
                out.push_str(&line[start..at]);
            }
            b if blank(b) => {
                while blank(bytes[at]) {
                    at += 1;
                }
                // One stays after a comma or a colon.
                if matches!(bytes[start - 1], b',' | b':') {
                    out.push(' ');
                }
            }
            _ => {
                while at < bytes.len() && bytes[at] != b'"' && !blank(bytes[at]) {
                    at += 1;
                }
                out.push_str(&line[start..at]);
            }
        }
    }
}

/// An entry for each record: its line and how it begins.
/// A record over several lines, to be read; `None` when `line` is not one JSON value.
pub fn laid_out(line: &str) -> Option<String> {
    let line = cut(line);
    is_sound(line).then(|| json::format(line, "  ")).flatten()
}

pub(crate) fn outline(text: &str) -> Vec<Outline> {
    let lines = Text::new(text);
    let mut out = Vec::new();
    for (i, line) in Lines::from(&lines, 0).enumerate() {
        let body = line.trim_start_matches('\u{feff}').trim();
        if body.is_empty() {
            continue;
        }
        let start = lines.start(i);
        let span = start..start + line.len();
        if out.len() == MAX_RECORDS {
            let more = Some(format!("more lines, from {}", i + 1));
            out.push(Outline {
                name: "…".into(),
                detail: more,
                span: span.clone(),
                name_span: start..start,
                children: Vec::new(),
            });
            break;
        }
        let mut shown: String = body.chars().take(PREVIEW).collect();
        if shown.len() < body.len() {
            shown.push('…');
        }
        let name_span = start..start;
        out.push(Outline { name: (i + 1).to_string(), detail: Some(shown), span, name_span, children: Vec::new() });
    }
    out
}

/// The line `offset` is in: its start and its text.
pub(crate) fn line_at(text: &str, offset: usize) -> (usize, &str) {
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    (start, cut(&text[start..end.max(start)]))
}

/// The keys that other records have at `path`, those of the nearest ones first, with a value of each.
fn keys_elsewhere(text: &str, line: Range<usize>, path: &[Step]) -> Vec<(String, Node)> {
    let mut found: Vec<(String, Node)> = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |record: &str| {
        // One that has errors still has keys; one of a megabyte is not worth the wait.
        if record.len() > NEARBY / 4 {
            return;
        }
        let Some(root) = json::parse(record, false).0 else { return };
        let mut nodes = vec![&root];
        for step in path {
            nodes = nodes
                .into_iter()
                .flat_map(|node| match (step, &node.data) {
                    (Step::Key(key), _) => node.get(key).into_iter().collect::<Vec<_>>(),
                    // The items of a list look alike.
                    (Step::Index(_), Data::Array(items)) => items.iter().take(20).collect(),
                    _ => Vec::new(),
                })
                .collect();
        }
        for entry in nodes.into_iter().flat_map(Node::entries) {
            if seen.insert(entry.key.clone()) {
                found.push((entry.key.clone(), entry.value.clone()));
            }
        }
    };
    // Whole lines on both sides.
    let mut after = text[line.end..].split('\n').skip(1);
    let mut before = text[..line.start].trim_end_matches('\n').rsplit('\n');
    let (mut read, mut open) = (0, true);
    while read < NEARBY && open {
        open = false;
        for record in [before.next(), after.next()].into_iter().flatten() {
            open = true;
            read += record.len() + 1;
            add(record);
        }
    }
    found
}

/// Completion in a record: what the schema offers, then the keys of other records.
pub(crate) fn complete(text: &str, offset: usize, schema: Pick<'_>) -> Vec<Item> {
    let (start, line) = line_at(text, offset);
    let at = (offset - start).min(line.len());
    let mut items = crate::complete::in_json(line, at, schema, &|path| {
        keys_elsewhere(text, start..start + line.len(), path)
            .into_iter()
            .map(|(key, value)| {
                let seed = match &value.data {
                    Data::String(_) => "\"$1\"",
                    Data::Array(_) => "[$1]",
                    Data::Object(_) => "{$1}",
                    _ => "$1",
                };
                (key, kind(&value), seed)
            })
            .collect()
    });
    for item in &mut items {
        item.replace = start + item.replace.start..start + item.replace.end;
    }
    items
}

fn kind(value: &Node) -> &'static str {
    match &value.data {
        Data::String(_) => "string",
        Data::Number(_) => "number",
        Data::Bool(_) => "boolean",
        Data::Array(_) => "array",
        Data::Object(_) => "object",
        Data::Null => "null",
        Data::Missing => "",
    }
}

/// What the schema says, where the value is in its record, and the value: text without its escapes, an object or a list
/// laid out over several lines.
pub(crate) fn hover(text: &str, offset: usize, schema: Pick<'_>) -> Option<(Span, String)> {
    use crate::value::PlaceKind;
    let (start, line) = line_at(text, offset);
    let at = (offset - start).min(line.len());
    let root = json::parse(line, false).0?;
    if at < root.span.start || at > root.span.end {
        return None;
    }
    let place = root.locate(at)?;
    let mut path = place.path;
    let (span, value) = match place.kind {
        PlaceKind::Key(entry) => {
            path.push(Step::Key(entry.key.clone()));
            (entry.key_span.clone(), &entry.value)
        }
        PlaceKind::Value(node) => (node.span.clone(), node),
    };
    let mut parts: Vec<String> = Vec::new();
    parts.extend(crate::complete::hover_json(&root, at, schema).map(|(_, about)| about));
    if !path.is_empty() {
        parts.push(format!("`{}`", shown_path(&path).replace('`', "'")));
    }
    let source = &line[value.span.clone()];
    match &value.data {
        Data::Missing => {}
        Data::String(s) => {
            let mut shown: String = s.chars().take(MAX_SHOWN_TEXT).collect();
            if shown.len() < s.len() {
                shown.push('…');
            }
            parts.push(fenced("text", &shown));
        }
        Data::Object(_) | Data::Array(_) if source.len() <= MAX_SHOWN_BYTES => {
            let laid = json::format(source, "  ").unwrap_or_else(|| source.chars().take(MAX_SHOWN_TEXT).collect());
            let mut shown: Vec<&str> = laid.lines().take(MAX_SHOWN_LINES).collect();
            if laid.lines().nth(MAX_SHOWN_LINES).is_some() {
                shown.push("…");
            }
            parts.push(fenced("json", &shown.join("\n")));
        }
        Data::Object(entries) => parts.push(format!("{} keys, {} KB", entries.len(), source.len() >> 10)),
        Data::Array(items) => parts.push(format!("{} items, {} KB", items.len(), source.len() >> 10)),
        _ => parts.push(fenced("json", source)),
    }
    (!parts.is_empty()).then(|| (start + span.start..start + span.end, parts.join("\n\n")))
}

fn fenced(language: &str, text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{language}\n{text}\n{fence}")
}

/// `user.tags[0]`, `["a b"].c`.
fn shown_path(path: &[Step]) -> String {
    let mut out = String::new();
    for step in path {
        match step {
            Step::Index(i) => out.push_str(&format!("[{i}]")),
            Step::Key(key)
                if !key.is_empty() && key.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '$')) =>
            {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(key);
            }
            Step::Key(key) => out.push_str(&format!("[{}]", serde_json::Value::from(key.as_str()))),
        }
    }
    out
}

/// A key found in another record, as an item.
pub(crate) fn key_item(key: &str, kind: &str, insert: String, replace: &Span) -> Item {
    Item {
        label: key.to_owned(),
        kind: ItemKind::Property,
        detail: (!kind.is_empty()).then(|| kind.to_owned()),
        documentation: None,
        insert,
        replace: replace.clone(),
        deprecated: false,
        required: false,
    }
}

/// `"key"` in a snippet.
pub(crate) fn quoted_key(key: &str) -> String {
    escape(&serde_json::Value::from(key).to_string())
}

#[cfg(test)]
mod tests;
