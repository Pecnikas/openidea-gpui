//! The settings of the IDE and of each project, and who may change what.

mod bundle;
pub mod editorconfig;
pub mod file_defaults;
mod jetbrains;
mod layers;
pub mod settings_sync;
#[cfg(test)]
mod tests;

use ide_core::settings::{ProjectStructureSettings, Settings};
use ide_core::{IdeError, IdeResult, project_dir};
pub use jetbrains::{JetBrainsSettings, read_jetbrains_settings};
use layers::{
    PLUGIN_SEPARATOR, PROJECT_FILE, confine_project_file, defaults_json, json_to_toml, keymap_per_os, load_layer,
    parse_layer, parse_layer_text, read_layer, read_layer_text, readable_project_file, removed_theme_in,
    restrict_project_layer, sanitize_layer, set_in_document, try_merge, user_only_setting, warn_invalid,
};
pub use layers::{key_segments, plugin_setting};
use parking_lot::{Mutex, RwLock};
use serde_json::Value as Json;
use std::collections::BTreeMap;
use std::io;
use std::io::Write;
use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, Item, Table};

/// The UI languages that `appearance.locale` can name.
pub const UI_LOCALES: &[&str] = &["en", "zh", "zh-TW", "ko", "fr", "pl", "pt", "es", "tr", "ru"];

/// Maps an OS language tag (`tr-TR`, `fr_CA.UTF-8`, `zh-Hant-HK`) to one of [`UI_LOCALES`], English otherwise.
pub fn ui_locale_for(language: &str) -> &'static str {
    let normalized = language.trim().to_ascii_lowercase();
    let mut parts = normalized.split(['-', '_', '.', '@']);
    let base = parts.next().unwrap_or_default();
    if base == "zh" {
        return if matches!(parts.next(), Some("tw" | "hk" | "mo" | "hant")) { "zh-TW" } else { "zh" };
    }
    UI_LOCALES.iter().copied().find(|locale| *locale == base).unwrap_or("en")
}

/// Seeds `appearance.locale` from the OS language when the profile has no global settings yet.
pub fn initialize_global_locale(config_dir: &Path, system_language: impl FnOnce() -> Option<String>) -> io::Result<()> {
    let file = config_dir.join(PROJECT_FILE);
    match std::fs::symlink_metadata(&file) {
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut settings = tempfile::NamedTempFile::new_in(config_dir)?;
    let mut appearance = Table::new();
    appearance["locale"] = toml_edit::value(ui_locale_for(&system_language().unwrap_or_default()));
    let mut document = DocumentMut::new();
    document["appearance"] = Item::Table(appearance);
    settings.write_all(document.to_string().as_bytes())?;
    match settings.persist_noclobber(file) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.error),
    }
}

