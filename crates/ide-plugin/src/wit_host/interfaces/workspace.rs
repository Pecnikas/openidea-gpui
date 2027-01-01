//! `workspace` and `storage`: project handles and what is read through them.

use crate::wit_host::*;

impl storage::Host for StoreData {
    fn get(&mut self, key: String) -> Fallible<Option<String>> {
        if let Err(e) = self.require(Capability::Storage) {
            return Ok(Err(e));
        }
        Ok(self.lookup(|this| this.host.storage_get(&key)).map_err(to_wit))
    }

    fn set(&mut self, key: String, value: String) -> Fallible<()> {
        if let Err(e) = self.require(Capability::Storage) {
            return Ok(Err(e));
        }
        Ok(self.host.storage_set(&key, Some(value)).map_err(to_wit))
    }

    fn delete(&mut self, key: String) -> Fallible<()> {
        if let Err(e) = self.require(Capability::Storage) {
            return Ok(Err(e));
        }
        Ok(self.host.storage_set(&key, None).map_err(to_wit))
    }

    fn keys(&mut self, prefix: String) -> Fallible<Vec<String>> {
        if let Err(e) = self.require(Capability::Storage) {
            return Ok(Err(e));
        }
        Ok(self.lookup(|this| this.host.storage_keys(&prefix)).map_err(to_wit))
    }
}

impl workspace::Host for StoreData {
    fn open_project(&mut self, path: String, new_window: bool) -> Fallible<()> {
        if let Err(error) = self.require_interactive().and_then(|_| validate_ui_path(&path)) {
            return Ok(Err(error));
        }
        let client = self.invocation.client.clone();
        Ok(self.host.open_project(client.as_deref(), path, new_window).map_err(to_wit))
    }

    fn project_of(&mut self, path: String) -> wasmtime::Result<Option<Resource<ProjectRes>>> {
        self.lookup(|this| this.host.project_of(Path::new(&path)))
            .map(|root| {
                let generation = self.host.project_generation(&root).unwrap_or(0);
                self.push(ProjectRes { root, generation })
            })
            .transpose()
    }

    fn invoking_project(&mut self) -> wasmtime::Result<Option<Resource<ProjectRes>>> {
        // Only a project that is still open: a closed window's root is no project any more.
        let root = self.invocation.workspace_root.clone().filter(|root| self.host.projects().contains(root));
        root.map(|root| {
            let generation = self.host.project_generation(&root).unwrap_or(0);
            self.push(ProjectRes { root, generation })
        })
        .transpose()
    }

    fn projects(&mut self) -> Fallible<Vec<Resource<ProjectRes>>> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        let mut out = Vec::new();
        for root in self.lookup(|this| this.host.projects()) {
            let generation = self.host.project_generation(&root).unwrap_or(0);
            out.push(self.push(ProjectRes { root, generation })?);
        }
        Ok(Ok(out))
    }
}

pub(crate) const MAX_FIND: u32 = 10_000;

/// Most paths one `workspace.read-files` call accepts.
const MAX_BATCH_READ_FILES: usize = 512;

/// Most total text one `workspace.read-files` call returns.
const MAX_BATCH_READ_BYTES: usize = sandbox::MAX_READ_BYTES as usize;

/// `resolve_in_project` for a host reference usable from worker threads.
pub(crate) fn resolve_in_project_roots(host: &dyn HostApi, root: &Path, path: &str) -> Result<PathBuf, String> {
    sandbox::resolve_in_root(root, path)
        .or_else(|root_error| sandbox::resolve_in_roots(&host.member_roots(root), path).map_err(|_| root_error))
}

/// Reads one project file as `read-file` does: sandbox resolution, then the
/// unsaved editor text, then the disk. Any refusal or failure is `None`.
fn read_project_file(host: &dyn HostApi, root: &Path, path: &str) -> Option<String> {
    let real = resolve_in_project_roots(host, root, path).ok()?;
    if let Some(text) = host.buffer_text(&real) {
        return Some(text);
    }
    sandbox::read_text(&real).ok()
}

/// `read` for each of `items` on a few threads, preserving order. `Err` when
/// the texts read exceed `budget`; `None` for a file that could not be read or
/// a panicking worker.
fn read_each_within<T: Sync>(
    items: &[T],
    budget: usize,
    read: impl Fn(&T) -> Option<String> + Sync,
) -> Result<Vec<Option<String>>, ()> {
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
    let chunk = items.len().div_ceil(workers).max(1);
    let used = AtomicUsize::new(0);
    let over = AtomicBool::new(false);
    let read = &read;
    let chunks: Vec<Vec<Option<String>>> = std::thread::scope(|scope| {
        let parts: Vec<_> = items
            .chunks(chunk)
            .map(|part| {
                let used = &used;
                let over = &over;
                (
                    part.len(),
                    scope.spawn(move || {
                        part.iter()
                            .map(|item| {
                                if over.load(Ordering::Relaxed) {
                                    return None;
                                }
                                let text = read(item)?;
                                let total = used.fetch_add(text.len(), Ordering::Relaxed) + text.len();
                                if total > budget {
                                    over.store(true, Ordering::Relaxed);
                                    None
                                } else {
                                    Some(text)
                                }
                            })
                            .collect::<Vec<_>>()
                    }),
                )
            })
            .collect();
        parts
            .into_iter()
            .map(|(len, handle)| handle.join().unwrap_or_else(|_| std::iter::repeat_with(|| None).take(len).collect()))
            .collect()
    });
    if over.load(Ordering::Relaxed) {
        return Err(());
    }
    Ok(chunks.into_iter().flatten().collect())
}

