//! Reading, saving and watching data sources.

use super::{DbManager, SourceFiles, reject_duck_lake_password};
use crate::source;
use crate::source::secrets::SecretStore;
use crate::source::{DataSource, DbDriver, DbSnowflake, DbSnowflakeAuth, DbVisibilityChange, plugin, secrets, watch};
use ide_core::{IdeError, IdeResult};
use std::sync::Arc;

/// Whether the source is a DuckDB database: a `DbDriver::Jdbc` source whose vendor is `duckdb`
/// (or whose URL says so), since `DbDriver` has no variant of its own.
pub fn is_duckdb(source: &DataSource) -> bool {
    const PREFIX: &str = "jdbc:duckdb:";
    source.driver == DbDriver::Jdbc
        && (source.vendor == "duckdb"
            || source.url.trim().get(..PREFIX.len()).is_some_and(|url| url.eq_ignore_ascii_case(PREFIX)))
}

pub fn split_target(target: &str) -> (&str, Option<&str>) {
    match target.split_once(':') {
        Some((id, db)) if !db.is_empty() => (id, Some(db)),
        Some((id, _)) => (id, None),
        None => (target, None),
    }
}

impl DbManager {
    /// The project's data sources, then the global ones (a project one wins on the same id).
    /// The first call starts the watch of their files ([`DbManager::watch_sources`]).
    pub fn sources(&self) -> IdeResult<Vec<DataSource>> {
        self.start_waiting_watch();
        self.read_sources()
    }

    fn read_sources(&self) -> IdeResult<Vec<DataSource>> {
        let mut all = source::load(&self.root)?;
        let global: Vec<_> = self.global_sources().into_iter().filter(|g| all.iter().all(|s| s.id != g.id)).collect();
        all.extend(global);
        Ok(all)
    }

    /// The data sources [`sources`](Self::sources) leaves out: their driver is unknown here.
    pub fn skipped_sources(&self) -> Vec<source::DbSkippedSource> {
        let mut all = source::skipped(&self.root);
        if let Some((dir, _)) = &self.global {
            all.extend(source::skipped_global(dir));
        }
        all
    }

    pub(crate) fn global_sources(&self) -> Vec<DataSource> {
        let Some((dir, _)) = &self.global else { return Vec::new() };
        source::load_global(dir).unwrap_or_else(|e| {
            tracing::warn!("global data sources: {}", e.message);
            Vec::new()
        })
    }

    /// Where the saved passwords of data source `id` live: app-wide for a global one.
    pub(super) fn saved_for(&self, id: &str) -> &SecretStore {
        match &self.global {
            Some((_, store)) if self.sources().is_ok_and(|sources| sources.iter().any(|s| s.id == id && s.global)) => {
                store
            }
            _ => &self.saved_passwords,
        }
    }

    pub(super) fn store_of(&self, source: &DataSource) -> &Arc<SecretStore> {
        match &self.global {
            Some((_, store)) if source.global => store,
            _ => &self.saved_passwords,
        }
    }

    fn non_password_snowflake(source: &DataSource) -> Option<DbSnowflake> {
        let settings = match source.driver {
            DbDriver::Snowflake => source.resolved().map(|source| source.snowflake()).unwrap_or_default(),
            DbDriver::Jdbc => source.snowflake.clone()?,
            _ => return None,
        };
        (settings.auth != DbSnowflakeAuth::Password).then_some(settings)
    }

    pub(crate) fn jdbc_password_isolated(&self, source: &DataSource) -> bool {
        source.driver == DbDriver::Jdbc
            && (Self::non_password_snowflake(source).is_some()
                || self
                    .sources()
                    .unwrap_or_default()
                    .iter()
                    .any(|stored| stored.id == source.id && Self::non_password_snowflake(stored).is_some()))
    }

    pub(super) fn password_key(&self, source: &DataSource) -> String {
        if self.jdbc_password_isolated(source) { secrets::jdbc_key(&source.id) } else { source.id.clone() }
    }

