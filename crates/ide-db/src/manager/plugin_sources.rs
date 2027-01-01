//! The data sources a plugin owns, as it may see and change them.

use super::DbManager;
use crate::source::plugin::{EDIT, owned, source_id, update};
use crate::{DataSource, source};
use ide_core::{IdeError, IdeResult};

impl DbManager {
    /// Lists private source ids without exposing any connection settings.
    pub fn plugin_sources(&self, plugin: &str) -> IdeResult<Vec<String>> {
        Ok(source::load(&self.root)?
            .into_iter()
            .filter(|s| s.plugin_owner.as_deref() == Some(plugin))
            .filter_map(|s| s.plugin_source_id)
            .collect())
    }
    /// Checks the stored owner, even if a user-created source uses the host's id format.
    pub fn plugin_source(&self, plugin: &str, id: &str) -> IdeResult<DataSource> {
        source::load(&self.root)?
            .into_iter()
            .find(|s| owned(s, plugin, id))
            .ok_or_else(|| IdeError::not_found("no owned data source with this id"))
    }
    /// Replaces only an owned source and disconnects its old pools. The user's virtual foreign keys stay.
    pub async fn upsert_plugin_source(&self, plugin: &str, id: &str, mut source: DataSource) -> IdeResult<()> {
        source.id = source_id(plugin, id);
        source.plugin_owner = Some(plugin.into());
        source.plugin_source_id = Some(id.into());
        source.global = false;
        {
            let _guard = EDIT.lock();
            let all = self.sources()?;
            if all.iter().any(|s| s.id == source.id && !owned(s, plugin, id)) {
                return Err(IdeError::not_found("no owned data source with this id"));
            }
            if !all.iter().any(|s| owned(s, plugin, id)) && self.plugin_sources(plugin)?.len() >= 64 {
                return Err(IdeError::invalid("at most 64 sources per plugin and project"));
            }
            if let Some(old) = all.into_iter().find(|s| owned(s, plugin, id)) {
                source.virtual_foreign_keys = old.virtual_foreign_keys;
            }
            update(&self.root, |s| owned(s, plugin, id), Some(&source))?;
        }
        self.disconnect_source(&source.id).await;
        Ok(())
    }
    /// Deletes an owned source and all its saved/session credentials.
    pub async fn remove_plugin_source(&self, plugin: &str, id: &str) -> IdeResult<()> {
        let source = {
            let _guard = EDIT.lock();
            let source = self.plugin_source(plugin, id)?;
            update(&self.root, |s| owned(s, plugin, id), None)?;
            source
        };
        self.forget_plugin_source(&source.id).await;
        Ok(())
    }
    /// Completes cleanup after removal from the file.
    pub async fn forget_plugin_source(&self, id: &str) {
        for key in [id.to_owned(), crate::source::secrets::ssh_key(id), format!("{id}#sso")] {
            self.session_passwords.lock().remove(&key);
            self.saved_passwords.delete(&key);
        }
        self.disconnect_source(id).await;
    }
}
