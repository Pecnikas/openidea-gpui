//! Settings files as layers: reading, checking, merging and editing them.

use super::{InvalidSetting, SettingsScope, SettingsWarning};
use ide_core::settings::Settings;
use ide_core::{IdeError, IdeResult};
use serde_json::Value as Json;
use std::path::Path;
use toml_edit::{DocumentMut, Item, Table, TableLike};

/// Refuses a project settings file (`<project>/.openidea/settings.toml`) that is, or lies in, a link out of the project
/// folder: writing it would change another project's settings or any file the link names.
pub(super) fn confine_project_file(file: &Path) -> IdeResult<()> {
    let Some(root) = file.parent().and_then(Path::parent) else { return Ok(()) };
    let Ok(root) = dunce::canonicalize(root) else { return Ok(()) };
    // The file as the write reaches it, else its folder; neither existing, the write creates them in the project.
    let real = if std::fs::symlink_metadata(file).is_ok() {
        dunce::canonicalize(file)
    } else {
        match file.parent().filter(|d| std::fs::symlink_metadata(d).is_ok()) {
            Some(dir) => dunce::canonicalize(dir),
            None => return Ok(()),
        }
    };
    match real {
        Ok(real) if real.starts_with(&root) => Ok(()),
        _ => Err(IdeError::invalid(format!("{} leads outside the project; it was not changed", file.display()))),
    }
}

/// `file` unless it leads out of the project ([`confine_project_file`]): then it is another file's settings.
pub(super) fn readable_project_file(file: &Path) -> Option<&Path> {
    match confine_project_file(file) {
        Ok(()) => Some(file),
        Err(e) => {
            tracing::warn!("ignoring the project settings: {}", e.message);
            None
        }
    }
}

/// Layered settings: defaults → `<app-config>/settings.toml` → `<project>/.openidea/settings.toml`.
/// Writes go through `toml_edit` so user comments survive.
///
/// TOML keys use the camelCase names of the serde [`Settings`] struct, e.g.
/// `[editor]` / `fontSize = 14`. A layer that fails to parse is logged and
/// ignored as a whole; a value of the wrong type only falls back that key to
/// the default, and is logged with its key path.
pub(super) const PROJECT_FILE: &str = "settings.toml";

/// Settings a project's own file can't hold: the IDE's MCP server, imported color schemes, and
/// what agents may do without asking (commands run without asking, the modes new tasks start in,
/// whether new tasks ask for approvals).
const USER_ONLY: &[&[&str]] = &[
    &["mcpServer"],
    &["remoteDevelopment"],
    &["settingsSync"],
    &["editor", "customSchemes"],
    // Appearance & Behavior › Quick Lists (global only).
    &["quickLists"],
    // Shortcuts are the user's: a project must not decide what a key press runs.
    &["keymap"],
    &["keymapOverrides"],
    &["customKeymaps"],
    // Abbreviations go with the shortcuts.
    &["actionAbbreviations"],
    // A project must not let the IDE connect again.
    &["general", "blockBackgroundRequests"],
    &["agentSecurity", "allowedCommands"],
    &["agents", "defaults"],
    &["agents", "customModels"],
    &["agents", "newTaskApprovals"],
    &["agents", "reviewEdits"],
    &["agents", "resumeInterrupted"],
    &["agents", "confirmTerminateOnClose"],
    // Only the user can allow the host to run the command from Claude Code settings.
    // Projects cannot override that permission.
    &["agents", "showClaudeStatusLine"],
    &["agents", "idleReleaseMinutes"],
    &["agents", "hiddenProviders"],
    // OS notification centre: machine-local; projects must not enable/disable.
    &["notifications", "systemNotifications"],
    // MDX JSX execution policy: projects must never opt themselves into automatic execution.
    &["languages", "markdown", "mdxExecution"],
];

/// Between the parts of a [`plugin_setting`] key, whose plugin id and setting name may hold dots.
pub(super) const PLUGIN_SEPARATOR: char = '\u{1f}';

/// The key of the setting `name` of the plugin `id`, for [`SettingsStore::set`].
pub fn plugin_setting(id: &str, name: &str) -> String {
    format!("plugins{PLUGIN_SEPARATOR}{id}{PLUGIN_SEPARATOR}{name}")
}

/// The path a settings key names: `editor.fontSize`, or a [`plugin_setting`].
pub fn key_segments(key: &str) -> Vec<&str> {
    match key.strip_prefix("plugins").is_some_and(|rest| rest.starts_with(PLUGIN_SEPARATOR)) {
        true => key.split(PLUGIN_SEPARATOR).collect(),
        false => key.split('.').collect(),
    }
}

