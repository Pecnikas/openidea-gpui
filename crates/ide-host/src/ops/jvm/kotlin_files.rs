//! The Kotlin files of a project, as what looks a name up in all of them needs them. They are read once; after a change
//! only the changed ones are read again.

use crate::{Host, Project};
use ide_core::IdeResult;
use ide_language::{KoinUnit, KotlinDeclared, Syntax, is_test_source, kotlin_declared, kotlin_top_level};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::SystemTime;

/// A bigger file is generated.
const MAX_FILE_BYTES: u64 = 1 << 20;

pub(super) struct File {
    pub path: PathBuf,
    pub test: bool,
    changed: Option<SystemTime>,
    len: u64,
    pub package: String,
    /// What it declares at its top level.
    pub names: Vec<String>,
    /// It has definitions or requests of Koin, maybe.
    pub koin: bool,
    /// What the colours of other files need to know of it.
    pub declared: KotlinDeclared,
    /// Read at once in a file with Koin, in another one when a type is looked up there.
    unit: OnceLock<Option<KoinUnit>>,
}

type Files = Arc<Vec<Arc<File>>>;

/// The files as they were last read, and whether they still are.
type Cache = Mutex<HashMap<PathBuf, (Files, bool)>>;
static CACHE: LazyLock<Cache> = LazyLock::new(Default::default);
/// Bumped on every invalidation, so a scan that raced with a file change does not count as current.
static EPOCH: AtomicUsize = AtomicUsize::new(0);

/// Files that came, went or changed: the project is looked through again when a Kotlin file may be among them.
pub(crate) fn files_changed<'a>(root: &Path, changed: impl IntoIterator<Item = &'a PathBuf>) {
    // Without an extension it is a folder.
    let matters = |path: &PathBuf| path.extension().is_none_or(|e| e == "kt");
    if changed.into_iter().any(matters) {
        EPOCH.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut cache) = CACHE.lock()
            && let Some((_, current)) = cache.get_mut(root)
        {
            *current = false;
        }
    }
}

pub(super) fn read(path: &Path) -> Option<String> {
    Some(std::fs::read_to_string(path).ok()?.replace("\r\n", "\n"))
}

impl File {
    pub fn of(syntax: &Syntax, path: &Path, root: &Path, text: &str) -> Self {
        let (package, names) = kotlin_top_level(text);
        let koin = text.contains("org.koin");
        let unit = OnceLock::new();
        if koin {
            let _ = unit.set(syntax.koin_unit(text));
        }
        let test = is_test_source(path.strip_prefix(root).unwrap_or(path));
        File {
            path: path.to_path_buf(),
            test,
            changed: None,
            len: 0,
            package,
            names,
            koin,
            unit,
            declared: kotlin_declared(text),
        }
    }

    pub fn unit(&self, syntax: &Syntax) -> Option<&KoinUnit> {
        self.unit.get_or_init(|| read(&self.path).and_then(|text| syntax.koin_unit(&text))).as_ref()
    }
}

/// The Kotlin files under `roots`, those of `known` that have not changed as they are there.
pub(super) fn scan(syntax: &Syntax, roots: &[(PathBuf, Vec<String>)], known: &[Arc<File>]) -> Vec<Arc<File>> {
    let known: HashMap<&Path, &Arc<File>> = known.iter().map(|f| (f.path.as_path(), f)).collect();
    let found = Mutex::new(Vec::new());
    for (root, excludes) in roots {
        ide_vfs::walk_files(root, excludes, |path| {
            if path.extension().is_none_or(|e| e != "kt") {
                return;
            }
            let Ok(meta) = std::fs::metadata(path) else { return };
            if meta.len() > MAX_FILE_BYTES {
                return;
            }
            let changed = meta.modified().ok();
            let same = known.get(path).filter(|f| f.changed.is_some() && f.changed == changed && f.len == meta.len());
            let file = match same {
                Some(file) => (*file).clone(),
                None => {
                    let Some(text) = read(path) else { return };
                    Arc::new(File { changed, len: meta.len(), ..File::of(syntax, path, root, &text) })
                }
            };
            if let Ok(mut found) = found.lock() {
                found.push(file);
            }
        });
    }
    let mut found = found.into_inner().unwrap_or_default();
    // Those of tests last, where a module replaces definitions of the program.
    found.sort_by(|a, b| (a.test, &a.path).cmp(&(b.test, &b.path)));
    found.dedup_by(|a, b| a.path == b.path);
    found
}

/// The files with those of `unsaved` as they are in the editor.
fn as_open(syntax: &Syntax, files: &[Arc<File>], unsaved: Vec<(PathBuf, String)>) -> Vec<Arc<File>> {
    let mut files = files.to_vec();
    for (path, text) in unsaved {
        if let Some(file) = files.iter_mut().find(|f| f.path == path) {
            *file = Arc::new(File { test: file.test, ..File::of(syntax, &path, &path, &text) });
        }
    }
    files
}

/// Runs `find` on the Kotlin files of the project as they are in the editor.
pub(super) async fn files_of<T: Send + 'static>(
    host: &Host,
    window: &str,
    find: impl FnOnce(&Syntax, &[Arc<File>], &Project) -> T + Send + 'static,
) -> IdeResult<T> {
    let project = host.project(window)?;
    let syntax = host.syntax();
    host.blocking(move || {
        let root = project.root.clone();
        let known = CACHE.lock().ok().and_then(|c| c.get(&root).cloned());
        let files = match known {
            Some((files, true)) => files,
            known => {
                let epoch = EPOCH.load(Ordering::SeqCst);
                let roots = std::iter::once(root.clone()).chain(project.content_roots());
                let roots: Vec<_> = roots.map(|r| (r.clone(), project.search_excludes_in(&r))).collect();
                let known = known.map(|(files, _)| files).unwrap_or_default();
                let files: Files = Arc::new(scan(&syntax, &roots, &known));
                if let Ok(mut cache) = CACHE.lock() {
                    let current = EPOCH.load(Ordering::SeqCst) == epoch;
                    cache.insert(root, (files.clone(), current));
                }
                files
            }
        };
        let unsaved = project.documents.unsaved_texts(|p| p.extension().is_some_and(|e| e == "kt"));
        let files = as_open(&syntax, &files, unsaved);
        Ok(find(&syntax, &files, &project))
    })
    .await
}
