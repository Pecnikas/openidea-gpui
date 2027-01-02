//! Which schema describes a file, and where it comes from: the network, kept on disk, or a file of the project.

use super::imports::lexical;
use globset::GlobBuilder;
use ide_core::settings::{ComposeFileOverride, JsonSchemaMapping};
use ide_formats::Format;
use ide_formats::schema::Schema;
use ide_formats::value::Node;
use ide_language::LanguageRegistry;
use ide_lsp::{NO_SCHEMA_URL, YamlSchema};
use ide_workspace::SettingsStore;
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};

const CATALOG: &str = "https://www.schemastore.org/api/json/catalog.json";
/// The Kubernetes objects of one release, a file for each; yaml-language-server uses the same collection.
const KUBERNETES: &str =
    "https://raw.githubusercontent.com/yannh/kubernetes-json-schema/master/v1.32.1-standalone-strict/";
/// A copy on disk is asked for again after this long; until then, and without a network, it is used as it is.
const FRESH: Duration = Duration::from_secs(7 * 24 * 3600);
/// A download that failed is not tried again before this.
const RETRY: Duration = Duration::from_secs(300);
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_BYTES: usize = 16 << 20;
/// Hosts a project that is not trusted may have schemas loaded from.
const KNOWN_HOSTS: [&str; 3] = ["www.schemastore.org", "json.schemastore.org", "raw.githubusercontent.com"];

/// A schema a file is matched with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub url: String,
    pub name: Option<String>,
    description: Option<String>,
}

impl Source {
    fn new(url: impl Into<String>, name: Option<&str>) -> Self {
        Self { url: url.into(), name: name.map(str::to_owned), description: None }
    }

    pub fn describe(&self) -> YamlSchema {
        YamlSchema {
            uri: self.url.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            used_for_current_file: true,
        }
    }

    /// The URL for one document of the file; `None` when nothing describes it.
    pub fn for_document(&self, document: &Node) -> Option<String> {
        if self.url == NO_SCHEMA_URL {
            return None;
        }
        if self.url != ide_lsp::KUBERNETES_SCHEMA {
            return Some(self.url.clone());
        }
        kubernetes(document)
    }
}

/// `apps/v1` `Deployment` → `deployment-apps-v1.json`. Custom resources are not in the collection.
fn kubernetes(document: &Node) -> Option<String> {
    let version = document.get("apiVersion")?.as_str()?;
    let kind = document.get("kind")?.as_str()?;
    let (group, version) = version.rsplit_once('/').unwrap_or(("", version));
    let word = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.');
    if !word(kind) || !word(version) || !(group.is_empty() || word(group)) {
        return None;
    }
    if group.contains('.') && !group.ends_with(".k8s.io") {
        return None;
    }
    let group = group.split('.').next().filter(|g| !g.is_empty()).map(|g| format!("{g}-")).unwrap_or_default();
    Some(format!("{KUBERNETES}{}-{group}{version}.json", kind.to_ascii_lowercase()))
}

/// A mapping of `languages/*.toml`.
pub(super) struct Builtin {
    pub url: String,
    pub files: Vec<String>,
    /// A schema written there itself; `url` only names it.
    pub inline: Option<Arc<Value>>,
}

/// What decides about the schema of a file.
pub struct Lookup {
    /// The file relative to its project, with `/`.
    relative: String,
    path: String,
    trusted: bool,
    root: PathBuf,
    /// The choice of the status bar.
    chosen: Option<String>,
    /// Named in the file itself.
    own: Option<String>,
    mappings: Vec<JsonSchemaMapping>,
    /// The mappings of the language definitions.
    builtin: Vec<Builtin>,
    /// What the content of a YAML file says it is.
    detected: Option<String>,
    /// The user said whether it is a Compose file.
    compose: Option<ComposeFileOverride>,
}