/// The [`USER_ONLY`] setting that writing `value` at `key` would set, as a dotted key.
pub(super) fn user_only_setting(key: &str, value: &Json) -> Option<String> {
    let segments = key_segments(key);
    USER_ONLY
        .iter()
        .find(|path| match path.split_at_checked(segments.len()) {
            Some((head, rest)) => head == segments && rest.iter().try_fold(value, |v, seg| v.get(seg)).is_some(),
            None => segments.starts_with(path),
        })
        .map(|path| path.join("."))
}

/// Applies a project layer's limits before it merges onto `below`: [`USER_ONLY`] settings are
/// dropped, and its blocked agent commands add to the ones below instead of replacing them.
pub(super) fn restrict_project_layer(below: &Json, layer: &mut Json) {
    for &path in USER_ONLY {
        let (last, parents) = path.split_last().expect("non-empty path");
        if let Some(table) = parents.iter().try_fold(&mut *layer, |v, seg| v.get_mut(seg)).and_then(Json::as_object_mut)
        {
            table.remove(*last);
        }
    }
    if let (Some(inherited), Some(blocked)) = (
        below.pointer("/agentSecurity/blockedCommands").and_then(Json::as_array),
        layer.pointer_mut("/agentSecurity/blockedCommands").and_then(Json::as_array_mut),
    ) {
        let mut all = inherited.clone();
        for pattern in blocked.drain(..) {
            if !all.contains(&pattern) {
                all.push(pattern);
            }
        }
        *blocked = all;
    }
    // Get from VCS › Subversion's repository locations are the user's, as IntelliJ's.
    if let Some(svn) = layer.get_mut("vcs").and_then(|v| v.get_mut("svn")).and_then(Json::as_object_mut) {
        svn.remove("checkoutUrls");
        svn.remove("typedUrls");
    }
    // The IDE-wide interpreter list, its view options and the project interpreters of
    // other projects belong to the user's settings, not to one project.
    if let Some(python) = layer.get_mut("languages").and_then(|l| l.get_mut("python")).and_then(Json::as_object_mut) {
        for key in [
            "interpreters",
            "hiddenInterpreters",
            "hideOtherProjectInterpreters",
            "showInterpreterPaths",
            "interpreterPaths",
        ] {
            python.remove(key);
        }
    }
}

pub(super) fn defaults_json() -> Json {
    serde_json::to_value(Settings::default()).expect("settings serialize")
}

