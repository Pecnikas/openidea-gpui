//! The model catalog and its cache.

use super::{CATALOG_FRESH_FOR, CatalogSlot, CopilotShim, ResponseError, fetch_catalog, models};
use crate::acp::AUTH_REQUIRED;
use crate::native::copilot::models::ModelEntry;
use crate::providers::provider::ProviderSpec;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, UNIX_EPOCH};

#[derive(Clone)]
pub(super) struct CachedCatalog {
    entries: Arc<Vec<ModelEntry>>,
    /// `None` when seeded from persisted `models.json` (always treated as stale so `session/load`
    /// resumes immediately and refreshes asynchronously in the background).
    pub(super) fetched_at: Option<Instant>,
}

impl CachedCatalog {
    pub(super) fn is_fresh(&self) -> bool {
        self.fetched_at.is_some_and(|at| at.elapsed() < CATALOG_FRESH_FOR)
    }
}

/// Shared in-memory Copilot model catalog cache, owned by `AgentCatalogs` so workspaces in
/// the same app share discovered catalogs while tests remain isolated.
#[derive(Default)]
pub(crate) struct CatalogCache {
    entries: Mutex<HashMap<String, CachedCatalog>>,
}

impl CatalogCache {
    pub(super) fn get(&self, key: &str) -> Option<CachedCatalog> {
        self.entries.lock().get(key).cloned()
    }

    pub(super) fn store(&self, key: &str, entries: Arc<Vec<ModelEntry>>) {
        if entries.is_empty() {
            return;
        }
        self.entries.lock().insert(key.to_owned(), CachedCatalog { entries, fetched_at: Some(Instant::now()) });
    }

    pub(crate) fn evict(&self, key: &str) {
        self.entries.lock().remove(key);
    }

    /// Drops cached Copilot model catalogs (e.g. after provider or env changes).
    pub(crate) fn clear(&self) {
        self.entries.lock().clear();
    }

    /// Seeds the in-memory Copilot catalog cache from a persisted `models.json` snapshot when
    /// no in-memory entry exists yet, marked stale so `session/load` resumes immediately without
    /// blocking on `models.list` while refreshing in the background.
    pub(crate) fn seed_from_saved(&self, spec: &ProviderSpec, catalog: &crate::providers::catalogs::CatalogData) {
        let key = catalog_cache_key(spec);
        let mut cache = self.entries.lock();
        if cache.contains_key(&key) {
            return;
        }
        let entries = models::entries_from_catalog_data(catalog);
        if !entries.is_empty() {
            cache.insert(key, CachedCatalog { entries: Arc::new(entries), fetched_at: None });
        }
    }

    #[cfg(all(test, unix))]
    pub(crate) fn has_entry(&self, key: &str) -> bool {
        self.entries.lock().contains_key(key)
    }

    #[cfg(test)]
    pub(super) fn insert_stale(&self, key: String, entries: Arc<Vec<ModelEntry>>) {
        self.entries.lock().insert(key, CachedCatalog { entries, fetched_at: None });
    }
}

/// Cryptographic digest identifying a resolved Copilot CLI launch context (binary path +
/// mtime/size + args + environment) without retaining raw tokens in memory.
pub(crate) fn catalog_cache_key(spec: &ProviderSpec) -> String {
    let mut hash = blake3::Hasher::new();
    let field = |h: &mut blake3::Hasher, bytes: &[u8]| {
        h.update(&(bytes.len() as u64).to_le_bytes());
        h.update(bytes);
    };
    let hash_file_meta = |h: &mut blake3::Hasher, path: &Path| {
        if let Ok(meta) = std::fs::metadata(path)
            && meta.is_file()
        {
            let mtime =
                meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
            field(h, &mtime.to_le_bytes());
            field(h, &meta.len().to_le_bytes());
        }
    };
    field(&mut hash, b"openidea.copilot.catalog.v2");
    let exe = spec.executable();
    let canonical = dunce::canonicalize(exe).unwrap_or_else(|_| PathBuf::from(exe));
    field(&mut hash, canonical.as_os_str().as_encoded_bytes());
    hash_file_meta(&mut hash, &canonical);
    field(&mut hash, &(spec.args.len() as u64).to_le_bytes());
    for arg in &spec.args {
        field(&mut hash, arg.as_bytes());
        if !arg.starts_with('-') {
            let path = Path::new(arg);
            if path.is_absolute() {
                hash_file_meta(&mut hash, path);
            }
        }
    }
    let mut env: Vec<(&str, &str)> = spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    env.sort_unstable();
    for (k, v) in env {
        field(&mut hash, k.as_bytes());
        field(&mut hash, v.as_bytes());
    }
    hash.finalize().to_hex().to_string()
}

impl CopilotShim {
    pub(super) fn cached_catalog(&self) -> Option<Arc<Vec<ModelEntry>>> {
        self.catalog.lock().as_ref().map(|slot| slot.entries.clone())
    }

    pub(super) fn catalog_is_stale(&self) -> bool {
        self.catalog.lock().as_ref().is_some_and(|slot| slot.stale)
    }

    fn set_local_catalog(&self, entries: Arc<Vec<ModelEntry>>, stale: bool) {
        if entries.is_empty() {
            return;
        }
        *self.catalog.lock() = Some(CatalogSlot { entries, stale });
    }

    fn store_catalog(&self, entries: Arc<Vec<ModelEntry>>, stale: bool) {
        if entries.is_empty() {
            return;
        }
        self.set_local_catalog(entries.clone(), stale);
        if !stale && let Some(key) = self.cache_key.as_deref() {
            self.catalog_cache.store(key, entries);
        }
    }

