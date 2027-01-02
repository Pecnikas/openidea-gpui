//! What the Maven, Gradle and sbt windows share: the reload of a build, and the options kept for each project.

use ide_core::RequestId;
use ide_host::Host;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;
use std::path::Path;

/// The reload of a build's model.
pub(super) enum Sync {
    Idle,
    Running { request: RequestId, message: String },
}

impl Sync {
    pub(super) fn is_running(&self) -> bool {
        matches!(self, Self::Running { .. })
    }

    pub(super) fn cancel(&self, host: &Host) {
        if let Self::Running { request, .. } = self {
            ide_host::ops::project::cancel_request(host, *request);
        }
    }
}

/// The options stored under `key` for the project at `root`.
pub(super) fn load_options<T: DeserializeOwned + Clone + Default>(data: &Path, key: &str, root: &Path) -> T {
    let all: BTreeMap<String, T> = crate::app::session::ui_load(data, key).unwrap_or_default();
    all.get(&root.display().to_string()).cloned().unwrap_or_default()
}

pub(super) fn store_options<T: Serialize + DeserializeOwned>(data: &Path, key: &str, root: &Path, options: T) {
    let mut all: BTreeMap<String, T> = crate::app::session::ui_load(data, key).unwrap_or_default();
    all.insert(root.display().to_string(), options);
    crate::app::session::ui_store(data, key, &all);
}