impl Lookup {
    pub fn new(
        settings: &SettingsStore,
        languages: &LanguageRegistry,
        root: &Path,
        trusted: bool,
        path: &Path,
        format: Format,
        text: &str,
    ) -> Self {
        let owner = crate::ops::yaml::owner(root, path);
        let effective = if owner == root { settings.effective() } else { settings.effective_for(&owner) };
        let slashes = |p: &Path| p.to_string_lossy().replace('\\', "/");
        let relative = path.strip_prefix(&owner).map(slashes).unwrap_or_else(|_| slashes(path));
        let chosen = effective.files.schema_overrides.get(&relative).filter(|u| !u.trim().is_empty()).cloned();
        let own = ide_formats::own_schema(format, text).and_then(|url| located(&url, path.parent()?));
        let detected = (format == Format::Yaml)
            .then(|| {
                let helm = ide_lsp::helm_values_schema(path);
                ide_lsp::detected_schema_with(path, helm.as_deref(), text).map(|s| s.into_owned())
            })
            .flatten();
        let compose = effective.files.compose_file_overrides.iter().find_map(|(file, choice)| {
            let file = Path::new(file);
            (if file.is_absolute() { file == path } else { owner.join(file) == path }).then(|| choice.clone())
        });
        let mut builtin = builtin(languages, format);
        if format == Format::Yaml {
            builtin.extend(super::spring::keys(root, path, &effective).map(|keys| keys.builtin()));
        }
        Self {
            relative,
            path: slashes(path),
            compose,
            trusted,
            mappings: effective.json_schemas.clone(),
            builtin,
            root: owner,
            chosen,
            own,
            detected,
        }
    }

    /// Settings › JSON Schema Mappings: patterns relative to the project, later `!pattern`s take files out.
    fn mapped(&self) -> Option<Source> {
        self.mappings.iter().find_map(|m| {
            let file =
                |f: &str| f.trim().replace('\\', "/").trim_start_matches("./").trim_start_matches('/').to_owned();
            let hits = |pattern: &str| glob(&file(pattern), &self.relative);
            let out = m.files.iter().filter_map(|f| f.trim().strip_prefix('!')).any(hits);
            let schema = m.schema.trim();
            let itself = file(schema) == self.relative;
            if schema.is_empty() || out || itself || !m.files.iter().any(|f| !f.trim().starts_with('!') && hits(f)) {
                return None;
            }
            Some(Source::new(located(schema, &self.root)?, Some(m.name.as_str()).filter(|n| !n.trim().is_empty())))
        })
    }

    /// The schema without a look at the catalog; `Err` when the catalog decides.
    fn direct(&self) -> Result<Option<Source>, ()> {
        if let Some(url) = &self.chosen {
            return Ok(located(url, &self.root).map(|url| Source::new(url, None)));
        }
        if let Some(url) = &self.own {
            return Ok(Some(Source::new(url.clone(), None)));
        }
        if let Some(source) = self.mapped() {
            return Ok(Some(source));
        }
        if self.compose == Some(ComposeFileOverride::Kept) {
            return Ok(Some(Source::new(ide_language::COMPOSE_SCHEMA_URL, None)));
        }
        let builtin = self.builtin.iter().filter(|b| {
            self.compose != Some(ComposeFileOverride::Excluded) || b.url != ide_language::COMPOSE_SCHEMA_URL
        });
        if let Some(known) = builtin.into_iter().find(|b| b.files.iter().any(|p| matches(p, &self.path))) {
            return Ok(Some(Source::new(known.url.clone(), None)));
        }
        let excluded = |url: &&String| {
            self.compose != Some(ComposeFileOverride::Excluded) || *url != ide_language::COMPOSE_SCHEMA_URL
        };
        if let Some(url) = self.detected.as_ref().filter(excluded) {
            let name = (url == ide_lsp::KUBERNETES_SCHEMA).then_some("Kubernetes");
            return Ok(Some(Source::new(url.clone(), name)));
        }
        Err(())
    }

    /// Whether the project may have `url` loaded.
    fn allows(&self, url: &str) -> bool {
        if let Some(path) =
            url::Url::parse(url).ok().filter(|u| u.scheme() == "file").and_then(|u| u.to_file_path().ok())
        {
            return self.trusted || path.starts_with(&self.root);
        }
        let host = url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned));
        self.trusted
            || host.is_some_and(|h| KNOWN_HOSTS.contains(&h.as_str())) && url.starts_with("https://")
            || self.builtin.iter().any(|b| b.url == url)
    }
}

