//! IntelliJ themes the user imported, kept as plain files: `<data>/themes/intellij.<name>/<theme>.theme.json`. They need
//! no plugin. The appearance setting names one as it names the theme of a plugin: `plugin:intellij.<name>/<theme>`.

use super::{PluginTheme, Setting};
use crate::backend::Backend;
use crate::plugins::{Imported, intellij_theme_package, plugin_theme, theme_ref};
use gpui_kit::{App, Global, SharedString};
use ide_core::{IdeError, IdeResult};
use ide_host::plugins::ThemeDef;
use std::path::{Path, PathBuf};

/// Below the data folder of the app.
const DIR: &str = "themes";
/// Where versions with plugins installed imported themes as plugins, below the data folder.
const PLUGINS_DIR: &str = "plugins";
/// The theme files of such a plugin, below its folder.
const PLUGIN_THEMES_DIR: &str = "themes";
/// What the names of the imported packages start with.
const PACKAGE_PREFIX: &str = "intellij.";
const EXTENSION: &str = ".theme.json";

/// The imported theme read last, so that a change of another setting reads no file.
#[derive(Default)]
struct Loaded(Option<PluginTheme>);

impl Global for Loaded {}

/// Converts the IntelliJ theme plugin or `.theme.json` at `path` and keeps its themes below `data`, in place of those of
/// an earlier import of the same one.
pub fn import(data: &Path, path: &Path) -> IdeResult<Imported> {
    let source = ide_host::plugins::intellij::read_source(path)?;
    let (package, files) = intellij_theme_package(&source)?;
    let root = data.join(DIR);
    std::fs::create_dir_all(&root)?;
    let staged = tempfile::Builder::new().prefix(".import-").tempdir_in(&root)?;
    let mut first = None;
    for file in &files {
        let Some(name) = Path::new(&file.path).file_name().and_then(|n| n.to_str()) else { continue };
        let Some(theme) = name.strip_suffix(EXTENSION) else { continue };
        std::fs::write(staged.path().join(name), &file.text)?;
        first.get_or_insert_with(|| theme.to_owned());
    }
    let theme = first.ok_or_else(|| IdeError::invalid("the plugin has no themes"))?;
    let target = root.join(&package);
    match std::fs::remove_dir_all(&target) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    std::fs::rename(staged.keep(), &target)?;
    Ok(Imported { plugin: package, theme, name: source.name })
}

/// The folders with theme files: those of imports, then those an earlier version installed as plugins. The latter are
/// only read, and only while there are no plugins: otherwise the plugin host knows whether they are on.
fn folders(data: &Path) -> Vec<(String, PathBuf)> {
    let packages = |root: PathBuf| {
        let entries = std::fs::read_dir(root).into_iter().flatten().flatten();
        let mut found: Vec<_> = entries
            .filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())))
            .filter(|(name, _)| name.starts_with(PACKAGE_PREFIX))
            .collect();
        found.sort();
        found
    };
    let mut all = packages(data.join(DIR));
    if !ide_host::plugins::enabled() {
        for (name, root) in packages(data.join(PLUGINS_DIR)) {
            if !all.iter().any(|(n, _)| *n == name)
                && let Some(dir) = ide_host::plugins::installed_package_dir(&root)
            {
                all.push((name, dir.join(PLUGIN_THEMES_DIR)));
            }
        }
    }
    all
}

/// The themes of the files in `dir`, by name; one that cannot be read is left out.
fn themes_in(package: &str, dir: &Path) -> Vec<PluginTheme> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let files = entries.map(|e| e.path()).filter(|p| p.to_string_lossy().ends_with(EXTENSION));
    let mut themes: Vec<_> = files
        .filter_map(|file| {
            let read = std::fs::read_to_string(&file).map_err(|e| e.to_string());
            read.and_then(|text| serde_json::from_str::<ThemeDef>(&text).map_err(|e| e.to_string()))
                .inspect_err(|e| tracing::warn!("imported theme {}: {e}", file.display()))
                .ok()
        })
        .map(|def| plugin_theme(package, def))
        .collect();
    themes.sort_by(|a, b| a.name.cmp(&b.name));
    themes
}

fn list(data: &Path) -> Vec<PluginTheme> {
    folders(data).iter().flat_map(|(package, dir)| themes_in(package, dir)).collect()
}

/// The imported themes as choices of a setting that names a theme.
pub fn choices(cx: &App) -> Vec<(SharedString, SharedString)> {
    let Some(data) = Backend::data_dir_if_started(cx) else { return Vec::new() };
    list(&data).into_iter().map(|t| (t.reference.into(), t.name.into())).collect()
}

/// Reads the theme `setting` chooses when it is an imported one and not the one read last.
pub(super) fn follow(setting: &Setting, system_dark: bool, cx: &mut App) {
    let wanted = setting.chosen(system_dark);
    if !wanted.starts_with(&format!("plugin:{PACKAGE_PREFIX}")) || in_effect(wanted, cx).is_some() {
        return;
    }
    let Some(data) = Backend::data_dir_if_started(cx) else { return };
    let theme = list(&data).into_iter().find(|t| t.reference == wanted);
    cx.set_global(Loaded(theme));
}

/// The theme read last, when it is `wanted`.
pub(super) fn in_effect(wanted: &str, cx: &App) -> Option<PluginTheme> {
    cx.try_global::<Loaded>()?.0.clone().filter(|t| t.reference == wanted)
}

/// Theme `theme` of `package` was imported again: its files are read anew.
pub fn forget(package: &str, theme: &str, cx: &mut App) {
    if in_effect(&theme_ref(package, theme), cx).is_some() {
        cx.set_global(Loaded(None));
    }
}
