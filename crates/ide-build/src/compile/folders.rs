//! The folder a C or C++ compiler ran in, which its relative paths start from. make prints the
//! folders it enters to stdout, the compilers write to stderr, and parallel jobs mix the output of
//! several folders: what was printed last does not tell where a message comes from. The compiler
//! prints the source line below its message, so the folder is the one whose file has that line.

use super::parse::{DirectoryChange, RawMessage, directory_change, path_line_col};
use super::{Lines, normalize};
use std::path::{Path, PathBuf};

/// The source line printed below a message, without white space: compilers expand tabs.
struct Excerpt {
    /// Its line number, when printed (`   12 | …`).
    line: Option<u32>,
    text: String,
}

fn squash(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

impl Excerpt {
    fn read(line: &str) -> Option<Self> {
        let numbered = line.split_once(" |").and_then(|(n, text)| Some((n.trim().parse().ok()?, text)));
        let (line, text) = match numbered {
            Some((n, text)) => (Some(n), squash(text)),
            // Another message or a note follows directly: nothing was printed.
            None if path_line_col(line).is_some() => return None,
            None => (None, squash(line)),
        };
        (!text.is_empty()).then_some(Excerpt { line, text })
    }
}

/// A message no folder known so far fits.
struct Waiting {
    raw: RawMessage,
    shown: Option<Excerpt>,
    /// Where the build tool worked when it arrived.
    current: PathBuf,
}

/// A message with the folder its path starts from.
pub(super) type Placed = (RawMessage, PathBuf);

pub(super) struct Folders {
    /// The step's own folder, and every folder the build tool entered.
    known: Vec<PathBuf>,
    /// The folders entered and not left yet.
    open: Vec<PathBuf>,
    waiting: Vec<Waiting>,
}

impl Folders {
    pub(super) fn new(start: &Path) -> Self {
        Folders { known: vec![start.to_path_buf()], open: Vec::new(), waiting: Vec::new() }
    }

    pub(super) fn current(&self) -> &Path {
        self.open.last().unwrap_or(&self.known[0])
    }

    /// Follows a line of the build tool; a folder it enters may be the one messages wait for.
    pub(super) fn follow(&mut self, line: &str, lines: &mut Lines) -> Vec<Placed> {
        match directory_change(line) {
            Some(DirectoryChange::Enter(dir)) => {
                let dir = normalize(&self.current().join(dir));
                self.open.push(dir.clone());
                if self.known.contains(&dir) {
                    return Vec::new();
                }
                let (found, waiting) = std::mem::take(&mut self.waiting)
                    .into_iter()
                    .partition(|w| fits(&dir, &w.raw, w.shown.as_ref(), lines));
                self.waiting = waiting;
                self.known.push(dir.clone());
                found.into_iter().map(|w| (w.raw, dir.clone())).collect()
            }
            Some(DirectoryChange::Leave) => {
                self.open.pop();
                Vec::new()
            }
            None => Vec::new(),
        }
    }

    /// The folder of a compiler message; `below` is the line printed after it. A message that fits
    /// no folder yet waits for [`Self::follow`] or [`Self::finish`].
    pub(super) fn place(&mut self, raw: RawMessage, below: Option<&str>, lines: &mut Lines) -> Option<Placed> {
        let shown = below.and_then(Excerpt::read);
        let current = self.current().to_path_buf();
        if raw.path.as_deref().is_none_or(|p| Path::new(p).is_absolute()) {
            return Some((raw, current));
        }
        match self.find(&current, &raw, shown.as_ref(), lines) {
            Some(dir) => Some((raw, dir)),
            None => {
                self.waiting.push(Waiting { raw, shown, current });
                None
            }
        }
    }

    /// The messages still waiting when the step ends: where a file of that name is, else where the
    /// build tool worked.
    pub(super) fn finish(&mut self, lines: &mut Lines) -> Vec<Placed> {
        std::mem::take(&mut self.waiting)
            .into_iter()
            .map(|w| {
                let dir = self.find(&w.current, &w.raw, None, lines).unwrap_or(w.current);
                (w.raw, dir)
            })
            .collect()
    }

    fn find(&self, current: &Path, raw: &RawMessage, shown: Option<&Excerpt>, lines: &mut Lines) -> Option<PathBuf> {
        std::iter::once(current)
            .chain(self.known.iter().rev().map(PathBuf::as_path))
            .find(|dir| fits(dir, raw, shown, lines))
            .map(Path::to_path_buf)
    }
}

/// Whether `dir` has the file of `raw`, with the line the compiler printed.
fn fits(dir: &Path, raw: &RawMessage, shown: Option<&Excerpt>, lines: &mut Lines) -> bool {
    let Some(path) = raw.path.as_deref().map(|p| normalize(&dir.join(p))).filter(|p| p.is_file()) else {
        return false;
    };
    let Some(shown) = shown else { return true };
    let Some(line) = shown.line.or(raw.line).and_then(|l| l.checked_sub(1)) else { return true };
    lines.line(&path, line).is_some_and(|text| squash(text) == shown.text)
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

    /// The folder found for `error` with `below` printed under it, in a project where `util.c` is in the
    /// root, in `a` and in `b`, all entered and `b` left last.
    fn folder_of(error: &str, below: Option<&str>) -> Option<String> {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for (dir, name) in [("", "root"), ("a/", "first"), ("b/", "second")] {
            write(root, &format!("{dir}util.c"), &format!("int same;\n\tint {name} = 1;\n"));
        }
        let (mut folders, mut lines) = (Folders::new(root), Lines::default());
        for line in ["make[1]: Entering directory 'a'", "make[1]: Leaving directory 'a'"] {
            folders.follow(line, &mut lines);
        }
        for line in ["make[1]: Entering directory 'b'", "make[1]: Leaving directory 'b'"] {
            folders.follow(line, &mut lines);
        }
        let (_, dir) = folders.place(message(error), below, &mut lines)?;
        Some(dir.strip_prefix(root).unwrap().to_string_lossy().into_owned())
    }

    #[test]
    fn the_printed_source_line_tells_files_of_the_same_name_apart() {
        let error = "util.c:2:5: error: bad";
        assert_eq!(folder_of(error, Some("    2 |         int first = 1;")).as_deref(), Some("a"));
        assert_eq!(folder_of(error, Some("    2 |         int second = 1;")).as_deref(), Some("b"));
        // Clang before 17 prints the line without its number.
        assert_eq!(folder_of(error, Some("        int first = 1;")).as_deref(), Some("a"));
        // An excerpt can start above the line of the message.
        assert_eq!(folder_of("util.c:3:1: error: bad", Some("    2 |  int second = 1;")).as_deref(), Some("b"));
        // The same line in every file, or no line printed: where make works.
        assert_eq!(folder_of(error, Some("    1 | int same;")).as_deref(), Some(""));
        assert_eq!(folder_of(error, Some("util.c:2:9: note: here")).as_deref(), Some(""));
        assert_eq!(folder_of(error, None).as_deref(), Some(""));
        // A line none of them has: the folder is not known yet.
        assert_eq!(folder_of(error, Some("    2 | int third = 1;")), None);
        let absolute = if cfg!(windows) { r"C:\p\util.c:2:5: error: bad" } else { "/p/util.c:2:5: error: bad" };
        assert_eq!(folder_of(absolute, Some("    2 | int third = 1;")).as_deref(), Some(""));
    }

    #[test]
    fn a_message_waits_for_its_folder_and_is_never_lost() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write(root, "util.c", "int root;\n");
        write(root, "lib/util.c", "int lib\n");
        let (mut folders, mut lines) = (Folders::new(root), Lines::default());
        assert!(folders.place(message("util.c:1:8: error: bad"), Some("    1 | int lib"), &mut lines).is_none());
        assert!(folders.place(message("util.c:1:8: error: odd"), Some("    1 | gone"), &mut lines).is_none());
        assert!(folders.place(message("none.c:1:8: error: odd"), None, &mut lines).is_none());
        let found = folders.follow("make[1]: Entering directory 'lib'", &mut lines);
        assert_eq!(found.iter().map(|(_, dir)| dir.clone()).collect::<Vec<_>>(), [root.join("lib")]);
        let left = folders.finish(&mut lines);
        assert_eq!(left.iter().map(|(_, dir)| dir.clone()).collect::<Vec<_>>(), [root, root]);
        assert!(folders.finish(&mut lines).is_empty());
    }
}