/// `schema` as a URL: a path is relative to `base`.
fn located(schema: &str, base: &Path) -> Option<String> {
    if schema == NO_SCHEMA_URL
        || schema.starts_with("http://")
        || schema.starts_with("https://")
        || schema.starts_with("file://")
    {
        return Some(schema.to_owned());
    }
    if schema.contains("://") {
        return None;
    }
    let (file, fragment) = schema.split_once('#').map_or((schema, None), |(f, r)| (f, Some(r)));
    // Without `..`: a schema is looked up by its address, and the address tells whether it is in the project.
    let mut url = url::Url::from_file_path(dunce::simplified(&lexical(&base.join(file)))).ok()?;
    url.set_fragment(fragment);
    Some(url.into())
}

/// The mappings of `languages/*.toml`, written there for the servers.
fn builtin(languages: &LanguageRegistry, format: Format) -> Vec<Builtin> {
    let settings = |language: &str, server: &str| {
        let config = languages.get(&ide_core::LanguageId::new(language))?;
        config.language_servers.iter().find(|s| s.name == server)?.settings.clone()
    };
    let list = |v: &Value| match v {
        Value::String(one) => vec![one.clone()],
        v => v.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect(),
    };
    if format == Format::Yaml {
        let settings = settings("yaml", ide_sdk::json_schemas::YAML_SERVER).unwrap_or_default();
        let schemas = settings.pointer("/yaml/schemas").and_then(Value::as_object);
        let entry = |(url, files): (&String, &Value)| Builtin { url: url.clone(), files: list(files), inline: None };
        return schemas.into_iter().flatten().map(entry).collect();
    }
    if !matches!(format, Format::Json | Format::Jsonc) {
        return Vec::new();
    }
    let entry = |s: &Value| {
        let files = list(s.get("fileMatch")?);
        let inline = s.get("schema").cloned().map(Arc::new);
        let url = match s.get("url").and_then(Value::as_str) {
            Some(url) => url.to_owned(),
            None => format!("openidea://schemas/{}", files.first()?.trim_start_matches("*.")),
        };
        Some(Builtin { url, files, inline })
    };
    // `tsconfig.json` is a JSON file with comments, `package.json` is not: which list names a file does not matter.
    let of = |language| settings(language, ide_sdk::json_schemas::JSON_SERVER);
    let lists = ["json", "jsonc"].into_iter().filter_map(of);
    let read = |s: Value| -> Vec<Builtin> {
        let schemas = s.pointer("/json/schemas").and_then(Value::as_array);
        schemas.into_iter().flatten().filter_map(entry).collect()
    };
    let mut out: Vec<Builtin> = lists.flat_map(read).collect();
    let mut seen = std::collections::HashSet::new();
    out.retain(|b| seen.insert(b.url.clone()));
    out
}

fn glob(pattern: &str, path: &str) -> bool {
    let built = GlobBuilder::new(pattern).literal_separator(true).empty_alternates(true).build();
    built.is_ok_and(|g| g.compile_matcher().is_match(path))
}

/// A pattern of the catalog or a language definition: anywhere below the root.
fn matches(pattern: &str, path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let last = pattern.rsplit('/').next().unwrap_or(pattern);
    // Thousands of patterns are looked at: only a few are worth building.
    let plain = last.find(['*', '?', '[', '{', '!', '(']).unwrap_or(last.len());
    if !name.starts_with(&last[..plain]) || plain == last.len() && name.len() != last.len() {
        return false;
    }
    if plain == last.len() && !pattern.contains('/') {
        return true;
    }
    glob(&format!("**/{}", pattern.trim_start_matches("**/").trim_start_matches('/')), path.trim_start_matches('/'))
}

struct Entry {
    name: String,
    description: String,
    url: String,
    files: Vec<String>,
}

/// SchemaStore's list: which files its schemas are for.
struct Catalog(Vec<Entry>);

impl Catalog {
    fn read(value: &Value) -> Self {
        let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        let entries = value.get("schemas").and_then(Value::as_array).into_iter().flatten().map(|s| Entry {
            name: text(s, "name"),
            description: text(s, "description"),
            url: text(s, "url"),
            files: s
                .get("fileMatch")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        });
        Self(entries.collect())
    }

    fn find(&self, path: &str) -> Option<Source> {
        let entry = self.0.iter().find(|e| {
            let hit = |f: &&String| matches(f.trim_start_matches('!'), path);
            e.files.iter().filter(|f| !f.starts_with('!')).any(|f| hit(&f))
                && !e.files.iter().filter(|f| f.starts_with('!')).any(|f| hit(&f))
        })?;
        Some(entry.source())
    }
}