impl workspace::HostProject for StoreData {
    fn search_text(
        &mut self,
        this: Resource<ProjectRes>,
        query: workspace::TextQuery,
        limit: u32,
    ) -> Fallible<workspace::TextSearch> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        let root = &self.table.get(&this)?.root;
        let query = crate::TextQuery {
            pattern: query.pattern,
            regex: query.regex,
            case_sensitive: query.case_sensitive,
            whole_word: query.whole_word,
            include: query.include,
            exclude: query.exclude,
        };
        Ok(self
            .host
            .search_text(self.client(), root, query, limit.min(10_000), &self.cancel.token(), self.deadline)
            .map(|s| workspace::TextSearch {
                limit_hit: s.limit_hit,
                matches: s
                    .matches
                    .into_iter()
                    .map(|m| workspace::TextMatch {
                        location: wit::Location {
                            path: to_ipc(&m.location.path),
                            range: range_to_wit(&m.location.range),
                        },
                        line: m.line,
                    })
                    .collect(),
            })
            .map_err(to_wit))
    }

    fn root(&mut self, this: Resource<ProjectRes>) -> Fallible<String> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        // Paths reach plugins in IPC form (`/` on Windows), as the UI's event paths do, so they compare as text.
        Ok(Ok(to_ipc(&self.table.get(&this)?.root)))
    }

    fn read_file(&mut self, this: Resource<ProjectRes>, path: String) -> Fallible<String> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        let root = self.table.get(&this)?.root.clone();
        Ok(self.lookup(|this| {
            let real = match this.resolve_in_project(&root, &path) {
                Ok(real) => real,
                Err(e) => {
                    let e = if e.ends_with("no such file") { wit::Error::NotFound(e) } else { wit::Error::Invalid(e) };
                    return Err(e);
                }
            };
            if let Some(text) = this.host.buffer_text(&real) {
                return Ok(text);
            }
            sandbox::read_text(&real).map_err(wit::Error::Failed)
        }))
    }

    fn read_files(&mut self, this: Resource<ProjectRes>, paths: Vec<String>) -> Fallible<Vec<Option<String>>> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        let root = self.table.get(&this)?.root.clone();
        if paths.len() > MAX_BATCH_READ_FILES {
            return Ok(Err(wit::Error::Invalid(format!(
                "read-files accepts at most {MAX_BATCH_READ_FILES} paths per call; split into smaller batches"
            ))));
        }
        Ok(self.lookup(|this| {
            let host = this.host.as_ref();
            read_each_within(&paths, MAX_BATCH_READ_BYTES, |path| read_project_file(host, &root, path)).map_err(|()| {
                wit::Error::Invalid(format!(
                    "read-files returns at most {} MiB of text per call; split into smaller batches",
                    MAX_BATCH_READ_BYTES >> 20
                ))
            })
        }))
    }

    fn read_bytes(&mut self, this: Resource<ProjectRes>, path: String) -> Fallible<Vec<u8>> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        let root = self.table.get(&this)?.root.clone();
        Ok(self.lookup(|this| {
            let real = match this.resolve_in_project(&root, &path) {
                Ok(real) => real,
                Err(e) => {
                    let e = if e.ends_with("no such file") { wit::Error::NotFound(e) } else { wit::Error::Invalid(e) };
                    return Err(e);
                }
            };
            // The bytes on disk: an unsaved text buffer does not apply, binary files are the point.
            sandbox::read_bytes(&real).map_err(wit::Error::Failed)
        }))
    }

    fn exists(&mut self, this: Resource<ProjectRes>, path: String) -> Fallible<bool> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        let root = self.table.get(&this)?.root.clone();
        Ok(self.lookup(|this| match this.inside_project(&root, &path) {
            Err(e) => Err(wit::Error::Invalid(e)),
            Ok(false) => Err(wit::Error::Invalid(format!("{path}: access outside the project root is not allowed"))),
            Ok(true) => {
                let requested = Path::new(&path);
                let joined =
                    |root: &Path| if requested.is_absolute() { requested.to_path_buf() } else { root.join(requested) };
                let mut exists = joined(&root).exists();
                if !exists && !requested.is_absolute() {
                    exists = this.host.member_roots(&root).iter().any(|root| joined(root).exists());
                }
                Ok(exists)
            }
        }))
    }

    fn stat(&mut self, this: Resource<ProjectRes>, path: String) -> Fallible<workspace::FileStat> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        let root = self.table.get(&this)?.root.clone();
        Ok(self.lookup(|this| {
            let real = match this.resolve_in_project(&root, &path) {
                Ok(real) => real,
                Err(e) => {
                    let e = if e.ends_with("no such file") { wit::Error::NotFound(e) } else { wit::Error::Invalid(e) };
                    return Err(e);
                }
            };
            file_stat(&real, &path)
        }))
    }

    fn find_files(&mut self, this: Resource<ProjectRes>, glob: String, limit: u32) -> Fallible<Vec<String>> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        let root = self.table.get(&this)?.root.clone();
        let deadline = Instant::now() + self.io_timeout();
        let result = self.host.find_files(&root, &glob, limit.min(MAX_FIND) as usize, &self.cancel.token(), deadline);
        if result.is_err() {
            self.grant_io_error_grace();
        }
        Ok(result.map_err(to_wit))
    }

    fn symbols(
        &mut self,
        this: Resource<ProjectRes>,
        query: String,
        limit: u32,
    ) -> Fallible<Vec<workspace::SymbolInfo>> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        if query.len() > 256 {
            return Ok(Err(wit::Error::Invalid("symbol query exceeds 256 UTF-8 bytes".into())));
        }
        let root = &self.table.get(&this)?.root;
        Ok(self
            .host
            .symbols(root, &query, limit.min(1000) as usize, &self.cancel.token(), self.deadline)
            .map(|symbols| {
                symbols
                    .into_iter()
                    .map(|s| workspace::SymbolInfo {
                        name: s.name,
                        kind: s.kind,
                        container: s.container,
                        location: wit::Location {
                            path: to_ipc(&s.location.path),
                            range: range_to_wit(&s.location.range),
                        },
                    })
                    .collect()
            })
            .map_err(to_wit))
    }

    fn write_file(&mut self, this: Resource<ProjectRes>, path: String, text: String) -> Fallible<()> {
        if let Err(e) = self.require(Capability::ProjectWrite) {
            return Ok(Err(e));
        }
        if text.len() > sandbox::MAX_WRITE_BYTES {
            return Ok(Err(too_much_to_write(&path)));
        }
        let root = self.table.get(&this)?.root.clone();
        let real = match self.resolve_writable_in_project(&root, &path) {
            Ok(real) => real,
            Err(e) => return Ok(Err(wit::Error::Invalid(e))),
        };
        // The directories it goes in are created, like a new file in the project view.
        if let Some(parent) = real.parent()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            return Ok(Err(wit::Error::Failed(format!("{path}: {e}"))));
        }
        Ok(self.host.write_text_file(&real, &text).map_err(to_wit))
    }

    fn generation(&mut self, this: Resource<ProjectRes>) -> Fallible<u64> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        if let Err(e) = self.host.require_api("project.generation", 18) {
            return Ok(Err(to_wit(e)));
        }
        let root = self.table.get(&this)?.root.clone();
        Ok(self.host.project_generation(&root).map_err(to_wit))
    }

    fn drop(&mut self, rep: Resource<ProjectRes>) -> wasmtime::Result<()> {
        self.table.delete(rep)?;
        Ok(())
    }
}

