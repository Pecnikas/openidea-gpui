//! Configuration files without a language server: problems, completion and hover from `ide-formats`.
//!
//! Nothing exists until an editor shows such a file ([`Formats::shown`]) or an agent asks about one
//! ([`Formats::check_file`]): opening a project, indexing it, searching it or restoring a hidden tab creates no
//! [`Service`]. Schemas load when such a file needs them, each on its own, and go a while after the last file that uses them is closed.

mod check;
pub mod ci;
mod files;
mod graphql;
mod imports;
mod lines;
mod names;
pub mod needs;
mod schemas;
mod spring;

pub use check::{Check, CheckedText, INSPECTIONS, MissingSchema};
pub use graphql::RemoteSchema;
pub use ide_formats::graphql::is_config as is_graphql_config;
pub use ide_formats::markdown;
#[doc(hidden)]
pub use schemas::copy_of;

use ide_core::error::ErrorKind;
use ide_core::{
    CancellationToken, Diagnostic, DocId, IdeError, IdeEvent, IdeResult, OutlineItem, Pos, Range, ServerId, SharedSink,
    SymbolKind,
};
use ide_formats::schema::Schema;
use ide_formats::support::SUPPORTED;
use ide_formats::value::Node;
use ide_formats::{Context, Format, Item, ItemKind, Problem, Severity};
use ide_index::ProjectIndex;
use ide_lsp::types::{CompletionItem, CompletionKind, CompletionList, Hover, Markup};
use ide_text::{AppliedChange, Document};
use ide_workspace::Documents;
use ide_workspace::SettingsStore;
use ide_workspace::documents::DocumentObserver;
use parking_lot::Mutex;
use schemas::{Schemas, Source};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const DEBOUNCE: Duration = Duration::from_millis(250);
/// How long schemas stay after the last file that needs them is closed: going back to it costs nothing.
const RELEASE_AFTER: Duration = Duration::from_secs(60);
/// Bigger files get no code insight here, like the servers that would hold them several times in memory.
const MAX_BYTES: usize = 4 << 20;
/// How long a completion waits for a schema that is still being downloaded.
const SCHEMA_WAIT: Duration = Duration::from_millis(1500);

/// How long a search for usages waits: it can read every file of the project.
const SEARCH_WAIT: Duration = Duration::from_secs(30);

/// How long a check waits for the index of the project.
const INDEX_WAIT: Duration = Duration::from_secs(60);

/// The source of the advice on Dockerfiles.
pub const DOCKERFILE_ADVICE: &str = "openidea-dockerfile-advice";

struct Open {
    path: PathBuf,
    format: Format,
    /// Of the check that is running or waiting.
    cancel: CancellationToken,
    /// The schemas its last check used.
    uses: Vec<String>,
    /// What is known of the lines of a JSON Lines file.
    lines: lines::Known,
}

struct Service {
    documents: HashMap<DocId, Open>,
    schemas: Arc<Schemas>,
    /// Counts the times a file was shown: a release planned before the last one does nothing.
    generation: u64,
}

/// What a project does for its configuration files.
pub struct Formats {
    /// Never ask `documents` anything while holding it: an edit takes them in the other order.
    service: Mutex<Option<Service>>,
    /// Files of our formats that were shown, also those a server serves: settings may change that.
    seen: Mutex<HashSet<DocId>>,
    closed: AtomicBool,
    documents: Arc<Documents>,
    index: Arc<ProjectIndex>,
    languages: Arc<ide_language::LanguageRegistry>,
    settings: Arc<SettingsStore>,
    root: PathBuf,
    trusted: Arc<AtomicBool>,
    cache: PathBuf,
    /// The GraphQL schemas of this project that the user had loaded.
    loaded_schemas: PathBuf,
    sink: SharedSink,
    runtime: tokio::runtime::Handle,
    release_after: Mutex<Duration>,
    search_wait: Mutex<Duration>,
}

/// What the module holds, for tests and diagnosis.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FormatsState {
    /// Whether anything was created at all.
    pub started: bool,
    pub documents: usize,
    pub schemas: Vec<String>,
    pub catalog: bool,
}

/// One document as it is now, with everything a background task needs.
struct Snapshot {
    path: PathBuf,
    format: Format,
    text: String,
    version: u32,
}