impl Entry {
    fn source(&self) -> Source {
        let some = |t: &String| Some(t.clone()).filter(|t| !t.is_empty());
        Source { url: self.url.clone(), name: some(&self.name), description: some(&self.description) }
    }
}

#[derive(Default)]
struct Slot {
    schema: OnceLock<Option<Arc<Schema>>>,
}

struct Kept {
    slot: Arc<Slot>,
    /// Of a schema that is a file: it is read again when it changes.
    modified: Option<SystemTime>,
    failed: Option<Instant>,
}

/// The schemas in use.
pub struct Schemas {
    cache: PathBuf,
    runtime: tokio::runtime::Handle,
    catalog: Mutex<Option<Arc<OnceLock<Option<Catalog>>>>>,
    catalog_failed: Mutex<Option<Instant>>,
    kept: Mutex<HashMap<String, Kept>>,
    /// Texts that could not be loaded, and when.
    missing: Mutex<HashMap<String, Instant>>,
    /// Background requests are blocked: only what is on disk is used.
    offline: AtomicBool,
}

impl Schemas {
    pub fn new(cache: PathBuf, runtime: tokio::runtime::Handle) -> Self {
        Self {
            cache,
            runtime,
            catalog: Mutex::default(),
            catalog_failed: Mutex::default(),
            kept: Mutex::default(),
            missing: Mutex::default(),
            offline: AtomicBool::new(false),
        }
    }

    /// Settings › General › Block background requests.
    pub fn set_offline(&self, offline: bool) {
        // What could not be loaded may be allowed now.
        if self.offline.swap(offline, Ordering::Relaxed) && !offline {
            *self.catalog_failed.lock() = None;
            self.missing.lock().clear();
            self.kept.lock().retain(|_, k| k.failed.is_none());
        }
    }

    pub fn loaded(&self) -> Vec<String> {
        let kept = self.kept.lock();
        let mut urls: Vec<String> =
            kept.iter().filter(|(_, k)| matches!(k.slot.schema.get(), Some(Some(_)))).map(|(u, _)| u.clone()).collect();
        urls.sort();
        urls
    }

    pub fn has_catalog(&self) -> bool {
        self.catalog.lock().as_ref().is_some_and(|c| matches!(c.get(), Some(Some(_))))
    }

    /// Lets go of every schema but `used`; whether there was one.
    pub fn retain(&self, used: &[String]) -> bool {
        let mut kept = self.kept.lock();
        let before = kept.len();
        kept.retain(|url, _| used.contains(url));
        kept.len() < before
    }

    /// Whether the answer about the file's schema takes no download.
    pub fn settled(&self, lookup: &Lookup) -> bool {
        match lookup.direct() {
            Ok(None) => true,
            Ok(Some(source)) => {
                source.url == NO_SCHEMA_URL
                    || self.kept.lock().get(&source.url).is_some_and(|k| k.slot.schema.get().is_some())
            }
            Err(()) => {
                let catalog = self.catalog.lock().clone();
                let Some(catalog) = catalog.as_ref().and_then(|c| c.get()) else { return false };
                let found = catalog.as_ref().and_then(|c| c.find(&lookup.path));
                found.is_none_or(|s| self.kept.lock().get(&s.url).is_some_and(|k| k.slot.schema.get().is_some()))
            }
        }
    }

    /// The schema the file is matched with; may wait for the catalog.
    pub fn find(&self, lookup: &Lookup) -> Option<Source> {
        match lookup.direct() {
            Ok(source) => source,
            Err(()) => self.with_catalog(|c| c.find(&lookup.path)).flatten(),
        }
    }

    /// Every schema for files of this format, by name.
    pub fn all(&self, lookup: &Lookup) -> Vec<YamlSchema> {
        let list = self.with_catalog(|catalog| {
            let mut all: Vec<YamlSchema> = catalog
                .0
                .iter()
                .map(|e| YamlSchema { used_for_current_file: false, ..e.source().describe() })
                .collect();
            all.sort_by_cached_key(|s| s.label().to_lowercase());
            all
        });
        let mapped = lookup.mappings.iter().filter_map(|m| {
            let name = Some(m.name.clone()).filter(|n| !n.trim().is_empty());
            let uri = located(m.schema.trim(), &lookup.root)?;
            Some(YamlSchema { uri, name, description: None, used_for_current_file: false })
        });
        mapped.chain(list.unwrap_or_default()).filter(|s| s.uri != NO_SCHEMA_URL).collect()
    }

