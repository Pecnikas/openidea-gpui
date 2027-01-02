//! JSON files with what the user made by hand (lists, bookmarks, connections): a damaged one is not an empty one.

use crate::{IdeError, IdeResult};
use parking_lot::Mutex;
use serde::de::DeserializeOwned;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// A damaged file that was moved: `file` is free for a new one, `aside` holds what it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    pub file: PathBuf,
    pub aside: PathBuf,
}

enum Hearing {
    /// Nobody listens yet: what moved so far, as the stores load before there is a window.
    Waiting(Vec<Kept>),
    By(Box<dyn Fn(Kept) + Send>),
}

static HEARING: Mutex<Hearing> = Mutex::new(Hearing::Waiting(Vec::new()));

/// Tells `listener` of every file that [moved aside](tell_kept), once each, those of before this call first. It runs
/// on the thread of the store, which may hold its lock: hand the news over and return.
pub fn on_kept(listener: impl Fn(Kept) + Send + 'static) {
    let mut hearing = HEARING.lock();
    if let Hearing::Waiting(before) = &mut *hearing {
        std::mem::take(before).into_iter().for_each(&listener);
    }
    *hearing = Hearing::By(Box::new(listener));
}

/// Says that a store moved `file` to `aside`; [`keep_unless`] does so itself.
pub fn tell_kept(file: &Path, aside: &Path) {
    let kept = Kept { file: file.to_owned(), aside: aside.to_owned() };
    match &mut *HEARING.lock() {
        Hearing::Waiting(before) => before.push(kept),
        Hearing::By(listener) => listener(kept),
    }
}

/// The value in `file`, `None` when there is no file. Damaged and unreadable files are errors that name the file.
pub fn read_json<T: DeserializeOwned>(file: &Path) -> IdeResult<Option<T>> {
    read(file)?.map(|bytes| parse(file, &bytes)).transpose()
}

fn parse<T: DeserializeOwned>(file: &Path, bytes: &[u8]) -> IdeResult<T> {
    serde_json::from_slice(bytes).map_err(|e| IdeError::invalid(format!("{} is damaged: {e}", file.display())))
}

/// The bytes of `file`, `None` when there is no file.
pub fn read(file: &Path) -> IdeResult<Option<Vec<u8>>> {
    match std::fs::read(file) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => {
            let message = format!("Cannot read {}: {e}", file.display());
            Err(IdeError { message, ..e.into() })
        }
    }
}

/// Whether a store that keeps its values in memory has yet to see what its file holds.
#[derive(Debug, Default)]
pub struct Unseen(bool);

impl Unseen {
    /// The value in `file` when the store starts. Only a file that could not be read stays unseen: a damaged one holds
    /// nothing to join later, and [`keep_damaged`] keeps it.
    pub fn load<T: DeserializeOwned>(&mut self, file: &Path) -> Option<T> {
        let bytes = read(file);
        self.0 = bytes.is_err();
        bytes.and_then(|bytes| bytes.map(|b| parse(file, &b)).transpose()).unwrap_or_else(|e| {
            tracing::warn!("{}", e.message);
            None
        })
    }

    /// Call before each save: the value the store has to join, as the save would replace it. At most once, so that it
    /// is never what the store itself wrote.
    pub fn take<T: DeserializeOwned>(&mut self, file: &Path) -> Option<T> {
        if self.0 { self.load(file) } else { None }
    }

    /// The file could not be read so far.
    pub fn is_unseen(&self) -> bool {
        self.0
    }
}

/// Call before anything else for a file whose number in `field` says its format: a newer version of the app may have
/// written what this one takes for damage, so a number above `supported` is an error and the file stays as it is.
pub fn refuse_newer(file: &Path, field: &str, supported: u32) -> IdeResult<()> {
    let value = read(file)?.and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    match value.and_then(|v| v.get(field)?.as_u64()) {
        Some(found) if found > u64::from(supported) => Err(IdeError::invalid(format!(
            "{} is from a newer version of OpenIDEA: unsupported schema version {found} (supported <= {supported})",
            file.display()
        ))),
        _ => Ok(()),
    }
}

/// Call before `file` is replaced by a store that starts empty when it cannot load it: a file that is no `T` moves to
/// a free name beside it, which is returned. Of a link the target moves, so the next write goes there again. One that cannot be read is an error, as nobody has seen what it holds.
pub fn keep_damaged<T: DeserializeOwned>(file: &Path) -> IdeResult<Option<PathBuf>> {
    keep_unless(file, |bytes| serde_json::from_slice::<T>(bytes).map(drop).map_err(|e| e.to_string()))
}