impl Snapshot {
    fn file(&self) -> ide_formats::File<'_> {
        ide_formats::File { format: self.format, path: &self.path, text: &self.text }
    }
}

/// The other `.env` files of the folder: they name the variables this one can set.
fn siblings(of: &Snapshot) -> Vec<String> {
    if of.format != Format::Dotenv {
        return Vec::new();
    }
    let files = of.path.parent().and_then(|dir| std::fs::read_dir(dir).ok()).into_iter().flatten().flatten();
    let mut paths: Vec<PathBuf> = files
        .filter(|f| f.file_name().to_string_lossy().starts_with(".env") && f.path() != of.path)
        .filter(|f| f.metadata().is_ok_and(|m| m.is_file() && m.len() < 1 << 20))
        .map(|f| f.path())
        .collect();
    paths.sort();
    paths.iter().take(10).filter_map(|p| std::fs::read_to_string(p).ok()).collect()
}

impl Formats {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        documents: &Arc<Documents>,
        index: Arc<ProjectIndex>,
        languages: Arc<ide_language::LanguageRegistry>,
        settings: Arc<SettingsStore>,
        root: PathBuf,
        trusted: Arc<AtomicBool>,
        cache: PathBuf,
        loaded_schemas: PathBuf,
        sink: SharedSink,
        runtime: tokio::runtime::Handle,
    ) -> Arc<Self> {
        Arc::new(Self {
            service: Mutex::new(None),
            seen: Mutex::default(),
            closed: AtomicBool::new(false),
            documents: documents.clone(),
            index,
            languages,
            settings,
            root,
            trusted,
            cache,
            loaded_schemas,
            sink,
            runtime,
            release_after: Mutex::new(RELEASE_AFTER),
            search_wait: Mutex::new(SEARCH_WAIT),
        })
    }

    pub fn state(&self) -> FormatsState {
        let service = self.service.lock();
        let Some(service) = service.as_ref() else { return FormatsState::default() };
        FormatsState {
            started: true,
            documents: service.documents.len(),
            schemas: service.schemas.loaded(),
            catalog: service.schemas.has_catalog(),
        }
    }

    /// Shorter in tests.
    #[doc(hidden)]
    pub fn set_release_after(&self, after: Duration) {
        *self.release_after.lock() = after;
    }

    /// Shorter in tests.
    #[doc(hidden)]
    pub fn set_search_wait(&self, wait: Duration) {
        *self.search_wait.lock() = wait;
    }

    /// The format of a file the IDE itself serves: its language has one, and settings did not turn the server that
    /// would do the same back on.
    fn serves(&self, path: &Path, language: &ide_core::LanguageId) -> Option<Format> {
        let format = Format::of(language.as_str(), path)?;
        let config = self.languages.get(language)?;
        let servers =
            ide_sdk::apply::language_servers(language.as_str(), &config.language_servers, &self.settings.effective());
        (!servers.iter().any(|s| s.native)).then_some(format)
    }

    fn snapshot(&self, doc: DocId) -> Option<Snapshot> {
        let (path, _) = self.documents.identity(doc).ok()?;
        let language = self.documents.language(doc).ok()?;
        // A file in an archive or of a server is nobody's to fix.
        if path.to_str().is_some_and(ide_core::is_virtual_uri) {
            return None;
        }
        // Before the text is copied: most documents are none of ours.
        Format::of(language.as_str(), &path)?;
        let format = self.serves(&path, &language)?;
        let snapshot = self.documents.text_snapshot(doc).ok()?;
        // Of a JSON Lines file only the line asked about and some around it are read.
        let fits = snapshot.text.len() <= MAX_BYTES || format == Format::JsonLines;
        (!snapshot.large && fits).then_some(Snapshot { path, format, text: snapshot.text, version: snapshot.version })
    }

    fn format_of(&self, doc: DocId) -> Option<Format> {
        let (path, _) = self.documents.identity(doc).ok()?;
        self.serves(&path, &self.documents.language(doc).ok()?)
    }

    /// An editor shows the document, or asks something about it: from here on it is checked.
    pub fn shown(self: &Arc<Self>, doc: DocId) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        if self.service.lock().as_ref().is_some_and(|s| s.documents.contains_key(&doc)) {
            return;
        }
        let of_ours = || {
            let (path, _) = self.documents.identity(doc).ok()?;
            Format::of(self.documents.language(doc).ok()?.as_str(), &path)
        };
        if of_ours().is_some() {
            self.seen.lock().insert(doc);
        }
        let found = || {
            if let Some(path) = self.path_of_lines(doc) {
                return Some((path, Format::JsonLines));
            }
            self.snapshot(doc).map(|s| (s.path, s.format))
        };
        let Some((path, format)) = found() else { return };
        let mut service = self.service.lock();
        let service = self.started(&mut service);
        let open =
            Open { path, format, cancel: CancellationToken::new(), uses: Vec::new(), lines: lines::Known::default() };
        service.documents.insert(doc, open);
        self.schedule(doc, service, Duration::ZERO);
    }

    fn started<'s>(&self, service: &'s mut Option<Service>) -> &'s mut Service {
        let service = service.get_or_insert_with(|| Service {
            documents: HashMap::new(),
            schemas: Arc::new(Schemas::new(self.cache.clone(), self.runtime.clone())),
            generation: 0,
        });
        service.generation += 1;
        service
    }

    /// The schemas for a check of a file that is not shown. They go a while after it, like those of a closed one.
    fn borrow_schemas(self: &Arc<Self>, format: Format) -> Option<Arc<Schemas>> {
        let generation = {
            let mut service = self.service.lock();
            if self.closed.load(Ordering::Acquire) {
                return None;
            }
            self.started(&mut service).generation
        };
        self.release_later(generation, format);
        self.schemas()
    }

    /// Settings, trust or the servers changed: every shown file is looked at again.
    pub fn reconfigure(self: &Arc<Self>) {
        let seen: Vec<DocId> = self.seen.lock().iter().copied().collect();
        for doc in seen {
            self.forget(doc);
            self.shown(doc);
        }
    }

    fn schedule(self: &Arc<Self>, doc: DocId, service: &mut Service, delay: Duration) {
        let Some(open) = service.documents.get_mut(&doc) else { return };
        open.cancel.cancel();
        open.cancel = CancellationToken::new();
        let (cancel, weak) = (open.cancel.clone(), Arc::downgrade(self));
        self.runtime.spawn(async move {
            tokio::time::sleep(delay).await;
            if cancel.is_cancelled() {
                return;
            }
            // A panic ends this check, not the IDE.
            let checked = tokio::task::spawn_blocking(move || {
                if let Some(formats) = weak.upgrade() {
                    formats.check(doc, &cancel);
                }
            });
            if let Err(e) = checked.await {
                tracing::error!("checking a configuration file failed: {e}");
            }
        });
    }

    fn check(self: &Arc<Self>, doc: DocId, cancel: &CancellationToken) {
        if let Some(path) = self.path_of_lines(doc) {
            return self.check_lines(doc, path, cancel);
        }
        let Some(snapshot) = self.snapshot(doc) else { return self.forget(doc) };
        let Some(schemas) = self.schemas() else { return };
        // Syntax problems do not wait for a download.
        let known = schemas.settled(&self.sources(&snapshot));
        if !known {
            let quick =
                self.with_context(&snapshot, &|_| None, cancel, INDEX_WAIT, |c| ide_formats::check(snapshot.file(), c));
            self.publish(doc, &snapshot, quick, Vec::new(), cancel);
        }
        let uses = Mutex::new(Vec::new());
        let pick = |node: &Node| {
            if cancel.is_cancelled() {
                return None;
            }
            let schema = self.pick(&schemas, &snapshot, node)?;
            uses.lock().push(schema.url().to_owned());
            Some(schema)
        };
        let found = self.with_context(&snapshot, &pick, cancel, INDEX_WAIT, |c| ide_formats::check(snapshot.file(), c));
        self.publish(doc, &snapshot, found, uses.into_inner(), cancel);
    }

    fn publish(
        &self,
        doc: DocId,
        of: &Snapshot,
        problems: Vec<Problem>,
        uses: Vec<String>,
        cancel: &CancellationToken,
    ) {
        let document = Document::new(&of.text);
        let items: Vec<_> = problems.into_iter().map(|p| diagnostic(&document, of.format, p)).collect();
        let advice = ide_formats::advice(of.file()).into_iter().map(|p| diagnostic(&document, of.format, p)).collect();
        // Asked before the lock: an edit holds the documents while it takes this lock. One that comes in between
        // cancels this check.
        let current = self.documents.version(doc).is_ok_and(|v| v == of.version);
        let mut service = self.service.lock();
        let Some(open) = service.as_mut().and_then(|s| s.documents.get_mut(&doc)) else { return };
        if cancel.is_cancelled() || !current {
            return;
        }
        if !uses.is_empty() {
            open.uses = uses;
        }
        if open.path != of.path {
            self.emit_advice(&open.path, open.format, Vec::new());
            self.emit(&open.path, open.format, Vec::new());
            open.path = of.path.clone();
        }
        self.emit_advice(&of.path, of.format, advice);
        self.emit(&of.path, of.format, items);
    }

    /// An inspection of its own, `DOCKERFILE_ADVICE`.
    fn emit_advice(&self, path: &Path, format: Format, items: Vec<Diagnostic>) {
        if format == Format::Dockerfile {
            self.sink.emit(IdeEvent::Diagnostics { path: path.into(), source: DOCKERFILE_ADVICE.into(), items });
        }
    }

    fn emit(&self, path: &Path, format: Format, mut items: Vec<Diagnostic>) {
        for code in format.support().map_or(&[][..], |s| s.inspections()) {
            let own = items.extract_if(.., |d| d.code.as_deref() == Some(code)).collect();
            self.sink.emit(IdeEvent::Diagnostics { path: path.into(), source: (*code).into(), items: own });
        }
        self.sink.emit(IdeEvent::Diagnostics { path: path.into(), source: source(format), items });
    }

    /// The document is no longer served here; what it reported goes.
    fn forget(self: &Arc<Self>, doc: DocId) {
        let mut guard = self.service.lock();
        let Some(service) = guard.as_mut() else { return };
        let Some(open) = service.documents.remove(&doc) else { return };
        open.cancel.cancel();
        self.emit_advice(&open.path, open.format, Vec::new());
        self.emit(&open.path, open.format, Vec::new());
        let (generation, format) = (service.generation, open.format);
        drop(guard);
        self.release_later(generation, format);
    }

    fn release_later(self: &Arc<Self>, generation: u64, format: Format) {
        let (weak, after) = (Arc::downgrade(self), *self.release_after.lock());
        self.runtime.spawn(async move {
            tokio::time::sleep(after).await;
            if let Some(formats) = weak.upgrade() {
                formats.release(generation, format);
            }
        });
    }

    /// A file of the project was changed, made or deleted, in an editor or on disk: the shown files that may read it are
    /// looked at again.
    pub(crate) fn file_changed(self: &Arc<Self>, path: &Path) {
        // Every format hears of it, also one whose files are being read right now.
        let concerned: Vec<&str> =
            SUPPORTED.iter().map(|(_, s)| s).filter(|s| s.changed(path)).map(|s| s.name()).collect();
        if concerned.is_empty() {
            return;
        }
        let mut guard = self.service.lock();
        let Some(service) = guard.as_mut() else { return };
        let reads = |open: &Open| open.path != path && concerned.contains(&open.format.name());
        let docs: Vec<DocId> = service.documents.iter().filter(|(_, o)| reads(o)).map(|(id, _)| *id).collect();
        for doc in docs {
            self.schedule(doc, service, DEBOUNCE * 2);
        }
    }

    fn release(&self, generation: u64, format: Format) {
        let mut guard = self.service.lock();
        let Some(service) = guard.as_mut() else { return };
        if let Some(support) = format.support().filter(|_| service.documents.values().all(|d| d.format != format)) {
            support.release();
            ide_core::memory::release_free_pages_soon();
        }
        if service.documents.is_empty() {
            if service.generation == generation {
                *guard = None;
                drop(guard);
                ide_core::memory::release_free_pages_soon();
            }
            return;
        }
        let used: Vec<String> = service.documents.values().flat_map(|d| d.uses.iter().cloned()).collect();
        if service.schemas.retain(&used) {
            ide_core::memory::release_free_pages_soon();
        }
    }

    fn schemas(&self) -> Option<Arc<Schemas>> {
        let schemas = self.service.lock().as_ref().map(|s| s.schemas.clone())?;
        schemas.set_offline(self.settings.read_effective(|s| s.general.block_background_requests));
        Some(schemas)
    }

    fn sources(&self, of: &Snapshot) -> schemas::Lookup {
        let trusted = self.trusted.load(Ordering::Acquire);
        schemas::Lookup::new(&self.settings, &self.languages, &self.root, trusted, &of.path, of.format, &of.text)
    }

    /// The schema of one document of the file; blocks while it loads.
    fn pick(&self, schemas: &Schemas, of: &Snapshot, node: &Node) -> Option<Arc<Schema>> {
        let source = schemas.find(&self.sources(of))?;
        let schema = schemas.schema(&source.for_document(node)?, &self.sources(of), node)?;
        if let Some(name) = source.name {
            schema.name.get_or_init(|| name);
        }
        Some(schema)
    }

    /// `wait`: for the index of the project, when the file needs it.
    fn with_context<T>(
        &self,
        of: &Snapshot,
        schema: ide_formats::Pick<'_>,
        cancel: &CancellationToken,
        wait: Duration,
        run: impl FnOnce(&Context<'_>) -> T,
    ) -> T {
        let imports = imports::Imports::new(self, &of.path);
        let xml = of.format == Format::Xml;
        let project = files::ProjectFiles::new(self, &of.path);
        let project = project.as_ref();
        let contexts = match project {
            Some((files, path)) if of.format == Format::Dockerfile => files::contexts(files, path),
            _ => Vec::new(),
        };
        run(&Context {
            schema,
            siblings: &|| siblings(of),
            import: &|name| if xml { imports.schema(name) } else { imports.open(name) },
            imports: &|| imports.all(),
            root: of.path.starts_with(&self.root).then_some(self.root.as_path()),
            read: &|path| imports.read(path),
            schema_copy: &|config, address| self.schema_copy(config, address),
            list: &|folder| imports.list(folder),
            files: &|accepts| imports.of_project(accepts, cancel),
            cancelled: &|| cancel.is_cancelled(),
            indent: "  ",
            project: project.map(|(files, path)| ide_formats::Project { files, path, contexts: &contexts }),
            indexed: &|| self.indexed(wait),
        })
    }

    /// Runs `ask` on the document with its schemas, off the async threads.
    async fn ask<T: Send + 'static>(
        self: &Arc<Self>,
        doc: DocId,
        ask: impl FnOnce(&Snapshot, &Context<'_>) -> T + Send + 'static,
    ) -> Option<T> {
        self.ask_within(SCHEMA_WAIT, doc, ask).await
    }

    async fn ask_within<T: Send + 'static>(
        self: &Arc<Self>,
        wait: Duration,
        doc: DocId,
        ask: impl FnOnce(&Snapshot, &Context<'_>) -> T + Send + 'static,
    ) -> Option<T> {
        self.try_ask(wait, doc, ask).await.ok().flatten()
    }

    /// `None`: the document is none of ours. An error: there was no answer, or none in time.
    async fn try_ask<T: Send + 'static>(
        self: &Arc<Self>,
        wait: Duration,
        doc: DocId,
        ask: impl FnOnce(&Snapshot, &Context<'_>) -> T + Send + 'static,
    ) -> IdeResult<Option<T>> {
        let Some(snapshot) = self.snapshot(doc) else { return Ok(None) };
        self.shown(doc);
        let (this, Some(schemas)) = (self.clone(), self.schemas()) else { return Ok(None) };
        let cancel = CancellationToken::new();
        // Whoever stops waiting, by a timeout or by dropping the request, stops the work.
        let _stop = cancel.clone().drop_guard();
        let answer = tokio::task::spawn_blocking(move || {
            let schema = |node: &Node| this.pick(&schemas, &snapshot, node);
            this.with_context(&snapshot, &schema, &cancel, Duration::ZERO, |c| ask(&snapshot, c))
        });
        match tokio::time::timeout(wait, answer).await {
            Ok(Ok(answer)) => Ok(Some(answer)),
            Ok(Err(e)) => {
                tracing::error!("a request about a configuration file failed: {e}");
                Err(IdeError::new(ErrorKind::Internal, format!("reading the file failed: {e}")))
            }
            Err(_) => Err(IdeError::new(ErrorKind::TimedOut, "reading the files of the project took too long")),
        }
    }

    pub async fn completion(self: &Arc<Self>, doc: DocId, pos: Pos) -> Option<CompletionList> {
        let (root, settings) = (self.root.clone(), self.settings.effective());
        let items = self
            .ask(doc, move |of, context| {
                let document = Document::new(&of.text);
                let offset = document.pos_to_byte(pos);
                let spring = spring::of_properties(&root, &of.path, of.format, &settings);
                let items = match spring {
                    Some(keys) => keys.complete(&of.text, offset),
                    None => ide_formats::complete(of.file(), offset, context),
                };
                let items = items.into_iter().enumerate().map(|(n, item)| completion(&document, &of.text, n, item));
                items.collect::<Vec<_>>()
            })
            .await?;
        Some(CompletionList { is_incomplete: false, items })
    }

    pub async fn hover(self: &Arc<Self>, doc: DocId, pos: Pos) -> Option<Hover> {
        let (root, settings) = (self.root.clone(), self.settings.effective());
        self.ask(doc, move |of, context| {
            let document = Document::new(&of.text);
            let offset = document.pos_to_byte(pos);
            let spring = spring::of_properties(&root, &of.path, of.format, &settings);
            let (span, value) = match spring {
                Some(keys) => keys.hover(&of.text, offset)?,
                None => ide_formats::hover(of.file(), offset, context)?,
            };
            let contents = Markup { kind: "markdown".into(), value };
            Some(Hover { contents, range: Some(range(&document, &span)) })
        })
        .await?
    }

    pub fn completion_triggers(&self, doc: DocId) -> &'static [&'static str] {
        self.format_of(doc).map_or(&[], Format::triggers)
    }

    /// The schemas of the document (`all`: every known one, the document's first); `None` when it is not served here.
    pub async fn known_schemas(self: &Arc<Self>, doc: DocId, all: bool) -> Option<Vec<ide_lsp::YamlSchema>> {
        let snapshot = self.snapshot(doc).filter(|s| s.format.has_schemas())?;
        self.shown(doc);
        let (this, schemas) = (self.clone(), self.schemas()?);
        let list = tokio::task::spawn_blocking(move || {
            let lookup = this.sources(&snapshot);
            let own = schemas.find(&lookup).filter(|s| s.url != ide_lsp::NO_SCHEMA_URL).map(|s: Source| s.describe());
            let mut out: Vec<_> = own.into_iter().collect();
            if all {
                out.extend(schemas.all(&lookup));
                let mut seen = HashSet::new();
                out.retain(|s| seen.insert(s.uri.clone()));
            }
            out
        });
        list.await.ok()
    }

    /// The Structure view of a file with keys and values; asking for it wakes nothing.
    pub fn outline(&self, path: &Path, language: &ide_core::LanguageId, text: &str) -> Option<Vec<OutlineItem>> {
        fn item(document: &Document, of: ide_formats::Outline) -> OutlineItem {
            OutlineItem {
                name: of.name,
                detail: of.detail,
                kind: SymbolKind::Key,
                range: range(document, &of.span),
                selection_range: range(document, &of.name_span),
                children: of.children.into_iter().map(|c| item(document, c)).collect(),
                visibility: None,
                implements: None,
                self_type: None,
            }
        }
        // Of records only the first ones are listed.
        let fits = |f: &Format| text.len() <= MAX_BYTES || *f == Format::JsonLines;
        let format = self.serves(path, language).filter(|f| f.has_schemas() && fits(f))?;
        let document = Document::new(text);
        Some(ide_formats::outline(format, text).into_iter().map(|o| item(&document, o)).collect())
    }

    /// The edits' result of formatting the document; `None` when it is not formatted here.
    pub fn formatted(&self, path: &Path, language: &ide_core::LanguageId, text: &str, indent: &str) -> Option<String> {
        let format = self.serves(path, language)?;
        let config = (format == Format::Toml).then(|| taplo_config(path, &self.root)).flatten();
        if let Some(support) = format.support() {
            return support.format(ide_formats::File { format, path, text }, indent);
        }
        ide_formats::format(format, text, indent, config.as_deref())
    }

    /// Whether [`Self::formatted`] formats files like this one.
    pub fn can_format(&self, path: &Path, language: &ide_core::LanguageId) -> bool {
        self.serves(path, language).is_some_and(Format::can_format)
    }

    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        if let Some(service) = self.service.lock().take() {
            for open in service.documents.into_values() {
                open.cancel.cancel();
                self.emit_advice(&open.path, open.format, Vec::new());
                self.emit(&open.path, open.format, Vec::new());
                if let Some(support) = open.format.support() {
                    support.release();
                }
            }
        }
    }
}