    fn with_catalog<T>(&self, ask: impl FnOnce(&Catalog) -> T) -> Option<T> {
        if self.catalog_failed.lock().is_some_and(|at| at.elapsed() < RETRY) {
            return None;
        }
        let slot = self.catalog.lock().get_or_insert_default().clone();
        let catalog = slot.get_or_init(|| self.fetch(CATALOG).map(|v| Catalog::read(&v)));
        if catalog.is_none() {
            *self.catalog_failed.lock() = Some(Instant::now());
            *self.catalog.lock() = None;
        }
        catalog.as_ref().map(ask)
    }

    /// The schema at `url`, loaded once however many ask for it at the same time.
    /// `node` decides which of the schemas it refers to are needed.
    pub fn schema(&self, url: &str, lookup: &Lookup, node: &Node) -> Option<Arc<Schema>> {
        let schema = self.with(url, lookup, node, &[])?;
        if !schema.lacks(node) {
            return Some(schema);
        }
        // Another file, or a key added since, needs more of it: the old one goes once nobody uses it.
        self.kept
            .lock()
            .retain(|kept, k| kept != url || !matches!(k.slot.schema.get(), Some(Some(s)) if s.lacks(node)));
        self.with(url, lookup, node, &schema.loaded())
    }

    fn with(&self, url: &str, lookup: &Lookup, node: &Node, keep: &[String]) -> Option<Arc<Schema>> {
        if !lookup.allows(url) {
            return None;
        }
        let modified = file_path(url).and_then(|p| std::fs::metadata(p).ok()?.modified().ok());
        let slot = {
            let mut kept = self.kept.lock();
            let stale = kept
                .get(url)
                .is_some_and(|k| k.modified != modified || k.failed.is_some_and(|at| at.elapsed() >= RETRY));
            if stale {
                kept.remove(url);
            }
            let entry = || Kept { slot: Arc::default(), modified, failed: None };
            kept.entry(url.to_owned()).or_insert_with(entry).slot.clone()
        };
        let schema = slot.schema.get_or_init(|| {
            let loaded = Schema::load_for(url, node, keep, &mut |url| {
                if !lookup.allows(url) && file_path(url).is_some() {
                    return None;
                }
                let inline = lookup.builtin.iter().find(|b| b.url == url).and_then(|b| b.inline.clone());
                inline.or_else(|| self.fetch(url).map(Arc::new))
            });
            if let Some(problem) = loaded.as_ref().and_then(|s| s.problem.as_ref()) {
                tracing::warn!("{url}: nothing is checked with this schema: {problem}");
            }
            loaded.map(Arc::new)
        });
        if schema.is_none()
            && let Some(kept) = self.kept.lock().get_mut(url)
        {
            kept.failed.get_or_insert_with(Instant::now);
        }
        schema.clone()
    }

    /// The text at `url` (an XSD or a DTD): the copy on disk, or the network. Blocks.
    pub fn text(&self, url: &str) -> Option<String> {
        let failed = |at: &Instant| at.elapsed() < RETRY;
        if self.missing.lock().get(url).is_some_and(failed) {
            return None;
        }
        let text = self.kept_or_downloaded(url, "xml", |bytes| String::from_utf8(bytes.to_vec()).ok());
        if text.is_none() {
            self.missing.lock().insert(url.to_owned(), Instant::now());
        }
        text
    }

    /// The JSON at `url`: a file, the copy on disk, or the network. Blocks.
    fn fetch(&self, url: &str) -> Option<Value> {
        if let Some(path) = file_path(url) {
            let text = std::fs::read_to_string(&path).ok()?;
            // A schema of the project may have comments.
            return serde_json::from_str(&text)
                .ok()
                .or_else(|| Some(ide_formats::json::parse(&text, true).0?.to_json()));
        }
        self.kept_or_downloaded(url, "json", |bytes| serde_json::from_slice::<Value>(bytes).ok())
    }