pub struct SettingsStore {
    global_file: PathBuf,
    project_file: Option<PathBuf>,
    /// The text of the project's file when that is on another machine ([`Self::set_project_text`]).
    project_text: RwLock<Option<String>>,
    effective: RwLock<Settings>,
    warnings: RwLock<Vec<SettingsWarning>>,
    /// `effective` without `contributions`: what the Settings dialog shows and writes from.
    own: RwLock<Settings>,
    /// The Project Structure plugins contribute (`project-structure.set`), by plugin id: kept in
    /// memory only and merged under the files' own ([`with_contributions`]).
    contributions: RwLock<BTreeMap<String, ProjectStructureSettings>>,
    /// Reads the workspace members' settings ([`Self::effective_for`]).
    members: Mutex<ProjectSettingsReader>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SettingsScope {
    Global,
    Project,
}

/// A value of a settings layer that doesn't deserialize: its key path and serde's message.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InvalidSetting {
    /// Empty when the entire layer was ignored.
    pub path: Vec<String>,
    pub message: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct SettingsWarning {
    pub file: ide_core::IpcPath,
    pub scope: SettingsScope,
    pub invalid: Vec<InvalidSetting>,
}

/// The defaults with the user settings file merged: the JSON the project layer merges onto, and
/// its settings when the merge happened (none for defaults alone).
type UserLayer = (Json, Option<Settings>);

fn user_layer(file: &Path, text: Option<&str>, warnings: &mut Vec<SettingsWarning>) -> UserLayer {
    let mut merged = defaults_json();
    let mut settings = None;
    if let Some(layer) = text.and_then(|text| parse_layer_text(file, text)) {
        let result = load_layer(file, SettingsScope::Global, &merged, layer, warnings);
        if let Some((candidate, s)) = result {
            merged = candidate;
            settings = Some(s);
        }
    }
    (merged, settings)
}

/// The effective settings of the project whose settings file is `project_file` (none: the user's
/// alone), merged onto `user`.
fn project_settings(
    user: std::borrow::Cow<'_, UserLayer>,
    project_file: Option<&Path>,
    warnings: &mut Vec<SettingsWarning>,
) -> Settings {
    let layer = project_file.and_then(readable_project_file).and_then(|file| Some((file, read_layer(file)?)));
    let mut settings = merged_settings(user, layer, warnings);
    if let Some(root) = project_file.and_then(Path::parent).and_then(Path::parent)
        && let Ok(Some(workspace)) = crate::project::workspace::Workspace::load(root)
        && workspace.is_container(root)
    {
        settings.general.project_name = workspace.name.clone();
        settings.project_structure.content_roots =
            workspace.projects.iter().map(|p| ide_core::ipc_path::to_ipc(p)).collect();
    }
    settings
}

/// `layer`, the project's with its file's name for warnings, merged onto `user`.
fn merged_settings(
    user: std::borrow::Cow<'_, UserLayer>,
    layer: Option<(&Path, Json)>,
    warnings: &mut Vec<SettingsWarning>,
) -> Settings {
    let below = &user.0;
    let merged = layer.and_then(|(file, layer)| load_layer(file, SettingsScope::Project, below, layer, warnings));
    match (merged, user) {
        (Some((_, settings)), _) => settings,
        (None, std::borrow::Cow::Owned((_, Some(settings)))) => settings,
        (None, std::borrow::Cow::Borrowed((_, Some(settings)))) => settings.clone(),
        (None, std::borrow::Cow::Owned((below, None))) => serde_json::from_value(below).unwrap_or_default(),
        (None, std::borrow::Cow::Borrowed((below, None))) => serde::Deserialize::deserialize(below).unwrap_or_default(),
    }
}

/// `own` with the Project Structure plugins contribute added under it: a folder `own` marks keeps
/// its mark and one it unmarks stays unmarked, and its library or module of the same name wins.
fn with_contributions(mut own: Settings, contributions: &BTreeMap<String, ProjectStructureSettings>) -> Settings {
    if contributions.is_empty() {
        return own;
    }
    let ps = &mut own.project_structure;
    let unmarked: Vec<String> = ps.unmarked.iter().map(|p| crate::project::roots::normalize(p)).collect();
    let mut marked: std::collections::HashSet<String> =
        [&ps.source_roots, &ps.test_roots, &ps.resource_roots, &ps.test_resource_roots, &ps.excluded]
            .into_iter()
            .flatten()
            .map(|p| crate::project::roots::normalize(p))
            .collect();
    let mut add = |list: &mut Vec<String>, from: &[String]| {
        for path in from.iter().map(|p| crate::project::roots::normalize(p)) {
            if !unmarked.contains(&path) && marked.insert(path.clone()) {
                list.push(path);
            }
        }
    };
    for c in contributions.values() {
        add(&mut ps.source_roots, &c.source_roots);
        add(&mut ps.test_roots, &c.test_roots);
        add(&mut ps.resource_roots, &c.resource_roots);
        add(&mut ps.test_resource_roots, &c.test_resource_roots);
        add(&mut ps.excluded, &c.excluded);
        for library in &c.libraries {
            if !ps.libraries.iter().any(|l| l.name == library.name) {
                ps.libraries.push(library.clone());
            }
        }
        for (module, settings) in &c.modules {
            ps.modules.entry(module.clone()).or_insert_with(|| settings.clone());
        }
    }
    own
}

/// Reads the effective settings of several projects under the same user settings, as
/// [`SettingsStore::load`] each would: every read still reads the user file, but merges and
/// validates it again only when its text changed since the previous read.
pub struct ProjectSettingsReader {
    global_file: PathBuf,
    user: Option<(Option<String>, UserLayer)>,
    /// The project read last, under `user`: its root, its file's text and its settings.
    last: Option<(PathBuf, Option<String>, Settings)>,
    #[cfg(test)]
    user_merges: usize,
}

impl ProjectSettingsReader {
    pub fn new(config_dir: &Path) -> Self {
        Self {
            global_file: config_dir.join(PROJECT_FILE),
            user: None,
            last: None,
            #[cfg(test)]
            user_merges: 0,
        }
    }