/// The nearest `taplo.toml` up to the project folder.
fn taplo_config(path: &Path, root: &Path) -> Option<String> {
    path.ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(root))
        .flat_map(|dir| [dir.join(".taplo.toml"), dir.join("taplo.toml")])
        .find_map(|file| std::fs::read_to_string(file).ok())
}

fn source(format: Format) -> String {
    format!("openidea-{}", format.name().to_lowercase().replace(' ', "-"))
}

/// What the problems of the format with that code are reported as.
fn producer(format: Format, code: &str) -> String {
    let own = format.support().is_some_and(|s| s.inspections().contains(&code));
    if own { code.to_owned() } else { source(format) }
}

fn range(document: &Document, span: &std::ops::Range<usize>) -> Range {
    Range::new(document.byte_to_pos(span.start), document.byte_to_pos(span.end))
}

fn diagnostic(document: &Document, format: Format, problem: Problem) -> Diagnostic {
    Diagnostic {
        range: range(document, &problem.span),
        severity: match problem.severity {
            Severity::Error => ide_core::Severity::Error,
            Severity::Warning => ide_core::Severity::Warning,
            Severity::Hint => ide_core::Severity::Hint,
        },
        message: problem.message,
        source: Some(format.name().into()),
        code: Some(problem.code.into()),
        unnecessary: false,
        deprecated: problem.deprecated,
        server: Some(producer(format, problem.code)),
    }
}

