//! The folder a C or C++ compiler ran in, which its relative paths start from. make prints the
//! folders it enters to stdout, the compilers write to stderr, and parallel jobs mix the output of
//! several folders: what was printed last does not tell where a message comes from. The compiler
//! prints the source line below its message, so the folder is the one whose file has that line.
//!
//! clang writes a message in pieces, so between it and its source line there may be messages and
//! source lines of other jobs: each source line is given to the message with its line number.

use super::parse::{DirectoryChange, RawMessage, directory_change, path_line_col};
use super::{Lines, normalize};
use std::cmp::Reverse;
use std::path::{Path, PathBuf};

/// How many messages of other jobs may come between a message and its source line.
const MIXED_MESSAGES: usize = 64;
/// How many printed lines are kept for messages that wait for their folder.
const KEPT_LINES: usize = 1000;

/// The source line printed below a message, without white space: compilers expand tabs.
struct Excerpt {
    /// Its line number, when printed (`   12 | …`).
    line: Option<u32>,
    text: String,
    /// The number of the message printed last before it.
    after: usize,
    /// It was given to its message.
    taken: bool,
}

fn squash(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

impl Excerpt {
    fn read(line: &str, after: usize) -> Option<Self> {
        let numbered = line.split_once(" |").and_then(|(n, text)| Some((n.trim().parse().ok()?, text)));
        let (line, text) = match numbered {
            Some((n, text)) => (Some(n), squash(text)),
            None if path_line_col(line).is_some() => return None,
            None => (None, squash(line)),
        };
        (!text.is_empty()).then_some(Excerpt { line, text, after, taken: false })
    }
}

/// A folder that has a file of a message's name.
struct Place {
    dir: PathBuf,
    /// The line of the message in that file, as [`Excerpt::text`].
    text: Option<String>,
    /// The file has the position of the message.
    reached: bool,
}

impl Place {
    fn of(dir: &Path, raw: &RawMessage, lines: &mut Lines) -> Option<Self> {
        let path = normalize(&dir.join(raw.path.as_deref()?));
        if !path.is_file() {
            return None;
        }
        let text = raw.line.and_then(|n| n.checked_sub(1)).and_then(|n| lines.line(&path, n));
        // gcc counts a tab as up to eight columns. A message can point behind the end of its line.
        let width = |text: &str| text.chars().map(|c| if c == '\t' { 8 } else { c.len_utf8() }).sum::<usize>();
        let reached = text.is_some_and(|text| raw.col.is_none_or(|col| col as usize <= width(text) + 1));
        Some(Place { dir: dir.to_path_buf(), text: text.map(squash), reached })
    }
}

/// A message whose source line has not been printed, or is in no folder known so far.
struct Waiting {
    number: usize,
    raw: RawMessage,
    /// Where the build tool worked when it arrived.
    current: PathBuf,
    /// Where it may come from: first `current`, then the folders entered last.
    places: Vec<Place>,
}

/// A message with the folder its path starts from.
pub(in crate::compile) type Placed = (RawMessage, PathBuf);

pub(in crate::compile) struct Folders {
    /// The step's own folder, and every folder the build tool entered.
    known: Vec<PathBuf>,
    /// The folders entered and not left yet.
    open: Vec<PathBuf>,
    /// In the order they were printed.
    waiting: Vec<Waiting>,
    /// What was printed since the first message that waits.
    printed: Vec<Excerpt>,
    /// The number of the last message.
    messages: usize,
}

impl Folders {
    pub(in crate::compile) fn new(start: &Path) -> Self {
        let known = vec![start.to_path_buf()];
        Folders { known, open: Vec::new(), waiting: Vec::new(), printed: Vec::new(), messages: 0 }
    }

    pub(in crate::compile) fn current(&self) -> &Path {
        self.open.last().unwrap_or(&self.known[0])
    }

    /// Takes a message of the compiler. One with a relative path waits for its source line in
    /// [`Self::follow`], or for [`Self::finish`].
    pub(in crate::compile) fn place(&mut self, raw: RawMessage, lines: &mut Lines) -> Option<Placed> {
        let current = self.current().to_path_buf();
        if raw.path.as_deref().is_none_or(|p| Path::new(p).is_absolute()) {
            return Some((raw, current));
        }
        self.messages += 1;
        let others = self.known.iter().rev().filter(|dir| **dir != current);
        let places = std::iter::once(&current).chain(others).filter_map(|dir| Place::of(dir, &raw, lines)).collect();
        self.waiting.push(Waiting { number: self.messages, raw, current, places });
        (self.waiting.len() > MIXED_MESSAGES).then(|| Self::guess(self.waiting.remove(0)))
    }

    /// Follows a line of the build: a folder make enters, or the source line of a message.
    pub(in crate::compile) fn follow(&mut self, line: &str, lines: &mut Lines) -> Vec<Placed> {
        let first = match directory_change(line) {
            Some(DirectoryChange::Enter(dir)) => {
                let dir = normalize(&self.current().join(dir));
                self.open.push(dir.clone());
                if self.known.contains(&dir) {
                    return Vec::new();
                }
                for w in &mut self.waiting {
                    w.places.extend(Place::of(&dir, &w.raw, lines));
                }
                self.known.push(dir);
                0
            }
            Some(DirectoryChange::Leave(dir)) => {
                // Parallel jobs do not leave their folders in the order they entered them.
                let left = self.open.iter().rposition(|open| *open == normalize(Path::new(dir)));
                if let Some(at) = left.or(self.open.len().checked_sub(1)) {
                    self.open.remove(at);
                }
                return Vec::new();
            }
            None if self.waiting.is_empty() => {
                self.printed.clear();
                return Vec::new();
            }
            None => {
                let Some(excerpt) = Excerpt::read(line, self.messages) else { return Vec::new() };
                if self.printed.len() == KEPT_LINES {
                    self.printed.remove(0);
                }
                self.printed.push(excerpt);
                self.printed.len() - 1
            }
        };
        (first..self.printed.len()).filter_map(|at| self.give(at, lines)).collect()
    }

    /// Gives a printed line to the message it is the source line of: the last one before it that fits.
    fn give(&mut self, at: usize, lines: &mut Lines) -> Option<Placed> {
        let excerpt = self.printed.get(at).filter(|e| !e.taken)?;
        let has_line = |place: &Place| place.text.as_ref() == Some(&excerpt.text);
        let message = self.waiting.iter().rposition(|w| {
            w.number <= excerpt.after
                && excerpt.line.is_none_or(|n| Some(n) == w.raw.line)
                && w.places.iter().any(has_line)
        })?;
        let Waiting { raw, mut places, .. } = self.waiting.remove(message);
        places.retain(has_line);
        if let (true, Some(path)) = (places.len() > 1, &raw.path) {
            // A line like `}` is in several files: the lines printed above it tell them apart.
            let above = self.printed[..at].iter().rev().take_while(|e| e.after == excerpt.after);
            let above: Vec<_> = above.filter_map(|e| Some((e.line?.checked_sub(1)?, &e.text))).collect();
            places.sort_by_cached_key(|place| {
                let file = normalize(&place.dir.join(path));
                let same =
                    |(n, text): &&(u32, &String)| lines.line(&file, *n).is_some_and(|line| squash(line) == **text);
                Reverse(above.iter().filter(same).count())
            });
        }
        self.printed[at].taken = true;
        Some((raw, places.swap_remove(0).dir))
    }

    /// The messages still waiting when the step ends.
    pub(in crate::compile) fn finish(&mut self) -> Vec<Placed> {
        std::mem::take(&mut self.waiting).into_iter().map(Self::guess).collect()
    }

    /// For a message without a source line: where a file of that name has its position, else where
    /// one is, else where the build tool worked.
    fn guess(w: Waiting) -> Placed {
        let place = w.places.iter().find(|place| place.reached).or(w.places.first());
        let dir = place.map_or(w.current, |place| place.dir.clone());
        (w.raw, dir)
    }
}

#[cfg(test)]
mod tests {
    use super::super::parse::{Format, OutputParser};
    use super::*;
    use core::prelude::v1::test;

    fn write(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn message(line: &str) -> RawMessage {
        let mut parser = OutputParser::new(Format::Gcc);
        parser.feed(line);
        parser.finish().pop().expect("a message")
    }

    /// The folder of `error` in a project where `util.c` is in the root, in `a` and in `b`, all entered and `b`
    /// left last: found by the lines `below` it, or else (`Err`) the one taken when the step ends.
    fn folder_of(error: &str, below: &[&str]) -> Result<String, String> {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for (dir, name) in [("", "root"), ("a/", "first"), ("b/", "second")] {
            write(root, &format!("{dir}util.c"), &format!("int same;\n\tint {name} = 1;\n}}\n"));
        }
        let (mut folders, mut lines) = (Folders::new(root), Lines::default());
        for line in ["make[1]: Entering directory 'a'", "make[1]: Leaving directory 'a'"] {
            folders.follow(line, &mut lines);
        }
        for line in ["make[1]: Entering directory 'b'", "make[1]: Leaving directory 'b'"] {
            folders.follow(line, &mut lines);
        }
        let name = |(_, dir): Placed| dir.strip_prefix(root).unwrap().to_string_lossy().into_owned();
        if let Some(placed) = folders.place(message(error), &mut lines) {
            return Ok(name(placed));
        }
        let found = below.iter().find_map(|line| folders.follow(line, &mut lines).pop());
        found.map(name).ok_or_else(|| name(folders.finish().pop().unwrap()))
    }

    #[test]
    fn the_printed_source_line_tells_files_of_the_same_name_apart() {
        let error = "util.c:2:5: error: bad";
        let (found, guessed) = (|dir: &str| Ok(dir.to_owned()), |dir: &str| Err(dir.to_owned()));
        assert_eq!(folder_of(error, &["    2 |         int first = 1;"]), found("a"));
        assert_eq!(folder_of(error, &["    2 |         int second = 1;"]), found("b"));
        // Clang before 17 prints the line without its number.
        assert_eq!(folder_of(error, &["        int first = 1;"]), found("a"));
        // An excerpt can start above the line of the message, which may be the same in every file.
        let above = ["    2 |  int second = 1;", "      |                ~", "    3 | }"];
        assert_eq!(folder_of("util.c:3:1: error: bad", &above), found("b"));
        // The same line in every file, or no line printed: where make works.
        assert_eq!(folder_of("util.c:1:5: error: bad", &["    1 | int same;"]), found(""));
        assert_eq!(folder_of(error, &["util.c:2:9: note: here"]), guessed(""));
        assert_eq!(folder_of(error, &[]), guessed(""));
        // A line none of them has: the folder is not known yet.
        assert_eq!(folder_of(error, &["    2 | int third = 1;"]), guessed(""));
        let absolute = if cfg!(windows) { r"C:\p\util.c:2:5: error: bad" } else { "/p/util.c:2:5: error: bad" };
        assert_eq!(folder_of(absolute, &["    2 | int third = 1;"]), found(""));
    }

    #[test]
    fn a_message_waits_for_its_folder_and_is_never_lost() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write(root, "util.c", "int root;\n");
        write(root, "lib/util.c", "int lib\n");
        let (mut folders, mut lines) = (Folders::new(root), Lines::default());
        for (error, below) in
            [("util.c:1:8: error: bad", "    1 | int lib"), ("util.c:1:8: error: odd", "    1 | gone")]
        {
            assert!(folders.place(message(error), &mut lines).is_none());
            assert!(folders.follow(below, &mut lines).is_empty());
        }
        assert!(folders.place(message("none.c:1:8: error: odd"), &mut lines).is_none());
        let found = folders.follow("make[1]: Entering directory 'lib'", &mut lines);
        assert_eq!(found.iter().map(|(_, dir)| dir.clone()).collect::<Vec<_>>(), [root.join("lib")]);
        let left = folders.finish();
        assert_eq!(left.iter().map(|(_, dir)| dir.clone()).collect::<Vec<_>>(), [root, root]);
        assert!(folders.finish().is_empty());
    }

    /// The folders found for `output`, by the text of the message.
    fn folders_of(root: &Path, output: &[&str]) -> Vec<(String, String)> {
        let (mut folders, mut lines, mut placed) = (Folders::new(root), Lines::default(), Vec::new());
        let mut parser = OutputParser::new(Format::Gcc);
        for line in output {
            for raw in parser.feed(line).messages {
                placed.extend(folders.place(raw, &mut lines));
            }
            placed.extend(folders.follow(line, &mut lines));
        }
        for raw in parser.finish() {
            placed.extend(folders.place(raw, &mut lines));
        }
        placed.extend(folders.finish());
        let name = |dir: PathBuf| dir.strip_prefix(root).unwrap().to_string_lossy().into_owned();
        let mut found: Vec<_> = placed.into_iter().map(|(raw, dir)| (raw.text, name(dir))).collect();
        found.sort();
        found
    }

    #[test]
    fn mixed_messages_each_find_their_own_source_line() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for dir in ["a", "b"] {
            write(root, &format!("{dir}/util.c"), &format!("int same;\nint {dir} = 1;\nint same_{dir} = 1;\n"));
        }
        let expected = [("in a".to_owned(), "a".to_owned()), ("in b".to_owned(), "b".to_owned())];
        let entered = ["make[1]: Entering directory 'a'", "make[1]: Leaving directory 'a'"];
        let entered = [entered, ["make[1]: Entering directory 'b'", "make[1]: Leaving directory 'b'"]].concat();
        let cases: [&[&str]; 3] = [
            &["util.c:2:5: error: in a", "util.c:3:5: error: in b", "    2 | int a = 1;", "    3 | int same_b = 1;"],
            &["util.c:3:5: error: in b", "util.c:2:5: error: in a", "int same_b = 1;", "int a = 1;"],
            // A source line belongs to no message printed after it.
            &[
                "util.c:2:5: error: in a",
                "    2 | int a = 1;",
                "    2 | int a = 1;",
                "util.c:2:5: error: in b",
                "    2 | int b = 1;",
            ],
        ];
        for printed in cases {
            // make's lines may be read before or after all of the messages.
            assert_eq!(folders_of(root, &[&entered, printed].concat()), expected, "{printed:?}");
            assert_eq!(folders_of(root, &[printed, &entered].concat()), expected, "{printed:?}, folders last");
        }
        // The same position in both files: the message right above a source line comes first.
        let same = ["util.c:2:5: error: in a", "util.c:2:5: error: in b", "    2 | int b = 1;", "    2 | int a = 1;"];
        assert_eq!(folders_of(root, &[&entered[..], &same].concat()), expected);
    }

    #[test]
    fn a_message_without_a_source_line_goes_where_its_position_is() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write(root, "a/util.c", "int a;\n");
        write(root, "b/util.c", "\n\n\tint b;\n");
        write(root, "c/util.c", "\n\n\n\n");
        let enter = |dir| format!("make[1]: Entering directory '{}'", root.join(dir).display());
        let leave = |dir| format!("make[1]: Leaving directory '{}'", root.join(dir).display());
        let found = |lines: &[String]| folders_of(root, &lines.iter().map(String::as_str).collect::<Vec<_>>());
        let at = |dir: &str| [("bad".to_owned(), dir.to_owned())];
        // gcc's column 14 is the sixth character: it counts the tab as eight.
        let all = [enter("a"), enter("b"), enter("c"), "util.c:3:14: error: bad".to_owned()];
        assert_eq!(found(&all), at("b"));
        // Parallel jobs leave their folders in any order: `c` is the one still open.
        let left = [enter("a"), enter("c"), leave("a"), enter("b"), leave("b"), "util.c:1:1: error: bad".to_owned()];
        assert_eq!(found(&left), at("c"));
    }

    #[test]
    fn messages_of_a_compiler_that_prints_no_source_lines_do_not_all_wait_for_the_end() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "util.c", &"int x;\n".repeat(MIXED_MESSAGES + 1));
        let (mut folders, mut lines) = (Folders::new(tmp.path()), Lines::default());
        let error = |line: usize| message(&format!("util.c:{}:1: error: bad", line + 1));
        assert!((0..MIXED_MESSAGES).all(|line| folders.place(error(line), &mut lines).is_none()));
        let first = folders.place(error(MIXED_MESSAGES), &mut lines).expect("the first message is placed");
        assert_eq!((first.0.line, first.1), (Some(1), tmp.path().to_path_buf()));
    }
}