    pub(super) async fn refresh_catalog(&self) -> Result<Arc<Vec<ModelEntry>>, ResponseError> {
        match fetch_catalog(self.copilot()).await {
            Ok(fetched) => {
                let entries = Arc::new(fetched);
                self.store_catalog(entries.clone(), false);
                Ok(entries)
            }
            Err(err) => {
                if err.code == AUTH_REQUIRED
                    && let Some(key) = self.cache_key.as_deref()
                {
                    self.catalog_cache.evict(key);
                }
                Err(err)
            }
        }
    }

    /// Returns a cached catalog immediately for `session/load` / `session/fork` so resuming an
    /// existing local Copilot session does not block on a remote `models.list` RPC.
    /// The returned boolean is `true` when the cached catalog is stale and should be refreshed
    /// asynchronously in the background.
    pub(super) async fn models_for_resume(&self) -> Result<(Arc<Vec<ModelEntry>>, bool), ResponseError> {
        if let Some(slot) = self.catalog.lock().clone() {
            return Ok((slot.entries, slot.stale));
        }
        if let Some(key) = self.cache_key.as_deref()
            && let Some(cached) = self.catalog_cache.get(key)
        {
            let stale = !cached.is_fresh();
            self.set_local_catalog(cached.entries.clone(), stale);
            return Ok((cached.entries, stale));
        }
        let _fetch = self.catalog_fetch.lock().await;
        if let Some(slot) = self.catalog.lock().clone() {
            return Ok((slot.entries, slot.stale));
        }
        let entries = self.refresh_catalog().await?;
        Ok((entries, false))
    }

    pub(super) async fn models(&self) -> Result<Arc<Vec<ModelEntry>>, ResponseError> {
        if let Some(slot) = self.catalog.lock().clone() {
            return Ok(slot.entries);
        }
        let stale_fallback = if let Some(key) = self.cache_key.as_deref() {
            match self.catalog_cache.get(key) {
                Some(cached) if cached.is_fresh() => {
                    self.set_local_catalog(cached.entries.clone(), false);
                    return Ok(cached.entries);
                }
                Some(cached) => Some(cached.entries),
                None => None,
            }
        } else {
            None
        };
        let _fetch = self.catalog_fetch.lock().await;
        if let Some(slot) = self.catalog.lock().clone() {
            return Ok(slot.entries);
        }
        match self.refresh_catalog().await {
            Ok(entries) => Ok(entries),
            Err(err) if err.transient => {
                if let Some(entries) = stale_fallback {
                    self.set_local_catalog(entries.clone(), true);
                    Ok(entries)
                } else {
                    Err(err)
                }
            }
            Err(err) => Err(err),
        }
    }

    pub(super) fn refresh_catalog_in_background(self: &Arc<Self>, session_id: &str) {
        {
            let mut q = self.refresh_queue.lock();
            q.sessions.insert(session_id.to_owned());
            if q.active {
                return;
            }
            q.active = true;
        }
        let shim = self.clone();
        self.runtime.spawn(async move {
            struct ClearRefreshActive<'a> {
                shim: &'a CopilotShim,
                disarmed: bool,
            }
            impl Drop for ClearRefreshActive<'_> {
                fn drop(&mut self) {
                    if !self.disarmed {
                        // Keep live queued sessions so the next refresh attempt still updates them,
                        // while pruning any sessions that have since closed.
                        let live: HashSet<String> = self.shim.state.lock().sessions.keys().cloned().collect();
                        let mut q = self.shim.refresh_queue.lock();
                        q.active = false;
                        q.sessions.retain(|sid| live.contains(sid));
                    }
                }
            }
            let mut guard = ClearRefreshActive { shim: &shim, disarmed: false };
            let Ok(fresh) = shim.refresh_catalog().await else {
                return;
            };
            loop {
                let pending: Vec<String> = {
                    let mut q = shim.refresh_queue.lock();
                    if q.sessions.is_empty() {
                        q.active = false;
                        guard.disarmed = true;
                        return;
                    }
                    q.sessions.drain().collect()
                };
                for sid in pending {
                    let unedited = {
                        let st = shim.state.lock();
                        match st.sessions.get(&sid) {
                            Some(entry) => entry.config_seq == 0,
                            None => continue,
                        }
                    };
                    // Run `session.model.getCurrent` outside `config_mu` so user config edits
                    // never block on this peer RPC; re-check `config_seq == 0` under `config_mu`
                    // before committing and notifying.
                    let current = if unedited {
                        shim.call("session.model.getCurrent", json!({ "sessionId": sid })).await.ok()
                    } else {
                        None
                    };
                    let _cfg = shim.config_mu.lock().await;
                    let update = {
                        let mut st = shim.state.lock();
                        st.sessions.get_mut(&sid).map(|entry| {
                            if entry.config_seq == 0
                                && let Some(current) = current.as_ref()
                            {
                                let model_id =
                                    current.get("modelId").or_else(|| current.get("model")).and_then(Value::as_str);
                                let effort = current.get("reasoningEffort").and_then(Value::as_str);
                                let tier = current.get("contextTier").and_then(Value::as_str);
                                let _ = entry.settings.adopt_resumed(&fresh, model_id, effort, tier);
                            } else {
                                entry.settings.fit_to_model(&fresh);
                            }
                            models::config_options(&fresh, &entry.settings)
                        })
                    };
                    if let Some(options) = update {
                        shim.send_update(
                            &sid,
                            json!({ "sessionUpdate": "config_option_update", "configOptions": options }),
                        );
                    }
                }
            }
        });
    }
}