fn completion(document: &Document, text: &str, n: usize, item: Item) -> CompletionItem {
    CompletionItem {
        // The typed text may begin with a quote.
        filter_text: text
            .get(item.replace.clone())
            .filter(|t| t.starts_with(['"', '\'']))
            .map(|t| format!("{}{}", &t[..1], item.label)),
        label: item.label,
        label_detail: None,
        label_description: item.detail.clone(),
        detail: item.detail,
        kind: Some(match item.kind {
            ItemKind::Property => CompletionKind::Property,
            ItemKind::Value => CompletionKind::Value,
            ItemKind::Keyword => CompletionKind::Keyword,
            ItemKind::Type => CompletionKind::Class,
            ItemKind::File => CompletionKind::File,
            ItemKind::Variable => CompletionKind::Variable,
        }),
        documentation: item.documentation.map(|value| Markup { kind: "markdown".into(), value }),
        sort_text: Some(format!("{n:05}")),
        preselect: false,
        deprecated: item.deprecated,
        is_snippet: true,
        insert_text: item.insert,
        replace_range: Some(range(document, &item.replace)),
        replace_range_tab: None,
        additional_edits: Vec::new(),
        commit_characters: Vec::new(),
        command: None,
        data: None,
        server: ServerId(0),
        distance: None,
    }
}