/// The absolute path a refresh signal names, without looking at the file system.
pub(crate) fn refresh_path(root: &Path, path: Option<String>) -> Result<Option<PathBuf>, wit::Error> {
    let Some(path) = path else { return Ok(None) };
    let relative = Path::new(&path);
    if path.is_empty()
        || path.len() > 4096
        || path.contains('\0')
        || !relative.components().all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return Err(wit::Error::Invalid("expected a project-relative file path".into()));
    }
    Ok(Some(root.join(relative.components().collect::<PathBuf>())))
}

pub(crate) fn file_kind(t: std::fs::FileType) -> workspace::FileKind {
    if t.is_file() {
        workspace::FileKind::File
    } else if t.is_dir() {
        workspace::FileKind::Directory
    } else if t.is_symlink() {
        workspace::FileKind::Symlink
    } else {
        workspace::FileKind::Other
    }
}

/// `project.stat` and `fs.stat`: the metadata of `real`, named `shown` in errors.
pub(crate) fn file_stat(real: &Path, shown: &str) -> Result<workspace::FileStat, wit::Error> {
    let meta = std::fs::symlink_metadata(real).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => wit::Error::NotFound(format!("{shown}: no such file")),
        _ => wit::Error::Failed(e.to_string()),
    })?;
    let modified = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs());
    Ok(workspace::FileStat { kind: file_kind(meta.file_type()), size: meta.len(), modified })
}