fn deep_merge(base: &mut Json, layer: &Json) {
    match (base, layer) {
        (Json::Object(base), Json::Object(layer)) => {
            for (k, v) in layer {
                match base.get_mut(k) {
                    Some(existing) => deep_merge(existing, v),
                    None => {
                        base.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (base, layer) => *base = layer.clone(),
    }
}

pub(super) fn parse_layer(text: &str) -> Result<Json, String> {
    let table: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
    serde_json::to_value(table).map_err(|e| e.to_string())
}

/// Older settings stored the navigation bar choice as a boolean (`showNavigationBar`,
/// `true` = enabled). Remap it into the three-state `navigationBar` before
/// deserialization, so a plain `navigationBar` field is all specta has to export.
fn normalize_navigation_bar(mut layer: Json) -> Json {
    let Some(appearance) = layer.get_mut("appearance").and_then(Json::as_object_mut) else {
        return layer;
    };
    if appearance.contains_key("navigationBar") {
        // Already migrated; leave invalid values for validation.
        return layer;
    }
    let Some(legacy) = appearance.remove("showNavigationBar") else {
        return layer;
    };
    if let Some(on) = legacy.as_bool() {
        appearance.insert("navigationBar".into(), Json::String(if on { "statusBar" } else { "hidden" }.into()));
    }
    // Not a boolean: leave it out and let the default apply, rather than silently
    // turning the navigation bar back on.
    layer
}

/// Reads one layer; `None` when missing or invalid (logged).
pub(super) fn read_layer(file: &Path) -> Option<Json> {
    parse_layer_text(file, &read_layer_text(file)?)
}

/// The text of one layer; `None` when missing or unreadable (logged).
pub(super) fn read_layer_text(file: &Path) -> Option<String> {
    match std::fs::read_to_string(file) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            tracing::warn!("cannot read {}: {e}", file.display());
            None
        }
    }
}

/// Parses the `text` of the layer `file`; `None` when invalid (logged).
pub(super) fn parse_layer_text(file: &Path, text: &str) -> Option<Json> {
    match parse_layer(text) {
        Ok(v) => Some(v),
        Err(e) => {
            tracing::warn!("{} is not valid TOML, ignoring it: {e}", file.display());
            None
        }
    }
}

/// The first appearance theme key of `file` naming a removed theme, if any. Plugin themes
/// (`plugin:<id>/<theme>`) carry their plugin's id, so a plain id can only be a built-in's.
pub(super) fn removed_theme_in(file: &Path) -> Option<String> {
    const KEYS: [&str; 3] = ["theme", "preferredLightTheme", "preferredDarkTheme"];
    let layer = read_layer(file)?;
    KEYS.iter()
        .filter_map(|key| match layer.pointer(&format!("/appearance/{key}"))? {
            Json::String(id) => Some(id.clone()),
            _ => None,
        })
        .find(|id| ide_core::settings::REMOVED_THEMES.iter().any(|(removed, _)| id.as_str() == *removed))
}

/// Merges `layer` onto `merged` if the result still deserializes, into the returned settings.
pub(super) fn try_merge(merged: &mut Json, layer: Json) -> Result<Settings, String> {
    let (candidate, settings) = merged_onto(merged, &normalize_navigation_bar(layer))?;
    *merged = candidate;
    Ok(settings)
}

/// `layer` merged onto a copy of `below`, and its settings; an error when they don't deserialize.
fn merged_onto(below: &Json, layer: &Json) -> Result<(Json, Settings), String> {
    let mut candidate = below.clone();
    // Each named MCP server in a higher layer replaces a server of the same name in a lower layer as a whole.
    if let (Some(base_servers), Some(layer_servers)) = (
        candidate.pointer_mut("/agents/mcpServers").and_then(Json::as_object_mut),
        layer.pointer("/agents/mcpServers").and_then(Json::as_object),
    ) {
        for name in layer_servers.keys() {
            base_servers.remove(name);
        }
    }
    deep_merge(&mut candidate, layer);
    let settings = serde_json::from_value::<Settings>(candidate.clone()).map_err(|e| e.to_string())?;
    Ok((candidate, settings))
}

/// The layer at `path` holding `value`, so probing a nested value merges onto the defaults like
/// the whole layer would.
fn nested_layer(path: &[String], value: Json) -> Json {
    path.iter().rev().fold(value, |inner, key| {
        let mut map = serde_json::Map::new();
        map.insert(key.clone(), inner);
        Json::Object(map)
    })
}

/// Appends every value in `node` that on its own makes the layer merged onto `below` fail.
/// A subtree that deserializes is skipped; one that doesn't is split until the offending keys.
fn find_invalid_values(below: &Json, node: &Json, path: &mut Vec<String>, out: &mut Vec<InvalidSetting>) {
    let Some(map) = node.as_object() else { return };
    for (key, value) in map {
        path.push(key.clone());
        if let Err(message) = merged_onto(below, &nested_layer(path, value.clone())) {
            // A table supplied for a scalar or array is itself wrong, regardless of its children.
            if value.is_object() && merged_onto(below, &nested_layer(path, Json::Object(Default::default()))).is_ok() {
                find_invalid_values(below, value, path, out);
            } else {
                out.push(InvalidSetting { path: path.clone(), message });
            }
        }
        path.pop();
    }
}

fn remove_nested(node: &mut Json, path: &[String]) {
    let Some((key, rest)) = path.split_first() else { return };
    let Some(map) = node.as_object_mut() else { return };
    if rest.is_empty() {
        map.remove(key);
        return;
    }
    let empty = match map.get_mut(key) {
        Some(child) => {
            remove_nested(child, rest);
            child.as_object().is_some_and(|m| m.is_empty())
        }
        None => false,
    };
    if empty {
        map.remove(key);
    }
}

/// Reuse the successful merge on the normal path. Only probe individual settings on failure.
/// If removing the identifiable bad values isn't sufficient, ignore the entire layer.
pub(super) fn sanitize_layer(below: &Json, layer: Json) -> (Option<(Json, Settings)>, Vec<InvalidSetting>) {
    let mut layer = normalize_navigation_bar(layer);
    let mut invalid = Vec::new();
    let mut result = merged_onto(below, &layer);
    if result.is_err() {
        find_invalid_values(below, &layer, &mut Vec::new(), &mut invalid);
        if !invalid.is_empty() {
            for setting in &invalid {
                remove_nested(&mut layer, &setting.path);
            }
            result = merged_onto(below, &layer);
        }
    }
    match result {
        Ok(merged) => (Some(merged), invalid),
        Err(message) => {
            invalid.push(InvalidSetting { path: Vec::new(), message });
            (None, invalid)
        }
    }
}

pub(super) fn warn_invalid(file: &Path, invalid: &[InvalidSetting]) {
    for setting in invalid {
        if setting.path.is_empty() {
            tracing::warn!("{} has invalid settings, ignoring it: {}", file.display(), setting.message);
        } else {
            tracing::warn!("{}: ignoring {}: {}", file.display(), setting.path.join("."), setting.message);
        }
    }
}

pub(super) fn load_layer(
    file: &Path,
    scope: SettingsScope,
    below: &Json,
    mut layer: Json,
    warnings: &mut Vec<SettingsWarning>,
) -> Option<(Json, Settings)> {
    if scope == SettingsScope::Project {
        restrict_project_layer(below, &mut layer);
    }
    let (result, invalid) = sanitize_layer(below, layer);
    if !invalid.is_empty() {
        warn_invalid(file, &invalid);
        warnings.push(SettingsWarning { file: file.to_path_buf().into(), scope, invalid });
    }
    result
}

pub(super) fn json_to_toml(value: &Json) -> IdeResult<toml_edit::Value> {
    Ok(match value {
        Json::Null => return Err(IdeError::invalid("null is not allowed inside a settings value")),
        Json::Bool(b) => (*b).into(),
        Json::Number(n) => match n.as_i64() {
            Some(i) => i.into(),
            None => n.as_f64().ok_or_else(|| IdeError::invalid(format!("unsupported number {n}")))?.into(),
        },
        Json::String(s) => s.as_str().into(),
        Json::Array(items) => {
            let mut arr = toml_edit::Array::new();
            for item in items {
                arr.push(json_to_toml(item)?);
            }
            arr.into()
        }
        Json::Object(map) => {
            let mut t = toml_edit::InlineTable::new();
            // TOML has no null: an unset optional field is left out.
            for (k, v) in map.iter().filter(|(_, v)| !v.is_null()) {
                t.insert(k, json_to_toml(v)?);
            }
            t.into()
        }
    })
}

/// Sets (or removes, for `None`) a dotted key in a TOML document. A new
/// `map_entry` object becomes a `[languageServers.ruff]` table rather than an
/// inline table under an explicit `[languageServers]` header.
/// The `keymap` entry of the file once `value` is chosen here: only this system's keymap changes.
/// A single id, which applied to every system, stays the one of the others.
pub(super) fn keymap_per_os(existing: Option<&Item>, value: Json) -> Json {
    use ide_core::settings::{HOST_KEYMAP_OS, KEYMAP_OS};
    let mut ids = serde_json::Map::new();
    if let Some(all) = existing.and_then(Item::as_str) {
        ids.extend(KEYMAP_OS.map(|os| (os.to_owned(), all.into())));
    } else if let Some(table) = existing.and_then(Item::as_table_like) {
        ids.extend(table.iter().filter_map(|(os, id)| Some((os.to_owned(), id.as_str()?.into()))));
    }
    if value.is_null() {
        ids.remove(HOST_KEYMAP_OS);
    } else {
        ids.insert(HOST_KEYMAP_OS.to_owned(), value);
    }
    if ids.is_empty() { Json::Null } else { Json::Object(ids) }
}

pub(super) fn set_in_document(
    doc: &mut DocumentMut,
    segments: &[&str],
    value: Option<toml_edit::Value>,
    map_entry: bool,
) {
    let (last, parents) = segments.split_last().expect("non-empty key");
    let mut table: &mut dyn TableLike = doc.as_table_mut();
    let mut in_inline = false;
    for seg in parents {
        if !table.get(seg).is_some_and(Item::is_table_like) {
            if value.is_none() {
                return;
            }
            // Implicit: no `[languageServers]` header above `[languageServers.ruff]`.
            let mut new = Table::new();
            new.set_implicit(true);
            table.insert(seg, Item::Table(new));
        }
        let item = table.get_mut(seg).expect("table just ensured");
        in_inline |= item.is_inline_table();
        table = item.as_table_like_mut().expect("table just ensured");
    }
    match value {
        Some(toml_edit::Value::InlineTable(mut t))
            if map_entry && !in_inline && !matches!(table.get(last), Some(Item::Value(_))) =>
        {
            // The GUI enables serde_json's preserve_order. Keep generated entries
            // identical to those written by the standalone settings backend.
            t.sort_values();
            table.insert(last, Item::Table(t.into_table()));
        }
        Some(v) => match table.get_mut(last) {
            // Keep the key's decor (comments, spacing) when replacing a value.
            Some(Item::Value(existing)) => {
                let decor = existing.decor().clone();
                *existing = v;
                *existing.decor_mut() = decor;
            }
            _ => {
                table.insert(last, Item::Value(v));
            }
        },
        None => {
            table.remove(last);
        }
    }
}