/// Follows the documents of a project; holds the module weakly, as the module holds the documents.
pub(crate) struct FormatsObserver(pub std::sync::Weak<Formats>);

impl DocumentObserver for FormatsObserver {
    /// JSON Lines files are checked at any size.
    fn follows_large(&self) -> bool {
        true
    }

    fn changed(&self, id: DocId, path: &Path, version: u32, changes: &[AppliedChange], _: &dyn Fn() -> String) {
        let Some(formats) = self.0.upgrade() else { return };
        formats.file_changed(path);
        if let Some(service) = formats.service.lock().as_mut() {
            if let Some(open) = service.documents.get_mut(&id) {
                open.lines.edited(version, changes);
            }
            formats.schedule(id, service, DEBOUNCE);
            // Those that read other files may read this one; code typed elsewhere is not their business.
            let ours = service.documents.contains_key(&id);
            let may_read = |d: &Open| d.format.reads_others() && (ours || d.path.extension() == path.extension());
            let others: Vec<DocId> =
                service.documents.iter().filter(|(o, d)| **o != id && may_read(d)).map(|(o, _)| *o).collect();
            for other in others {
                formats.schedule(other, service, DEBOUNCE * 2);
            }
        }
        if files::is_read_by_others(path) {
            formats.look_again();
        }
    }

    fn closed(&self, id: DocId, path: &Path) {
        if let Some(formats) = self.0.upgrade() {
            formats.seen.lock().remove(&id);
            formats.forget(id);
            // What was typed and not saved is gone.
            formats.file_changed(path);
        }
    }
}