    /// The effective settings of the project at `root`.
    pub fn effective(&mut self, root: &Path) -> Settings {
        let text = read_layer_text(&self.global_file);
        if self.user.as_ref().is_none_or(|(previous, _)| *previous != text) {
            #[cfg(test)]
            {
                self.user_merges += 1;
            }
            let user = user_layer(&self.global_file, text.as_deref(), &mut Vec::new());
            self.user = Some((text, user));
            self.last = None;
        }
        let (_, user) = self.user.as_ref().expect("read above");
        let project_file = project_dir::path(root, PROJECT_FILE);
        let project_text = readable_project_file(&project_file).and_then(read_layer_text);
        // A workspace's folder takes settings from its workspace file too.
        let reusable = !root.join(crate::project::workspace::FILE).exists();
        if let Some((last, text, settings)) = &self.last
            && reusable
            && last == root
            && *text == project_text
        {
            return settings.clone();
        }
        let settings = project_settings(std::borrow::Cow::Borrowed(user), Some(&project_file), &mut Vec::new());
        self.last = reusable.then(|| (root.to_owned(), project_text, settings.clone()));
        settings
    }
}

impl SettingsStore {
    pub fn load(config_dir: &Path, project_root: Option<&Path>) -> Self {
        let store = Self {
            global_file: config_dir.join(PROJECT_FILE),
            project_file: project_root.map(|r| project_dir::path(r, PROJECT_FILE)),
            project_text: RwLock::default(),
            effective: RwLock::new(Settings::default()),
            warnings: RwLock::default(),
            own: RwLock::new(Settings::default()),
            contributions: RwLock::default(),
            members: Mutex::new(ProjectSettingsReader::new(config_dir)),
        };
        store.reload();
        store
    }

    /// Makes this the settings of a project on another machine, whose file holds `text` (empty: there is none). Writes
    /// to it go to that machine, not through [`Self::set`]. Whether the text is another one than before.
    pub fn set_project_text(&self, text: String) -> bool {
        {
            let mut held = self.project_text.write();
            if held.as_ref() == Some(&text) {
                return false;
            }
            *held = Some(text);
        }
        self.reload();
        true
    }