/// [`keep_damaged`] for another format: `check` says what is wrong with the bytes.
pub fn keep_unless(file: &Path, check: impl FnOnce(&[u8]) -> Result<(), String>) -> IdeResult<Option<PathBuf>> {
    let Some(Err(damage)) = read(file)?.map(|bytes| check(&bytes)) else { return Ok(None) };
    let file = &if file.is_symlink() { dunce::canonicalize(file)? } else { file.to_owned() };
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let free =
        |n: u32| file.with_file_name(if n == 1 { format!("{name}.damaged") } else { format!("{name}.damaged-{n}") });
    let aside = (1..).map(free).find(|p| !p.exists()).unwrap_or_else(|| free(1));
    std::fs::rename(file, &aside)?;
    tracing::warn!("{} is damaged ({damage}): kept as {}", file.display(), aside.display());
    tell_kept(file, &aside);
    Ok(Some(aside))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    type Lists = BTreeMap<String, Vec<u32>>;

    #[test]
    fn damaged_files_are_errors_and_move_aside_under_free_names() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("lists.json");
        assert_eq!(read_json::<Lists>(&file).unwrap(), None);
        assert_eq!(keep_damaged::<Lists>(&file).unwrap(), None);
        // Cut off, empty after a crash, and the JSON of something else.
        for (text, kept) in
            [(r#"{"a": ["#, "lists.json.damaged"), ("", "lists.json.damaged-2"), ("[1]", "lists.json.damaged-3")]
        {
            std::fs::write(&file, text).unwrap();
            assert!(read_json::<Lists>(&file).unwrap_err().message.contains("lists.json is damaged"));
            assert_eq!(std::fs::read_to_string(&file).unwrap(), text, "reading changes nothing");
            let kept = dir.path().join(kept);
            assert_eq!(keep_damaged::<Lists>(&file).unwrap().as_ref(), Some(&kept));
            assert_eq!(std::fs::read_to_string(kept).unwrap(), text);
            assert!(!file.exists());
        }
        std::fs::write(&file, r#"{"a": [1]}"#).unwrap();
        assert_eq!(keep_damaged::<Lists>(&file).unwrap(), None);
        assert_eq!(read_json::<Lists>(&file).unwrap().unwrap()["a"], [1]);
    }

    #[test]
    fn only_a_higher_format_is_from_a_newer_version() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("state.json");
        assert!(refuse_newer(&file, "version", 1).is_ok());
        for (text, newer) in [
            (r#"{"version": 2, "items": [{"kind": "unknown"}]}"#, true),
            (r#"{"version": 1}"#, false),
            (r#"{"items": []}"#, false),
            (r#"{"version": "2"}"#, false),
            (r#"{"version": 2, "#, false),
            ("[2]", false),
        ] {
            std::fs::write(&file, text).unwrap();
            assert_eq!(refuse_newer(&file, "version", 1).is_err(), newer, "{text}");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        }
    }

    #[test]
    fn a_file_is_unseen_until_it_can_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("lists.json");
        let good = r#"{"a": [1]}"#;
        // Missing, damaged and good at the start: seen, so what is there later is the store's own.
        for start in [None, Some("{"), Some(good)] {
            if let Some(text) = start {
                std::fs::write(&file, text).unwrap();
            }
            let mut unseen = Unseen::default();
            assert_eq!(unseen.load::<Lists>(&file).is_some(), start == Some(good));
            std::fs::write(&file, good).unwrap();
            assert_eq!(unseen.take::<Lists>(&file), None, "{start:?}");
            std::fs::remove_file(&file).unwrap();
        }
        // A folder cannot be read as a file, for any user.
        for later in [None, Some("{"), Some(good)] {
            std::fs::create_dir(&file).unwrap();
            let mut unseen = Unseen::default();
            assert_eq!(unseen.load::<Lists>(&file), None);
            assert_eq!(unseen.take::<Lists>(&file), None);
            assert!(unseen.is_unseen());
            std::fs::remove_dir(&file).unwrap();
            if let Some(text) = later {
                std::fs::write(&file, text).unwrap();
            }
            assert_eq!(unseen.take::<Lists>(&file).is_some(), later == Some(good));
            std::fs::write(&file, good).unwrap();
            assert_eq!(unseen.take::<Lists>(&file), None, "{later:?}");
            std::fs::remove_file(&file).unwrap();
        }
    }

    #[test]
    fn a_file_cut_anywhere_is_damaged() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("lists.json");
        let whole = r#"{"é": [1, 23], "b": [], "c\n": [4]}"#;
        for end in 0..whole.len() {
            std::fs::write(&file, &whole.as_bytes()[..end]).unwrap();
            assert!(read_json::<Lists>(&file).is_err(), "cut at {end}");
        }
    }

    #[test]
    fn a_file_that_cannot_be_read_stays() {
        let dir = tempfile::tempdir().unwrap();
        // A folder cannot be read as a file, for any user.
        let file = dir.path().join("lists.json");
        std::fs::create_dir(&file).unwrap();
        assert!(read_json::<Lists>(&file).is_err());
        assert!(keep_damaged::<Lists>(&file).is_err());
        assert!(file.is_dir());
    }

    #[test]
    fn whoever_listens_hears_of_each_moved_file_once() {
        let dir = tempfile::tempdir().unwrap();
        let damage = |name: &str| {
            let file = dir.path().join(name);
            std::fs::write(&file, "{").unwrap();
            let aside = keep_damaged::<Lists>(&file).unwrap().unwrap();
            assert_eq!(keep_damaged::<Lists>(&file).unwrap(), None);
            Kept { file, aside }
        };
        let before = damage("before.json");
        let (tx, heard) = std::sync::mpsc::channel();
        on_kept(move |kept| drop(tx.send(kept)));
        let after = damage("after.json");
        // Other tests of this process move files too.
        let heard: Vec<_> = heard.try_iter().filter(|k| k.file.starts_with(dir.path())).collect();
        assert_eq!(heard, [before, after]);
    }
}