    /// What `read` makes of the copy of `url` on disk, or of a new download.
    fn kept_or_downloaded<T>(&self, url: &str, extension: &str, read: impl Fn(&[u8]) -> Option<T>) -> Option<T> {
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return None;
        }
        let copy = copy_of(&self.cache, url).with_extension(extension);
        let age = std::fs::metadata(&copy).and_then(|m| m.modified()).ok().map(|m| m.elapsed().unwrap_or_default());
        let kept = || std::fs::read(&copy).ok().and_then(|b| read(&b));
        if age.is_some_and(|age| age < FRESH)
            && let Some(value) = kept()
        {
            return Some(value);
        }
        if self.offline.load(Ordering::Relaxed) {
            return kept();
        }
        let stale = age.is_some().then(kept).flatten();
        let downloaded = self.runtime.block_on(download(url));
        match downloaded {
            Ok(bytes) => match read(&bytes) {
                Some(value) => {
                    if let Err(e) = write(&copy, &bytes) {
                        tracing::debug!("{}: {e}", copy.display());
                    }
                    Some(value)
                }
                None => {
                    tracing::warn!("{url} is no {extension} schema");
                    stale
                }
            },
            Err(e) => {
                tracing::info!("schema {url}: {e}");
                stale
            }
        }
    }
}

/// Where the copy of `url` is kept.
pub fn copy_of(cache: &Path, url: &str) -> PathBuf {
    cache.join(format!("{}.json", &blake3::hash(url.as_bytes()).to_hex()[..32]))
}

fn file_path(url: &str) -> Option<PathBuf> {
    url::Url::parse(url).ok().filter(|u| u.scheme() == "file")?.to_file_path().ok()
}

/// Written whole or not at all: another window may read it.
pub(super) fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    std::io::Write::write_all(&mut file, bytes)?;
    file.persist(path).map(drop).map_err(|e| e.error)
}

async fn download(url: &str) -> Result<Vec<u8>, String> {
    let ask = async {
        let client = ide_http::client::shared().map_err(|e| e.message)?;
        let fail = |e: reqwest::Error| ide_http::client::describe(&e);
        let mut answer = client.get(url).send().await.and_then(|r| r.error_for_status()).map_err(fail)?;
        let mut bytes = Vec::new();
        while let Some(chunk) = answer.chunk().await.map_err(fail)? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() > MAX_BYTES {
                return Err("too big".to_owned());
            }
        }
        Ok(bytes)
    };
    tokio::time::timeout(TIMEOUT, ask).await.map_err(|_| "no answer".to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_match_like_the_servers_do() {
        assert!(matches("package.json", "/w/app/package.json"));
        assert!(!matches("package.json", "/w/app/my-package.json"));
        assert!(matches("tsconfig.*.json", "/w/tsconfig.base.json"));
        assert!(matches("**/.github/workflows/*.yml", "/w/.github/workflows/ci.yml"));
        assert!(!matches("**/.github/workflows/*.yml", "/w/.github/workflows/sub/ci.yml"));
        assert!(matches(".github/dependabot.yml", "/w/.github/dependabot.yml"));
        assert!(!matches(".github/dependabot.yml", "/w/dependabot.yml"));
        assert!(matches("*.{yml,yaml}", "/w/a.yaml"));
    }

    #[test]
    fn the_address_of_a_file_has_no_steps_up() {
        let base = if cfg!(windows) { r"C:\w\my app\deploy" } else { "/w/my app/deploy" };
        let of = |schema: &str| located(schema, Path::new(base)).unwrap();
        assert!(of("../schemas/app.json").ends_with("/w/my%20app/schemas/app.json"), "{}", of("../schemas/app.json"));
        assert_eq!(of("./own.json"), of("own.json"));
        assert!(of("../app.json#/definitions/a").ends_with("/w/my%20app/app.json#/definitions/a"));
    }

    #[test]
    fn kubernetes_objects_have_a_schema_each() {
        let url = |text: &str| kubernetes(&ide_formats::yaml::parse(text).0[0]).map(|u| u.replace(KUBERNETES, ""));
        assert_eq!(url("apiVersion: apps/v1\nkind: Deployment\n").as_deref(), Some("deployment-apps-v1.json"));
        assert_eq!(url("apiVersion: v1\nkind: Service\n").as_deref(), Some("service-v1.json"));
        let ingress = url("apiVersion: networking.k8s.io/v1\nkind: Ingress\n");
        assert_eq!(ingress.as_deref(), Some("ingress-networking-v1.json"));
        assert_eq!(url("apiVersion: example.com/v1\nkind: Widget\n"), None);
        assert_eq!(url("apiVersion: v1\nkind: ../../x\n"), None);
    }
}