    /// The connection settings of target `target` ([`DataSource::resolved`]), with
    /// its database for `<id>:<database>`.
    pub fn source(&self, target: &str) -> IdeResult<DataSource> {
        let (id, database) = split_target(target);
        let mut source = self
            .sources()?
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| IdeError::not_found(format!("no data source {id}")))?
            .resolved()?;
        source.select_database(database);
        Ok(source)
    }

    /// Saves the data source list, preserving connections when only visibility rules or virtual foreign keys change.
    /// Global ones (`global`) go to the app-wide list, the others to the project's.
    pub async fn save_sources(&self, mut sources: Vec<DataSource>) -> IdeResult<()> {
        for source in &sources {
            source.validate_duck_lake()?;
        }
        if sources.iter().any(|s| s.global && s.plugin_owner.is_some()) {
            return Err(IdeError::invalid("plugin-owned data sources must stay project-scoped"));
        }
        let old = {
            let _guard = plugin::EDIT.lock();
            let old = self.sources().unwrap_or_default();
            for source in sources.iter_mut().filter(|s| s.driver == DbDriver::Jdbc && s.duck_lake.is_none()) {
                // Retain the credential scope even when URL-only settings supplied the old authenticator.
                if let Some(settings) = old.iter().find(|s| s.id == source.id).and_then(Self::non_password_snowflake) {
                    source.snowflake = Some(settings);
                }
            }
            let (global, project): (Vec<_>, Vec<_>) = sources.iter().cloned().partition(|s| s.global);
            match &self.global {
                // Rewritten only when it changes: other projects' windows edit the same file.
                Some((dir, _)) => {
                    if global != old.iter().filter(|s| s.global).cloned().collect::<Vec<_>>() {
                        source::save_global(dir, &global)?;
                    }
                }
                None if !global.is_empty() => {
                    return Err(IdeError::invalid("global data sources are not available here"));
                }
                None => {}
            }
            source::save(&self.root, &project)?;
            if let Ok(mut folders) = source::load_folders(&self.root) {
                let skipped = self.skipped_sources();
                let known: std::collections::HashSet<&str> = sources
                    .iter()
                    .map(|source| source.id.as_str())
                    .chain(skipped.iter().map(|source| source.id.as_str()))
                    .collect();
                let mut changed = false;
                for folder in &mut folders {
                    let before = folder.sources.len();
                    folder.sources.retain(|id| known.contains(id.as_str()));
                    changed |= folder.sources.len() != before;
                }
                if changed {
                    source::save_folders(&self.root, &folders)?;
                }
            }
            old
        };
        for o in old {
            match sources.iter().find(|s| s.id == o.id) {
                Some(n) if o.same_connection(n) => {}
                gone_or_changed => {
                    let keys =
                        [o.id.clone(), secrets::jdbc_key(&o.id), secrets::ssh_key(&o.id), Self::sso_credential(&o.id)];
                    match gone_or_changed {
                        None => {
                            self.catalogs.forget(&o.id);
                            for k in &keys {
                                self.session_passwords.lock().remove(k);
                                self.store_of(&o).delete(k);
                            }
                        }
                        // Made global or project-level: its saved passwords move along.
                        Some(n) if n.global != o.global && n.duck_lake.is_none() && o.duck_lake.is_none() => {
                            for k in &keys {
                                if let Some(p) = self.store_of(&o).get(k) {
                                    self.store_of(n).set(k, &p)?;
                                    self.store_of(&o).delete(k);
                                }
                            }
                        }
                        Some(_) => {}
                    }
                    self.disconnect_source(&o.id).await;
                }
            }
        }
        // Our own write is not reported as an edit on disk.
        if let Some(known) = self.on_disk.lock().as_mut() {
            *known = self.read_sources().unwrap_or(sources);
        }
        Ok(())
    }

    /// Updates one scope of a source's visibility against its latest saved rules.
    pub fn save_source_visibility(&self, id: &str, available: &[String], change: DbVisibilityChange) -> IdeResult<()> {
        let _guard = plugin::EDIT.lock();
        let mut sources = source::load(&self.root)?;
        let scoped_global = self.global.as_ref().filter(|_| !sources.iter().any(|source| source.id == id));
        if let Some((dir, _)) = scoped_global {
            sources = source::load_global(dir)?;
        }
        let selected = sources
            .iter_mut()
            .find(|source| source.id == id)
            .ok_or_else(|| IdeError::not_found(format!("no data source {id}")))?;
        let previous = selected.introspection.clone();
        change.apply(&mut selected.introspection, available);
        if selected.introspection == previous {
            return Ok(());
        }
        if let Some((dir, _)) = scoped_global {
            source::save_global(dir, &sources)?;
        } else {
            source::save(&self.root, &sources)?;
        }
        Ok(())
    }

    /// Watches the data source files (the project's and the global one) for edits made
    /// outside the IDE; `on_change` runs on a background thread once they settle, and
    /// should call [`DbManager::reconcile_sources`]. The watch starts when the sources are first
    /// read ([`DbManager::sources`]), or immediately if they have already been read. It stops
    /// with the manager, which `on_change` must therefore not keep alive.
    pub fn watch_sources(&self, on_change: Box<dyn Fn() + Send>) {
        let mut files = self.watch.lock();
        files.waiting = Some(on_change);
        if files.requested {
            self.start_watch(&mut files);
        }
    }

    /// Whether the data source files are being watched.
    pub fn watches_sources(&self) -> bool {
        self.watch.lock().running.is_some()
    }

    fn start_waiting_watch(&self) {
        let mut files = self.watch.lock();
        files.requested = true;
        self.start_watch(&mut files);
    }

    fn start_watch(&self, files: &mut SourceFiles) {
        let Some(on_change) = files.waiting.take() else { return };
        let global = self.global.as_ref().map(|(dir, _)| dir.as_path());
        match watch::SourcesWatch::start(&self.root, global, on_change) {
            Ok(running) => files.running = Some(running),
            Err(e) => tracing::warn!("{}", e.message),
        }
        // Read once the watch runs, so no edit falls between the two.
        *self.on_disk.lock() = Some(self.read_sources().unwrap_or_default());
    }

    /// Re-reads the data sources after their files changed on disk and closes affected
    /// connections as on [`DbManager::save_sources`] (saved passwords stay, the source
    /// may come back). Returns whether the list the tree
    /// shows changed, or the files no longer parse (the tree reports the error).
    pub async fn reconcile_sources(&self) -> bool {
        let now = match self.sources() {
            Ok(now) => now,
            Err(e) => {
                tracing::warn!("data sources: {}", e.message);
                return true;
            }
        };
        let before = self.on_disk.lock().replace(now.clone()).unwrap_or_default();
        if before == now {
            return false;
        }
        for o in &before {
            if now.iter().find(|s| s.id == o.id).is_none_or(|n| !o.same_connection(n)) {
                self.disconnect_source(&o.id).await;
            }
        }
        true
    }

    /// Remembers `password` for the session, and in the saved passwords when
    /// the data source saves passwords (`None` forgets it).
    pub async fn set_password(&self, id: &str, password: Option<String>, save: bool) -> IdeResult<()> {
        let source = self.sources()?.into_iter().find(|s| s.id == id);
        if source.as_ref().is_some_and(|s| s.duck_lake.is_some()) {
            return reject_duck_lake_password(password.as_deref());
        }
        let (store, key) = match source.as_ref() {
            Some(source) => (self.store_of(source), self.password_key(source)),
            None => (&self.saved_passwords, id.to_owned()),
        };
        self.remember(store, key, password, save).await
    }
}