    /// The text of the project's file, for the window that has this project on another machine; `None` without a
    /// project, empty without a file.
    pub fn read_project_text(&self) -> IdeResult<Option<String>> {
        if self.file(SettingsScope::Project).is_none() {
            return Ok(None);
        }
        let Some(file) = self.readable(SettingsScope::Project) else { return Ok(Some(String::new())) };
        match std::fs::read_to_string(file) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Some(String::new())),
            Err(e) => Err(e.into()),
        }
    }

    /// Whether the project has settings of its own, here or on its machine.
    pub fn has_project(&self) -> bool {
        self.project_file.is_some() || self.project_text.read().is_some()
    }

    /// The settings of the project at `root` under the same user settings.
    pub fn for_project(&self, root: &Path) -> Self {
        Self::load(self.global_file.parent().unwrap_or(Path::new("")), Some(root))
    }

    pub fn file(&self, scope: SettingsScope) -> Option<&Path> {
        match scope {
            SettingsScope::Global => Some(&self.global_file),
            SettingsScope::Project => self.project_file.as_deref(),
        }
    }

    fn layers(&self) -> Vec<(SettingsScope, PathBuf)> {
        [SettingsScope::Global, SettingsScope::Project]
            .into_iter()
            .filter_map(|scope| Some((scope, self.readable(scope)?.to_path_buf())))
            .collect()
    }

    /// The file of `scope` when its settings may be read: a project file that is, or lies in, a link out of the
    /// project is another file's settings, not the project's.
    fn readable(&self, scope: SettingsScope) -> Option<&Path> {
        let file = self.file(scope)?;
        if scope == SettingsScope::Project { readable_project_file(file) } else { Some(file) }
    }

    /// The removed built-in theme id (`REMOVED_THEMES`) a settings file still names, if any.
    /// `Settings` reports its stand-in, so this reads the files again: it is what a settings
    /// file named, not what the theme rows show now.
    pub fn named_removed_theme(&self) -> Option<String> {
        self.layers().into_iter().rev().find_map(|(_, file)| removed_theme_in(&file))
    }

    fn compute(&self) -> Settings {
        let mut warnings = Vec::new();
        let user = user_layer(&self.global_file, read_layer_text(&self.global_file).as_deref(), &mut warnings);
        let user = std::borrow::Cow::Owned(user);
        let settings = match self.project_text.read().as_deref() {
            Some(text) => {
                let name = Path::new(PROJECT_FILE);
                // Its machine warns of what is wrong with it.
                let layer = parse_layer_text(name, text).map(|layer| (name, layer));
                merged_settings(user, layer, &mut Vec::new())
            }
            None => project_settings(user, self.project_file.as_deref(), &mut warnings),
        };
        *self.warnings.write() = warnings;
        settings
    }

    /// Values ignored in the most recent load, grouped by the file they came from.
    pub fn warnings(&self) -> Vec<SettingsWarning> {
        self.warnings.read().clone()
    }

    /// Reads the settings of other projects under the same user settings ([`Self::for_project`]).
    pub fn reader(&self) -> ProjectSettingsReader {
        ProjectSettingsReader::new(self.global_file.parent().unwrap_or(Path::new("")))
    }

    /// The effective settings [`Self::for_project`] would have now, without merging unchanged files again.
    pub fn effective_for(&self, root: &Path) -> Settings {
        self.members.lock().effective(root)
    }

    /// Effective (merged) settings.
    pub fn effective(&self) -> Settings {
        self.effective.read().clone()
    }

    /// Reads part of the effective settings without copying all of them.
    pub fn read_effective<T>(&self, read: impl FnOnce(&Settings) -> T) -> T {
        read(&self.effective.read())
    }

    /// Settings defined in `scope`'s file alone (without merging the other layer).
    pub fn layer(&self, scope: SettingsScope) -> Settings {
        let apart = self.project_text.read().clone().filter(|_| scope == SettingsScope::Project);
        let (file, layer) = match apart {
            Some(text) => (Path::new(PROJECT_FILE), parse_layer_text(Path::new(PROJECT_FILE), &text)),
            None => match self.readable(scope) {
                Some(file) => (file, read_layer(file)),
                None => return Settings::default(),
            },
        };
        if let Some(mut layer) = layer {
            let below = defaults_json();
            if scope == SettingsScope::Project {
                restrict_project_layer(&below, &mut layer);
            }
            let (result, invalid) = sanitize_layer(&below, layer);
            warn_invalid(file, &invalid);
            if let Some((_, settings)) = result {
                return settings;
            }
        }
        Settings::default()
    }

    /// The project's own file as written; `Null` when there is none.
    fn project_layer(&self) -> IdeResult<Json> {
        if let Some(text) = self.project_text.read().as_deref() {
            return parse_layer(text).map_err(|e| IdeError::invalid(format!("{PROJECT_FILE} is not valid TOML: {e}")));
        }
        let Some(file) = self.file(SettingsScope::Project) else { return Ok(Json::Null) };
        let text = match std::fs::read_to_string(file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Json::Null),
            Err(e) => return Err(e.into()),
        };
        parse_layer(&text).map_err(|e| IdeError::invalid(format!("{} is not valid TOML: {e}", file.display())))
    }

    /// Whether the project's own file sets the dotted `key`, also to the value it would have anyway.
    pub fn project_has(&self, key: &str) -> IdeResult<bool> {
        let layer = self.project_layer()?;
        Ok(key.split('.').try_fold(&layer, |v, segment| v.get(segment)).is_some())
    }

    /// The `agentSecurity.blockedCommands` written in the project's own file, as they are there.
    pub fn project_blocked_commands(&self) -> IdeResult<Vec<String>> {
        let layer = self.project_layer()?;
        let blocked = layer.pointer("/agentSecurity/blockedCommands").and_then(Json::as_array);
        Ok(blocked.into_iter().flatten().filter_map(Json::as_str).map(str::to_owned).collect())
    }

    /// Sets one dotted key, e.g. `editor.fontSize`, to a JSON value in `scope`.
    /// `null` removes the key from that layer. Unknown keys and values of the
    /// wrong type are rejected with `InvalidInput`; the file is left untouched.
    pub fn set(&self, scope: SettingsScope, key: &str, value: serde_json::Value) -> IdeResult<Settings> {
        if scope == SettingsScope::Project
            && let Some(setting) = user_only_setting(key, &value)
        {
            return Err(IdeError::invalid(format!("{setting} belongs to user settings")));
        }
        self.set_segments(scope, &key.replace(PLUGIN_SEPARATOR, "."), &key_segments(key), value)
    }

    /// Sets (`null`: removes) the `entry` of the map setting `map`, e.g. `editor.encodings.mappings`.
    /// Unlike a dotted key of [`set`](Self::set), `entry` may hold dots: a file path.
    pub fn set_map_entry(
        &self,
        scope: SettingsScope,
        map: &str,
        entry: &str,
        value: serde_json::Value,
    ) -> IdeResult<Settings> {
        if scope == SettingsScope::Project
            && let Some(setting) = user_only_setting(map, &serde_json::json!({ entry: value }))
        {
            return Err(IdeError::invalid(format!("{setting} belongs to user settings")));
        }
        let segments: Vec<&str> = map.split('.').chain([entry]).collect();
        self.set_segments(scope, &format!("{map}.{entry}"), &segments, value)
    }

    fn set_segments(
        &self,
        scope: SettingsScope,
        key: &str,
        segments: &[&str],
        value: serde_json::Value,
    ) -> IdeResult<Settings> {
        let file = self.file(scope).ok_or_else(|| IdeError::invalid("no project is open"))?.to_path_buf();
        if scope == SettingsScope::Project {
            confine_project_file(&file)?;
        }
        if segments.iter().any(|s| s.is_empty()) {
            return Err(IdeError::invalid(format!("invalid settings key {key:?}")));
        }
        // Each write reads the file, changes one key and writes it back: two at once would drop
        // one of them. Every store of the process shares the global file, so the lock is global.
        static WRITES: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
        let _writing = WRITES.lock();
        let defaults = defaults_json();
        let mut cursor = &defaults;
        let mut map_entry = false;
        for (i, seg) in segments.iter().enumerate() {
            match cursor.get(seg) {
                Some(next) => cursor = next,
                // An entry of a map setting (`languageServers.rust-analyzer`): the merge below validates it.
                None if cursor.as_object().is_some_and(|m| m.is_empty()) => {
                    map_entry = i + 1 == segments.len();
                    break;
                }
                None => return Err(IdeError::invalid(format!("unknown setting {key:?}"))),
            }
        }

        // Two sets at once (the Cargo window's feature and profile) would read the same file and drop one change.
        static WRITING: Mutex<()> = Mutex::new(());
        let _writing = WRITING.lock();
        let text = match std::fs::read_to_string(&file) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e.into()),
        };
        let mut doc: DocumentMut = text
            .parse()
            .map_err(|e| IdeError::invalid(format!("{} is not valid TOML; fix it first: {e}", file.display())))?;
        let value = if segments == ["keymap"] { keymap_per_os(doc.get("keymap"), value) } else { value };
        let new_value = if value.is_null() { None } else { Some(json_to_toml(&value)?) };
        set_in_document(&mut doc, segments, new_value, map_entry);
        let new_text = doc.to_string();

        // Validate the resulting stack before touching the disk. Values already invalid in a
        // layer are dropped as reads drop them; the key being written must hold.
        let mut merged = defaults;
        for (layer_scope, layer_file) in self.layers() {
            let is_target = layer_scope == scope;
            let mut layer = if is_target {
                parse_layer(&new_text).map_err(|e| IdeError::invalid(format!("invalid value for {key}: {e}")))?
            } else if let Some(layer) = read_layer(&layer_file) {
                layer
            } else {
                continue;
            };
            if layer_scope == SettingsScope::Project {
                restrict_project_layer(&merged, &mut layer);
            }
            let (result, invalid) = sanitize_layer(&merged, layer);
            if is_target {
                // Match by segment (map entries may contain dots), including a rejected parent
                // or child of the written value. An empty path means the whole layer failed.
                if let Some(setting) = invalid.iter().find(|s| s.path.iter().zip(segments).all(|(a, b)| a == b)) {
                    return Err(IdeError::invalid(format!("invalid value for {key}: {}", setting.message)));
                }
                break;
            }
            if let Some((candidate, _)) = result {
                merged = candidate;
            }
        }

        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        ide_vfs::write_atomic(&file, new_text.as_bytes())?;
        Ok(self.reload())
    }

    /// The global settings file as JSON, as written (no defaults); empty when there is none.
    pub fn global_layer(&self) -> IdeResult<Json> {
        match std::fs::read_to_string(&self.global_file) {
            Ok(text) => parse_layer(&text).map_err(|e| {
                IdeError::invalid(format!("{} is not valid TOML; fix it first: {e}", self.global_file.display()))
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Json::Object(Default::default())),
            Err(e) => Err(e.into()),
        }
    }

    /// Sets (`Some`) or removes (`None`) several global settings, by key segments, in one write
    /// that keeps the file's comments; rejected as a whole if the result does not deserialize.
    /// `write: false` only checks that.
    pub fn apply_global_changes(&self, changes: &[(Vec<String>, Option<Json>)], write: bool) -> IdeResult<()> {
        let text = match std::fs::read_to_string(&self.global_file) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e.into()),
        };
        let mut doc: DocumentMut = text.parse().map_err(|e| {
            IdeError::invalid(format!("{} is not valid TOML; fix it first: {e}", self.global_file.display()))
        })?;
        for (segments, value) in changes {
            let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
            if segments.is_empty() {
                continue;
            }
            let value = value.as_ref().filter(|v| !v.is_null()).map(json_to_toml).transpose()?;
            set_in_document(&mut doc, &segments, value, true);
        }
        let text = doc.to_string();
        let mut merged = defaults_json();
        let layer = parse_layer(&text).map_err(|e| IdeError::invalid(format!("invalid settings: {e}")))?;
        try_merge(&mut merged, layer).map_err(|e| IdeError::invalid(format!("invalid settings: {e}")))?;
        if write {
            if let Some(dir) = self.global_file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            ide_vfs::write_atomic(&self.global_file, text.as_bytes())?;
            self.reload();
        }
        Ok(())
    }

    /// Re-reads all layers from disk.
    pub fn reload(&self) -> Settings {
        let contributions = self.contributions.read();
        // Computed under the lock: a read of the files from before a write cannot land after it.
        let mut effective = self.effective.write();
        let own = self.compute();
        let settings = with_contributions(own.clone(), &contributions);
        *self.own.write() = own;
        *effective = settings.clone();
        settings
    }

    /// The effective settings without what plugins contribute: what the Settings dialog shows,
    /// so that the contributions are never written to a settings file.
    pub fn own(&self) -> Settings {
        self.own.read().clone()
    }

    /// Replaces the Project Structure `owner` (a plugin) contributes; an empty one removes it.
    /// Whether the effective settings changed.
    pub fn set_contribution(&self, owner: &str, structure: ProjectStructureSettings) -> bool {
        let mut contributions = self.contributions.write();
        let previous = if structure == ProjectStructureSettings::default() {
            contributions.remove(owner)
        } else {
            contributions.insert(owner.to_owned(), structure.clone())
        };
        if previous.unwrap_or_default() == structure {
            return false;
        }
        let settings = with_contributions(self.own.read().clone(), &contributions);
        let mut effective = self.effective.write();
        let changed = *effective != settings;
        *effective = settings;
        changed
    }

    /// The folders plugins contribute, as roots detected from `plugin:<id>`.
    pub fn contributed_roots(&self) -> Vec<crate::project::roots::SourceFolder> {
        use crate::project::roots::{RootKind, SourceFolder, normalize};
        let mut out = Vec::new();
        for (owner, c) in self.contributions.read().iter() {
            for (list, kind) in [
                (&c.source_roots, RootKind::Source),
                (&c.test_roots, RootKind::Test),
                (&c.resource_roots, RootKind::Resources),
                (&c.test_resource_roots, RootKind::TestResources),
                (&c.excluded, RootKind::Excluded),
            ] {
                out.extend(list.iter().map(|path| SourceFolder {
                    path: normalize(path),
                    kind,
                    detected_from: Some(format!("plugin:{owner}")),
                }));
            }
        }
        out
    }

    /// The plugins contributing Project Structure.
    pub fn contributors(&self) -> Vec<String> {
        self.contributions.read().keys().cloned().collect()
    }
}
